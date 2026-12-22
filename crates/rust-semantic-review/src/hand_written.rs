//! Whether a hand-written trait impl stands in for a dropped `#[derive]`:
//! the same trait, for at least the types that the derive covered.

use crate::analyze::ItemData;
use model::Kind;
use quote::ToTokens;
use std::collections::{BTreeSet, HashMap, HashSet};
use syn::visit_mut::{self, VisitMut};

/// The derives of the standard library, with the traits that each trait
/// implies.
const STD: &[(&str, &str, &[&str])] = &[
    ("Clone", "core::clone::Clone", &[]),
    ("Copy", "core::marker::Copy", &["core::clone::Clone"]),
    ("Debug", "core::fmt::Debug", &[]),
    ("Default", "core::default::Default", &[]),
    ("Eq", "core::cmp::Eq", &["core::cmp::PartialEq"]),
    ("Hash", "core::hash::Hash", &[]),
    (
        "Ord",
        "core::cmp::Ord",
        &[
            "core::cmp::Eq",
            "core::cmp::PartialEq",
            "core::cmp::PartialOrd",
        ],
    ),
    ("PartialEq", "core::cmp::PartialEq", &[]),
    (
        "PartialOrd",
        "core::cmp::PartialOrd",
        &["core::cmp::PartialEq"],
    ),
];

/// A trait impl written out in the head.
struct HandWritten {
    /// Its header with every name written out in full.
    header: Option<String>,
    source: String,
    /// The trait is one of the analyzed crates.
    local_trait: bool,
}

/// The head's hand-written trait impls, by the id of the type and the last
/// segment of the trait's path (`Debug`).
#[derive(Default)]
pub struct Impls(HashMap<(String, String), Vec<HandWritten>>);

/// What became of a trait whose derive was dropped.
#[derive(Debug, PartialEq)]
pub enum Replacement {
    /// No impl of the trait.
    None,
    /// An impl that covers all that the derive did.
    Full,
    /// An impl that may cover less, and why.
    Unsure(&'static str),
}

const UNREAD: &str = "whether the impl covers the same types couldn't be read";

impl Impls {
    pub fn new<'a>(items: impl Iterator<Item = &'a ItemData>) -> Self {
        let mut impls = Self::default();
        for i in items {
            if i.info.kind != Kind::Impl || i.info.test_only {
                continue;
            }
            let (Some(ty), Some(tr)) = (&i.info.self_ty, &i.info.trait_ref) else {
                continue;
            };
            impls
                .0
                .entry((ty.clone(), last_segment(&tr.path).to_string()))
                .or_default()
                .push(HandWritten {
                    header: i.expanded.as_ref().and_then(|e| e.code.clone()),
                    source: i.source.clone(),
                    local_trait: tr.id.is_some(),
                });
        }
        impls
    }

    /// Whether an impl replaces `derive`, as written in the base's version
    /// `b` of the type, for the head's version `h`.
    pub fn replacement(&self, derive: &str, b: &ItemData, h: &ItemData) -> Replacement {
        let key = (h.info.id.clone(), last_segment(derive).to_string());
        let mut found = Replacement::None;
        for i in self.0.get(&key).into_iter().flatten() {
            match i.replaces(derive, b, h) {
                Replacement::Full => return Replacement::Full,
                Replacement::None => {}
                unsure => found = unsure,
            }
        }
        found
    }
}

impl HandWritten {
    fn replaces(&self, derive: &str, b: &ItemData, h: &ItemData) -> Replacement {
        use Replacement::*;
        let Ok(source) = syn::parse_str::<syn::ItemImpl>(&self.source) else {
            return Unsure(UNREAD);
        };
        if source.modifiers.polarity.is_some() {
            return None;
        }
        // `Debug` is the standard library's derive even where a trait of
        // that name is imported: traits and derives are separate names.
        let std = STD
            .iter()
            .find(|(name, path, _)| derive == *name || core_path(derive) == *path);
        if std.is_some() && self.local_trait {
            return None;
        }
        let code = self.header.as_ref().map(|c| format!("{c} {{}}"));
        let Some(mut imp) = code.and_then(|c| syn::parse_str::<syn::ItemImpl>(&c).ok()) else {
            return Unsure(UNREAD);
        };
        CorePaths.visit_item_impl_mut(&mut imp);
        let (Some((trait_path, _)), syn::Type::Path(self_ty)) = (&imp.trait_, &*imp.self_ty) else {
            return Unsure(UNREAD);
        };
        let expected = match std {
            Some((_, path, _)) => Some(path.to_string()),
            _ => b
                .expanded
                .as_ref()
                .and_then(|e| e.derives.get(derive))
                .map(|p| core_path(p)),
        };
        if expected != Some(plain(trait_path)) {
            return Unsure("whether the impl is of the same trait couldn't be told");
        }
        match trait_args(trait_path, &self_ty.path, &imp.generics, std.is_some()) {
            Full => {}
            other => return other,
        }
        let type_cfgs = cfgs_of_type(&h.source);
        if cfgs(&source.attrs).iter().any(|c| !type_cfgs.contains(c)) {
            return Unsure("the impl depends on a `cfg`");
        }
        let code = b.expanded.as_ref().and_then(|e| e.code.as_ref());
        let Some(mut old) = code.and_then(|c| type_generics(c)) else {
            return Unsure(UNREAD);
        };
        CorePaths.visit_generics_mut(&mut old);
        let implied = std.map_or(&[][..], |(_, _, implied)| implied);
        if covers(&old, &imp, trait_path, implied) {
            Full
        } else {
            Unsure("the impl may cover fewer types than the derive did")
        }
    }
}

