//! Signature diffs: old and new code with the changed tokens marked.

use super::{
    esc,
    highlight::{Links, code_html},
};
use crate::data::Data;
use model::{DiffSpan, PieceChange, Ref, SigDiff};
use std::collections::BTreeMap;

/// Splits code into identifiers, whitespace runs and single other
/// characters: the units a signature diff works on.
fn diff_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let same = |n: char| {
            (c.is_alphanumeric() || c == '_') && (n.is_alphanumeric() || n == '_')
                || c.is_whitespace() && n.is_whitespace()
        };
        match chars.peek() {
            Some(&(_, n)) if same(n) => {}
            _ => {
                let end = chars.peek().map_or(s.len(), |&(j, _)| j);
                out.push(&s[start..end]);
                start = end;
            }
        }
        let _ = i;
    }
    out
}

/// A signature as a token-level diff against its previous version: removed
/// parts struck through, added parts highlighted. Names in the new version
/// stay cross links, tagged `new` where they name an item the PR adds
/// (`of`: the item whose signature this is).
pub fn sig_diff_html(
    d: &Data,
    old: &str,
    new: &str,
    refs: &BTreeMap<String, Ref>,
    at: &[u32],
    of: &str,
) -> String {
    use similar::{Algorithm, DiffOp, capture_diff_slices};
    let (a, b) = (diff_tokens(old), diff_tokens(new));
    // Char offset in `new` of each token.
    let mut offsets = vec![0];
    for t in &b {
        offsets.push(offsets.last().unwrap() + t.chars().count());
    }
    let links = |index: usize| Links::Sig {
        refs,
        at,
        base: offsets[index],
        diff_of: Some(of),
    };
    let mut out = String::new();
    let mut g = 0;
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        g += 1;
        match op {
            DiffOp::Equal { new_index, len, .. } => out.push_str(&code_html(
                d,
                &b[new_index..new_index + len].concat(),
                links(new_index),
            )),
            DiffOp::Delete {
                old_index, old_len, ..
            } => out.push_str(&removed_html(
                d,
                &a[old_index..old_index + old_len].concat(),
                g,
            )),
            DiffOp::Insert {
                new_index, new_len, ..
            } => out.push_str(&added_html(
                d,
                &b[new_index..new_index + new_len].concat(),
                links(new_index),
                g,
            )),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                // One group: hovering either half highlights both.
                out.push_str(&removed_html(
                    d,
                    &a[old_index..old_index + old_len].concat(),
                    g,
                ));
                out.push_str(&added_html(
                    d,
                    &b[new_index..new_index + new_len].concat(),
                    links(new_index),
                    g,
                ));
            }
        }
    }
    out
}

fn added_html(d: &Data, text: &str, links: Links, g: u32) -> String {
    format!(
        r#"<ins class="sd" data-g="{g}">{}</ins>"#,
        code_html(d, text, links)
    )
}

/// Removed text is base code: what its names referred to is not known
/// here, so it gets no links.
fn removed_html(d: &Data, text: &str, g: u32) -> String {
    // Short punctuation is not struck out (see `short_punct`).
    let class = if super::short_punct(text) {
        "sd pt"
    } else {
        "sd"
    };
    format!(
        r#"<del class="{class}" data-g="{g}">{}</del>"#,
        code_html(d, text, Links::None)
    )
}

