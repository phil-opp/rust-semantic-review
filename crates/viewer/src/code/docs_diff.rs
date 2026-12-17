//! Word diffs of doc comments and Markdown files.

use super::{
    esc,
    markdown::{doc_blocks, docs_html, is_link_def, render_markdown},
};
use crate::data::Data;
use model::Ref;
use std::collections::BTreeMap;

/// A part of an item's view (signature, a doc paragraph, the source, …)
/// and the change marker it gets: `m-add`, `m-del`, `m-chg`, or none.
pub struct Seg {
    pub bar: &'static str,
    pub html: String,
}

impl Seg {
    pub fn new(bar: &'static str, html: String) -> Seg {
        Seg { bar, html }
    }
}

/// Renders parts in order. Neighboring parts with the same marker share
/// one continuous bar, so an added item has a single bar along all of it.
pub fn marked_html(segs: impl IntoIterator<Item = Seg>) -> String {
    let mut out = String::new();
    let mut run: Option<(&'static str, String)> = None;
    let flush = |out: &mut String, run: &mut Option<(&'static str, String)>| {
        if let Some((bar, html)) = run.take() {
            out.push_str(&format!(r#"<div class="mark {bar}">{html}</div>"#));
        }
    };
    for seg in segs {
        if seg.html.is_empty() {
            continue;
        }
        match &mut run {
            Some((bar, html)) if *bar == seg.bar => html.push_str(&seg.html),
            _ => {
                flush(&mut out, &mut run);
                if seg.bar.is_empty() {
                    out.push_str(&seg.html);
                } else {
                    run = Some((seg.bar, seg.html));
                }
            }
        }
    }
    flush(&mut out, &mut run);
    out
}

/// Docs with their changes marked paragraph by paragraph (a list or code
/// block counts as one): added, changed and removed ones get a marker,
/// removed ones are struck out, and a changed paragraph shows either its
/// changed words or, if that isn't safe, its previous text on demand.
/// `runs_doctests`: as for [`docs_html`].
pub fn docs_diff_segs(
    d: &Data,
    old: &str,
    new: &str,
    refs: &BTreeMap<String, Ref>,
    runs_doctests: bool,
) -> Vec<Seg> {
    diff_segs(d, old, new, refs, Some(runs_doctests))
}

/// [`docs_diff_segs`] for a Markdown file.
pub fn markdown_diff_segs(d: &Data, old: &str, new: &str) -> Vec<Seg> {
    diff_segs(d, old, new, &BTreeMap::new(), None)
}

fn diff_segs(
    d: &Data,
    old: &str,
    new: &str,
    refs: &BTreeMap<String, Ref>,
    doctests: Option<bool>,
) -> Vec<Seg> {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    let (a, a_defs) = doc_blocks(old);
    let (b, b_defs) = doc_blocks(new);
    let no_refs = BTreeMap::new();
    let block = |text: &str, defs: &str, refs: &BTreeMap<String, Ref>, bar: &'static str| {
        let html = if text.lines().all(is_link_def) {
            // Definitions render as nothing; show a changed one as text.
            if bar.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<div class="docs"><div class="dblk"><code>{}</code></div></div>"#,
                    esc(text.trim())
                )
            }
        } else {
            // An added paragraph is tinted, like added words: the bar alone
            // is easy to miss next to the word marks of changed ones.
            let class = if bar == "m-add" { "docs added" } else { "docs" };
            format!(
                r#"<div class="{class}"><div class="dblk">{}</div></div>"#,
                render_markdown(d, &format!("{text}\n{defs}"), refs, doctests)
            )
        };
        Seg::new(bar, html)
    };
    // Changed blocks: their changed words marked in place, or, if that
    // can't be shown well, the new blocks plus the old ones on demand.
    let changed = |out: &mut Vec<Seg>, old: &[String], new: &[String]| {
        // Both sides link the same way, so that only real changes differ.
        let render = |blocks: &[String], defs: &str| -> String {
            blocks
                .iter()
                .map(|t| block(t, defs, refs, "m-chg").html)
                .collect()
        };
        if let Some(html) = word_diff_html(&render(old, &a_defs), &render(new, &b_defs)) {
            out.push(Seg::new("m-chg", html));
            return;
        }
        for t in new {
            out.push(block(t, &b_defs, refs, "m-chg"));
        }
        let previous = marked_html(old.iter().map(|t| block(t, &a_defs, &no_refs, "m-del")));
        out.push(Seg::new(
            "",
            format!(
                r#"<details class="dblk-old"><summary>previous text</summary>{previous}</details>"#
            ),
        ));
    };
    let mut out = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        let (old_range, new_range) = (op.old_range(), op.new_range());
        match op {
            DiffOp::Equal { .. } => {
                for t in &b[new_range] {
                    out.push(block(t, &b_defs, refs, ""));
                }
            }
            DiffOp::Insert { .. } => {
                for t in &b[new_range] {
                    out.push(block(t, &b_defs, refs, "m-add"));
                }
            }
            DiffOp::Delete { .. } => {
                for t in &a[old_range] {
                    out.push(block(t, &a_defs, &no_refs, "m-del"));
                }
            }
            DiffOp::Replace { .. } if old_range.len() == new_range.len() => {
                // Paragraph by paragraph.
                for (i, j) in old_range.zip(new_range) {
                    changed(&mut out, &a[i..i + 1], &b[j..j + 1]);
                }
            }
            DiffOp::Replace { .. } => changed(&mut out, &a[old_range], &b[new_range]),
        }
    }
    out
}

