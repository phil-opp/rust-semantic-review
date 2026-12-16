//! The range diff of a pull request's commits after a rebase (`pr
//! --since`): `git range-diff` between
//! the commits an earlier page showed and the current ones, as a page of
//! its own. It shows which commits are unchanged, changed (with the diff of
//! their diffs and of their messages), new or dropped.

use crate::source::git_output;
use anyhow::Result;
use std::fmt::Write as _;
use std::path::Path;

/// The output of `git range-diff` and the commits it compares.
pub struct RangeDiff {
    /// `owner/repo`, for links to the commits.
    pub repo: String,
    /// The PR's number.
    pub number: u64,
    /// The earlier commit's merge base and the earlier commit, in full.
    pub old_base: String,
    pub old_head: String,
    /// The merge base and the head now.
    pub new_base: String,
    pub new_head: String,
    /// `git range-diff`'s output, without colors and with full commit ids.
    pub text: String,
}

/// How many commits `git range-diff` paired up and how.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    pub unchanged: usize,
    pub changed: usize,
    pub new: usize,
    pub dropped: usize,
}

/// The range diff between `prev`, an earlier commit of the PR, and `head`,
/// each with its merge base with `branch` (`base` for `head`). `None`
/// unless the PR was rebased since `prev`: onto another base, and `prev` is
/// no longer in its history. After new commits, a merge of the base branch
/// or a force push onto the same base, the page of the changes since
/// `prev` shows what changed.
pub fn compute(
    git_dir: &Path,
    repo: &str,
    number: u64,
    prev: &str,
    branch: &str,
    base: &str,
    head: &str,
) -> Result<Option<RangeDiff>> {
    let old_base = git_output(git_dir, &["merge-base", branch, prev])?;
    let fast_forward = git_output(git_dir, &["merge-base", "--is-ancestor", prev, head]).is_ok();
    if old_base == base || fast_forward {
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
        repo: repo.to_string(),
        number,
        old_base,
        old_head: prev.to_string(),
        new_base: base.to_string(),
        new_head: head.to_string(),
        text,
    }))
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

