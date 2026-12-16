//! Brackets of a diff's code that open and close each other, so that
//! hovering one shows the other: a removed `{` and the `}` that closed it
//! can be many lines apart.
//!
//! Each side of a diff is paired on its own, as its code reads. A pair on
//! two lines gets an id if one of its brackets is on a changed line, and
//! both of its brackets are wrapped in `<b class="br" data-br="…">` with
//! that id. An unchanged line belongs to both sides, so a bracket on it can
//! close a removed block and an added one: it then has the ids of both.
//!
//! A block (`{…}` on two or more lines) that was removed or added, with
//! both braces on changed lines and at least one of them marked (or on a
//! line that changed as a whole, or after a marked keyword that says what
//! kind of block it is, as an `if` that became a `let … else`), also gets
//! a rail: a bracket around its inner lines, below the first character of
//! its opening line, so that it can be seen which lines it held without looking
//! for its `}`. The rail stays off the opening and closing lines: drawn
//! beside their text, it would look like part of their indentation, so
//! that a line between two blocks at the same indentation would seem to be
//! indented further than its neighbours.

use super::docs_diff::{html_tokens, is_tag, is_text, quoted_tokens};

/// A line of one side of a diff for [`pair`]: its highlighted HTML and
/// whether it changed.
pub struct Line<'a> {
    pub html: &'a str,
    pub changed: bool,
}

/// The brackets of one side of a diff, from [`pair`].
pub struct Pairs {
    /// For each line, the id of the pair of each of its brackets (outside
    /// strings and comments, in order), if it has one.
    pub ids: Vec<Vec<Option<String>>>,
    /// The blocks that changed whole, by their first and last line and the
    /// indentation of their first line, outer ones first.
    pub rails: Vec<Rail>,
}

/// A block that was removed or added as a whole (see [`Pairs::rails`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rail {
    pub first: usize,
    pub last: usize,
    pub indent: usize,
}

/// The pairs of brackets of a side of a diff. Ids are `prefix` and a
/// number. Brackets inside inline removed text (`td`, see
/// [`super::mark_spans`]) are left out where `skip_removed`: they are the
/// other side's.
pub fn pair(lines: &[Line], prefix: &str, skip_removed: bool) -> Pairs {
    let mut ids: Vec<Vec<Option<String>>> = Vec::with_capacity(lines.len());
    let mut rails = Vec::new();
    // Open brackets: the bracket, whether it changed, its line and its
    // place on the line.
    let mut open: Vec<(char, bool, usize, usize)> = Vec::new();
    let mut next = 0;
    for (l, line) in lines.iter().enumerate() {
        let brackets = brackets(line.html, skip_removed);
        // A changed line without marked words changed as a whole.
        let whole = !has_marks(line.html);
        let changed = |marked: bool| line.changed && (marked || whole);
        ids.push(vec![None; brackets.len()]);
        for (i, (c, marked)) in brackets.into_iter().enumerate() {
            let opener = match c {
                '}' => '{',
                ')' => '(',
                ']' => '[',
                _ => {
                    open.push((c, changed(marked), l, i));
                    continue;
                }
            };
            // A stray closing bracket closes nothing.
            if let Some(&(o, o_changed, ol, oi)) = open.last()
                && o == opener
            {
                open.pop();
                if ol != l && (lines[ol].changed || line.changed) {
                    let id = format!("{prefix}{next}");
                    next += 1;
                    ids[ol][oi] = Some(id.clone());
                    ids[l][i] = Some(id);
                }
                if ol != l
                    && c == '}'
                    && lines[ol].changed
                    && line.changed
                    && (o_changed || changed(marked))
                {
                    rails.push(Rail {
                        first: ol,
                        last: l,
                        indent: indent(lines[ol].html),
                    });
                }
            }
        }
    }
    rails.sort_by_key(|r| (r.first, std::cmp::Reverse(r.last)));
    Pairs { ids, rails }
}

