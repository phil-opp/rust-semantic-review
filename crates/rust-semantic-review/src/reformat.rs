//! Finds the lines of a source diff that were rewrapped, as rustfmt does
//! when it splits a call or a struct literal over several lines, so that
//! the viewer can show them as unchanged, or as a few changed tokens.
//!
//! Both versions are split into Rust tokens and the tokens are diffed, as
//! difftastic does. Lines are then grouped: a removed and an added line
//! that share an unchanged token belong together. A group none of whose
//! lines has an added or removed token was only reformatted. A group that
//! was rewrapped (its two versions have a different number of lines) and
//! keeps most of its tokens is kept too, with its added and removed tokens:
//! a call that got an argument and was then split by rustfmt reads better
//! as that argument than as one removed line and six added ones.
//!
//! Tokens that only shorten or spell out a path that names the same item
//! in both versions (`std::process::Command::new` that became
//! `Command::new` after a new `use std::process::Command`) are no change:
//! they are kept apart, and lines with only those are kept also when the
//! line diff replaces them with as many lines.

use model::{Reformatted, RemovedTokens, TokenSpan};
use similar::{Algorithm, DiffOp, capture_diff_slices, capture_diff_slices_deadline};
use std::ops::Range;
use std::time::{Duration, Instant};

/// Bodies with more tokens than this are left as line diffs.
const MAX_TOKENS: usize = 50_000;

