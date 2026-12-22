//! Signature diffs aligned on syntax instead of text.
//!
//! The old and new signature texts (as rendered by the analysis) are parsed
//! again with `syn`. Parameters, generic parameters, where-clauses, fields
//! and variants are matched by name; matched pieces whose text differs are
//! compared as type trees, so that `f64` → `Result<f64, Error>` becomes one
//! wrap instead of two unrelated insertions. Text between the pieces (and
//! comments such as `/* private fields */`) is taken from the new
//! signature as is, using the byte ranges of the parsed nodes.

use model::{DiffNote, DiffSpan, Kind, NoteReplace, PieceChange, Ref, SigDiff};
use proc_macro2::Span;
use std::collections::BTreeMap;
use std::ops::Range;
use syn::spanned::Spanned;

/// Diffs two signatures of the same kind. `None` if they can't be parsed
/// (then the viewer falls back to a token diff).
pub fn diff(
    kind: Kind,
    old: &str,
    new: &str,
    (old_refs, new_refs): (&BTreeMap<String, Ref>, &BTreeMap<String, Ref>),
) -> Option<SigDiff> {
    let mut cx = Cx {
        next_g: 0,
        notes: Vec::new(),
        old_refs,
        new_refs,
        retargets: Vec::new(),
        member: None,
        variant: None,
    };
    let (po, pn) = (Parsed::new(kind, old)?, Parsed::new(kind, new)?);
    let (old_sections, new_sections) = (po.sections()?, pn.sections()?);
    if old_sections.len() != new_sections.len() {
        return None;
    }
    let mut edits: Vec<Edit> = Vec::new();
    for (o, n) in old_sections.iter().zip(&new_sections) {
        cx.section(old, new, o, n, &mut edits);
    }
    edits.sort_by_key(|e| (e.range.start, e.range.end > e.range.start));
    let mut spans = Vec::new();
    let mut cursor = 0;
    for e in edits {
        if e.range.start > cursor {
            spans.push(same(&new[cursor..e.range.start]));
        }
        spans.extend(e.spans);
        cursor = cursor.max(e.range.end);
    }
    if cursor < new.len() {
        spans.push(same(&new[cursor..]));
    }
    let spans = merge_same(spans);
    // The texts differ but nothing was marked: this diff can't show the
    // change, so the caller falls back to a token diff.
    if old != new && spans.iter().all(|s| matches!(s, DiffSpan::Same { .. })) {
        return None;
    }
    Some(SigDiff {
        spans,
        notes: cx.notes,
    })
}

/// A signature parsed for diffing.
enum Parsed {
    /// A function with ` {}` appended, so that it parses as an item.
    Fn(syn::ItemFn, String),
    Data(syn::Item, String),
}

impl Parsed {
    fn new(kind: Kind, text: &str) -> Option<Parsed> {
        match kind {
            Kind::Fn | Kind::Method | Kind::TraitMethod => {
                let (f, source) = parse_fn(text)?;
                Some(Parsed::Fn(f, source))
            }
            Kind::Struct | Kind::Enum | Kind::Union => {
                Some(Parsed::Data(syn::parse_str(text).ok()?, text.to_string()))
            }
            _ => None,
        }
    }

    fn sections(&self) -> Option<Vec<Section<'_>>> {
        match self {
            Parsed::Fn(f, source) => Some(fn_sections(f, source)),
            Parsed::Data(item, text) => data_sections(item, text),
        }
    }
}

/// Replacement of a range of the new text (empty for insertions of
/// removed text).
struct Edit {
    range: Range<usize>,
    spans: Vec<DiffSpan>,
}

/// A matchable part of a signature.
struct Piece<'a> {
    key: String,
    range: Range<usize>,
    /// The piece's type, if it has one (parameters, fields, return type).
    ty: Option<&'a syn::Type>,
    /// A variant's fields, diffed one by one when only they changed.
    fields: Option<&'a syn::Fields>,
}

/// A list of pieces: e.g. the parameters of a function.
struct Section<'a> {
    /// Singular name used in notes, e.g. "parameter".
    label: &'static str,
    pieces: Vec<Piece<'a>>,
    /// Where the section's text starts (also for an empty section) and ends.
    /// A section that exists on one side only is added or removed whole.
    anchor: usize,
    end: usize,
    /// Separator between pieces; empty for line-based sections.
    sep: &'static str,
    /// Prefix kept in notes, e.g. `-> ` of a return type, stripped.
    strip: &'static str,
}

fn range_of(span: Span) -> Range<usize> {
    span.byte_range()
}

fn parse_fn(text: &str) -> Option<(syn::ItemFn, String)> {
    let trimmed = text.trim_end();
    let body_less = trimmed
        .strip_suffix("{ ... }")
        .or_else(|| trimmed.strip_suffix(';'))
        .unwrap_or(trimmed)
        .trim_end();
    let source = format!("{body_less} {{}}");
    let f = syn::parse_str::<syn::ItemFn>(&source).ok()?;
    Some((f, source))
}

fn fn_sections<'a>(f: &'a syn::ItemFn, text: &str) -> Vec<Section<'a>> {
    let sig = &f.sig;
    let ident_end = range_of(sig.ident.span()).end;
    let paren = sig.paren_token.span;
    let params_start = range_of(paren.open()).end;
    let params_end = range_of(paren.close()).start;
    let after_params = range_of(paren.close()).end;
    let head = Section {
        label: "signature",
        pieces: vec![Piece {
            key: "head".into(),
            range: 0..ident_end,
            ty: None,
            fields: None,
        }],
        anchor: 0,
        end: ident_end,
        sep: "",
        strip: "",
    };
    let generics_end = sig
        .generics
        .gt_token
        .map_or(ident_end, |gt| range_of(gt.span).end);
    let generics = Section {
        label: "generic parameter",
        pieces: sig
            .generics
            .params
            .iter()
            .map(|p| Piece {
                key: match p {
                    syn::GenericParam::Lifetime(l) => l.lifetime.to_string(),
                    syn::GenericParam::Type(t) => t.ident.to_string(),
                    syn::GenericParam::Const(c) => c.ident.to_string(),
                },
                range: range_of(p.span()),
                ty: None,
                fields: None,
            })
            .collect(),
        anchor: ident_end,
        end: generics_end,
        sep: ", ",
        strip: "",
    };
    let params = Section {
        label: "parameter",
        pieces: sig
            .inputs
            .iter()
            .map(|arg| match arg {
                syn::FnArg::Receiver(r) => Piece {
                    key: "self".into(),
                    range: range_of(r.span()),
                    ty: None,
                    fields: None,
                },
                syn::FnArg::Typed(pt) => Piece {
                    // The binding, without `mut`: that is not part of the
                    // interface.
                    key: text[range_of(pt.pat.span())]
                        .trim_start_matches("mut ")
                        .to_string(),
                    range: range_of(pt.span()),
                    ty: Some(&pt.ty),
                    fields: None,
                },
            })
            .collect(),
        anchor: params_start,
        end: params_end,
        sep: ", ",
        strip: "",
    };
    let (ret_pieces, ret_end) = match &sig.output {
        syn::ReturnType::Default => (Vec::new(), after_params),
        syn::ReturnType::Type(arrow, ty) => {
            let r = range_of(arrow.span().join(ty.span()).unwrap_or(ty.span()));
            let end = r.end;
            (
                vec![Piece {
                    key: "return type".into(),
                    range: r,
                    ty: Some(ty),
                    fields: None,
                }],
                end,
            )
        }
    };
    let ret = Section {
        label: "return type",
        pieces: ret_pieces,
        anchor: after_params,
        end: ret_end,
        sep: "",
        strip: "-> ",
    };
    let (where_pieces, where_end) = match &sig.generics.where_clause {
        None => (Vec::new(), ret_end),
        Some(w) => (
            w.predicates
                .iter()
                .map(|p| Piece {
                    key: match p {
                        syn::WherePredicate::Type(t) => {
                            text[range_of(t.bounded_ty.span())].to_string()
                        }
                        syn::WherePredicate::Lifetime(l) => l.lifetime.to_string(),
                        _ => text[range_of(p.span())].to_string(),
                    },
                    range: range_of(p.span()),
                    ty: None,
                    fields: None,
                })
                .collect(),
            range_of(w.span()).end,
        ),
    };
    let where_ = Section {
        label: "where-clause",
        pieces: where_pieces,
        anchor: ret_end,
        end: where_end,
        sep: ", ",
        strip: "",
    };
    vec![head, generics, params, ret, where_]
}

