//! What a change to a file's `use` declarations does: which names are
//! imported now or no longer, and which only have another path because the
//! item they name moved. For `stage` pages, where every changed line has to
//! be shown somewhere or staged with an item.

use std::collections::{BTreeSet, HashMap};

use model::{ImportSummary, Kind, Status};
use quote::ToTokens;

/// A name that a `use` declaration imports.
struct Leaf {
    /// The lines of its declaration (1-based, inclusive).
    decl: (usize, usize),
    /// The module that imports it.
    module: String,
    /// The path it imports, from the crate's root.
    path: String,
    /// The path as written, without the last segment.
    from: String,
    /// The name as shown: `Foo`, `Foo as Bar` or `foo::*`.
    name: String,
    /// The attributes of the declaration, such as `#[cfg(test)]`.
    attrs: String,
    /// Without any `pub`.
    private: bool,
}

/// The names that both versions of a file import, and how they differ.
pub struct Imports {
    /// In the base and in the head.
    leaves: [Vec<Leaf>; 2],
    /// For each of them: whether the other version imports it, too.
    kept: [Vec<bool>; 2],
    /// For each name of the base: the name of the head that is the same
    /// item at the place it moved to, and that item.
    moved: Vec<Option<(usize, String)>>,
}

impl Imports {
    /// `texts` are the base and head version of the file at `path`.
    pub fn new(path: &str, items: &[&model::Item], texts: (&str, &str)) -> Self {
        let modules: BTreeSet<&str> = (items.iter())
            .filter(|it| it.info.kind == Kind::Mod)
            .map(|it| it.info.id.as_str())
            .collect();
        let leaves = [(0, texts.0), (1, texts.1)].map(|(side, text)| {
            file_module(items, path, side)
                .map(|m| leaves(text, &m.info.id, &modules))
                .unwrap_or_default()
        });
        let same = |a: &Leaf, b: &Leaf| {
            (&a.module, &a.path, &a.name, &a.attrs, a.private)
                == (&b.module, &b.path, &b.name, &b.attrs, b.private)
        };
        let kept = [0, 1].map(|side: usize| {
            (leaves[side].iter())
                .map(|a| leaves[1 - side].iter().any(|b| same(a, b)))
                .collect::<Vec<bool>>()
        });
        // The head items by their base ids.
        let moved_to: HashMap<&str, &str> = (items.iter())
            .filter_map(|it| Some((it.changes.moved_from.as_deref()?, it.info.id.as_str())))
            .collect();
        // What a name refers to in the file's items: an item can be
        // imported through a re-export.
        let refers = |name: &str, id: &str| {
            (items.iter())
                .filter(|it| it.status != Status::Removed && it.info.file == path)
                .flat_map(|it| [&it.info.sig_refs, &it.info.body_refs])
                .any(|refs| refs.get(name).is_some_and(|r| r.id.as_deref() == Some(id)))
        };
        let moved = (leaves[0].iter().enumerate())
            .map(|(i, a)| {
                if kept[0][i] {
                    return None;
                }
                let id = *moved_to.get(a.path.as_str())?;
                let j = (leaves[1].iter().enumerate()).position(|(j, b)| {
                    !kept[1][j]
                        && (&a.module, &a.name, &a.attrs, a.private)
                            == (&b.module, &b.name, &b.attrs, b.private)
                        && (b.path == id || refers(&b.name, id))
                })?;
                Some((j, id.to_string()))
            })
            .collect();
        Imports {
            leaves,
            kept,
            moved,
        }
    }