/// The groups of lines of `old` and `new` (the two versions of an item's
/// source, line by line) that hold the same tokens apart from whitespace,
/// line breaks and trailing commas, or were rewrapped and had a few tokens
/// added or removed.
///
/// `same_item(o, n)` says whether the paths that start at `o` (line and
/// column, in chars) of `old` and at `n` of `new` name the same item.
pub fn find(
    old: &[&str],
    new: &[&str],
    same_item: impl Fn((usize, usize), (usize, usize)) -> bool,
) -> Vec<Reformatted> {
    let (ot, nt) = (tokens(old), tokens(new));
    if ot.len() > MAX_TOKENS || nt.len() > MAX_TOKENS {
        return Vec::new();
    }
    let ok: Vec<String> = ot.iter().map(Token::key).collect();
    let nk: Vec<String> = nt.iter().map(Token::key).collect();
    let deadline = Instant::now() + Duration::from_millis(200);
    let ops = capture_diff_slices_deadline(Algorithm::Patience, &ok, &nk, Some(deadline));

    // Groups of lines joined by unchanged tokens.
    let mut groups: Vec<Group> = Vec::new();
    // Runs of added or removed tokens: old and new token ranges.
    let mut runs: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for op in ops {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for k in 0..len {
                let (o, n) = (&ot[old_index + k], &nt[new_index + k]);
                match groups.last_mut() {
                    Some(g) if o.first <= g.old_last || n.first <= g.new_last => {
                        g.old_last = g.old_last.max(o.last);
                        g.new_last = g.new_last.max(n.last);
                        g.same += o.text.chars().count();
                    }
                    _ => groups.push(Group {
                        old_first: o.first,
                        old_last: o.last,
                        new_first: n.first,
                        new_last: n.last,
                        same: o.text.chars().count(),
                    }),
                }
            }
        } else {
            runs.push((op.old_range(), op.new_range()));
        }
    }

    // The block of changed lines of the line diff that each line is in,
    // and the lines it keeps (old and new line).
    let mut old_block = vec![None; old.len()];
    let mut new_block = vec![None; new.len()];
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for (k, op) in capture_diff_slices(Algorithm::Myers, old, new)
        .into_iter()
        .enumerate()
    {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            kept.extend((0..len).map(|i| (old_index + i, new_index + i)));
        } else {
            old_block[op.old_range()].fill(Some(k));
            new_block[op.new_range()].fill(Some(k));
        }
    }

    let (old_text, new_text) = (Text::new(old), Text::new(new));
    let mut out = Vec::new();
    for g in groups {
        let (mut os, mut oe, mut ns, mut ne) = (g.old_first, g.old_last, g.new_first, g.new_last);
        let in_old = |t: &Token| os <= t.first && t.last <= oe;
        let in_new = |t: &Token| ns <= t.first && t.last <= ne;
        // The runs with tokens on the group's lines. A run that is only
        // partly on them makes the group a plain line diff.
        let mut mine = Vec::new();
        let mut clean = true;
        for (ro, rn) in &runs {
            let touches = ot[ro.clone()].iter().any(|t| t.last >= os && t.first <= oe)
                || nt[rn.clone()].iter().any(|t| t.last >= ns && t.first <= ne);
            if !touches {
                continue;
            }
            if !(ot[ro.clone()].iter().all(in_old) && nt[rn.clone()].iter().all(in_new)) {
                clean = false;
                break;
            }
            mine.push((ro.clone(), rn.clone()));
        }
        if !clean {
            continue;
        }
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let (mut re_added, mut re_removed) = (Vec::new(), Vec::new());
        if !mine.is_empty() {
            let requalified: Vec<bool> = mine
                .iter()
                .map(|(ro, rn)| {
                    let (o, n) = (path_start(&ot, ro), path_start(&nt, rn));
                    let (Some(o), Some(n)) = (o, n) else {
                        return false;
                    };
                    same_item(old_text.pos(ot[o].start), new_text.pos(nt[n].start))
                })
                .collect();
            // Lines that were edited, not rewrapped, are a line diff, and
            // so is a group that changed too much to be read as tokens.
            let changed: usize = mine
                .iter()
                .zip(&requalified)
                .filter(|(_, re)| !**re)
                .flat_map(|((ro, rn), _)| ot[ro.clone()].iter().chain(&nt[rn.clone()]))
                .filter(|t| t.literal || t.text != ",")
                .map(|t| t.text.chars().count())
                .sum();
            if changed > g.same {
                continue;
            }
            for ((ro, rn), re) in mine.iter().zip(requalified) {
                let (added, removed) = if re {
                    (&mut re_added, &mut re_removed)
                } else {
                    (&mut added, &mut removed)
                };
                added.extend(spans(&new_text, &nt[rn.clone()]));
                // Where the removed tokens go in the new version: after the
                // token before them, else before the token after them. The
                // segments of a requalified path go before the rest of it.
                let after = rn
                    .start
                    .checked_sub(1)
                    .map(|i| &nt[i])
                    .filter(|t| in_new(t));
                let next = nt.get(rn.start).filter(|t| in_new(t));
                let at = match (after, next) {
                    (_, Some(next)) if re => new_text.pos(next.start),
                    (Some(p), _) => new_text.pos(p.end),
                    (None, Some(next)) => new_text.pos(next.start),
                    (None, None) => continue,
                };
                let at = TokenSpan {
                    line: at.0 as u32,
                    start: at.1 as u32,
                    end: at.1 as u32,
                };
                // What separated them from the token before them, if on
                // the same line.
                let before = match (ro.start.checked_sub(1), ot.get(ro.start)) {
                    (Some(p), Some(first)) if !re && !ro.is_empty() => {
                        old_text.between(ot[p].end, first.start)
                    }
                    _ => String::new(),
                };
                for (k, span) in spans(&old_text, &ot[ro.clone()]).into_iter().enumerate() {
                    let text = old_text.slice(span);
                    let lead = if k == 0 { before.clone() } else { " ".into() };
                    removed.push(RemovedTokens {
                        old: span,
                        at,
                        text: lead + &text,
                    });
                }
            }
            if added.is_empty()
                && removed.is_empty()
                && re_added.is_empty()
                && re_removed.is_empty()
            {
                // Only commas changed.
                continue;
            }
        }
        // Lines that are the same at either end are plain unchanged lines.
        let new_touched = |l: usize| {
            added.iter().chain(&re_added).any(|t| t.line as usize == l)
                || removed
                    .iter()
                    .chain(&re_removed)
                    .any(|t| t.at.line as usize == l)
        };
        let old_touched = |l: usize| {
            removed
                .iter()
                .chain(&re_removed)
                .any(|t| t.old.line as usize == l)
        };
        while os <= oe && ns <= ne && old[os] == new[ns] && !old_touched(os) && !new_touched(ns) {
            os += 1;
            ns += 1;
        }
        while os <= oe && ns <= ne && old[oe] == new[ne] && !old_touched(oe) && !new_touched(ne) {
            if oe == 0 || ne == 0 {
                break;
            }
            oe -= 1;
            ne -= 1;
        }
        if os > oe || ns > ne {
            continue;
        }
        // With changed tokens, the group must be lines that the line diff
        // replaces with others, and a different number of them: lines
        // edited in place get their changed words marked anyway, and a
        // statement that moved to another line can look like a rewrap
        // (its `let` kept, the rest removed) but is no such thing. Lines
        // with only requalified paths are no change, so they can be as
        // many in both versions.
        let changed = !(added.is_empty() && removed.is_empty());
        let requalified = !(re_added.is_empty() && re_removed.is_empty());
        if changed && requalified && oe - os == ne - ns {
            // Lines edited in place: those of them with only requalified
            // paths are still no change, as in `let status = Command::new(…)`
            // above a changed `.args(…)`.
            for k in 0..=oe - os {
                let (o, n) = (os + k, ns + k);
                let on_old = |t: &RemovedTokens| t.old.line as usize == o;
                let on_new = |t: &RemovedTokens| t.at.line as usize == n;
                let re_removed: Vec<RemovedTokens> =
                    re_removed.iter().filter(|t| on_old(t)).cloned().collect();
                let re_added: Vec<TokenSpan> = re_added
                    .iter()
                    .filter(|t| t.line as usize == n)
                    .copied()
                    .collect();
                if old[o] == new[n]
                    || old_block[o].is_none()
                    || old_block[o] != new_block[n]
                    || re_removed.iter().any(|t| !on_new(t))
                    || !same_without(old[o], &re_removed, new[n], &re_added)
                {
                    continue;
                }
                out.push(Reformatted {
                    old: o as u32,
                    old_len: 1,
                    new: n as u32,
                    new_len: 1,
                    added: Vec::new(),
                    removed: Vec::new(),
                    requalified_added: re_added,
                    requalified_removed: re_removed,
                });
            }
            continue;
        }
        // A line that the line diff keeps as it is must stay a line that
        // didn't change: a group can't be shown around it. In a struct
        // literal whose `a` and `c` fields moved into a new nested one, the
        // unchanged `b: x,` between them stays, and `c` moved, rather than
        // `c` being reindented and `b` moving below the new literal.
        let crosses = |&(a, b): &(usize, usize)| {
            let before = a < os && b < ns;
            let after = a > oe && b > ne;
            let inside = (os..=oe).contains(&a) && (ns..=ne).contains(&b);
            !(before || after || inside)
        };
        if kept.iter().any(crosses)
            || (changed && oe - os == ne - ns)
            || ((changed || requalified)
                && old_block[os..=oe]
                    .iter()
                    .chain(&new_block[ns..=ne])
                    .any(|b| b.is_none() || *b != old_block[os]))
        {
            continue;
        }
        out.push(Reformatted {
            old: os as u32,
            old_len: (oe - os + 1) as u32,
            new: ns as u32,
            new_len: (ne - ns + 1) as u32,
            added,
            removed,
            requalified_added: re_added,
            requalified_removed: re_removed,
        });
    }
    out
}