/// The whole line(s) a range is on, including the line break.
fn line_range(text: &str, r: Range<usize>) -> Range<usize> {
    let start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text[r.end..]
        .find('\n')
        .map_or(text.len(), |i| r.end + i + 1);
    start..end
}

fn data_sections<'a>(item: &'a syn::Item, text: &str) -> Option<Vec<Section<'a>>> {
    let (fields, variants): (
        Option<&syn::Fields>,
        Option<&syn::punctuated::Punctuated<syn::Variant, syn::Token![,]>>,
    ) = match item {
        syn::Item::Struct(s) => (Some(&s.fields), None),
        syn::Item::Enum(e) => (None, Some(&e.variants)),
        syn::Item::Union(_) => (None, None),
        _ => return None,
    };
    let named_fields = |named: &'a syn::FieldsNamed| -> (Vec<Piece<'a>>, usize, usize) {
        let pieces = named
            .named
            .iter()
            .map(|f| Piece {
                key: f.ident.as_ref().map(|i| i.to_string()).unwrap_or_default(),
                range: line_range(text, range_of(f.span())),
                ty: Some(&f.ty),
                fields: None,
            })
            .collect();
        let open = range_of(named.brace_token.span.open()).end;
        let close = range_of(named.brace_token.span.close()).start;
        (pieces, open, close)
    };
    let (body_start, section) = match (item, fields, variants) {
        (syn::Item::Union(u), _, _) => {
            let (pieces, open, close) = named_fields(&u.fields);
            (open - 1, line_section("field", pieces, text, open, close))
        }
        (_, Some(syn::Fields::Named(named)), _) => {
            let (pieces, open, close) = named_fields(named);
            (open - 1, line_section("field", pieces, text, open, close))
        }
        (_, Some(syn::Fields::Unnamed(unnamed)), _) => {
            let open = range_of(unnamed.paren_token.span.open()).end;
            let close = range_of(unnamed.paren_token.span.close()).start;
            let pieces = unnamed
                .unnamed
                .iter()
                .enumerate()
                .map(|(i, f)| Piece {
                    key: i.to_string(),
                    range: range_of(f.span()),
                    ty: Some(&f.ty),
                    fields: None,
                })
                .collect();
            (
                open - 1,
                Section {
                    label: "field",
                    pieces,
                    anchor: open,
                    end: close,
                    sep: ", ",
                    strip: "",
                },
            )
        }
        (_, Some(syn::Fields::Unit), _) => {
            let end = text.trim_end().trim_end_matches(';').len();
            (
                end,
                Section {
                    label: "field",
                    pieces: Vec::new(),
                    anchor: end,
                    end,
                    sep: ", ",
                    strip: "",
                },
            )
        }
        (syn::Item::Enum(e), _, Some(variants)) => {
            let open = range_of(e.brace_token.span.open()).end;
            let close = range_of(e.brace_token.span.close()).start;
            let pieces = variants
                .iter()
                .map(|v| Piece {
                    key: v.ident.to_string(),
                    range: line_range(text, range_of(v.span())),
                    ty: None,
                    fields: Some(&v.fields),
                })
                .collect();
            (open - 1, line_section("variant", pieces, text, open, close))
        }
        _ => return None,
    };
    let head = Section {
        label: "definition",
        pieces: vec![Piece {
            key: "head".into(),
            range: 0..body_start,
            ty: None,
            fields: None,
        }],
        anchor: 0,
        end: body_start,
        sep: "",
        strip: "",
    };
    Some(vec![head, section])
}

/// The fields of a variant, as a section of their own.
fn fields_section<'a>(text: &str, fields: &'a syn::Fields) -> Option<Section<'a>> {
    let (open, close) = match fields {
        syn::Fields::Named(f) => (f.brace_token.span.open(), f.brace_token.span.close()),
        syn::Fields::Unnamed(f) => (f.paren_token.span.open(), f.paren_token.span.close()),
        syn::Fields::Unit => return None,
    };
    let (open, close) = (range_of(open).end, range_of(close).start);
    let multi_line = text[open..close].contains('\n');
    let pieces = fields
        .iter()
        .enumerate()
        .map(|(i, f)| Piece {
            key: f.ident.as_ref().map_or(i.to_string(), |n| n.to_string()),
            range: if multi_line {
                line_range(text, range_of(f.span()))
            } else {
                range_of(f.span())
            },
            ty: Some(&f.ty),
            fields: None,
        })
        .collect();
    Some(line_section("field", pieces, text, open, close))
}

/// The field sections of two versions of a variant, if they can be diffed
/// on their own: the fields are of the same kind (named or tuple) and the
/// text around them is the same.
fn variant_fields<'a>(
    old: &str,
    new: &str,
    op: &Piece<'a>,
    np: &Piece<'a>,
) -> Option<(Section<'a>, Section<'a>)> {
    let (ofs, nfs) = (op.fields?, np.fields?);
    if std::mem::discriminant(ofs) != std::mem::discriminant(nfs) {
        return None;
    }
    let (o, n) = (fields_section(old, ofs)?, fields_section(new, nfs)?);
    // The delimiters stay outside the compared text: `{`/`(` and `}`/`)`.
    let same_around = old[op.range.start..o.anchor] == new[np.range.start..n.anchor]
        && old[o.end..op.range.end] == new[n.end..np.range.end];
    same_around.then_some((o, n))
}

