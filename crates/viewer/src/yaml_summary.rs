//! A one-level summary of a changed YAML key: its child keys or list items,
//! each with its value on one line, and which of them were added, removed
//! or changed. It lets a reader see what a long block adds without
//! reading its raw lines.

use crate::code::esc;
use crate::yaml::value_html;
use model::{SourceLine, Status};
use std::collections::{HashMap, HashSet, VecDeque};

/// A child's value, shortened to one line.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    /// A value on the child's own line: a scalar, a flow collection
    /// (`[a, b]`) or an alias.
    Inline(String),
    /// A block mapping: its keys.
    Map(Vec<String>),
    /// A block sequence: its items, as their scalar or label (`None` for
    /// an item that has neither).
    Seq(Vec<Option<String>>),
    /// A block scalar (`run: |`): its indicator and number of lines.
    Text(String, usize),
    /// No value (`key:` alone).
    Empty,
}

/// A child key (`name` is its key) or list item (`name` is `None`).
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    name: Option<String>,
    /// A list item's `name:`, `id:` or `uses:`.
    label: Option<String>,
    value: Value,
    /// The child's lines without comments, to see changes deeper down.
    text: String,
}

impl Entry {
    /// What identifies the entry in the other version.
    fn id(&self) -> String {
        match (&self.name, &self.label) {
            (Some(n), _) => format!("k:{n}"),
            (None, Some(l)) => format!("i:{l}"),
            (None, None) => format!("v:{}", self.text),
        }
    }
}

/// One row of the summary.
#[derive(Debug, PartialEq)]
enum Row {
    Added(Entry),
    Removed(Entry),
    /// Old and new; equal values when only something deeper changed.
    Changed(Entry, Entry),
}

/// Rows listed before the rest are folded.
const SHOWN: usize = 12;
/// Keys or items listed in a value before the rest are counted.
const LISTED: usize = 6;

/// The summary of a YAML part as a table, or nothing if it has no child
/// keys or items that changed.
pub fn html(status: Status, lines: &[SourceLine]) -> String {
    let side = |skip: char| -> Vec<&str> {
        lines
            .iter()
            .filter(|l| l.0 != '@' && l.0 != skip)
            .map(|l| l.1.as_str())
            .collect()
    };
    let rows = match status {
        Status::Added => entries(&side('-')).into_iter().map(Row::Added).collect(),
        Status::Removed => entries(&side('+')).into_iter().map(Row::Removed).collect(),
        _ => compare(entries(&side('-')), entries(&side('+'))),
    };
    if rows.is_empty() {
        return String::new();
    }
    let table = |rows: &[Row]| {
        format!(
            r#"<table class="manifest css-props yaml-sum">{}</table>"#,
            rows.iter().map(row_html).collect::<String>()
        )
    };
    if rows.len() <= SHOWN {
        return table(&rows);
    }
    format!(
        r#"{}<details class="css-more"><summary>{} more</summary>{}</details>"#,
        table(&rows[..SHOWN]),
        rows.len() - SHOWN,
        table(&rows[SHOWN..])
    )
}