    /// The names of the declarations at `lines` (side and line number) that
    /// the other version doesn't import the same way, by side. `None` if
    /// one of the lines is in no declaration or in a `pub use`, which can
    /// change the public API.
    fn changed_at(&self, lines: &[(usize, usize)]) -> Option<[Vec<usize>; 2]> {
        let mut out: [BTreeSet<usize>; 2] = Default::default();
        for &(side, line) in lines {
            let mut any = false;
            for (i, leaf) in self.leaves[side].iter().enumerate() {
                if leaf.decl.0 <= line && line <= leaf.decl.1 {
                    any = true;
                    if !leaf.private {
                        return None;
                    }
                    if !self.kept[side][i] {
                        out[side].insert(i);
                    }
                }
            }
            if !any {
                return None;
            }
        }
        Some(out.map(|s| s.into_iter().collect()))
    }

    /// The items that moved and whose private imports at `lines` follow
    /// them, and whether that is all that changed there.
    pub fn moved_at(&self, lines: &[(usize, usize)]) -> (BTreeSet<String>, bool) {
        let Some([old, new]) = self.changed_at(lines) else {
            return Default::default();
        };
        let mut ids = BTreeSet::new();
        let mut all = true;
        for i in old {
            match &self.moved[i] {
                Some((_, id)) => _ = ids.insert(id.clone()),
                None => all = false,
            }
        }
        for j in new {
            match self.moved.iter().flatten().find(|m| m.0 == j) {
                Some((_, id)) => _ = ids.insert(id.clone()),
                None => all = false,
            }
        }
        all &= !ids.is_empty();
        (ids, all)
    }

    /// The names (as the code uses them) that the imports at `lines` no
    /// longer have, if nothing else changed there and they are private.
    pub fn removed_at(&self, lines: &[(usize, usize)]) -> Option<Vec<&str>> {
        let s = self.summary(lines)?;
        if s.removed.is_empty()
            || !(s.added.is_empty() && s.repathed.is_empty() && s.edited.is_empty())
        {
            return None;
        }
        let [old, _] = self.changed_at(lines)?;
        Some(
            (old.iter())
                .map(|&i| self.leaves[0][i].name.as_str())
                .map(|n| n.rsplit_once(" as ").map_or(n, |(_, new)| new))
                .collect(),
        )
    }

    /// What changed at `lines`, if they are all in private imports.
    pub fn summary(&self, lines: &[(usize, usize)]) -> Option<ImportSummary> {
        let [old, new] = self.changed_at(lines)?;
        if lines.is_empty() {
            return None;
        }
        let mut out = ImportSummary::default();
        let push = |list: &mut Vec<String>, name: &str| {
            if !list.iter().any(|n| n == name) {
                list.push(name.to_string());
            }
        };
        // The same name in the other version, if that one is changed, too.
        let other = |side: usize, i: usize| {
            let a = &self.leaves[side][i];
            (self.leaves[1 - side].iter().zip(&self.kept[1 - side]))
                .find(|(b, kept)| !**kept && b.module == a.module && b.name == a.name)
                .map(|(b, _)| b)
        };
        for j in new {
            let b = &self.leaves[1][j];
            match other(1, j) {
                None => push(&mut out.added, &b.name),
                Some(a) if a.path == b.path => push(&mut out.edited, &b.name),
                Some(_) => {
                    let entry = (b.name.clone(), b.from.clone());
                    if !out.repathed.contains(&entry) {
                        out.repathed.push(entry);
                    }
                }
            }
        }
        for i in old {
            match other(0, i) {
                None => push(&mut out.removed, &self.leaves[0][i].name),
                // Listed above, unless its new line is staged elsewhere.
                Some(b) if is_listed(&out, &b.name) => {}
                Some(b) if b.path == self.leaves[0][i].path => push(&mut out.edited, &b.name),
                Some(b) => out.repathed.push((b.name.clone(), b.from.clone())),
            }
        }
        Some(out)
    }
}

fn is_listed(s: &ImportSummary, name: &str) -> bool {
    s.edited.iter().any(|n| n == name) || s.repathed.iter().any(|(n, _)| n == name)
}

