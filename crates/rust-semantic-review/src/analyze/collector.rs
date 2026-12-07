//! Resolving the paths inside an item.

use super::{
    Analyzer, CallSite, LineCol, Ns, Res,
    aliases::Aliases,
    syntax::{flatten_use, path_segments},
};
use model::Ref;
use proc_macro2::TokenStream;
use std::collections::{BTreeMap, BTreeSet};
use syn::visit_mut::{self, VisitMut};
use syn::{Attribute, Expr, Item, Visibility};

/// Walks a syntax tree, resolving every path. With `normalize`, paths are
/// shortened to the name a reader needs (`crate::a::Foo` → `Foo`).
///
/// Only certain resolutions are recorded: names that could refer to a
/// local variable, a generic parameter or an item declared inside the
/// body are left alone, and a name that resolves differently in two places
/// of one item is not linked at all.
pub(super) struct Collector<'a> {
    an: &'a Analyzer,
    module: &'a str,
    self_ty: Option<&'a str>,
    normalize: bool,
    pub(super) refs: BTreeMap<String, Ref>,
    /// Display keys that resolved to different targets.
    ambiguous: BTreeSet<String>,
    /// Items referred to (outside macro invocations).
    pub(super) targets: BTreeSet<String>,
    /// Names bound locally or as generic parameters.
    shadowed: std::collections::HashSet<String>,
    /// `use` declarations inside the body, see [`Bindings::imports`].
    imports: Vec<(Option<String>, Vec<String>)>,
    pub(super) sites: Vec<CallSite>,
    in_macro: bool,
    /// Resolved paths by the source position of their first segment.
    pub(super) pos_refs: BTreeMap<String, Ref>,
    /// Paths outside the analyzed crates, by the position of their last
    /// segment.
    pub(super) ext_sites: BTreeMap<String, LineCol>,
    /// Write every resolved path out in full and replace local type
    /// aliases with what they stand for (see [`Aliases`]), instead of
    /// shortening paths.
    aliases: Option<&'a Aliases<'a>>,
    /// An alias was replaced.
    pub(super) expanded_alias: bool,
}

impl<'a> Collector<'a> {
    pub(super) fn new(
        an: &'a Analyzer,
        module: &'a str,
        self_ty: Option<&'a str>,
        normalize: bool,
    ) -> Self {
        Collector {
            an,
            module,
            self_ty,
            normalize,
            refs: BTreeMap::new(),
            ambiguous: BTreeSet::new(),
            targets: BTreeSet::new(),
            shadowed: Default::default(),
            imports: Vec::new(),
            sites: Vec::new(),
            in_macro: false,
            pos_refs: BTreeMap::new(),
            ext_sites: BTreeMap::new(),
            aliases: None,
            expanded_alias: false,
        }
    }

    /// A collector that writes paths out in full and expands the type
    /// aliases of `aliases`, for comparing what a signature means rather
    /// than how it is written.
    pub(super) fn expanding(
        an: &'a Analyzer,
        module: &'a str,
        self_ty: Option<&'a str>,
        aliases: &'a Aliases<'a>,
    ) -> Self {
        let mut c = Collector::new(an, module, self_ty, false);
        c.aliases = Some(aliases);
        c
    }

    /// What a path in a type stands for if it names one of the expanded
    /// aliases: the alias's type, with its paths written out in full.
    fn alias_type(&mut self, path: &syn::Path) -> Option<syn::Type> {
        let aliases = self.aliases?;
        if path
            .segments
            .iter()
            .any(|s| !matches!(s.arguments, syn::PathArguments::None))
        {
            return None;
        }
        let res = self.resolve(&path_segments(path), Some(Ns::Type))?;
        let ty = aliases.expand(&res.id?)?;
        self.expanded_alias = true;
        Some(ty)
    }

    pub(super) fn shadow(&mut self, names: impl IntoIterator<Item = String>) {
        self.shadowed.extend(names);
    }

