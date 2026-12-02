//! Posting a review to the pull request.
//!
//! The page is a static file without any access to GitHub, and it must not
//! hold a token: anyone who can open the page could read it. So the page
//! only writes the review down, in the form GitHub's API for creating a
//! review takes (`POST /repos/{owner}/{repo}/pulls/{number}/reviews`), and
//! the reviewer posts it with their own GitHub CLI login. The review can
//! also be copied as Markdown, to paste as an ordinary comment. A page
//! built with a review backend (`review-backend/` in the repository) also
//! has a "Post review" button, which sends the review there in a new tab:
//! the backend shows it in full and posts it with the reviewer's GitHub
//! account once they confirm, with a token that only it ever holds.
//!
//! A comment goes on lines of its item that GitHub's diff shows: on a
//! hunk, or an item with one change, from that change's first added
//! line to its last one in the same hunk of GitHub's diff (else its
//! removed lines); on other items, their first added line, else their
//! first removed line, else a line of context. GitHub rejects the whole
//! review if a comment is on a line its diff doesn't show, so the lines
//! come from the file's own diff (the changed lines with 3 lines of
//! context, as GitHub shows them). Comments that fit on no line go into
//! the review's text, and the command falls back to putting all of them
//! there if GitHub rejects the review anyway.

use crate::code::esc;
use crate::data::Data;
use crate::review::{self, Mark, Note, Verdict};
use model::{ChangedFile, Item, PrMeta, SourceLine, Status};
use serde_json::{Value, json};

/// Where a comment goes in GitHub's diff: one line, or the lines from
/// `start_line` to `line`, on one side unless `start_side` says the first
/// line is on the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loc {
    pub path: String,
    pub line: usize,
    /// The first line of a comment on several lines.
    pub start_line: Option<usize>,
    /// `RIGHT` for the PR's version of a line, `LEFT` for the base's.
    pub side: &'static str,
    /// The side of `start_line`, if it isn't `side`: a comment from a
    /// removed line to an added one.
    pub start_side: Option<&'static str>,
}

impl Loc {
    /// The first line it covers.
    pub fn first(&self) -> usize {
        self.start_line.unwrap_or(self.line)
    }

    /// The side of its first line.
    pub fn first_side(&self) -> &'static str {
        self.start_side.unwrap_or(self.side)
    }

    /// "line 10", "lines 10–14", or "base line 10 to line 12" when it
    /// starts on the other side.
    pub fn lines(&self) -> String {
        match (self.start_line, self.start_side) {
            (Some(s), Some(_)) => format!("base line {s} to line {}", self.line),
            (Some(s), None) => format!("lines {s}–{}", self.line),
            (None, _) => format!("line {}", self.line),
        }
    }
}

/// A line of a file's diff as GitHub shows it: its tag, its line number
/// in the base and in the PR (only one of them counts for `+` and `-`
/// lines), and which hunk of the diff it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    tag: char,
    old: usize,
    new: usize,
    hunk: usize,
}

impl Row {
    /// Its line number on the side its tag is on (the PR's for context).
    fn num(&self) -> usize {
        if self.tag == '-' { self.old } else { self.new }
    }
}

/// Lines of context around a change, as GitHub shows them.
const CONTEXT: usize = 3;

/// The rows of a diff with its `@` lines.
fn numbered(hunks: &[SourceLine]) -> Vec<Row> {
    let (mut o, mut n) = (0, 0);
    let mut hunk = 0;
    let mut out = Vec::new();
    for l in hunks {
        let tag = match l.0 {
            '@' => {
                let mut it = l.1.split(' ').filter_map(|x| x.parse::<usize>().ok());
                o = it.next().unwrap_or(1);
                n = it.next().unwrap_or(1);
                hunk += usize::from(!out.is_empty());
                continue;
            }
            '+' | '-' => l.0,
            _ => ' ',
        };
        out.push(Row {
            tag,
            old: o,
            new: n,
            hunk,
        });
        o += usize::from(tag != '+');
        n += usize::from(tag != '-');
    }
    out
}

/// The rows of a diff from the numbers of its added lines (in the PR) and
/// removed lines (in the base): the unchanged lines between follow from
/// them, and get cut into hunks as GitHub does, with `CONTEXT` lines
/// around each change. Changes with up to twice that between them share
/// a hunk.
fn rows_of_lines(added: &[u32], removed: &[u32]) -> Vec<Row> {
    let (mut a, mut r) = (added.to_vec(), removed.to_vec());
    a.sort_unstable();
    r.sort_unstable();
    let (a, r) = (&a[..], &r[..]);
    let (mut i, mut j) = (0, 0);
    let (mut o, mut n) = (1, 1);
    let mut hunk = 0;
    let mut seen = false;
    let mut out = Vec::new();
    let push = |out: &mut Vec<Row>, tag, o, n, hunk| {
        out.push(Row {
            tag,
            old: o,
            new: n,
            hunk,
        })
    };
    loop {
        // Skip numbers out of order (only in broken data).
        while i < r.len() && (r[i] as usize) < o {
            i += 1;
        }
        while j < a.len() && (a[j] as usize) < n {
            j += 1;
        }
        // Removed lines first, as in a unified diff.
        if i < r.len() && r[i] as usize == o {
            push(&mut out, '-', o, n, hunk);
            (o, i, seen) = (o + 1, i + 1, true);
            continue;
        }
        if j < a.len() && a[j] as usize == n {
            push(&mut out, '+', o, n, hunk);
            (n, j, seen) = (n + 1, j + 1, true);
            continue;
        }
        // Unchanged lines up to the next change.
        let to_r = r.get(i).map_or(usize::MAX, |&x| x as usize - o);
        let to_a = a.get(j).map_or(usize::MAX, |&x| x as usize - n);
        let k = to_r.min(to_a);
        let before = if seen { k.min(CONTEXT) } else { 0 };
        for _ in 0..before {
            push(&mut out, ' ', o, n, hunk);
            (o, n) = (o + 1, n + 1);
        }
        if k == usize::MAX {
            break;
        }
        let after = (k - before).min(CONTEXT);
        let skipped = k - before - after;
        if skipped > 0 && seen {
            hunk += 1;
        }
        (o, n) = (o + skipped, n + skipped);
        for _ in 0..after {
            push(&mut out, ' ', o, n, hunk);
            (o, n) = (o + 1, n + 1);
        }
    }
    out
}

/// The lines of a file that GitHub's diff shows. For an analyzed file,
/// whose hunks only hold the changes outside items, they follow from the
/// numbers of all its changed lines.
fn diff_rows(f: &ChangedFile) -> Vec<Row> {
    if f.added_lines.is_empty() && f.removed_lines.is_empty() {
        numbered(&f.hunks)
    } else {
        rows_of_lines(&f.added_lines, &f.removed_lines)
    }
}

/// The rows of the diff of `path`.
fn rows_of(files: &[ChangedFile], path: &str) -> Vec<Row> {
    files
        .iter()
        .find(|f| f.path == path)
        .map(diff_rows)
        .unwrap_or_default()
}

fn side_of(tag: char) -> &'static str {
    if tag == '-' { "LEFT" } else { "RIGHT" }
}

/// The first of `lines` (sorted) with the tag `tag` that the diff shows.
fn first_of(rows: &[Row], path: &str, tag: char, lines: &[usize]) -> Option<Loc> {
    rows.iter()
        .filter(|r| r.tag == tag && lines.binary_search(&r.num()).is_ok())
        .min_by_key(|r| r.num())
        .map(|r| Loc {
            path: path.to_string(),
            line: r.num(),
            start_line: None,
            side: side_of(tag),
            start_side: None,
        })
}

/// The lines `lines` (sorted) with the tag `tag` cover, from the first
/// one the diff shows to the last one in the same hunk of the diff:
/// GitHub takes a comment on several lines only within one hunk.
fn span_of(rows: &[Row], path: &str, tag: char, lines: &[usize]) -> Option<Loc> {
    let shown: Vec<&Row> = rows
        .iter()
        .filter(|r| r.tag == tag && lines.binary_search(&r.num()).is_ok())
        .collect();
    let first = shown.iter().min_by_key(|r| r.num())?;
    let last = shown
        .iter()
        .filter(|r| r.hunk == first.hunk)
        .map(|r| r.num())
        .max()
        .unwrap_or(first.num());
    Some(Loc {
        path: path.to_string(),
        line: last,
        start_line: (last > first.num()).then_some(first.num()),
        side: side_of(tag),
        start_side: None,
    })
}

/// The line a comment on a file outside the Rust analysis goes on: the
/// first added line of its first change, else that change's first removed
/// line. The PR's lines come first, as for a hunk (see `hunk_loc`), so
/// that a comment on a changed line is on its new version.
pub fn file_loc(f: &ChangedFile) -> Option<Loc> {
    let rows = numbered(&f.hunks);
    let start = rows.iter().position(|r| r.tag != ' ')?;
    let change: Vec<&Row> = rows[start..]
        .iter()
        .take_while(|r| r.tag != ' ' && r.hunk == rows[start].hunk)
        .collect();
    let r = change.iter().find(|r| r.tag == '+').unwrap_or(&change[0]);
    Some(Loc {
        path: f.path.clone(),
        line: r.num(),
        start_line: None,
        side: side_of(r.tag),
        start_side: None,
    })
}

/// The lines an item has in the PR's version (`' '` and `'+'`) and in
/// the base (`' '` and `'-'`), by tag.
pub fn item_lines(it: &Item, tags: &[char]) -> Vec<usize> {
    let (mut o, mut n) = (it.old_line.unwrap_or(it.info.line), it.info.line);
    let mut out = Vec::new();
    for l in &it.source {
        let tag = if l.0 == '+' || l.0 == '-' { l.0 } else { ' ' };
        if tags.contains(&tag) {
            out.push(if tag == '-' { o } else { n });
        }
        o += usize::from(tag != '+');
        n += usize::from(tag != '-');
    }
    out
}