/// Whether line `old` without the `removed` tokens has the same tokens as
/// line `new` without the `added` ones.
fn same_without(old: &str, removed: &[RemovedTokens], new: &str, added: &[TokenSpan]) -> bool {
    let without = |line: &str, spans: &mut dyn Iterator<Item = &TokenSpan>| -> Vec<String> {
        let spans: Vec<&TokenSpan> = spans.collect();
        let kept: String = line
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let cut = spans
                    .iter()
                    .any(|s| s.start as usize <= i && i < s.end as usize);
                if cut { ' ' } else { c }
            })
            .collect();
        tokens(&[kept.as_str()])
            .into_iter()
            .map(|t| t.text)
            .collect()
    };
    without(old, &mut removed.iter().map(|t| &t.old)) == without(new, &mut added.iter())
}

/// Where the path is that a run of changed tokens (`run`, of `toks`) is
/// the start or the middle of, if it is only path segments and `::`
/// (`std::process::` of `std::process::Command::new`): the index of the
/// path's first segment. An empty run must be right before a segment.
fn path_start(toks: &[Token], run: &Range<usize>) -> Option<usize> {
    let segment = |i: usize| !toks[i].literal && is_segment(&toks[i].text);
    let colon = |i: usize| !toks[i].literal && toks[i].text == ":";
    if !toks
        .get(run.start)
        .is_some_and(|t| !t.literal && is_segment(&t.text))
        || !run.clone().all(|i| segment(i) || colon(i))
    {
        return None;
    }
    let mut i = run.start;
    while i >= 3 && colon(i - 1) && colon(i - 2) && segment(i - 3) {
        i -= 3;
    }
    Some(i)
}

