//! Pairs the removed lines of a replaced block with the added lines that
//! took their place, so that a diff can show each removed line next to
//! what it became instead of all removed lines before all added ones.
//!
//! The pairing knows nothing about Rust beyond its keywords: lines are
//! compared by the tokens they share, and pairs keep the order of both
//! sides (no two pairs cross).

use std::collections::HashMap;
use std::ops::Range;

/// How much of two lines must be the same for them to be a pair: twice
/// the weight of their common tokens over the weight of both lines (the
/// Dice coefficient), in thousandths.
const MIN_SIMILARITY: u32 = 500;

/// Two lines that open a block of the same kind (`for … {` and
/// `for … {`), and are at least this similar, count for more as a pair
/// (see [`HEADER_BONUS`]).
const HEADER_SIMILARITY: u32 = 700;

/// What a pair of block headers counts for on top of its similarity: more
/// than a single other pair can be worth, less than two. So when a line
/// moved into or out of a block whose header changed too, as a `let`
/// before a `for` loop that moved into the loop when the loop got an
/// `.enumerate()`, the headers pair, and the block's lines stay below
/// its header; a header still yields to two pairs that it would cost.
const HEADER_BONUS: u32 = 500;

/// Keywords that start a block's header.
const HEADER_KEYWORDS: &[&str] = &["for", "while", "if", "match", "loop", "else", "unsafe"];

/// The keyword of a line that opens a block (starts with one of
/// [`HEADER_KEYWORDS`] and ends with `{`), if it is one.
fn header(line: &str) -> Option<&str> {
    let line = line.trim();
    if !line.ends_with('{') {
        return None;
    }
    let word = line
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()?;
    HEADER_KEYWORDS.contains(&word).then_some(word)
}

/// Blocks with more removed times added lines than this aren't paired:
/// every removed line is compared with every added one.
const MAX_COMPARED: usize = 40_000;

/// What a token counts for: a name or literal is what a line is about, a
/// keyword says less, and punctuation is on every line.
const WORD: u32 = 10;
const KEYWORD: u32 = 5;
const PUNCTUATION: u32 = 3;

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "type", "unsafe", "use", "where",
    "while",
];

/// The tokens of a line with how often each occurs, and their weight.
struct Tokens<'a> {
    count: HashMap<&'a str, u32>,
    weight: u32,
}