/// The module that a file is, in the base (side 0) or the head (side 1).
pub fn file_module<'a>(
    items: &[&'a model::Item],
    path: &str,
    side: usize,
) -> Option<&'a model::Item> {
    items
        .iter()
        .copied()
        .filter(|it| it.info.kind == Kind::Mod)
        .filter(|it| match side {
            0 => {
                it.status != Status::Added && it.old_file.as_ref().unwrap_or(&it.info.file) == path
            }
            _ => it.status != Status::Removed && it.info.file == path,
        })
        .min_by_key(|it| it.info.id.len())
}

/// The names that a file imports, also in its inline modules. `modules`
/// are the ids of all modules, `module` is that of the file.
fn leaves(text: &str, module: &str, modules: &BTreeSet<&str>) -> Vec<Leaf> {
    let mut out = Vec::new();
    if let Ok(file) = syn::parse_file(text) {
        walk(&file.items, module, modules, &mut out);
    }
    out
}

fn walk(items: &[syn::Item], module: &str, modules: &BTreeSet<&str>, out: &mut Vec<Leaf>) {
    use syn::spanned::Spanned;
    for item in items {
        match item {
            syn::Item::Use(u) => {
                let mut names = Vec::new();
                tree(&u.tree, &mut Vec::new(), &mut names);
                let attrs: String = (u.attrs.iter())
                    .map(|a| a.to_token_stream().to_string())
                    .collect();
                for (segments, name) in names {
                    let (from, last) = match segments.split_last() {
                        Some((last, from)) => (from, last),
                        None => continue,
                    };
                    let global = u.leading_colon.is_some();
                    let name = match last.as_str() {
                        "*" => format!("{}::*", from.last().map_or("", String::as_str)),
                        _ => name,
                    };
                    out.push(Leaf {
                        decl: (u.span().start().line, u.span().end().line),
                        module: module.to_string(),
                        path: match global {
                            true => segments.join("::"),
                            false => absolute(&segments, module, modules),
                        },
                        from: from.join("::"),
                        name,
                        attrs: attrs.clone(),
                        private: matches!(u.vis, syn::Visibility::Inherited),
                    });
                }
            }
            syn::Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    walk(inner, &format!("{module}::{}", m.ident), modules, out);
                }
            }
            _ => {}
        }
    }
}

/// The path of each name of a `use` tree, by segments, and the name as
/// shown.
fn tree(t: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<(Vec<String>, String)>) {
    // `a::{self}` imports `a`.
    let path = |prefix: &[String], ident: &syn::Ident| {
        let mut p = prefix.to_vec();
        if ident != "self" || p.is_empty() {
            p.push(ident.to_string());
        }
        p
    };
    match t {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            tree(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let p = path(prefix, &n.ident);
            let name = p.last().cloned().unwrap_or_default();
            out.push((p, name));
        }
        syn::UseTree::Rename(r) => {
            let p = path(prefix, &r.ident);
            let name = format!("{} as {}", p.last().map_or("", String::as_str), r.rename);
            out.push((p, name));
        }
        syn::UseTree::Glob(_) => {
            let mut p = prefix.clone();
            p.push("*".into());
            out.push((p, "*".into()));
        }
        syn::UseTree::Group(g) => g.items.iter().for_each(|t| tree(t, prefix, out)),
    }
}

/// A path in a `use` declaration of `module`, from the crate's root.
fn absolute(segments: &[String], module: &str, modules: &BTreeSet<&str>) -> String {
    let mut base: Vec<&str> = module.split("::").collect();
    let mut rest = segments;
    match segments.first().map(String::as_str) {
        Some("crate") => {
            base.truncate(1);
            rest = &segments[1..];
        }
        Some("self") => rest = &segments[1..],
        Some("super") => {}
        // A module next to the declaration, else another crate.
        Some(first) if modules.contains(format!("{module}::{first}").as_str()) => {}
        _ => base.clear(),
    }
    while let Some((first, r)) = rest.split_first()
        && first == "super"
        && !base.is_empty()
    {
        base.pop();
        rest = r;
    }
    base.extend(rest.iter().map(String::as_str));
    base.join("::")
}
