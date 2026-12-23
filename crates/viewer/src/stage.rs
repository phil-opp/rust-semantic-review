//! The choices of a `stage` page (one made by `rust-semantic-review
//! local`): which changed lines to stage, and the command that stages
//! them with `rust-semantic-review local --apply`.
//!
//! The page has the verdicts of a review: approved changes get staged, and
//! on the page of the staged changes, those with requested changes get
//! unstaged.
//!
//! Approving an item stages all of its changed lines, also the
//! reformatted ones that a review doesn't count; on one change of it,
//! that change's lines. A file's boxes and line hunks work the same way.
//! A change to the imports that an item depends on (see
//! `model::ImportChange`) is staged with it, and so are the other lines
//! that go with it (see `model::HeldLines`): the header and closing brace
//! of its `impl` block, and the docs and declaration of a new module.
//! Lines that belong to no unit of the page stay unstaged, unless
//! everything else in their file is staged: then the file is staged as it
//! is in the working tree.

use crate::code::esc;
use crate::data::Data;
use crate::review;
use model::{ChangedFile, Item, StageFile, StageRequest};
use std::collections::{BTreeMap, BTreeSet};

/// Line numbers in one file: removed ones in the index's version, added
/// ones in the working tree's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Lines {
    old: BTreeSet<usize>,
    new: BTreeSet<usize>,
}

impl Lines {
    fn is_empty(&self) -> bool {
        self.old.is_empty() && self.new.is_empty()
    }

    fn len(&self) -> usize {
        self.old.len() + self.new.len()
    }

    fn contains_all(&self, other: &Lines) -> bool {
        other.old.is_subset(&self.old) && other.new.is_subset(&self.new)
    }
}

/// What the page's choices stage.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Per file: what to stage.
    pub files: Vec<StageFile>,
    /// Units chosen to stage (also in part), with the other verdict, and
    /// not reviewed.
    pub staged: usize,
    pub skipped: usize,
    pub open: usize,
    /// Files staged in part, with the number of their changed lines that
    /// belong to nothing on the page, and so stay unstaged.
    pub left: Vec<(String, usize)>,
    /// Files staged in part: their staged and changed lines.
    pub counts: BTreeMap<String, (usize, usize)>,
}

fn to_usize(lines: &[u32]) -> Vec<usize> {
    lines.iter().map(|&l| l as usize).collect()
}

/// Lines of `it` with the given tag (`+` in the working tree, `-` in the
/// index), each in its file.
fn item_lines(it: &Item, tag: char) -> (String, Vec<usize>) {
    let path = match tag {
        '-' => it.old_file.clone().unwrap_or_else(|| it.info.file.clone()),
        _ => it.info.file.clone(),
    };
    // A moved item's unchanged lines are removed from one file and added
    // to the other.
    let moved = it.old_file.as_ref().is_some_and(|f| *f != it.info.file);
    if !moved {
        return (path, crate::post::item_lines(it, &[tag]));
    }
    let (mut o, mut n) = (it.old_line.unwrap_or(it.info.line), it.info.line);
    let mut out = Vec::new();
    for l in &it.source {
        let t = if matches!(l.0, '+' | '-') { l.0 } else { ' ' };
        if t == tag || t == ' ' {
            out.push(if tag == '-' { o } else { n });
        }
        o += usize::from(t != '+');
        n += usize::from(t != '-');
    }
    (path, out)
}

/// A change's lines with the rest of the reformatted lines it is part of
/// (see `model::Reformatted`): a call that gets an argument and that
/// rustfmt splits over several lines changes some of them, which are the
/// change, and only rewraps the others, which are not. Staging one
/// without the others would leave half of the call in each version.
fn with_reformatted(it: &Item, old: &[usize], new: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let (o0, n0) = (it.old_line.unwrap_or(it.info.line), it.info.line);
    let (mut o, mut n) = (old.to_vec(), new.to_vec());
    for g in &it.reformatted {
        let go = o0 + g.old as usize..o0 + (g.old + g.old_len) as usize;
        let gn = n0 + g.new as usize..n0 + (g.new + g.new_len) as usize;
        if old.iter().any(|l| go.contains(l)) || new.iter().any(|l| gn.contains(l)) {
            o.extend(go.filter(|l| !old.contains(l)));
            n.extend(gn.filter(|l| !new.contains(l)));
        }
    }
    (o, n)
}

fn add(map: &mut BTreeMap<String, Lines>, path: &str, old: &[usize], new: &[usize]) {
    let e = map.entry(path.to_string()).or_default();
    e.old.extend(old);
    e.new.extend(new);
}

