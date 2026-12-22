//! Signatures as the compiler sees them: every name written out in full and
//! every local type alias replaced by the type it stands for, so that a
//! signature that only starts or stops using an alias is not taken for a
//! changed one.

use super::{
    Analyzer, ItemData, Node, Ns, Pending,
    collector::Collector,
    syntax::{node_generics, path_segments},
};
use model::Kind;
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use syn::visit_mut::VisitMut;
use syn::{Item, parse_quote};

/// The type aliases of one version that are expanded. Generic aliases are
/// not: their parameters would have to be substituted.
pub(super) struct Aliases<'a> {
    an: &'a Analyzer,
    defs: HashMap<&'a str, &'a Pending>,
    memo: RefCell<HashMap<String, Option<syn::Type>>>,
    /// Aliases being expanded, so that a cycle (a compile error) ends.
    active: RefCell<HashSet<String>>,
}

impl<'a> Aliases<'a> {
    pub(super) fn new(an: &'a Analyzer, pending: &'a [Pending]) -> Self {
        let mut defs = HashMap::new();
        for p in pending {
            if let Node::Item(Item::Type(t)) = &p.node
                && t.generics.params.is_empty()
            {
                defs.entry(p.id.as_str()).or_insert(p);
            }
        }
        Aliases {
            an,
            defs,
            memo: RefCell::default(),
            active: RefCell::default(),
        }
    }

    /// The type that the alias `id` stands for, with its names written out
    /// in full and its own aliases expanded.
    pub(super) fn expand(&self, id: &str) -> Option<syn::Type> {
        if let Some(ty) = self.memo.borrow().get(id) {
            return ty.clone();
        }
        let p = self.defs.get(id)?;
        let Node::Item(Item::Type(t)) = &p.node else {
            return None;
        };
        if !self.active.borrow_mut().insert(id.to_string()) {
            return None;
        }
        let mut ty = (*t.ty).clone();
        Collector::expanding(self.an, &p.module, p.self_ty.as_deref(), self)
            .visit_type_mut(&mut ty);
        self.active.borrow_mut().remove(id);
        self.memo
            .borrow_mut()
            .insert(id.to_string(), Some(ty.clone()));
        Some(ty)
    }
}

/// An item's signature with its names written out in full and its local,
/// non-generic type aliases expanded.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Expanded {
    /// The signature's tokens, separated by single spaces.
    pub sig: String,
    /// A type alias was expanded in it.
    pub via_alias: bool,
    /// For a type alias: the type it stands for, in the same form.
    pub alias_type: Option<String>,
    /// For a trait impl and a type with a `#[derive]`: the signature as
    /// code that can be parsed again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The traits in `#[derive(…)]` that could be resolved: as written, and
    /// written out in full.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub derives: BTreeMap<String, String>,
}

impl Analyzer {
    /// Sets `expanded` of the public items and the type aliases.
    pub(super) fn expand_signatures(
        &self,
        pending: &[Pending],
        items: &mut BTreeMap<String, ItemData>,
    ) {
        let aliases = Aliases::new(self, pending);
        let mut done = HashSet::new();
        for p in pending {
            let Some(item) = items.get_mut(&p.id) else {
                continue;
            };
            // Only public items' signatures are compared for SemVer; the
            // others would make the analysis noticeably slower. Aliases are
            // needed to tell where a new one was extracted from.
            let wanted = item.info.public || item.info.kind == Kind::TypeAlias;
            if !wanted
                || matches!(item.info.kind, Kind::Mod | Kind::Macro)
                || !done.insert(p.id.as_str())
            {
                continue;
            }
            let module = p.module.as_str();
            let self_ty = p.self_ty.as_deref();
            let mut sig_col = Collector::expanding(self, module, self_ty, &aliases);
            let mut body_col = Collector::new(self, module, self_ty, false);
            let mut generics = p.outer_generics.clone();
            generics.extend(node_generics(&p.node));
            sig_col.shadow(generics);
            let stripped = without_body(p);
            let Some(r) =
                self.render_node(stripped.as_ref().unwrap_or(p), &mut sig_col, &mut body_col)
            else {
                continue;
            };
            let Ok(tokens) = r.sig.parse::<TokenStream>() else {
                continue;
            };
            let alias = (item.info.kind == Kind::TypeAlias)
                .then(|| aliases.expand(&p.id))
                .flatten();
            let attrs: &[syn::Attribute] = match &p.node {
                Node::Item(Item::Struct(i)) => &i.attrs,
                Node::Item(Item::Enum(i)) => &i.attrs,
                Node::Item(Item::Union(i)) => &i.attrs,
                _ => &[],
            };
            let has_derive = attrs.iter().any(|a| a.path().is_ident("derive"));
            let derives = derives(attrs)
                .into_iter()
                .filter_map(|segs| {
                    let full = self.resolve(module, &segs, None, Some(Ns::Type))?;
                    Some((segs.join("::"), full.path))
                })
                .collect();
            item.expanded = Some(Expanded {
                code: (has_derive || item.info.kind == Kind::Impl).then_some(r.sig),
                derives,
                sig: canonical(tokens),
                via_alias: sig_col.expanded_alias,
                alias_type: alias.as_ref().map(|t| canonical(t.to_token_stream())),
            });
        }
    }
}