/// Whether a token is an identifier, as a path segment is.
fn is_segment(t: &str) -> bool {
    t.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && t.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Lines of both versions joined by unchanged tokens (inclusive), and the
/// length of those tokens.
struct Group {
    old_first: usize,
    old_last: usize,
    new_first: usize,
    new_last: usize,
    same: usize,
}

/// The spans that `toks` (a run of consecutive tokens) cover, one per
/// line, from the first token's start to the last one's end on that line.
/// Spans of only commas are left out, unless they are in a string literal:
/// rustfmt adds and removes those, and an added argument brings one along.
fn spans(text: &Text, toks: &[Token]) -> Vec<TokenSpan> {
    let mut out: Vec<TokenSpan> = Vec::new();
    // Whether each span of `out` has a token of a string literal.
    let mut literal: Vec<bool> = Vec::new();
    for t in toks {
        let (mut line, mut col) = text.pos(t.start);
        let (end_line, end_col) = text.pos(t.end);
        while line <= end_line {
            let end = if line == end_line {
                end_col
            } else {
                text.line_len(line)
            };
            match out.last_mut() {
                Some(s) if s.line as usize == line => {
                    s.end = end as u32;
                    *literal.last_mut().unwrap() |= t.literal;
                }
                _ => {
                    out.push(TokenSpan {
                        line: line as u32,
                        start: col as u32,
                        end: end as u32,
                    });
                    literal.push(t.literal);
                }
            }
            line += 1;
            col = 0;
        }
    }
    out.into_iter()
        .zip(literal)
        .filter(|(s, literal)| {
            *literal
                || text
                    .slice(*s)
                    .chars()
                    .any(|c| !c.is_whitespace() && c != ',')
        })
        .map(|(s, _)| s)
        .collect()
}

/// The lines of a version joined, with a way to turn character offsets
/// into lines and columns.
struct Text {
    chars: Vec<char>,
    /// The offset of each line's first character.
    starts: Vec<usize>,
}

impl Text {
    fn new(lines: &[&str]) -> Text {
        let chars: Vec<char> = lines.join("\n").chars().collect();
        let mut starts = vec![0];
        starts.extend(
            chars
                .iter()
                .enumerate()
                .filter(|(_, c)| **c == '\n')
                .map(|(i, _)| i + 1),
        );
        Text { chars, starts }
    }

    /// The line and column of offset `i`.
    fn pos(&self, i: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&s| s <= i) - 1;
        (line, i - self.starts[line])
    }

    fn line_len(&self, line: usize) -> usize {
        let end = self
            .starts
            .get(line + 1)
            .map_or(self.chars.len(), |s| s - 1);
        end - self.starts[line]
    }

    fn slice(&self, s: TokenSpan) -> String {
        let at = self.starts[s.line as usize];
        self.chars[at + s.start as usize..at + s.end as usize]
            .iter()
            .collect()
    }

    /// The text between two offsets, if it is on one line.
    fn between(&self, from: usize, to: usize) -> String {
        let s: String = self.chars[from..to].iter().collect();
        if s.contains('\n') { String::new() } else { s }
    }
}