fn row_html(r: &Row) -> String {
    let name = |e: &Entry| {
        let text = match (&e.name, &e.label) {
            (Some(n), _) => format!(r#"<span class="yk">{}</span>:"#, esc(n)),
            (None, Some(l)) => format!(r#"- <span class="str">{}</span>"#, esc(l)),
            (None, None) => "-".to_string(),
        };
        format!(r#"<td class="mf-name"><code>{text}</code></td>"#)
    };
    let (class, title, e, value) = match r {
        Row::Added(e) => ("m-add", "added", e, value_html_of(&e.value)),
        Row::Removed(e) => (
            "m-del",
            "removed",
            e,
            format!("<del>{}</del>", value_html_of(&e.value)),
        ),
        // Both blocks: what changed in them, one line each.
        Row::Changed(o, n) if nested(o, n) => {
            return format!(
                r#"<tr class="m-chg" title="changed">{}<td class="mf-new">{}</td></tr>"#,
                name(n),
                inner_html(o, n)
            );
        }
        // A block scalar whose text changed, with as many lines.
        Row::Changed(o, n) if o.value == n.value => (
            "m-chg",
            "changed",
            n,
            format!(
                r#"{} <span class="dim">changed inside</span>"#,
                value_html_of(&n.value)
            ),
        ),
        Row::Changed(o, n) => (
            "m-chg",
            "changed",
            n,
            format!(
                "<del>{}</del> → {}",
                value_html_of(&o.value),
                value_html_of(&n.value)
            ),
        ),
    };
    format!(
        r#"<tr class="{class}" title="{title}">{}<td class="mf-new"><code>{value}</code></td></tr>"#,
        name(e)
    )
}

/// Whether a changed child is a block in both versions, so that its own
/// children are compared.
fn nested(o: &Entry, n: &Entry) -> bool {
    matches!(
        (&o.value, &n.value),
        (Value::Map(_), Value::Map(_)) | (Value::Seq(_), Value::Seq(_))
    )
}

/// What changed among the children of a changed block, one line each,
/// with how many stayed the same.
fn inner_html(o: &Entry, n: &Entry) -> String {
    let (old, new) = (entries_of(&o.text), entries_of(&n.text));
    let total = new.len();
    let rows = compare(new, old);
    let kept = total
        - rows
            .iter()
            .filter(|r| !matches!(r, Row::Removed(_)))
            .count();
    let key = |e: &Entry| match (&e.name, &e.label) {
        (Some(k), _) => format!(r#"<span class="yk">{}</span>: "#, esc(k)),
        (None, Some(l)) => format!(r#"<span class="str">{}</span> "#, esc(l)),
        (None, None) => String::new(),
    };
    let mut lines: Vec<String> = rows
        .iter()
        .take(LISTED)
        .map(|r| match r {
            Row::Added(e) => format!(
                r#"<span class="ys-add" title="added">+</span> {}{}"#,
                key(e),
                value_html_of(&e.value)
            ),
            Row::Removed(e) => format!(
                r#"<span class="ys-del" title="removed">−</span> <del>{}{}</del>"#,
                key(e),
                value_html_of(&e.value)
            ),
            Row::Changed(o, n) if o.value != n.value && !nested(o, n) => format!(
                r#"<span class="ys-chg" title="changed">~</span> {}<del>{}</del> → {}"#,
                key(n),
                value_html_of(&o.value),
                value_html_of(&n.value)
            ),
            Row::Changed(_, n) => format!(
                r#"<span class="ys-chg" title="changed">~</span> {}<span class="dim">changed inside</span>"#,
                key(n)
            ),
        })
        .map(|l| format!("<code>{l}</code>"))
        .collect();
    if rows.len() > LISTED {
        lines.push(format!(
            r#"<span class="dim">{} more changes</span>"#,
            rows.len() - LISTED
        ));
    }
    if kept > 0 {
        lines.push(format!(r#"<span class="dim">{kept} unchanged</span>"#));
    }
    lines.iter().map(|l| format!("<div>{l}</div>")).collect()
}

/// The children of an entry, from its text.
fn entries_of(text: &str) -> Vec<Entry> {
    entries(&text.lines().collect::<Vec<_>>())
}

fn value_html_of(v: &Value) -> String {
    let list = |parts: Vec<String>, more: usize, open: &str, close: &str| {
        let mut parts = parts;
        if more > 0 {
            parts.push(format!(r#"<span class="dim">{more} more</span>"#));
        }
        format!("{open}{}{close}", parts.join(", "))
    };
    match v {
        Value::Inline(s) => value_html(s),
        Value::Map(keys) => list(
            keys.iter()
                .take(LISTED)
                .map(|k| format!(r#"<span class="yk">{}</span>"#, esc(k)))
                .collect(),
            keys.len().saturating_sub(LISTED),
            "{",
            "}",
        ),
        Value::Seq(items) if items.iter().all(Option::is_none) => format!(
            r#"<span class="dim">{} item{}</span>"#,
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        ),
        Value::Seq(items) => {
            let named: Vec<&String> = items.iter().flatten().collect();
            list(
                named.iter().take(LISTED).map(|s| value_html(s)).collect(),
                items.len() - named.len().min(LISTED),
                "[",
                "]",
            )
        }
        Value::Text(indicator, n) => format!(
            r#"<span class="kw">{}</span> <span class="dim">{n} line{}</span>"#,
            esc(indicator),
            if *n == 1 { "" } else { "s" }
        ),
        Value::Empty => String::new(),
    }
}

/// The rows for a changed part: its new entries in order, with removed
/// ones before the entry that followed them.
fn compare(new: Vec<Entry>, old: Vec<Entry>) -> Vec<Row> {
    let new_ids: HashSet<String> = new.iter().map(Entry::id).collect();
    let mut removed: HashMap<Option<String>, Vec<Entry>> = HashMap::new();
    let mut kept: HashMap<String, VecDeque<Entry>> = HashMap::new();
    let mut waiting = Vec::new();
    for o in old {
        let id = o.id();
        if new_ids.contains(&id) {
            removed
                .entry(Some(id.clone()))
                .or_default()
                .append(&mut waiting);
            kept.entry(id).or_default().push_back(o);
        } else {
            waiting.push(o);
        }
    }
    removed.entry(None).or_default().append(&mut waiting);
    let mut rows = Vec::new();
    for n in new {
        let id = n.id();
        rows.extend(
            removed
                .remove(&Some(id.clone()))
                .unwrap_or_default()
                .into_iter()
                .map(Row::Removed),
        );
        match kept.get_mut(&id).and_then(VecDeque::pop_front) {
            Some(o) if o.text != n.text => rows.push(Row::Changed(o, n)),
            Some(_) => {}
            None => rows.push(Row::Added(n)),
        }
    }
    rows.extend(
        removed
            .remove(&None)
            .unwrap_or_default()
            .into_iter()
            .map(Row::Removed),
    );
    rows
}

/// A line without its trailing comment (a `#` after a space, outside
/// quotes), and without trailing spaces.
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && prev.is_whitespace() => return line[..i].trim_end(),
            None => {}
        }
        prev = c;
    }
    line.trim_end()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Neither blank nor only a comment.
fn solid(line: &str) -> bool {
    !strip_comment(line).trim().is_empty()
}

/// `key: value` split at the colon, or `None` if the text isn't a key.
fn key_value(t: &str) -> Option<(String, &str)> {
    let t = t.trim();
    if t.starts_with(['-', '{', '[', '#', '|', '>', '&', '*', '!']) {
        return None;
    }
    let mut quote = None;
    for (i, c) in t.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == '"' || c == '\'') && i == 0 => quote = Some(c),
            None if c == ':' && t[i + 1..].chars().next().is_none_or(|n| n == ' ') => {
                let key = t[..i].trim().trim_matches(['"', '\'']);
                return (!key.is_empty())
                    .then(|| (key.to_string(), strip_comment(t[i + 1..].trim())));
            }
            None if c == '#' && t[..i].ends_with(' ') => return None,
            None => {}
        }
    }
    None
}

/// The text after a list item's `- `, or `None` if the line isn't one.
fn item_rest(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t == "-" {
        Some("")
    } else {
        t.strip_prefix("- ").map(str::trim_start)
    }
}

fn is_block_indicator(v: &str) -> bool {
    let mut c = v.chars();
    matches!(c.next(), Some('|' | '>')) && c.all(|c| c.is_ascii_digit() || c == '+' || c == '-')
}

/// The children of the YAML block in `lines` (its head line first, then
/// its own lines): its child keys, or its list items, or for a list item
/// its keys.
fn entries(lines: &[&str]) -> Vec<Entry> {
    let Some(head) = lines.iter().position(|l| solid(l)) else {
        return Vec::new();
    };
    let lines = &lines[head..];
    let h = indent(lines[0]);
    if let Some(rest) = item_rest(lines[0]) {
        // A list item with keys: the first on its own line.
        let content = lines[0].len() - rest.len();
        if key_value(rest).is_none() {
            return Vec::new();
        }
        let mut shifted = vec![format!("{}{rest}", " ".repeat(content))];
        shifted.extend(lines[1..].iter().map(|l| l.to_string()));
        let shifted: Vec<&str> = shifted.iter().map(String::as_str).collect();
        return children(&shifted, 0, content);
    }
    let Some((_, value)) = key_value(lines[0]) else {
        return Vec::new();
    };
    if !value.is_empty() && !value.starts_with(['&', '!']) {
        return Vec::new();
    }
    let Some(first) = lines[1..].iter().position(|l| solid(l)).map(|i| i + 1) else {
        return Vec::new();
    };
    let c = indent(lines[first]);
    if c < h || (c == h && item_rest(lines[first]).is_none()) {
        return Vec::new();
    }
    children(lines, first, c)
}

/// The entries at indentation `c`, from line `from` on.
fn children(lines: &[&str], from: usize, c: usize) -> Vec<Entry> {
    let heads: Vec<usize> = (from..lines.len())
        .filter(|&i| solid(lines[i]) && indent(lines[i]) == c)
        .collect();
    heads
        .iter()
        .enumerate()
        .map(|(n, &i)| {
            let end = heads.get(n + 1).copied().unwrap_or(lines.len());
            entry(lines[i], &lines[i + 1..end])
        })
        .collect()
}

/// A child from its head line and the lines below it.
fn entry(line: &str, below: &[&str]) -> Entry {
    let text = std::iter::once(line)
        .chain(below.iter().copied())
        .filter(|l| solid(l))
        .map(|l| format!("{}\n", strip_comment(l)))
        .collect();
    if let Some(rest) = item_rest(line) {
        let mut sub = vec![format!("{}{rest}", " ".repeat(line.len() - rest.len()))];
        sub.extend(below.iter().map(|l| l.to_string()));
        let sub: Vec<&str> = sub.iter().map(String::as_str).collect();
        let (label, value) = if rest.is_empty() {
            (None, block_value(below))
        } else if key_value(rest).is_some() {
            let keys = entries_of_item(&sub);
            (
                item_label(&keys),
                Value::Map(keys.into_iter().filter_map(|e| e.name).collect()),
            )
        } else {
            (None, Value::Inline(strip_comment(rest).to_string()))
        };
        return Entry {
            name: None,
            label,
            value,
            text,
        };
    }
    let (name, value) = key_value(line).unwrap_or_else(|| (strip_comment(line).trim().into(), ""));
    let value = if is_block_indicator(value) {
        let n = below.iter().filter(|l| !l.trim().is_empty()).count();
        Value::Text(value.to_string(), n)
    } else if value.is_empty() || (value.starts_with(['&', '!']) && below.iter().any(|l| solid(l)))
    {
        block_value(below)
    } else {
        Value::Inline(value.to_string())
    };
    Entry {
        name: Some(name),
        label: None,
        value,
        text,
    }
}

/// The keys of a list item whose first key is on its `- ` line (`sub`
/// has that line with the `- ` replaced by spaces).
fn entries_of_item(sub: &[&str]) -> Vec<Entry> {
    children(sub, 0, indent(sub[0]))
}

/// A list item's `name:`, or else its `id:` or `uses:`.
fn item_label(keys: &[Entry]) -> Option<String> {
    ["name", "id", "uses"].iter().find_map(|k| {
        keys.iter().find_map(|e| match (&e.name, &e.value) {
            (Some(n), Value::Inline(v)) if n == k && !v.is_empty() => {
                Some(v.trim_matches(['"', '\'']).to_string())
            }
            _ => None,
        })
    })
}

/// The value made of the lines below a `key:`.
fn block_value(below: &[&str]) -> Value {
    let Some(first) = below.iter().position(|l| solid(l)) else {
        return Value::Empty;
    };
    let c = indent(below[first]);
    let kids = children(below, first, c);
    if item_rest(below[first]).is_some() {
        Value::Seq(
            kids.into_iter()
                .map(|e| match e.value {
                    _ if e.label.is_some() => e.label,
                    Value::Inline(v) => Some(v),
                    _ => None,
                })
                .collect(),
        )
    } else {
        Value::Map(kids.into_iter().filter_map(|e| e.name).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    /// Entries as `name = value` text, for comparing.
    fn show(list: &[Entry]) -> Vec<String> {
        list.iter()
            .map(|e| {
                let name = match (&e.name, &e.label) {
                    (Some(n), _) => n.clone(),
                    (None, Some(l)) => format!("- {l}"),
                    (None, None) => "-".into(),
                };
                format!("{name} = {:?}", e.value)
            })
            .collect()
    }

    #[test]
    fn children_of_a_key() {
        let text = "settings: # tuning\n  # how often\n  rate: 10\n  modes: [fast, slow]\n  limits:\n    low: 1\n    high: 9\n  stages:\n    - parse\n    - name: check\n      run: true\n    - level: 2\n  script: |\n    one\n\n    # two\n  empty:\n";
        assert_eq!(
            show(&entries(&lines(text))),
            [
                r#"rate = Inline("10")"#,
                r#"modes = Inline("[fast, slow]")"#,
                r#"limits = Map(["low", "high"])"#,
                r#"stages = Seq([Some("parse"), Some("check"), None])"#,
                r#"script = Text("|", 2)"#,
                "empty = Empty",
            ]
        );
        // A key with its value on its own line has no children.
        assert!(entries(&lines("rate: 10")).is_empty());
        assert!(entries(&lines("run: |\n  a\n  b")).is_empty());
        // A list at the key's own indentation.
        assert_eq!(
            show(&entries(&lines("tags:\n- one\n- two"))),
            [r#"- = Inline("one")"#, r#"- = Inline("two")"#]
        );
    }

    #[test]
    fn children_of_a_list_item() {
        let text =
            "  - id: worker\n    inputs:\n      tick: clock/tick\n    outputs:\n      - result\n";
        assert_eq!(
            show(&entries(&lines(text))),
            [
                r#"id = Inline("worker")"#,
                r#"inputs = Map(["tick"])"#,
                r#"outputs = Seq([Some("result")])"#,
            ]
        );
        // Items of a list are named by their `name:`, `id:` or `uses:`.
        let text = "nodes:\n  - id: worker\n    path: worker.py\n  - path: other.py\n";
        assert_eq!(
            show(&entries(&lines(text))),
            [r#"- worker = Map(["id", "path"])"#, r#"- = Map(["path"])"#,]
        );
    }

    fn rows(old: &str, new: &str) -> Vec<String> {
        compare(entries(&lines(new)), entries(&lines(old)))
            .iter()
            .map(|r| match r {
                Row::Added(e) => format!("+ {}", show(std::slice::from_ref(e))[0]),
                Row::Removed(e) => format!("- {}", show(std::slice::from_ref(e))[0]),
                Row::Changed(o, n) => {
                    format!("~ {} (was {:?})", show(std::slice::from_ref(n))[0], o.value)
                }
            })
            .collect()
    }

    #[test]
    fn changed_children() {
        let old = "node:\n  id: worker\n  path: a.py # old\n  env:\n    MODE: x\n  inputs:\n    tick: clock/tick\n  args: --fast\n";
        let new = "node:\n  id: worker\n  path: b.py\n  inputs:\n    tick: clock/fast\n    data: source/value\n  outputs:\n    - result\n  args: --fast # same\n";
        assert_eq!(
            rows(old, new),
            [
                r#"~ path = Inline("b.py") (was Inline("a.py"))"#,
                // Removed where it was: before the next key that stayed.
                r#"- env = Map(["MODE"])"#,
                r#"~ inputs = Map(["tick", "data"]) (was Map(["tick"]))"#,
                r#"+ outputs = Seq([Some("result")])"#,
            ]
        );
        // A change below the first level shows on the child it is in.
        assert_eq!(
            rows("a:\n  b:\n    c: 1\n", "a:\n  b:\n    c: 2\n"),
            [r#"~ b = Map(["c"]) (was Map(["c"]))"#]
        );
        // Comments and blank lines alone change nothing.
        assert!(rows("a:\n  b: 1\n", "a:\n\n  # note\n  b: 1 # one\n").is_empty());
    }

    #[test]
    fn rows_as_html() {
        let l = |t: char, s: &str| SourceLine(t, s.into());
        let added = [
            l('@', "0 4"),
            l('+', "inputs:"),
            l('+', "  data: source/value"),
        ];
        let html = html(Status::Added, &added);
        assert_eq!(
            html,
            r#"<table class="manifest css-props yaml-sum"><tr class="m-add" title="added"><td class="mf-name"><code><span class="yk">data</span>:</code></td><td class="mf-new"><code><span class="str">source/value</span></code></td></tr></table>"#
        );
        // A changed value shows the old one before the new one.
        let changed = [
            l(' ', "node:"),
            l('-', "  path: a.py"),
            l('+', "  path: b.py"),
            l(' ', "  id: worker"),
        ];
        let html = super::html(Status::Changed, &changed);
        assert!(html.contains(r#"<td class="mf-new"><code><del><span class="str">a.py</span></del> → <span class="str">b.py</span></code></td>"#), "{html}");
        assert!(!html.contains("worker"), "{html}");
        // A block in both versions lists what changed in it, one level
        // deeper, instead of its old and new keys.
        let changed = [
            l(' ', "node:"),
            l(' ', "  env:"),
            l(' ', "    A: 1"),
            l('-', "    B: 2"),
            l('+', "    B: 3"),
            l('-', "    C: x"),
            l('+', "    D: y"),
            l(' ', "  id: worker"),
        ];
        let html = super::html(Status::Changed, &changed);
        for part in [
            r#"<span class="yk">B</span>: <del><span class="num">2</span></del> → <span class="num">3</span>"#,
            r#"<del><span class="yk">C</span>: <span class="str">x</span></del>"#,
            r#"+</span> <span class="yk">D</span>: <span class="str">y</span>"#,
            r#"<span class="dim">1 unchanged</span>"#,
        ] {
            assert!(html.contains(part), "{part} in {html}");
        }
        // Long lists fold after the first rows.
        let mut many = vec![l('+', "env:")];
        many.extend((0..15).map(|k| SourceLine('+', format!("  K{k}: v"))));
        let html = super::html(Status::Added, &many);
        assert_eq!(html.matches("<tr ").count(), 15);
        assert!(html.contains("<summary>3 more</summary>"), "{html}");
        // Nothing for a key without children.
        assert_eq!(super::html(Status::Added, &[l('+', "name: CI")]), "");
    }
}
