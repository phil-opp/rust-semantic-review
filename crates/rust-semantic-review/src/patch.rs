//! `patch`: a patch file, or a series of them, applied to a revision of a
//! local repository, compared with that revision.
//!
//! The patches are applied in a shared clone in a temporary directory, so the
//! repository, its working tree and its refs stay as they are. Each step is
//! printed on stderr.

use crate::source::{Checkout, Trust, git_output, project_key, rev_parse, short, without_filters};
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// How a patch file is applied.
#[derive(Debug, PartialEq, Eq)]
enum Format {
    /// Emails, as `git format-patch` writes them (also GitHub's `.patch`
    /// URLs): applied with `git am`, one commit each, which keeps their
    /// authors and messages.
    Mail { commits: usize },
    /// A plain diff (`git diff`, `diff -u`): applied with `git apply` and
    /// committed as one commit.
    Diff,
}

fn format_of(text: &str) -> Format {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mail = ["From ", "From: ", "Subject: ", "Date: "]
        .iter()
        .any(|h| first.starts_with(h));
    if !mail {
        return Format::Diff;
    }
    // The separator line of each email: `From <commit> <date>`.
    let commits = text
        .lines()
        .filter(|l| {
            l.strip_prefix("From ")
                .and_then(|rest| rest.split(' ').next())
                .is_some_and(|id| id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        .count();
    Format::Mail {
        commits: commits.max(1),
    }
}

/// Commits made in the clone only need some identity, and must not ask for
/// a signature.
const IDENTITY: [&str; 6] = [
    "-c",
    "user.name=rust-semantic-review",
    "-c",
    "user.email=rust-semantic-review@localhost",
    "-c",
    "commit.gpgsign=false",
];

/// Runs `git am` or `git apply` in `dir`. When it fails, the error has
/// git's messages without its hints, which are about continuing in the
/// temporary clone.
fn apply(dir: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(IDENTITY)
        .args(args)
        .output()
        .context("failed to run git")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let errors: Vec<&str> = stderr.lines().filter(|l| !l.starts_with("hint:")).collect();
        bail!("`git {}` failed:\n{}", args[0], errors.join("\n"));
    }
    Ok(())
}

/// A patch file that was read.
struct PatchFile {
    /// Where git reads it from.
    path: PathBuf,
    /// Its name in messages and on the page.
    name: String,
    /// What identifies it, to keep its review marks.
    key: String,
    format: Format,
    /// An email without a diff, such as the cover letter that `git
    /// format-patch --cover-letter` writes next to the patches.
    empty: bool,
}

/// Reads a patch file, `-` from stdin (saved in `temp` for git).
fn read(file: &Path, temp: &Path) -> Result<PatchFile> {
    let (path, name, key, bytes) = if file == Path::new("-") {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .context("could not read the patch from stdin")?;
        let path = temp.join("stdin.patch");
        std::fs::write(&path, &bytes)?;
        (path, "stdin".to_string(), "-".to_string(), bytes)
    } else {
        let bytes =
            std::fs::read(file).with_context(|| format!("could not read {}", file.display()))?;
        // git runs in the clone: a relative path would point into it.
        let path = std::fs::canonicalize(file)?;
        let name = file.file_name().map_or_else(
            || file.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let key = path.to_string_lossy().into_owned();
        (path, name, key, bytes)
    };
    let text = String::from_utf8_lossy(&bytes);
    let format = format_of(&text);
    let empty = matches!(format, Format::Mail { .. })
        && !text
            .lines()
            .any(|l| l.starts_with("diff --git ") || l.starts_with("--- "));
    Ok(PatchFile {
        path,
        name,
        key,
        format,
        empty,
    })
}

/// Applies `files` (`-` for stdin) one after the other to `base` of `repo`
/// and compares the result with `base`. With several files, the checkout
/// also has a step for each of them. `repo` may be a subdirectory of the
/// repository, as for `git`: the patches still apply to the whole
/// repository, but only that subdirectory is analyzed.
pub fn checkout(files: &[PathBuf], repo: &Path, base: &str, trust: Trust) -> Result<Checkout> {
    if files.iter().filter(|f| *f == Path::new("-")).count() > 1 {
        bail!("`-` can be given only once");
    }
    let temp = tempfile::tempdir()?;
    let mut patches = files
        .iter()
        .map(|f| read(f, temp.path()))
        .collect::<Result<Vec<_>>>()?;
    if patches.len() > 1 {
        patches.retain(|p| {
            if p.empty {
                eprintln!("skipping {}: it has no changes (a cover letter?)", p.name);
            }
            !p.empty
        });
        if patches.is_empty() {
            bail!("none of the files has a patch");
        }
    }

    let base_rev = rev_parse(repo, base)?;
    let bare = git_output(repo, &["rev-parse", "--is-bare-repository"])? == "true";
    let (top, prefix) = if bare {
        (std::fs::canonicalize(repo)?, String::new())
    } else {
        (
            git_output(repo, &["rev-parse", "--show-toplevel"])?.into(),
            git_output(repo, &["rev-parse", "--show-prefix"])?,
        )
    };
    let name = match &patches[..] {
        [one] => one.name.clone(),
        several => format!("{} patches", several.len()),
    };
    eprintln!(
        "applying {name} to {base} ({}) of {}",
        short(&base_rev),
        top.display()
    );

    let clone = temp.path().join("patched");
    let clone_str = clone.to_str().context("temporary path is not UTF-8")?;
    eprintln!("cloning the repository into {clone_str} (shared: the repository is not changed)…");
    git_output(
        temp.path(),
        &[
            "clone",
            "--quiet",
            "--shared",
            "--no-checkout",
            top.to_str().context("repository path is not UTF-8")?,
            clone_str,
        ],
    )?;
    without_filters(&clone)?;
    eprintln!("checking out {}…", short(&base_rev));
    git_output(&clone, &["checkout", "--quiet", "--detach", &base_rev])?;

    let mut revs = vec![base_rev.clone()];
    let mut infos = Vec::new();
    for (i, patch) in patches.iter().enumerate() {
        let onto = match i {
            0 => format!("{base} ({})", short(&base_rev)),
            _ => format!("{base} ({}) with the patches before it", short(&base_rev)),
        };
        let of = match patches.len() {
            1 => String::new(),
            n => format!("[{}/{n}] {}: ", i + 1, patch.name),
        };
        eprint!("{of}");
        apply_patch(&clone, patch).with_context(|| {
            let order = if patches.len() > 1 {
                "; the patches are applied in the order they are given"
            } else {
                ""
            };
            format!(
                "{} does not apply to {onto}; pick the revision it was made on with \
                 `--base`{order}",
                patch.name
            )
        })?;
        let rev = git_output(&clone, &["rev-parse", "HEAD"])?;
        infos.push(info(&clone, patch, &revs[i], &rev)?);
        revs.push(rev);
    }
    let head_rev = revs.last().expect("starts with the base");
    eprintln!(
        "applied: comparing {} with {}",
        short(&base_rev),
        short(head_rev)
    );

    let steps: Vec<&str> = revs[1..].iter().map(String::as_str).collect();
    let mut checkout = Checkout::from_git_steps(&clone.join(&prefix), &base_rev, &steps, trust)?;
    let within = match prefix.trim_end_matches('/') {
        "" => String::new(),
        p => format!(" in {p}"),
    };
    checkout.title = format!("{name} on {base}{within}");
    checkout.base_label = format!("{base} ({})", short(&base_rev));
    checkout.head_label = format!("{base} + {name}");
    // Review marks are kept per patch file and repository. A patch of a
    // series has the same ones as on a page of its own.
    let top = top.to_string_lossy();
    let project = |keys: &[&str]| {
        let mut parts = vec!["patch", &*top, &*prefix];
        parts.extend(keys);
        project_key(&parts)
    };
    let keys: Vec<&str> = patches.iter().map(|p| p.key.as_str()).collect();
    checkout.project = Some(project(&keys));
    for ((step, info), key) in checkout.steps.iter_mut().zip(infos).zip(&keys) {
        step.patch = info;
        step.project = Some(project(&[key]));
    }
    // The clone must outlive the one `from_git_steps` made of it.
    checkout._temp.push(temp);
    Ok(checkout)
}

/// Applies a patch file to the checked out commit of `clone`, and commits
/// it.
fn apply_patch(clone: &Path, patch: &PatchFile) -> Result<()> {
    let git = |args: &[&str]| git_output(clone, &[&IDENTITY[..], args].concat());
    let path = patch.path.to_str().context("patch path is not UTF-8")?;
    match patch.format {
        Format::Mail { commits } => {
            let s = if commits == 1 { "" } else { "s" };
            eprintln!("applying {commits} commit{s} with `git am`…");
            apply(clone, &["am", "--quiet", path])
        }
        Format::Diff => {
            eprintln!("applying the diff with `git apply` and committing it…");
            apply(clone, &["apply", path])?;
            git(&["add", "--all"])?;
            if git(&["status", "--porcelain"])?.is_empty() {
                bail!("{} changes nothing", patch.name);
            }
            git(&["commit", "--quiet", "--no-verify", "-m", &patch.name])?;
            Ok(())
        }
    }
}

/// What the page says about a patch: its commit's message and author if it
/// made exactly one, between `before` and `after`.
fn info(clone: &Path, patch: &PatchFile, before: &str, after: &str) -> Result<model::Patch> {
    let range = format!("{before}..{after}");
    let commits = git_output(clone, &["rev-list", "--count", &range])?;
    if patch.format == Format::Diff || commits != "1" {
        return Ok(model::Patch {
            file: patch.name.clone(),
            title: patch.name.clone(),
            ..Default::default()
        });
    }
    let field = |format: &str| git_output(clone, &["log", "-1", format, after]);
    Ok(model::Patch {
        file: patch.name.clone(),
        title: field("--format=%s")?,
        message: field("--format=%b")?,
        author: field("--format=%an")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_emails_from_diffs() {
        let sha = "4f0e5c2d9a1b3c4d5e6f708192a3b4c5d6e7f809";
        let two = format!(
            "From {sha} Mon Sep 17 00:00:00 2001\nFrom: A <a@a>\nSubject: [PATCH 1/2] x\n\n\
             ---\ndiff --git a/x b/x\n\nFrom {sha} Mon Sep 17 00:00:00 2001\nFrom: A <a@a>\n"
        );
        assert_eq!(format_of(&two), Format::Mail { commits: 2 });
        assert_eq!(
            format_of("From: A <a@a>\nSubject: x\n\n---\ndiff --git a/x b/x\n"),
            Format::Mail { commits: 1 }
        );
        assert_eq!(
            format_of("diff --git a/x b/x\n--- a/x\n+++ b/x\n"),
            Format::Diff
        );
        assert_eq!(
            format_of("commit 123\nAuthor: A\n\ndiff --git a/x b/x\n"),
            Format::Diff
        );
    }

    /// Both kinds of patch files apply, and the repository is unchanged.
    #[test]
    fn applies_patches_without_changing_the_repository() {
        let repo = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        git(&["init", "-q", "-b", "main"]);
        write("a.rs", "fn a() {}\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);
        write("a.rs", "fn a() { b() }\n");
        git(&["commit", "-q", "-am", "one"]);
        write("b.rs", "fn b() {}\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "two"]);
        let mail = out.path().join("two.patch");
        std::fs::write(&mail, git(&["format-patch", "--stdout", "HEAD~2"]) + "\n").unwrap();
        let diff = out.path().join("two.diff");
        std::fs::write(&diff, git(&["diff", "HEAD~2", "HEAD"]) + "\n").unwrap();
        git(&["reset", "-q", "--hard", "HEAD~2"]);
        let head = git(&["rev-parse", "HEAD"]);
        let refs = git(&["show-ref"]);
        let objects = git(&["count-objects", "-v"]);

        for (file, commits) in [(&mail, 2), (&diff, 1)] {
            let c = checkout(std::slice::from_ref(file), r, "HEAD", Trust::Untrusted).unwrap();
            let paths: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
            assert_eq!(paths, ["a.rs", "b.rs"], "{}", file.display());
            assert_eq!(
                std::fs::read_to_string(c.head_dir.join("a.rs")).unwrap(),
                "fn a() { b() }\n"
            );
            let g = c.git.as_ref().unwrap();
            let count = git_output(
                &g.dir,
                &["rev-list", "--count", &format!("{}..{}", g.base, g.head)],
            )
            .unwrap();
            assert_eq!(count, commits.to_string());
            assert_eq!(c.base_label, format!("HEAD ({})", short(&head)));
        }
        assert_eq!(git(&["rev-parse", "HEAD"]), head);
        assert_eq!(git(&["show-ref"]), refs);
        assert_eq!(git(&["count-objects", "-v"]), objects);
        assert_eq!(git(&["status", "--porcelain"]), "");

        // On a revision it wasn't made for.
        write("a.rs", "fn a() { c() }\n");
        git(&["commit", "-q", "-am", "other"]);
        let Err(e) = checkout(std::slice::from_ref(&mail), r, "HEAD", Trust::Untrusted) else {
            panic!("applied to the wrong revision");
        };
        assert!(format!("{e:#}").contains("does not apply"), "{e:#}");
        assert!(checkout(std::slice::from_ref(&diff), r, "HEAD~1", Trust::Untrusted).is_ok());
    }

    /// Several files apply on top of each other, and each one's comparison
    /// shows only its own change, also of an item that two of them change.
    #[test]
    fn a_series_has_a_comparison_per_patch() {
        let repo = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        git(&["init", "-q", "-b", "main"]);
        std::fs::create_dir(r.join("src")).unwrap();
        write(
            "Cargo.toml",
            "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write("src/lib.rs", "pub fn a() -> u32 {\n    1\n}\n\nfn b() {}\n");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);
        write("src/lib.rs", "pub fn a() -> u32 {\n    2\n}\n\nfn b() {}\n");
        git(&["commit", "-q", "-am", "Return two", "-m", "One was wrong."]);
        write("src/lib.rs", "pub fn a() -> u32 {\n    3\n}\n\nfn b() {}\n");
        git(&["commit", "-q", "-am", "Return three"]);
        let dir = out.path().to_str().unwrap();
        git(&["format-patch", "-q", "--cover-letter", "-o", dir, "HEAD~2"]);
        write("src/lib.rs", "pub fn a() -> u32 {\n    3\n}\n");
        std::fs::write(out.path().join("0003.diff"), git(&["diff"]) + "\n").unwrap();
        git(&["reset", "-q", "--hard", "HEAD~2"]);
        let mut files: Vec<PathBuf> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        // The cover letter, two emails and a diff.
        assert_eq!(files.len(), 4, "{files:?}");

        let c = checkout(&files, r, "HEAD", Trust::Untrusted).unwrap();
        assert_eq!(c.title, "3 patches on HEAD");
        let how = crate::Settings {
            semantic: false,
            trust: Trust::Untrusted,
            target_dir: None,
            save_head: None,
            since_analysis: None,
            #[cfg(feature = "semantic")]
            loaded: Default::default(),
        };
        let (whole, patches) = crate::analyze_series(&c, &how);
        let diff = |o: &model::Output, id: &str| -> Vec<String> {
            o.items.get(id).map_or(Vec::new(), |it| {
                it.source
                    .iter()
                    .filter(|l| matches!(l.0, '+' | '-'))
                    .map(|l| format!("{}{}", l.0, l.1.trim()))
                    .collect()
            })
        };
        assert_eq!(diff(&whole, "c::a"), ["-1", "+3"]);
        assert_eq!(diff(&patches[0], "c::a"), ["-1", "+2"]);
        assert_eq!(diff(&patches[1], "c::a"), ["-2", "+3"]);
        assert!(diff(&patches[2], "c::a").is_empty());
        assert_eq!(patches[2].items["c::b"].status, model::Status::Removed);
        assert_eq!(patches[1].items["c::b"].status, model::Status::Unchanged);

        let series = patches[0].meta.series.as_ref().unwrap();
        assert_eq!(series.current, Some(0));
        let titles: Vec<_> = series.patches.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["Return two", "Return three", "0003.diff"]);
        assert_eq!(series.patches[0].message, "One was wrong.");
        // Each patch keeps the marks it has on a page of its own.
        let alone = checkout(&files[1..2], r, "HEAD", Trust::Untrusted).unwrap();
        assert!(alone.steps.is_empty());
        assert_eq!(alone.project, patches[0].meta.project);
        assert_ne!(alone.project, whole.meta.project);

        // The page holds only what differs, and gets back all of it.
        let json = |o: &model::Output| serde_json::to_value(o).unwrap();
        for p in &patches {
            let delta = model::OutputDelta::new(&whole, p.clone());
            let text = serde_json::to_string(&delta).unwrap();
            let delta: model::OutputDelta = serde_json::from_str(&text).unwrap();
            assert_eq!(json(&delta.apply(whole.clone())), json(p));
        }

        // In the wrong order.
        let Err(e) = checkout(
            &[files[2].clone(), files[1].clone()],
            r,
            "HEAD",
            Trust::Untrusted,
        ) else {
            panic!("applied in the wrong order");
        };
        let e = format!("{e:#}");
        assert!(e.contains("0002-Return-three.patch does not apply"), "{e}");
        assert!(e.contains("in the order they are given"), "{e}");
    }
}