/// A token, the lines it spans, and its offsets in the joined lines.
#[derive(Debug)]
struct Token {
    text: String,
    first: usize,
    last: usize,
    start: usize,
    end: usize,
    /// Whether the token is part of a string literal.
    literal: bool,
}

impl Token {
    /// What the token diff compares: a word of a string never matches a
    /// token of code.
    fn key(&self) -> String {
        if self.literal {
            format!("\"{}", self.text)
        } else {
            self.text.clone()
        }
    }
}

/// The tokens of `lines`, without whitespace, and without trailing commas
/// (a `,` right before a closing bracket), which rustfmt adds and removes
/// when it rewraps.
///
/// String literals are split into words, so that a string that changed
/// one word and was then moved to its own line by rustfmt is that word.
/// The whitespace inside a string is part of its value: it stays in the
/// word after it.
fn tokens(lines: &[&str]) -> Vec<Token> {
    let text = lines.join("\n");
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut line = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            if c == '\n' {
                line += 1;
            }
            i += 1;
            continue;
        }
        let start = i;
        let next = chars.get(i + 1).copied();
        if let Some(end) = string_end(&chars, i) {
            for (start, end) in string_words(&chars, i, end) {
                let s: String = chars[start..end].iter().collect();
                let lines_in = s.matches('\n').count();
                out.push(Token {
                    text: s,
                    first: line,
                    last: line + lines_in,
                    start,
                    end,
                    literal: true,
                });
                line += lines_in;
            }
            i = end;
            continue;
        }
        i = if c == '/' && next == Some('/') {
            chars[i..]
                .iter()
                .position(|&c| c == '\n')
                .map_or(chars.len(), |p| i + p)
        } else if c == '/' && next == Some('*') {
            block_comment_end(&chars, i)
        } else if c == '\'' {
            char_end(&chars, i)
        } else if c.is_alphanumeric() || c == '_' {
            i + chars[i..]
                .iter()
                .take_while(|c| c.is_alphanumeric() || **c == '_')
                .count()
        } else {
            i + 1
        };
        let s: String = chars[start..i].iter().collect();
        let lines_in = s.matches('\n').count();
        // Comments are compared word by word, so that rewrapping a comment
        // doesn't count as changing it.
        let s = if s.starts_with("//") || s.starts_with("/*") {
            s.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            s
        };
        if matches!(s.as_str(), ")" | "]" | "}")
            && out.last().is_some_and(|t| !t.literal && t.text == ",")
        {
            out.pop();
        }
        out.push(Token {
            text: s,
            first: line,
            last: line + lines_in,
            start,
            end: i,
            literal: false,
        });
        line += lines_in;
    }
    out
}

/// The words of the string literal at `start..end`, as offsets: its
/// opening quote (with any prefix and `#`s), then each run of letters and
/// digits, escape or other character with the whitespace before it, and
/// its closing quote.
fn string_words(chars: &[char], start: usize, end: usize) -> Vec<(usize, usize)> {
    let quote = start
        + chars[start..end]
            .iter()
            .position(|&c| c == '"')
            .unwrap_or(0);
    let raw = chars[start..quote].contains(&'r');
    let hashes = chars[start..quote].iter().filter(|&&c| c == '#').count();
    // Where the closing quote is: the string may be unterminated.
    let close = end
        .checked_sub(hashes + 1)
        .filter(|&c| c > quote && chars[c] == '"')
        .unwrap_or(end);
    let mut out = vec![(start, quote + 1)];
    let mut i = quote + 1;
    while i < close {
        let word = i;
        while i < close && chars[i].is_whitespace() {
            i += 1;
        }
        if i == close {
            out.push((word, end));
            return out;
        }
        i += if chars[i] == '\\' && !raw {
            2
        } else if chars[i].is_alphanumeric() || chars[i] == '_' {
            chars[i..close]
                .iter()
                .take_while(|c| c.is_alphanumeric() || **c == '_')
                .count()
        } else {
            1
        };
        out.push((word, i.min(close)));
        i = i.min(close);
    }
    if close < end {
        out.push((close, end));
    }
    out
}