/// [`docs_diff_segs`], rendered on their own.
#[cfg(test)]
pub fn docs_diff_html(d: &Data, old: &str, new: &str, refs: &BTreeMap<String, Ref>) -> String {
    marked_html(docs_diff_segs(d, old, new, refs, true))
}

/// Splits rendered HTML into tags, character references, words, runs of
/// whitespace and single other characters.
pub(super) fn html_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '<' => rest.find('>').map_or(1, |i| i + 1),
            // Bytes, not a string slice: the 12th byte can be inside a
            // multibyte character.
            '&' => rest
                .bytes()
                .take(12)
                .position(|b| b == b';')
                .filter(|&i| rest[1..i].chars().all(|c| c.is_alphanumeric() || c == '#'))
                .map_or(1, |i| i + 1),
            c if c.is_whitespace() => rest
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(rest.len()),
            c if c.is_alphanumeric() || c == '_' => rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len()),
            c => c.len_utf8(),
        };
        out.push(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

pub(super) fn is_tag(t: &str) -> bool {
    t.starts_with('<') && t.len() > 1
}

/// Visible text other than whitespace.
pub(super) fn is_text(t: &str) -> bool {
    !is_tag(t) && !t.trim().is_empty()
}

/// A paragraph's changes word by word: the new HTML with removed text in
/// `<del>` and added text in `<ins>`. It keeps the new version's structure
/// (removed text only brings along inline tags that open and close within
/// it), so the result is valid wherever the new HTML is. `None` for code
/// blocks, and for text rewritten so much that marking words won't help.
pub(super) fn word_diff_html(old: &str, new: &str) -> Option<String> {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    if old.contains("<pre") || new.contains("<pre") {
        return None;
    }
    let (a, b) = (html_tokens(old), html_tokens(new));
    // A line break in a paragraph is just a space.
    let norm = |toks: &[&str]| -> Vec<String> {
        toks.iter()
            .map(|t| {
                if t.trim().is_empty() {
                    " ".to_string()
                } else {
                    t.to_string()
                }
            })
            .collect()
    };
    let (ka, kb) = (norm(&a), norm(&b));
    let ops = capture_diff_slices(Algorithm::Myers, &ka, &kb);
    let words = |toks: &[&str]| toks.iter().filter(|t| is_text(t)).count();
    let same: usize = ops
        .iter()
        .filter_map(|op| match op {
            DiffOp::Equal { new_index, len, .. } => Some(words(&b[*new_index..new_index + len])),
            _ => None,
        })
        .sum();
    // At least half of the shorter version must remain.
    if same * 2 < words(&a).min(words(&b)) {
        return None;
    }
    // Segments: unchanged (old range, new range), or changed. Changes
    // separated only by whitespace are merged, so that a rewritten phrase
    // reads as one removal and one insertion.
    type R = std::ops::Range<usize>;
    let mut segs: Vec<(bool, R, R)> = Vec::new();
    for op in ops {
        let (o, n) = (op.old_range(), op.new_range());
        if let DiffOp::Equal { .. } = op {
            segs.push((false, o, n));
            continue;
        }
        let ws_between = match segs.as_slice() {
            [.., (true, ..), (false, _, r)] => {
                !b[r.clone()].iter().any(|t| is_text(t) || is_tag(t))
            }
            _ => false,
        };
        if ws_between {
            segs.pop();
        }
        match segs.last_mut() {
            Some((true, po, pn)) => {
                po.end = o.end;
                pn.end = n.end;
            }
            _ => segs.push((true, o, n)),
        }
    }
    // Short unchanged bits between changes ("of", "that", a comma) make a
    // rewritten sentence hard to read: they join the changes around them
    // when they are no longer than either.
    let chars = |toks: &[&str]| -> usize {
        toks.iter()
            .filter(|t| is_text(t))
            .map(|t| t.chars().count())
            .sum()
    };
    let size = |o: &R, n: &R| chars(&a[o.clone()]).max(chars(&b[n.clone()]));
    let mut k = 1;
    while k + 1 < segs.len() {
        let (chg, ref o, ref n) = segs[k];
        let (before, after) = (&segs[k - 1], &segs[k + 1]);
        if !chg
            && before.0
            && after.0
            && size(o, n) <= size(&before.1, &before.2).min(size(&after.1, &after.2))
        {
            let (o_end, n_end) = (after.1.end, after.2.end);
            segs[k - 1].1.end = o_end;
            segs[k - 1].2.end = n_end;
            segs.drain(k..k + 2);
            k = k.saturating_sub(1).max(1);
        } else {
            k += 1;
        }
    }
    // A change of tags alone (a link target, emphasis) would be invisible:
    // extend it to the next word, which then shows as changed.
    let mut k = 0;
    while k < segs.len() {
        let (chg, o, n) = segs[k].clone();
        let tags_only = chg
            && !a[o.clone()].iter().chain(&b[n.clone()]).any(|t| is_text(t))
            && a[o.clone()].iter().chain(&b[n.clone()]).any(|t| is_tag(t));
        if !tags_only {
            k += 1;
            continue;
        }
        // Swallow what follows up to and including the next word.
        loop {
            let (next_chg, so, sn) = segs.get(k + 1).cloned()?;
            let word = b[sn.clone()].iter().position(|t| is_text(t));
            match word {
                Some(w) if !next_chg && w + 1 < sn.len() => {
                    let cut = w + 1;
                    segs[k].1.end = so.start + cut;
                    segs[k].2.end = sn.start + cut;
                    segs[k + 1] = (false, so.start + cut..so.end, sn.start + cut..sn.end);
                    break;
                }
                _ => {
                    segs[k].1.end = so.end;
                    segs[k].2.end = sn.end;
                    segs.remove(k + 1);
                    let has_word = word.is_some() || a[so].iter().any(|t| is_text(t));
                    if has_word {
                        break;
                    }
                }
            }
        }
        // A change right after it (closing tags, say) joins it.
        if let Some((true, no, nn)) = segs.get(k + 1).cloned() {
            segs[k].1.end = no.end;
            segs[k].2.end = nn.end;
            segs.remove(k + 1);
        }
        k += 1;
    }
    let mut out = String::new();
    for (chg, o, n) in segs {
        if !chg {
            out.push_str(&b[n].concat());
            continue;
        }
        let (old, new) = (&a[o], &b[n]);
        if old.iter().any(|t| is_text(t)) {
            let keep_tags = inline_balanced(old);
            let text: String = old
                .iter()
                .filter(|t| keep_tags || !is_tag(t))
                .copied()
                .collect();
            // Spaces before it stay outside the mark, as for insertions.
            out.push_str(&text[..text.len() - text.trim_start().len()]);
            let class = if super::short_punct_html(&text) {
                "wd pt"
            } else {
                "wd"
            };
            out.push_str(&format!(r#"<del class="{class}">{}</del>"#, text.trim()));
        }
        // The new tokens in order, their text marked: as a whole if its
        // tags are inline ones, else between the tags.
        if new.iter().any(|t| is_text(t)) && inline_balanced(new) {
            let run = new.concat();
            let inner = run.trim();
            let lead = &run[..run.len() - run.trim_start().len()];
            let trail = &run[run.trim_end().len()..];
            out.push_str(&format!(r#"{lead}<ins class="wd">{inner}</ins>{trail}"#));
            continue;
        }
        let mut k = 0;
        while k < new.len() {
            if is_tag(new[k]) {
                out.push_str(new[k]);
                k += 1;
                continue;
            }
            let end = new[k..]
                .iter()
                .position(|t| is_tag(t))
                .map_or(new.len(), |e| k + e);
            let run = new[k..end].concat();
            if new[k..end].iter().any(|t| is_text(t)) {
                // Spaces around the words stay outside the mark.
                let inner = run.trim();
                let lead = &run[..run.len() - run.trim_start().len()];
                let trail = &run[run.trim_end().len()..];
                out.push_str(&format!(r#"{lead}<ins class="wd">{inner}</ins>{trail}"#));
            } else {
                out.push_str(&run);
            }
            k = end;
        }
    }
    Some(out)
}

/// Whether the tags among some tokens are inline ones that each close
/// again among them, so that they can be kept in removed text.
fn inline_balanced(toks: &[&str]) -> bool {
    let mut stack = Vec::new();
    for t in toks.iter().filter(|t| is_tag(t)) {
        let (close, body) = match t.strip_prefix("</") {
            Some(b) => (true, b),
            None => (false, &t[1..]),
        };
        let name: String = body
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if !matches!(
            name.as_str(),
            "code" | "em" | "strong" | "a" | "span" | "del"
        ) {
            return false;
        }
        if close {
            if stack.pop() != Some(name) {
                return false;
            }
        } else {
            stack.push(name);
        }
    }
    stack.is_empty()
}

/// Docs before and after, side by side, with changed paragraphs aligned.
pub fn docs_compare_html(d: &Data, it: &model::Item) -> String {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    let old = it.old_docs.as_deref().unwrap_or("");
    let new = &it.info.docs;
    let runs = d.runs_doctests(&it.info.id);
    let (a, a_defs) = doc_blocks(old);
    let (b, b_defs) = doc_blocks(new);
    let no_refs = BTreeMap::new();
    let render =
        |blocks: &[String], defs: &str, refs: &BTreeMap<String, Ref>, bar: &'static str| {
            marked_html(blocks.iter().map(|t| {
                Seg::new(
                    bar,
                    format!(
                        r#"<div class="dblk">{}</div>"#,
                        docs_html(d, &format!("{t}\n{defs}"), refs, runs)
                    ),
                )
            }))
        };
    let mut rows = String::new();
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        let (o, n) = (op.old_range(), op.new_range());
        let (left, right) = match op {
            DiffOp::Equal { .. } => (
                render(&a[o], &a_defs, &no_refs, ""),
                render(&b[n], &b_defs, &it.info.doc_refs, ""),
            ),
            DiffOp::Delete { .. } => (render(&a[o], &a_defs, &no_refs, "m-del"), String::new()),
            DiffOp::Insert { .. } => (
                String::new(),
                render(&b[n], &b_defs, &it.info.doc_refs, "m-add"),
            ),
            DiffOp::Replace { .. } => (
                render(&a[o], &a_defs, &no_refs, "m-chg"),
                render(&b[n], &b_defs, &it.info.doc_refs, "m-chg"),
            ),
        };
        rows.push_str(&format!(
            r#"<div class="cmp-cell">{left}</div><div class="cmp-cell">{right}</div>"#
        ));
    }
    format!(
        r#"<div class="cmp docs"><div class="cmp-h">Before (base)</div><div class="cmp-h">After (PR)</div>{rows}</div>"#
    )
}

/// A block of changed lines of highlighted code (removed lines and the
/// added lines that replace them) with the text that differs between the
/// two sides wrapped in `<span class="wc">`. The lines of a side are
/// compared as one text, so words that only moved to another line, as in
/// a rewrapped comment, aren't marked, and lines that are all new are
/// marked whole. A line's indentation and comment marker (`//`, `///`,
/// `//!` or `#`) count as a line break and are marked only if no line of
/// the other side has the same marker. Only the text is compared, not the
/// highlighting or links around it, and a change of whitespace alone isn't
/// marked.
///
/// The block is judged in regions: lines of the two sides that share an
/// unchanged word belong to one region. A region of which less than half
/// of the shorter side remains is marked whole, since marking its few
/// common words (a `(` or `=>`) wouldn't help. So a method chain that was
/// joined into one line gets its changed words marked even when the lines
/// around it were rewritten. A removed line of which no word is kept isn't
/// marked at all (see `unmark_gone_lines`). `None` if no region keeps
/// enough, and for blocks too long to compare.
///
/// Brackets are kept or marked with their partners (see `pair_brackets`),
/// so that a marked `{` comes with its marked `}` when both are among the
/// lines.
pub fn mark_changed_lines(old: &[String], new: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let a: Vec<Vec<&str>> = old.iter().map(|l| html_tokens(l)).collect();
    let b: Vec<Vec<&str>> = new.iter().map(|l| html_tokens(l)).collect();
    let (changed_a, changed_b) = changed_tokens(&a, &b)?;
    let render = |toks: &[Vec<&str>], changed: &[Vec<bool>]| -> Vec<String> {
        toks.iter()
            .zip(changed)
            .map(|(t, c)| render_marked(t, c))
            .collect()
    };
    Some((render(&a, &changed_a), render(&b, &changed_b)))
}

/// For each token of each line, whether it is marked.
type Marks = Vec<Vec<bool>>;

/// Which tokens of the lines of [`mark_changed_lines`] are marked.
fn changed_tokens(a: &[Vec<&str>], b: &[Vec<&str>]) -> Option<(Marks, Marks)> {
    let (ta, tb) = (Text::of(a), Text::of(b));
    if ta.keys.len().max(tb.keys.len()) > MAX_COMPARED_TOKENS {
        return None;
    }
    let mut changed_a: Vec<Vec<bool>> = a.iter().map(|l| vec![false; l.len()]).collect();
    let mut changed_b: Vec<Vec<bool>> = b.iter().map(|l| vec![false; l.len()]).collect();
    // Marks the text tokens of a key; a line break only if its marker
    // isn't on the other side.
    let mark = |changed: &mut [Vec<bool>], toks: &[Vec<&str>], t: &Text, other: &Text, k: usize| {
        if t.breaks[k] && other.has_break(&t.keys[k]) {
            return;
        }
        for &(l, i) in &t.pos[k] {
            changed[l][i] = is_text(toks[l][i]);
        }
    };
    // Regions are judged by the keys in common as found, before brackets
    // are paired: a bracket that loses its match isn't a reason to show a
    // line as rewritten.
    let found = common_keys(&ta, &tb);
    let mut same = found.clone();
    pair_brackets(&ta, &tb, &mut same);
    let (mut in_a, mut in_b) = (vec![false; ta.keys.len()], vec![false; tb.keys.len()]);
    for &(ka, kb) in &same {
        in_a[ka] = true;
        in_b[kb] = true;
    }
    for k in (0..ta.keys.len()).filter(|&k| !in_a[k]) {
        mark(&mut changed_a, a, &ta, &tb, k);
    }
    for k in (0..tb.keys.len()).filter(|&k| !in_b[k]) {
        mark(&mut changed_b, b, &tb, &ta, k);
    }
    // Regions of lines joined by unchanged words, each with the words
    // that pair them.
    let mut regions: Vec<Region> = Vec::new();
    for (ka, kb) in found.into_iter().filter(|&(_, kb)| tb.word(kb)) {
        let (la, lb) = (ta.pos[ka][0].0, tb.pos[kb][0].0);
        match regions.last_mut() {
            Some(r) if la <= r.old.1 || lb <= r.new.1 => {
                r.old.1 = r.old.1.max(la);
                r.new.1 = r.new.1.max(lb);
                r.same.push((ka, kb));
            }
            _ => regions.push(Region {
                old: (la, la),
                new: (lb, lb),
                same: vec![(ka, kb)],
            }),
        }
    }
    let (words_a, words_b) = (ta.line_words(), tb.line_words());
    let mut kept = false;
    for r in &regions {
        let words =
            |w: &[usize], (first, last): (usize, usize)| -> usize { w[first..=last].iter().sum() };
        if r.same.len() * 2 >= words(&words_a, r.old).min(words(&words_b, r.new)) {
            kept = true;
            continue;
        }
        for &(ka, kb) in &r.same {
            mark(&mut changed_a, a, &ta, &tb, ka);
            mark(&mut changed_b, b, &tb, &ta, kb);
        }
    }
    if !kept {
        return None;
    }
    // A kept bracket that a region marked takes its partner along, on
    // both sides, so that the block reads as changed as a whole.
    let marked =
        |changed: &[Vec<bool>], t: &Text, k: usize| t.pos[k].iter().any(|&(l, i)| changed[l][i]);
    for &(x, y) in &same {
        let (Some(px), Some(py)) = (ta.partner[x], tb.partner[y]) else {
            continue;
        };
        if marked(&changed_a, &ta, x)
            || marked(&changed_a, &ta, px)
            || marked(&changed_b, &tb, y)
            || marked(&changed_b, &tb, py)
        {
            for k in [x, px] {
                mark(&mut changed_a, a, &ta, &tb, k);
            }
            for k in [y, py] {
                mark(&mut changed_b, b, &tb, &ta, k);
            }
        }
    }
    keep_trailing_commas(a, &mut changed_a);
    keep_trailing_commas(b, &mut changed_b);
    unmark_gone_lines(a, &ta, &mut changed_a);
    Some((changed_a, changed_b))
}

/// Takes the marks off removed lines of which almost nothing is kept: no
/// word, and less than half of their tokens, such as a `println!(…);` of
/// which only the `)` matched. Such a line is shown as removed as a whole
/// (see `has_marks`), and its marks would only suggest that some of it
/// lives on. A line such as `old();` that became `new();` keeps its marks.
///
/// So does a line of closing brackets alone (`}` or `});`) that closes a
/// block whose opening bracket is marked on a line that keeps its marks,
/// so that the two marks show which block was removed.
fn unmark_gone_lines(toks: &[Vec<&str>], t: &Text, changed: &mut [Vec<bool>]) {
    let word = |t: &str| t.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let gone: Vec<bool> = toks
        .iter()
        .zip(changed.iter())
        .map(|(t, c)| {
            let text: Vec<(&str, bool)> = t
                .iter()
                .zip(c.iter())
                .filter(|(t, _)| is_text(t))
                .map(|(t, &c)| (*t, c))
                .collect();
            let kept = text.iter().filter(|(_, c)| !c).count();
            !text.iter().any(|&(t, c)| !c && word(t)) && kept * 2 < text.len()
        })
        .collect();
    let mut closes_kept = vec![false; toks.len()];
    for (k, p) in t.partner.iter().enumerate() {
        let (Some(p), [(l, i)]) = (*p, t.pos[k].as_slice()) else {
            continue;
        };
        let (pl, pi) = t.pos[p][0];
        if pl != *l && changed[*l][*i] && changed[pl][pi] && !gone[pl] {
            closes_kept[*l] = !toks[*l].iter().any(|t| !is_tag(t) && word(t));
        }
    }
    for (l, c) in changed.iter_mut().enumerate() {
        if gone[l] && !closes_kept[l] {
            c.fill(false);
        }
    }
}

/// Whether a line's HTML from [`mark_changed_lines`] has changed text
/// marked, so that some of it lives on in the other side.
pub fn has_marks(html: &str) -> bool {
    html.contains(r#"<span class="wc"#)
}

/// Takes the mark off a comma that ends a line after an unchanged token,
/// before a line that starts with an unchanged closing bracket: the comma
/// that rustfmt adds after the last argument when it splits a call over
/// several lines.
fn keep_trailing_commas(toks: &[Vec<&str>], changed: &mut [Vec<bool>]) {
    let text = |l: usize| (0..toks[l].len()).filter(move |&i| is_text(toks[l][i]));
    for l in 0..toks.len().saturating_sub(1) {
        let mut line = text(l).rev();
        let (Some(comma), Some(before)) = (line.next(), line.next()) else {
            continue;
        };
        let closes = text(l + 1).next().is_some_and(|i| {
            matches!(toks[l + 1][i].trim(), ")" | "]" | "}") && !changed[l + 1][i]
        });
        if toks[l][comma] == "," && changed[l][comma] && !changed[l][before] && closes {
            changed[l][comma] = false;
        }
    }
}

/// The keys that `a` and `b` have in common, as pairs of indices in order.
///
/// Names and other words are matched first and anchor the rest, which is
/// matched between them: otherwise a run of punctuation such as `(x, y)`
/// that moved to another statement can win over the names around it, as
/// over `match self.tasks` of a method chain that was joined into one
/// line. A name matched on its own, away from the others, is no anchor if
/// a whole line lies between it and the next or previous one, as `get` of
/// a new `self.tasks.get(…)` and of an old `entry.get()` two lines below
/// `self.tasks`: it only happens to be in both.
fn common_keys(a: &Text, b: &Text) -> Vec<(usize, usize)> {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    let named = |k: &String| k.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let wa: Vec<usize> = (0..a.keys.len()).filter(|&k| named(&a.keys[k])).collect();
    let wb: Vec<usize> = (0..b.keys.len()).filter(|&k| named(&b.keys[k])).collect();
    let ka: Vec<&String> = wa.iter().map(|&k| &a.keys[k]).collect();
    let kb: Vec<&String> = wb.iter().map(|&k| &b.keys[k]).collect();
    // Pairs of indices in `wa` and `wb`.
    let mut named_pairs = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &ka, &kb) {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            named_pairs.extend((0..len).map(|i| (old_index + i, new_index + i)));
        }
    }
    let (line_a, line_b) = (|i: usize| a.pos[wa[i]][0].0, |i: usize| b.pos[wb[i]][0].0);
    // Whether a whole line with words lies between two matched names.
    let (words_a, words_b) = (a.line_words(), b.line_words());
    let skips = |(pa, pb): (usize, usize), (na, nb): (usize, usize)| {
        let between = |words: &[usize], from: usize, to: usize| {
            words[(from + 1).min(to)..to].iter().any(|&w| w > 0)
        };
        between(&words_a, line_a(pa), line_a(na)) || between(&words_b, line_b(pb), line_b(nb))
    };
    let next_to = |(pa, pb): (usize, usize), (na, nb): (usize, usize)| pa + 1 == na && pb + 1 == nb;
    let kept: Vec<bool> = (0..named_pairs.len())
        .map(|i| {
            let prev = i.checked_sub(1).map(|j| named_pairs[j]);
            let next = named_pairs.get(i + 1).copied();
            let p = named_pairs[i];
            let alone =
                !prev.is_some_and(|q| next_to(q, p)) && !next.is_some_and(|n| next_to(p, n));
            !alone || !(prev.is_some_and(|q| skips(q, p)) || next.is_some_and(|n| skips(p, n)))
        })
        .collect();
    // A name that is no anchor may be paired with the wrong one of two
    // equal names: the old `registry` of `registry.add(…)` with the new
    // `registry` of a new `registry.check(…)` before it, rather than with
    // the one of `.map(|()| { registry.add(…) })`. If the same name is
    // right next to an anchor, it is paired with that one instead.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, &p) in named_pairs.iter().enumerate() {
        if kept[i] {
            pairs.push(p);
            continue;
        }
        let prev = pairs.last().copied();
        let next = (i + 1..named_pairs.len())
            .find(|&j| kept[j])
            .map(|j| named_pairs[j]);
        let fits = |(ca, cb): (usize, usize)| {
            (ca == p.0 || cb == p.1)
                && ka[ca] == kb[cb]
                && prev.is_none_or(|(qa, qb)| qa < ca && qb < cb)
                && next.is_none_or(|(na, nb)| ca < na && cb < nb)
        };
        let before_next = next.and_then(|(na, nb)| Some((na.checked_sub(1)?, nb.checked_sub(1)?)));
        let after_prev = prev.map(|(qa, qb)| (qa + 1, qb + 1));
        if let Some(c) = [before_next, after_prev]
            .into_iter()
            .flatten()
            .find(|&c| c.0 < ka.len() && c.1 < kb.len() && fits(c))
        {
            pairs.push(c);
        }
    }
    let anchors: Vec<(usize, usize)> = pairs.into_iter().map(|(i, j)| (wa[i], wb[j])).collect();
    // The rest, between each two anchors and after the last. Names left
    // out of the anchors stay unmatched.
    let mut out = Vec::new();
    let (mut sa, mut sb) = (0, 0);
    let end = (a.keys.len(), b.keys.len());
    for (ea, eb) in anchors.into_iter().chain([end]) {
        let ops = capture_diff_slices(Algorithm::Myers, &a.keys[sa..ea], &b.keys[sb..eb]);
        for op in ops {
            if let DiffOp::Equal {
                old_index,
                new_index,
                len,
            } = op
            {
                out.extend(
                    (0..len)
                        .map(|i| (sa + old_index + i, sb + new_index + i))
                        .filter(|&(k, _)| !named(&a.keys[k])),
                );
            }
        }
        if ea < end.0 {
            out.push((ea, eb));
        }
        (sa, sb) = (ea + 1, eb + 1);
    }
    out
}

/// Makes the kept brackets of `same` (the keys that `a` and `b` have in
/// common) keep their partners too, so that a block is kept or changed as
/// a whole: a `{` is only kept if it is kept with its `}`. Otherwise a
/// lone marked `{` or `}` would leave the reader to look for the other.
///
/// A kept bracket whose partner was paired with another one (two
/// closing braces in a row, say, of which the wrong one was kept) takes
/// that partner from it if only punctuation and whitespace stand in the
/// way; otherwise it is marked. A bracket whose partner is outside the
/// lines is only kept with one whose partner is outside them too.
fn pair_brackets(a: &Text, b: &Text, same: &mut Vec<(usize, usize)>) {
    let named = |k: &String| k.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    // Each fix keeps a pair of partners or drops a pair, which can leave
    // another bracket without its partner, so it takes a few rounds.
    let rounds = 4 * a.partner.iter().filter(|p| p.is_some()).count();
    for _ in 0..=rounds {
        let broken = same.iter().enumerate().find_map(|(k, &(x, y))| {
            match (a.partner[x], b.partner[y]) {
                // Not brackets, or both partners outside the lines.
                (None, None) => None,
                (Some(px), Some(py)) if same.binary_search(&(px, py)).is_ok() => None,
                (Some(px), Some(py)) => Some((k, Some((px, py)))),
                _ => Some((k, None)),
            }
        });
        let Some((k, partners)) = broken else {
            return;
        };
        // The pairs in the way of keeping the partners: those of either
        // of them, and those that would cross them.
        let blocking = |(px, py): (usize, usize)| {
            move |&(u, v): &(usize, usize)| u == px || v == py || (u < px) != (v < py)
        };
        match partners {
            Some(p)
                if same
                    .iter()
                    .filter(|q| blocking(p)(q))
                    .all(|&(u, _)| !named(&a.keys[u])) =>
            {
                same.retain(|q| !blocking(p)(q));
                let at = same.partition_point(|&q| q < p);
                same.insert(at, p);
            }
            _ => {
                same.remove(k);
            }
        }
    }
}

/// Lines of both sides of `mark_changed_lines` that share unchanged words
/// (first and last line of each side), and those words' keys.
struct Region {
    old: (usize, usize),
    new: (usize, usize),
    same: Vec<(usize, usize)>,
}

/// The most tokens a side of `mark_changed_lines` compares, which keeps the
/// diff fast (a long paragraph has a few hundred).
const MAX_COMPARED_TOKENS: usize = 5000;

/// The text of lines of highlighted code, as `mark_changed_lines` compares
/// it: the keys it is compared by, and for each key, the tokens it stands
/// for (by line and position) and whether it is a line break.
struct Text {
    lines: usize,
    keys: Vec<String>,
    pos: Vec<Vec<(usize, usize)>>,
    breaks: Vec<bool>,
    /// For each bracket outside strings and comments, the key of the one
    /// that closes or opens it, if that is among the lines.
    partner: Vec<Option<usize>>,
}

impl Text {
    fn of(lines: &[Vec<&str>]) -> Text {
        let mut t = Text {
            lines: lines.len(),
            keys: Vec::new(),
            pos: Vec::new(),
            breaks: Vec::new(),
            partner: Vec::new(),
        };
        // Open brackets, by key.
        let mut open: Vec<usize> = Vec::new();
        for (l, toks) in lines.iter().enumerate() {
            let text: Vec<usize> = (0..toks.len()).filter(|&i| !is_tag(toks[i])).collect();
            let quoted = quoted_tokens(toks, false);
            // Each line starts with a line break: its indentation and
            // comment marker.
            let marker = comment_marker(&text.iter().map(|&i| toks[i]).collect::<Vec<_>>());
            let key: String = text[..marker].iter().map(|&i| toks[i].trim()).collect();
            t.keys.push(format!("\n{key}"));
            t.pos.push(text[..marker].iter().map(|&i| (l, i)).collect());
            t.breaks.push(true);
            t.partner.push(None);
            for &i in &text[marker..] {
                let key = if toks[i].trim().is_empty() {
                    " "
                } else {
                    toks[i]
                };
                let k = t.keys.len();
                t.keys.push(key.to_string());
                t.pos.push(vec![(l, i)]);
                t.breaks.push(false);
                t.partner.push(None);
                if quoted[i] {
                    continue;
                }
                match key {
                    "{" | "(" | "[" => open.push(k),
                    "}" | ")" | "]" => {
                        let opener = match key {
                            "}" => "{",
                            ")" => "(",
                            _ => "[",
                        };
                        // A stray closing bracket closes nothing.
                        if let Some(&o) = open.last().filter(|&&o| t.keys[o] == opener) {
                            open.pop();
                            t.partner[o] = Some(k);
                            t.partner[k] = Some(o);
                        }
                    }
                    _ => {}
                }
            }
        }
        t
    }

    /// Whether some line break has the given key.
    fn has_break(&self, key: &str) -> bool {
        self.keys
            .iter()
            .zip(&self.breaks)
            .any(|(k, &b)| b && k == key)
    }

    /// Whether the `k`th key is a word or other visible text (not
    /// whitespace or a line break).
    fn word(&self, k: usize) -> bool {
        !self.breaks[k] && self.keys[k] != " "
    }

    /// How many words each line has.
    fn line_words(&self) -> Vec<usize> {
        let mut out = vec![0; self.lines];
        for k in (0..self.keys.len()).filter(|&k| self.word(k)) {
            out[self.pos[k][0].0] += 1;
        }
        out
    }
}

/// Which tokens of a line of highlighted code are in a string, a comment
/// or an attribute, where brackets don't pair, and where `skip_removed`,
/// in the removed text that an inline diff shows on the new side (see
/// [`mark_spans`]).
pub(super) fn quoted_tokens(toks: &[&str], skip_removed: bool) -> Vec<bool> {
    // For each open tag, whether it quotes.
    let mut tags: Vec<bool> = Vec::new();
    toks.iter()
        .map(|t| {
            if is_tag(t) {
                if t.starts_with("</") {
                    tags.pop();
                } else if !t.ends_with("/>") {
                    let class = t
                        .split_once(r#"class=""#)
                        .and_then(|(_, c)| c.split_once('"'))
                        .map_or("", |(c, _)| c);
                    let quotes = class
                        .split(' ')
                        .any(|c| matches!(c, "str" | "cm" | "attr") || (skip_removed && c == "td"));
                    tags.push(quotes);
                }
            }
            tags.iter().any(|&q| q)
        })
        .collect()
}

/// How many of a line's text tokens are its indentation and comment
/// marker (`//`, `///`, `//!` or `#`) with the whitespace after it.
fn comment_marker(text: &[&str]) -> usize {
    let ws = |from: usize| {
        from + text[from..]
            .iter()
            .take_while(|t| t.trim().is_empty())
            .count()
    };
    let start = ws(0);
    let rest = &text[start..];
    let len = match rest {
        ["/", "/", "/" | "!", ..] => 3,
        ["/", "/", ..] => 2,
        ["#", next, ..] if next.trim().is_empty() => 1,
        ["#"] => 1,
        _ => return start,
    };
    ws(start + len)
}

/// Tokens of a line with the changed ones marked as runs; whitespace
/// between two changed tokens of a run belongs to it.
fn render_marked(toks: &[&str], changed: &[bool]) -> String {
    const OPEN: &str = r#"<span class="wc">"#;
    // Ends the run that starts at `from`; a short run of punctuation gets
    // no strike through (see `short_punct`).
    let close = |out: &mut String, from: usize| {
        if super::short_punct_html(&out[from + OPEN.len()..]) {
            out.replace_range(from..from + OPEN.len(), r#"<span class="wc pt">"#);
        }
        out.push_str("</span>");
    };
    let mut out = String::new();
    // Where the open run starts in `out`, if one is open.
    let mut open: Option<usize> = None;
    for (k, t) in toks.iter().enumerate() {
        let inner_ws = !is_tag(t)
            && !is_text(t)
            && open.is_some()
            && toks[k + 1..]
                .iter()
                .zip(&changed[k + 1..])
                .find(|(t, _)| is_tag(t) || is_text(t))
                .is_some_and(|(t, &c)| !is_tag(t) && c);
        let mark = changed[k] || inner_ws;
        if let Some(from) = open
            && !mark
        {
            close(&mut out, from);
            open = None;
        }
        if mark && open.is_none() {
            open = Some(out.len());
            out.push_str(OPEN);
        }
        out.push_str(t);
    }
    if let Some(from) = open {
        close(&mut out, from);
    }
    out
}

/// A line's highlighted HTML with the characters `added` (ranges of its
/// text, in chars) marked as added, and `removed` text shown struck out at
/// the given columns. For reformatted lines that also gained or lost a few
/// tokens (see `model::Reformatted`). `re_added` and `re_removed` are the
/// same for path segments of paths that still name the same item, which
/// are marked as no change.
pub fn mark_spans(
    html: &str,
    added: &[(usize, usize)],
    removed: &[(usize, &str)],
    re_added: &[(usize, usize)],
    re_removed: &[(usize, &str)],
) -> String {
    let spans = with_class(added, ADDED).chain(with_class(re_added, REQUALIFIED));
    let inserts = removed
        .iter()
        .map(|&(at, text)| (at, text, REMOVED))
        .chain(re_removed.iter().map(|&(at, text)| (at, text, UNQUALIFIED)));
    mark_columns(html, &spans.collect::<Vec<_>>(), inserts.collect())
}

/// A line's highlighted HTML with the characters `removed` (ranges of its
/// text, in chars) marked as removed, and `unqualified` as path segments
/// removed from a path that still names the same item.
pub fn mark_removed_spans(
    html: &str,
    removed: &[(usize, usize)],
    unqualified: &[(usize, usize)],
) -> String {
    let spans = with_class(removed, REMOVED).chain(with_class(unqualified, UNQUALIFIED));
    mark_columns(html, &spans.collect::<Vec<_>>(), Vec::new())
}

/// A line's highlighted HTML with the names at `spans` (ranges of its
/// text, in chars) marked as names that refer to another item than before
/// (see `Item::retargeted`).
pub fn mark_retargeted(html: &str, spans: &[(usize, usize)]) -> String {
    mark_columns(
        html,
        &with_class(spans, RETARGETED).collect::<Vec<_>>(),
        Vec::new(),
    )
}

/// The attributes of marked tokens: added, removed, and path segments
/// added to or removed from a path that names the same item.
const ADDED: &str = r#"class="wc ti""#;
const REMOVED: &str = r#"class="wc td""#;
const REQUALIFIED: &str = r#"class="wc tq" title="The path names the same item as before""#;
const RETARGETED: &str = r#"class="wc rtn" title="Refers to another item than before""#;
const UNQUALIFIED: &str = r#"class="wc tq td" title="The path names the same item as before""#;
/// [`REMOVED`] for a short run of punctuation, which is not struck out
/// (see `short_punct`).
const REMOVED_LONE: &str = r#"class="wc td pt""#;

/// The attributes of a mark, with those of a removed short run of
/// punctuation where `alone`.
fn lone(attrs: &str, alone: bool) -> &str {
    if alone && attrs == REMOVED {
        REMOVED_LONE
    } else {
        attrs
    }
}

fn with_class<'a>(
    spans: &'a [(usize, usize)],
    attrs: &'static str,
) -> impl Iterator<Item = (usize, usize, &'static str)> + 'a {
    spans.iter().map(move |&(s, e)| (s, e, attrs))
}

/// Marks the characters of `spans` (ranges of the line's text, in chars,
/// with the attributes of their mark) and puts the struck-out text of
/// `inserts` (with the attributes of its mark) before the given columns.
fn mark_columns(
    html: &str,
    spans: &[(usize, usize, &str)],
    mut inserts: Vec<(usize, &str, &str)>,
) -> String {
    let marked = |col: usize| spans.iter().find(|&&(s, e, _)| s <= col && col < e);
    // The line's characters, to tell which spans are short punctuation.
    let chars: Option<Vec<char>> = super::plain_text(html).map(|t| t.chars().collect());
    let punct = |s: usize, e: usize| {
        chars
            .as_ref()
            .and_then(|c| c.get(s..e))
            .is_some_and(|c| super::short_punct(&c.iter().collect::<String>()))
    };
    inserts.sort_by_key(|&(at, ..)| at);
    let mut inserts = inserts.into_iter().peekable();
    let mut out = String::new();
    // The attributes of the open mark, if any.
    let mut open: Option<&str> = None;
    // Closes the mark, then adds the removed text that goes before `col`:
    // what separates it from the token before, and the text struck out.
    let mut insert = |out: &mut String, open: &mut Option<&str>, col: usize| {
        while let Some((_, text, attrs)) = inserts.next_if(|&(at, ..)| at <= col) {
            if open.take().is_some() {
                out.push_str("</span>");
            }
            let body = text.trim_start();
            out.push_str(&super::esc(&text[..text.len() - body.len()]));
            out.push_str(&format!("<span {}>", lone(attrs, super::short_punct(body))));
            out.push_str(&super::esc(body));
            out.push_str("</span>");
        }
    };
    let mut col = 0;
    for t in html_tokens(html) {
        if is_tag(t) {
            if open.take().is_some() {
                out.push_str("</span>");
            }
            out.push_str(t);
            continue;
        }
        // An entity is one character; other text goes char by char.
        let pieces: Vec<&str> = if t.starts_with('&') && t.len() > 1 {
            vec![t]
        } else {
            t.char_indices()
                .map(|(i, c)| &t[i..i + c.len_utf8()])
                .collect()
        };
        for p in pieces {
            insert(&mut out, &mut open, col);
            let m = marked(col);
            if open.is_some() && open != m.map(|&(.., attrs)| attrs) {
                out.push_str("</span>");
                open = None;
            }
            if let Some(&(s, e, attrs)) = m
                && open.is_none()
            {
                out.push_str(&format!("<span {}>", lone(attrs, punct(s, e))));
                open = Some(attrs);
            }
            out.push_str(p);
            col += 1;
        }
    }
    insert(&mut out, &mut open, usize::MAX);
    if open.is_some() {
        out.push_str("</span>");
    }
    out
}