pub fn counts(text: &str) -> Counts {
    let mut c = Counts::default();
    for p in text.lines().filter_map(pair) {
        match p.mark {
            '=' => c.unchanged += 1,
            '!' => c.changed += 1,
            '>' => c.new += 1,
            _ => c.dropped += 1,
        }
    }
    c
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn short(id: &str) -> &str {
    &id[..id.len().min(7)]
}

/// The range diff as a self-contained page.
pub fn page(rd: &RangeDiff) -> String {
    let commit = |id: &str| {
        format!(
            r#"<a href="https://github.com/{}/commit/{}"><code>{}</code></a>"#,
            esc(&rd.repo),
            esc(id),
            esc(short(id))
        )
    };
    let c = counts(&rd.text);
    let mut body = String::new();
    let mut open = false;
    for line in rd.text.lines() {
        if let Some(p) = pair(line) {
            if open {
                body.push_str("</pre>");
                open = false;
            }
            let (class, what) = match p.mark {
                '=' => ("same", "unchanged"),
                '!' => ("changed", "changed"),
                '>' => ("new", "new"),
                _ => ("dropped", "dropped"),
            };
            let side = |id: Option<&str>| id.map(commit).unwrap_or_else(|| "—".into());
            let _ = write!(
                body,
                r#"<div class="pair {class}"><span class="mark" title="{what}">{}</span> {} → {} <span class="subject">{}</span> <span class="what">{what}</span></div>"#,
                esc(&p.mark.to_string()),
                side(p.old),
                side(p.new),
                esc(p.subject),
            );
            continue;
        }
        if !open {
            body.push_str("<pre>");
            open = true;
        }
        // The diff of the two commits' diffs, indented by four spaces:
        // its own `-`, `+` or ` ` comes first, then the commits' lines.
        let inner = line.strip_prefix("    ").unwrap_or(line);
        let class = match inner.chars().next() {
            Some('-') => "del",
            Some('+') => "add",
            Some('@') => "hunk",
            _ if inner.trim_start().starts_with("## ") => "head",
            _ => "ctx",
        };
        // Block spans: a newline between them would add a blank line.
        let _ = write!(body, r#"<span class="{class}">{}</span>"#, esc(inner));
    }
    if open {
        body.push_str("</pre>");
    }
    if body.is_empty() {
        body.push_str("<p>The PR has no commits of its own on either side.</p>");
    }
    let title = format!("Range diff of {}#{}", rd.repo, rd.number);
    let pr_url = format!("https://github.com/{}/pull/{}", rd.repo, rd.number);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>{STYLE}</style>
</head>
<body>
<h1>Range diff of <a href="{pr_url}">{repo}#{number}</a></h1>
<p>The PR's commits up to {old_head} (on {old_base}) compared with those up to {new_head} (on {new_base}), as <code>git range-diff</code> pairs them: {summary}. Merge commits are left out.</p>
<p class="legend"><span class="same"><span class="mark">=</span> unchanged</span> <span class="changed"><span class="mark">!</span> changed</span> <span class="dropped"><span class="mark">&lt;</span> dropped</span> <span class="new"><span class="mark">&gt;</span> new</span></p>
{body}
</body>
</html>
"#,
        title = esc(&title),
        pr_url = esc(&pr_url),
        repo = esc(&rd.repo),
        number = rd.number,
        old_head = commit(&rd.old_head),
        old_base = commit(&rd.old_base),
        new_head = commit(&rd.new_head),
        new_base = commit(&rd.new_base),
        summary = esc(&summary(&c)),
    )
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

const STYLE: &str = r#"
:root { color-scheme: light dark; --changed: #9a6700; --add: #1a7f37; --del: #cf222e; --add-bg: #dafbe1; --del-bg: #ffebe9; --muted: #59636e; --line: #d1d9e0; }
@media (prefers-color-scheme: dark) {
  :root { --changed: #d29922; --add: #3fb950; --del: #f85149; --add-bg: #12261e; --del-bg: #2d1214; --muted: #9198a1; --line: #3d444d; }
}
body { font: 15px/1.5 system-ui, sans-serif; max-width: 70rem; margin: 2rem auto; padding: 0 1rem; }
h1 { font-size: 1.3rem; }
a { color: inherit; }
code, pre { font: 13px/1.45 ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
.legend { color: var(--muted); }
.legend > span { margin-right: 1rem; white-space: nowrap; }
.pair { margin-top: 1rem; padding: .3rem 0; border-top: 1px solid var(--line); }
.mark { display: inline-block; width: 1.4em; text-align: center; font-weight: bold; border-radius: 3px; }
.subject { font-weight: 600; }
.what { color: var(--muted); font-size: .9em; }
.same .mark { color: var(--muted); }
.changed .mark { color: var(--changed); }
.new .mark { color: var(--add); }
.dropped .mark { color: var(--del); }
pre { margin: .3rem 0 0; padding: .5rem 0; overflow-x: auto; border: 1px solid var(--line); border-radius: 6px; }
/* A hanging indent keeps the two diff markers in a column of their own
   when a long line wraps. */
pre > span { display: block; min-height: 1.45em; padding: 0 .8rem 0 calc(.8rem + 2ch); text-indent: -2ch; white-space: pre-wrap; overflow-wrap: anywhere; }
.add { background: var(--add-bg); color: var(--add); }
.del { background: var(--del-bg); color: var(--del); }
.hunk { color: var(--muted); }
.head { font-weight: 600; }
"#;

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
        assert_eq!(
            counts(text),
            Counts {
                unchanged: 1,
                changed: 1,
                new: 1,
                dropped: 1
            }
        );
        let p = pair("10:  aaaa111 ! 9:  bbbb222 a: subject ! 2:  x").unwrap();
        assert_eq!(
            (p.old, p.mark, p.new),
            (Some("aaaa111"), '!', Some("bbbb222"))
        );
        assert_eq!(p.subject, "a: subject ! 2:  x");
        assert!(pair("    -+line 4").is_none());
    }

    /// `compute` after new commits, rebases, a reworded commit and a merge.
    #[test]
    fn computed_after_rebases_only() {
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
            super::compute(r, "o/r", 1, prev, "main", &base, &head)
                .unwrap()
                .map(|rd| counts(&rd.text))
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

        // The last commit reworded on the same base (a force push): no
        // rebase.
        git(&["commit", "-q", "--amend", "-m", "add d, reworded"]);
        assert_eq!(compute(&rebased), None);

        // Rebased again, with the last commit reworded.
        let reworded = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        commit("n.txt", "n\n", "main 2");
        git(&["checkout", "-q", "pr"]);
        git(&["rebase", "-q", "main"]);
        git(&["commit", "-q", "--amend", "-m", "add d, reworded again"]);
        let c = compute(&reworded).unwrap();
        assert_eq!((c.unchanged, c.changed, c.new, c.dropped), (2, 1, 0, 0));

        // The base branch merged into the PR: no rebase.
        let before_merge = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        commit("o.txt", "o\n", "main 3");
        git(&["checkout", "-q", "pr"]);
        git(&["merge", "-q", "--no-edit", "main"]);
        assert_eq!(compute(&before_merge), None);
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