/// Where a comment on an item goes, from the diffs of its files. An item
/// with one change (not counting reformatting) gets it on that change's
/// lines: its added lines, or if it has none its removed lines. Others
/// get it on their first added line, else their first removed line, else
/// a line of context: an added or removed item at its start, and one
/// with several changes not on the first of them, since the comment is
/// on all of them.
pub fn item_loc(files: &[ChangedFile], it: &Item) -> Option<Loc> {
    let head = it.info.file.as_str();
    let base = it.old_file.as_deref().unwrap_or(head);
    if let [one] = &review::changes(it)[..]
        && let Some(l) = span_of(&rows_of(files, head), head, '+', &one.new)
            .or_else(|| span_of(&rows_of(files, base), base, '-', &one.old))
    {
        return Some(l);
    }
    let added = || first_of(&rows_of(files, head), head, '+', &item_lines(it, &['+']));
    let removed = || first_of(&rows_of(files, base), base, '-', &item_lines(it, &['-']));
    let context = || {
        (it.status != Status::Removed)
            .then(|| first_of(&rows_of(files, head), head, ' ', &item_lines(it, &[' '])))
            .flatten()
    };
    match it.status {
        Status::Removed => removed(),
        _ => added().or_else(removed).or_else(context),
    }
}

/// Where a comment on one hunk of an item goes: on its added lines that
/// GitHub's diff shows, as far as one hunk of that diff holds them, else
/// on its removed lines. The PR's lines come first since the comment is
/// on what the PR has (and GitHub only offers suggestions there).
pub fn hunk_loc(files: &[ChangedFile], it: &Item, h: &review::Hunk) -> Option<Loc> {
    let head = it.info.file.as_str();
    let base = it.old_file.as_deref().unwrap_or(head);
    span_of(&rows_of(files, head), head, '+', &h.new)
        .or_else(|| span_of(&rows_of(files, base), base, '-', &h.old))
}

/// Where a comment on one hunk of a file goes, as for an item's hunk (see
/// [`hunk_loc`]).
pub fn file_hunk_loc(files: &[ChangedFile], path: &str, h: &review::Hunk) -> Option<Loc> {
    let rows = rows_of(files, path);
    span_of(&rows, path, '+', &h.new).or_else(|| span_of(&rows, path, '-', &h.old))
}

/// Where a comment on chosen lines of an item goes (see `line_notes`): on
/// those lines, from the first that GitHub's diff shows to the last,
/// removed lines (`old`, base line numbers) and the PR's (`new`) alike.
/// `None` unless the diff shows all of them in one of its hunks: GitHub
/// takes a comment on several lines only within one hunk, and a comment on
/// fewer lines than were chosen would say something else. Both sides only
/// within one file: for a renamed file, the PR's lines.
pub fn lines_loc(
    files: &[ChangedFile],
    it: &Item,
    old: Option<(usize, usize)>,
    new: Option<(usize, usize)>,
) -> Option<Loc> {
    let head = it.info.file.as_str();
    let base = it.old_file.as_deref().unwrap_or(head);
    let old = if new.is_some() && base != head {
        None
    } else {
        old
    };
    let path = if new.is_some() { head } else { base };
    // The item's lines in the ranges: removed ones by their base number,
    // the others by the PR's.
    let (o0, n0) = crate::line_notes::starts(it);
    let (mut o, mut n) = (o0, n0);
    let (mut want_old, mut want_new) = (Vec::new(), Vec::new());
    let within = |r: Option<(usize, usize)>, x: usize| r.is_some_and(|(a, b)| (a..=b).contains(&x));
    for l in &it.source {
        match l.0 {
            '-' => {
                if within(old, o) {
                    want_old.push(o);
                }
                o += 1;
            }
            tag => {
                if within(new, n) {
                    want_new.push(n);
                }
                n += 1;
                o += usize::from(tag != '+');
            }
        }
    }
    let rows = rows_of(files, path);
    let hit: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            if r.tag == '-' {
                want_old.contains(&r.old)
            } else {
                want_new.contains(&r.new)
            }
        })
        .collect();
    let (first, last) = (hit.first()?, hit.last()?);
    if hit.len() != want_old.len() + want_new.len() || first.hunk != last.hunk {
        return None;
    }
    let several = hit.len() > 1;
    let (side, start_side) = (side_of(last.tag), side_of(first.tag));
    Some(Loc {
        path: path.to_string(),
        line: last.num(),
        start_line: several.then_some(first.num()),
        side,
        start_side: (several && start_side != side).then_some(start_side),
    })
}

/// Where a comment on chosen lines of a file outside the Rust analysis
/// goes: as for an item (see [`lines_loc`]), on those lines if GitHub's
/// diff shows all of them within one of its hunks. Lines of a box (a
/// Python function, a YAML key) that the diff doesn't show, as an
/// unchanged line far from any change, make it `None`.
pub fn file_lines_loc(
    files: &[ChangedFile],
    path: &str,
    old: Option<(usize, usize)>,
    new: Option<(usize, usize)>,
) -> Option<Loc> {
    let rows = rows_of(files, path);
    let within = |r: Option<(usize, usize)>, x: usize| r.is_some_and(|(a, b)| (a..=b).contains(&x));
    // Removed lines by their base number, the others by the PR's.
    let hit: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            if r.tag == '-' {
                within(old, r.old)
            } else {
                within(new, r.new)
            }
        })
        .collect();
    let (first, last) = (hit.first()?, hit.last()?);
    let shown_new = hit.iter().filter(|r| r.tag != '-').count();
    let want_new = new.map_or(0, |(a, b)| b + 1 - a);
    let has_old = hit.iter().any(|r| r.tag == '-');
    if shown_new != want_new || (old.is_some() && !has_old) || first.hunk != last.hunk {
        return None;
    }
    let several = hit.len() > 1;
    let (side, start_side) = (side_of(last.tag), side_of(first.tag));
    Some(Loc {
        path: path.to_string(),
        line: last.num(),
        start_line: several.then_some(first.num()),
        side,
        start_side: (several && start_side != side).then_some(start_side),
    })
}

/// A Markdown link to chosen lines of a file on GitHub, for the review's
/// text: to the PR's lines, or the base's if only those were chosen.
pub fn file_lines_link(
    d: &Data,
    path: &str,
    old: Option<(usize, usize)>,
    new: Option<(usize, usize)>,
) -> Option<String> {
    let (side, (a, b)) = match (old, new) {
        (_, Some(r)) => ("RIGHT", r),
        (Some(r), None) => ("LEFT", r),
        (None, None) => return None,
    };
    let l = Loc {
        path: path.to_string(),
        line: b,
        start_line: (b > a).then_some(a),
        side,
        start_side: None,
    };
    place_link(d, "", Some(&l))
}

/// A Markdown link to chosen lines of an item on GitHub, for the review's
/// text: to the PR's lines, or the base's if only those were chosen.
pub fn lines_link(
    d: &Data,
    it: &Item,
    old: Option<(usize, usize)>,
    new: Option<(usize, usize)>,
) -> Option<String> {
    let (path, side, (a, b)) = match (old, new) {
        (_, Some(r)) => (it.info.file.as_str(), "RIGHT", r),
        (Some(r), None) => (it.old_file.as_deref().unwrap_or(&it.info.file), "LEFT", r),
        (None, None) => return None,
    };
    let l = Loc {
        path: path.to_string(),
        line: b,
        start_line: (b > a).then_some(a),
        side,
        start_side: None,
    };
    place_link(d, "", Some(&l))
}

/// The address of a line in the pull request's "Files changed" view on
/// GitHub. Its anchor is `diff-` with the SHA-256 of the file's path, then
/// `L` (base) or `R` (PR) and the line number.
pub fn github_url(d: &Data, l: &Loc) -> Option<String> {
    let pr = d.out.meta.pr.as_ref()?;
    Some(format!(
        "https://github.com/{}/pull/{}/files#diff-{}{}{}",
        pr.repo,
        pr.number,
        crate::sha256::hex(l.path.as_bytes()),
        if l.first_side() == "LEFT" { 'L' } else { 'R' },
        l.first()
    ))
}

/// A link that opens `l` on GitHub, as GitHub's icon (`label` is for
/// screen readers), or nothing if the page isn't for a pull request or
/// there is no line to go to.
pub fn github_link(d: &Data, l: Option<Loc>, class: &str, label: &str, what: &str) -> String {
    let Some((url, l)) = l.and_then(|l| Some((github_url(d, &l)?, l))) else {
        return String::new();
    };
    format!(
        r#"<a class="{class}" href="{}" target="_blank" rel="noopener" title="Open {what} on GitHub ({} {})" aria-label="{}">{}</a>"#,
        esc(&url),
        esc(&l.path),
        l.lines(),
        esc(label.trim_end_matches(" ↗")),
        crate::icons::GITHUB
    )
}

/// [`github_link`] for an item, followed by its permalink on this page
/// (see `nav::permalink`), or nothing without a GitHub link.
pub fn item_links(d: &Data, it: &Item) -> String {
    let gh = github_link(
        d,
        item_loc(&d.out.files, it),
        "gh-link",
        "GitHub",
        "this item",
    );
    if gh.is_empty() {
        return gh;
    }
    let route = crate::nav::Route::Overview(Some(crate::nav::Anchor::Item(it.info.id.clone())));
    format!(
        r#"<span class="item-links">{gh}{}</span>"#,
        crate::nav::permalink_html(&route, "this item")
    )
}