/// A section of one piece per line (fields or variants of a multi-line
/// definition). Single-line definitions keep inline pieces.
fn line_section<'a>(
    label: &'static str,
    mut pieces: Vec<Piece<'a>>,
    text: &str,
    open: usize,
    close: usize,
) -> Section<'a> {
    let multi_line = text[open..close].contains('\n');
    if !multi_line {
        // `{ a: u8, b: u8 }` on one line: the pieces are not whole lines.
        for p in &mut pieces {
            let r = p.range.clone();
            let trimmed = text[r.clone()].trim();
            let start = r.start + text[r.clone()].find(trimmed).unwrap_or(0);
            p.range = start..start + trimmed.trim_end_matches(',').len();
        }
    }
    Section {
        label,
        pieces,
        anchor: open,
        end: close,
        sep: if multi_line { "" } else { ", " },
        strip: "",
    }
}

struct Cx<'r> {
    next_g: u32,
    notes: Vec<DiffNote>,
    /// What the names in each signature refer to: equal text is only
    /// unchanged if every name in it still refers to the same item.
    old_refs: &'r BTreeMap<String, Ref>,
    new_refs: &'r BTreeMap<String, Ref>,
    /// Descriptions of names found to refer to other items, for the note of
    /// the piece being diffed.
    retargets: Vec<RetargetNote>,
    /// The field or variant the notes being made are about.
    member: Option<String>,
    /// The variant whose fields are being diffed, if any.
    variant: Option<String>,
}

/// The note that a name refers to another item.
struct RetargetNote {
    name: String,
    /// Without the path segments that both targets share.
    text: String,
    /// With the full paths, if `text` leaves some out.
    full: Option<String>,
}

/// How a type changed, for notes.
enum TypeChange {
    Same,
    Wrapped(String),
    Unwrapped(String),
    Changed,
}