/// Renders diff spans; `cursor` is the char offset in the new signature.
fn spans_html(
    d: &Data,
    spans: &[DiffSpan],
    (refs, at, of): (&BTreeMap<String, Ref>, &[u32], &str),
    cursor: &mut usize,
) -> String {
    let mut out = String::new();
    let new_text = |text: &str, cursor: &mut usize| {
        let links = Links::Sig {
            refs,
            at,
            base: *cursor,
            diff_of: Some(of),
        };
        *cursor += text.chars().count();
        links
    };
    for span in spans {
        match span {
            DiffSpan::Same { text } => {
                let links = new_text(text, cursor);
                out.push_str(&code_html(d, text, links))
            }
            DiffSpan::Added { text, g } => {
                let links = new_text(text, cursor);
                out.push_str(&added_html(d, text, links, *g))
            }
            DiffSpan::Removed { text, g } => {
                // Indentation and line breaks around removed lines are not
                // marked (and not in the new text, so not counted).
                let (lead, core, trail) = model::split_whitespace(text);
                out.push_str(lead);
                if !core.is_empty() {
                    out.push_str(&removed_html(d, core, *g));
                }
                out.push_str(trail);
            }
            DiffSpan::Wrap {
                before,
                inner,
                after,
                unwrap,
                g,
            } => {
                // One box around the whole wrapper, the unchanged inner type
                // inside it uncoloured. A removed wrapper is base text.
                let (class, edge) = if *unwrap {
                    ("wrap unwrap", "del")
                } else {
                    ("wrap", "ins")
                };
                let before_html = if *unwrap {
                    code_html(d, before, Links::None)
                } else {
                    let links = new_text(before, cursor);
                    code_html(d, before, links)
                };
                let inner_html = spans_html(d, inner, (refs, at, of), cursor);
                let after_html = if *unwrap {
                    code_html(d, after, Links::None)
                } else {
                    let links = new_text(after, cursor);
                    code_html(d, after, links)
                };
                out.push_str(&format!(
                    r#"<span class="{class}" data-g="{g}" title="{}"><{edge} class="edge">{before_html}</{edge}>{inner_html}<{edge} class="edge">{after_html}</{edge}></span>"#,
                    if *unwrap { "wrapper removed" } else { "wrapper added" },
                ));
            }
        }
    }
    out
}

/// Text of a diff note: backticks become code.
pub fn note_html(text: &str) -> String {
    let mut out = String::new();
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            out.push_str(&format!("<code>{}</code>", esc(part)));
        } else {
            out.push_str(&esc(part));
        }
    }
    out
}

