//! RustSec advisories for the `Cargo.lock` packages that a change touches,
//! from a local copy of the advisory database
//! (<https://github.com/rustsec/advisory-db>): the one given with
//! `--advisory-db`, or else the one that `cargo audit` keeps in
//! `$CARGO_HOME/advisory-db`. Nothing is fetched here.
//!
//! Each advisory is a Markdown file, `crates/<name>/RUSTSEC-….md`, that
//! starts with a TOML block: its `[advisory]` (id, whether it is
//! informational or withdrawn) and its `[versions]` (`patched` and
//! `unaffected` requirements). A version that matches neither is affected.

use model::{Advisory, AdvisoryDb, LockChange};
use std::path::{Path, PathBuf};

/// A local copy of the database.
pub struct Db {
    root: PathBuf,
    pub info: AdvisoryDb,
}

/// The database at `path`, or else `cargo audit`'s, if it has a `crates`
/// directory. An explicit `path` without one is an error.
pub fn open(path: Option<&Path>) -> Result<Option<Db>, String> {
    let root = match path {
        Some(p) => p.to_path_buf(),
        None => {
            let Some(home) = std::env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
            else {
                return Ok(None);
            };
            let root = home.join("advisory-db");
            if !root.join("crates").is_dir() {
                return Ok(None);
            }
            root
        }
    };
    if !root.join("crates").is_dir() {
        return Err(format!(
            "{} is not a RustSec advisory database (no `crates` directory)",
            root.display()
        ));
    }
    let date = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["log", "-1", "--format=%cs"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|d| !d.is_empty());
    Ok(Some(Db {
        root,
        info: AdvisoryDb { date },
    }))
}

/// One advisory as the database has it.
struct Entry {
    id: String,
    title: String,
    informational: Option<String>,
    patched: Vec<semver::VersionReq>,
    unaffected: Vec<semver::VersionReq>,
}

impl Entry {
    fn affects(&self, version: &str) -> bool {
        let Ok(v) = semver::Version::parse(version) else {
            return false;
        };
        !self
            .patched
            .iter()
            .chain(&self.unaffected)
            .any(|r| r.matches(&v))
    }
}

/// Parses an advisory file, or `None` if it isn't one or was withdrawn.
fn parse(text: &str) -> Option<Entry> {
    let rest = text.trim_start().strip_prefix("```toml")?;
    let (front, body) = rest.split_once("\n```")?;
    let t: toml::Table = front.parse().ok()?;
    let advisory = t.get("advisory")?.as_table()?;
    if advisory.contains_key("withdrawn") {
        return None;
    }
    let reqs = |key: &str| -> Option<Vec<semver::VersionReq>> {
        t.get("versions")
            .and_then(|v| v.get(key))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .map(|r| r.as_str().and_then(|r| semver::VersionReq::parse(r).ok()))
            .collect()
    };
    let title = body
        .lines()
        .find_map(|l| l.strip_prefix("# "))
        .unwrap_or_default()
        .trim()
        .to_string();
    Some(Entry {
        id: advisory.get("id")?.as_str()?.to_string(),
        title,
        informational: advisory
            .get("informational")
            .and_then(|v| v.as_str())
            .map(String::from),
        // A requirement that doesn't parse would make every version look
        // affected: skip the advisory instead.
        patched: reqs("patched")?,
        unaffected: reqs("unaffected")?,
    })
}

impl Db {
    /// The advisories for the crate `name`, by id.
    fn entries(&self, name: &str) -> Vec<Entry> {
        // A crate name is letters, digits, `-` and `_`: no path tricks.
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Vec::new();
        }
        let Ok(dir) = std::fs::read_dir(self.root.join("crates").join(name)) else {
            return Vec::new();
        };
        let mut out: Vec<Entry> = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter_map(|t| parse(&t))
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Adds to each crates.io package the advisories that affect one of
    /// its locked versions on either side.
    pub fn apply(&self, changes: &mut [LockChange]) {
        for c in changes.iter_mut().filter(|c| c.crates_io) {
            c.advisories = self
                .entries(&c.name)
                .into_iter()
                .filter_map(|e| {
                    let old = c.old.iter().any(|v| e.affects(v));
                    let new = c.new.iter().any(|v| e.affects(v));
                    (old || new).then_some(Advisory {
                        id: e.id,
                        title: e.title,
                        informational: e.informational,
                        old,
                        new,
                    })
                })
                .collect();
        }
    }
}

