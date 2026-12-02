//! Code moved between items, such as the lines of an extracted helper, like
//! `git diff --color-moved`.
//!
//! Removed lines of one item that reappear among the added lines of another
//! (or elsewhere in the same item), the same apart from whitespace, are
//! marked as moved instead of as removed and added. So are lines that are
//! the same apart from how they name the items they use and whether they
//! borrow their arguments, such as a call moved into another module, if
//! they were only removed in one place and only added in the other.

use model::{Item, Kind, MovedLines, Ref, Status};
use similar::{Algorithm, DiffOp, capture_diff_slices};
use std::collections::{BTreeMap, HashMap};

/// A block of moved lines needs at least this many alphanumeric characters,
/// as in git, so that lines such as `}` or `Ok(())` that happen to be
/// removed in one place and added in another don't count as moved.
const MIN_ALNUM: usize = 20;

/// Lines with more matches than this on the other side are too common to
/// start a block, e.g. a line repeated in many removed tests.
const MAX_MATCHES: usize = 200;

/// One side (removed or added lines) of one item.
struct Side {
    id: String,
    /// The side's version, line by line: its normalized text if the line
    /// is removed (or added), `None` if it is unchanged.
    lines: Vec<Option<String>>,
    /// The same lines with the names they refer to (see [`semantic_key`]).
    keys: Vec<Option<String>>,
    /// Whether each line calls an item of the analyzed crates.
    calls: Vec<bool>,
    /// The first line's number in its file.
    first_line: usize,
}

/// A found block: (added side, start, removed side, start, length).
type Block = (usize, usize, usize, usize, usize);

/// Sets `moved_lines` of every item whose removed or added lines were moved.
pub fn mark(items: &mut BTreeMap<String, Item>) {
    let mut removed: Vec<Side> = Vec::new();
    let mut added: Vec<Side> = Vec::new();
    for it in items.values() {
        // An impl's or trait's source includes its members, which are items
        // of their own; modules have no source.
        if matches!(it.info.kind, Kind::Impl | Kind::Trait | Kind::Mod) {
            continue;
        }
        let (old, new) = changed_lines(it);
        let old_refs = match it.status {
            Status::Removed => &it.info.source_refs,
            _ => &it.old_source_refs,
        };
        let side = |skip: char, (lines, alone): Lines, first_line: usize, refs| {
            let raw = it.source.iter().filter(|l| l.0 != skip);
            // Only lines that weren't replaced by others: a line that is
            // now spelled differently in place, or a call replaced by
            // another one, did not move.
            let (keys, calls) = lines
                .iter()
                .zip(alone)
                .zip(raw)
                .enumerate()
                .map(|(j, ((l, alone), raw))| match l {
                    Some(_) if alone => {
                        let (key, calls) = semantic_key(&raw.1, first_line + j, refs);
                        (Some(key), calls)
                    }
                    _ => (None, false),
                })
                .unzip();
            Side {
                id: it.info.id.clone(),
                lines,
                keys,
                calls,
                first_line,
            }
        };
        if old.0.iter().any(Option::is_some) {
            let first = it.old_line.unwrap_or(it.info.line);
            removed.push(side('+', old, first, old_refs));
        }
        if new.0.iter().any(Option::is_some) {
            added.push(side('-', new, it.info.line, &it.info.source_refs));
        }
    }
    if removed.is_empty() || added.is_empty() {
        return;
    }

    // Lines that are already part of a block.
    let mut rem_used: Vec<Vec<bool>> = removed.iter().map(|s| vec![false; s.lines.len()]).collect();
    let mut add_used: Vec<Vec<bool>> = added.iter().map(|s| vec![false; s.lines.len()]).collect();
    // First lines that are the same apart from whitespace, then lines that
    // are the same apart from how they name things and borrow them, such
    // as `helper(x)` that became `module::helper(&x)` in another module.
    let mut blocks = find_blocks(&added, &removed, false, &mut add_used, &mut rem_used);
    blocks.extend(find_blocks(
        &added,
        &removed,
        true,
        &mut add_used,
        &mut rem_used,
    ));

    for (a, i, k, j, len) in blocks {
        let (add, rem) = (&added[a], &removed[k]);
        let block = |side, start, other: &Side, other_start| MovedLines {
            side,
            start: start as u32,
            len: len as u32,
            other: other.id.clone(),
            other_line: (other.first_line + other_start) as u32,
            extracted: false,
        };
        if let Some(it) = items.get_mut(&add.id) {
            it.moved_lines.push(block('+', i, rem, j));
        }
        if let Some(it) = items.get_mut(&rem.id) {
            it.moved_lines.push(block('-', j, add, i));
        }
    }
    for it in items.values_mut() {
        it.moved_lines.sort_by_key(|m| (m.side, m.start));
    }
}