/// The paths in `#[derive(…)]`, as segments.
pub(crate) fn derives(attrs: &[syn::Attribute]) -> Vec<Vec<String>> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("derive"))
        .filter_map(|a| {
            a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .ok()
        })
        .flatten()
        .map(|p| path_segments(&p))
        .collect()
}

/// A function without its body, which the signature doesn't need and
/// which is the expensive part to render.
fn without_body(p: &Pending) -> Option<Pending> {
    let empty = || -> syn::Block { parse_quote!({}) };
    let node = match &p.node {
        Node::Item(Item::Fn(f)) => Node::Item(Item::Fn(syn::ItemFn {
            attrs: f.attrs.clone(),
            modifiers: f.modifiers.clone(),
            vis: f.vis.clone(),
            sig: f.sig.clone(),
            block: Box::new(empty()),
        })),
        Node::ImplFn(f) => Node::ImplFn(syn::ImplItemFn {
            attrs: f.attrs.clone(),
            vis: f.vis.clone(),
            modifiers: f.modifiers.clone(),
            sig: f.sig.clone(),
            block: empty(),
        }),
        Node::TraitFn(f) => Node::TraitFn(syn::TraitItemFn {
            attrs: f.attrs.clone(),
            modifiers: f.modifiers.clone(),
            sig: f.sig.clone(),
            default: f.default.as_ref().map(|_| empty()),
            semi_token: f.semi_token,
        }),
        _ => return None,
    };
    Some(Pending {
        id: p.id.clone(),
        name: p.name.clone(),
        module: p.module.clone(),
        file: p.file.clone(),
        node,
        parent: p.parent.clone(),
        self_ty: p.self_ty.clone(),
        impl_ctx: p.impl_ctx.clone(),
        outer_generics: p.outer_generics.clone(),
        lints: p.lints,
    })
}

/// Tokens separated by single spaces, without trailing commas (other than
/// a one-element tuple's), so that neither formatting nor how the tokens
/// were produced (parsed or built) makes a difference.
pub(crate) fn canonical(tokens: TokenStream) -> String {
    fn walk(tokens: TokenStream, parens: bool, out: &mut Vec<String>) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let is_comma = |t: &TokenTree| matches!(t, TokenTree::Punct(p) if p.as_char() == ',');
        let one_tuple = parens && tokens.iter().filter(|t| is_comma(t)).count() == 1;
        for (i, t) in tokens.iter().enumerate() {
            match t {
                TokenTree::Group(g) => {
                    let (open, close) = match g.delimiter() {
                        proc_macro2::Delimiter::Parenthesis => ("(", ")"),
                        proc_macro2::Delimiter::Brace => ("{", "}"),
                        proc_macro2::Delimiter::Bracket => ("[", "]"),
                        proc_macro2::Delimiter::None => ("", ""),
                    };
                    out.push(open.into());
                    let parens = g.delimiter() == proc_macro2::Delimiter::Parenthesis;
                    walk(g.stream(), parens, out);
                    out.push(close.into());
                }
                TokenTree::Punct(p) => {
                    let next = tokens.get(i + 1);
                    let trailing = p.as_char() == ','
                        && match next {
                            None => !one_tuple,
                            Some(TokenTree::Punct(n)) => n.as_char() == '>',
                            _ => false,
                        };
                    if !trailing {
                        out.push(p.as_char().to_string());
                    }
                }
                TokenTree::Ident(i) => out.push(i.to_string()),
                TokenTree::Literal(l) => out.push(l.to_string()),
            }
        }
    }
    let mut out = Vec::new();
    walk(tokens, false, &mut out);
    out.retain(|t| !t.is_empty());
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::canonical;

    #[test]
    fn canonical_tokens_ignore_formatting() {
        let c = |s: &str| canonical(s.parse().unwrap());
        assert_eq!(c("Vec<Arc<u8>>"), c("Vec < Arc < u8 > >"));
        assert_eq!(
            c("fn f(a: u8, b: u8,) -> X<A, B,>"),
            c("fn f(a: u8, b: u8) -> X<A, B>")
        );
        assert_ne!(c("(u8,)"), c("(u8)"));
    }
}