/// Where a page shows the changed lines of a file: for each added line,
/// the base side's line it comes after, and for each removed line, the
/// head side's line it comes after.
#[derive(Default)]
struct Anchors {
    new: BTreeMap<usize, usize>,
    old: BTreeMap<usize, usize>,
}

/// The anchors of the changed lines of a diff (`@` lines with "old new").
fn diff_anchors(lines: &[model::SourceLine], to: &mut Anchors) {
    let (mut o, mut n) = (1usize, 1usize);
    for l in lines {
        match l.0 {
            '@' => {
                let mut it = l.1.split(' ').filter_map(|x| x.parse::<usize>().ok());
                o = it.next().unwrap_or(1);
                n = it.next().unwrap_or(1);
            }
            '+' => {
                to.new.entry(n).or_insert(o - 1);
                n += 1;
            }
            '-' => {
                to.old.entry(o).or_insert(n - 1);
                o += 1;
            }
            _ => {
                o += 1;
                n += 1;
            }
        }
    }
}

/// The anchors of the changed lines of a changed item that stays in its
/// file, as the item's diff shows them.
fn item_anchors(it: &Item, to: &mut Anchors) {
    if it.status != model::Status::Changed
        || it.old_file.as_ref().is_some_and(|f| *f != it.info.file)
    {
        return;
    }
    let (mut o, mut n) = (it.old_line.unwrap_or(it.info.line), it.info.line);
    for l in &it.source {
        match l.0 {
            '+' => {
                to.new.insert(n, o - 1);
                n += 1;
            }
            '-' => {
                to.old.insert(o, n - 1);
                o += 1;
            }
            _ => {
                o += 1;
                n += 1;
            }
        }
    }
}

/// The changed lines of a file that its own unit shows: for a file of the
/// Rust analysis only those outside items.
fn file_unit_lines(f: &ChangedFile) -> Lines {
    let mut l = Lines::default();
    let mut take = |lines: &[model::SourceLine]| {
        let (old, new) = crate::files::changed_lines(lines);
        l.old.extend(old);
        l.new.extend(new);
    };
    take(&f.hunks);
    for p in &f.parts {
        take(&p.lines);
    }
    l
}

/// Every changed line of a file.
fn all_lines(f: &ChangedFile) -> Lines {
    if f.analyzed {
        Lines {
            old: f.removed_lines.iter().map(|&l| l as usize).collect(),
            new: f.added_lines.iter().map(|&l| l as usize).collect(),
        }
    } else {
        file_unit_lines(f)
    }
}

/// Whether a file can only be staged whole: one without a line diff.
fn whole_only(f: &ChangedFile) -> bool {
    f.lang == "binary" || f.lang == "symlink" || f.too_large || (f.hunks.is_empty() && !f.analyzed)
}

/// Chooses the lines of the added (or removed) items around a chosen one
/// that are their own, not their other items': the header and closing
/// brace of a new `impl` whose method is staged, without its other
/// methods. Else the staged method would be outside of any `impl`.
fn with_new_parents(d: &Data, it: &Item, chosen: &mut BTreeMap<String, Lines>) {
    let mut at = it;
    while let Some(parent) = at.info.parent.as_deref().and_then(|p| d.item(p)) {
        let tag = match parent.status {
            model::Status::Added => '+',
            model::Status::Removed => '-',
            _ => break,
        };
        let (path, lines) = item_lines(parent, tag);
        let mut inner = BTreeSet::new();
        for child in d
            .items()
            .filter(|c| c.info.parent.as_deref() == Some(&parent.info.id))
        {
            inner.extend(item_lines(child, tag).1);
        }
        let own: Vec<usize> = lines.into_iter().filter(|l| !inner.contains(l)).collect();
        match tag {
            '+' => add(chosen, &path, &[], &own),
            _ => add(chosen, &path, &own, &[]),
        }
        at = parent;
    }
}

/// The lines of a file that are staged with items: its imports' changes
/// and its held lines, each with its removed and added lines and the
/// items it goes with, and whether only with all of these together.
fn with_items(f: &ChangedFile) -> impl Iterator<Item = (&[u32], &[u32], &[String], bool)> {
    let imports = f
        .imports
        .iter()
        .map(|i| (&i.old[..], &i.new[..], &i.items[..], false));
    let held = f
        .held
        .iter()
        .map(|h| (&h.old[..], &h.new[..], &h.items[..], h.all));
    imports.chain(held)
}

