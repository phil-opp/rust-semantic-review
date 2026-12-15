//! The range diff of a pull request's commits after a rebase, a merge of
//! the base branch or a force push (`pr --since`): `git range-diff` between
//! the commits an earlier page showed and the current ones, for the page's
//! overview (see the viewer's `range_diff.rs`). It shows which commits are
//! unchanged, changed (with the diff of their diffs and of their messages),
//! new or dropped.

use crate::source::git_output;
use anyhow::Result;
use model::{CommitChange, CommitPair, RangeDiff};
use std::path::Path;

/// How many commits `git range-diff` paired up and how.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    pub unchanged: usize,
    pub changed: usize,
    pub new: usize,
    pub dropped: usize,
}

/// The range diff between `prev`, an earlier commit of the PR, and `head`,
/// each with its merge base with `branch` (`base` for `head`). `None` when
/// the PR only got new commits on the same base since `prev`: then the page
/// of the changes since `prev` shows them all, and a range diff would only
/// repeat them.
pub fn compute(
    git_dir: &Path,
    prev: &str,
    branch: &str,
    base: &str,
    head: &str,
) -> Result<Option<RangeDiff>> {
    let old_base = git_output(git_dir, &["merge-base", branch, prev])?;
    let fast_forward = git_output(git_dir, &["merge-base", "--is-ancestor", prev, head]).is_ok();
    if old_base == base && fast_forward {
        return Ok(None);
    }
    let text = git_output(
        git_dir,
        &[
            "range-diff",
            "--no-color",
            "--abbrev=40",
            &format!("{old_base}..{prev}"),
            &format!("{base}..{head}"),
        ],
    )?;
    Ok(Some(RangeDiff {
        old_base,
        old_head: prev.to_string(),
        new_base: base.to_string(),
        new_head: head.to_string(),
        pairs: parse(&text),
    }))
}

/// The pairs of `git range-diff`'s output, each with the lines below it.
fn parse(text: &str) -> Vec<CommitPair> {
    let mut pairs: Vec<CommitPair> = Vec::new();
    for line in text.lines() {
        if let Some(p) = pair(line) {
            pairs.push(CommitPair {
                old: p.old.map(str::to_string),
                new: p.new.map(str::to_string),
                change: match p.mark {
                    '=' => CommitChange::Unchanged,
                    '!' => CommitChange::Changed,
                    '>' => CommitChange::New,
                    _ => CommitChange::Dropped,
                },
                subject: p.subject.to_string(),
                lines: Vec::new(),
            });
        } else if let Some(last) = pairs.last_mut() {
            // Indented by four spaces.
            last.lines
                .push(line.strip_prefix("    ").unwrap_or(line).to_string());
        }
    }
    pairs
}

/// A line of `git range-diff` that pairs two commits, e.g.
/// `2:  1a2b… ! 2:  3c4d… subject`, where `-:  -------` stands for no
/// commit on that side.
struct Pair<'a> {
    old: Option<&'a str>,
    mark: char,
    new: Option<&'a str>,
    subject: &'a str,
}

fn pair(line: &str) -> Option<Pair<'_>> {
    // One side: `N:` or `-:`, spaces, then a commit id or dashes.
    fn side(s: &str) -> Option<(Option<&str>, &str)> {
        let s = s.trim_start();
        let (num, rest) = s.split_once(':')?;
        if num != "-" && !num.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let rest = rest.trim_start();
        let end = rest.find(' ').unwrap_or(rest.len());
        let id = &rest[..end];
        let id = if num == "-" && id.bytes().all(|b| b == b'-') {
            None
        } else if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(id)
        } else {
            return None;
        };
        Some((id, &rest[end..]))
    }
    if line.starts_with(' ') {
        return None;
    }
    let (old, rest) = side(line)?;
    let mut chars = rest.chars();
    let (Some(' '), Some(mark), Some(' ')) = (chars.next(), chars.next(), chars.next()) else {
        return None;
    };
    if !"=!<>".contains(mark) {
        return None;
    }
    let (new, rest) = side(chars.as_str())?;
    Some(Pair {
        old,
        mark,
        new,
        subject: rest.strip_prefix(' ').unwrap_or(rest),
    })
}

pub fn counts(rd: &RangeDiff) -> Counts {
    let mut c = Counts::default();
    for p in &rd.pairs {
        match p.change {
            CommitChange::Unchanged => c.unchanged += 1,
            CommitChange::Changed => c.changed += 1,
            CommitChange::New => c.new += 1,
            CommitChange::Dropped => c.dropped += 1,
        }
    }
    c
}