    /// Adds the bindings and imports of the body.
    pub(super) fn bind(&mut self, bindings: Bindings) {
        self.imports.extend(bindings.imports);
        self.shadow(bindings.names);
        // A bare name in a pattern that names a constant, a unit struct or
        // a unit variant (`None => ..`) matches against it instead of
        // binding a new variable.
        let bare: Vec<String> = bindings
            .bare
            .into_iter()
            .filter(|name| !self.names_pattern_value(name))
            .collect();
        self.shadow(bare);
    }

    /// Whether a bare name in a pattern refers to an item instead of
    /// binding a variable: it resolves in the value name space to
    /// something other than a function. Of the items outside the analyzed
    /// crates only the kind is unknown; there, only a capitalized name
    /// (`None`, `MAX`) is taken as such an item.
    fn names_pattern_value(&self, name: &str) -> bool {
        let segs = [name.to_string()];
        let Some(res) = self.resolve(&segs, Some(Ns::Value)) else {
            return false;
        };
        match res.id.as_ref().and_then(|id| self.an.kinds.get(id)) {
            Some(kind) => !kind.is_callable(),
            None => name.starts_with(|c: char| c.is_uppercase()),
        }
    }

    /// Whether a path names a local binding. Only a single name can: in
    /// `files::f`, `files` is a module even if a local `files` exists.
    fn is_local(&self, segs: &[String]) -> bool {
        segs.len() == 1 && self.shadowed.contains(&segs[0])
    }

    /// Resolves a path unless it names a local binding.
    fn resolve(&self, segs: &[String], ns: Option<Ns>) -> Option<Res> {
        if segs.is_empty() || self.is_local(segs) {
            return None;
        }
        if segs.len() == 1 && matches!(segs[0].as_str(), "self" | "crate" | "super") {
            return None;
        }
        self.an
            .resolve_with_imports(self.module, &self.imports, segs, self.self_ty, ns)
    }

    /// The analyzed struct with named fields that the path of a struct
    /// expression or pattern names (`Task`, `Self`).
    fn struct_of(&self, path: &syn::Path) -> Option<String> {
        let segs = path_segments(path);
        if self.is_local(&segs) {
            return None;
        }
        let id = self.resolve(&segs, Some(Ns::Type))?.id?;
        self.an.struct_fields.contains_key(&id).then_some(id)
    }