/// Whether a line's HTML has marked words.
fn has_marks(html: &str) -> bool {
    html.contains(r#"class="wc"#)
}

/// How many characters a line's indentation has.
fn indent(html: &str) -> usize {
    html_tokens(html)
        .into_iter()
        .filter(|t| !is_tag(t))
        .take_while(|t| t.trim().is_empty())
        .map(|t| t.chars().count())
        .sum()
}

/// The brackets of a line of highlighted code, outside strings, comments
/// and attributes, and inline removed text where `skip_removed`, each with
/// whether it is marked as changed. A `{` after a marked keyword that
/// starts a block (see [`BLOCK_KEYWORDS`]) counts as marked: its block is
/// of another kind, as when an `if` became a `let … else`, even where the
/// word diff kept the brace itself.
fn brackets(html: &str, skip_removed: bool) -> Vec<(char, bool)> {
    let toks = html_tokens(html);
    let quoted = quoted_tokens(&toks, skip_removed);
    // For each open tag, whether it marks a change and whether it is a
    // keyword.
    let mut tags: Vec<(bool, bool)> = Vec::new();
    let mut out = Vec::new();
    let mut kind_changed = false;
    for (t, q) in toks.iter().zip(quoted) {
        if is_tag(t) {
            if t.starts_with("</") {
                tags.pop();
            } else if !t.ends_with("/>") {
                let class = t
                    .split_once(r#"class=""#)
                    .and_then(|(_, c)| c.split_once('"'))
                    .map_or("", |(c, _)| c);
                let words = || class.split(' ');
                tags.push((
                    words().any(|c| c == "wc") && !words().any(|c| c == "tq"),
                    words().any(|c| c == "kw"),
                ));
            }
            continue;
        }
        if q || !is_text(t) {
            continue;
        }
        let marked = tags.iter().any(|&(m, _)| m);
        if marked && tags.iter().any(|&(_, kw)| kw) && BLOCK_KEYWORDS.contains(t) {
            kind_changed = true;
        }
        if matches!(*t, "{" | "}" | "(" | ")" | "[" | "]") {
            out.extend(
                t.chars()
                    .next()
                    .map(|c| (c, marked || (c == '{' && kind_changed))),
            );
        }
    }
    out
}

/// Keywords that say what kind of block follows them.
const BLOCK_KEYWORDS: &[&str] = &[
    "if", "else", "match", "loop", "while", "for", "let", "fn", "impl", "struct", "enum", "trait",
    "mod", "unsafe",
];

/// Which side a rail's block is on, for [`rails_html`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Side {
    Removed,
    Added,
    /// Added, with no removed line among its lines: code that is only new,
    /// where the rail adds less than the indentation already shows, so it
    /// is drawn lighter, and lighter still inside another such block.
    AddedOnly,
}

/// The rails of the lines of a diff as shown: for each line, the HTML that
/// goes before its code. `rails` are the rails of the two sides, with each
/// first and last line as an index into the lines shown, and their side.
/// A rail is drawn on the lines between its first and last line only, as
/// a bracket with its ends on the `first` and `last` of them, so a
/// block with no line inside it gets none, and only on those of them that
/// `on_side` says are lines of its side: in an inline diff, a removed
/// block's rail skips the added lines shown among its lines, which aren't
/// in it, and runs beside no text of the other side.
///
/// A removed and an added rail at the same indentation that share a line
/// are both `beside`, drawn a little apart so that neither covers the
/// other; any other rail is centered below its column.
pub fn rails_html(
    len: usize,
    rails: &[(Rail, Side)],
    on_side: impl Fn(usize, Side) -> bool,
) -> Vec<String> {
    let lines: Vec<Vec<usize>> = rails
        .iter()
        .map(|&(r, side)| {
            (r.first + 1..r.last)
                .filter(|&k| on_side(k, side))
                .collect()
        })
        .collect();
    let mut out = vec![String::new(); len];
    for (i, &(r, side)) in rails.iter().enumerate() {
        let inner = side == Side::AddedOnly
            && rails.iter().any(|&(o, s)| {
                s == Side::AddedOnly && o != r && o.first <= r.first && r.last <= o.last
            });
        let removed = side == Side::Removed;
        let beside = rails.iter().zip(&lines).any(|(&(o, s), l)| {
            (s == Side::Removed) != removed
                && o.indent == r.indent
                && l.iter().any(|k| lines[i].contains(k))
        });
        let (top, end) = (lines[i].first(), lines[i].last());
        for k in &lines[i] {
            out[*k].push_str(&format!(
                r#"<span class="rail {}{}{}{}{}" style="--rail-at: {}ch"></span>"#,
                match side {
                    Side::Removed => "del",
                    Side::Added => "add",
                    Side::AddedOnly => "add only",
                },
                if inner { " inner" } else { "" },
                if beside { " beside" } else { "" },
                if Some(k) == top { " first" } else { "" },
                if Some(k) == end { " last" } else { "" },
                r.indent
            ));
        }
    }
    out
}

/// A line's HTML with its brackets that have ids (`ids`, in order as from
/// [`pair`], each with the ids of the sides it is on) wrapped, so that
/// hovering them can find their partners.
pub fn wrap(html: &str, ids: &[Vec<&str>], skip_removed: bool) -> String {
    if ids.iter().all(|i| i.is_empty()) {
        return html.to_string();
    }
    let toks = html_tokens(html);
    let quoted = quoted_tokens(&toks, skip_removed);
    let mut out = String::with_capacity(html.len() + 32 * ids.len());
    let mut k = 0;
    for (t, q) in toks.iter().zip(quoted) {
        if q || !matches!(*t, "{" | "}" | "(" | ")" | "[" | "]") {
            out.push_str(t);
            continue;
        }
        match ids.get(k).filter(|i| !i.is_empty()) {
            Some(i) => out.push_str(&format!(
                r#"<b class="br" data-br="{}">{t}</b>"#,
                i.join(" ")
            )),
            None => out.push_str(t),
        }
        k += 1;
    }
    out
}

/// The ids of one line's brackets from one or two sides, for [`wrap`].
pub fn line_ids<'a>(sides: &[&'a [Option<String>]]) -> Vec<Vec<&'a str>> {
    let len = sides.iter().map(|s| s.len()).max().unwrap_or(0);
    (0..len)
        .map(|k| sides.iter().filter_map(|s| s.get(k)?.as_deref()).collect())
        .collect()
}

