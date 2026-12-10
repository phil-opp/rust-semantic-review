//! What turning a dependency's default features off (`default-features =
//! false`) or on takes away or adds: its default features, read from the
//! dependency's own manifest, with the features they enable in turn,
//! less the features the entry lists itself.
//!
//! The dependency's manifest is the one the head builds with: a path
//! dependency's in the head tree, a crates.io dependency's of the version
//! that the head's `Cargo.lock` locks, extracted in Cargo's cache. Nothing
//! is downloaded, so a crate that Cargo didn't download has no list.

use model::{DefaultFeatures, ManifestChange};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Whether `section` of a manifest lists dependencies.
pub fn is_dependencies(section: &str) -> bool {
    section == "workspace.dependencies"
        || ["dependencies", "dev-dependencies", "build-dependencies"]
            .iter()
            .any(|d| section == *d || section.ends_with(&format!(".{d}")))
}

/// Whether a dependency entry builds with its default features.
fn defaults_on(entry: &toml::Value) -> bool {
    let key = |k: &str| entry.get(k).and_then(|v| v.as_bool());
    key("default-features")
        .or_else(|| key("default_features"))
        .unwrap_or(true)
}

/// The entry at `section`.`name` of a manifest, as [`ManifestChange`]
/// names it (`target.'cfg(unix)'.dependencies` is one section).
fn entry<'a>(manifest: &'a toml::Table, section: &str, name: &str) -> Option<&'a toml::Value> {
    let mut table = manifest;
    for key in split_keys(section) {
        table = table.get(&key)?.as_table()?;
    }
    table.get(name)
}

/// The keys of a dotted section name, with quoted keys unquoted.
fn split_keys(section: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut key = String::new();
    let mut quote = None;
    for c in section.chars() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '.') => out.push(std::mem::take(&mut key)),
            _ => key.push(c),
        }
    }
    out.push(key);
    out
}

/// Where the trees are and where Cargo keeps downloaded crates.
pub struct Trees<'a> {
    pub head: &'a Path,
    /// The changed manifest, relative to the trees.
    pub manifest: &'a str,
    pub sources: &'a [PathBuf],
}

/// Fills in [`ManifestChange::defaults`] of each dependency whose
/// `default-features` changed between `old` and `new`.
pub fn add(changes: &mut [ManifestChange], old: &str, new: &str, trees: &Trees) {
    let (Ok(a), Ok(b)) = (old.parse::<toml::Table>(), new.parse::<toml::Table>()) else {
        return;
    };
    for c in changes.iter_mut().filter(|c| is_dependencies(&c.section)) {
        let (Some(x), Some(y)) = (
            entry(&a, &c.section, &c.name),
            entry(&b, &c.section, &c.name),
        ) else {
            continue;
        };
        let (was, is) = (defaults_on(x), defaults_on(y));
        if was == is {
            continue;
        }
        // The features the entry lists keep being built either way: those
        // on the side without the defaults.
        let listed = if is { x } else { y };
        let found = dependency_manifest(y, &c.name, trees);
        c.defaults = Some(DefaultFeatures {
            off: !is,
            found: found.as_ref().map(|f| f.0.clone()).unwrap_or_default(),
            features: found.map(|(_, m)| {
                let explicit = strings(listed.get("features"));
                lost_defaults(&m, &explicit)
            }),
        });
    }
}

