//! The range diff of the PR's commits since an earlier commit of the PR,
//! after a rebase, a merge of the base branch or a force push: a view of
//! its own (`#/range-diff`), which the PR comment links, so that it shows
//! nothing else. The overview links it with a line below the PR's
//! description.

use crate::code::esc;
use crate::data::Data;
use crate::{App, dom};
use model::{CommitChange, CommitPair, RangeDiff};

/// A changed commit's diff starts open up to this many lines.
const OPEN_LINES: usize = 60;

fn range_diff(d: &Data) -> Option<(&str, &RangeDiff)> {
    let pr = d.out.meta.pr.as_ref()?;
    Some((pr.repo.as_str(), pr.range_diff.as_ref()?))
}

/// E.g. "1 commit changed, 1 new, 2 unchanged".
fn summary(pairs: &[CommitPair]) -> String {
    let n = |c: CommitChange| pairs.iter().filter(|p| p.change == c).count();
    let parts: Vec<(usize, &str)> = [
        (n(CommitChange::Changed), "changed"),
        (n(CommitChange::New), "new"),
        (n(CommitChange::Dropped), "dropped"),
        (n(CommitChange::Unchanged), "unchanged"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .collect();
    let Some(((first, what), rest)) = parts.split_first() else {
        return "no commits".into();
    };
    // The noun goes with the first number: "1 commit changed".
    let noun = if *first == 1 { "commit" } else { "commits" };
    std::iter::once(format!("{first} {noun} {what}"))
        .chain(rest.iter().map(|(n, what)| format!("{n} {what}")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The overview's line that leads to the range diff, with its summary.
pub fn overview_html(d: &Data) -> String {
    let Some((_, rd)) = range_diff(d) else {
        return String::new();
    };
    format!(
        r#"<a class="pr-desc rd-link"{}><b>Range diff</b> <span class="dim">since {} · {}</span> <span class="rd-go">Show ▸</span></a>"#,
        crate::nav::href(&crate::nav::Route::RangeDiff),
        esc(rd.old_head.get(..7).unwrap_or(&rd.old_head)),
        summary(&rd.pairs),
    )
}

/// Shows the range diff view.
pub fn show(app: &App) {
    dom::set_html("view-range-diff", &page_html(&app.d));
}

fn page_html(d: &Data) -> String {
    let Some((repo, rd)) = range_diff(d) else {
        return format!(
            r#"<h1>{}</h1><p class="dim">This page has no range diff: the PR wasn't rebased, merged or force-pushed since the previous page. <a{}>Overview ▸</a></p>"#,
            d.heading_html(),
            crate::nav::href(&crate::nav::Route::Overview(None))
        );
    };
    let commit = |id: &str| {
        format!(
            r#"<a href="https://github.com/{}/commit/{}" target="_blank" rel="noopener"><code>{}</code></a>"#,
            esc(repo),
            esc(id),
            esc(id.get(..7).unwrap_or(id))
        )
    };
    let side = |id: &Option<String>| match id {
        Some(id) => commit(id),
        // As wide as a commit id, as `git range-diff` shows it.
        None => r#"<code class="rd-none" title="no commit">-------</code>"#.to_string(),
    };
    let rows: String = rd
        .pairs
        .iter()
        .map(|p| {
            let (class, mark, what) = match p.change {
                CommitChange::Unchanged => ("same", "=", "unchanged"),
                CommitChange::Changed => ("changed", "!", "changed"),
                CommitChange::New => ("new", "+", "new"),
                CommitChange::Dropped => ("dropped", "−", "dropped"),
            };
            let diff = if p.lines.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<details class="rd-diff"{}><summary>Diff of the two versions <span class="dim">{} lines</span></summary><pre>{}</pre></details>"#,
                    if p.lines.len() <= OPEN_LINES { " open" } else { "" },
                    p.lines.len(),
                    p.lines.iter().map(|l| line_html(l)).collect::<String>()
                )
            };
            format!(
                r#"<li class="rd-pair rd-{class}"><span class="rd-mark" title="{what}">{mark}</span><span class="rd-ids">{} → {}</span> <span class="rd-subj">{}</span> <span class="rd-what">{what}</span>{diff}</li>"#,
                side(&p.old),
                side(&p.new),
                esc(&p.subject)
            )
        })
        .collect();
    format!(
        r#"<h1>{}</h1><h2 class="rd-h">Range diff <span class="h-note">since {} · {}</span> {}</h2><p class="rd-range dim">The PR's commits up to {} (on {}) and up to {} (on {}), as <code>git range-diff</code> pairs them. Merge commits are left out. <a{}>All changes ▸</a></p><ul class="rd-list">{rows}</ul>"#,
        d.heading_html(),
        esc(rd.old_head.get(..7).unwrap_or(&rd.old_head)),
        summary(&rd.pairs),
        crate::help::html(
            "Since the commit that the previous Rust Semantic Review comment showed, the PR was rebased, merged its base branch or was force-pushed. This pairs its commits from then with those now: unchanged, changed (with the diff of the two versions' diffs and messages), new or dropped. The changes since that commit, without the base branch's, are in the page of the changes since then."
        ),
        commit(&rd.old_head),
        commit(&rd.old_base),
        commit(&rd.new_head),
        commit(&rd.new_base),
        crate::nav::href(&crate::nav::Route::Overview(None)),
    )
}

/// A line of the diff of two commits' diffs: its own `-`, `+` or ` `,
/// then the commits' line.
fn line_html(line: &str) -> String {
    let class = match line.chars().next() {
        Some('-') => "del",
        Some('+') => "add",
        Some('@') => "hunk",
        _ if line.trim_start().starts_with("## ") => "head",
        _ => "ctx",
    };
    format!(r#"<span class="rd-{class}">{}</span>"#, esc(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(change: CommitChange) -> CommitPair {
        CommitPair {
            old: Some("a".repeat(40)),
            new: Some("b".repeat(40)),
            change,
            subject: "fix <parser>".into(),
            lines: Vec::new(),
        }
    }

    #[test]
    fn summaries() {
        use CommitChange::*;
        assert_eq!(summary(&[]), "no commits");
        assert_eq!(summary(&[pair(Unchanged)]), "1 commit unchanged");
        assert_eq!(
            summary(&[pair(Unchanged), pair(New), pair(Changed), pair(Unchanged)]),
            "1 commit changed, 1 new, 2 unchanged"
        );
        assert_eq!(
            summary(&[pair(Changed), pair(Changed), pair(Dropped)]),
            "2 commits changed, 1 dropped"
        );
    }

    #[test]
    fn diff_lines_are_classed_by_their_own_marker() {
        assert_eq!(
            line_html("-+line 4"),
            r#"<span class="rd-del">-+line 4</span>"#
        );
        assert_eq!(
            line_html("++line four"),
            r#"<span class="rd-add">++line four</span>"#
        );
        assert_eq!(
            line_html("@@ Metadata"),
            r#"<span class="rd-hunk">@@ Metadata</span>"#
        );
        assert_eq!(
            line_html(" ## src/a.rs ##"),
            r#"<span class="rd-head"> ## src/a.rs ##</span>"#
        );
        assert_eq!(
            line_html(" <x>"),
            r#"<span class="rd-ctx"> &lt;x&gt;</span>"#
        );
    }
}