/// On a `stage` page, for the page of a new or removed module: a note
/// that its declaration and docs are staged with its items, which is
/// where those lines went (see `model::HeldKind`). Empty if neither is.
pub fn module_note(d: &Data, m: &str) -> String {
    let mut decl = None;
    let mut docs = false;
    let mut all = false;
    for f in &d.out.files {
        for h in &f.held {
            // Docs held by the module alone go with its own review control.
            if h.module.as_deref() != Some(m) || h.items.iter().all(|i| i == m) {
                continue;
            }
            match h.kind {
                model::HeldKind::ModDecl => {
                    decl = Some(&f.path);
                    all = h.all;
                }
                model::HeldKind::ModuleDocs => docs = true,
                _ => {}
            }
        }
    }
    if let (Some(p), true) = (decl, all) {
        return format!(
            r#"<div class="note">Its declaration in <code>{}</code> is staged once all of its items are.</div>"#,
            esc(p)
        );
    }
    let what = match (decl, docs) {
        (Some(p), true) => format!(
            "Its declaration in <code>{}</code> and its docs are",
            esc(p)
        ),
        (Some(p), false) => format!("Its declaration in <code>{}</code> is", esc(p)),
        (None, true) => "Its docs are".to_string(),
        (None, false) => return String::new(),
    };
    format!(r#"<div class="note">{what} staged with any of its items.</div>"#)
}

pub fn plan(d: &Data) -> Plan {
    let mut plan = Plan::default();
    // What units of the page hold, and what was chosen.
    let mut held: BTreeMap<String, Lines> = BTreeMap::new();
    let mut chosen: BTreeMap<String, Lines> = BTreeMap::new();
    let mut whole: BTreeSet<String> = BTreeSet::new();
    let mut whole_items: BTreeSet<String> = BTreeSet::new();
    let unstaging = d.out.meta.stage.as_ref().is_some_and(|s| s.staged);
    // Where the page shows each added line (see `item_anchors`): items
    // first, which can pair lines differently than the file's diff.
    let mut anchors: BTreeMap<String, Anchors> = BTreeMap::new();
    for it in d.items() {
        item_anchors(it, anchors.entry(it.info.file.clone()).or_default());
    }
    // Files outside the analysis: their line diff is the file's. Not
    // for the others, whose line diffs (only the code outside items)
    // pair lines as a diff of the whole file does, not as the items' do:
    // there the tool's line diff, made to keep the page's chosen lines
    // apart, places the rest.
    for f in d.out.files.iter().filter(|f| !f.analyzed) {
        diff_anchors(&f.hunks, anchors.entry(f.path.clone()).or_default());
    }
    // The lines that items hold. The line diff of a file in the analysis
    // shows changes outside items with a few changed lines around them,
    // which can be items' lines: those are the items'.
    let mut in_items: BTreeMap<String, Lines> = BTreeMap::new();
    // Not a module with changed docs: it holds its whole file.
    for it in d
        .items()
        .filter(|it| review::is_unit_item(it) && it.info.kind != model::Kind::Mod)
    {
        let (old_path, old) = item_lines(it, '-');
        let (new_path, new) = item_lines(it, '+');
        add(&mut in_items, &old_path, &old, &[]);
        add(&mut in_items, &new_path, &[], &new);
    }
    let not_items = |path: &str, old: &[usize], new: &[usize]| {
        let empty = Lines::default();
        let held = in_items.get(path).unwrap_or(&empty);
        (
            old.iter()
                .copied()
                .filter(|l| !held.old.contains(l))
                .collect::<Vec<_>>(),
            new.iter()
                .copied()
                .filter(|l| !held.new.contains(l))
                .collect::<Vec<_>>(),
        )
    };
    // Imports that items depend on, and other lines that go with items,
    // are held by those items.
    for f in &d.out.files {
        for (old, new, ..) in with_items(f) {
            add(&mut held, &f.path, &to_usize(old), &to_usize(new));
        }
    }
    for unit in review::units() {
        let hunks = review::hunks_of(&unit);
        // Decisions on hunks come first: a unit's verdict that its hunks
        // add up to (see `review::hunks_verdict`) acts on all of them
        // otherwise, as requested changes would if one hunk is unstaged.
        let by_hunk = hunks
            .iter()
            .any(|h| review::mark(&h.id) == Some(review::Mark::Done));
        let picked: Vec<&review::Hunk> = hunks
            .iter()
            .filter(|h| by_hunk && review::chosen(&h.id))
            .collect();
        // Every change chosen one by one is the whole unit, with the lines
        // that are in none of them (only reformatted ones).
        let whole_unit = if by_hunk {
            !hunks.is_empty() && picked.len() == hunks.len()
        } else {
            review::chosen(&unit)
        };
        let some = whole_unit || !picked.is_empty();
        if !review::is_step(&unit) {
            // Counted with the module or type it moved with.
        } else if some {
            plan.staged += 1;
        } else if review::mark(&unit) == Some(review::Mark::Done) {
            plan.skipped += 1;
        } else {
            plan.open += 1;
        }
        if let Some(path) = unit.strip_prefix("file:") {
            let Some(f) = d.out.files.iter().find(|f| f.path == path) else {
                continue;
            };
            if !f.analyzed && whole_only(f) {
                if whole_unit {
                    whole.insert(path.to_string());
                }
                continue;
            }
            let mine = file_unit_lines(f);
            let to = |l: &Lines| {
                (
                    l.old.iter().copied().collect::<Vec<_>>(),
                    l.new.iter().copied().collect::<Vec<_>>(),
                )
            };
            let (o, n) = to(&mine);
            let (o, n) = not_items(path, &o, &n);
            add(&mut held, path, &o, &n);
            if whole_unit {
                add(&mut chosen, path, &o, &n);
            } else {
                for h in &picked {
                    let (o, n) = not_items(path, &h.old, &h.new);
                    add(&mut chosen, path, &o, &n);
                }
            }
            continue;
        }
        let Some(it) = d.item(&unit) else { continue };
        let (old_path, old) = item_lines(it, '-');
        let (new_path, new) = item_lines(it, '+');
        add(&mut held, &old_path, &old, &[]);
        add(&mut held, &new_path, &[], &new);
        if whole_unit {
            add(&mut chosen, &old_path, &old, &[]);
            add(&mut chosen, &new_path, &[], &new);
        } else {
            for h in &picked {
                let (o, n) = with_reformatted(it, &h.old, &h.new);
                add(&mut chosen, &old_path, &o, &[]);
                add(&mut chosen, &new_path, &[], &n);
            }
        }
        if some {
            with_new_parents(d, it, &mut chosen);
            if whole_unit {
                whole_items.insert(unit.clone());
            }
            // The imports it depends on, and the other lines that go
            // with it.
            for f in &d.out.files {
                let mine = with_items(f)
                    .filter(|&(.., items, all)| items.contains(&unit) && (unstaging || !all));
                for (old, new, ..) in mine {
                    add(&mut chosen, &f.path, &to_usize(old), &to_usize(new));
                }
            }
        }
    }
    // The lines that go only with all of their items. When unstaging, the
    // first item that comes back needs them again (see above).
    if !unstaging {
        for f in &d.out.files {
            for (old, new, items, all) in with_items(f) {
                if all && items.iter().all(|i| whole_items.contains(i)) {
                    add(&mut chosen, &f.path, &to_usize(old), &to_usize(new));
                }
            }
        }
    }
    let Some(stage) = &d.out.meta.stage else {
        return plan;
    };
    for f in &d.out.files {
        let Some(blobs) = stage.files.get(&f.path) else {
            continue;
        };
        let file = |whole: bool, l: &Lines| StageFile {
            path: f.path.clone(),
            base: blobs.base.clone(),
            head: blobs.head.clone(),
            whole,
            old: if whole {
                Vec::new()
            } else {
                l.old.iter().map(|&x| x as u32).collect()
            },
            new: if whole {
                Vec::new()
            } else {
                l.new.iter().map(|&x| x as u32).collect()
            },
            after: if whole {
                Vec::new()
            } else {
                let at = anchors.get(&f.path);
                l.new
                    .iter()
                    .map(|x| Some(*at?.new.get(x)? as u32))
                    .collect()
            },
            after_old: if whole || !stage.staged {
                Vec::new()
            } else {
                let at = anchors.get(&f.path);
                l.old
                    .iter()
                    .map(|x| Some(*at?.old.get(x)? as u32))
                    .collect()
            },
        };
        if whole.contains(&f.path) {
            plan.files.push(file(true, &Lines::default()));
            continue;
        }
        let c = chosen.get(&f.path).cloned().unwrap_or_default();
        if c.is_empty() {
            continue;
        }
        let all = all_lines(f);
        let h = held.get(&f.path).cloned().unwrap_or_default();
        // Everything that can be chosen is: the whole file, also the lines
        // that nothing on the page holds, and its last line break.
        if c.contains_all(&all) || c.contains_all(&h) {
            plan.files.push(file(true, &c));
            continue;
        }
        let left = Lines {
            old: all.old.difference(&h.old).copied().collect(),
            new: all.new.difference(&h.new).copied().collect(),
        };
        if !left.is_empty() {
            plan.left.push((f.path.clone(), left.len()));
        }
        // The page's lines come from the items' diffs, which can count a
        // line as changed that the file's diff keeps (see `stage::partial`
        // in the tool).
        let changed = h.old.union(&all.old).count() + h.new.union(&all.new).count();
        plan.counts.insert(f.path.clone(), (c.len(), changed));
        plan.files.push(file(false, &c));
    }
    plan
}

/// The request that `local --apply` reads.
fn request(d: &Data, plan: &Plan) -> StageRequest {
    let stage = d.out.meta.stage.clone().unwrap_or_default();
    StageRequest {
        project: d.out.meta.project.clone().unwrap_or_default(),
        prefix: stage.prefix,
        unstage: stage.staged,
        files: plan.files.clone(),
    }
}

/// The command that stages (or unstages) the choices. Like the command
/// that posts a review (see `post::command`), it pipes the JSON in, quoted
/// so that it works the same in bash, zsh and fish.
pub fn command(d: &Data) -> String {
    let json = serde_json::to_string(&request(d, &plan(d))).unwrap_or_default();
    format!(
        "printf '%s' '{}' | rust-semantic-review local --apply -",
        crate::post::shell_safe(&json)
    )
}

/// The dialog that sums up the choices and offers the command.
pub fn dialog_html(d: &Data) -> String {
    let p = plan(d);
    let unstage = d.out.meta.stage.as_ref().is_some_and(|s| s.staged);
    // The words for both kinds of page.
    let (act, acted, rest) = if unstage {
        ("unstage", "unstaged", "staged")
    } else {
        ("stage", "staged", "unstaged")
    };
    let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
    let units = |k: usize| n(k, "item or file", "items and files");
    let stay = |k: usize| if k == 1 { "stays" } else { "stay" };
    let (chosen, other) = if unstage {
        ("with changes requested", "approved")
    } else {
        ("approved", "with changes requested")
    };
    // Only the first one says what is counted, and none counts to 0.
    let counts = [
        (p.staged, chosen, format!("to {act}")),
        (p.skipped, other, format!("{} {rest}", stay(p.skipped))),
        (
            p.open,
            "not reviewed yet",
            format!("{} {rest}", stay(p.open)),
        ),
    ];
    let facts: Vec<String> = counts
        .iter()
        .filter(|(k, ..)| *k > 0)
        .enumerate()
        .map(|(i, (k, what, effect))| {
            let count = if i == 0 { units(*k) } else { k.to_string() };
            format!("{count} {what} ({effect})")
        })
        .collect();
    let left: String = p
        .left
        .iter()
        .map(|(path, k)| {
            format!(
                r#"<p class="note">{} of <code>{}</code> {} to nothing on this page (reformatting inside a change that is only {acted} in part, for example) and {} {rest}.</p>"#,
                n(*k, "changed line", "changed lines"),
                esc(path),
                if *k == 1 { "belongs" } else { "belong" },
                if *k == 1 { "stays" } else { "stay" },
            )
        })
        .collect();
    let list: String = p
        .files
        .iter()
        .map(|f| {
            let what = if f.whole {
                match (f.base.is_empty(), f.head.is_empty()) {
                    (true, _) => "new file".to_string(),
                    (_, true) => "removed".to_string(),
                    _ => "whole file".to_string(),
                }
            } else {
                let (k, all) = p.counts.get(&f.path).copied().unwrap_or_default();
                format!("{k} of {all} changed lines")
            };
            format!(
                r#"<li><code>{}</code> <span class="dim">{}</span></li>"#,
                esc(&f.path),
                esc(&what)
            )
        })
        .collect();
    let after = if unstage {
        "Afterwards, <code>git diff --cached</code> shows what is still staged, and <code>rust-semantic-review local</code> makes the pages again."
    } else {
        "Afterwards, <code>git diff --cached</code> shows what is staged, and <code>rust-semantic-review local</code> makes a page of what is left."
    };
    let action = if p.files.is_empty() && p.staged > 0 {
        // Such as an enum on the page only for a change to its impls.
        format!(
            r#"<p class="sub">Nothing to {act} yet: what you {} has no {rest} lines of its own.</p>"#,
            if unstage {
                "requested changes on"
            } else {
                "approved"
            }
        )
    } else if p.files.is_empty() {
        format!(
            r#"<p class="sub">Nothing to {act} yet: {} an item, a change or a file first.</p>"#,
            if unstage {
                "<b>✗ Request changes</b> on"
            } else {
                "<b>✓ Approve</b>"
            }
        )
    } else {
        format!(
            r#"<h4>What gets {acted}</h4><ul class="rv-list">{list}</ul>
<h4>{} it</h4>
<p class="sub">This page can't change your repository. Copy the command and run it in a terminal, anywhere in the repository. It works in bash, zsh and fish, with <code>rust-semantic-review</code> on your <code>PATH</code> (else put the path to it there).</p>
<div class="rv-row"><button data-rv-out="stage" class="primary">Copy command</button></div>
<textarea id="rv-out" class="hidden" rows="6" readonly></textarea>
<p class="sub">It changes nothing if one of these files changed since this page was made: then make the page again. {after}</p>"#,
            if unstage { "Unstage" } else { "Stage" }
        )
    };
    format!(
        r#"<div class="rv-finish"><p>{}.</p>{left}{action}</div>"#,
        facts.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Output, SourceLine, StageBlobs, StageMeta, Status};

    fn sl(t: char, s: &str) -> SourceLine {
        SourceLine(t, s.into())
    }

    /// A page with one changed function in `src/lib.rs`, whose file also
    /// changed an import, and a text file with two changes.
    fn data() -> Data {
        let mut it = Item {
            status: Status::Changed,
            ..Default::default()
        };
        it.info.id = "c::f".into();
        it.info.name = "f".into();
        it.info.kind = model::Kind::Fn;
        it.info.module = "c".into();
        it.info.file = "src/lib.rs".into();
        // After the new import.
        it.info.line = 4;
        it.old_line = Some(3);
        it.source = vec![
            sl(' ', "fn f() {"),
            sl('-', "    a();"),
            sl('+', "    b();"),
            sl(' ', "}"),
        ];
        let lib = ChangedFile {
            path: "src/lib.rs".into(),
            status: Status::Changed,
            lang: "rust".into(),
            analyzed: true,
            outside_items: 1,
            hunks: vec![sl('@', "1 1"), sl('+', "use x;")],
            added_lines: vec![1, 5],
            removed_lines: vec![4],
            ..Default::default()
        };
        let mut text = vec![sl('@', "1 1"), sl('-', "one"), sl('+', "1")];
        text.extend((2..=10).map(|i| sl(' ', &format!("{i}"))));
        text.push(sl('@', "20 20"));
        text.push(sl('-', "twenty"));
        text.push(sl('+', "20"));
        let notes = ChangedFile {
            path: "notes.txt".into(),
            status: Status::Changed,
            lang: "text".into(),
            hunks: text,
            ..Default::default()
        };
        let blobs = |i: &str, w: &str| StageBlobs {
            base: i.into(),
            head: w.into(),
        };
        let mut out = Output {
            meta: Default::default(),
            crates: vec!["c".into()],
            items: Default::default(),
            files: vec![lib, notes],
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        };
        out.items.insert(it.info.id.clone(), it);
        out.meta.project = Some("p".into());
        out.meta.stage = Some(StageMeta {
            prefix: String::new(),
            files: [
                ("src/lib.rs".to_string(), blobs("i1", "w1")),
                ("notes.txt".to_string(), blobs("i2", "w2")),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        });
        Data::new(out)
    }

    #[test]
    fn imports_are_staged_with_the_items_that_use_them() {
        use review::Verdict::Approve;
        let mut d = data();
        let lib = &mut d.out.files[0];
        lib.outside_items = 0;
        lib.hunks.clear();
        lib.imports = vec![model::ImportChange {
            lines: vec![sl('@', "1 1"), sl('+', "use x;")],
            old: vec![],
            new: vec![1],
            items: vec!["c::f".into()],
        }];
        let d = Data::new(d.out);
        // The file has nothing of its own to stage left.
        review::set_for_test(&d, &[]);
        assert_eq!(plan(&d).open, 2);
        // The function brings its import along: the whole file.
        review::set_for_test(&d, &[("c::f", Approve)]);
        let p = plan(&d);
        assert_eq!(p.files.len(), 1);
        assert!(p.files[0].whole, "{:?}", p.files[0]);
        // Its card shows the import.
        let it = d.item("c::f").unwrap();
        let (n, html) = d.imports_html(it);
        assert_eq!(n, 1);
        // Folded, under its own summary.
        assert!(
            html.starts_with(r#"<details class="src-imports"><summary>"#),
            "{html}"
        );
        assert!(d.source_html(it, None, false).contains("1 import change"));
    }

    #[test]
    fn held_lines_are_staged_with_their_items() {
        use review::Verdict::Approve;
        let mut d = data();
        let lib = &mut d.out.files[0];
        // Line 2, an `impl` header, goes with the function; the import
        // on line 1 stays a line outside items.
        lib.added_lines = vec![1, 2, 5];
        lib.held = vec![model::HeldLines {
            kind: model::HeldKind::ImplBlock,
            module: None,
            old: vec![],
            new: vec![2],
            items: vec!["c::f".into()],
            all: false,
        }];
        let d = Data::new(d.out);
        review::set_for_test(&d, &[("c::f", Approve)]);
        let p = plan(&d);
        let f = &p.files[0];
        assert_eq!((f.path.as_str(), f.whole), ("src/lib.rs", false));
        assert_eq!((f.old.clone(), f.new.clone()), (vec![4], vec![2, 5]));
        // Only a new module's page mentions them.
        assert_eq!(module_note(&d, "c"), "");
    }

    #[test]
    fn lines_that_several_items_need_are_staged_with_the_last_of_them() {
        use review::Verdict::Approve;
        let mut d = data();
        let mut g = d.out.items["c::f"].clone();
        g.info.id = "c::g".into();
        (g.info.line, g.old_line) = (12, Some(12));
        d.out.items.insert(g.info.id.clone(), g);
        let lib = &mut d.out.files[0];
        lib.outside_items = 0;
        lib.hunks.clear();
        lib.added_lines = vec![5, 13];
        lib.removed_lines = vec![1, 4, 13];
        lib.held = vec![model::HeldLines {
            kind: model::HeldKind::Imports,
            old: vec![1],
            items: vec!["c::f".into(), "c::g".into()],
            all: true,
            ..Default::default()
        }];
        let mut d = Data::new(d.out);
        let old_lines = |d: &Data, chosen: &[(&str, review::Verdict)]| {
            review::set_for_test(d, chosen);
            let f = plan(d).files.remove(0);
            (f.whole, f.old)
        };
        // `g` still needs the import.
        assert_eq!(
            old_lines(&d, &[("c::f", Approve)]),
            (false, vec![4]),
            "one of two"
        );
        assert!(old_lines(&d, &[("c::f", Approve), ("c::g", Approve)]).0);
        // Unstaging one of them brings the import back.
        d.out.meta.stage.as_mut().unwrap().staged = true;
        let (whole, old) = old_lines(&d, &[("c::f", review::Verdict::Changes)]);
        assert!(!whole && old.contains(&1), "{old:?}");
    }

    #[test]
    fn stages_what_was_chosen() {
        use review::Verdict::{Approve, Changes};
        let d = data();
        review::set_for_test(&d, &[]);
        assert!(review::staging());
        let p = plan(&d);
        assert_eq!((p.staged, p.skipped, p.open), (0, 0, 3));
        assert!(p.files.is_empty());
        let html = dialog_html(&d);
        assert!(html.contains("<b>✓ Approve</b> an item"), "{html}");
        assert!(
            html.contains("<p>3 items and files not reviewed yet (stay unstaged).</p>"),
            "{html}"
        );

        // The function only: the import stays unstaged.
        review::set_for_test(&d, &[("c::f", Approve)]);
        let p = plan(&d);
        assert_eq!(p.files.len(), 1);
        let f = &p.files[0];
        assert_eq!((f.path.as_str(), f.whole), ("src/lib.rs", false));
        assert_eq!((f.old.clone(), f.new.clone()), (vec![4], vec![5]));
        assert_eq!((f.base.as_str(), f.head.as_str()), ("i1", "w1"));
        // `b();` replaces `a();`, the old line 4.
        assert_eq!(f.after, [Some(4)]);
        let html = dialog_html(&d);
        assert!(
            html.contains("1 item or file approved (to stage)"),
            "{html}"
        );
        assert!(
            html.contains("2 not reviewed yet (stay unstaged)"),
            "{html}"
        );

        // And the import: everything, so the whole file.
        review::set_for_test(&d, &[("c::f", Approve), ("file:src/lib.rs", Approve)]);
        let p = plan(&d);
        assert!(p.files[0].whole);

        // One of the text file's two changes.
        let hunks = review::hunks_of("file:notes.txt");
        assert_eq!(hunks.len(), 2);
        review::set_for_test(&d, &[(&hunks[0].id, Changes), (&hunks[1].id, Approve)]);
        let p = plan(&d);
        assert_eq!((p.staged, p.skipped, p.open), (1, 0, 2));
        let f = p.files.iter().find(|f| f.path == "notes.txt").unwrap();
        assert_eq!(
            (f.whole, f.old.clone(), f.new.clone()),
            (false, vec![20], vec![20])
        );
        let cmd = command(&d);
        assert!(cmd.starts_with("printf '%s' '{\"project\":\"p\""), "{cmd}");
        assert!(
            cmd.ends_with("' | rust-semantic-review local --apply -"),
            "{cmd}"
        );
    }

    #[test]
    fn unstages_what_was_chosen() {
        use review::Verdict::{Approve, Changes};
        let mut d = data();
        if let Some(stage) = d.out.meta.stage.as_mut() {
            stage.staged = true;
        }
        review::set_for_test(&d, &[]);
        assert!(review::unstaging());
        // Approving keeps a change staged: nothing to do.
        review::set_for_test(&d, &[("c::f", Approve)]);
        let p = plan(&d);
        assert!(p.files.is_empty());
        assert_eq!((p.staged, p.skipped, p.open), (0, 1, 2));
        assert!(dialog_html(&d).contains("Nothing to unstage yet"));

        // Unstaging the function: its lines, and where they go back to.
        review::set_for_test(&d, &[("c::f", Changes)]);
        let p = plan(&d);
        assert_eq!(p.files.len(), 1);
        let f = &p.files[0];
        assert_eq!((f.path.as_str(), f.whole), ("src/lib.rs", false));
        assert_eq!((f.old.clone(), f.new.clone()), (vec![4], vec![5]));
        assert_eq!(f.after_old.len(), f.old.len());
        let html = dialog_html(&d);
        assert!(
            html.contains("1 item or file with changes requested (to unstage)"),
            "{html}"
        );
        assert!(html.contains("What gets unstaged"), "{html}");
        assert!(command(&d).contains("\"unstage\":true"));
    }

    #[test]
    fn staging_each_change_stages_its_reformatted_lines() {
        use review::Verdict::Approve;
        let mut it = Item {
            status: Status::Changed,
            ..Default::default()
        };
        it.info.id = "c::f".into();
        it.info.name = "f".into();
        it.info.kind = model::Kind::Fn;
        it.info.module = "c".into();
        it.info.file = "src/lib.rs".into();
        it.info.line = 1;
        it.old_line = Some(1);
        // A call that gets two more calls before it, which rustfmt splits
        // over four lines, and another change further down.
        it.source = vec![
            sl(' ', "fn f() {"),
            sl('-', "    a.push(x);"),
            sl('+', "    a"),
            sl('+', "        .entry(k)"),
            sl('+', "        .or_default()"),
            sl('+', "        .push(x);"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl(' ', "    b();"),
            sl('-', "    c(1);"),
            sl('+', "    c(2);"),
            sl(' ', "}"),
        ];
        let span = |line: u32, end: u32| model::TokenSpan {
            line,
            start: 8,
            end,
        };
        it.reformatted = vec![model::Reformatted {
            old: 1,
            old_len: 1,
            new: 1,
            new_len: 4,
            added: vec![span(2, 17), span(3, 21)],
            removed: Vec::new(),
            requalified_added: Vec::new(),
            requalified_removed: Vec::new(),
        }];
        let lib = ChangedFile {
            path: "src/lib.rs".into(),
            status: Status::Changed,
            lang: "rust".into(),
            analyzed: true,
            added: 5,
            removed: 2,
            added_lines: vec![2, 3, 4, 5, 14],
            removed_lines: vec![2, 11],
            ..Default::default()
        };
        let mut out = Output {
            meta: Default::default(),
            crates: vec!["c".into()],
            items: Default::default(),
            files: vec![lib],
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        };
        out.items.insert(it.info.id.clone(), it);
        out.meta.project = Some("p".into());
        out.meta.stage = Some(StageMeta {
            prefix: String::new(),
            files: [(
                "src/lib.rs".to_string(),
                StageBlobs {
                    base: "i".into(),
                    head: "w".into(),
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        });
        let d = Data::new(out);
        review::set_for_test(&d, &[]);
        let hunks = review::hunks_of("c::f");
        assert_eq!(hunks.len(), 2, "{hunks:?}");
        // Each change staged on its own: all of the item's lines.
        let marks: Vec<(&str, _)> = hunks.iter().map(|h| (h.id.as_str(), Approve)).collect();
        review::set_for_test(&d, &marks);
        let p = plan(&d);
        assert!(p.left.is_empty(), "{:?}", p.left);
        assert!(p.files[0].whole, "{:?}", p.files);
        // Only the first: the whole reformatted call, not the other one.
        review::set_for_test(&d, &[(&hunks[0].id, Approve)]);
        let p = plan(&d);
        let f = &p.files[0];
        assert_eq!((f.old.clone(), f.new.clone()), (vec![2], vec![2, 3, 4, 5]));
    }
}