/// Blocks of added lines that are equal to removed lines that aren't part
/// of a block yet: by their text, or by their `keys` if `by_keys`.
///
/// A block needs [`MIN_ALNUM`] letters and digits. By keys, it can also be
/// shorter if it calls an item of the analyzed crates and its first line is
/// removed once and added once: a short call such as `reset(state);` moved
/// to another function.
fn find_blocks<'a>(
    added: &'a [Side],
    removed: &'a [Side],
    by_keys: bool,
    add_used: &mut [Vec<bool>],
    rem_used: &mut [Vec<bool>],
) -> Vec<Block> {
    let lines_of =
        |s: &'a Side| -> &'a [Option<String>] { if by_keys { &s.keys } else { &s.lines } };
    // Where each removed line is, by its text.
    let mut index: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (k, s) in removed.iter().enumerate() {
        for (j, l) in lines_of(s).iter().enumerate() {
            if let Some(l) = l
                .as_deref()
                .filter(|l| l.chars().any(char::is_alphanumeric))
                .filter(|_| !rem_used[k][j])
            {
                index.entry(l).or_default().push((k, j));
            }
        }
    }
    index.retain(|_, v| v.len() <= MAX_MATCHES);
    // How often each line is added.
    let mut added_count: HashMap<&str, usize> = HashMap::new();
    for (a, s) in added.iter().enumerate() {
        for (i, l) in lines_of(s).iter().enumerate() {
            if let Some(l) = l.as_deref().filter(|_| !add_used[a][i]) {
                *added_count.entry(l).or_default() += 1;
            }
        }
    }

    let mut blocks: Vec<Block> = Vec::new();
    for (a, add) in added.iter().enumerate() {
        let add_lines = lines_of(add);
        let mut i = 0;
        while i < add_lines.len() {
            let Some(cands) = add_lines[i]
                .as_deref()
                .filter(|_| !add_used[a][i])
                .and_then(|l| index.get(l))
            else {
                i += 1;
                continue;
            };
            // The longest run of equal lines starting here.
            let mut best: Option<(usize, usize, usize)> = None;
            for &(k, j) in cands {
                let rem_lines = lines_of(&removed[k]);
                let mut len = 0;
                while i + len < add_lines.len()
                    && j + len < rem_lines.len()
                    && !add_used[a][i + len]
                    && !rem_used[k][j + len]
                    && add_lines[i + len].is_some()
                    && add_lines[i + len] == rem_lines[j + len]
                {
                    len += 1;
                }
                // Blank lines may be inside a block, not at its end.
                while len > 0 && add_lines[i + len - 1].as_deref() == Some("") {
                    len -= 1;
                }
                if best.is_none_or(|(_, _, l)| len > l) {
                    best = Some((k, j, len));
                }
            }
            let Some((k, j, len)) = best.filter(|b| b.2 > 0) else {
                i += 1;
                continue;
            };
            let alnum: usize = add.lines[i..i + len]
                .iter()
                .flatten()
                .map(|l| l.chars().filter(|c| c.is_alphanumeric()).count())
                .sum();
            let unique_call = by_keys
                && add.calls[i..i + len].iter().any(|&c| c)
                && cands.len() == 1
                && add_lines[i]
                    .as_deref()
                    .is_some_and(|l| added_count.get(l) == Some(&1));
            if alnum < MIN_ALNUM && !unique_call {
                i += 1;
                continue;
            }
            add_used[a][i..i + len].fill(true);
            rem_used[k][j..j + len].fill(true);
            blocks.push((a, i, k, j, len));
            i += len;
        }
    }
    blocks
}