/// Shows a bracket's partner while the mouse is over it: both get the
/// `br-on` class, in the code block they are in.
pub fn install() {
    use wasm_bindgen::JsCast;
    let doc: web_sys::EventTarget = crate::dom::document().into();
    let on = |ev: &web_sys::Event| -> Option<web_sys::Element> {
        crate::dom::target_element(ev)?.closest("b.br").ok()?
    };
    let set = |br: &web_sys::Element, show: bool| {
        let Some(block) = br
            .closest(".src-code")
            .ok()
            .flatten()
            .or_else(|| br.closest("pre").ok().flatten())
        else {
            return;
        };
        let ids = br.get_attribute("data-br").unwrap_or_default();
        for id in ids.split(' ').filter(|i| !i.is_empty()) {
            let Ok(list) = block.query_selector_all(&format!(r#"b.br[data-br~="{id}"]"#)) else {
                continue;
            };
            for k in 0..list.length() {
                if let Some(el) = list
                    .item(k)
                    .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
                {
                    let _ = el.class_list().toggle_with_force("br-on", show);
                }
            }
        }
    };
    crate::dom::listen(&doc, "pointerover", move |ev| {
        if let Some(br) = on(&ev) {
            set(&br, true);
        }
    });
    crate::dom::listen(&doc, "pointerout", move |ev| {
        if let Some(br) = on(&ev) {
            set(&br, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines<'a>(html: &[&'a str], changed: &[bool]) -> Vec<Line<'a>> {
        html.iter()
            .zip(changed)
            .map(|(&html, &changed)| Line { html, changed })
            .collect()
    }

    #[test]
    fn pairs_with_a_changed_bracket_get_ids() {
        let html = [
            "match x {",
            "    A => {",
            r#"        f(<span class="str">"{"</span>)"#,
            "    }",
            "}",
        ];
        let pairs = pair(
            &lines(&html, &[false, true, false, true, false]),
            "o",
            false,
        );
        let ids = &pairs.ids;
        // The arm's braces are on changed lines; the `match` braces
        // aren't, the call's parentheses are on one line, and the `{` in
        // the string is no bracket.
        assert_eq!(ids[0], [None]);
        assert_eq!(ids[1], [Some("o0".to_string())]);
        assert_eq!(ids[2], [None, None]);
        assert_eq!(ids[3], [Some("o0".to_string())]);
        assert_eq!(ids[4], [None]);
        // The arm's lines changed as a whole, so its block has a rail.
        assert_eq!(
            pairs.rails,
            [Rail {
                first: 1,
                last: 3,
                indent: 4
            }]
        );
        // An unchanged line with the ids of both sides.
        let (old, new) = ([Some("o1".to_string())], [Some("n4".to_string())]);
        let both = line_ids(&[&old, &new]);
        assert_eq!(
            wrap("}", &both, false),
            r#"<b class="br" data-br="o1 n4">}</b>"#
        );
    }

    #[test]
    fn only_blocks_with_a_changed_brace_get_rails() {
        // Both lines changed, but only words on them: the block is kept.
        let kept = [
            r#"if <span class="wc">a</span> {"#,
            "    f();",
            r#"} <span class="wc">// x</span>"#,
        ];
        assert_eq!(
            pair(&lines(&kept, &[true, false, true]), "o", false).rails,
            []
        );
        // Kept braces, but the block is of another kind: an `if` that
        // became a `let … else`, each changed apart from its `}`, so that
        // the closing lines have only an added `;` marked or nothing.
        let old = [
            r#"<span class="kw"><span class="wc">if</span></span> x {"#,
            "    f();",
            "}",
        ];
        let new = [
            r#"<span class="kw"><span class="wc">let</span></span> <span class="wc">Some(</span>x<span class="wc">) = y</span> <span class="kw"><span class="wc">else</span></span> {"#,
            "    f();",
            r#"}<span class="wc">;</span>"#,
        ];
        let rail = [Rail {
            first: 0,
            last: 2,
            indent: 0,
        }];
        assert_eq!(
            pair(&lines(&old, &[true, false, true]), "o", false).rails,
            rail
        );
        assert_eq!(
            pair(&lines(&new, &[true, false, true]), "n", false).rails,
            rail
        );
        // A keyword that doesn't start a block, such as `mut`, keeps it.
        let mutable = [
            r#"<span class="kw">fn</span> f(&amp;<span class="kw"><span class="wc">mut</span></span> self) {"#,
            "    g();",
            r#"} <span class="wc">// x</span>"#,
        ];
        assert_eq!(
            pair(&lines(&mutable, &[true, false, true]), "o", false).rails,
            []
        );
        // A marked `{` whose `}` is on a changed line: removed with it.
        let removed = [r#"x => <span class="wc">{</span>"#, "    f()", "}"];
        assert_eq!(
            pair(&lines(&removed, &[true, true, true]), "o", false).rails,
            [Rail {
                first: 0,
                last: 2,
                indent: 0
            }]
        );
        let html = rails_html(
            3,
            &[(
                Rail {
                    first: 0,
                    last: 2,
                    indent: 4,
                },
                Side::Removed,
            )],
            |_, _| true,
        );
        // Only on the line inside the block, not beside its braces.
        assert_eq!(
            html,
            [
                "",
                r#"<span class="rail del first last" style="--rail-at: 4ch"></span>"#,
                "",
            ]
        );
        // A block with no line inside it has none.
        let html = rails_html(
            2,
            &[(
                Rail {
                    first: 0,
                    last: 1,
                    indent: 0,
                },
                Side::Added,
            )],
            |_, _| true,
        );
        assert_eq!(html, ["", ""]);
    }

    #[test]
    fn rails_inside_only_added_blocks_are_inner() {
        let rail = |first, last| Rail {
            first,
            last,
            indent: 0,
        };
        let html = rails_html(
            5,
            &[
                (rail(0, 4), Side::AddedOnly),
                (rail(1, 3), Side::AddedOnly),
                (rail(1, 3), Side::Added),
            ],
            |_, _| true,
        );
        assert_eq!(
            html[2],
            [
                r#"<span class="rail add only" style="--rail-at: 0ch"></span>"#,
                r#"<span class="rail add only inner first last" style="--rail-at: 0ch"></span>"#,
                r#"<span class="rail add first last" style="--rail-at: 0ch"></span>"#,
            ]
            .concat()
        );
    }

    #[test]
    fn inline_rails_skip_the_other_sides_lines_and_stand_apart_where_they_meet() {
        // Inline: a removed block (lines 0 to 4) and an added one (lines 1
        // to 6) at the same indentation, with the added block's first line
        // (1) among the removed block's lines and the removed block's last
        // line (4) among the added one's. Lines 2 and 3 are on both sides.
        let sides = [(true, false), (false, true), (true, true), (true, true)];
        let sides = [&sides[..], &[(true, false), (false, true), (false, true)]].concat();
        let rail = |first, last| Rail {
            first,
            last,
            indent: 4,
        };
        let html = rails_html(
            7,
            &[(rail(0, 4), Side::Removed), (rail(1, 6), Side::Added)],
            |k, side| {
                if side == Side::Removed {
                    sides[k].0
                } else {
                    sides[k].1
                }
            },
        );
        let span =
            |class: &str| format!(r#"<span class="rail {class}" style="--rail-at: 4ch"></span>"#);
        assert_eq!(
            html,
            [
                String::new(),
                String::new(),
                span("del beside first") + &span("add beside first"),
                span("del beside last") + &span("add beside"),
                String::new(),
                span("add beside last"),
                String::new(),
            ]
        );
        // Without a line in common, neither is beside the other.
        let html = rails_html(
            6,
            &[(rail(0, 2), Side::Removed), (rail(3, 5), Side::Added)],
            |_, _| true,
        );
        assert_eq!(html[1], span("del first last"));
        assert_eq!(html[4], span("add first last"));
    }

    #[test]
    fn removed_text_shown_inline_is_the_other_sides() {
        let html = r#"f(<span class="wc td">{</span>x)"#;
        assert_eq!(brackets(html, true), [('(', false), (')', false)]);
        // On the old side, it is marked as changed.
        assert_eq!(
            brackets(html, false),
            [('(', false), ('{', true), (')', false)]
        );
        let ids = [vec!["n0"], vec!["n1"]];
        assert_eq!(
            wrap(html, &ids, true),
            r#"f<b class="br" data-br="n0">(</b><span class="wc td">{</span>x<b class="br" data-br="n1">)</b>"#
        );
    }
}