/// Where a unit's comment goes, if on a line.
pub fn loc(d: &Data, unit: &str) -> Option<Loc> {
    if let Some(item) = review::hunk_item(unit) {
        let h = review::hunks_of(&item).into_iter().find(|h| h.id == unit)?;
        if let Some(path) = item.strip_prefix("file:") {
            return file_hunk_loc(&d.out.files, path, &h);
        }
        return hunk_loc(&d.out.files, d.item(&item)?, &h);
    }
    match unit.strip_prefix("file:") {
        Some(path) => file_loc(d.out.files.iter().find(|f| f.path == path)?),
        None => item_loc(&d.out.files, d.item(unit)?),
    }
}

/// How a unit is named in a comment; a hunk by its item.
pub fn unit_name(d: &Data, unit: &str) -> String {
    if let Some(item) = review::hunk_item(unit) {
        return unit_name(d, &item);
    }
    match unit.strip_prefix("file:") {
        Some(path) => path.to_string(),
        None => d
            .item(unit)
            .map_or_else(|| unit.to_string(), |it| d.display_name(it)),
    }
}

/// For a hunk: which part of its item it is, e.g. ", change at line 41",
/// or of its file, e.g. ", section Usage".
pub fn part_label(unit: &str) -> String {
    review::hunk_item(unit)
        .and_then(|item| review::hunks_of(&item).into_iter().find(|h| h.id == unit))
        .map_or(String::new(), |h| {
            if h.name.is_empty() {
                format!(", change at line {}", h.first_line())
            } else {
                format!(", {}", h.name)
            }
        })
}

/// The address of lines of a file on GitHub, in the compared version:
/// the PR's commit for `RIGHT`, the base's for `LEFT`. No lines for the
/// whole file.
pub(crate) fn blob_url(
    pr: &PrMeta,
    path: &str,
    side: &str,
    lines: Option<(usize, usize)>,
) -> String {
    let rev = if side == "LEFT" {
        if pr.base_commit.is_empty() {
            &pr.base_rev
        } else {
            &pr.base_commit
        }
    } else if pr.head_commit.is_empty() {
        &pr.head_rev
    } else {
        &pr.head_commit
    };
    let anchor = match lines {
        Some((a, b)) if b > a => format!("#L{a}-L{b}"),
        Some((a, _)) => format!("#L{a}"),
        None => String::new(),
    };
    // Spaces and the like in the path.
    let path: String = path
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '?' => "%3F".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("https://github.com/{}/blob/{rev}/{path}{anchor}", pr.repo)
}

/// Where a unit is, as a Markdown link to its lines on GitHub, for a
/// comment in the review's text: the lines its comment goes on, else all
/// of an item's lines, else the whole file. `None` if the page isn't for
/// a pull request.
pub fn place_link(d: &Data, unit: &str, l: Option<&Loc>) -> Option<String> {
    let pr = d.out.meta.pr.as_ref()?;
    let link = |path: &str, side: &str, lines: Option<(usize, usize)>, label: String| {
        format!("[`{path}` {label}]({})", blob_url(pr, path, side, lines))
    };
    if let Some(l) = l {
        let label = if l.side == "LEFT" {
            format!("{} (base)", l.lines())
        } else {
            l.lines()
        };
        return Some(link(&l.path, l.side, Some((l.first(), l.line)), label));
    }
    let unit = review::hunk_item(unit).unwrap_or_else(|| unit.to_string());
    if let Some(path) = unit.strip_prefix("file:") {
        let removed = d
            .out
            .files
            .iter()
            .any(|f| f.path == path && f.status == Status::Removed);
        let side = if removed { "LEFT" } else { "RIGHT" };
        return Some(format!("[`{path}`]({})", blob_url(pr, path, side, None)));
    }
    let it = d.item(&unit)?;
    let (path, side, start, tags) = if it.status == Status::Removed {
        (
            it.old_file.as_deref().unwrap_or(&it.info.file),
            "LEFT",
            it.old_line.unwrap_or(it.info.line),
            [' ', '-'],
        )
    } else {
        (it.info.file.as_str(), "RIGHT", it.info.line, [' ', '+'])
    };
    let n = it
        .source
        .iter()
        .filter(|l| tags.contains(&l.0))
        .count()
        .max(1);
    let end = start + n - 1;
    let label = if end > start {
        format!("lines {start}–{end}")
    } else {
        format!("line {start}")
    };
    Some(link(path, side, Some((start, end)), label))
}

/// The review event GitHub takes.
pub fn event_name(v: Verdict) -> &'static str {
    match v {
        Verdict::Approve => "APPROVE",
        Verdict::Changes => "REQUEST_CHANGES",
        Verdict::Comment => "COMMENT",
    }
}

/// A comment of the review.
#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub name: String,
    /// For a hunk, its `part_label`.
    pub part: String,
    pub verdict: Verdict,
    pub text: String,
    pub loc: Option<Loc>,
    /// Where it is, as a Markdown link to the lines on GitHub, for the
    /// review's text.
    pub link: Option<String>,
}

impl Comment {
    /// The first line of an inline comment.
    fn lead(&self) -> String {
        self.lead_at("")
    }

    /// The first line of the comment in the review's text: with where it
    /// is, since it's on no line there.
    fn lead_in_text(&self) -> String {
        self.lead_at(
            &self
                .link
                .as_ref()
                .map_or(String::new(), |l| format!(" ({l})")),
        )
    }

    /// The comment's first line, with where it is (`at`) for Markdown.
    fn lead_at(&self, at: &str) -> String {
        match self.verdict {
            Verdict::Changes => {
                format!("**Change requested** on `{}`{}{at}:", self.name, self.part)
            }
            _ => format!("On `{}`{}{at}:", self.name, self.part),
        }
    }
}

/// What the review will hold.
pub struct Summary {
    pub comments: Vec<Comment>,
    pub approved: usize,
    pub changes: usize,
    pub commented: usize,
    /// Units without a current verdict (not reviewed, or changed since).
    pub open: usize,
    /// Comments on units that changed since: left out.
    pub stale_comments: usize,
    /// Comments on chosen lines that changed since: left out too.
    pub stale_line_comments: usize,
    /// Some hunk needs changes, also of an item without a verdict yet.
    pub hunk_changes: bool,
    /// Comments that an earlier review from this page posted: left out.
    pub posted_comments: usize,
}

impl Summary {
    /// The review's overall verdict, as GitHub would suggest it: request
    /// changes if any unit needs them, approve if every unit is approved,
    /// else comment.
    pub fn suggested(&self) -> Verdict {
        if self.changes > 0 || self.hunk_changes {
            Verdict::Changes
        } else if self.open == 0 && self.commented == 0 && self.approved > 0 {
            Verdict::Approve
        } else {
            Verdict::Comment
        }
    }
}

pub fn summary(d: &Data) -> Summary {
    let (_, total) = review::progress();
    let mut s = Summary {
        comments: Vec::new(),
        approved: 0,
        changes: 0,
        commented: 0,
        open: total,
        stale_comments: 0,
        stale_line_comments: 0,
        hunk_changes: false,
        posted_comments: 0,
    };
    for (unit, mark, note) in review::notes() {
        let Note {
            verdict,
            text,
            posted,
        } = note;
        let has_text = !text.trim().is_empty();
        if mark == Mark::Stale {
            s.stale_comments += usize::from(has_text);
            continue;
        }
        // Hunks add their comments; their item counts.
        if review::hunk_item(&unit).is_some() {
            s.hunk_changes |= verdict == Verdict::Changes;
        } else {
            s.open -= 1;
            match verdict {
                Verdict::Approve => s.approved += 1,
                Verdict::Changes => s.changes += 1,
                Verdict::Comment => s.commented += 1,
            }
        }
        if has_text && posted {
            s.posted_comments += 1;
        } else if has_text {
            let loc = loc(d, &unit);
            s.comments.push(Comment {
                name: unit_name(d, &unit),
                part: part_label(&unit),
                verdict,
                text: text.trim().to_string(),
                link: place_link(d, &unit, loc.as_ref()),
                loc,
            });
        }
    }
    // Comments on chosen lines need changes like a hunk's.
    let (lines, stale, posted) = crate::line_notes::comments(d);
    s.hunk_changes |= lines.iter().any(|c| c.verdict == Verdict::Changes);
    s.stale_line_comments = stale;
    s.posted_comments += posted;
    s.comments.extend(lines);
    s
}

/// The review's text: the reviewer's own, then the comments that fit on
/// no line (all of them unless `inline`). GitHub requires a text for
/// anything but an approval.
fn body(comments: &[Comment], own: &str, event: Verdict, inline: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !own.trim().is_empty() {
        parts.push(own.trim().to_string());
    }
    for c in comments.iter().filter(|c| !inline || c.loc.is_none()) {
        parts.push(format!("{}\n\n{}", c.lead_in_text(), c.text));
    }
    if parts.is_empty() && event != Verdict::Approve {
        parts.push(if comments.is_empty() {
            "Reviewed with Rust Semantic Review.".to_string()
        } else {
            "See the comments on the code.".to_string()
        });
    }
    parts.join("\n\n")
}

/// The longest text GitHub takes for a review, in characters, less some
/// room to spare.
const TEXT_LIMIT: usize = 65_000;

/// How many characters the review's text has left for the marks (see
/// `carry::for_review`), after the summary and the comments that go into
/// the text: all of them unless `inline`.
pub fn marks_room(comments: &[Comment], own: &str, event: Verdict, inline: bool) -> usize {
    let text = body(comments, own, event, inline);
    // The blank line between the text and the marks.
    TEXT_LIMIT.saturating_sub(text.chars().count() + 2)
}

/// The request body for GitHub's "create a review" API. `marks` (see
/// `carry::for_review`) goes at the end of the review's text.
pub fn review_json(
    comments: &[Comment],
    own: &str,
    event: Verdict,
    commit: &str,
    marks: &str,
) -> String {
    pretty(&review_value(comments, own, event, commit, true, marks))
}