/// The end of a (nested) block comment starting at `i`.
fn block_comment_end(chars: &[char], mut i: usize) -> usize {
    let mut depth = 0;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    chars.len()
}

/// The end of a string literal starting at `i` (`"…"`, `b"…"`, `c"…"`,
/// `r#"…"#`, `br"…"`, …), if one starts there.
fn string_end(chars: &[char], i: usize) -> Option<usize> {
    // Not inside an identifier such as `bar"` (which isn't valid anyway).
    if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
        return None;
    }
    let mut j = i;
    if matches!(chars.get(j), Some('b' | 'c')) {
        j += 1;
    }
    let raw = chars.get(j) == Some(&'r');
    if raw {
        j += 1;
    }
    let hashes = chars[j.min(chars.len())..]
        .iter()
        .take_while(|c| **c == '#')
        .count();
    if !raw && hashes > 0 {
        return None;
    }
    j += hashes;
    if chars.get(j) != Some(&'"') {
        return None;
    }
    j += 1;
    while j < chars.len() {
        match chars[j] {
            '\\' if !raw => j += 2,
            '"' if chars[j + 1..]
                .iter()
                .take(hashes)
                .filter(|c| **c == '#')
                .count()
                == hashes =>
            {
                return Some(j + 1 + hashes);
            }
            _ => j += 1,
        }
    }
    Some(chars.len())
}