/// Checks the `Cargo.lock` changes of `output` against `db`.
pub fn apply(db: &Db, output: &mut model::Output) {
    output.meta.advisory_db = Some(db.info.clone());
    for f in &mut output.files {
        if f.path.rsplit('/').next() == Some("Cargo.lock") {
            db.apply(&mut f.lock);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advisory(id: &str, extra: &str, versions: &str) -> String {
        format!(
            "```toml\n[advisory]\nid = \"{id}\"\npackage = \"cookie\"\ndate = \"2026-11-23\"\n{extra}\n\n[versions]\n{versions}\n```\n\n# Title of {id}\n\nText.\n"
        )
    }

    #[test]
    fn affected_versions() {
        let dir = tempfile::tempdir().unwrap();
        let crates = dir.path().join("crates/cookie");
        std::fs::create_dir_all(&crates).unwrap();
        let write = |id: &str, extra: &str, versions: &str| {
            std::fs::write(
                crates.join(format!("{id}.md")),
                advisory(id, extra, versions),
            )
            .unwrap()
        };
        write("RUSTSEC-2026-0001", "", "patched = [\">= 0.18.3\"]");
        write(
            "RUSTSEC-2026-0002",
            "informational = \"unsound\"",
            "patched = [\"< 0.6.0\", \"^0.6.2\", \">= 0.7.6\"]",
        );
        write(
            "RUSTSEC-2026-0003",
            "withdrawn = \"2026-11-24\"",
            "patched = []",
        );
        write(
            "RUSTSEC-2026-0004",
            "",
            "patched = [\">= 2.0.0\"]\nunaffected = [\"< 0.10.0\"]",
        );
        let db = open(Some(dir.path())).unwrap().unwrap();
        let mut changes = [
            LockChange {
                name: "cookie".into(),
                old: vec!["0.18.1".into()],
                new: vec!["0.18.3".into()],
                crates_io: true,
                ..Default::default()
            },
            LockChange {
                name: "cookie".into(),
                old: vec!["0.6.1".into()],
                new: vec!["0.7.0".into()],
                crates_io: true,
                ..Default::default()
            },
            // Not from crates.io: not checked.
            LockChange {
                name: "cookie".into(),
                new: vec!["0.18.1".into()],
                ..Default::default()
            },
        ];
        db.apply(&mut changes);
        let found = |c: &LockChange| -> Vec<(String, bool, bool)> {
            c.advisories
                .iter()
                .map(|a| (a.id.clone(), a.old, a.new))
                .collect()
        };
        let s = |id: &str, old, new| (id.to_string(), old, new);
        // 0.18.1 → 0.18.3 fixes 0001; 0004 affects both.
        assert_eq!(
            found(&changes[0]),
            [
                s("RUSTSEC-2026-0001", true, false),
                s("RUSTSEC-2026-0004", true, true)
            ]
        );
        // 0.6.1 → 0.7.0: both affected by 0001 (nothing before 0.18.3 is
        // patched) and 0002, neither by 0004.
        assert_eq!(
            found(&changes[1]),
            [
                s("RUSTSEC-2026-0001", true, true),
                s("RUSTSEC-2026-0002", true, true)
            ]
        );
        assert_eq!(
            changes[1].advisories[1].informational.as_deref(),
            Some("unsound")
        );
        assert_eq!(changes[0].advisories[0].title, "Title of RUSTSEC-2026-0001");
        assert!(changes[2].advisories.is_empty());
    }

    #[test]
    fn not_a_database() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open(Some(dir.path())).is_err());
    }
}