/// JSON with an indented line per field, in the order a reader wants
/// them: the kind of review and its commit, then the comments, each
/// starting with its place, and last the review's text, which ends with
/// the long marks. (`serde_json` would sort the fields by name.)
/// `command` relies on the event being on the second line.
fn pretty(v: &Value) -> String {
    let mut out = String::new();
    write_pretty(v, 0, &mut out);
    out
}

fn write_pretty(v: &Value, depth: usize, out: &mut String) {
    const ORDER: [&str; 9] = [
        "event",
        "commit_id",
        "path",
        "start_line",
        "start_side",
        "line",
        "side",
        "comments",
        "body",
    ];
    let indent = |out: &mut String, depth: usize| out.push_str(&"  ".repeat(depth));
    let (open, close, entries): (char, char, Vec<(Option<&str>, &Value)>) = match v {
        Value::Object(m) if !m.is_empty() => {
            let mut e: Vec<_> = m.iter().map(|(k, v)| (Some(k.as_str()), v)).collect();
            e.sort_by_key(|(k, _)| {
                ORDER
                    .iter()
                    .position(|o| Some(*o) == *k)
                    .unwrap_or(ORDER.len())
            });
            ('{', '}', e)
        }
        Value::Array(a) if !a.is_empty() => ('[', ']', a.iter().map(|v| (None, v)).collect()),
        _ => {
            out.push_str(&v.to_string());
            return;
        }
    };
    out.push(open);
    for (i, (key, value)) in entries.iter().enumerate() {
        out.push_str(if i == 0 { "\n" } else { ",\n" });
        indent(out, depth + 1);
        if let Some(k) = key {
            out.push_str(&json!(k).to_string());
            out.push_str(": ");
        }
        write_pretty(value, depth + 1, out);
    }
    out.push('\n');
    indent(out, depth);
    out.push(close);
}

/// The review as GitHub's API takes it; with `inline`, comments that fit
/// on a line go there, else all go into the review's text. `marks` goes
/// at the end of the text.
fn review_value(
    comments: &[Comment],
    own: &str,
    event: Verdict,
    commit: &str,
    inline: bool,
    marks: &str,
) -> Value {
    let text = body(comments, own, event, inline);
    let text = match (text.is_empty(), marks.is_empty()) {
        (_, true) => text,
        (true, false) => marks.to_string(),
        (false, false) => format!("{text}\n\n{marks}"),
    };
    let mut v = json!({
        "event": event_name(event),
        "body": text,
        "comments": comments
            .iter()
            .filter(|_| inline)
            .filter_map(|c| {
                let l = c.loc.as_ref()?;
                let mut o = json!({
                    "path": l.path,
                    "line": l.line,
                    "side": l.side,
                    "body": format!("{}\n\n{}", c.lead(), c.text),
                });
                if let Some(start) = l.start_line {
                    o["start_line"] = json!(start);
                    o["start_side"] = json!(l.first_side());
                }
                Some(o)
            })
            .collect::<Vec<Value>>(),
    });
    if v["body"] == "" {
        // An approval without a text.
        v.as_object_mut().map(|o| o.remove("body"));
    }
    if !commit.is_empty() {
        v["commit_id"] = json!(commit);
    }
    v
}

/// The review as Markdown, for an ordinary comment.
pub fn review_markdown(comments: &[Comment], own: &str, event: Verdict) -> String {
    let mut out = format!(
        "**Review: {}**\n",
        match event {
            Verdict::Approve => "Approved",
            Verdict::Changes => "Changes requested",
            Verdict::Comment => "Comments",
        }
    );
    if !own.trim().is_empty() {
        out.push_str(&format!("\n{}\n", own.trim()));
    }
    for c in comments {
        let at = match (&c.link, &c.loc) {
            (Some(link), _) => format!(" ({link})"),
            (None, Some(l)) => format!(
                " (`{}` {}{})",
                l.path,
                l.lines(),
                if l.side == "LEFT" { ", before" } else { "" }
            ),
            (None, None) => String::new(),
        };
        // A rule between comments, with blank lines around it: right
        // after a line of text, `---` would make that line a heading.
        out.push_str(&format!("\n---\n\n{}\n\n{}\n", c.lead_at(&at), c.text));
    }
    out
}