/// Whether the impl's trait has the arguments that a derive gives it.
fn trait_args(
    trait_path: &syn::Path,
    self_ty: &syn::Path,
    generics: &syn::Generics,
    std: bool,
) -> Replacement {
    let args = trait_path.segments.last().map(|s| &s.arguments);
    let Some(syn::PathArguments::AngleBracketed(args)) = args else {
        return Replacement::Full;
    };
    for a in &args.args {
        match a {
            // `Deserialize<'de>`.
            syn::GenericArgument::Lifetime(l) if l.ident != "static" => {}
            // `PartialEq<Rhs>`: the derive compares the type with itself.
            // `Self` is written out as the type's path without arguments.
            syn::GenericArgument::Type(syn::Type::Path(rhs)) if std => {
                if rhs.path == *self_ty || (plain(&rhs.path) == plain(self_ty) && bare(&rhs.path)) {
                    continue;
                }
                if plain(&rhs.path) == plain(self_ty)
                    || generics.type_params().any(|t| rhs.path.is_ident(&t.ident))
                {
                    return Replacement::Unsure(
                        "the impl may cover fewer types than the derive did",
                    );
                }
                return Replacement::None;
            }
            _ if std => return Replacement::None,
            _ => return Replacement::Unsure(UNREAD),
        }
    }
    Replacement::Full
}

/// Whether the impl is for every instantiation of the type (with the
/// generics `old`) that a derive covers: those that meet the type's own
/// bounds and whose type parameters implement the trait.
fn covers(
    old: &syn::Generics,
    imp: &syn::ItemImpl,
    trait_path: &syn::Path,
    implied: &[&str],
) -> bool {
    let Some(names) = own_names(old, imp) else {
        return false;
    };
    let mut generics = imp.generics.clone();
    let mut trait_path = trait_path.clone();
    let mut rename = Rename(names);
    rename.visit_generics_mut(&mut generics);
    rename.visit_path_mut(&mut trait_path);

    let had = bounds(old);
    let has = bounds(&generics);
    let types: HashSet<String> = old.type_params().map(|t| t.ident.to_string()).collect();
    let trait_bounds: HashSet<String> = [text(&trait_path), spaced(&plain(&trait_path))]
        .into_iter()
        .chain(implied.iter().map(|t| spaced(t)))
        .collect();
    let relaxed = |b: &str| b.starts_with('?');
    has.iter().all(|(ty, bound)| {
        relaxed(bound)
            || had.contains(&(ty.clone(), bound.clone()))
            || (types.contains(ty) && trait_bounds.contains(bound))
    }) && had.iter().all(|b| !relaxed(&b.1) || has.contains(b))
}

/// The type's name for each parameter of the impl, if the impl's self type
/// is the type applied to different parameters of the impl.
fn own_names(old: &syn::Generics, imp: &syn::ItemImpl) -> Option<HashMap<String, String>> {
    let syn::Type::Path(self_ty) = &*imp.self_ty else {
        return None;
    };
    let args: Vec<&syn::GenericArgument> = match &self_ty.path.segments.last()?.arguments {
        syn::PathArguments::AngleBracketed(a) => a.args.iter().collect(),
        syn::PathArguments::None => Vec::new(),
        _ => return None,
    };
    // Lifetimes can be left out.
    let elided = !args
        .iter()
        .any(|a| matches!(a, syn::GenericArgument::Lifetime(_)));
    let params: Vec<String> = old
        .params
        .iter()
        .filter(|p| !(elided && matches!(p, syn::GenericParam::Lifetime(_))))
        .map(param_name)
        .collect();
    if params.len() != args.len() {
        return None;
    }
    let own: HashSet<String> = imp.generics.params.iter().map(param_name).collect();
    let mut names = HashMap::new();
    for (arg, param) in args.into_iter().zip(params) {
        let name = match arg {
            syn::GenericArgument::Lifetime(l) if l.ident == "_" => continue,
            syn::GenericArgument::Lifetime(l) => l.to_string(),
            syn::GenericArgument::Type(syn::Type::Path(p)) => p.path.get_ident()?.to_string(),
            _ => return None,
        };
        if !own.contains(&name) || names.insert(name, param).is_some() {
            return None;
        }
    }
    Some(names)
}

