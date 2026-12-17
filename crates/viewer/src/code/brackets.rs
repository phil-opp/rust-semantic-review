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
//! kind of block it is, as an `if` that became a `let … else`), or with a
//! marked `{` and its `}` on an unchanged line, also gets a rail: a bracket at the left of its lines, at the indentation of its
//! first line, so that it can be seen which lines it held without looking
//! for its `}`.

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
    // Open brackets: the bracket, whether it changed, whether it is marked
    // itself (not only on a line that changed as a whole), its line and
    // its place on the line.
    let mut open: Vec<(char, bool, bool, usize, usize)> = Vec::new();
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
                    open.push((c, changed(marked), line.changed && marked, l, i));
                    continue;
                }
            };
            // A stray closing bracket closes nothing.
            if let Some(&(o, o_changed, o_marked, ol, oi)) = open.last()
                && o == opener
            {
                open.pop();
                if ol != l && (lines[ol].changed || line.changed) {
                    let id = format!("{prefix}{next}");
                    next += 1;
                    ids[ol][oi] = Some(id.clone());
                    ids[l][i] = Some(id);
                }
                // A `}` on an unchanged line counts too when its `{` is
                // marked: the line diff kept it for its text, but it
                // closes another block now, as the `}` of a `match` that
                // became an `if let`. A `{` on a line that only changed
                // as a whole doesn't say that: `if a {` that became
                // `if a && b {` can have no marks.
                let closes = if line.changed {
                    o_changed || changed(marked)
                } else {
                    o_marked
                };
                if ol != l && c == '}' && lines[ol].changed && closes {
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
/// `only_on` says of a line shown that it holds only a removed line
/// (`Some(true)`) or only an added one (`Some(false)`): beside the lines
/// of the other side, as the added lines shown between the removed lines
/// they replaced (see `code::paired_rows`), a rail is drawn dotted
/// (`across`), so that the block stays one piece without seeming to hold
/// the other side's code; `only_on` also gives that line's indentation,
/// and a line that starts left of the rail gets no piece of it, which
/// would run through its code.
pub fn rails_html(
    len: usize,
    rails: &[(Rail, Side)],
    only_on: impl Fn(usize) -> Option<(bool, usize)>,
) -> Vec<String> {
    let mut out = vec![String::new(); len];
    for &(r, side) in rails {
        let removed = side == Side::Removed;
        let inner = side == Side::AddedOnly
            && rails.iter().any(|&(o, s)| {
                s == Side::AddedOnly && o != r && o.first <= r.first && r.last <= o.last
            });
        for (k, line) in out.iter_mut().enumerate().take(r.last + 1).skip(r.first) {
            let across = match only_on(k) {
                Some((side, indent)) if side != removed => {
                    if indent < r.indent {
                        continue;
                    }
                    true
                }
                _ => false,
            };
            line.push_str(&format!(
                r#"<span class="rail {}{}{}{}{}" style="--rail-at: {}ch"></span>"#,
                match side {
                    Side::Removed => "del",
                    Side::Added => "add",
                    Side::AddedOnly => "add only",
                },
                if inner { " inner" } else { "" },
                if k == r.first { " first" } else { "" },
                if k == r.last { " last" } else { "" },
                if across { " across" } else { "" },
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
        // A marked `{` whose `}` is on an unchanged line: the `}` of a
        // `match` that became an `if let` is kept by the line diff, but
        // the block is new.
        let if_let = [
            r#"<span class="kw"><span class="wc">if let</span></span> A = x <span class="wc">{</span>"#,
            "    f();",
            "}",
        ];
        assert_eq!(
            pair(&lines(&if_let, &[true, false, false]), "n", true).rails,
            [Rail {
                first: 0,
                last: 2,
                indent: 0
            }]
        );
        // The same with the `{` kept: only the condition changed, or the
        // line changed as a whole without marks.
        let cond = [r#"if <span class="wc">b</span> {"#, "    f();", "}"];
        assert_eq!(
            pair(&lines(&cond, &[true, false, false]), "n", true).rails,
            []
        );
        let whole = ["if a {", "    f();", "}"];
        assert_eq!(
            pair(&lines(&whole, &[true, false, false]), "o", false).rails,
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
            |_| None,
        );
        assert_eq!(
            html[0],
            r#"<span class="rail del first" style="--rail-at: 4ch"></span>"#
        );
        assert_eq!(
            html[2],
            r#"<span class="rail del last" style="--rail-at: 4ch"></span>"#
        );
    }

    #[test]
    fn rails_are_dotted_beside_the_lines_of_the_other_side() {
        let rail = |first, last| Rail {
            first,
            last,
            indent: 0,
        };
        // A removed block from line 0 to 3 with an added line at 1, and
        // an added block from 1 to 4 with a removed line at 2, where line 3
        // is on both sides.
        let only = [
            Some((true, 0)),
            Some((false, 0)),
            Some((true, 0)),
            None,
            Some((false, 0)),
        ];
        let html = rails_html(
            5,
            &[(rail(0, 3), Side::Removed), (rail(1, 4), Side::Added)],
            |k| only[k],
        );
        let del = |c: &str| format!(r#"<span class="rail del{c}" style="--rail-at: 0ch"></span>"#);
        let add = |c: &str| format!(r#"<span class="rail add{c}" style="--rail-at: 0ch"></span>"#);
        assert_eq!(html[0], del(" first"));
        assert_eq!(html[1], del(" across") + &add(" first"));
        assert_eq!(html[2], del("") + &add(" across"));
        assert_eq!(html[3], del(" last") + &add(""));
        assert_eq!(html[4], add(" last"));
        // A line of the other side that starts left of the rail gets none.
        let html = rails_html(3, &[(rail(0, 2), Side::Removed)], |k| {
            (k == 1).then_some((false, 0))
        });
        let indented = Rail {
            indent: 4,
            ..rail(0, 2)
        };
        let html4 = rails_html(3, &[(indented, Side::Removed)], |k| {
            (k == 1).then_some((false, 0))
        });
        assert_eq!(html[1], del(" across"));
        assert_eq!(html4[1], "");
    }

    #[test]
    fn rails_inside_only_added_blocks_are_inner() {
        let rail = |first, last| Rail {
            first,
            last,
            indent: 0,
        };
        let html = rails_html(
            4,
            &[
                (rail(0, 3), Side::AddedOnly),
                (rail(1, 2), Side::AddedOnly),
                (rail(1, 2), Side::Added),
            ],
            |_| None,
        );
        assert_eq!(
            html[1],
            [
                r#"<span class="rail add only" style="--rail-at: 0ch"></span>"#,
                r#"<span class="rail add only inner first" style="--rail-at: 0ch"></span>"#,
                r#"<span class="rail add first" style="--rail-at: 0ch"></span>"#,
            ]
            .concat()
        );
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