/// The end of a char literal (`'a'`, `'\n'`) or a lifetime (`'a`) at `i`.
fn char_end(chars: &[char], i: usize) -> usize {
    match (chars.get(i + 1), chars.get(i + 2)) {
        (Some('\\'), _) => {
            let mut j = i + 2;
            while j < chars.len() && j < i + 12 {
                j += 1;
                if chars[j - 1] == '\'' && j > i + 3 {
                    return j;
                }
            }
            i + 1
        }
        (Some(_), Some('\'')) => i + 3,
        _ => {
            i + 1
                + chars[i + 1..]
                    .iter()
                    .take_while(|c| c.is_alphanumeric() || **c == '_')
                    .count()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<&str> {
        s.lines().collect()
    }

    fn group(old: u32, old_len: u32, new: u32, new_len: u32) -> Reformatted {
        Reformatted {
            old,
            old_len,
            new,
            new_len,
            added: Vec::new(),
            removed: Vec::new(),
            requalified_added: Vec::new(),
            requalified_removed: Vec::new(),
        }
    }

    /// `find` with no paths that name the same item.
    fn find(old: &[&str], new: &[&str]) -> Vec<Reformatted> {
        super::find(old, new, |_, _| false)
    }

    fn span(line: u32, start: u32, end: u32) -> TokenSpan {
        TokenSpan { line, start, end }
    }

    #[test]
    fn reindented_lines_around_an_unchanged_one_keep_it() {
        // `item_id` and `notes` moved into a nested literal; `quantity`
        // stayed where it was, now after that literal. Only `item_id` is
        // reindented: `notes` moved past `quantity`.
        let old = lines(
            "    let key = Key {\n        item_id,\n        quantity: order.quantity,\n        \
             notes: order.notes.clone(),\n    };",
        );
        let new = lines(
            "    let key = Key {\n        item: ItemRef {\n            item_id,\n            \
             notes: order.notes.clone(),\n        },\n        quantity: order.quantity,\n    };",
        );
        assert_eq!(find(&old, &new), [group(1, 1, 2, 1)]);
    }

    #[test]
    fn a_rewrapped_call_is_reformatted() {
        let old = lines("fn f() {\n    let x = g(a, b);\n    x + 1\n}");
        let new = lines("fn f() {\n    let x = g(\n        a,\n        b,\n    );\n    x + 2\n}");
        assert_eq!(find(&old, &new), [group(1, 1, 1, 4)]);
    }

    #[test]
    fn a_rewrapped_call_with_a_new_argument_has_the_argument_added() {
        // As in dora#4273: an argument, and rustfmt splits the call.
        let old = lines("    .spawn_inner(&mut logger, op_rx, finished_tx)\n    .await");
        let new = lines(
            "    .spawn_inner(\n        &mut logger,\n        op_rx,\n        finished_tx,\n        \
             &AtomicU32::new(0),\n    )\n    .await",
        );
        let mut g = group(0, 1, 0, 6);
        // Only the argument: the comma after `finished_tx` comes with it.
        g.added = vec![span(4, 8, 26)];
        assert_eq!(find(&old, &new), [g.clone()]);
        assert!(g.adds_line(4, new[4]));
        assert!(!g.changes_new_line(3));
    }

    #[test]
    fn a_rewrapped_call_with_a_replaced_argument() {
        let old = lines("let x = g(a, b);");
        let new = lines("let x = g(\n    a,\n    c,\n);");
        let mut g = group(0, 1, 0, 4);
        g.added = vec![span(2, 4, 5)];
        // `b` would go after `a,`: it is shown there, struck out.
        g.removed = vec![RemovedTokens {
            old: span(0, 13, 14),
            at: span(1, 6, 6),
            text: " b".into(),
        }];
        assert_eq!(find(&old, &new), [g]);
    }

    #[test]
    fn an_edit_without_a_rewrap_or_with_too_many_changes_is_a_line_diff() {
        // The same lines: the line diff marks the changed words already.
        let old = lines("let x = g(a, b);\nlet y = 1;");
        let new = lines("let x = g(a, c);\nlet y = 1;");
        assert_eq!(find(&old, &new), []);
        // A statement moved up: its `let` is kept by the token diff.
        let old = lines("f(x);\nlet a = g(1);\nlet b = 2;");
        let new = lines("let a = g(1);\nf(x, a);\nlet b = 2;");
        assert_eq!(find(&old, &new), []);
        // Mostly new tokens.
        let old = lines("f(a);");
        let new = lines("f(\n    compute_something_else(x, y, z),\n    more_of_it,\n);");
        assert_eq!(find(&old, &new), []);
    }

    #[test]
    fn a_path_that_names_the_same_item_is_requalified() {
        // As in dora#4304, with a new `use std::process::Command`.
        let old = lines("let ok = std::process::Command::new(\"cargo\")\n    .status();");
        let new = lines("let ok = Command::new(\"cargo\")\n    .status();");
        let same = |o: (usize, usize), n: (usize, usize)| o == (0, 9) && n == (0, 9);
        let mut g = group(0, 1, 0, 1);
        g.requalified_removed = vec![RemovedTokens {
            old: span(0, 9, 23),
            at: span(0, 9, 9),
            text: "std::process::".into(),
        }];
        assert_eq!(super::find(&old, &new, same), [g.clone()]);
        assert!(g.only_reformatted());
        // Spelled out, or with other segments, alike.
        let mut g = group(0, 1, 0, 1);
        g.requalified_added = vec![span(0, 9, 23)];
        assert_eq!(super::find(&new, &old, same), [g]);
        let old = lines("let s = crate::a::S::new();");
        let new = lines("let s = super::S::new();");
        let found = super::find(&old, &new, |o, n| o == (0, 8) && n == (0, 8));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].requalified_added, [span(0, 8, 13)]);
        assert_eq!(found[0].requalified_removed[0].old, span(0, 8, 16));
        // A path to another item is a change, as is anything else that
        // changed: the line diff shows it.
        assert_eq!(find(&old, &new), []);
        let old = lines("let ok = std::process::Command::new(\"cargo\");");
        let new = lines("let ok = Command::new(\"rustc\");");
        assert_eq!(super::find(&old, &new, same), []);
    }

    #[test]
    fn a_requalified_path_in_a_rewrapped_call_with_a_new_argument() {
        let old = lines("let x = g(std::mem::take(a), b);");
        let new = lines("let x = g(\n    take(a),\n    b,\n    c,\n);");
        let found = super::find(&old, &new, |o, n| o == (0, 10) && n == (1, 4));
        let mut g = group(0, 1, 0, 5);
        g.added = vec![span(3, 4, 5)];
        g.requalified_removed = vec![RemovedTokens {
            old: span(0, 10, 20),
            at: span(1, 4, 4),
            text: "std::mem::".into(),
        }];
        assert_eq!(found, [g]);
    }

    #[test]
    fn a_requalified_line_above_an_edited_one_is_split_off() {
        // As in dora#4304: the statement's arguments changed too.
        let old = lines("let status = std::process::Command::new(\"cargo\")\n    .args([a, b])");
        let new = lines("let status = Command::new(\"cargo\")\n    .args(make(a, b))");
        let found = super::find(&old, &new, |o, n| o == (0, 13) && n == (0, 13));
        let mut g = group(0, 1, 0, 1);
        g.requalified_removed = vec![RemovedTokens {
            old: span(0, 13, 27),
            at: span(0, 13, 13),
            text: "std::process::".into(),
        }];
        assert_eq!(found, [g]);
        // Not a line that also changed otherwise.
        let new = lines("let status = Command::new(\"rustc\")\n    .args(make(a, b))");
        assert_eq!(
            super::find(&old, &new, |o, n| o == (0, 13) && n == (0, 13)),
            []
        );
    }

    #[test]
    fn a_rewrapped_call_with_a_changed_word_in_a_string() {
        // As in dora#4287: rustfmt split the call because the string grew.
        let old = lines(
            r#"    eyre::bail!("SHA-256 mismatch for `{url}`: expected {expected}, got {actual}");"#,
        );
        let new = lines(concat!(
            "    eyre::bail!(\n",
            r#"        "SHA-256 mismatch for `{shown_url}`: expected {expected}, got {actual}""#,
            "\n    );",
        ));
        let mut g = group(0, 1, 0, 3);
        g.added = vec![span(1, 32, 41)];
        g.removed = vec![RemovedTokens {
            old: span(0, 40, 43),
            at: span(1, 32, 32),
            text: "url".into(),
        }];
        assert_eq!(find(&old, &new), [g]);
        // Whitespace inside the string still counts, and so do commas and
        // brackets.
        for changed in [
            r#""SHA-256  mismatch for `{url}`: expected {expected}, got {actual}""#,
            r#""SHA-256 mismatch for `{url}`: expected {expected} got {actual}""#,
            r#""SHA-256 mismatch for `{url}`: expected ({expected}), got {actual}""#,
        ] {
            let new = format!("    eyre::bail!(\n        {changed}\n    );");
            let found = find(&old, &lines(&new));
            assert_eq!(found.len(), 1, "{changed}");
            assert!(!found[0].only_reformatted(), "{changed}");
        }
        // A word of a string is no path.
        let old = lines(r#"f("a::b::c", x);"#);
        let new = lines("f(\n    \"c\",\n    x,\n);");
        assert!(!super::find(&old, &new, |_, _| true)[0].only_reformatted());
    }

    #[test]
    fn strings_and_comments_keep_their_text() {
        // Whitespace inside a string is part of its value.
        let old = lines(r#"let s = "a  b";"#);
        let new = lines(r#"let s = "a b";"#);
        assert_eq!(find(&old, &new), []);
        // Line comments are compared line by line, block comments as a
        // whole.
        let old = lines("// one two\n// three\nx();");
        let new = lines("// one\n// two three\nx();");
        assert_eq!(find(&old, &new), []);
        let old = lines("/* one two\n   three */\nx();");
        let new = lines("/* one\n   two three */\nx();");
        assert_eq!(find(&old, &new), [group(0, 2, 0, 2)]);
    }

    #[test]
    fn tokens_of_literals_and_lifetimes() {
        // Strings are split into words, with the whitespace before each.
        let t: Vec<String> = tokens(&[r##"f::<'a>('x', '\n', r#"a "b"#, b"c\"d", x_1)"##])
            .into_iter()
            .map(|t| t.text)
            .collect();
        assert_eq!(
            t,
            [
                "f", ":", ":", "<", "'a", ">", "(", "'x'", ",", "'\\n'", ",", "r#\"", "a", " \"",
                "b", "\"#", ",", "b\"", "c", "\\\"", "d", "\"", ",", "x_1", ")"
            ]
        );
    }
}