    /// Links the named fields of struct `ty` in a struct expression or
    /// pattern to the struct, at the position of each field's name.
    fn field_refs<'m>(
        &mut self,
        ty: Option<String>,
        members: impl Iterator<Item = &'m syn::Member>,
    ) {
        let Some(ty) = ty else {
            return;
        };
        for member in members {
            let syn::Member::Named(ident) = member else {
                continue;
            };
            let name = ident.to_string();
            let pos = ident.span().start();
            if pos.line == 0 || !self.an.struct_fields[&ty].contains(&name) {
                continue;
            }
            self.pos_refs.insert(
                format!("{}:{}", pos.line, pos.column),
                Ref {
                    id: Some(ty.clone()),
                    path: format!("{ty}::{name}"),
                    member: Some(name),
                },
            );
        }
    }

    fn handle_path(&mut self, path: &mut syn::Path, ns: Option<Ns>) {
        let segs = path_segments(path);
        let Some(res) = self.resolve(&segs, ns) else {
            return;
        };
        let start = res.display_start.min(segs.len() - 1);
        let r = Ref {
            id: res.id.clone(),
            path: res.path.clone(),
            member: None,
        };
        if let Some(first) = path.segments.first() {
            let pos = first.ident.span().start();
            if pos.line > 0 {
                self.pos_refs
                    .insert(format!("{}:{}", pos.line, pos.column), r.clone());
            }
        }
        if r.id.is_none()
            && !self.in_macro
            && let Some(last) = path.segments.last()
        {
            let pos = last.ident.span().start();
            if pos.line > 0 {
                self.ext_sites.entry(r.path.clone()).or_insert(pos.into());
            }
        }
        if self.normalize && start > 0 {
            path.leading_colon = None;
            path.segments = path.segments.iter().skip(start).cloned().collect();
        }
        // Arguments of a segment other than the last would be lost.
        let inner_args = path
            .segments
            .iter()
            .rev()
            .skip(1)
            .any(|s| !s.arguments.is_none());
        if self.aliases.is_some()
            && !inner_args
            && let Ok(mut full) = syn::parse_str::<syn::Path>(&r.path)
            && let (Some(last), Some(args)) = (
                full.segments.last_mut(),
                path.segments.last().map(|s| s.arguments.clone()),
            )
        {
            last.arguments = args;
            *path = full;
        }
        let key = segs[start..].join("::");
        match self.refs.get(&key) {
            _ if self.ambiguous.contains(&key) => {}
            Some(existing) if existing.path != r.path => {
                self.refs.remove(&key);
                self.ambiguous.insert(key);
            }
            _ => {
                self.refs.insert(key, r);
            }
        }
        // Inside a macro, a function's path may be part of a call that only
        // type information can confirm (see `semantic`); any other item
        // named there is used.
        if let Some(id) = res.id
            && (!self.in_macro || !self.an.kinds.get(&id).is_some_and(|k| k.is_callable()))
        {
            self.targets.insert(id);
        }
    }

    fn visit_macro_tokens(&mut self, tokens: &TokenStream) {
        use syn::parse::Parser;
        let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        let normalize = std::mem::replace(&mut self.normalize, false);
        let in_macro = std::mem::replace(&mut self.in_macro, true);
        if let Ok(exprs) = parser.parse2(tokens.clone()) {
            self.visit_format_captures(&exprs);
            for mut expr in exprs {
                match &mut expr {
                    // The name of a named argument is no path.
                    Expr::Assign(a) if named_arg(a).is_some() => self.visit_expr_mut(&mut a.right),
                    _ => self.visit_expr_mut(&mut expr),
                }
            }
        } else if let Ok(mut block) = syn::parse2::<syn::Block>(quote::quote!({ #tokens })) {
            self.visit_block_mut(&mut block);
        }
        self.normalize = normalize;
        self.in_macro = in_macro;
    }

    /// Resolves the names that string literal arguments of a macro call
    /// capture as format arguments (`format!("{API}/x")`), except the
    /// call's named arguments (`t = …`).
    fn visit_format_captures(&mut self, args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>) {
        let named: Vec<String> = args
            .iter()
            .filter_map(|a| match a {
                Expr::Assign(a) => named_arg(a).map(|i| i.to_string()),
                _ => None,
            })
            .collect();
        for arg in args {
            let Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(lit),
                ..
            }) = arg
            else {
                continue;
            };
            for name in format_captures(&lit.value()) {
                if named.contains(&name) {
                    continue;
                }
                // Not a keyword (`{self}`) or otherwise invalid.
                let Ok(mut ident) = syn::parse_str::<syn::Ident>(&name) else {
                    continue;
                };
                ident.set_span(lit.span());
                let mut path = syn::Path::from(ident);
                self.handle_path(&mut path, Some(Ns::Value));
            }
        }
    }
}

/// The name of a named macro argument (`t = x` in `format!("{t}", t = x)`).
fn named_arg(a: &syn::ExprAssign) -> Option<&syn::Ident> {
    match &*a.left {
        Expr::Path(p) => p.path.get_ident(),
        _ => None,
    }
}

/// The names a format string captures: `{name}`, `{name:?}` and the
/// `width$` and `precision$` of a format spec (`{:>w$.p$}`).
fn format_captures(s: &str) -> Vec<String> {
    let is_name = |n: &str| {
        n.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && n.chars().all(|c| c.is_alphanumeric() || c == '_')
            && n != "_"
    };
    let mut names = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(['{', '}']) {
        // `{{` and `}}` are escaped braces.
        if rest[i..].starts_with("{{") || rest[i..].starts_with("}}") {
            rest = &rest[i + 2..];
            continue;
        }
        if rest[i..].starts_with('}') {
            rest = &rest[i + 1..];
            continue;
        }
        let Some(end) = rest[i..].find('}') else {
            break;
        };
        let inner = &rest[i + 1..i + end];
        let (arg, spec) = inner.split_once(':').unwrap_or((inner, ""));
        let arg = arg.trim();
        if is_name(arg) {
            names.push(arg.to_string());
        }
        // Every part but the last is followed by `$`.
        let parts: Vec<&str> = spec.split('$').collect();
        for part in &parts[..parts.len() - 1] {
            let tail = part
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("");
            if is_name(tail) {
                names.push(tail.to_string());
            }
        }
        rest = &rest[i + end + 1..];
    }
    names
}