impl Cx<'_> {
    /// Names in two equal texts that refer to different items.
    fn retargeted(&self, old: &str, new: &str) -> Vec<RetargetNote> {
        let mut out: Vec<RetargetNote> = Vec::new();
        for name in path_tokens(new) {
            if !path_tokens(old).contains(&name) {
                continue;
            }
            let o = self.old_refs.get(name).map(|r| r.path.as_str());
            let n = self.new_refs.get(name).map(|r| r.path.as_str());
            if o == n || out.iter().any(|d| d.name == name) {
                continue;
            }
            let text = |o: Option<&str>, n: Option<&str>| {
                let was = o.map_or("was not resolved".to_string(), |p| format!("was `{p}`"));
                let now = n.map_or("is not resolved now".to_string(), |p| {
                    format!("now refers to `{p}`")
                });
                format!("`{name}` {now} ({was})")
            };
            let (short_o, short_n) = match (o, n) {
                (Some(o), Some(n)) => {
                    let (o, n) = model::without_shared_segments(o, n);
                    (Some(o), Some(n))
                }
                _ => (o, n),
            };
            out.push(RetargetNote {
                name: name.to_string(),
                text: text(short_o, short_n),
                full: (short_o != o).then(|| text(o, n)),
            });
        }
        out
    }

    fn g(&mut self) -> u32 {
        self.next_g += 1;
        self.next_g
    }

    fn note(&mut self, text: String, groups: Vec<u32>) {
        let text = match &self.variant {
            Some(v) => format!("variant `{v}`: {text}"),
            None => text,
        };
        self.notes.push(DiffNote {
            text,
            groups,
            member: self.member.clone(),
            full: None,
            docs: None,
            change: None,
            old_member: None,
            old_docs: None,
            replaced: None,
        });
    }

    /// A note that a name in `what` refers to another item.
    fn retarget_note(&mut self, what: &str, r: RetargetNote, groups: Vec<u32>) {
        self.note(format!("{what}: {}", r.text), groups);
        if let Some(n) = self.notes.last_mut() {
            n.full = r.full;
        }
    }

    /// A note about a piece that was added or removed.
    fn change_note(&mut self, text: String, groups: Vec<u32>, change: PieceChange) {
        self.note(text, groups);
        if let Some(n) = self.notes.last_mut() {
            n.change = Some(change);
        }
    }

    fn section(&mut self, old: &str, new: &str, o: &Section, n: &Section, edits: &mut Vec<Edit>) {
        self.section_pieces(old, new, o, n, edits);
        self.member = None;
    }

    /// Notes about a field or variant name it, so that its docs can be
    /// shown with them. A variant's field is named `Variant.field`.
    fn about(&mut self, label: &str, key: &str) {
        self.member = matches!(label, "field" | "variant").then(|| match &self.variant {
            Some(v) => format!("{v}.{key}"),
            None => key.to_string(),
        });
    }

    fn section_pieces(
        &mut self,
        old: &str,
        new: &str,
        o: &Section,
        n: &Section,
        edits: &mut Vec<Edit>,
    ) {
        let label = n.label;
        // Present on one side only: added or removed whole.
        if o.pieces.is_empty() && !n.pieces.is_empty() {
            let g = self.g();
            edits.push(Edit {
                range: n.anchor..n.end,
                spans: vec![DiffSpan::Added {
                    text: new[n.anchor..n.end].to_string(),
                    g,
                }],
            });
            for p in &n.pieces {
                self.about(label, &p.key);
                self.change_note(
                    format!(
                        "{label} {} added",
                        piece_code(&new[p.range.clone()], n.strip)
                    ),
                    vec![g],
                    PieceChange::Added,
                );
            }
            return;
        }
        if n.pieces.is_empty() && !o.pieces.is_empty() {
            let g = self.g();
            edits.push(Edit {
                range: n.anchor..n.anchor,
                spans: vec![DiffSpan::Removed {
                    text: old[o.anchor..o.end].to_string(),
                    g,
                }],
            });
            for p in &o.pieces {
                self.about(label, &p.key);
                self.change_note(
                    format!(
                        "{label} {} removed",
                        piece_code(&old[p.range.clone()], o.strip)
                    ),
                    vec![g],
                    PieceChange::Removed,
                );
            }
            return;
        }
        // Matched by key, in the new order.
        let mut matched_old_order = Vec::new();
        // Added pieces: their index in `n.pieces`, their edit and its
        // group, and their note.
        let mut added = Vec::new();
        for (ni, np) in n.pieces.iter().enumerate() {
            self.about(label, &np.key);
            let ntext = &new[np.range.clone()];
            // Each old piece pairs at most once (keys like `_` repeat).
            let taken = matched_old_order.clone();
            match o
                .pieces
                .iter()
                .enumerate()
                .position(|(i, op)| op.key == np.key && !taken.contains(&i))
            {
                Some(oi) => {
                    matched_old_order.push(oi);
                    let op = &o.pieces[oi];
                    let otext = &old[op.range.clone()];
                    let what = if np.key == "head" || np.key == "return type" {
                        label.to_string()
                    } else {
                        format!("{label} `{}`", np.key)
                    };
                    if unbound(label, otext) == unbound(label, ntext) {
                        // Same text: changed only if a name now refers to
                        // a different item.
                        let changed = self.retargeted(otext, ntext);
                        if changed.is_empty() {
                            continue;
                        }
                        if op.ty.is_some() && np.ty.is_some() {
                            // Mark just the name, inside the type.
                            let (spans, groups, _) = self.piece(old, new, op, np);
                            for r in std::mem::take(&mut self.retargets) {
                                self.retarget_note(&what, r, groups.clone());
                            }
                            edits.push(Edit {
                                range: np.range.clone(),
                                spans,
                            });
                            continue;
                        }
                        let g = self.g();
                        edits.push(Edit {
                            range: np.range.clone(),
                            spans: vec![
                                DiffSpan::Removed {
                                    text: otext.to_string(),
                                    g,
                                },
                                DiffSpan::Added {
                                    text: ntext.to_string(),
                                    g,
                                },
                            ],
                        });
                        for c in changed {
                            self.retarget_note(&what, c, vec![g]);
                        }
                        continue;
                    }
                    // A variant whose fields changed, but not its name,
                    // attributes or discriminant: diffed field by field, so
                    // that the notes name only the fields that changed.
                    if let Some((of, nf)) = variant_fields(old, new, op, np) {
                        self.variant = Some(np.key.clone());
                        self.section_pieces(old, new, &of, &nf, edits);
                        self.variant = None;
                        continue;
                    }
                    let (spans, groups, change) = self.piece(old, new, op, np);
                    let text = match change {
                        TypeChange::Wrapped(w) => Some((format!("{what} wrapped in `{w}`"), None)),
                        TypeChange::Unwrapped(w) => {
                            Some((format!("{what} unwrapped from `{w}`"), None))
                        }
                        TypeChange::Changed | TypeChange::Same => {
                            let (a, b) = match (op.ty, np.ty) {
                                (Some(ot), Some(nt))
                                    if unbound(label, prefix_of(old, op, ot))
                                        == unbound(label, prefix_of(new, np, nt)) =>
                                {
                                    (&old[range_of(ot.span())], &new[range_of(nt.span())])
                                }
                                _ => (otext, ntext),
                            };
                            // Equal text: described by the retarget notes.
                            (a != b).then(|| {
                                let replaced = NoteReplace {
                                    subject: what.clone(),
                                    old: collapsed(a, n.strip),
                                    new: collapsed(b, n.strip),
                                };
                                (
                                    format!("{what}: {} → {}", code(a, n.strip), code(b, n.strip)),
                                    Some(replaced),
                                )
                            })
                        }
                    };
                    if let Some((text, replaced)) = text {
                        self.note(text, groups.clone());
                        if let Some(n) = self.notes.last_mut() {
                            n.replaced = replaced;
                        }
                    }
                    for r in std::mem::take(&mut self.retargets) {
                        self.retarget_note(&what, r, groups.clone());
                    }
                    edits.push(Edit {
                        range: np.range.clone(),
                        spans,
                    });
                }
                None => {
                    let g = self.g();
                    added.push((ni, edits.len(), g, self.notes.len()));
                    edits.push(Edit {
                        range: np.range.clone(),
                        spans: marked_added(ntext, g),
                    });
                    self.change_note(
                        format!("{label} {} added", piece_code(ntext, n.strip)),
                        vec![g],
                        PieceChange::Added,
                    );
                }
            }
        }
        self.member = None;
        if matched_old_order.windows(2).any(|w| w[0] > w[1]) {
            self.note(format!("{label}s reordered"), Vec::new());
        }
        // Removed pieces go after the piece that preceded them in the old
        // list, if it still exists, else before the first new piece.
        for (oi, op) in o.pieces.iter().enumerate() {
            if n.pieces.iter().any(|np| np.key == op.key) {
                continue;
            }
            self.about(label, &op.key);
            let otext = &old[op.range.clone()];
            let pred = o.pieces[..oi]
                .iter()
                .rev()
                .find_map(|prev| n.pieces.iter().find(|np| np.key == prev.key));
            let (pos, text) = match pred {
                Some(p) => (p.range.end, format!("{}{otext}", n.sep)),
                None => (n.pieces[0].range.start, format!("{otext}{}", n.sep)),
            };
            let g = self.g();
            // The only removed piece between two kept ones (or the ends),
            // and the only added piece between them in the new version
            // (one per line, as fields of a multi-line definition): it
            // replaced this one. The lines both have, such as equal
            // attributes, stay unchanged.
            let kept_old = |i: usize| n.pieces.iter().any(|np| np.key == o.pieces[i].key);
            let kept_new = |i: usize| o.pieces.iter().any(|op| op.key == n.pieces[i].key);
            let alone =
                (oi == 0 || kept_old(oi - 1)) && (oi + 1 == o.pieces.len() || kept_old(oi + 1));
            let next = match pred {
                Some(p) => n
                    .pieces
                    .iter()
                    .position(|np| np.key == p.key)
                    .map(|i| i + 1),
                None => Some(0),
            }
            .filter(|&i| i + 1 == n.pieces.len() || i + 1 < n.pieces.len() && kept_new(i + 1));
            let replaced = added
                .iter()
                .position(|&(ni, ..)| n.sep.is_empty() && alone && Some(ni) == next);
            match replaced {
                Some(k) => {
                    // One note for both: the added piece's, now about the
                    // replacement.
                    let (ni, e, added_g, note) = added.remove(k);
                    let ntext = &new[n.pieces[ni].range.clone()];
                    edits[e].spans = line_diff(otext, ntext, g, added_g);
                    let text = format!(
                        "{label} {} replaced by {}",
                        piece_code(otext, o.strip),
                        piece_code(ntext, n.strip)
                    );
                    let subject = match &self.variant {
                        Some(v) => format!("variant `{v}`: {label}"),
                        None => label.to_string(),
                    };
                    let text = match &self.variant {
                        Some(v) => format!("variant `{v}`: {text}"),
                        None => text,
                    };
                    let replaced = NoteReplace {
                        subject,
                        old: collapsed(without_attrs(otext), o.strip),
                        new: collapsed(without_attrs(ntext), n.strip),
                    };
                    let old_member = self.member.take();
                    let n = &mut self.notes[note];
                    n.text = text;
                    n.groups = vec![g, added_g];
                    n.change = Some(PieceChange::Replaced);
                    n.replaced = Some(replaced);
                    n.old_member = old_member;
                }
                None => {
                    edits.push(Edit {
                        range: pos..pos,
                        spans: vec![DiffSpan::Removed { text, g }],
                    });
                    self.change_note(
                        format!("{label} {} removed", piece_code(otext, o.strip)),
                        vec![g],
                        PieceChange::Removed,
                    );
                }
            }
        }
    }

    /// Spans for a matched piece whose text changed.
    fn piece(
        &mut self,
        old: &str,
        new: &str,
        op: &Piece,
        np: &Piece,
    ) -> (Vec<DiffSpan>, Vec<u32>, TypeChange) {
        if let (Some(ot), Some(nt)) = (op.ty, np.ty) {
            let (or, nr) = (range_of(ot.span()), range_of(nt.span()));
            // The text around the type must be the same, e.g. `x: ` and `,`.
            if old[op.range.start..or.start] == new[np.range.start..nr.start]
                && old[or.end..op.range.end] == new[nr.end..np.range.end]
            {
                let first = self.next_g + 1;
                let (inner, change) = self.ty(old, ot, new, nt);
                let groups = (first..=self.next_g).collect();
                let mut spans = vec![same(&new[np.range.start..nr.start])];
                spans.extend(inner);
                spans.push(same(&new[nr.end..np.range.end]));
                return (spans, groups, change);
            }
        }
        let first = self.next_g + 1;
        let spans = self.tokens(&old[op.range.clone()], &new[np.range.clone()]);
        (spans, (first..=self.next_g).collect(), TypeChange::Changed)
    }

    /// Compares two types as trees.
    fn ty(
        &mut self,
        old: &str,
        ot: &syn::Type,
        new: &str,
        nt: &syn::Type,
    ) -> (Vec<DiffSpan>, TypeChange) {
        let (or, nr) = (range_of(ot.span()), range_of(nt.span()));
        let (otext, ntext) = (&old[or.clone()], &new[nr.clone()]);
        let equal = otext == ntext;
        if equal {
            let changed = self.retargeted(otext, ntext);
            if changed.is_empty() {
                return (vec![same(ntext)], TypeChange::Same);
            }
            // Look for the name inside the sub-types, unless the outer
            // type's own name changed meaning.
            let subs = sub_types(nt);
            let head_changed = subs.is_empty()
                || gaps(new, nt, &subs)
                    .iter()
                    .any(|g| !self.retargeted(g, g).is_empty());
            if head_changed {
                self.retargets.extend(changed);
                let g = self.g();
                return (
                    vec![
                        DiffSpan::Removed {
                            text: otext.to_string(),
                            g,
                        },
                        DiffSpan::Added {
                            text: ntext.to_string(),
                            g,
                        },
                    ],
                    TypeChange::Changed,
                );
            }
        }
        // Wrapped: the old type (or one of the same shape) is an argument
        // of the new one.
        if !equal && let Some(arg) = wrapped_in(old, ot, new, nt) {
            let ar = range_of(arg.span());
            let (inner, _) = self.ty(old, ot, new, arg);
            let wrapper = format!("{}_{}", &new[nr.start..ar.start], &new[ar.end..nr.end]);
            let g = self.g();
            return (
                vec![DiffSpan::Wrap {
                    before: new[nr.start..ar.start].to_string(),
                    inner,
                    after: new[ar.end..nr.end].to_string(),
                    unwrap: false,
                    g,
                }],
                TypeChange::Wrapped(wrapper),
            );
        }
        if !equal && let Some(arg) = wrapped_in(new, nt, old, ot) {
            let ar = range_of(arg.span());
            let (inner, _) = self.ty(old, arg, new, nt);
            let wrapper = format!("{}_{}", &old[or.start..ar.start], &old[ar.end..or.end]);
            let g = self.g();
            return (
                vec![DiffSpan::Wrap {
                    before: old[or.start..ar.start].to_string(),
                    inner,
                    after: old[ar.end..or.end].to_string(),
                    unwrap: true,
                    g,
                }],
                TypeChange::Unwrapped(wrapper),
            );
        }
        // Same shape (e.g. `Result<_, E>`, `&_`, `[_]`, `(_, _)`): compare
        // the sub-types.
        if let Some(spans) = self.same_shape(old, ot, new, nt) {
            return (spans, TypeChange::Changed);
        }
        let g = self.g();
        (
            vec![
                DiffSpan::Removed {
                    text: otext.to_string(),
                    g,
                },
                DiffSpan::Added {
                    text: ntext.to_string(),
                    g,
                },
            ],
            TypeChange::Changed,
        )
    }

    /// Compares two types with the same shape sub-type by sub-type: same
    /// number of sub-types and the same text around them.
    fn same_shape(
        &mut self,
        old: &str,
        ot: &syn::Type,
        new: &str,
        nt: &syn::Type,
    ) -> Option<Vec<DiffSpan>> {
        let (osubs, nsubs) = (sub_types(ot), sub_types(nt));
        if osubs.is_empty() || osubs.len() != nsubs.len() {
            return None;
        }
        let (ogaps, ngaps) = (gaps(old, ot, &osubs), gaps(new, nt, &nsubs));
        if ogaps != ngaps || ngaps.iter().any(|g| !self.retargeted(g, g).is_empty()) {
            return None;
        }
        let mut spans = Vec::new();
        for (k, (o, n)) in osubs.iter().zip(&nsubs).enumerate() {
            spans.push(same(ngaps[k]));
            let (inner, _) = self.ty(old, o, new, n);
            spans.extend(inner);
        }
        spans.push(same(ngaps[nsubs.len()]));
        Some(spans)
    }

    /// Token-level diff, for pieces without type structure.
    fn tokens(&mut self, old: &str, new: &str) -> Vec<DiffSpan> {
        use similar::{Algorithm, DiffOp, capture_diff_slices};
        let (a, b) = (tokenize(old), tokenize(new));
        let mut spans = Vec::new();
        for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
            match op {
                DiffOp::Equal { new_index, len, .. } => {
                    spans.push(same(&b[new_index..new_index + len].concat()))
                }
                DiffOp::Delete {
                    old_index, old_len, ..
                } => {
                    let g = self.g();
                    spans.push(DiffSpan::Removed {
                        text: a[old_index..old_index + old_len].concat(),
                        g,
                    });
                }
                DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    let g = self.g();
                    spans.push(DiffSpan::Added {
                        text: b[new_index..new_index + new_len].concat(),
                        g,
                    });
                }
                DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => {
                    let g = self.g();
                    spans.push(DiffSpan::Removed {
                        text: a[old_index..old_index + old_len].concat(),
                        g,
                    });
                    spans.push(DiffSpan::Added {
                        text: b[new_index..new_index + new_len].concat(),
                        g,
                    });
                }
            }
        }
        spans
    }
}