/// E.g. "1 commit changed, 1 new, 2 unchanged".
pub fn summary(c: &Counts) -> String {
    let parts: Vec<String> = [
        (c.changed, "changed"),
        (c.new, "new"),
        (c.dropped, "dropped"),
        (c.unchanged, "unchanged"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    match parts.split_first() {
        None => "no commits".into(),
        Some((first, rest)) => {
            let (n, what) = first.split_once(' ').unwrap_or_default();
            // The noun goes with the first number: "1 commit changed".
            let noun = if n == "1" { "commit" } else { "commits" };
            std::iter::once(format!("{n} {noun} {what}"))
                .chain(rest.iter().cloned())
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_and_counts() {
        let text = "\
1:  aaaa111 = 1:  bbbb222 change b
2:  cccc333 ! 2:  dddd444 big file
    @@ Metadata
     ## Commit message ##
    -    big file
    +    big file, reworded
3:  eeee555 < -:  ------- add c
-:  ------- > 3:  ffff666 add n";
        let pairs = parse(text);
        let rd = RangeDiff {
            pairs: pairs.clone(),
            ..Default::default()
        };
        assert_eq!(
            counts(&rd),
            Counts {
                unchanged: 1,
                changed: 1,
                new: 1,
                dropped: 1
            }
        );
        assert_eq!(pairs[1].old.as_deref(), Some("cccc333"));
        assert_eq!(
            pairs[1].lines,
            [
                "@@ Metadata",
                " ## Commit message ##",
                "-    big file",
                "+    big file, reworded"
            ]
        );
        assert_eq!(pairs[3].old, None);
        assert_eq!(pairs[3].subject, "add n");
        let p = pair("10:  aaaa111 ! 9:  bbbb222 a: subject ! 2:  x").unwrap();
        assert_eq!(
            (p.old, p.mark, p.new),
            (Some("aaaa111"), '!', Some("bbbb222"))
        );
        assert_eq!(p.subject, "a: subject ! 2:  x");
        assert!(pair("    -+line 4").is_none());
    }

    /// `compute` after new commits, a rebase and an amended commit.
    #[test]
    fn computed_after_rebases_and_force_pushes_only() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let commit = |name: &str, text: &str, msg: &str| {
            std::fs::write(r.join(name), text).unwrap();
            git(&["add", "."]);
            git(&["commit", "-q", "-m", msg]);
            git(&["rev-parse", "HEAD"])
        };
        let compute = |prev: &str| {
            let head = git(&["rev-parse", "HEAD"]);
            let base = git(&["merge-base", "main", &head]);
            super::compute(r, prev, "main", &base, &head)
                .unwrap()
                .map(|rd| counts(&rd))
        };
        git(&["init", "-q", "-b", "main"]);
        commit("a.txt", "a\n", "base");
        git(&["checkout", "-q", "-b", "pr"]);
        commit("b.txt", "b\n", "add b");
        let first = commit("c.txt", "c\n", "add c");

        // New commits on the same base: no range diff.
        let second = commit("d.txt", "d\n", "add d");
        assert_eq!(compute(&first), None);

        // Rebased onto a newer base: every commit unchanged.
        git(&["checkout", "-q", "main"]);
        commit("m.txt", "m\n", "main 1");
        git(&["checkout", "-q", "pr"]);
        git(&["rebase", "-q", "main"]);
        let rebased = git(&["rev-parse", "HEAD"]);
        let c = compute(&second).unwrap();
        assert_eq!((c.unchanged, c.changed, c.new, c.dropped), (3, 0, 0, 0));

        // The last commit reworded on the same base (a force push).
        git(&["commit", "-q", "--amend", "-m", "add d, reworded"]);
        let c = compute(&rebased).unwrap();
        assert_eq!((c.unchanged, c.changed, c.new, c.dropped), (2, 1, 0, 0));
    }

    #[test]
    fn summaries() {
        let c = |unchanged, changed, new, dropped| Counts {
            unchanged,
            changed,
            new,
            dropped,
        };
        assert_eq!(summary(&c(0, 0, 0, 0)), "no commits");
        assert_eq!(summary(&c(3, 0, 0, 0)), "3 commits unchanged");
        assert_eq!(summary(&c(1, 0, 0, 0)), "1 commit unchanged");
        assert_eq!(
            summary(&c(2, 1, 1, 0)),
            "1 commit changed, 1 new, 2 unchanged"
        );
        assert_eq!(summary(&c(0, 2, 0, 1)), "2 commits changed, 1 dropped");
    }
}