impl VisitMut for Collector<'_> {
    fn visit_attribute_mut(&mut self, _: &mut Attribute) {}

    fn visit_visibility_mut(&mut self, _: &mut Visibility) {}

    /// Items nested in a body are not part of it.
    fn visit_item_mut(&mut self, _: &mut Item) {}

    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        visit_mut::visit_path_mut(self, path);
        self.handle_path(path, None);
    }

    fn visit_type_mut(&mut self, ty: &mut syn::Type) {
        if let syn::Type::Path(tp) = ty
            && tp.qself.is_none()
            && let Some(expanded) = self.alias_type(&tp.path)
        {
            *ty = expanded;
            return;
        }
        visit_mut::visit_type_mut(self, ty);
    }

    fn visit_type_path_mut(&mut self, tp: &mut syn::TypePath) {
        if let Some(q) = &mut tp.qself {
            self.visit_type_mut(&mut q.ty);
            return;
        }
        visit_mut::visit_path_mut(self, &mut tp.path);
        self.handle_path(&mut tp.path, Some(Ns::Type));
    }

    fn visit_expr_path_mut(&mut self, ep: &mut syn::ExprPath) {
        if let Some(q) = &mut ep.qself {
            self.visit_type_mut(&mut q.ty);
            return;
        }
        visit_mut::visit_path_mut(self, &mut ep.path);
        self.handle_path(&mut ep.path, Some(Ns::Value));
    }

    fn visit_expr_struct_mut(&mut self, e: &mut syn::ExprStruct) {
        if let Some(q) = &mut e.qself {
            self.visit_type_mut(&mut q.ty);
        } else {
            // Resolved before visiting, which may shorten the path.
            let ty = self.struct_of(&e.path);
            self.field_refs(ty, e.fields.iter().map(|f| &f.member));
            visit_mut::visit_path_mut(self, &mut e.path);
            self.handle_path(&mut e.path, Some(Ns::Type));
        }
        for field in e.fields.iter_mut() {
            self.visit_expr_mut(&mut field.expr);
        }
        if let Some(rest) = &mut e.rest {
            self.visit_expr_mut(rest);
        }
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        let tokens = mac.tokens.clone();
        self.visit_macro_tokens(&tokens);
    }

    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        // Resolve before visiting, which may shorten the path.
        let site = match &*call.func {
            Expr::Path(p) if p.qself.is_none() => {
                let segs = path_segments(&p.path);
                (!self.is_local(&segs)).then(|| {
                    let res = self.resolve(&segs, Some(Ns::Value));
                    let target = res
                        .as_ref()
                        .and_then(|r| r.id.clone())
                        .filter(|id| self.an.kinds.get(id).is_some_and(|k| k.is_callable()));
                    let pos = p.path.segments.last().unwrap().ident.span().start().into();
                    let path_start = p.path.segments.first().unwrap().ident.span().start().into();
                    CallSite {
                        pos,
                        path_start: Some(path_start),
                        method: false,
                        in_macro: self.in_macro,
                        // Resolved outside the analyzed items (e.g. `Some(..)`)
                        // or to a constructor: known, but not a call target.
                        known: res.is_some(),
                        target,
                    }
                })
            }
            _ => None,
        };
        visit_mut::visit_expr_call_mut(self, call);
        if let Some(site) = site {
            self.sites.push(site);
        }
    }

    /// A struct pattern (`Task { id, .. }`) names the fields of its struct.
    fn visit_pat_struct_mut(&mut self, p: &mut syn::PatStruct) {
        if p.qself.is_none() {
            let ty = self.struct_of(&p.path);
            self.field_refs(ty, p.fields.iter().map(|f| &f.member));
        }
        visit_mut::visit_pat_struct_mut(self, p);
    }

    /// A field of `self` (`self.tasks`) links to the struct it is in, if
    /// that is one of the analyzed structs. Other field accesses need the
    /// type of the expression before the `.`, which only type inference
    /// knows.
    fn visit_expr_field_mut(&mut self, e: &mut syn::ExprField) {
        visit_mut::visit_expr_field_mut(self, e);
        let (Expr::Path(base), syn::Member::Named(ident), Some(ty)) =
            (&*e.base, &e.member, self.self_ty)
        else {
            return;
        };
        let name = ident.to_string();
        if !base.path.is_ident("self")
            || !self
                .an
                .struct_fields
                .get(ty)
                .is_some_and(|f| f.contains(&name))
        {
            return;
        }
        let pos = ident.span().start();
        if pos.line > 0 {
            self.pos_refs.insert(
                format!("{}:{}", pos.line, pos.column),
                Ref {
                    id: Some(ty.to_string()),
                    path: format!("{ty}::{name}"),
                    member: Some(name),
                },
            );
        }
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
        visit_mut::visit_expr_method_call_mut(self, call);
        // Which method is called depends on the receiver's type: only type
        // inference (rust-analyzer) can tell.
        self.sites.push(CallSite {
            pos: call.method.span().start().into(),
            method: true,
            in_macro: self.in_macro,
            known: false,
            target: None,
            path_start: None,
        });
    }
}