fn param_name(p: &syn::GenericParam) -> String {
    match p {
        syn::GenericParam::Lifetime(l) => l.lifetime.to_string(),
        syn::GenericParam::Type(t) => t.ident.to_string(),
        syn::GenericParam::Const(c) => c.ident.to_string(),
    }
}

/// Every bound, on the parameters or in the `where` clause, as what is
/// bounded and by what.
fn bounds(g: &syn::Generics) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for p in &g.params {
        let name = param_name(p);
        match p {
            syn::GenericParam::Lifetime(l) => {
                out.extend(l.bounds.iter().map(|b| (name.clone(), text(b))))
            }
            syn::GenericParam::Type(t) => {
                out.extend(t.bounds.iter().map(|b| (name.clone(), text(b))))
            }
            syn::GenericParam::Const(_) => {}
        }
    }
    for p in g.where_clause.iter().flat_map(|w| &w.predicates) {
        match p {
            syn::WherePredicate::Lifetime(l) => {
                let name = l.lifetime.to_string();
                out.extend(l.bounds.iter().map(|b| (name.clone(), text(b))))
            }
            syn::WherePredicate::Type(t) => {
                let name = format!("{}{}", text(&t.lifetimes), text(&t.bounded_ty));
                out.extend(t.bounds.iter().map(|b| (name.clone(), text(b))))
            }
            other => {
                out.insert((text(other), String::new()));
            }
        }
    }
    out
}

/// The generics of a struct, enum or union.
fn type_generics(code: &str) -> Option<syn::Generics> {
    match syn::parse_str::<syn::Item>(code).ok()? {
        syn::Item::Struct(i) => Some(i.generics),
        syn::Item::Enum(i) => Some(i.generics),
        syn::Item::Union(i) => Some(i.generics),
        _ => None,
    }
}

fn cfgs(attrs: &[syn::Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("cfg"))
        .map(text)
        .collect()
}

fn cfgs_of_type(source: &str) -> Vec<String> {
    match syn::parse_str::<syn::Item>(source) {
        Ok(syn::Item::Struct(i)) => cfgs(&i.attrs),
        Ok(syn::Item::Enum(i)) => cfgs(&i.attrs),
        Ok(syn::Item::Union(i)) => cfgs(&i.attrs),
        _ => Vec::new(),
    }
}

fn text(t: &impl ToTokens) -> String {
    t.to_token_stream().to_string()
}

/// A plain path as [`text`] prints it.
fn spaced(path: &str) -> String {
    path.replace("::", " :: ")
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// A path without its generic arguments.
fn plain(path: &syn::Path) -> String {
    let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    segments.join("::")
}

/// Whether the path has no generic arguments.
fn bare(path: &syn::Path) -> bool {
    path.segments.iter().all(|s| s.arguments.is_none())
}

/// `std::fmt::Debug` and `core::fmt::Debug` are the same trait.
fn core_path(path: &str) -> String {
    match path.trim_start_matches("::").split_once("::") {
        Some(("std" | "alloc", rest)) => format!("core::{rest}"),
        _ => path.to_string(),
    }
}

/// Writes `std::` and `alloc::` paths as `core::` ones.
struct CorePaths;

impl VisitMut for CorePaths {
    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        if path.segments.len() > 1 {
            let first = &mut path.segments[0].ident;
            if *first == "std" || *first == "alloc" {
                *first = syn::Ident::new("core", first.span());
            }
        }
        visit_mut::visit_path_mut(self, path);
    }
}

/// Renames generic parameters (`T`, `'a`).
struct Rename(HashMap<String, String>);

impl VisitMut for Rename {
    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        if let Some(first) = path.segments.first_mut()
            && let Some(new) = self.0.get(&first.ident.to_string())
        {
            first.ident = syn::Ident::new(new, first.ident.span());
        }
        visit_mut::visit_path_mut(self, path);
    }
    fn visit_type_param_mut(&mut self, t: &mut syn::TypeParam) {
        if let Some(new) = self.0.get(&t.ident.to_string()) {
            t.ident = syn::Ident::new(new, t.ident.span());
        }
        visit_mut::visit_type_param_mut(self, t);
    }
    fn visit_lifetime_mut(&mut self, l: &mut syn::Lifetime) {
        if let Some(new) = self.0.get(&l.to_string()) {
            *l = syn::Lifetime::new(new, l.apostrophe);
        }
    }
}