/// A parameter's text without the `mut` of a by-value binding (`mut self`,
/// `mut a: u8`): it is local to the function's body.
fn unbound<'t>(label: &str, text: &'t str) -> &'t str {
    match label {
        "parameter" => text.strip_prefix("mut ").unwrap_or(text),
        _ => text,
    }
}

fn prefix_of<'t>(text: &'t str, p: &Piece, ty: &syn::Type) -> &'t str {
    &text[p.range.start..range_of(ty.span()).start]
}

/// The types directly inside a type: type arguments of a path, the element
/// of a reference, slice, array or pointer, the elements of a tuple.
fn sub_types(ty: &syn::Type) -> Vec<&syn::Type> {
    match ty {
        syn::Type::Path(_) => path_args(ty).map(|(_, a)| a).unwrap_or_default(),
        syn::Type::Reference(r) => vec![&*r.elem],
        syn::Type::Slice(s) => vec![&*s.elem],
        syn::Type::Array(a) => vec![&*a.elem],
        syn::Type::Ptr(p) => vec![&*p.elem],
        syn::Type::Paren(p) => vec![&*p.elem],
        syn::Type::Group(g) => vec![&*g.elem],
        syn::Type::Tuple(t) => t.elems.iter().collect(),
        _ => Vec::new(),
    }
}