/// Names bound in patterns (parameters, `let`, closures, `match` arms) and
/// items declared inside a body, and the body's `use` declarations.
#[derive(Default)]
pub(super) struct Bindings {
    pub(super) names: Vec<String>,
    /// Names in patterns without `ref`, `mut` or `@`: bindings unless they
    /// name a constant or unit item (`None`), see [`Collector::bind`].
    pub(super) bare: Vec<String>,
    /// Flattened `use` entries: the name each brings into scope (`None`
    /// for a glob) and its path.
    pub(super) imports: Vec<(Option<String>, Vec<String>)>,
}

impl<'ast> syn::visit::Visit<'ast> for Bindings {
    fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
        let name = p.ident.to_string();
        if p.by_ref.is_none() && p.mutability.is_none() && p.subpat.is_none() {
            self.bare.push(name);
        } else {
            self.names.push(name);
        }
        syn::visit::visit_pat_ident(self, p);
    }

    fn visit_item(&mut self, item: &'ast Item) {
        let ident = match item {
            Item::Fn(i) => Some(&i.sig.ident),
            Item::Struct(i) => Some(&i.ident),
            Item::Enum(i) => Some(&i.ident),
            Item::Union(i) => Some(&i.ident),
            Item::Const(i) => Some(&i.ident),
            Item::Static(i) => Some(&i.ident),
            Item::Type(i) => Some(&i.ident),
            Item::Trait(i) => Some(&i.ident),
            Item::Mod(i) => Some(&i.ident),
            _ => None,
        };
        self.names.extend(ident.map(|i| i.to_string()));
        // An import brings a name into scope instead of hiding it.
        if let Item::Use(u) = item {
            flatten_use(&u.tree, Vec::new(), &mut self.imports);
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        use syn::parse::Parser;
        let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        if let Ok(exprs) = parser.parse2(mac.tokens.clone()) {
            for expr in &exprs {
                self.visit_expr(expr);
            }
        } else {
            let tokens = &mac.tokens;
            if let Ok(block) = syn::parse2::<syn::Block>(quote::quote!({ #tokens })) {
                self.visit_block(&block);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_captures;

    #[test]
    fn format_string_captures() {
        assert_eq!(format_captures("{API}{path}"), ["API", "path"]);
        assert_eq!(format_captures("{} {0} {x:?} {{y}} }}"), ["x"]);
        assert_eq!(format_captures("{:>w$.p$} {v:.*}"), ["w", "p", "v"]);
        assert_eq!(format_captures("{ _ } {r#type}"), Vec::<String>::new());
    }
}