fn strings(v: Option<&toml::Value>) -> Vec<String> {
    v.and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The features that `start` enables in a manifest with these
/// `[features]`, itself included, in the order they are reached. Only
/// the dependency's own features count: `dep:x` and `x/feature` entries
/// enable something of another crate.
fn enabled(features: Option<&toml::Table>, start: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut todo: Vec<String> = start.iter().rev().cloned().collect();
    while let Some(f) = todo.pop() {
        if f.starts_with("dep:") || f.contains('/') || seen.contains(&f) {
            continue;
        }
        let next = strings(features.and_then(|t| t.get(&f)));
        seen.push(f);
        todo.extend(next.into_iter().rev());
    }
    seen
}

/// The default features of a crate (with what they enable) that a list
/// of explicitly enabled features doesn't enable too.
fn lost_defaults(manifest: &toml::Table, explicit: &[String]) -> Vec<String> {
    let features = manifest.get("features").and_then(|f| f.as_table());
    let kept: BTreeSet<String> = enabled(features, explicit).into_iter().collect();
    let defaults = strings(features.and_then(|t| t.get("default")));
    enabled(features, &defaults)
        .into_iter()
        .filter(|f| !kept.contains(f))
        .collect()
}

/// The manifest of the dependency that the head's entry `name` stands
/// for, with how it was found (`serde 1.0.219`, or its path).
fn dependency_manifest(
    entry: &toml::Value,
    name: &str,
    trees: &Trees,
) -> Option<(String, toml::Table)> {
    let dir = Path::new(trees.manifest).parent().unwrap_or(Path::new(""));
    // `serde = { workspace = true }` takes its source from the workspace.
    let (entry, dir) = if entry.get("workspace").and_then(|w| w.as_bool()) == Some(true) {
        let root = workspace_root(trees.head, dir)?;
        let manifest: toml::Table = read(&trees.head.join(&root).join("Cargo.toml"))?;
        let dep = manifest
            .get("workspace")?
            .get("dependencies")?
            .get(name)?
            .clone();
        (dep, root)
    } else {
        (entry.clone(), dir.to_path_buf())
    };
    let package = entry
        .get("package")
        .and_then(|p| p.as_str())
        .unwrap_or(name);
    if let Some(path) = entry.get("path").and_then(|p| p.as_str()) {
        let rel = dir.join(path);
        let manifest = read(&trees.head.join(&rel).join("Cargo.toml"))?;
        return Some((rel.display().to_string(), manifest));
    }
    if entry.get("git").is_some() {
        return None;
    }
    let req = match &entry {
        toml::Value::String(v) => v.clone(),
        _ => entry.get("version")?.as_str()?.to_string(),
    };
    let version = locked_version(trees.head, dir.as_path(), package, &req)?;
    let manifest = trees
        .sources
        .iter()
        .find_map(|s| read(&s.join(format!("{package}-{version}")).join("Cargo.toml")))?;
    Some((format!("{package} {version}"), manifest))
}

fn read(path: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(path).ok()?.parse().ok()
}

/// The nearest directory at or above `dir` whose manifest has a
/// `[workspace]`, relative to the tree.
fn workspace_root(tree: &Path, dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find_map(|d| {
        let manifest = read(&tree.join(d).join("Cargo.toml"))?;
        manifest.contains_key("workspace").then(|| d.to_path_buf())
    })
}

/// The version of crates.io package `package` that the nearest
/// `Cargo.lock` at or above `dir` locks: the newest that `req` allows,
/// if it locks several.
fn locked_version(tree: &Path, dir: &Path, package: &str, req: &str) -> Option<String> {
    let lock = dir
        .ancestors()
        .find_map(|d| read(&tree.join(d).join("Cargo.lock")))?;
    let req = ::semver::VersionReq::parse(req).ok();
    lock.get("package")?
        .as_array()?
        .iter()
        .filter(|p| p.get("name").and_then(|n| n.as_str()) == Some(package))
        .filter(|p| {
            p.get("source")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"))
        })
        .filter_map(|p| ::semver::Version::parse(p.get("version")?.as_str()?).ok())
        .filter(|v| req.as_ref().is_none_or(|r| r.matches(v)))
        .max()
        .map(|v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(s: &str) -> toml::Table {
        s.parse().unwrap()
    }

    #[test]
    fn defaults_with_what_they_enable_less_the_listed_features() {
        let dep = table(
            "[features]\ndefault = [\"std\", \"derive\"]\nstd = [\"alloc\", \"dep:libc\", \"memchr/std\"]\nalloc = []\nderive = []\n",
        );
        assert_eq!(lost_defaults(&dep, &[]), ["std", "alloc", "derive"]);
        // `alloc` stays: the entry lists it.
        assert_eq!(lost_defaults(&dep, &["alloc".into()]), ["std", "derive"]);
        // Listing `std` keeps what it enables too.
        assert_eq!(lost_defaults(&dep, &["std".into()]), ["derive"]);
        assert!(lost_defaults(&table("[package]\nname = \"x\"\n"), &[]).is_empty());
    }

    #[test]
    fn sections_split_into_keys() {
        assert_eq!(
            split_keys("target.'cfg(unix)'.dependencies"),
            ["target", "cfg(unix)", "dependencies"]
        );
    }

    #[test]
    fn path_registry_and_workspace_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let head = tmp.path().join("head");
        let cache = tmp.path().join("cache");
        let write = |p: PathBuf, s: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        write(
            head.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\nlocal = { path = \"local\" }\n",
        );
        write(
            head.join("local/Cargo.toml"),
            "[package]\nname = \"local\"\n[features]\ndefault = [\"fast\"]\nfast = []\n",
        );
        write(
            head.join("Cargo.lock"),
            "[[package]]\nname = \"serde\"\nversion = \"1.0.3\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"serde\"\nversion = \"0.9.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        );
        write(
            cache.join("serde-1.0.3/Cargo.toml"),
            "[package]\nname = \"serde\"\n[features]\ndefault = [\"std\"]\nstd = []\nderive = []\n",
        );
        let old = "[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nlocal = { workspace = true, default-features = false }\nother = \"2\"\n";
        let new = "[dependencies]\nserde = { version = \"1\", features = [\"derive\"], default-features = false }\nlocal = { workspace = true }\nother = { version = \"2\", default-features = false }\n";
        let mut changes = crate::files::manifest_changes(old, new);
        let sources = [cache];
        let trees = Trees {
            head: &head,
            manifest: "app/Cargo.toml",
            sources: &sources,
        };
        add(&mut changes, old, new, &trees);
        let of = |name: &str| {
            changes
                .iter()
                .find(|c| c.name == name)
                .unwrap()
                .defaults
                .clone()
        };
        assert_eq!(
            of("serde"),
            Some(DefaultFeatures {
                off: true,
                found: "serde 1.0.3".into(),
                features: Some(vec!["std".into()]),
            })
        );
        assert_eq!(
            of("local"),
            Some(DefaultFeatures {
                off: false,
                found: "local".into(),
                features: Some(vec!["fast".into()]),
            })
        );
        // Not locked, so not found.
        assert_eq!(
            of("other"),
            Some(DefaultFeatures {
                off: true,
                found: String::new(),
                features: None,
            })
        );
    }
}
