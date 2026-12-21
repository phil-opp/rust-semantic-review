//! `patch`: a patch file applied to a revision of a local repository,
//! compared with that revision.
//!
//! The patch is applied in a shared clone in a temporary directory, so the
//! repository, its working tree and its refs stay as they are. Each step is
//! printed on stderr.

use crate::source::{Checkout, Trust, git_output, project_key, rev_parse, short, without_filters};
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::Path;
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

/// Applies `file` (`-` for stdin) to `base` of `repo` and compares the
/// result with `base`. `repo` may be a subdirectory of the repository, as
/// for `git`: the patch still applies to the whole repository, but only
/// that subdirectory is analyzed.
pub fn checkout(file: &Path, repo: &Path, base: &str, trust: Trust) -> Result<Checkout> {
    let temp = tempfile::tempdir()?;
    let (patch, name, text) = if file == Path::new("-") {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("could not read the patch from stdin")?;
        let path = temp.path().join("stdin.patch");
        std::fs::write(&path, &text)?;
        (path, "stdin".to_string(), text)
    } else {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("could not read {}", file.display()))?;
        // git runs in the clone: a relative path would point into it.
        let path = std::fs::canonicalize(file)?;
        let name = file.file_name().map_or_else(
            || file.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        (path, name, text)
    };
    let format = format_of(&text);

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

    let git = |args: &[&str]| git_output(&clone, &[&IDENTITY[..], args].concat());
    let patch_str = patch.to_str().context("patch path is not UTF-8")?;
    let does_not_apply = || {
        format!(
            "{name} does not apply to {base} ({}); pick the revision it was made \
             on with `--base`",
            short(&base_rev)
        )
    };
    match format {
        Format::Mail { commits } => {
            let s = if commits == 1 { "" } else { "s" };
            eprintln!("applying {commits} commit{s} with `git am`…");
            apply(&clone, &["am", "--quiet", patch_str]).with_context(does_not_apply)?;
        }
        Format::Diff => {
            eprintln!("applying the diff with `git apply` and committing it…");
            apply(&clone, &["apply", patch_str]).with_context(does_not_apply)?;
            git(&["add", "--all"])?;
            if git(&["status", "--porcelain"])?.is_empty() {
                bail!("{name} changes nothing");
            }
            git(&["commit", "--quiet", "--no-verify", "-m", &name])?;
        }
    }
    let head_rev = git_output(&clone, &["rev-parse", "HEAD"])?;
    eprintln!(
        "applied: comparing {} with {}",
        short(&base_rev),
        short(&head_rev)
    );

    let mut checkout = Checkout::from_git(&clone.join(&prefix), &base_rev, &head_rev, trust)?;
    let within = match prefix.trim_end_matches('/') {
        "" => String::new(),
        p => format!(" in {p}"),
    };
    checkout.title = format!("{name} on {base}{within}");
    checkout.base_label = format!("{base} ({})", short(&base_rev));
    checkout.head_label = format!("{base} + {name}");
    // Review marks are kept per patch file and repository.
    let source = if file == Path::new("-") {
        "-".to_string()
    } else {
        patch.to_string_lossy().into_owned()
    };
    checkout.project = Some(project_key(&[
        "patch",
        &top.to_string_lossy(),
        &prefix,
        &source,
    ]));
    // The clone must outlive the one `from_git` made of it.
    checkout._temp.push(temp);
    Ok(checkout)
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
            let c = checkout(file, r, "HEAD", Trust::Untrusted).unwrap();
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
        let Err(e) = checkout(&mail, r, "HEAD", Trust::Untrusted) else {
            panic!("applied to the wrong revision");
        };
        assert!(format!("{e:#}").contains("does not apply"), "{e:#}");
        assert!(checkout(&diff, r, "HEAD~1", Trust::Untrusted).is_ok());
    }
}