/// The text of a type around its sub-types: one more piece than sub-types.
fn gaps<'t>(text: &'t str, ty: &syn::Type, subs: &[&syn::Type]) -> Vec<&'t str> {
    let r = range_of(ty.span());
    let mut out = Vec::new();
    let mut cursor = r.start;
    for sub in subs {
        let sr = range_of(sub.span());
        out.push(&text[cursor..sr.start]);
        cursor = sr.end;
    }
    out.push(&text[cursor..r.end]);
    out
}

/// The last path segment's name and type arguments, e.g. `Result` and
/// `[f64, Error]` for `std::result::Result<f64, Error>`.
fn path_args(ty: &syn::Type) -> Option<(String, Vec<&syn::Type>)> {
    let syn::Type::Path(tp) = ty else { return None };
    if tp.qself.is_some() {
        return None;
    }
    let last = tp.path.segments.last()?;
    let args = match &last.arguments {
        syn::PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|arg| match arg {
                syn::GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Some((last.ident.to_string(), args))
}

/// If `inner` (from `inner_text`) reappears as a type argument of `outer`,
/// that argument. Exact matches win over arguments of the same shape.
fn wrapped_in<'o>(
    inner_text: &str,
    inner: &syn::Type,
    outer_text: &str,
    outer: &'o syn::Type,
) -> Option<&'o syn::Type> {
    let (_, args) = path_args(outer)?;
    let text = &inner_text[range_of(inner.span())];
    if let Some(a) = args
        .iter()
        .find(|a| &outer_text[range_of(a.span())] == text)
    {
        return Some(a);
    }
    let (inner_head, _) = path_args(inner)?;
    let (outer_head, _) = path_args(outer)?;
    if inner_head == outer_head {
        return None;
    }
    args.into_iter()
        .find(|a| path_args(a).is_some_and(|(h, _)| h == inner_head))
}

/// Paths in some code (`Foo`, `io::Error`), as the keys of a ref map.
fn path_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = s[i..].chars().next().unwrap();
        if c.is_alphabetic() || c == '_' {
            let start = i;
            loop {
                while i < s.len() && s[i..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    i += s[i..].chars().next().unwrap().len_utf8();
                }
                if s[i..].starts_with("::")
                    && s[i + 2..].starts_with(|c: char| c.is_alphabetic() || c == '_')
                {
                    i += 2;
                } else {
                    break;
                }
            }
            out.push(&s[start..i]);
        } else {
            i += c.len_utf8();
        }
    }
    out
}

fn tokenize(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    for (k, &(_, c)) in chars.iter().enumerate() {
        let next = chars.get(k + 1).map(|&(_, n)| n);
        let joined = next.is_some_and(|n| {
            (c.is_alphanumeric() || c == '_') && (n.is_alphanumeric() || n == '_')
                || c.is_whitespace() && n.is_whitespace()
        });
        if !joined {
            let end = chars.get(k + 1).map_or(s.len(), |&(j, _)| j);
            out.push(&s[start..end]);
            start = end;
        }
    }
    out
}

/// An added text, with surrounding whitespace (indentation, line breaks)
/// kept unmarked. A removed text stays one span: its whitespace is not
/// part of the new text, which `Same` spans are (the viewer counts their
/// characters to place links), so the viewer leaves it unmarked instead.
fn marked_added(text: &str, g: u32) -> Vec<DiffSpan> {
    let core = text.trim();
    let start = text.len() - text.trim_start().len();
    let (lead, rest) = text.split_at(if core.is_empty() { 0 } else { start });
    let (core, trail) = rest.split_at(if core.is_empty() {
        rest.len()
    } else {
        core.len()
    });
    let change = DiffSpan::Added {
        text: core.to_string(),
        g,
    };
    vec![same(lead), change, same(trail)]
}

/// A removed piece and the added one in its place, as a line diff: lines
/// in both stay unchanged, the others are removed (group `removed`) or
/// added (group `added`).
fn line_diff(old: &str, new: &str, removed: u32, added: u32) -> Vec<DiffSpan> {
    use similar::{ChangeTag, TextDiff};
    let mut spans = Vec::new();
    for c in TextDiff::from_lines(old, new).iter_all_changes() {
        let text = c.value();
        match c.tag() {
            ChangeTag::Equal => spans.push(same(text)),
            ChangeTag::Delete => spans.push(DiffSpan::Removed {
                text: text.to_string(),
                g: removed,
            }),
            ChangeTag::Insert => spans.extend(marked_added(text, added)),
        }
    }
    spans
}

fn same(text: &str) -> DiffSpan {
    DiffSpan::Same {
        text: text.to_string(),
    }
}

fn merge_same(spans: Vec<DiffSpan>) -> Vec<DiffSpan> {
    let mut out: Vec<DiffSpan> = Vec::new();
    for s in spans {
        match (out.last_mut(), &s) {
            (_, DiffSpan::Same { text }) if text.is_empty() => {}
            (Some(DiffSpan::Same { text: prev }), DiffSpan::Same { text }) => prev.push_str(text),
            _ => out.push(s),
        }
    }
    out
}

/// A piece's code for a note, without its attributes: they are in the
/// diff above it, and would mostly push its name and type out of view.
fn piece_code(text: &str, strip: &str) -> String {
    code(without_attrs(text), strip)
}

/// A text without its leading attributes (`#[…]`).
fn without_attrs(text: &str) -> &str {
    let mut rest = text.trim_start();
    while let Some(attr) = rest.strip_prefix("#[") {
        let mut depth = 1;
        let mut in_str = false;
        let mut escaped = false;
        let mut end = None;
        for (i, c) in attr.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' if in_str => escaped = true,
                '"' => in_str = !in_str,
                '[' if !in_str => depth += 1,
                ']' if !in_str => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(end) => rest = attr[end..].trim_start(),
            None => return text,
        }
    }
    rest
}

/// Code for a note in full: whitespace collapsed, trailing comma and
/// `strip` dropped.
fn collapsed(text: &str, strip: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = collapsed.trim_end_matches(',');
    t.strip_prefix(strip).unwrap_or(t).to_string()
}