fn is_word(t: &str) -> bool {
    t.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

fn weight(t: &str) -> u32 {
    if !is_word(t) {
        PUNCTUATION
    } else if KEYWORDS.contains(&t) {
        KEYWORD
    } else {
        WORD
    }
}

impl<'a> Tokens<'a> {
    /// Words (names, keywords and numbers) and single punctuation
    /// characters; whitespace separates tokens and is no token itself, so
    /// that a line pairs with itself at another indentation.
    fn of(line: &'a str) -> Tokens<'a> {
        let mut count: HashMap<&str, u32> = HashMap::new();
        let mut weight_sum = 0;
        let mut rest = line;
        while let Some(c) = rest.chars().next() {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let len = if word(c) {
                rest.find(|c: char| !word(c)).unwrap_or(rest.len())
            } else {
                c.len_utf8()
            };
            let (t, tail) = rest.split_at(len);
            rest = tail;
            if c.is_whitespace() {
                continue;
            }
            *count.entry(t).or_default() += 1;
            weight_sum += weight(t);
        }
        Tokens {
            count,
            weight: weight_sum,
        }
    }

    /// How similar two lines are, in thousandths; 0 if they have no word
    /// in common, as two lines that share only their `),`.
    fn similarity(&self, other: &Tokens) -> u32 {
        let (mut common, mut word) = (0, false);
        for (t, &n) in &self.count {
            if let Some(&m) = other.count.get(t) {
                common += n.min(m) * weight(t);
                word |= is_word(t);
            }
        }
        if !word {
            return 0;
        }
        2000 * common / (self.weight + other.weight)
    }
}

/// The removed lines (`old`) of a replaced block that live on in one of
/// its added lines (`new`), as pairs of indices into the two, in order.
///
/// Two lines can be a pair if they share a word and at least half of
/// their tokens by weight (see [`MIN_SIMILARITY`]); among the ways to
/// pair lines without crossing, the one whose pairs are most similar in
/// sum is chosen, where two block headers of the same kind count for
/// more (see [`HEADER_BONUS`]). A line of brackets alone pairs with
/// nothing.
pub fn pair_lines(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let (n, m) = (old.len(), new.len());
    if n == 0 || m == 0 || n * m > MAX_COMPARED {
        return Vec::new();
    }
    let a: Vec<Tokens> = old.iter().map(|l| Tokens::of(l)).collect();
    let b: Vec<Tokens> = new.iter().map(|l| Tokens::of(l)).collect();
    let sim: Vec<Vec<u32>> = a
        .iter()
        .zip(old)
        .map(|(x, o)| {
            b.iter()
                .zip(new)
                .map(|(y, n)| match x.similarity(y) {
                    s if s < MIN_SIMILARITY => 0,
                    s if s >= HEADER_SIMILARITY
                        && header(o).is_some()
                        && header(o) == header(n) =>
                    {
                        s + HEADER_BONUS
                    }
                    s => s,
                })
                .collect()
        })
        .collect();
    // best[i][j]: the most that the lines from `i` and `j` on can add up to.
    let mut best = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let mut v = best[i + 1][j].max(best[i][j + 1]);
            if sim[i][j] > 0 {
                v = v.max(sim[i][j] + best[i + 1][j + 1]);
            }
            best[i][j] = v;
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if sim[i][j] > 0 && best[i][j] == sim[i][j] + best[i + 1][j + 1] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// The rows of a replaced block whose lines `old` were replaced by `new`,
/// with `pairs` from [`pair_lines`] as indices into the two ranges: each
/// row is a removed line, an added line or both.
///
/// Inline, a pair is two rows, the removed line and below it the added
/// one; the lines between two pairs come before the later pair, removed
/// ones first. Side by side (`split`), a pair is one row, and the lines
/// between two pairs fill the rows before it from the top.
pub fn paired_rows(
    old: Range<usize>,
    new: Range<usize>,
    pairs: &[(usize, usize)],
    split: bool,
) -> Vec<(Option<usize>, Option<usize>)> {
    let mut rows = Vec::with_capacity(old.len() + new.len());
    // The lines without a partner up to the next pair, or the end.
    let between = |rows: &mut Vec<_>, o: Range<usize>, n: Range<usize>| {
        if split {
            let len = o.len().max(n.len());
            rows.extend((0..len).map(|k| {
                (
                    (k < o.len()).then(|| o.start + k),
                    (k < n.len()).then(|| n.start + k),
                )
            }));
        } else {
            rows.extend(o.map(|a| (Some(a), None)));
            rows.extend(n.map(|b| (None, Some(b))));
        }
    };
    let (mut o, mut n) = (old.start, new.start);
    for &(i, j) in pairs {
        let (a, b) = (old.start + i, new.start + j);
        between(&mut rows, o..a, n..b);
        if split {
            rows.push((Some(a), Some(b)));
        } else {
            rows.extend([(Some(a), None), (None, Some(b))]);
        }
        (o, n) = (a + 1, b + 1);
    }
    between(&mut rows, o..old.end, n..new.end);
    rows
}

/// Which rows of an inline diff get a gap above them, to set the pairs
/// apart: each pair (a removed line and its partner on the row below,
/// see [`paired_rows`]) is a group of its own, and so is each run of
/// lines without a partner. A gap goes between two groups that touch.
///
/// `partner` gives a removed line's partner, `changed` whether a row is
/// a removed or added line at all.
pub fn pair_gaps(
    rows: &[(Option<usize>, Option<usize>)],
    partner: impl Fn(usize) -> Option<usize>,
    changed: impl Fn(usize) -> bool,
) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum Group {
        Head,
        Tail,
        Lone,
    }
    let mut gaps = vec![false; rows.len()];
    let mut prev: Option<Group> = None;
    for (r, row) in rows.iter().enumerate() {
        let group = changed(r).then(|| match *row {
            (Some(a), None)
                if partner(a).is_some_and(|b| {
                    rows.get(r + 1) == Some(&(None, Some(b))) && changed(r + 1)
                }) =>
            {
                Group::Head
            }
            (None, Some(_)) if prev == Some(Group::Head) => Group::Tail,
            _ => Group::Lone,
        });
        gaps[r] = match (prev, group) {
            (Some(p), Some(g)) => g == Group::Head || g == Group::Lone && p != Group::Lone,
            _ => false,
        };
        prev = group;
    }
    gaps
}