/// JSON text that is safe inside single quotes in bash, zsh and fish: no
/// `'`, and no backslash followed by a backslash or `'` (fish unescapes
/// those two even in single quotes). JSON allows `'` and `\` in
/// strings instead, and has no other place for these.
pub fn shell_safe(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut chars = json.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => out.push_str("\\u0027"),
            '\\' => match chars.next() {
                Some('\\') => out.push_str("\\u005c"),
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// The command that posts the review with the GitHub CLI. With
/// `in_text`, every comment goes into the review's text, with a link to
/// its lines, for when GitHub refuses the review because a comment is on a
/// line its diff doesn't show. That can happen where its diff differs from
/// the page's (a renamed file, another base, a tie the two diff algorithms
/// break differently). The page can't tell beforehand, and the review
/// would be in the command twice if it was tried again with `||`, so that
/// is a command of its own, to run after GitHub's refusal.
///
/// The JSON is piped in, so nothing needs to be saved first, and spans
/// several lines inside single quotes, which bash, zsh and fish all allow
/// (fish has no heredocs). `printf` because zsh's `echo` would turn `\n`
/// into line breaks. On success, `gh` prints the review's link rather than
/// the whole review GitHub sends back.
///
/// GitHub refuses an approval of one's own PR. So an approval goes through
/// a POSIX `sh` script, which posts the JSON again as a comment review if
/// GitHub refuses it, with `sed`: it changes the event on the JSON's
/// second line (see `pretty`) and starts the review's text with
/// "Approved.", so that the comment review still says what it is. The
/// `\n` after it is written as `\134` (the octal code of a backslash) for
/// `printf`, since fish reads two backslashes inside single quotes as one,
/// unlike bash and zsh. The first attempt's output is kept back until it succeeds: on an error,
/// `gh` prints GitHub's answer on stdout and its own message on stderr,
/// which would look like a failure although the comment review is then
/// posted. If that fails too, its error shows.
pub fn command(
    d: &Data,
    comments: &[Comment],
    own: &str,
    event: Verdict,
    marks: &str,
    in_text: bool,
) -> Option<String> {
    let pr = d.out.meta.pr.as_ref()?;
    // Without inline comments, the review needs no commit: GitHub then
    // takes the PR's latest one, also after a force-push took this page's
    // commit out of the PR.
    let commit = if in_text { "" } else { &pr.head_commit };
    let v = review_value(comments, own, event, commit, !in_text, marks);
    let json = shell_safe(&pretty(&v));
    let api = format!("repos/{}/pulls/{}", pr.repo, pr.number);
    let post = format!("gh api --method POST {api}/reviews --input - --jq .html_url");
    let try_post = if event == Verdict::Approve {
        let as_comment = if v.get("body").is_some() {
            "nl=$(printf \"\\134\\134n\")
  printf %s \"$review\" | sed \"2s/APPROVE/COMMENT/; s/^  \\\"body\\\": \\\"/&Approved.$nl$nl/\""
        } else {
            "printf %s \"$review\" | sed \"2s/APPROVE\\\",/COMMENT\\\", \\\"body\\\": \\\"Approved.\\\",/\""
        };
        format!(
            "if link=$(printf %s \"$review\" | post 2>/dev/null); then echo \"$link\"; else
  {as_comment} | post; fi"
        )
    } else {
        "printf %s \"$review\" | post".to_string()
    };
    // Always through a POSIX `sh` script, which bash, zsh and fish run
    // alike.
    Some(format!(
        "printf '%s' '{json}' | sh -c 'review=$(cat)
post() {{ {post}; }}
{check}{try_post}'",
        check = head_check(&api, &pr.head_commit, &pr.head_rev)
    ))
}

/// What the "Post review" button sends to the review backend (see
/// `review-backend/` in the repository): the pull request, and the review
/// as GitHub's API takes it, with `marks` (see `carry::for_review`). If
/// GitHub refuses a comment's line, the backend posts the review again
/// with every comment in its text, as the command's fallback does (see
/// `command`); it builds that version itself from this one, so that it
/// can't differ from what the reviewer confirmed.
pub fn backend_draft(
    d: &Data,
    comments: &[Comment],
    own: &str,
    event: Verdict,
    marks: &str,
) -> Option<String> {
    let pr = d.out.meta.pr.as_ref()?;
    Some(
        json!({
            "v": 1,
            "repo": pr.repo,
            "number": pr.number,
            "review": review_value(comments, own, event, &pr.head_commit, true, marks),
        })
        .to_string(),
    )
}

/// The "Post review" button, which sends the review to the review backend
/// in a new tab, where it is shown in full and posted only once confirmed.
/// A form, so that the browser opens the tab as part of the tap (see
/// `finish_output`, which fills in the review on the click before the form
/// is sent). Nothing without a backend.
fn backend_html(d: &Data) -> String {
    let (Some(backend), Some(_)) = (&d.out.meta.review_backend, &d.out.meta.pr) else {
        return String::new();
    };
    let host = backend
        .split_once("://")
        .map_or(backend.as_str(), |(_, h)| h);
    format!(
        r#"<div class="rv-backend"><h4>Post it to the pull request</h4>
<form method="post" action="{action}" target="_blank" rel="noopener"><input type="hidden" name="review" id="rv-backend-review"><div class="rv-row"><button type="submit" data-rv-out="backend" class="primary">Post review…</button></div></form>
<p class="sub">Opens <b>{host}</b> in a new tab. It shows the whole review and posts it with your GitHub account once you confirm there. It keeps no token.</p></div>"#,
        action = esc(&format!("{backend}/review")),
        host = esc(host),
    )
}

/// Lines of the command's script that say so when the PR is no longer at
/// the commit the page shows: the page is a file that can't look that up,
/// and a reviewer may have opened it hours ago. Only a note, since a review
/// of an earlier commit is still a review; and none if the PR can't be
/// read, which the request that follows reports better. Inside the
/// command's single quotes, so without `'` and `\` (see `shell_safe`).
fn head_check(api: &str, commit: &str, rev: &str) -> String {
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric());
    if !plain(commit) || !plain(rev) {
        return String::new();
    }
    format!(
        "head=$(gh api {api} --jq .head.sha 2>/dev/null)
[ \"${{head:-{commit}}}\" = {commit} ] || echo \"Note: this review is of {rev}, but the pull request is now at $head.\" >&2
"
    )
}

/// What the posted review consists of, shown above the copy buttons.
pub fn posts_html(comments: &[Comment], own: &str, event: Verdict) -> String {
    let mut parts = vec![
        match event {
            Verdict::Approve => "an <b>approval</b>",
            Verdict::Changes => "a <b>request for changes</b>",
            Verdict::Comment => "a <b>comment review</b>",
        }
        .to_string(),
    ];
    if !own.trim().is_empty() {
        parts.push("your summary".to_string());
    }
    let placed = comments.iter().filter(|c| c.loc.is_some()).count();
    let unplaced = comments.len() - placed;
    let n = |k: usize, what: &str| format!("{k} {what}{}", if k == 1 { "" } else { "s" });
    if placed > 0 {
        parts.push(n(placed, "inline comment"));
    }
    if unplaced > 0 {
        parts.push(format!("{} in the review's text", n(unplaced, "comment")));
    }
    let last = parts.pop().unwrap_or_default();
    let list = if parts.is_empty() {
        last
    } else {
        format!("{} and {last}", parts.join(", "))
    };
    let own_pr = if event == Verdict::Approve {
        " On your own PR, which GitHub doesn't let you approve, it posts a comment review that starts with “Approved.” instead, after GitHub's refusal."
    } else {
        ""
    };
    format!("The command posts {list}.{own_pr}")
}

/// The command to run instead when GitHub refuses a comment's line (see
/// `command`). GitHub creates a review whole or not at all, so nothing was
/// posted then.
pub fn fallback_html(comments: &[Comment]) -> String {
    if !comments.iter().any(|c| c.loc.is_some()) {
        return String::new();
    }
    r#"<details class="rv-fallback"><summary>If GitHub refuses a comment's line</summary><p class="sub">This can happen where GitHub's diff differs from this page's, or when a force-push took this page's commit out of the PR. Then nothing is posted, since GitHub takes a review whole or not at all. This command posts the review with every comment in its text instead, linked to its lines, on the PR's latest commit.</p><div class="rv-row"><button data-rv-out="cmd-text">Copy command</button></div></details>"#.to_string()
}

/// For a review without comments, a link to the PR, at the top of the
/// dialog: an approval or a short comment is often quicker to post there
/// than with the command.
fn quick_html(d: &Data, comments: &[Comment]) -> String {
    match &d.out.meta.pr {
        Some(pr) if comments.is_empty() => format!(
            r#"<div class="rv-quick"><a class="rv-btn" href="https://github.com/{}/pull/{}" target="_blank" rel="noopener">Open the PR on GitHub</a> <span class="dim">Nothing is posted.</span></div>"#,
            esc(&pr.repo),
            pr.number
        ),
        _ => String::new(),
    }
}

/// The dialog that sums up the review and offers ways to post it.
pub fn finish_html(d: &Data) -> String {
    let s = summary(d);
    let suggested = s.suggested();
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut facts = vec![
        count(s.approved, "approved", "approved"),
        count(
            s.changes,
            "with changes requested",
            "with changes requested",
        ),
        count(s.commented, "commented", "commented"),
    ];
    if s.open > 0 {
        facts.push(count(s.open, "not reviewed yet", "not reviewed yet"));
    }
    let placed = s.comments.iter().filter(|c| c.loc.is_some()).count();
    let unplaced = s.comments.len() - placed;
    let mut notes = Vec::new();
    if s.stale_comments > 0 {
        notes.push(format!(
            "{} on items that changed since you reviewed them {} left out. Review them again to include them.",
            count(s.stale_comments, "comment", "comments"),
            if s.stale_comments == 1 { "is" } else { "are" }
        ));
    }
    if s.stale_line_comments > 0 {
        notes.push(format!(
            "{} on lines that changed since you wrote {} left out. Remove {} or write {} again on the new lines.",
            count(s.stale_line_comments, "comment", "comments"),
            if s.stale_line_comments == 1 { "it is" } else { "them are" },
            if s.stale_line_comments == 1 { "it" } else { "them" },
            if s.stale_line_comments == 1 { "it" } else { "them" },
        ));
    }
    let posted_note = if s.posted_comments > 0 {
        format!(
            r#"<p class="note">{} {} left out, since an earlier review from this page posted {}. <button class="mini" data-rv-unpost>Include {} again</button></p>"#,
            count(s.posted_comments, "comment", "comments"),
            if s.posted_comments == 1 { "is" } else { "are" },
            if s.posted_comments == 1 { "it" } else { "them" },
            if s.posted_comments == 1 { "it" } else { "them" },
        )
    } else {
        String::new()
    };
    if unplaced > 0 {
        notes.push(format!(
            "{} {} on no line of GitHub's diff (a binary file, for example), so {} into the review's text.",
            count(unplaced, "comment", "comments"),
            if unplaced == 1 { "fits" } else { "fit" },
            if unplaced == 1 { "it goes" } else { "they go" }
        ));
    }
    let radio = |v: Verdict, label: &str, help: &str| {
        format!(
            r#"<label class="rv-ev"><input type="radio" name="rv-event" value="{}"{}> <b>{label}</b> <span class="dim">{help}</span></label>"#,
            v.name(),
            if v == suggested { " checked" } else { "" }
        )
    };
    let list: String = s
        .comments
        .iter()
        .map(|c| {
            format!(
                r#"<li><span class="rv-k {}">{}</span> <code>{}</code>{} <span class="dim">{}</span><div class="rv-q">{}</div></li>"#,
                c.verdict.name(),
                if c.verdict == Verdict::Changes {
                    "✗ change"
                } else {
                    "✎ comment"
                },
                esc(&c.name),
                esc(&c.part),
                c.loc.as_ref().map_or("in the review's text".to_string(), |l| esc(
                    &format!(
                        "{} {}{}",
                        l.path,
                        l.lines(),
                        if l.side == "LEFT" { " (base)" } else { "" }
                    )
                )),
                esc(&c.text)
            )
        })
        .collect();
    let post = match &d.out.meta.pr {
        Some(pr) => format!(
            r#"{heading}
<p class="sub">This page has no access to GitHub and holds no token. Copy the command and run it in a terminal: it posts the review with the <a href="https://cli.github.com" target="_blank" rel="noopener">GitHub CLI</a>, using your own login. It works in bash, zsh and fish.</p>
<p id="rv-what">{what}</p>
<div class="rv-row"><button data-rv-out="cmd" class="primary">Copy command</button><button data-rv-out="json">Copy JSON</button></div>
<div id="rv-marks-note">{marks}</div>
<p class="sub">The comments go on the commit this page shows ({rev}). If the PR got new commits since, the command says so before it posts, and GitHub shows the comments where those lines are now, or as outdated.{custom}</p>
<div id="rv-fallback">{fallback}</div>"#,
            heading = if d.out.meta.review_backend.is_some() {
                r#"<h4>Or post it from a terminal</h4>"#
            } else {
                r#"<h4 class="rv-desk">Post it to the pull request</h4><h4 class="rv-touch">Or post it from a terminal</h4>"#
            },
            what = posts_html(&s.comments, "", suggested),
            marks = crate::carry::review_note_html(
                crate::carry::for_review(marks_room(&s.comments, "", suggested, true)).left_out
            ),
            fallback = fallback_html(&s.comments),
            rev = esc(&pr.head_rev),
            custom = if pr.since.is_some() {
                " This page compares with an earlier commit of the PR, not with its base branch, so some comments may not fit GitHub's diff; they then go into the review's text."
            } else if pr.custom_base {
                " This page compares against a base given with <code>--base</code>, so its diff may differ from GitHub's; comments that don't fit it then go into the review's text."
            } else {
                ""
            },
        ),
        None => r#"<p class="sub">This page doesn't show a GitHub pull request, so the review can only be copied as Markdown.</p>"#.to_string(),
    };
    // Without a terminal, as on a phone: copy the Markdown and go to the
    // PR to paste it. On a touch screen, this comes before the command (see
    // `.rv-outs` in the CSS), since a phone has no terminal. A link, so that
    // the browser opens it as part of the tap (a page opened later from
    // script can be blocked as a pop-up).
    let (open_link, open_note) = match &d.out.meta.pr {
        Some(pr) => {
            let url = format!("https://github.com/{}/pull/{}", pr.repo, pr.number);
            (
                format!(
                    r#"<a class="rv-btn" data-rv-out="md" href="{}" target="_blank" rel="noopener">Copy and open the PR</a>"#,
                    esc(&url)
                ),
                format!(
                    r#"<p class="sub">Paste it into the comment box at the end of the PR's conversation. A comment can't approve or request changes: for that, paste it into the review of the <a href="{}/files" target="_blank" rel="noopener">Files changed</a> tab instead. GitHub can't fill in a comment from a link, so it has to be pasted.</p>"#,
                    esc(&url)
                ),
            )
        }
        None => (String::new(), String::new()),
    };
    format!(
        r#"<div class="rv-finish">
<p>{facts}.</p>{notes}{posted_note}{quick}
<h4>Overall verdict</h4>
{r_comment}{r_approve}{r_changes}
<h4>Summary</h4>
<textarea id="rv-body" rows="4" placeholder="Leave a comment for the whole review (optional)"></textarea>
{comments}
{backend}
<div{outs}>
<div class="rv-post">{post}</div>
<div class="rv-copy">
{copy_heading}
<div class="rv-row"><button data-rv-out="md">Copy as Markdown</button>{open}</div>{open_note}
<textarea id="rv-out" class="hidden" rows="8" readonly></textarea>
</div>
</div>
<div id="rv-posted" class="hidden">
<h4>After it is posted</h4>
<p class="sub">This page can't see whether the review reached GitHub. If you go on reviewing here, say so once it has, so that your next review doesn't post {these} again:</p>
<div class="rv-row"><button data-rv-posted>Mark {these} as posted</button></div>
</div>
</div>"#,
        these = match s.comments.len() {
            1 => "this comment".to_string(),
            n => format!("these {n} comments"),
        },
        quick = quick_html(d, &s.comments),
        backend = backend_html(d),
        copy_heading = if d.out.meta.review_backend.is_some() && d.out.meta.pr.is_some() {
            r#"<h4>Or copy it as a comment</h4>"#
        } else {
            r#"<h4 class="rv-desk">Or copy it as a comment</h4><h4 class="rv-touch">Copy it as a comment</h4>"#
        },
        outs = if d.out.meta.pr.is_some() {
            r#" class="rv-outs""#
        } else {
            ""
        },
        open = open_link,
        open_note = open_note,
        facts = facts.join(", "),
        notes = notes
            .iter()
            .map(|n| format!(r#"<p class="note">{}</p>"#, esc(n)))
            .collect::<String>(),
        r_comment = radio(
            Verdict::Comment,
            "Comment",
            "Feedback without approving or requesting changes."
        ),
        r_approve = radio(Verdict::Approve, "Approve", "The PR can be merged."),
        r_changes = radio(
            Verdict::Changes,
            "Request changes",
            "Feedback that must be addressed before merging."
        ),
        comments = if list.is_empty() {
            String::new()
        } else {
            format!(
                r#"<h4>{}</h4><ul class="rv-list">{list}</ul>"#,
                count(s.comments.len(), "comment", "comments")
            )
        },
    )
}

/// The editor for a unit's comment.
pub fn editor_html(d: &Data, unit: &str, verdict: Verdict) -> String {
    let n = review::note(unit);
    let at = if d.out.meta.pr.is_some() {
        match loc(d, unit) {
            Some(l) => format!(
                "Posted to GitHub, it goes on {} of <code>{}</code>{}.",
                l.lines(),
                esc(&l.path),
                if l.side == "LEFT" {
                    " (the base version)"
                } else {
                    ""
                }
            ),
            None => "It fits on no line of GitHub's diff, so posted to GitHub, it goes into the review's text.".to_string(),
        }
    } else {
        String::new()
    };
    let button = |v: Verdict, label: &str| {
        format!(
            r#"<button data-rv-save="{}"{}>{label}</button>"#,
            v.name(),
            if v == verdict {
                r#" class="primary""#
            } else {
                ""
            }
        )
    };
    format!(
        r#"<div class="rv-editor" data-rv-for="{}" data-rv-verdict="{}">
<textarea id="rv-text" rows="6" placeholder="{}">{}</textarea>
<p class="sub">{at} Markdown works. Ctrl+Enter saves.</p>
<div class="rv-row">{}{}{}<span class="grow"></span><button data-modal-close>Cancel</button></div>
</div>"#,
        esc(unit),
        verdict.name(),
        if verdict == Verdict::Changes {
            "What needs to change?"
        } else {
            "Leave a comment"
        },
        esc(&n.text),
        button(Verdict::Comment, "✎ Comment"),
        button(Verdict::Changes, "✗ Request changes"),
        button(Verdict::Approve, "✓ Approve"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Kind, Output};

    fn sl(tag: char, text: &str) -> SourceLine {
        SourceLine(tag, text.into())
    }

    fn file(path: &str, hunks: Vec<SourceLine>) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            status: Status::Changed,
            lang: "rust".into(),
            hunks,
            ..Default::default()
        }
    }

    fn item(status: Status, line: usize, source: Vec<SourceLine>) -> Item {
        let mut it = Item {
            status,
            source,
            ..Default::default()
        };
        it.info.id = "c::f".into();
        it.info.kind = Kind::Fn;
        it.info.file = "src/lib.rs".into();
        it.info.line = line;
        it
    }

    fn at(path: &str, start: Option<usize>, line: usize, side: &'static str) -> Option<Loc> {
        Some(Loc {
            path: path.into(),
            line,
            start_line: start,
            side,
            start_side: None,
        })
    }

    /// `src/lib.rs`: line 10 of the base became lines 10 and 11 of the
    /// PR; a hunk further down removed line 40 of the base (38 in the PR).
    fn lib() -> ChangedFile {
        file(
            "src/lib.rs",
            vec![
                sl('@', "8 8"),
                sl(' ', "fn f() {"),
                sl(' ', "    a();"),
                sl('-', "    b();"),
                sl('+', "    b(1);"),
                sl('+', "    c();"),
                sl(' ', "}"),
                sl('@', "38 39"),
                sl(' ', "fn g() {"),
                sl('-', "    old();"),
                sl(' ', "}"),
            ],
        )
    }

    #[test]
    fn comments_go_on_chosen_lines() {
        let files = [lib()];
        let f = item(
            Status::Changed,
            8,
            vec![
                sl(' ', "fn f() {"),
                sl(' ', "    a();"),
                sl('-', "    b();"),
                sl('+', "    b(1);"),
                sl('+', "    c();"),
                sl(' ', "}"),
            ],
        );
        // Added lines.
        assert_eq!(
            lines_loc(&files, &f, None, Some((10, 11))),
            at("src/lib.rs", Some(10), 11, "RIGHT")
        );
        // An unchanged line, on the PR's side.
        assert_eq!(
            lines_loc(&files, &f, None, Some((9, 9))),
            at("src/lib.rs", None, 9, "RIGHT")
        );
        // From the removed line to the added ones: starts on the base side.
        let both = lines_loc(&files, &f, Some((10, 10)), Some((10, 11))).unwrap();
        assert_eq!(
            (both.start_line, both.line, both.first_side(), both.side),
            (Some(10), 11, "LEFT", "RIGHT")
        );
        assert_eq!(both.lines(), "base line 10 to line 11");
        let v = review_value(
            &[Comment {
                name: "f".into(),
                part: String::new(),
                verdict: Verdict::Comment,
                text: "x".into(),
                loc: Some(both),
                link: None,
            }],
            "",
            Verdict::Comment,
            "",
            true,
            "",
        );
        assert_eq!(v["comments"][0]["start_side"], "LEFT");
        assert_eq!(v["comments"][0]["side"], "RIGHT");
        // Lines GitHub's diff doesn't show: no place.
        let far = item(Status::Changed, 1, vec![sl(' ', "a"), sl('+', "b")]);
        assert_eq!(lines_loc(&files, &far, None, Some((1, 2))), None);
        // Renamed: only the PR's lines, in the new file.
        let mut moved = f.clone();
        moved.old_file = Some("src/old.rs".into());
        assert_eq!(
            lines_loc(&files, &moved, Some((10, 10)), Some((10, 11))),
            at("src/lib.rs", Some(10), 11, "RIGHT")
        );
    }

    #[test]
    fn comments_go_on_the_change() {
        let files = [lib()];
        // fn f at line 8 in both versions: on its added lines.
        let src = vec![
            sl(' ', "fn f() {"),
            sl(' ', "    a();"),
            sl('-', "    b();"),
            sl('+', "    b(1);"),
            sl('+', "    c();"),
            sl(' ', "}"),
        ];
        let f = item(Status::Changed, 8, src);
        assert_eq!(
            item_loc(&files, &f),
            at("src/lib.rs", Some(10), 11, "RIGHT")
        );
        // Only a removed line: on the base side.
        let mut g = item(
            Status::Changed,
            39,
            vec![sl(' ', "fn g() {"), sl('-', "    old();"), sl(' ', "}")],
        );
        g.old_line = Some(38);
        assert_eq!(item_loc(&files, &g), at("src/lib.rs", None, 39, "LEFT"));
    }

    #[test]
    fn added_items_take_their_first_line() {
        let f = file(
            "src/lib.rs",
            vec![
                sl('@', "4 4"),
                sl(' ', "}"),
                sl('+', "fn n() {"),
                sl('+', "    x();"),
                sl('+', "}"),
            ],
        );
        let n = item(
            Status::Added,
            5,
            vec![sl('+', "fn n() {"), sl('+', "    x();"), sl('+', "}")],
        );
        assert_eq!(item_loc(&[f], &n), at("src/lib.rs", None, 5, "RIGHT"));
    }

    #[test]
    fn analyzed_files_list_their_changed_lines() {
        // The hunks only hold a change outside items; the item's change is
        // in the line lists.
        let mut f = file("src/lib.rs", vec![sl('@', "40 40"), sl('+', "mod x;")]);
        f.added_lines = vec![9, 40];
        f.removed_lines = vec![9];
        let mut it = item(Status::Changed, 8, vec![sl(' ', "fn f() {")]);
        it.source
            .extend([sl('-', "    a();"), sl('+', "    b();"), sl(' ', "}")]);
        assert_eq!(
            item_loc(std::slice::from_ref(&f), &it),
            at("src/lib.rs", None, 9, "RIGHT")
        );
        // Without the lists, it fits on no line.
        f.added_lines.clear();
        f.removed_lines.clear();
        assert_eq!(item_loc(&[f], &it), None);
    }

    #[test]
    fn rows_follow_from_the_changed_lines() {
        // Base line 5 became PR lines 5 and 6, and a line was added after
        // base line 15 (PR line 17): 10 unchanged lines apart, so two
        // hunks, with 3 lines of context each.
        let rows = rows_of_lines(&[5, 6, 17], &[5]);
        let r = |tag, old, new, hunk| Row {
            tag,
            old,
            new,
            hunk,
        };
        assert_eq!(
            rows,
            vec![
                r(' ', 2, 2, 0),
                r(' ', 3, 3, 0),
                r(' ', 4, 4, 0),
                r('-', 5, 5, 0),
                r('+', 6, 5, 0),
                r('+', 6, 6, 0),
                r(' ', 6, 7, 0),
                r(' ', 7, 8, 0),
                r(' ', 8, 9, 0),
                r(' ', 13, 14, 1),
                r(' ', 14, 15, 1),
                r(' ', 15, 16, 1),
                r('+', 16, 17, 1),
                r(' ', 16, 18, 1),
                r(' ', 17, 19, 1),
                r(' ', 18, 20, 1),
            ]
        );
        // The same as the diff with its context lines gives.
        let hunks = vec![
            sl('@', "2 2"),
            sl(' ', "2"),
            sl(' ', "3"),
            sl(' ', "4"),
            sl('-', "5"),
            sl('+', "5a"),
            sl('+', "5b"),
            sl(' ', "6"),
            sl(' ', "7"),
            sl(' ', "8"),
            sl('@', "13 14"),
            sl(' ', "13"),
            sl(' ', "14"),
            sl(' ', "15"),
            sl('+', "new"),
            sl(' ', "16"),
            sl(' ', "17"),
            sl(' ', "18"),
        ];
        assert_eq!(numbered(&hunks), rows);
        // Six unchanged lines apart: one hunk.
        let rows = rows_of_lines(&[1, 8], &[]);
        assert!(rows.iter().all(|r| r.hunk == 0));
        assert_eq!(rows.len(), 11);
    }

    #[test]
    fn ranges_stay_in_one_hunk_of_the_diff() {
        let hunk = |new: Vec<usize>| review::Hunk {
            id: "c::f#1".into(),
            new,
            old: Vec::new(),
            starts_added: true,
            ..Default::default()
        };
        let mut f = file("src/lib.rs", Vec::new());
        let it = item(Status::Changed, 1, Vec::new());
        // Lines 10 and 18 added, 7 unchanged lines apart: GitHub shows
        // them in two hunks, so the comment goes on the first.
        f.added_lines = vec![10, 18];
        let files = [f.clone()];
        assert_eq!(
            hunk_loc(&files, &it, &hunk(vec![10, 18])),
            at("src/lib.rs", None, 10, "RIGHT")
        );
        // 6 apart: one hunk, one range over both.
        f.added_lines = vec![10, 17];
        assert_eq!(
            hunk_loc(&[f], &it, &hunk(vec![10, 17])),
            at("src/lib.rs", Some(10), 17, "RIGHT")
        );
    }

    #[test]
    fn file_lines_go_on_their_lines() {
        let f = lib();
        let files = [f.clone()];
        let path = f.path.as_str();
        // Lines the diff shows, in one hunk: a range on them.
        assert_eq!(
            file_lines_loc(&files, path, None, Some((10, 11))),
            at(path, Some(10), 11, "RIGHT")
        );
        // A removed line and the added one after it.
        let rows = numbered(&f.hunks);
        let removed = rows.iter().find(|r| r.tag == '-').unwrap();
        let next = rows
            .iter()
            .find(|r| r.tag == '+' && r.hunk == removed.hunk)
            .unwrap();
        let l = file_lines_loc(
            &files,
            path,
            Some((removed.old, removed.old)),
            Some((next.new, next.new)),
        )
        .unwrap();
        assert_eq!(l.start_side, Some("LEFT"));
        assert_eq!(l.side, "RIGHT");
        // Lines the diff doesn't show: none.
        assert_eq!(file_lines_loc(&files, path, None, Some((20, 22))), None);
        // A hunk of the file: its added lines.
        let h = review::Hunk {
            new: vec![10, 11],
            old: vec![10],
            ..Default::default()
        };
        assert_eq!(
            file_hunk_loc(&files, path, &h),
            at(path, Some(10), 11, "RIGHT")
        );
    }

    #[test]
    fn hunks_prefer_their_added_lines() {
        // A change that starts with its removed line still goes on the
        // added ones: the PR's code.
        let h = review::Hunk {
            id: "c::f#1".into(),
            new: vec![10, 11],
            old: vec![10],
            starts_added: false,
            ..Default::default()
        };
        let it = item(Status::Changed, 8, Vec::new());
        assert_eq!(
            hunk_loc(&[lib()], &it, &h),
            at("src/lib.rs", Some(10), 11, "RIGHT")
        );
        // Only removed lines: the base side.
        let h = review::Hunk {
            id: "c::f#2".into(),
            new: Vec::new(),
            old: vec![39],
            starts_added: false,
            ..Default::default()
        };
        assert_eq!(
            hunk_loc(&[lib()], &it, &h),
            at("src/lib.rs", None, 39, "LEFT")
        );
    }

    #[test]
    fn items_outside_the_diff_fit_on_no_line() {
        let files = [lib()];
        // Lines 20 to 22: no hunk covers them.
        let h = item(Status::Changed, 20, vec![sl(' ', "fn h() {}")]);
        assert_eq!(item_loc(&files, &h), None);
        // Another file without a diff.
        let mut moved = item(Status::Added, 1, vec![sl('+', "fn f() {}")]);
        moved.info.file = "src/other.rs".into();
        assert_eq!(item_loc(&files, &moved), None);
    }

    #[test]
    fn files_take_their_first_changed_line() {
        let f = file(
            "README.md",
            vec![sl('@', "3 3"), sl(' ', "x"), sl('-', "old"), sl('+', "new")],
        );
        // A changed line: its new version.
        assert_eq!(file_loc(&f), at("README.md", None, 4, "RIGHT"));
        // Only removed lines: the first of them.
        let f = file(
            "README.md",
            vec![sl('@', "3 3"), sl(' ', "x"), sl('-', "old"), sl(' ', "y")],
        );
        assert_eq!(file_loc(&f), at("README.md", None, 4, "LEFT"));
        // An added line of a later change doesn't count.
        let f = file(
            "README.md",
            vec![sl('@', "3 3"), sl('-', "old"), sl(' ', "x"), sl('+', "new")],
        );
        assert_eq!(file_loc(&f), at("README.md", None, 3, "LEFT"));
        assert_eq!(file_loc(&file("logo.png", Vec::new())), None);
    }

    #[test]
    fn markdown_has_rules_between_comments() {
        let plain = |text: &str| Comment {
            link: None,
            ..comment(text, None)
        };
        let md = review_markdown(
            &[plain("First"), plain("Second\n\n- a list")],
            "Summary",
            Verdict::Comment,
        );
        assert_eq!(
            md,
            "**Review: Comments**\n\nSummary\n\n---\n\nOn `f`:\n\nFirst\n\n---\n\nOn `f`:\n\nSecond\n\n- a list\n"
        );
    }

    fn comment(text: &str, loc: Option<Loc>) -> Comment {
        Comment {
            name: "f".into(),
            part: String::new(),
            verdict: Verdict::Comment,
            text: text.into(),
            link: Some(format!("[{text}](url)")),
            loc,
        }
    }

    #[test]
    fn json_has_the_api_fields() {
        let comments = vec![
            Comment {
                verdict: Verdict::Changes,
                ..comment("Please rename.", at("src/lib.rs", None, 10, "RIGHT"))
            },
            comment("Split this.", at("src/lib.rs", Some(20), 24, "LEFT")),
            comment("Too large.", None),
        ];
        let v: Value =
            serde_json::from_str(&review_json(&comments, "", Verdict::Changes, "abc123", ""))
                .unwrap();
        assert_eq!(v["event"], "REQUEST_CHANGES");
        assert_eq!(v["commit_id"], "abc123");
        let c = v["comments"].as_array().unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0]["line"], 10);
        assert_eq!(c[0]["side"], "RIGHT");
        assert_eq!(c[0]["path"], "src/lib.rs");
        assert!(c[0].get("start_line").is_none());
        assert_eq!(c[1]["start_line"], 20);
        assert_eq!(c[1]["start_side"], "LEFT");
        assert_eq!(c[1]["line"], 24);
        // The comment that fits on no line is in the text, with its link.
        let body = v["body"].as_str().unwrap();
        assert!(body.contains("On `f` ([Too large.](url)):\n\nToo large."));
        assert!(!body.contains("Split this."));

        // A comment review needs a text even without any.
        let v: Value =
            serde_json::from_str(&review_json(&[], "", Verdict::Comment, "", "")).unwrap();
        assert!(!v["body"].as_str().unwrap().is_empty());
        assert!(v.get("commit_id").is_none());
        // An approval doesn't.
        let v: Value =
            serde_json::from_str(&review_json(&[], "", Verdict::Approve, "", "")).unwrap();
        assert!(v.get("body").is_none());
    }

    #[test]
    fn falls_back_to_comments_in_the_text() {
        let comments = vec![
            comment("a", at("src/lib.rs", None, 10, "RIGHT")),
            comment("b", None),
        ];
        let inline = review_value(&comments, "", Verdict::Comment, "abc", true, "");
        let text = review_value(&comments, "", Verdict::Comment, "abc", false, "");
        assert_eq!(inline["comments"].as_array().unwrap().len(), 1);
        assert_eq!(text["comments"].as_array().unwrap().len(), 0);
        let body = text["body"].as_str().unwrap();
        assert!(body.contains("([a](url))") && body.contains("([b](url))"));
        assert_eq!(text["commit_id"], "abc");
        // Only offered with inline comments.
        assert_eq!(fallback_html(&[comment("b", None)]), "");
        assert!(fallback_html(&comments).contains(r#"data-rv-out="cmd-text""#));
    }

    #[test]
    fn command_tries_an_approval_again_as_a_comment_review() {
        let d = Data::new(Output {
            meta: model::Meta {
                pr: Some(PrMeta {
                    repo: "o/r".into(),
                    number: 7,
                    head_commit: "head1full".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            crates: Vec::new(),
            items: Default::default(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        let comments = vec![comment("it's", at("src/lib.rs", None, 10, "RIGHT"))];
        let post = "gh api --method POST repos/o/r/pulls/7/reviews --input - --jq .html_url";
        let c = command(&d, &comments, "", Verdict::Comment, "", false).unwrap();
        assert!(c.starts_with("printf '%s' '{\n  \"event\": \"COMMENT\",\n"));
        assert!(c.ends_with(&format!(
            "}}' | sh -c 'review=$(cat)\npost() {{ {post}; }}\nprintf %s \"$review\" | post'"
        )));
        // The review is in the command once, also for an approval.
        let c = command(&d, &comments, "Nice", Verdict::Approve, "", false).unwrap();
        assert_eq!(c.matches("it\\u0027s").count(), 1);
        assert!(c.starts_with("printf '%s' '{\n  \"event\": \"APPROVE\",\n"));
        assert!(c.ends_with(&format!(
            "}}' | sh -c 'review=$(cat)\npost() {{ {post}; }}\nif link=$(printf %s \"$review\" | post 2>/dev/null); then echo \"$link\"; else\n  nl=$(printf \"\\134\\134n\")\n  printf %s \"$review\" | sed \"2s/APPROVE/COMMENT/; s/^  \\\"body\\\": \\\"/&Approved.$nl$nl/\" | post; fi'"
        )));
        // With every comment in the text, the review names no commit.
        assert!(c.contains("\"commit_id\": \"head1full\""));
        let c = command(&d, &comments, "", Verdict::Comment, "", true).unwrap();
        assert!(!c.contains("commit_id"));
        // Without a text, the comment review gets one.
        let c = command(&d, &[], "", Verdict::Approve, "", false).unwrap();
        assert!(c.contains(
            "sed \"2s/APPROVE\\\",/COMMENT\\\", \\\"body\\\": \\\"Approved.\\\",/\" | post; fi'"
        ));
    }

    #[test]
    fn command_checks_the_head_first() {
        let check = head_check("repos/o/r/pulls/7", "abc123", "abc");
        assert!(check.starts_with(
            "head=$(gh api repos/o/r/pulls/7 --jq .head.sha 2>/dev/null)\n[ \"${head:-abc123}\" = abc123 ] || echo \"Note: "
        ));
        // It is inside the command's single quotes.
        assert!(!check.contains(['\'', '\\']) && check.ends_with(" >&2\n"));
        // No check without a commit to compare with, or with one that isn't
        // a plain word.
        assert_eq!(head_check("repos/o/r/pulls/7", "", ""), "");
        assert_eq!(head_check("repos/o/r/pulls/7", "a b", "a"), "");
    }

    #[test]
    fn pretty_json_reads_in_order() {
        let comments = vec![comment("a", at("src/lib.rs", Some(8), 10, "RIGHT"))];
        let s = review_json(&comments, "Nice", Verdict::Comment, "abc", "");
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            v,
            review_value(&comments, "Nice", Verdict::Comment, "abc", true, "")
        );
        let pos = |k: &str| s.find(&format!("\"{k}\":")).unwrap();
        assert!(pos("event") < pos("commit_id"));
        assert!(pos("commit_id") < pos("comments"));
        assert!(pos("path") < pos("start_line"));
        assert!(pos("start_line") < pos("line"));
        assert!(pos("line") < pos("side") && pos("side") < pos("body"));
        assert!(s.ends_with("\n}"));
        // The review's text comes last, after the comments.
        assert!(s.rfind("\"body\":").unwrap() > s.find("\n  ]").unwrap());
        assert!(s.starts_with("{\n  \"event\": \"COMMENT\",\n"));
        assert_eq!(pretty(&json!({"comments": []})), "{\n  \"comments\": []\n}");
    }

    #[test]
    fn links_to_lines() {
        let pr = PrMeta {
            repo: "o/r".into(),
            base_rev: "base1".into(),
            base_commit: "base1full".into(),
            head_rev: "head1".into(),
            head_commit: "head1full".into(),
            ..Default::default()
        };
        assert_eq!(
            blob_url(&pr, "src/a b.rs", "RIGHT", Some((3, 5))),
            "https://github.com/o/r/blob/head1full/src/a%20b.rs#L3-L5"
        );
        assert_eq!(
            blob_url(&pr, "x.rs", "LEFT", Some((7, 7))),
            "https://github.com/o/r/blob/base1full/x.rs#L7"
        );
        let d = Data::new(Output {
            meta: model::Meta {
                pr: Some(pr),
                ..Default::default()
            },
            crates: Vec::new(),
            items: Default::default(),
            files: vec![ChangedFile {
                status: Status::Removed,
                ..file("old.png", Vec::new())
            }],
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        assert_eq!(
            place_link(&d, "file:old.png", None).unwrap(),
            "[`old.png`](https://github.com/o/r/blob/base1full/old.png)"
        );
        assert_eq!(
            place_link(&d, "x", at("a.rs", Some(2), 4, "RIGHT").as_ref()).unwrap(),
            "[`a.rs` lines 2–4](https://github.com/o/r/blob/head1full/a.rs#L2-L4)"
        );
        assert_eq!(
            place_link(&d, "x", at("a.rs", None, 7, "LEFT").as_ref()).unwrap(),
            "[`a.rs` line 7 (base)](https://github.com/o/r/blob/base1full/a.rs#L7)"
        );
    }

    #[test]
    fn shell_safe_quoting() {
        let v = json!({"body": "it's a \\ and \\' and \"q\"\nnext"});
        let s = shell_safe(&pretty(&v));
        assert!(!s.contains('\''));
        assert!(!s.contains("\\\\"));
        assert!(!s.contains("\\'"));
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap(), v);
    }

    #[test]
    fn backend_gets_the_review() {
        let d = |pr: Option<PrMeta>, backend: Option<&str>| {
            Data::new(Output {
                meta: model::Meta {
                    pr,
                    review_backend: backend.map(Into::into),
                    ..Default::default()
                },
                crates: Vec::new(),
                items: Default::default(),
                files: Vec::new(),
                externals: Default::default(),
                warnings: Vec::new(),
                semver_checks: None,
            })
        };
        let pr = || {
            Some(PrMeta {
                repo: "o/r".into(),
                number: 7,
                head_commit: "c0ffee".into(),
                ..Default::default()
            })
        };
        let page = d(pr(), Some("https://rsr.example.dev"));
        let c = comment("x", at("a.rs", None, 3, "RIGHT"));
        let sent = backend_draft(
            &page,
            std::slice::from_ref(&c),
            "Sum",
            Verdict::Changes,
            "M",
        )
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&sent).unwrap(),
            json!({
                "v": 1,
                "repo": "o/r",
                "number": 7,
                "review": review_value(&[c], "Sum", Verdict::Changes, "c0ffee", true, "M"),
            })
        );

        let html = backend_html(&page);
        assert!(
            html.contains(
                r#"action="https://rsr.example.dev/review" target="_blank" rel="noopener""#
            )
        );
        assert!(html.contains("<b>rsr.example.dev</b>"));
        assert_eq!(backend_html(&d(pr(), None)), "");
        assert_eq!(backend_html(&d(None, Some("https://rsr.example.dev"))), "");
        assert_eq!(
            backend_draft(&d(None, None), &[], "", Verdict::Comment, ""),
            None
        );
    }

    #[test]
    fn links_to_the_pr_without_comments() {
        let d = |pr: Option<PrMeta>| {
            Data::new(Output {
                meta: model::Meta {
                    pr,
                    ..Default::default()
                },
                crates: Vec::new(),
                items: Default::default(),
                files: Vec::new(),
                externals: Default::default(),
                warnings: Vec::new(),
                semver_checks: None,
            })
        };
        let pr = d(Some(PrMeta {
            repo: "o/r".into(),
            number: 7,
            ..Default::default()
        }));
        assert!(quick_html(&pr, &[]).contains(r#"href="https://github.com/o/r/pull/7""#));
        assert_eq!(quick_html(&pr, &[comment("x", None)]), "");
        assert_eq!(quick_html(&d(None), &[]), "");
    }

    #[test]
    fn posts() {
        let c = |loc: bool| comment("x", loc.then(|| at("a.rs", None, 1, "RIGHT")).flatten());
        assert!(
            posts_html(&[], "", Verdict::Approve)
                .starts_with("The command posts an <b>approval</b>. On your own PR")
        );
        assert_eq!(
            posts_html(&[c(true), c(true), c(false)], "Nice", Verdict::Changes),
            "The command posts a <b>request for changes</b>, your summary, 2 inline comments and 1 comment in the review's text."
        );
    }

    #[test]
    fn marks_go_at_the_end_of_the_text() {
        let m = "<!-- rust-semantic-review-marks v1 TWFu -->";
        let v = review_value(&[], "", Verdict::Comment, "", true, m);
        assert_eq!(
            v["body"],
            format!("Reviewed with Rust Semantic Review.\n\n{m}")
        );
        let v = review_value(&[], "Looks good", Verdict::Comment, "", true, m);
        assert_eq!(v["body"], format!("Looks good\n\n{m}"));
        let v = review_value(&[], "", Verdict::Approve, "", true, m);
        assert_eq!(v["body"], m);
    }
}