/// Code for a note: [`collapsed`], shortened, in backticks.
fn code(text: &str, strip: &str) -> String {
    let t = collapsed(text, strip);
    let t = if t.chars().count() > 80 {
        format!("{}…", t.chars().take(79).collect::<String>())
    } else {
        t
    };
    format!("`{t}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders spans in a compact notation: `[+…+]`, `[-…-]` and `⟦…⟧` for
    /// wraps (`⟦-…-⟧` for unwraps).
    fn show(spans: &[DiffSpan]) -> String {
        spans
            .iter()
            .map(|s| match s {
                DiffSpan::Same { text } => text.clone(),
                DiffSpan::Added { text, .. } => format!("[+{text}+]"),
                // Whitespace around removed text is shown unmarked, as
                // the viewer does.
                DiffSpan::Removed { text, .. } => {
                    let (lead, core, trail) = model::split_whitespace(text);
                    format!("{lead}[-{core}-]{trail}")
                }
                DiffSpan::Wrap {
                    before,
                    inner,
                    after,
                    unwrap,
                    ..
                } => {
                    let m = if *unwrap { "-" } else { "" };
                    format!("⟦{m}{before}{}{after}{m}⟧", show(inner))
                }
            })
            .collect()
    }

    fn diff(kind: Kind, old: &str, new: &str) -> Option<SigDiff> {
        super::diff(kind, old, new, (&BTreeMap::new(), &BTreeMap::new()))
    }

    fn notes(d: &SigDiff) -> Vec<&str> {
        d.notes.iter().map(|n| n.text.as_str()).collect()
    }

    #[test]
    fn same_text_with_a_different_meaning_is_a_change() {
        let r = |p: &str| Ref {
            id: Some(p.into()),
            path: p.into(),
            member: None,
        };
        let old_refs = BTreeMap::from([
            ("Error".to_string(), r("c::a::Error")),
            ("Expr".to_string(), r("c::Expr")),
        ]);
        let new_refs = BTreeMap::from([
            ("Error".to_string(), r("c::b::Error")),
            ("Expr".to_string(), r("c::Expr")),
        ]);
        let d = super::diff(
            Kind::Fn,
            "fn f(e: &Expr) -> Result<u8, Error>",
            "fn f(e: &Expr, x: u8) -> Result<u8, Error>",
            (&old_refs, &new_refs),
        )
        .unwrap();
        assert_eq!(
            show(&d.spans),
            "fn f(e: &Expr, [+x: u8+]) -> Result<u8, [-Error-][+Error+]>"
        );
        assert_eq!(
            notes(&d),
            [
                "parameter `x: u8` added",
                "return type: `Error` now refers to `b::Error` (was `a::Error`)"
            ]
        );
        assert_eq!(
            d.notes[1].full.as_deref(),
            Some("`Error` now refers to `c::b::Error` (was `c::a::Error`)")
        );
    }

    #[test]
    fn wrapped_return_type_and_added_parameter() {
        let d = diff(
            Kind::Fn,
            "pub fn evaluate(expr: &Expr) -> f64",
            "pub fn evaluate(expr: &Expr, env: &Env) -> Result<f64, Error>",
        )
        .unwrap();
        assert_eq!(
            show(&d.spans),
            "pub fn evaluate(expr: &Expr, [+env: &Env+]) -> ⟦Result<f64, Error>⟧"
        );
        assert_eq!(
            notes(&d),
            [
                "parameter `env: &Env` added",
                "return type wrapped in `Result<_, Error>`"
            ]
        );
    }

    #[test]
    fn changes_deep_inside_types() {
        let d = diff(
            Kind::Fn,
            "fn f(kvs: Option<&[(&str, &Value)]>)",
            "fn f(kvs: Option<&[(&str, Value)]>)",
        )
        .unwrap();
        assert_eq!(
            show(&d.spans),
            "fn f(kvs: Option<&[(&str, [-&Value-][+Value+])]>)"
        );
    }

    #[test]
    fn unwrap_and_nested_change() {
        let d = diff(Kind::Fn, "fn f() -> Option<Vec<u8>>", "fn f() -> Vec<u16>").unwrap();
        assert_eq!(show(&d.spans), "fn f() -> ⟦-Option<Vec<[-u8-][+u16+]>>-⟧");
        assert_eq!(notes(&d), ["return type unwrapped from `Option<_>`"]);
    }

    #[test]
    fn parameters_matched_by_name() {
        let d = diff(
            Kind::Method,
            "fn f(&self, a: u8, b: String, c: bool)",
            "fn f(&self, b: &str, a: u16)",
        )
        .unwrap();
        // `c` is shown after `b`, which preceded it in the old order.
        assert_eq!(
            show(&d.spans),
            "fn f(&self, b: [-String-][+&str+][-, c: bool-], a: [-u8-][+u16+])"
        );
        assert_eq!(
            notes(&d),
            [
                "parameter `b`: `String` → `&str`",
                "parameter `a`: `u8` → `u16`",
                "parameters reordered",
                "parameter `c: bool` removed"
            ]
        );
    }

    #[test]
    fn generics_and_return_type_added() {
        let d = diff(Kind::Fn, "fn f(x: u8)", "fn f<T: Send>(x: T) -> T").unwrap();
        assert_eq!(show(&d.spans), "fn f[+<T: Send>+](x: [-u8-][+T+])[+ -> T+]");
    }

    #[test]
    fn enum_variants_by_line() {
        let old = "pub enum Error {\n    A(char),\n    B,\n    C { pos: usize },\n}";
        let new = "pub enum Error {\n    A(char),\n    C { pos: u32 },\n    D(String),\n}";
        let d = diff(Kind::Enum, old, new).unwrap();
        assert_eq!(
            show(&d.spans),
            "pub enum Error {\n    A(char),\n    [-B,-]\n    C { pos: [-usize-][+u32+] },\n    [+D(String),+]\n}"
        );
        assert_eq!(
            notes(&d),
            [
                "variant `C`: field `pos`: `usize` → `u32`",
                "variant `D(String)` added",
                "variant `B` removed"
            ]
        );
    }

    #[test]
    fn variant_fields_one_by_one() {
        let old = "pub enum Command {\n    Pr { pr: String, #[arg(long)] base: Option<String> },\n    Local(PathBuf),\n}";
        let new = "pub enum Command {\n    Pr { pr: String, #[arg(long)] base: Option<String>, #[arg(long, conflicts_with = \"base\")] commit: Option<String> },\n    Local(PathBuf, bool),\n}";
        let d = diff(Kind::Enum, old, new).unwrap();
        assert_eq!(
            show(&d.spans),
            "pub enum Command {\n    Pr { pr: String, #[arg(long)] base: Option<String>, [+#[arg(long, conflicts_with = \"base\")] commit: Option<String>+] },\n    Local(PathBuf, [+bool+]),\n}"
        );
        assert_eq!(
            notes(&d),
            [
                "variant `Pr`: field `commit: Option<String>` added",
                "variant `Local`: field `bool` added"
            ]
        );
        let members: Vec<_> = d.notes.iter().map(|n| n.member.as_deref()).collect();
        assert_eq!(members, [Some("Pr.commit"), Some("Local.1")]);
    }

    #[test]
    fn variant_fields_multi_line() {
        let old = "pub enum E {\n    V {\n        a: u8,\n        b: u8,\n    },\n}";
        let new = "pub enum E {\n    V {\n        a: u16,\n    },\n}";
        let d = diff(Kind::Enum, old, new).unwrap();
        assert_eq!(
            notes(&d),
            [
                "variant `V`: field `a`: `u8` → `u16`",
                "variant `V`: field `b: u8` removed"
            ]
        );
    }

    /// The text of the spans that are part of the new signature.
    fn new_text(spans: &[DiffSpan]) -> String {
        spans
            .iter()
            .map(|s| match s {
                DiffSpan::Same { text } | DiffSpan::Added { text, .. } => text.clone(),
                DiffSpan::Removed { .. } => String::new(),
                DiffSpan::Wrap {
                    before,
                    inner,
                    after,
                    unwrap,
                    ..
                } if !unwrap => format!("{before}{}{after}", new_text(inner)),
                DiffSpan::Wrap { inner, .. } => new_text(inner),
            })
            .collect()
    }

    #[test]
    fn replaced_field_keeps_equal_attributes() {
        let old = "pub enum Command {\n    Pause,\n    Cancel {\n        #[serde(default)]\n        ids: Vec<String>,\n        #[serde(default)]\n        reason: String,\n    },\n}";
        let new = "pub enum Command {\n    Pause,\n    Cancel {\n        #[serde(default)]\n        orders: Vec<Order>,\n        #[serde(default)]\n        reason: String,\n    },\n}";
        let d = diff(Kind::Enum, old, new).unwrap();
        assert_eq!(
            show(&d.spans),
            "pub enum Command {\n    Pause,\n    Cancel {\n        #[serde(default)]\n        [-ids: Vec<String>,-]\n        [+orders: Vec<Order>,+]\n        #[serde(default)]\n        reason: String,\n    },\n}"
        );
        assert_eq!(new_text(&d.spans), new);
        // One note for both, without the attributes.
        assert_eq!(
            notes(&d),
            ["variant `Cancel`: field `ids: Vec<String>` replaced by `orders: Vec<Order>`"]
        );
        let n = &d.notes[0];
        assert_eq!(n.change, Some(PieceChange::Replaced));
        assert_eq!(n.member.as_deref(), Some("Cancel.orders"));
        assert_eq!(n.old_member.as_deref(), Some("Cancel.ids"));
        assert_eq!(
            n.replaced,
            Some(NoteReplace {
                subject: "variant `Cancel`: field".into(),
                old: "ids: Vec<String>".into(),
                new: "orders: Vec<Order>".into(),
            })
        );
        // It highlights both the removed and the added lines.
        let mut groups: Vec<u32> = d
            .spans
            .iter()
            .filter_map(|s| match s {
                DiffSpan::Removed { g, .. } | DiffSpan::Added { g, .. } => Some(*g),
                _ => None,
            })
            .collect();
        groups.sort();
        let mut noted = n.groups.clone();
        noted.sort();
        assert_eq!(groups, noted);
    }

    #[test]
    fn several_added_or_removed_pieces_are_not_paired() {
        // Two added fields in the place of one: which one replaced it is
        // a guess, so they stay added and removed.
        let old = "pub struct S {\n    a: u8,\n    b: u8,\n    c: u8,\n}";
        let new = "pub struct S {\n    a: u8,\n    x: u8,\n    y: u8,\n    c: u8,\n}";
        let d = diff(Kind::Struct, old, new).unwrap();
        assert_eq!(
            notes(&d),
            [
                "field `x: u8` added",
                "field `y: u8` added",
                "field `b: u8` removed"
            ]
        );
        let changes: Vec<_> = d.notes.iter().map(|n| n.change).collect();
        assert_eq!(
            changes,
            [
                Some(PieceChange::Added),
                Some(PieceChange::Added),
                Some(PieceChange::Removed)
            ]
        );
        // Two removed in the place of one added: the same.
        let d = diff(Kind::Struct, new, old).unwrap();
        assert!(
            d.notes
                .iter()
                .all(|n| n.change != Some(PieceChange::Replaced)),
            "{:?}",
            notes(&d)
        );
        // Attributes with brackets and strings are left out of notes.
        assert_eq!(
            without_attrs("#[doc = \"]\"] #[cfg(any(a, b))]\n    pub x: [u8; 2],"),
            "pub x: [u8; 2],"
        );
    }

    #[test]
    fn removed_text_is_not_new_text() {
        // The viewer links names by their offset in the new signature, so
        // the indentation and line breaks of removed lines must not count.
        let cases = [
            (
                Kind::Struct,
                "pub struct S {\n    a: u8,\n    b: u8,\n}",
                "pub struct S {\n    b: Item,\n}",
            ),
            (
                Kind::Struct,
                "pub struct S {\n    a: u8,\n    b: u8,\n}",
                "pub struct S {\n    a: u8,\n    c: Vec<Item>,\n}",
            ),
            (
                Kind::Enum,
                "pub enum E {\n    A,\n    B,\n    C(u8),\n}",
                "pub enum E {\n    A,\n    C(Item),\n}",
            ),
            (Kind::Fn, "fn f(a: u8, b: u8)", "fn f(b: Item)"),
        ];
        for (kind, old, new) in cases {
            let d = diff(kind, old, new).unwrap();
            assert_eq!(new_text(&d.spans), new, "{}", show(&d.spans));
        }
    }

    #[test]
    fn variant_kind_change_stays_whole() {
        // Named to tuple fields: not comparable field by field.
        let d = diff(
            Kind::Enum,
            "pub enum E {\n    V { a: u8 },\n}",
            "pub enum E {\n    V(u8),\n}",
        )
        .unwrap();
        assert_eq!(notes(&d), ["variant `V`: `V { a: u8 }` → `V(u8)`"]);
    }

    #[test]
    fn struct_fields_keep_comments() {
        let old = "pub struct Env {\n    pub lenient: bool,\n    /* private fields */\n}";
        let new = "pub struct Env {\n    pub lenient: Option<bool>,\n    /* private fields */\n}";
        let d = diff(Kind::Struct, old, new).unwrap();
        assert_eq!(
            show(&d.spans),
            "pub struct Env {\n    pub lenient: ⟦Option<bool>⟧,\n    /* private fields */\n}"
        );
        assert_eq!(notes(&d), ["field `lenient` wrapped in `Option<_>`"]);
    }

    #[test]
    fn review_cases() {
        // Repeated keys pair each old piece once.
        let d = diff(Kind::Fn, "fn f(_: u8, _: u16)", "fn f(_: u8, _: u32)").unwrap();
        assert_eq!(notes(&d), ["parameter `_`: `u16` → `u32`"]);
        // A binding's `mut` is not part of the interface: no note for it,
        // and a type change next to it is noted as one.
        let d = diff(Kind::Fn, "fn g(mut a: u8)", "fn g(a: u8)");
        assert!(d.as_ref().is_none_or(|d| d.notes.is_empty()));
        let d = diff(
            Kind::Fn,
            "fn g(mut self, mut a: u8, b: u8)",
            "fn g(self, a: u16, b: u8)",
        )
        .unwrap();
        assert_eq!(notes(&d), ["parameter `a`: `u8` → `u16`"]);
        let d = diff(Kind::Fn, "fn g(mut self)", "fn g(&mut self)").unwrap();
        assert_eq!(notes(&d), ["parameter `self`: `mut self` → `&mut self`"]);
        // A change the structured diff can't show falls back.
        assert!(
            diff(
                Kind::Struct,
                "pub struct S<T>(pub T) where T: Clone;",
                "pub struct S<T>(pub T) where T: Copy;"
            )
            .is_none()
        );
    }
}