/// A structured signature diff: the signature and one note per change. Hovering a change
/// or a note highlights everything that belongs to it. Names of items the
/// PR adds are tagged `new` (`of`: the item whose signature this is).
pub fn structured_diff_html(
    d: &Data,
    diff: &SigDiff,
    refs: &BTreeMap<String, Ref>,
    at: &[u32],
    of: &str,
) -> String {
    let code = spans_html(d, &diff.spans, (refs, at, of), &mut 0);
    // No gutter: added parts are highlighted, removed ones struck out.
    let sig = format!(r#"<pre class="sig sig-diff">{code}</pre>"#);
    let notes: String = diff
        .notes
        .iter()
        .map(|n| {
            let groups = n
                .groups
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let docs = match (n.change, n.old_docs.as_deref(), n.docs.as_deref()) {
                // A replaced member: how its docs changed.
                (Some(PieceChange::Replaced), Some(old), new) if Some(old) != new => {
                    let html = super::docs_diff::marked_html(super::docs_diff::docs_diff_segs(
                        d,
                        old,
                        new.unwrap_or_default(),
                        &BTreeMap::new(),
                        d.runs_doctests(of),
                    ));
                    format!(r#"<div class="docs note-docs note-docs-diff">{html}</div>"#)
                }
                (_, _, Some(docs)) => member_docs_html(d, docs, d.runs_doctests(of)),
                _ => String::new(),
            };
            let users = field_users_html(d, of, n);
            format!(
                r#"<li data-gs="{groups}"{}{}>{}{users}{docs}</li>"#,
                n.change.map_or(String::new(), |c| format!(
                    r#" class="nc-{}""#,
                    change_name(c)
                )),
                // The full paths of a name's targets, without backticks.
                n.full.as_ref().map_or(String::new(), |f| format!(
                    r#" title="{}""#,
                    esc(&f.replace('`', ""))
                )),
                match &n.replaced {
                    // `old` → `new` as one diff: shorter than both in full.
                    Some(r) => {
                        let diff = format!(
                            r#"<code class="sig-diff note-tdiff">{}</code>"#,
                            sig_diff_html(d, &r.old, &r.new, &BTreeMap::new(), &[], "")
                        );
                        match n.change {
                            Some(PieceChange::Replaced) => format!(
                                r#"{}{} <span class="nc-word">replaced</span>: {diff}"#,
                                change_sign_html(PieceChange::Replaced),
                                note_html(&r.subject),
                            ),
                            _ => format!("{}: {diff}", note_html(&r.subject)),
                        }
                    }
                    None => change_note_html(&n.text, n.change),
                },
            )
        })
        .collect();
    format!(r#"<div class="sig-block">{sig}<ul class="sig-notes">{notes}</ul></div>"#)
}

/// Under the note about a field the PR adds or changes in struct `of`:
/// the items whose source accesses the field, linked (on the canvas, a
/// click opens the item's card next to the struct's). A field whose
/// accesses rust-analyzer looked up without finding any says so.
fn field_users_html(d: &Data, of: &str, n: &model::DiffNote) -> String {
    /// Names shown before the rest is folded.
    const SHOWN: usize = 8;
    let (Some(field), Some(ty)) = (n.member.as_deref(), d.item(of)) else {
        return String::new();
    };
    if ty.info.kind != model::Kind::Struct || n.change == Some(PieceChange::Removed) {
        return String::new();
    }
    let users = d.field_users(of, field);
    if users.is_empty() {
        return if ty.info.searched_fields.iter().any(|f| f == field) {
            r#"<div class="field-users none">not used anywhere in the analyzed crates</div>"#
                .to_string()
        } else {
            String::new()
        };
    }
    let link = |id: &String| {
        let Some(it) = d.item(id) else {
            return esc(id);
        };
        // A method of the struct's own impl by its name alone.
        let own = it
            .info
            .parent
            .as_deref()
            .and_then(|p| d.item(p))
            .is_some_and(|p| {
                p.info.id == of
                    || p.info.kind == model::Kind::Impl
                        && p.info.self_ty.as_deref() == Some(of)
                        && p.info.trait_ref.is_none()
            });
        let name = if own {
            it.info.name.clone()
        } else {
            d.display_name(it)
        };
        let r = Ref {
            id: Some(id.clone()),
            path: id.clone(),
            member: None,
        };
        super::highlight::ref_html(d, &name, &r, "")
    };
    let names: Vec<String> = users.iter().map(link).collect();
    let (shown, rest) = names.split_at(names.len().min(SHOWN));
    let more = if rest.is_empty() {
        String::new()
    } else {
        format!(
            r#" <details class="fu-more"><summary>and {} more</summary>{}</details>"#,
            rest.len(),
            rest.join(", ")
        )
    };
    format!(
        r#"<div class="field-users" title="Where the source accesses this field, constructs the struct with it or matches it in a pattern"><span class="dim">used by</span> {}{more}</div>"#,
        shown.join(", ")
    )
}

fn change_name(c: PieceChange) -> &'static str {
    match c {
        PieceChange::Added => "added",
        PieceChange::Removed => "removed",
        PieceChange::Replaced => "replaced",
    }
}

/// The `+`, `−` or `±` in front of a note about an added, removed or
/// replaced piece.
fn change_sign_html(c: PieceChange) -> String {
    let sign = match c {
        PieceChange::Added => "+",
        PieceChange::Removed => "−",
        PieceChange::Replaced => "±",
    };
    format!(
        r#"<span class="nc-sign" title="{}">{sign}</span>"#,
        change_name(c)
    )
}

/// The text of a note about an added, removed or replaced piece: a `+`,
/// `−` or `±` in front, as in a diff's gutter, and the word that says what
/// happened in the same color.
fn change_note_html(text: &str, change: Option<PieceChange>) -> String {
    let Some(c) = change else {
        return note_html(text);
    };
    let word = match c {
        PieceChange::Added => " added",
        PieceChange::Removed => " removed",
        PieceChange::Replaced => " replaced by ",
    };
    let sign = change_sign_html(c);
    match text.rfind(word) {
        Some(i) => format!(
            r#"{sign}{}<span class="nc-word">{}</span>{}"#,
            note_html(&text[..i]),
            esc(word),
            note_html(&text[i + word.len()..])
        ),
        None => format!("{sign}{}", note_html(text)),
    }
}

/// A field's or variant's doc comment under its note, in full unless it is
/// long.
fn member_docs_html(d: &Data, docs: &str, runs_doctests: bool) -> String {
    let html = crate::code::docs_html(d, docs, &BTreeMap::new(), runs_doctests);
    if crate::code::is_long_docs(docs) {
        format!(
            r#"<div class="docs note-docs folded">{html}</div><details class="note-unfold"><summary></summary></details>"#
        )
    } else {
        format!(r#"<div class="docs note-docs">{html}</div>"#)
    }
}