/// A line, as `changed_lines` normalizes it, with each name that `refs`
/// resolves replaced by what it refers to, and without `&` and `&mut` in
/// front of expressions. `line` is the line's number in its file, as in the
/// keys of `refs`.
///
/// Also returns whether the line calls an item of the analyzed crates.
fn semantic_key(text: &str, line: usize, refs: &BTreeMap<String, Ref>) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut calls = false;
    let mut c = 0;
    while c < chars.len() {
        let Some(r) = refs.get(&format!("{line}:{c}")) else {
            out.push(chars[c]);
            c += 1;
            continue;
        };
        // The path that starts here, such as `module::helper`.
        let start = c;
        while c < chars.len() && (chars[c].is_alphanumeric() || matches!(chars[c], '_' | ':')) {
            c += 1;
        }
        if c == start {
            out.push(chars[c]);
            c += 1;
            continue;
        }
        calls |= r.id.is_some() && chars.get(c) == Some(&'(');
        out.push('\u{27e8}');
        out.push_str(r.id.as_deref().unwrap_or(&r.path));
        out.push('\u{27e9}');
    }
    let norm = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Borrows: a `&` after an opening bracket, a comma, `=` or a space, and
    // before an expression (not `&&` or `a & b`).
    let mut key = String::with_capacity(norm.len());
    let mut rest = norm.as_str();
    while let Some(ch) = rest.chars().next() {
        let after = &rest[ch.len_utf8()..];
        let borrow = ch == '&'
            && key
                .chars()
                .last()
                .is_none_or(|p| matches!(p, '(' | '[' | '{' | ',' | '=' | ' '))
            && after.chars().next().is_some_and(|n| n != '&' && n != ' ');
        if borrow {
            rest = after.strip_prefix("mut ").unwrap_or(after);
        } else {
            key.push(ch);
            rest = after;
        }
    }
    (key, calls)
}

/// One version of an item, line by line: the normalized text of each
/// removed (or added) line, `None` for an unchanged one, and whether the
/// line is only removed (or added), not replaced by other lines.
type Lines = (Vec<Option<String>>, Vec<bool>);

/// The item's base and head version, line by line, with the normalized
/// text of the lines that were removed and added.
///
/// Lines are compared without whitespace, so that a line that was only
/// indented differently is not taken for moved code.
fn changed_lines(it: &Item) -> (Lines, Lines) {
    let norm = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ");
    let side = |skip: char| -> Vec<String> {
        it.source
            .iter()
            .filter(|l| l.0 != skip)
            .map(|l| norm(&l.1))
            .collect()
    };
    let whole = |lines: Vec<String>| {
        let alone = vec![true; lines.len()];
        (lines.into_iter().map(Some).collect(), alone)
    };
    match it.status {
        Status::Added => (Lines::default(), whole(side('-'))),
        Status::Removed => (whole(side('+')), Lines::default()),
        Status::Changed if it.source.iter().any(|l| l.0 != ' ') => {
            let (old, new) = (side('+'), side('-'));
            let mut old_out = (vec![None; old.len()], vec![false; old.len()]);
            let mut new_out = (vec![None; new.len()], vec![false; new.len()]);
            let ops = capture_diff_slices(Algorithm::Myers, &old, &new);
            // Hunks: runs of operations between equal lines, which can be
            // a deletion next to an insertion.
            for hunk in ops.split(|op| matches!(op, DiffOp::Equal { .. })) {
                let (Some(first), Some(last)) = (hunk.first(), hunk.last()) else {
                    continue;
                };
                let olds = first.old_range().start..last.old_range().end;
                let news = first.new_range().start..last.new_range().end;
                for o in olds.clone() {
                    old_out.0[o] = Some(old[o].clone());
                    old_out.1[o] = news.is_empty();
                }
                for n in news.clone() {
                    new_out.0[n] = Some(new[n].clone());
                    new_out.1[n] = olds.is_empty();
                }
            }
            (old_out, new_out)
        }
        _ => (Lines::default(), Lines::default()),
    }
}
