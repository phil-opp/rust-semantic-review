//! Brackets of a diff's code that open and close each other, so that
//! hovering one shows the other: a removed `{` and the `}` that closed it
//! can be many lines apart.
//!
//! Each side of a diff is paired on its own, as its code reads. A pair
//! on two lines gets an id if one of its brackets is on a changed line,
//! and both of its
//! brackets are wrapped in `<b class="br" data-br="…">` with that id. An
//! unchanged line belongs to both sides, so a bracket on it can close a
//! removed block and an added one: it then has the ids of both.

use super::docs_diff::{html_tokens, is_text, quoted_tokens};

/// A line of one side of a diff for [`pair`]: its highlighted HTML and
/// whether it changed.
pub struct Line<'a> {
    pub html: &'a str,
    pub changed: bool,
}

/// For each line of a side, the id of the pair of each of its brackets
/// (outside strings and comments, in order), if it has one. Ids are
/// `prefix` and a number. Brackets inside inline removed text (`td`, see
/// [`super::mark_spans`]) are left out where `skip_removed`: they are the
/// other side's.
pub fn pair(lines: &[Line], prefix: &str, skip_removed: bool) -> Vec<Vec<Option<String>>> {
    let mut out: Vec<Vec<Option<String>>> = Vec::with_capacity(lines.len());
    // Open brackets: the bracket, its line and its place on the line.
    let mut open: Vec<(char, usize, usize)> = Vec::new();
    let mut next = 0;
    for (l, line) in lines.iter().enumerate() {
        let brackets = brackets(line.html, skip_removed);
        out.push(vec![None; brackets.len()]);
        for (i, c) in brackets.into_iter().enumerate() {
            let opener = match c {
                '}' => '{',
                ')' => '(',
                ']' => '[',
                _ => {
                    open.push((c, l, i));
                    continue;
                }
            };
            // A stray closing bracket closes nothing.
            if let Some(&(o, ol, oi)) = open.last()
                && o == opener
            {
                open.pop();
                if ol != l && (lines[ol].changed || line.changed) {
                    let id = format!("{prefix}{next}");
                    next += 1;
                    out[ol][oi] = Some(id.clone());
                    out[l][i] = Some(id);
                }
            }
        }
    }
    out
}

/// The brackets of a line of highlighted code, outside strings, comments
/// and attributes, and inline removed text where `skip_removed`.
fn brackets(html: &str, skip_removed: bool) -> Vec<char> {
    let toks = html_tokens(html);
    let quoted = quoted_tokens(&toks, skip_removed);
    toks.iter()
        .zip(quoted)
        .filter(|(t, q)| !q && is_text(t))
        .filter_map(|(t, _)| match *t {
            "{" | "}" | "(" | ")" | "[" | "]" => t.chars().next(),
            _ => None,
        })
        .collect()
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
        let ids = pair(
            &lines(&html, &[false, true, false, true, false]),
            "o",
            false,
        );
        // The arm's braces are on changed lines; the `match` braces
        // aren't, the call's parentheses are on one line, and the `{` in
        // the string is no bracket.
        assert_eq!(ids[0], [None]);
        assert_eq!(ids[1], [Some("o0".to_string())]);
        assert_eq!(ids[2], [None, None]);
        assert_eq!(ids[3], [Some("o0".to_string())]);
        assert_eq!(ids[4], [None]);
        // An unchanged line with the ids of both sides.
        let (old, new) = ([Some("o1".to_string())], [Some("n4".to_string())]);
        let both = line_ids(&[&old, &new]);
        assert_eq!(
            wrap("}", &both, false),
            r#"<b class="br" data-br="o1 n4">}</b>"#
        );
    }

    #[test]
    fn removed_text_shown_inline_is_the_other_sides() {
        let html = r#"f(<span class="wc td">{</span>x)"#;
        assert_eq!(brackets(html, true), ['(', ')']);
        assert_eq!(brackets(html, false), ['(', '{', ')']);
        let ids = [vec!["n0"], vec!["n1"]];
        assert_eq!(
            wrap(html, &ids, true),
            r#"f<b class="br" data-br="n0">(</b><span class="wc td">{</span>x<b class="br" data-br="n1">)</b>"#
        );
    }
}
