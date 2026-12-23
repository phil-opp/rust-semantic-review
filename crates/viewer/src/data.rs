//! The embedded analysis plus derived indexes and privacy rules.

use crate::code::{Seg, esc, esc_name, marked_html};
use model::{ApiLevel, External, Item, ItemInfo, Kind, Output, Status, UseCtx};
use std::collections::HashMap;
use std::ops::Range;

/// New items other than functions start open with up to this many lines.
/// Their definition is already shown above the source.
pub const SMALL_BODY: usize = 20;

/// How much of an item's long unchanged docs to show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocsFold {
    /// All of them, where the docs have room.
    Full,
    /// Their start, fading out, with a toggle to show the rest.
    Folded,
    /// Folded in a canvas card, which remembers whether the reader
    /// showed the rest (`true`).
    Card(bool),
}

pub struct Data {
    pub out: Output,
    /// Callers of each item: (caller id, guessed?).
    pub callers: HashMap<String, Vec<String>>,
    /// Users of each item: (user id, context).
    pub used_by: HashMap<String, Vec<(String, UseCtx)>>,
    /// The items that access each field, by struct and field: as far as
    /// the names in their source say (`source_refs` with a `member`),
    /// sorted.
    field_users: HashMap<String, HashMap<String, Vec<String>>>,
    /// Items listed directly in each module (no associated items).
    pub mod_children: HashMap<String, Vec<String>>,
    /// Whether an item or anything it contains changed.
    touched: HashMap<String, bool>,
    /// Items outside the analyzed crates, shown read-only, by path.
    ext: HashMap<String, Item>,
    /// Modules by each of their public paths.
    mod_by_path: HashMap<String, String>,
    /// Where the PR's review threads are shown.
    pub placement: crate::threads::Placement,
    /// For removed items: the head line of the item that followed them in
    /// the base version (in the same file and module), if one is still
    /// there, to sort them where they were.
    removed_at: HashMap<String, Option<usize>>,
    /// Modules and types that moved with unchanged items.
    pub moves: Vec<crate::moves::Move>,
    /// The items of `moves`.
    moved_along: std::collections::HashSet<String>,
}

/// `m` is `s` or nested inside it.
pub fn within(m: &str, s: &str) -> bool {
    m == s || (m.len() > s.len() + 2 && m.starts_with(s) && m[s.len()..].starts_with("::"))
}

/// Where an item outside the analyzed crates is defined in the
/// repository (`path:line`): a link to it on GitHub on a pull request's
/// page, else the path.
pub fn location_html(d: &Data, location: &str) -> String {
    let (path, line) = match location.rsplit_once(':') {
        Some((p, l)) => (p, l.parse::<usize>().ok()),
        None => (location, None),
    };
    match &d.out.meta.pr {
        Some(pr) => format!(
            r#"<a href="{}" target="_blank" rel="noopener">Defined in <code>{}</code> ↗</a>"#,
            esc(&crate::post::blob_url(
                pr,
                path,
                "RIGHT",
                line.map(|l| (l, l))
            )),
            esc(location)
        ),
        None => format!("Defined in <code>{}</code>.", esc(location)),
    }
}

impl Data {
    pub fn new(out: Output) -> Data {
        let mut callers: HashMap<String, Vec<String>> = HashMap::new();
        let mut used_by: HashMap<String, Vec<(String, UseCtx)>> = HashMap::new();
        let mut mod_children: HashMap<String, Vec<String>> = HashMap::new();
        let mut field_users: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        for item in out.items.values() {
            let i = &item.info;
            for c in &i.calls {
                callers.entry(c.to.clone()).or_default().push(i.id.clone());
            }
            for u in &i.uses {
                used_by
                    .entry(u.to.clone())
                    .or_default()
                    .push((i.id.clone(), u.ctx));
            }
            // A removed item's names are the base's.
            if item.status != Status::Removed {
                for r in i.source_refs.values() {
                    if let (Some(ty), Some(field)) = (&r.id, &r.member)
                        && *ty != i.id
                    {
                        field_users
                            .entry(ty.clone())
                            .or_default()
                            .entry(field.clone())
                            .or_default()
                            .push(i.id.clone());
                    }
                }
            }
            if i.id != i.module && i.parent.is_none() {
                mod_children
                    .entry(i.module.clone())
                    .or_default()
                    .push(i.id.clone());
            }
        }
        let ext = out
            .externals
            .iter()
            .map(|(path, e)| {
                let info = ItemInfo {
                    id: path.clone(),
                    kind: e.kind,
                    name: e.name.clone(),
                    module: e.module.clone(),
                    public: true,
                    sig: e.sig.clone(),
                    docs: e.docs.clone(),
                    ..Default::default()
                };
                let item = Item {
                    info,
                    ..Default::default()
                };
                (path.clone(), item)
            })
            .collect();
        for users in field_users.values_mut().flat_map(|f| f.values_mut()) {
            users.sort();
            users.dedup();
        }
        let mut d = Data {
            out,
            callers,
            used_by,
            field_users,
            mod_children,
            touched: HashMap::new(),
            ext,
            mod_by_path: HashMap::new(),
            placement: Default::default(),
            removed_at: HashMap::new(),
            moves: Vec::new(),
            moved_along: Default::default(),
        };
        // Kept items by file and module: (base line, head line), sorted.
        let mut kept: HashMap<(&str, &str), Vec<(usize, usize)>> = HashMap::new();
        for it in d.out.items.values() {
            if !matches!(it.status, Status::Added | Status::Removed) {
                let file = it.old_file.as_deref().unwrap_or(&it.info.file);
                let old = it.old_line.unwrap_or(it.info.line);
                kept.entry((file, &it.info.module))
                    .or_default()
                    .push((old, it.info.line));
            }
        }
        for list in kept.values_mut() {
            list.sort();
        }
        d.removed_at = d
            .out
            .items
            .values()
            .filter(|it| it.status == Status::Removed)
            .map(|it| {
                let next = kept
                    .get(&(it.info.file.as_str(), it.info.module.as_str()))
                    .and_then(|list| {
                        let i = list.partition_point(|&(old, _)| old <= it.info.line);
                        list.get(i).map(|&(_, new)| new)
                    });
                (it.info.id.clone(), next)
            })
            .collect();
        for it in d.out.items.values() {
            if it.info.kind == Kind::Mod {
                for p in &it.info.public_paths {
                    d.mod_by_path.insert(p.clone(), it.info.id.clone());
                }
            }
        }
        d.touched = d.compute_all_touched();
        d.placement = crate::threads::place(&d);
        d.moves = crate::moves::find(&d);
        d.moved_along = (d.moves.iter())
            .flat_map(|m| m.items.iter().cloned())
            .collect();
        d
    }

    /// Whether each item or anything it contains changed (see
    /// [`changed`]).
    pub fn compute_all_touched(&self) -> HashMap<String, bool> {
        let mut memo = HashMap::new();
        for id in self.out.items.keys() {
            self.compute_touched(id, &mut memo);
        }
        memo
    }

    fn compute_touched(&self, id: &str, memo: &mut HashMap<String, bool>) -> bool {
        if let Some(&t) = memo.get(id) {
            return t;
        }
        memo.insert(id.to_string(), false);
        let Some(it) = self.item(id) else {
            return false;
        };
        let mut r = changed(it);
        if it.info.kind == Kind::Mod {
            if !r {
                r = self
                    .children_of_mod(id)
                    .iter()
                    .any(|c| self.compute_touched(c, memo));
            }
        } else if !r {
            r = it
                .info
                .children
                .iter()
                .any(|c| c != id && self.compute_touched(c, memo));
        }
        memo.insert(id.to_string(), r);
        r
    }

    /// An item of the analyzed crates, or one outside them that the code
    /// names.
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.out.items.get(id).or_else(|| self.ext.get(id))
    }

    /// Whether the item is part of the public API on either side.
    pub fn in_public_api(&self, it: &Item) -> bool {
        it.info.public || !it.changes.exports_removed.is_empty()
    }

    /// Whether `id` is in a library crate. Binaries, tests, examples and
    /// benches (`bin:tool::main`) have no public API.
    pub fn in_library(&self, id: &str) -> bool {
        !id.split("::").next().is_some_and(|root| root.contains(':'))
    }

    /// The path the item is listed under in the public API: where rustdoc
    /// documents it, the first public path (or, if it lost all, the first
    /// one it had).
    pub fn public_path<'a>(&self, it: &'a Item) -> Option<&'a str> {
        it.info
            .public_paths
            .first()
            .or(it.changes.exports_removed.first())
            .map(String::as_str)
    }

    /// The module whose public path contains the item's public path, i.e.
    /// where rustdoc lists it.
    pub fn public_module(&self, it: &Item) -> Option<&str> {
        let (parent, _) = self.public_path(it)?.rsplit_once("::")?;
        self.mod_by_path.get(parent).map(String::as_str)
    }

    /// Whether the item's own definition path is not how the public API
    /// names it (it is re-exported, perhaps renamed, or another crate's).
    pub fn reexported(&self, it: &Item) -> bool {
        if it.info.reexport_of.is_some() {
            return true;
        }
        let def = format!("{}::{}", it.info.module, it.info.name);
        it.info.parent.is_none()
            && it.info.kind != Kind::Mod
            && self.public_path(it).is_some_and(|p| p != def)
    }

    /// Whether the item's crate allows breaking changes (see
    /// `CrateVersion::allow_breaking`).
    pub fn breaking_allowed(&self, it: &Item) -> bool {
        let krate = it.info.id.split("::").next().unwrap_or(&it.info.id);
        self.out
            .meta
            .versions
            .get(krate)
            .is_some_and(|v| v.allow_breaking)
    }

    /// A breaking change in a crate that doesn't allow them.
    pub fn breaks(&self, it: &Item) -> bool {
        it.api
            .as_ref()
            .is_some_and(|a| a.level == ApiLevel::Breaking)
            && !self.breaking_allowed(it)
    }

    /// The item's SemVer label: breaking, non-breaking or "check by hand",
    /// with the reasons on hover. In a crate that allows breaking changes,
    /// "breaking" is muted and says so.
    pub fn api_badge(&self, it: &Item) -> String {
        let Some(api) = &it.api else {
            return String::new();
        };
        if api.level == ApiLevel::Breaking && self.breaking_allowed(it) {
            return format!(
                r#"<span class="api api-allowed" title="{}&#10;&#10;Breaking changes are allowed in this crate (allow-breaking-changes in its Cargo.toml).">breaking (allowed)</span>"#,
                esc(&api.reasons.join("\n").replace('`', ""))
            );
        }
        let icon = match api.level {
            ApiLevel::Breaking => "⚠ ",
            ApiLevel::Unknown => "? ",
            ApiLevel::Compatible => "",
        };
        let mut title = api.reasons.join("\n").replace('`', "");
        if !api.confirmed_by.is_empty() {
            title.push_str(&format!(
                "\nConfirmed by cargo-semver-checks: {}",
                api.confirmed_by.join(", ")
            ));
        }
        format!(
            r#"<span class="api api-{}" title="{}">{icon}{}</span>"#,
            api.level.css(),
            esc(title.trim_start()),
            api.level.label()
        )
    }

    /// Why the item's API change has its label, one line per reason.
    pub fn api_reasons_html(&self, it: &Item) -> String {
        let Some(api) = &it.api else {
            return String::new();
        };
        // Reasons the signature diff's notes already give stay out.
        let noted: Vec<&str> = [&it.sig_diff, &it.sig_diff_public]
            .into_iter()
            .flatten()
            .flat_map(|d| d.notes.iter().map(|n| n.text.as_str()))
            .collect();
        let lines: String = api
            .reasons
            .iter()
            .filter(|r| !noted.contains(&r.as_str()))
            .map(|r| format!("<li>{}</li>", crate::code::note_html(r)))
            .chain((!api.confirmed_by.is_empty()).then(|| {
                format!(
                    r#"<li class="api-confirmed">✓ cargo-semver-checks agrees: {}</li>"#,
                    api.confirmed_by
                        .iter()
                        .map(|l| format!("<code>{}</code>", esc(l)))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }))
            .collect();
        if lines.is_empty() {
            return String::new();
        }
        let css = if api.level == ApiLevel::Breaking && self.breaking_allowed(it) {
            "allowed"
        } else {
            api.level.css()
        };
        format!(r#"<ul class="api-why api-{css}">{lines}</ul>"#)
    }

    /// Public paths gained and lost, marked like other changes.
    pub fn exports_segs(&self, it: &Item) -> Vec<Seg> {
        let c = &it.changes;
        if it.status != Status::Changed {
            return Vec::new();
        }
        let added = c.exports_added.iter().map(|p| {
            Seg::new(
                "m-add",
                format!(
                    r#"<div class="export">Now public as <code>{}</code></div>"#,
                    esc_name(p)
                ),
            )
        });
        let removed = c.exports_removed.iter().map(|p| {
            Seg::new(
                "m-del",
                format!(
                    r#"<div class="export">No longer public as <code><s>{}</s></code></div>"#,
                    esc_name(p)
                ),
            )
        });
        added.chain(removed).collect()
    }

    /// Everything shown about an item's definition, in order, with
    /// neighboring parts that changed the same way under one marker.
    /// `tail`: what follows the docs, such as the source.
    pub fn item_body_html(
        &self,
        it: &Item,
        scope: &str,
        docs: DocsFold,
        tail: impl IntoIterator<Item = Seg>,
    ) -> String {
        use crate::review::Part;
        let mut sig = Vec::new();
        if it.info.kind != Kind::Mod {
            sig = self.sig_segs(it, scope);
        }
        let exports = self.exports_segs(it);
        let docs = self.docs_segs(it, docs);
        // The separate changes to the signature and the docs have their
        // review controls here, where the changes are shown, and not in the
        // source, which folds these lines. One change to both goes around
        // both, and then so do the others.
        let boxed = |parts: &[Part], segs: Vec<Seg>| -> Vec<Seg> {
            let bars: String = crate::review::hunks_of(&it.info.id)
                .iter()
                .filter(|h| parts.contains(&h.part))
                .map(|h| {
                    format!(
                        r#"<div class="hunk-rv">{}{}</div>"#,
                        crate::review::hunk_control(&it.info.id, h),
                        self.hunk_link(it, h)
                    )
                })
                .collect();
            if bars.is_empty() {
                return segs;
            }
            vec![Seg::new(
                "",
                format!(
                    r#"<div class="hunk fhunk hhunk">{bars}{}</div>"#,
                    marked_html(segs)
                ),
            )]
        };
        let both = crate::review::hunks_of(&it.info.id)
            .iter()
            .any(|h| h.part == Part::Header);
        let mut segs = if both {
            boxed(
                &[Part::Signature, Part::Docs, Part::Header],
                sig.into_iter().chain(exports).chain(docs).collect(),
            )
        } else {
            let mut segs = boxed(&[Part::Signature], sig);
            segs.extend(exports);
            segs.extend(boxed(&[Part::Docs], docs));
            segs
        };
        segs.extend(tail);
        marked_html(segs)
    }

    /// A link to a change's first line on GitHub, for its review bar.
    fn hunk_link(&self, it: &Item, h: &crate::review::Hunk) -> String {
        crate::post::github_link(
            self,
            crate::post::hunk_loc(&self.out.files, it, h),
            "gh-link",
            "GitHub ↗",
            "this change",
        )
    }

    /// On a `stage` page: the changes to imports that the item depends on,
    /// which are staged with it: how many, and their diffs under one
    /// heading, per file. Shown inside the item's source, which they fold
    /// with, each file's folded on its own: the source's summary already
    /// counts them, and their lines would push the item's own code apart
    /// from what comes after it.
    pub fn imports_html(&self, it: &Item) -> (usize, String) {
        let mut count = 0;
        let mut html = String::new();
        for f in &self.out.files {
            let mine: Vec<&model::ImportChange> = f
                .imports
                .iter()
                .filter(|imp| imp.items.contains(&it.info.id))
                .collect();
            if mine.is_empty() {
                continue;
            }
            count += mine.len();
            let mut others: Vec<&String> = mine
                .iter()
                .flat_map(|imp| &imp.items)
                .filter(|o| **o != it.info.id)
                .collect();
            others.sort();
            others.dedup();
            let also = if others.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = others
                    .iter()
                    .map(|o| format!("<code>{}</code>", esc_name(&self.display_name_of(o))))
                    .collect();
                format!(" (also with {})", names.join(", "))
            };
            let lines: Vec<model::SourceLine> = mine
                .iter()
                .flat_map(|imp| imp.lines.iter().cloned())
                .collect();
            html.push_str(&format!(
                r#"<details class="src-imports"><summary>Imports staged with it{also} · <span class="dim">{}</span></summary>{}</details>"#,
                esc(&f.path),
                crate::files::diff_html(self, &lines, "rust", &Default::default())
            ));
        }
        (count, html)
    }

    /// What is known about an item outside the analyzed crates.
    pub fn external(&self, id: &str) -> Option<&External> {
        if self.out.items.contains_key(id) {
            return None;
        }
        self.out.externals.get(id)
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.out.items.values()
    }

    pub fn roots(&self) -> &[String] {
        &self.out.crates
    }

    /// The first crate, or `""` when the PR has no Rust crate.
    pub fn main_root(&self) -> &str {
        self.out.crates.first().map_or("", String::as_str)
    }

    /// The crate that the module pages start with: the first one with a
    /// change, since most crates of a large workspace have none, else the
    /// first.
    pub fn start_root(&self) -> &str {
        let roots = &self.out.crates;
        let changed_in = |root: &str| {
            self.items()
                .any(|it| it.info.kind != Kind::Mod && changed(it) && within(self.mod_of(it), root))
        };
        roots
            .iter()
            .find(|r| changed_in(r))
            .or(roots.first())
            .map_or("", String::as_str)
    }

    pub fn children_of_mod(&self, m: &str) -> &[String] {
        self.mod_children.get(m).map_or(&[], Vec::as_slice)
    }

    pub fn mod_children_items(&self, m: &str) -> Vec<&Item> {
        self.children_of_mod(m)
            .iter()
            .filter_map(|c| self.item(c))
            .collect()
    }

    pub fn members(&self, it: &Item) -> Vec<&Item> {
        it.info
            .children
            .iter()
            .filter_map(|c| self.item(c))
            .collect()
    }

    /// Whether the PR adds, changes or removes any Rust item (modules
    /// themselves aside: a module only counts through what is in it).
    pub fn rust_changed(&self) -> bool {
        self.items()
            .any(|it| it.info.kind != Kind::Mod && changed(it))
    }

    pub fn touched(&self, it: &Item) -> bool {
        if let Some(t) = crate::commit_filter::touched(&it.info.id) {
            return t;
        }
        self.touched.get(&it.info.id).copied().unwrap_or(false)
    }

    pub fn is_root(&self, it: &Item) -> bool {
        it.info.kind == Kind::Mod && it.info.module == it.info.id
    }

    /// The module an item lives in (a module's own id for modules).
    /// The type an impl or associated item belongs to, if that type is in
    /// the same module; otherwise the item itself.
    pub fn type_anchor<'a>(&'a self, it: &'a Item) -> &'a Item {
        it.info
            .self_ty
            .as_deref()
            .filter(|t| *t != it.info.id)
            .and_then(|t| self.item(t))
            .filter(|t| t.info.module == it.info.module)
            .unwrap_or(it)
    }

    /// Reading order within a module: by position in the source, except
    /// that a type's impls and associated items come right after the type,
    /// wherever they are.
    /// Removed items sort where they were in the base version: right
    /// before the item that followed them there, or at the end.
    pub fn reading_order(&self, a: &Item, b: &Item) -> std::cmp::Ordering {
        let pos = |it: &Item| match self.removed_at.get(&it.info.id) {
            Some(next) => (next.unwrap_or(usize::MAX), false, it.info.line),
            None => (it.info.line, true, 0),
        };
        let key = |it: &Item| {
            let t = self.type_anchor(it);
            (
                t.info.file.clone(),
                pos(t),
                t.info.id.clone(),
                t.info.id != it.info.id,
                it.info.file.clone(),
                pos(it),
                it.info.id.clone(),
            )
        };
        key(a).cmp(&key(b))
    }

    pub fn mod_of<'a>(&self, it: &'a Item) -> &'a str {
        if it.info.kind == Kind::Mod {
            &it.info.id
        } else {
            &it.info.module
        }
    }

    /// Enclosing modules of `m`, outermost first, including `m`.
    pub fn mod_chain(&self, m: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = self.item(m);
        while let Some(it) = cur {
            out.insert(0, it.info.id.clone());
            if self.is_root(it) {
                break;
            }
            cur = self.item(&it.info.module);
        }
        out
    }

    pub fn mod_depth(&self, m: &str) -> usize {
        self.mod_chain(m).len().saturating_sub(1)
    }

    /// Changed items (not modules) in `m`, optionally including submodules.
    pub fn changes_in(&self, m: &str, deep: bool) -> Vec<&Item> {
        self.items()
            .filter(|it| {
                it.info.kind != Kind::Mod
                    && changed(it)
                    && if deep {
                        within(self.mod_of(it), m)
                    } else {
                        self.mod_of(it) == m
                    }
            })
            .collect()
    }

    /// Whether item `id` can be named from code in module `scope`: the item
    /// and every enclosing module up to a common ancestor must be visible.
    pub fn visible_from(&self, id: &str, scope: &str) -> bool {
        let mut cur = self.item(id);
        for _ in 0..64 {
            let Some(x) = cur else { return true };
            if x.info.kind == Kind::Mod && within(scope, &x.info.id) {
                return true;
            }
            if let Some(vs) = &x.info.vis_scope
                && !within(scope, vs)
            {
                return false;
            }
            match &x.info.vis_parent {
                None => return true,
                Some(p) => cur = self.item(p),
            }
        }
        true
    }

    /// The module whose privacy hides `id` from `scope`.
    pub fn hiding_module(&self, id: &str, scope: &str) -> Option<String> {
        let mut cur = self.item(id);
        let mut hide = None;
        for _ in 0..64 {
            let Some(x) = cur else { break };
            if x.info.kind == Kind::Mod && within(scope, &x.info.id) {
                break;
            }
            if let Some(vs) = &x.info.vis_scope
                && !within(scope, vs)
            {
                hide = Some(vs.clone());
            }
            match &x.info.vis_parent {
                None => break,
                Some(p) => cur = self.item(p),
            }
        }
        hide
    }

    /// Not visible outside module `m`.
    pub fn private_to(&self, it: &Item, m: &str) -> bool {
        it.info.vis_scope.as_deref().is_some_and(|s| within(s, m))
    }

    /// The items whose source accesses `field` of struct `ty`.
    pub fn field_users(&self, ty: &str, field: &str) -> &[String] {
        self.field_users
            .get(ty)
            .and_then(|f| f.get(field))
            .map_or(&[], Vec::as_slice)
    }

    pub fn short_path<'a>(&self, id: &'a str) -> &'a str {
        // Binaries, tests, … don't count: they are not libraries a path
        // could be confused with.
        let libraries = self.out.crates.iter().filter(|c| !c.contains(':')).count();
        if libraries != 1 || self.main_root().contains(':') {
            return id;
        }
        let root = self.main_root();
        match id.strip_prefix(root).and_then(|r| r.strip_prefix("::")) {
            Some(rest) => rest,
            None => id,
        }
    }

    /// A name's target by its path, linked when it is an item of the page.
    pub fn ref_link(&self, r: &model::Ref) -> String {
        self.ref_link_as(r, self.short_path(&r.path))
    }

    /// Like [`Self::ref_link`], showing `text` for the target.
    fn ref_link_as(&self, r: &model::Ref, text: &str) -> String {
        let path = esc_name(text);
        match r.id.as_deref().and_then(|id| self.item(id)) {
            Some(o) => format!(
                r#"<a class="ref" data-id="{}" data-kind="{}" data-path="{}"{}>{path}</a>"#,
                esc(&o.info.id),
                o.info.kind.css(),
                esc(&o.info.id),
                crate::nav::item_href(&o.info.id),
            ),
            None => format!("<code>{path}</code>"),
        }
    }

    /// An item's name as the views show it: `Parser::parse`, or for an
    /// item of a trait impl its self type, name and trait, `Token::fmt
    /// (Display)`, which reads like the call `Token::fmt` and still tells
    /// the impls of one type apart. [`Self::qualified_name`] gives the
    /// Rust form, `<Token as Display>::fmt`.
    pub fn display_name(&self, it: &Item) -> String {
        match self.impl_member_name(it) {
            Some((name, Some(tr))) => format!("{name} ({tr})"),
            Some((name, None)) => name,
            None => self.plain_name(it),
        }
    }

    /// A trait impl item's name as a qualified path: `<Token as
    /// Display>::fmt`. None for other items.
    pub fn qualified_name(&self, it: &Item) -> Option<String> {
        let (_, Some(tr)) = self.impl_member_name(it)? else {
            return None;
        };
        let self_name = self.impl_self_name(it)?;
        Some(format!("<{self_name} as {tr}>::{}", it.info.name))
    }

    fn plain_name(&self, it: &Item) -> String {
        let i = &it.info;
        if i.kind == Kind::Mod && self.is_root(it) {
            return self.root_name(&i.id);
        }
        if matches!(i.kind, Kind::Mod | Kind::Impl) {
            return i.name.clone();
        }
        if let Some(parent) = i.parent.as_deref().and_then(|p| self.item(p)) {
            return format!("{}::{}", parent.info.name, i.name);
        }
        i.name.clone()
    }

    /// The self type of the impl that item `it` is a member of, as written
    /// in the impl header, so that `impl<T> Log for Arc<T>` gives `Arc<T>`.
    fn impl_self_name(&self, it: &Item) -> Option<String> {
        let parent = self.item(it.info.parent.as_deref()?)?;
        if parent.info.kind != Kind::Impl || matches!(it.info.kind, Kind::Mod | Kind::Impl) {
            return None;
        }
        let (_, self_text) = impl_parts(&parent.info.sig);
        Some(self_text.unwrap_or_else(|| {
            parent
                .info
                .self_ty
                .as_deref()
                .and_then(|t| self.item(t))
                .map_or("Self".to_string(), |t| t.info.name.clone())
        }))
    }

    /// For a member of an impl: `Type::name` and the trait, if any.
    pub fn impl_member_name(&self, it: &Item) -> Option<(String, Option<String>)> {
        let self_name = self.impl_self_name(it)?;
        let parent = self.item(it.info.parent.as_deref()?)?;
        let (trait_text, _) = impl_parts(&parent.info.sig);
        Some((format!("{self_name}::{}", it.info.name), trait_text))
    }

    /// Whether `cargo test` runs the doctests of item `id`'s crate: only
    /// a library's. Items outside the analyzed crates count as such.
    pub fn runs_doctests(&self, id: &str) -> bool {
        self.external(id).is_some() || self.target(crate::graphs::crate_of(id)).kind == "lib"
    }

    /// The Cargo target that crate `k` is built from. For a page without
    /// that information (an older analysis), what the crate's id says:
    /// `bin:tool` is binary `tool`, in a package of that name.
    pub fn target(&self, k: &str) -> model::CrateTarget {
        if let Some(t) = self.out.meta.targets.get(k) {
            return t.clone();
        }
        let (kind, name) = match k.split_once(':') {
            None => ("lib", k),
            Some((kind, name)) => (kind, name.rsplit(':').next().unwrap_or(name)),
        };
        model::CrateTarget {
            package: name.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            manifest: String::new(),
        }
    }

    /// A crate root's label: "crate `core`" for a library (as code names
    /// it), else its Cargo target: "binary `tool`", "example `demo`",
    /// "test `e2e`", "bench `parse`", "build script of `tool`".
    pub fn target_label(&self, k: &str) -> String {
        let (kind, name) = self.target_kind_and_name(k);
        format!("{kind} {name}")
    }

    /// The parts of [`Self::target_label`].
    pub fn target_kind_and_name(&self, k: &str) -> (&'static str, String) {
        let t = self.target(k);
        match t.kind.as_str() {
            // Code names a library by its crate name (`-` as `_`).
            "lib" => ("crate", k.to_string()),
            "bin" => ("binary", t.name),
            "example" => ("example", t.name),
            "test" => ("test", t.name),
            "bench" => ("bench", t.name),
            "build" => ("build script of", t.package),
            _ => ("crate", t.name),
        }
    }

    /// The name a crate root is listed under (the label without "crate").
    pub fn root_name(&self, k: &str) -> String {
        let label = self.target_label(k);
        label
            .strip_prefix("crate ")
            .map_or(label.clone(), str::to_string)
    }

    pub fn display_name_of(&self, id: &str) -> String {
        self.item(id)
            .map_or_else(|| id.to_string(), |it| self.display_name(it))
    }

    pub fn mod_label(&self, m: &str) -> String {
        match self.item(m) {
            Some(it) if self.is_root(it) => self.target_label(&it.info.id),
            Some(_) => format!("mod {}", self.short_path(m)),
            None => m.to_string(),
        }
    }

    /// [`Self::mod_label`] with the path as code: "mod <code>parser::lexer</code>".
    pub fn mod_label_html(&self, m: &str) -> String {
        if self.item(m).is_some_and(|it| self.is_root(it)) {
            let (kind, name) = self.target_kind_and_name(m);
            return format!("{kind} <code>{}</code>", esc(&name));
        }
        let label = self.mod_label(m);
        match label.split_once(' ') {
            Some((kind, path)) => format!("{} <code>{}</code>", esc(kind), esc(path)),
            None => format!("<code>{}</code>", esc(&label)),
        }
    }

    /// An item's title, with `prefix` (its module, say) dimmed before the
    /// name.
    pub fn title_html(&self, it: &Item, prefix: Option<&str>) -> String {
        self.title_html_with(it, prefix, false)
    }

    /// An item's name with its whole module path, for tooltips:
    /// `core::lexer::Token::new`, or `<Token as Display>::fmt in
    /// core::lexer` for an item of a trait impl.
    pub fn full_name(&self, it: &Item) -> String {
        let m = &it.info.module;
        match self.qualified_name(it) {
            Some(q) => format!("{q} in {m}"),
            None if it.info.kind == Kind::Mod => it.info.id.clone(),
            None => format!("{m}::{}", self.display_name(it)),
        }
    }

    /// The type or trait that item `it` is a member of, if it has an item
    /// of its own: `Key` for a method of `impl From<Raw> for Key`.
    fn owner(&self, it: &Item) -> Option<&Item> {
        if matches!(it.info.kind, Kind::Mod | Kind::Impl) {
            return None;
        }
        let parent = self.item(it.info.parent.as_deref()?)?;
        match parent.info.kind {
            Kind::Impl => self.item(parent.info.self_ty.as_deref()?),
            _ => Some(parent),
        }
    }

    /// [`Self::title_html`] with `prefix` dimmed before the name. With
    /// `link_owner`, the type before a member's name links to its item.
    pub fn title_html_with(&self, it: &Item, prefix: Option<&str>, link_owner: bool) -> String {
        if let Some(e) = self.external(&it.info.id) {
            return format!(
                r#"<span class="title-name"><span class="dim">{}::</span><span class="k-{}">{}</span></span>"#,
                esc_name(&e.module),
                it.info.kind.css(),
                esc_name(&e.name)
            );
        }
        let prefix = prefix.map_or(String::new(), |p| {
            format!(r#"<span class="dim">{}::</span>"#, esc_name(p))
        });
        // The trait of a trait impl's item, dimmed after its name.
        let (name, tr) = match self.impl_member_name(it) {
            Some((name, Some(tr))) => (
                name,
                format!(r#" <span class="dim">({})</span>"#, esc_name(&tr)),
            ),
            _ => (self.display_name(it), String::new()),
        };
        // The prefix can be a part of the module's path, or missing.
        let title = esc(&self.full_name(it));
        let owner = self.owner(it).filter(|_| link_owner);
        let name = match (owner, name.strip_suffix(&format!("::{}", it.info.name))) {
            (Some(o), Some(of)) => format!(
                r#"<a class="ref" data-id="{0}" data-kind="{1}" data-path="{0}"{2}>{3}</a>::<wbr>{4}"#,
                esc(&o.info.id),
                o.info.kind.css(),
                crate::nav::item_href(&o.info.id),
                esc_name(of),
                esc_name(&it.info.name)
            ),
            _ => esc_name(&name),
        };
        format!(
            r#"<span class="title-name" title="{title}">{prefix}<span class="k-{}">{name}</span>{tr}</span>"#,
            it.info.kind.css(),
        )
    }

    pub fn status_html(&self, it: &Item) -> String {
        if it.info.kind == Kind::Mod {
            return match it.status {
                Status::Added => r#"<span class="st st-added badge">New module</span>"#.into(),
                Status::Removed => r#"<span class="st st-removed badge">Removed</span>"#.into(),
                _ => {
                    // Changed items in the module and its submodules; say
                    // when they are in submodules, so that a module with
                    // nothing of its own doesn't look like it has work left.
                    let n = self.changes_in(&it.info.id, true).len();
                    let own = self.changes_in(&it.info.id, false).len();
                    match (n, own) {
                        (0, _) => String::new(),
                        (n, 0) => {
                            format!(r#"<span class="st st-inner">{n} changed in submodules</span>"#)
                        }
                        (n, own) if own == n => {
                            format!(r#"<span class="st st-inner">{n} changed</span>"#)
                        }
                        (n, own) => format!(
                            r#"<span class="st st-inner">{n} changed, {} in submodules</span>"#,
                            n - own
                        ),
                    }
                }
            };
        }
        let c = &it.changes;
        match it.status {
            Status::Added => r#"<span class="st st-added badge">New</span>"#.into(),
            Status::Removed => r#"<span class="st st-removed badge">Removed</span>"#.into(),
            // What changed is marked where it changed (signature, docs,
            // body), not summarized here.
            Status::Changed => self.moved_html(it),
            Status::Unchanged if self.external(&it.info.id).is_some() => {
                r#"<span class="st st-unchanged">outside the analyzed crates</span>"#.into()
            }
            Status::Unchanged => {
                if c.cosmetic {
                    r#"<span class="st st-cosmetic" title="Only formatting, comments or import style differ">formatting only</span>"#.into()
                } else if self.members(it).iter().any(|m| self.touched(m)) {
                    r#"<span class="st st-inner">members changed</span>"#.into()
                } else {
                    r#"<span class="st st-unchanged">unchanged</span>"#.into()
                }
            }
        }
    }

    /// The badge of an item that moved as a whole: where from (or, for a
    /// removed item whose lines are all in another one now, where to), and
    /// whether its code is still the same. Empty for other items.
    pub fn moved_html(&self, it: &Item) -> String {
        let Some((other, same)) = self.moved_whole(it) else {
            return String::new();
        };
        let (old, new) = match it.status {
            Status::Removed => (it.info.id.as_str(), other),
            _ => (other, it.info.id.as_str()),
        };
        // The places it moved between: the modules, and the types of its
        // `impl`s if those differ.
        let parent = |id: &str| -> String {
            let parent = id.rsplit_once("::").map_or(id, |(m, _)| m);
            self.short_path(parent).to_string()
        };
        let (from, to) = (parent(old), parent(new));
        let (from, to) = match (from.rsplit_once("::"), to.rsplit_once("::")) {
            (Some((f, a)), Some((t, b))) if it.info.parent.is_some() && a == b && f != t => {
                (f.to_string(), t.to_string())
            }
            _ => (from, to),
        };
        let (from, to) = model::without_shared_segments(&from, &to);
        let places = format!("from {} to {}", esc_name(from), esc_name(to));
        let (class, text, title) = match same {
            Same::Text => (
                "st-moved",
                format!("moved unchanged {places}"),
                "\nIts code is the same, line by line.",
            ),
            Same::Indented => (
                "st-moved",
                format!("moved {places}, only whitespace changed"),
                "\nIts code is the same apart from whitespace.",
            ),
            Same::Edited => ("st-changed", format!("moved {places}"), ""),
        };
        format!(
            r#"<span class="st {class}" title="{}{title}">{text}</span>"#,
            esc(&format!("from {old}\nto {new}"))
        )
    }

    /// Where a moved item was before, as `path:line`, linked on a pull
    /// request's page. The path is left out if the item is still in the
    /// same file.
    fn moved_from_line(&self, it: &Item) -> Option<String> {
        it.changes.moved_from.as_ref()?;
        let line = it.old_line?;
        let path = it.old_file.as_deref().unwrap_or(&it.info.file);
        let text = match &it.old_file {
            Some(f) => format!("{}:{line}", esc(f).replace('/', "/<wbr>")),
            None => format!("line {line}"),
        };
        Some(match &self.out.meta.pr {
            Some(pr) => format!(
                r#"<a href="{}" target="_blank" rel="noopener">{text}</a>"#,
                esc(&crate::post::blob_url(pr, path, "LEFT", Some((line, line))))
            ),
            None => text,
        })
    }

    /// Whether `it` was paired with an item elsewhere that is the same, apart
    /// from whitespace, and nothing else about it needs a review.
    pub fn moved_unchanged(&self, it: &Item) -> bool {
        let c = &it.changes;
        c.moved_from.is_some()
            && !(c.signature || c.body || c.docs)
            && it.unsafe_code.is_empty()
            && (self.moved_whole(it)).is_some_and(|(_, same)| same != Same::Edited)
    }

    /// Whether `id` is listed with the module or type that it moved with
    /// (see [`crate::moves`]), not on its own.
    pub fn moved_along(&self, id: &str) -> bool {
        self.moved_along.contains(id)
    }

    /// The item that `it` moved from (or to, if it is removed) as a whole,
    /// and how much of its code is the same. Either the comparison paired
    /// both (`moved_from`), or `it` is new or removed and all its lines are
    /// one block of moved lines.
    fn moved_whole<'a>(&'a self, it: &'a Item) -> Option<(&'a str, Same)> {
        let blank = |l: &&str| l.trim().is_empty();
        // Blank lines around an item can belong to it on a `stage` page.
        let trimmed = |skip: char, of: &'a Item| -> (usize, Vec<&'a str>) {
            let lines: Vec<&str> = (of.source.iter())
                .filter(|l| l.0 != skip)
                .map(|l| l.1.as_str())
                .collect();
            let first = lines.iter().take_while(|l| blank(l)).count();
            let last = lines
                .iter()
                .rposition(|l| !blank(l))
                .map_or(first, |i| i + 1);
            (first, lines[first..last].to_vec())
        };
        let compare = |a: &[&str], b: &[&str]| {
            let words = |l: &[&str]| -> Vec<Vec<String>> {
                l.iter()
                    .map(|l| l.split_whitespace().map(str::to_string).collect())
                    .collect()
            };
            if a == b {
                Same::Text
            } else if words(a) == words(b) {
                Same::Indented
            } else {
                Same::Edited
            }
        };
        if let Some(from) = &it.changes.moved_from {
            // The same text can still refer to other items.
            let same = if it.retargeted.is_empty() {
                compare(&trimmed('+', it).1, &trimmed('-', it).1)
            } else {
                Same::Edited
            };
            return Some((from, same));
        }
        if !matches!(it.status, Status::Added | Status::Removed) {
            return None;
        }
        let (first, lines) = trimmed('\0', it);
        let m = it.moved_lines.iter().find(|m| {
            !m.extracted
                && m.start as usize <= first
                && (m.start + m.len) as usize >= first + lines.len()
        })?;
        let other = self.item(&m.other).filter(|o| o.info.id != it.info.id)?;
        // The other side's lines, from the block's line there.
        let (skip, start) = match it.status {
            Status::Removed => ('-', other.info.line),
            _ => ('+', other.old_line.unwrap_or(other.info.line)),
        };
        let there: Vec<&str> = (other.source.iter())
            .filter(|l| l.0 != skip)
            .map(|l| l.1.as_str())
            .skip((m.other_line as usize + first).checked_sub(start + m.start as usize)?)
            .take(lines.len())
            .collect();
        Some((&m.other, compare(&lines, &there)))
    }

    /// `path` as shown next to `beside`, a similar path: without the
    /// segments that both start with, which an "…" stands for.
    fn path_apart(&self, path: &str, beside: &str) -> String {
        let (path, beside) = (self.short_path(path), self.short_path(beside));
        match model::shared_segments(path, beside) {
            0 => path.to_string(),
            n => format!(
                "…::{}",
                path.split("::").skip(n).collect::<Vec<_>>().join("::")
            ),
        }
    }

    /// The visibility of a module. Other items show it in their signature.
    pub fn vis_html(&self, it: &Item) -> String {
        let i = &it.info;
        if i.kind != Kind::Mod {
            return String::new();
        }
        let class = if i.vis_label == "pub" {
            "vis pub"
        } else {
            "vis"
        };
        let title = match &i.vis_scope {
            Some(s) => format!("visible in {s}"),
            None => "public".into(),
        };
        format!(
            r#"<span class="{class}" title="{}">{}</span>"#,
            esc(&title),
            esc(&i.vis_label)
        )
    }

    /// The signature shown when looking from `scope`: private fields are
    /// hidden outside the defining module.
    pub fn sig_for<'a>(&self, it: &'a Item, scope: &str) -> &'a str {
        match &it.info.sig_public {
            Some(public) if !within(scope, self.mod_of(it)) => public,
            _ => &it.info.sig,
        }
    }
}

/// What a page of the changes since an earlier commit compares.
const SINCE_TIP: &str = "Only what the PR changed since this earlier commit. \
What its base branch changed in between, through a merge or a rebase, is left out.";

/// What the files listed as conflicted on such a page mean.
const CONFLICTED_TIP: &str = "The base branch's changes in between conflicted with the PR's \
in these files. Their diffs take the base branch's side of each conflict, \
so they include how the PR resolved it.";

/// The tag of a test function, for item rows, cards and compact lists.
pub fn test_tag() -> &'static str {
    r#"<span class="st st-test st-testfn" title="A test function: marked #[test], or with a test attribute such as #[tokio::test]">test</span>"#
}

/// [`test_tag`] if `it` is a test function, for compact lists of items.
pub fn test_tag_of(it: &Item) -> &'static str {
    if it.info.test { test_tag() } else { "" }
}

/// What a card of test code starts with, before the item's kind and name:
/// "test" for a test function, "test-only" for other test code, such as the
/// helpers in an integration test. Empty for other items.
pub fn test_label(it: &Item) -> &'static str {
    if it.info.test {
        test_tag()
    } else if crate::graphs::is_test(it) {
        r#"<span class="st st-test" title="Compiled only for tests: marked #[cfg(test)], inside test-only code, or part of an integration test">test-only</span>"#
    } else {
        ""
    }
}

impl Data {
    /// What is compared, under the overview's title (which is the PR's
    /// title, so it isn't repeated here): for a pull request a line with
    /// the repository and PR number, then one row each for the base and
    /// the PR's branch, with the compared commits linked on GitHub. Empty
    /// when there is nothing to add to the title.
    pub fn compared_html(&self) -> String {
        let meta = &self.out.meta;
        // A `stage` page's title says what it compares, and the header
        // switches between its two pages (see `stage_switch_html`).
        if meta.stage.is_some() {
            return String::new();
        }
        let Some(pr) = &meta.pr else {
            if meta.title.contains(&meta.base) {
                return String::new();
            }
            return format!(
                r#"<div class="pm-revs"><span class="pm-k">base</span><code class="pm-ref">{}</code><span class="pm-k">head</span><code class="pm-ref">{}</code></div>"#,
                esc(&meta.base),
                esc(&meta.head)
            );
        };
        let repo_url = format!("https://github.com/{}", pr.repo);
        let commit = |rev: &str, title: &str| {
            let short = rev.get(..10).unwrap_or(rev);
            format!(
                r#"<a href="{repo_url}/commit/{}" target="_blank" rel="noopener" title="{}"><code>{}</code></a>"#,
                esc(rev),
                esc(title),
                esc(short)
            )
        };
        let head_ref = match (&pr.head_ref, &pr.head_owner) {
            (Some(r), Some(o)) => format!("<code class=\"pm-ref\">{}:{}</code> ", esc(o), esc(r)),
            (Some(r), None) => format!("<code class=\"pm-ref\">{}</code> ", esc(r)),
            _ => String::new(),
        };
        let head_rev = if pr.head_commit.is_empty() {
            &pr.head_rev
        } else {
            &pr.head_commit
        };
        let head = format!(
            r#"<span class="pm-k">head</span><span class="pm-v">{head_ref}<span class="pm-at">{}{}</span></span>"#,
            if head_ref.is_empty() { "" } else { "@ " },
            commit(head_rev, "The PR's commit shown, on GitHub")
        );
        let base = if pr.since.is_some() {
            format!(
                r#"<span class="pm-k" title="{SINCE_TIP}">since</span><span class="pm-v" title="{SINCE_TIP}">{}</span>"#,
                commit(&pr.base_rev, "The earlier commit, on GitHub")
            )
        } else {
            let what = if pr.custom_base {
                "The base given with --base, on GitHub"
            } else {
                "The merge base, on GitHub"
            };
            format!(
                r#"<span class="pm-k">base</span><span class="pm-v"><code class="pm-ref">{}</code> <span class="pm-at">@ {}</span></span>"#,
                esc(&pr.base_ref),
                commit(&pr.base_rev, what)
            )
        };
        let conflicted = if pr.conflicted.is_empty() {
            String::new()
        } else {
            let files = pr
                .conflicted
                .iter()
                .map(|f| format!("<code>{}</code>", esc(f)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                r#"<span class="pm-k" title="{CONFLICTED_TIP}">conflicted</span><span class="pm-v" title="{CONFLICTED_TIP}">{files}</span>"#
            )
        };
        format!(
            r#"<div class="pm-pr"><a href="{repo_url}" target="_blank" rel="noopener">github.com/{}</a></div><div class="pm-revs">{base}{head}{conflicted}</div>"#,
            esc(&pr.repo),
        )
    }

    /// The overview's heading: the PR's title, followed by its number,
    /// linked to the PR on GitHub, as in the header. Without a PR, the
    /// page's title.
    pub fn heading_html(&self) -> String {
        let meta = &self.out.meta;
        let Some(pr) = &meta.pr else {
            return esc(&meta.title);
        };
        format!(
            r#"{} <a class="h1-pr" href="https://github.com/{}/pull/{}" target="_blank" rel="noopener" title="The PR on GitHub">#{}</a>"#,
            esc(pr.title.as_deref().unwrap_or(&meta.title)),
            esc(&pr.repo),
            pr.number,
            pr.number,
        )
    }

    /// The PR in the header: its title and number, then a small line with
    /// the repository and the compared branches. The full details are in
    /// the tooltip, and on the overview.
    pub fn header_html(&self) -> String {
        let meta = &self.out.meta;
        let Some(pr) = &meta.pr else {
            let sub = if meta.title.contains(&meta.base) {
                String::new()
            } else {
                format!("{} → {}", meta.base, meta.head)
            };
            return format!(
                r#"<div class="hd-main" title="{}"><b>{}</b></div><div class="hd-sub">{}</div>"#,
                esc(format!("{}\n{sub}", meta.title).trim_end()),
                esc(&meta.title),
                esc(&sub)
            );
        };
        let pr_url = format!("https://github.com/{}/pull/{}", pr.repo, pr.number);
        let title = pr.title.as_deref().unwrap_or("");
        let head = match (&pr.head_ref, &pr.head_owner) {
            (Some(r), Some(o)) => format!("{o}:{r}"),
            (Some(r), None) => r.clone(),
            _ => "PR head".to_string(),
        };
        if pr.since.is_some() {
            let tip = format!(
                "{} #{}: {title}\nchanges since {} ← {head} @ {}\n{SINCE_TIP}",
                pr.repo, pr.number, pr.base_rev, pr.head_rev
            );
            return format!(
                r#"<div class="hd-main" title="{tip}"><b>{}</b> <a href="{pr_url}" target="_blank" rel="noopener">#{}</a></div><div class="hd-sub" title="{tip}">{} · since <code>{}</code> ← <code>{}</code></div>"#,
                esc(title),
                pr.number,
                esc(&pr.repo),
                esc(&pr.base_rev),
                esc(&head),
                tip = esc(&tip),
            );
        }
        let tip = format!(
            "{} #{}: {title}\nbase {} @ {} (merge base) ← {head} @ {}",
            pr.repo, pr.number, pr.base_ref, pr.base_rev, pr.head_rev
        );
        format!(
            r#"<div class="hd-main" title="{tip}"><b>{}</b> <a href="{pr_url}" target="_blank" rel="noopener">#{}</a></div><div class="hd-sub" title="{tip}">{} · <code>{}</code> ← <code>{}</code></div>"#,
            esc(title),
            pr.number,
            esc(&pr.repo),
            esc(&pr.base_ref),
            esc(&head),
            tip = esc(&tip),
        )
    }

    /// The signature block of an item seen from `scope`, with a bar on the
    /// left that tells at a glance whether it changed: a changed signature
    /// is shown as a diff against the base version, an unchanged one is
    /// shown muted, for reference.
    #[cfg(test)]
    pub fn sig_html(&self, it: &Item, scope: &str) -> String {
        marked_html(self.sig_segs(it, scope))
    }

    pub fn sig_segs(&self, it: &Item, scope: &str) -> Vec<Seg> {
        let (bar, class, title) = match it.status {
            // Added and removed items are marked as a whole.
            Status::Added => ("", "", "added"),
            Status::Removed => ("", "", "removed"),
            _ if it.changes.signature => ("m-chg", "", "signature changed"),
            // Faded when something else about the item changed, to lead
            // the eye to that.
            Status::Changed => ("", "m-ref faded", "signature unchanged"),
            _ => ("", "m-ref", "signature unchanged"),
        };
        let shown = format!(
            r#"<div class="sigbox {class}" title="{title}">{}</div>"#,
            self.sig_inner(it, scope)
        );
        vec![
            Seg::new(bar, shown),
            Seg::new("", self.private_def_html(it, scope)),
        ]
    }

    /// Seen from outside its module, a type's private fields are hidden.
    /// This offers the full definition, as seen from inside, as an
    /// expandable section; with a diff if it changed.
    fn private_def_html(&self, it: &Item, scope: &str) -> String {
        let has_private = it.info.sig_public.is_some() || it.old_sig_public.is_some();
        if !has_private || within(scope, self.mod_of(it)) {
            return String::new();
        }
        // The full text changed (not only where names point).
        let changed = it.status == Status::Changed && it.changes.signature && it.old_sig.is_some();
        let (bar, class) = if changed {
            ("m-chg", "")
        } else {
            ("", "m-ref")
        };
        // As seen from the defining module: every field.
        let full = format!(
            r#"<div class="sigbox {class}">{}</div>"#,
            self.sig_inner(it, self.mod_of(it))
        );
        format!(
            r#"<details class="private-def"><summary>{}</summary>{}</details>"#,
            if changed {
                "<b>Full definition changed</b>, including private fields"
            } else {
                "Full definition, including private fields"
            },
            marked_html([Seg::new(bar, full)])
        )
    }

    /// The item's docs, with changes marked. Long unchanged docs can be
    /// folded (see [`DocsFold`]), except for their `# Safety` sections.
    pub fn docs_segs(&self, it: &Item, fold: DocsFold) -> Vec<Seg> {
        use crate::code::{doc_sections, docs_diff_segs, is_long_docs};
        let docs = &it.info.docs;
        if it.status == Status::Changed && it.changes.docs {
            let old = it.old_docs.as_deref().unwrap_or("");
            let mut segs = docs_diff_segs(
                self,
                old,
                docs,
                &it.info.doc_refs,
                self.runs_doctests(&it.info.id),
            );
            segs.push(Seg::new(
                "",
                format!(
                    r#"<div class="docs-acts"><button class="mini" data-compare-docs="{}">Compare docs side by side</button></div>"#,
                    esc(&it.info.id)
                ),
            ));
            return segs;
        }
        // Added and removed items are marked as a whole, not per part.
        let bar = "";
        // Unchanged docs of a changed item are faded, like its signature.
        let faded = if it.status == Status::Changed {
            " faded"
        } else {
            ""
        };
        let html = if !docs.trim().is_empty() {
            let blocks: String = doc_sections(docs)
                .into_iter()
                .map(|(safety, md)| {
                    let html = crate::code::docs_html(
                        self,
                        &md,
                        &it.info.doc_refs,
                        self.runs_doctests(&it.info.id),
                    );
                    if safety {
                        format!(r#"<div class="dblk safety">{html}</div>"#)
                    } else if fold != DocsFold::Full && is_long_docs(&md) {
                        let attrs = match fold {
                            // See `canvas::on_details_toggle`.
                            DocsFold::Card(open) => format!(
                                r#" data-docs="{}"{}"#,
                                esc(&it.info.id),
                                if open { " open data-rendered-open" } else { "" }
                            ),
                            _ => String::new(),
                        };
                        format!(
                            r#"<div class="dblk folded">{html}</div><details class="dunfold"{attrs}><summary></summary></details>"#
                        )
                    } else {
                        format!(r#"<div class="dblk">{html}</div>"#)
                    }
                })
                .collect();
            format!(r#"<div class="docs{faded}">{blocks}</div>"#)
        } else if fold != DocsFold::Folded {
            format!(r#"<div class="docs empty{faded}">No documentation.</div>"#)
        } else {
            String::new()
        };
        vec![Seg::new(bar, html)]
    }

    /// Where the lines that are shown above an item's source end in both
    /// versions of it: its doc comment, and its signature if that is shown
    /// there in place of its lines (see [`Self::signature_ends`]).
    #[allow(clippy::type_complexity)]
    pub fn header_ends(
        it: &Item,
        old: &[&str],
        new: &[&str],
    ) -> ((usize, usize), Option<(usize, usize)>) {
        let (od, nd) = (leading_doc_lines(old), leading_doc_lines(new));
        ((od, nd), Self::signature_ends(it, old, new, od, nd))
    }

    /// Where a function's signature ends in both versions of its
    /// source, after their first `od` and `nd` lines (its doc comment):
    /// past the line that opens its body. `None` where the signature box
    /// doesn't stand in for those lines: for other items, a body on the
    /// signature's line or none, a comment in the signature, and a
    /// changed attribute that the box leaves out (such as `#[inline]`).
    fn signature_ends(
        it: &Item,
        old: &[&str],
        new: &[&str],
        od: usize,
        nd: usize,
    ) -> Option<(usize, usize)> {
        if !it.info.kind.is_callable() {
            return None;
        }
        let end = |lines: &[&str], from: usize| -> Option<usize> {
            if lines.len() <= from {
                return Some(from);
            }
            signature_end(&lines[from..]).map(|n| from + n)
        };
        let (oh, nh) = (end(old, od)?, end(new, nd)?);
        // Comments, such as on a parameter, which the box leaves out.
        let comment = |l: &&str| l.contains("//") || l.contains("/*");
        if old[od..oh].iter().chain(&new[nd..nh]).any(comment) {
            return None;
        }
        // An attribute that changed, and is shown in neither signature.
        let shown = |l: &str| {
            let l = l.trim();
            it.info.sig.contains(l) || it.old_sig.as_deref().is_some_and(|s| s.contains(l))
        };
        let new_set: std::collections::HashSet<&str> = new[nd..nh].iter().copied().collect();
        let old_set: std::collections::HashSet<&str> = old[od..oh].iter().copied().collect();
        let hidden_change = old[od..oh]
            .iter()
            .filter(|l| !new_set.contains(*l))
            .chain(new[nd..nh].iter().filter(|l| !old_set.contains(*l)))
            .any(|l| l.trim_start().starts_with("#[") && !shown(l));
        (!hidden_change).then_some((oh, nh))
    }

    pub fn docs_block_html(&self, it: &Item, fold: DocsFold) -> String {
        marked_html(self.docs_segs(it, fold))
    }

    /// The item's source as an expandable section, summarized by what
    /// changed in it. `open`: whether the reader opened or closed it,
    /// if they did. `card`: inside a canvas card, which remembers that.
    #[cfg(test)]
    pub fn source_html(&self, it: &Item, open: Option<bool>, card: bool) -> String {
        marked_html(self.source_seg(it, open, card, &Default::default()))
    }

    /// `unfolded`: the folds of unchanged lines that were expanded, by
    /// their first row.
    pub fn source_seg(
        &self,
        it: &Item,
        open: Option<bool>,
        card: bool,
        unfolded: &std::collections::BTreeSet<usize>,
    ) -> Option<Seg> {
        use crate::code::{Links, code_html};
        use similar::{Algorithm, DiffOp, capture_diff_slices};
        if it.source.is_empty() {
            return None;
        }
        let opts = crate::settings::get();
        // Both versions, from the stored diff, compared again with the
        // viewer's options.
        let old: Vec<&str> = it
            .source
            .iter()
            .filter(|l| l.0 != '+')
            .map(|l| l.1.as_str())
            .collect();
        let new: Vec<&str> = it
            .source
            .iter()
            .filter(|l| l.0 != '-')
            .map(|l| l.1.as_str())
            .collect();
        let key = |l: &&str| -> String {
            if opts.ignore_ws {
                l.split_whitespace().collect()
            } else {
                l.to_string()
            }
        };
        // A line whose names now refer to other items (see
        // `Item::retargeted`) is shown once, as a changed line: its key
        // pairs it only with the other side's retargeted lines.
        let retargeted_at = |old_side: bool, i: usize| {
            it.retargeted
                .iter()
                .any(|r| (if old_side { r.old_line } else { r.line }) as usize == i)
        };
        let keys = |lines: &[&str], old_side: bool| -> Vec<String> {
            lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let k = key(l);
                    if retargeted_at(old_side, i) {
                        format!("{k}\u{0}")
                    } else {
                        k
                    }
                })
                .collect()
        };
        let (ok, nk) = (keys(&old, true), keys(&new, false));
        // Rows: (old line index, new line index); one of them for added
        // or removed lines.
        let mut rows: Vec<(Option<usize>, Option<usize>)> = Vec::new();
        let split = opts.split && it.status == Status::Changed;
        // Blocks of removed lines and the added lines that replace them,
        // to have their changed words marked.
        let mut blocks: Vec<(Range<usize>, Range<usize>)> = Vec::new();
        // Lines that were reformatted (see `Item::reformatted`), with their
        // group: groups are shown in their new form, as unchanged lines
        // with any added or removed tokens marked, and the lines between
        // them are diffed.
        let mut rf_old: HashMap<usize, &model::Reformatted> = HashMap::new();
        let mut rf_new: HashMap<usize, &model::Reformatted> = HashMap::new();
        let mut segments: Vec<(Range<usize>, Range<usize>, bool)> = Vec::new();
        // The item's own doc comment and a function's signature, which
        // are shown above the source: their lines are diffed apart from
        // the code and from each other, so that they never pair with
        // other lines, and folded (see below).
        let ((od, nd), sig) = Self::header_ends(it, &old, &new);
        let (oh, nh) = sig.unwrap_or((od, nd));
        // With the signature, the brace that closes the body goes too.
        let brace = |lines: &[&str], h: usize| {
            usize::from(
                sig.is_some() && lines.len() > h && lines.last().is_some_and(|l| l.trim() == "}"),
            )
        };
        let (ob, nb) = (old.len() - brace(&old, oh), new.len() - brace(&new, nh));
        // The parts, each diffed on its own, with the groups of
        // reformatted lines that lie within one.
        let ends = [(od, nd), (oh, nh), (ob, nb), (old.len(), new.len())];
        let (mut po, mut pn) = (0, 0);
        for (eo, en) in ends {
            if opts.reformat && matches!(it.status, Status::Changed | Status::Unchanged) {
                for g in &it.reformatted {
                    let o = g.old as usize..(g.old + g.old_len) as usize;
                    let n = g.new as usize..(g.new + g.new_len) as usize;
                    if o.start < po || n.start < pn || o.end > eo || n.end > en {
                        continue;
                    }
                    segments.push((po..o.start, pn..n.start, false));
                    (po, pn) = (o.end, n.end);
                    rf_old.extend(o.clone().map(|a| (a, g)));
                    rf_new.extend(n.clone().map(|b| (b, g)));
                    segments.push((o, n, true));
                }
            }
            segments.push((po..eo, pn..en, false));
            (po, pn) = (eo, en);
        }
        // The block of moved lines (see `moved_lines`) that a removed (`-`)
        // or added (`+`) line is in.
        let moved = |side: char, i: usize| {
            it.moved_lines
                .iter()
                .find(|m| m.side == side && (m.start..m.start + m.len).contains(&(i as u32)))
        };
        // The removed lines that are shown with the added line they live
        // on in (see `code::pair_lines`).
        let mut paired_old: std::collections::HashSet<usize> = Default::default();
        // Each paired removed line's partner, for the gaps between pairs.
        let mut partners: HashMap<usize, usize> = HashMap::new();
        // Removed and added lines that are alike but couldn't pair without
        // crossing other pairs (see below).
        let mut crossed: Vec<(usize, usize)> = Vec::new();
        for (so, sn, reformatted) in segments {
            if reformatted {
                // Inline, only the new version; side by side, both.
                let len = if split {
                    so.len().max(sn.len())
                } else {
                    sn.len()
                };
                rows.extend((0..len).map(|k| {
                    (
                        (split && k < so.len()).then(|| so.start + k),
                        (k < sn.len()).then(|| sn.start + k),
                    )
                }));
                continue;
            }
            for op in capture_diff_slices(Algorithm::Myers, &ok[so.clone()], &nk[sn.clone()]) {
                let o = op.old_range().start + so.start..op.old_range().end + so.start;
                let n = op.new_range().start + sn.start..op.new_range().end + sn.start;
                if let DiffOp::Replace { .. } = op {
                    blocks.push((o.clone(), n.clone()));
                }
                match op {
                    DiffOp::Equal { .. } => rows.extend(o.zip(n).map(|(a, b)| (Some(a), Some(b)))),
                    // Each removed line that lives on in an added one is
                    // shown with it: inline above it, side by side beside
                    // it. Moved lines are shown where they were, with
                    // their note, and pair with nothing.
                    DiffOp::Replace { .. } => {
                        let (mut was, mut now) = (old[o.clone()].to_vec(), new[n.clone()].to_vec());
                        for (k, l) in was.iter_mut().enumerate() {
                            if moved('-', o.start + k).is_some() {
                                *l = "";
                            }
                        }
                        for (k, l) in now.iter_mut().enumerate() {
                            if moved('+', n.start + k).is_some() {
                                *l = "";
                            }
                        }
                        let pairs = crate::code::pair_lines(&was, &now);
                        paired_old.extend(pairs.iter().map(|p| o.start + p.0));
                        partners.extend(pairs.iter().map(|p| (o.start + p.0, n.start + p.1)));
                        // Lines that would pair but for the order, as a
                        // `let` that moved into a loop whose header paired:
                        // they stay where they are, with their changed
                        // words marked against each other.
                        let (mut was, mut now) = (was, now);
                        for &(i, j) in &pairs {
                            (was[i], now[j]) = ("", "");
                        }
                        for (i, j) in crate::code::pair_lines(&was, &now) {
                            crossed.push((o.start + i, n.start + j));
                            paired_old.insert(o.start + i);
                        }
                        rows.extend(crate::code::paired_rows(o, n, &pairs, split));
                    }
                    _ => {
                        rows.extend(o.map(|a| (Some(a), None)));
                        rows.extend(n.map(|b| (None, Some(b))));
                    }
                }
            }
        }
        // A row of reformatted lines.
        let rf_row = |&(o, n): &(Option<usize>, Option<usize>)| {
            (o.is_some() || n.is_some())
                && o.is_none_or(|a| rf_old.contains_key(&a))
                && n.is_none_or(|b| rf_new.contains_key(&b))
        };
        // Reformatted lines with tokens added (on the new side) or removed
        // (on the old side; inline, they are shown on the new side).
        let rf_added = |b: usize| rf_new[&b].added.iter().any(|t| t.line as usize == b);
        let rf_removed = |a: usize| rf_old[&a].removed.iter().any(|t| t.old.line as usize == a);
        // A row of a line whose names refer to other items, the same
        // text on both sides.
        let rt_row = |&(o, n): &(Option<usize>, Option<usize>)| match (o, n) {
            (Some(a), Some(b)) => {
                ok[a] == nk[b] && retargeted_at(true, a) && retargeted_at(false, b)
            }
            _ => false,
        };
        let changed_row = |r: &(Option<usize>, Option<usize>)| match *r {
            (o, n) if rf_row(r) => {
                n.is_some_and(|b| {
                    if split {
                        rf_added(b)
                    } else {
                        rf_new[&b].changes_new_line(b as u32)
                    }
                }) || o.is_some_and(rf_removed)
            }
            (Some(a), Some(b)) => ok[a] != nk[b] || rt_row(r),
            _ => true,
        };
        // Reformatted lines count as added or removed where they have
        // added or removed tokens, inline and side by side alike.
        let added = rows
            .iter()
            .filter(|r| {
                r.1.is_some()
                    && (r.0.is_none() || split)
                    && changed_row(r)
                    && !rf_row(r)
                    && !rt_row(r)
            })
            .count()
            + rf_new.keys().filter(|&&b| rf_added(b)).count();
        let removed = rows
            .iter()
            .filter(|r| {
                r.0.is_some()
                    && (r.1.is_none() || split)
                    && changed_row(r)
                    && !rf_row(r)
                    && !rt_row(r)
            })
            .count()
            + rf_old.keys().filter(|&&a| rf_removed(a)).count();
        // Line numbers in the files the two versions come from.
        let (old_start, new_start) = match it.status {
            Status::Removed => (it.info.line, it.info.line),
            _ => (it.old_line.unwrap_or(it.info.line), it.info.line),
        };
        // What names in the base version's lines refer to.
        let old_refs = match it.status {
            Status::Removed => &it.info.source_refs,
            _ => &it.old_source_refs,
        };
        let old_links = |o: usize| Links::Source {
            line: old_start + o,
            refs: old_refs,
            of: &it.info.id,
        };
        // Changed lines with their changed words marked. Moved lines are
        // shown whole.
        let mut marked_old: HashMap<usize, String> = HashMap::new();
        let mut marked_new: HashMap<usize, String> = HashMap::new();
        if it.status == Status::Changed {
            for (o, n) in &blocks {
                let o: Vec<usize> = o.clone().filter(|&a| moved('-', a).is_none()).collect();
                let n: Vec<usize> = n.clone().filter(|&b| moved('+', b).is_none()).collect();
                if o.is_empty() || n.is_empty() {
                    continue;
                }
                let old_html: Vec<String> = o
                    .iter()
                    .map(|&a| code_html(self, old[a], old_links(a)))
                    .collect();
                let new_html: Vec<String> = n
                    .iter()
                    .map(|&b| {
                        code_html(
                            self,
                            new[b],
                            Links::Source {
                                line: new_start + b,
                                refs: &it.info.source_refs,
                                of: &it.info.id,
                            },
                        )
                    })
                    .collect();
                if let Some((ma, mb)) = crate::code::mark_changed_lines(&old_html, &new_html) {
                    marked_old.extend(o.into_iter().zip(ma));
                    marked_new.extend(n.into_iter().zip(mb));
                }
            }
            // A crossed pair is marked on its own: the block's word diff
            // follows the order of its lines, which these two don't keep.
            for &(a, b) in &crossed {
                let old_html = code_html(self, old[a], old_links(a));
                let new_html = code_html(
                    self,
                    new[b],
                    Links::Source {
                        line: new_start + b,
                        refs: &it.info.source_refs,
                        of: &it.info.id,
                    },
                );
                if let Some((ma, mb)) = crate::code::mark_changed_lines(&[old_html], &[new_html]) {
                    marked_old.extend(ma.into_iter().map(|h| (a, h)));
                    marked_new.extend(mb.into_iter().map(|h| (b, h)));
                }
            }
        }
        // Whole lines of reformatted groups that were added or removed.
        let rf_adds = |b: usize| {
            rf_new
                .get(&b)
                .is_some_and(|g| g.adds_line(b as u32, new[b]))
        };
        let rf_removes = |a: usize| {
            rf_old
                .get(&a)
                .is_some_and(|g| g.removes_line(a as u32, old[a]))
        };
        let new_code = |n: usize| {
            if let Some(html) = marked_new.get(&n) {
                return html.clone();
            }
            let html = code_html(
                self,
                new[n],
                Links::Source {
                    line: new_start + n,
                    refs: &it.info.source_refs,
                    of: &it.info.id,
                },
            );
            // The added tokens of a reformatted line, and inline, the
            // removed ones where they were; the same for the segments of
            // paths that name the same item, marked as no change.
            let Some(g) = rf_new.get(&n) else {
                return html;
            };
            let on_line = |spans: &[model::TokenSpan]| -> Vec<(usize, usize)> {
                spans
                    .iter()
                    .filter(|t| t.line as usize == n)
                    .map(|t| (t.start as usize, t.end as usize))
                    .collect()
            };
            /// Inline, the removed tokens shown on line `n`.
            fn at_line(
                removed: &[model::RemovedTokens],
                n: usize,
                split: bool,
            ) -> Vec<(usize, &str)> {
                if split {
                    return Vec::new();
                }
                removed
                    .iter()
                    .filter(|t| t.at.line as usize == n)
                    .map(|t| (t.at.start as usize, t.text.as_str()))
                    .collect()
            }
            let changed = !g.only_reformatted();
            let added = if changed && !rf_adds(n) {
                on_line(&g.added)
            } else {
                Vec::new()
            };
            let removed = if changed {
                at_line(&g.removed, n, split)
            } else {
                Vec::new()
            };
            let re_added = on_line(&g.requalified_added);
            let re_removed = at_line(&g.requalified_removed, n, split);
            if added.is_empty()
                && removed.is_empty()
                && re_added.is_empty()
                && re_removed.is_empty()
            {
                return html;
            }
            crate::code::mark_spans(&html, &added, &removed, &re_added, &re_removed)
        };
        let old_code = |o: usize| {
            if let Some(html) = marked_old.get(&o) {
                return html.clone();
            }
            let html = code_html(self, old[o], old_links(o));
            let Some(g) = rf_old.get(&o) else {
                return html;
            };
            let on_line = |removed: &[model::RemovedTokens]| -> Vec<(usize, usize)> {
                removed
                    .iter()
                    .filter(|t| t.old.line as usize == o)
                    .map(|t| (t.old.start as usize, t.old.end as usize))
                    .collect()
            };
            let removed = if !g.only_reformatted() && !rf_removes(o) {
                on_line(&g.removed)
            } else {
                Vec::new()
            };
            let unqualified = on_line(&g.requalified_removed);
            if removed.is_empty() && unqualified.is_empty() {
                return html;
            }
            crate::code::mark_removed_spans(&html, &removed, &unqualified)
        };
        // The names on a line that refer to other items, marked.
        let rt_mark = |html: String, old_side: bool, i: usize| -> String {
            let spans: Vec<(usize, usize)> = it
                .retargeted
                .iter()
                .filter(|r| (if old_side { r.old_line } else { r.line }) as usize == i)
                .map(|r| {
                    let col = r.col as usize;
                    (col, col + r.name.chars().count())
                })
                .collect();
            if spans.is_empty() {
                html
            } else {
                crate::code::mark_retargeted(&html, &spans)
            }
        };
        // What the names of a retargeted line refer to: inline, before
        // and now; side by side, each side's. Inline, the module path both
        // targets share is left out, so that the new target fits on the
        // note's line; the full paths are in its title.
        let rt_note = |old_side: bool, i: usize| -> String {
            let target = |t: &Option<model::Ref>, skip: usize| match t {
                Some(t) => {
                    let path = self.short_path(&t.path);
                    let text = path.split("::").skip(skip).collect::<Vec<_>>().join("::");
                    (self.ref_link_as(t, &text), path.to_string())
                }
                None => (
                    "nothing resolved".to_string(),
                    "nothing resolved".to_string(),
                ),
            };
            let (notes, titles): (Vec<String>, Vec<String>) = it
                .retargeted
                .iter()
                .filter(|r| (if old_side { r.old_line } else { r.line }) as usize == i)
                .map(|r| match (split, old_side) {
                    (false, _) => {
                        let skip = match (&r.old, &r.new) {
                            (Some(o), Some(n)) => model::shared_segments(
                                self.short_path(&o.path),
                                self.short_path(&n.path),
                            ),
                            _ => 0,
                        };
                        let ((old, old_path), (new, new_path)) =
                            (target(&r.old, skip), target(&r.new, skip));
                        (format!("{old} → {new}"), format!("{old_path} → {new_path}"))
                    }
                    (true, true) => {
                        let (old, path) = target(&r.old, 0);
                        (format!("was {old}"), format!("was {path}"))
                    }
                    (true, false) => {
                        let (new, path) = target(&r.new, 0);
                        (format!("now {new}"), format!("now {path}"))
                    }
                })
                .unzip();
            format!(
                r#"<span class="rt-note" title="{}"><span class="mv-t">{}</span></span>"#,
                esc(&titles.join("; ")),
                notes.join("; ")
            )
        };
        // The brackets whose partners are on changed lines, wrapped so
        // that hovering one shows the other (see `code::brackets`). Inline,
        // an unchanged line is on both sides and has the ids of both.
        use crate::code::brackets::{Line, line_ids, pair, wrap};
        let (old_html, new_html, old_pairs, new_pairs, same_old) = {
            let old_html: Vec<String> = (0..old.len())
                .map(|a| rt_mark(old_code(a), true, a))
                .collect();
            let new_html: Vec<String> = (0..new.len())
                .map(|b| rt_mark(new_code(b), false, b))
                .collect();
            let mut old_changed = vec![false; old.len()];
            let mut new_changed = vec![false; new.len()];
            // For each new line on an unchanged row, its old line.
            let mut same_old: Vec<Option<usize>> = vec![None; new.len()];
            for r in &rows {
                // A retargeted line's brackets are where they were.
                let changed = changed_row(r) && !rt_row(r);
                if let Some(a) = r.0 {
                    old_changed[a] |= changed;
                }
                if let Some(b) = r.1 {
                    new_changed[b] |= changed;
                    if !changed && !split {
                        same_old[b] = r.0;
                    }
                }
            }
            let side = |html: &[String], changed: &[bool], prefix: &str, skip_removed: bool| {
                let lines: Vec<Line> = html
                    .iter()
                    .zip(changed)
                    .map(|(html, &changed)| Line { html, changed })
                    .collect();
                pair(&lines, prefix, skip_removed)
            };
            let old_pairs = side(&old_html, &old_changed, "o", false);
            let new_pairs = side(&new_html, &new_changed, "n", true);
            (old_html, new_html, old_pairs, new_pairs, same_old)
        };
        let (old_ids, new_ids) = (&old_pairs.ids, &new_pairs.ids);
        let old_code = |a: usize| wrap(&old_html[a], &line_ids(&[&old_ids[a]]), false);
        let new_code = |b: usize| {
            let ids = match same_old[b] {
                Some(a) => line_ids(&[&old_ids[a], &new_ids[b]]),
                None => line_ids(&[&new_ids[b]]),
            };
            wrap(&new_html[b], &ids, true)
        };
        let nonempty = |s: String| if s.is_empty() { " ".to_string() } else { s };
        // Lines inside `unsafe` code that changed get a stripe, and the
        // first one says what it is.
        let uns = |old: bool, no: usize| -> (&'static str, String) {
            if !crate::unsafety::marks_line(&it.unsafe_code, old, no) {
                return ("", String::new());
            }
            (" uns", crate::unsafety::note_at(&it.unsafe_code, old, no))
        };
        // The reviewer's comments on chosen lines (see `line_notes`).
        let lnotes =
            crate::line_notes::ForUnit::new(&it.info.id, &crate::line_notes::Sides::of_item(it));
        // The lines of a row, as `(base side, number)`, by which line
        // comments are placed: inline, a removed line by its base number
        // and any other by the PR's; side by side, both sides of a changed
        // row.
        let row_lines = |r: usize| -> Vec<(bool, usize)> {
            let (o, n) = rows[r];
            match (o, n) {
                (Some(a), Some(b)) if split && changed_row(&(o, n)) => {
                    vec![(true, old_start + a), (false, new_start + b)]
                }
                (_, Some(b)) => vec![(false, new_start + b)],
                (Some(a), None) => vec![(true, old_start + a)],
                (None, None) => Vec::new(),
            }
        };
        // The `data-lc` attribute of a line's number, and whether a
        // comment covers it.
        let lc_attr = |old: bool, line: usize| -> String {
            format!(
                r#" data-lc="{}"{}"#,
                crate::line_notes::key(old, line),
                if lnotes.covers(old, line) {
                    " data-lc-on"
                } else {
                    ""
                }
            )
        };
        // The PR's review threads under the rows of their lines.
        let threads = self.item_threads(&it.info.id);
        let threads_at = |r: usize| -> Vec<&model::ReviewThread> {
            let (o, n) = rows[r];
            threads
                .iter()
                .copied()
                .filter(|t| {
                    let at = if t.left {
                        o.map(|a| old_start + a)
                    } else {
                        n.map(|b| new_start + b)
                    };
                    at.is_some() && t.line == at
                })
                .collect()
        };
        // The items whose references already have their label (see
        // `code::quiet_labels`), in the order the rows are rendered.
        let labeled: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
        // A line's code, with its labels: none on the base side, which
        // only shows what the PR removes, and on the PR's side only the
        // first of each item's shown references. A line in a fold isn't
        // shown, so it takes no label from the lines after it.
        let quiet = |html: String, base: bool, shown: bool| -> String {
            crate::code::quiet_labels(&html, |id| {
                !base && (!shown || labeled.borrow_mut().insert(id.to_string()))
            })
        };
        // Removed lines of a changed item of which nothing lives on in an
        // added line (no marked words, see `mark_changed_lines`, and no
        // added line that they are paired with): they are faded, so that
        // they read as gone before their end is reached.
        let gone = |a: usize| {
            if it.status == Status::Changed
                && !paired_old.contains(&a)
                && !marked_old
                    .get(&a)
                    .is_some_and(|h| crate::code::has_marks(h))
            {
                " gone"
            } else {
                ""
            }
        };
        // The rows of the item's doc comment and signature, which come
        // first. Both are shown above the source, with their changes
        // marked, so their lines are folded into one row, changed or not,
        // unless a review thread or line comment is on them.
        let doc_rows = rows
            .iter()
            .take_while(|&&(o, n)| o.is_none_or(|a| a < oh) && n.is_none_or(|b| b < nh))
            .count();
        let doc_fold = doc_rows > 0
            && (0..doc_rows).all(|r| {
                threads_at(r).is_empty()
                    && row_lines(r)
                        .iter()
                        .all(|&(o, l)| !lnotes.covers(o, l) && !lnotes.ends_at(o, l))
            });
        // The closing brace of a function whose signature is folded is
        // left out, unless a review thread or line comment is on it.
        let brace_rows = if doc_fold && oh + nh > od + nd {
            rows.iter()
                .rev()
                .take_while(|&&(o, n)| o.is_none_or(|a| a >= ob) && n.is_none_or(|b| b >= nb))
                .count()
        } else {
            0
        };
        let end = rows.len() - brace_rows;
        let end = if (end..rows.len()).all(|r| {
            threads_at(r).is_empty()
                && row_lines(r)
                    .iter()
                    .all(|&(o, l)| !lnotes.covers(o, l) && !lnotes.ends_at(o, l))
        }) {
            end
        } else {
            rows.len()
        };
        // The rails beside blocks that changed whole, by row: inline one
        // list for both sides, side by side one for each. A block whose
        // opening or closing line isn't shown, as a function's body when
        // its signature is folded and its closing brace left out, gets
        // none: its rail would seem to belong to a block inside it.
        let docs_folded = doc_fold && !unfolded.contains(&0);
        let hidden = |r: usize| r >= end || docs_folded && r < doc_rows;
        // What the first line of a moved block says, on a line of its own
        // above the line: where the block went or came from. The other
        // lines get an empty note, for the rule along the block, which
        // ends in a hook on the last one. A block that starts in the
        // folded signature has its note on the first line that is shown
        // (`mv-lead`, see `canvas::on_unfold`), and one that ends with the
        // left out closing brace has its hook on the line before.
        let moved_note = |side: char, i: usize| -> String {
            let Some(m) = moved(side, i) else {
                return String::new();
            };
            let (header, brace) = if side == '-' { (oh, ob) } else { (nh, nb) };
            let start = m.start as usize;
            let stop = start + m.len as usize;
            let stop = if end < rows.len() {
                stop.min(brace)
            } else {
                stop
            };
            let last = if stop == i + 1 { " mv-last" } else { "" };
            let lead = docs_folded && start < header && i == header;
            if start != i && !lead {
                return format!(r#"<span class="mv-note mv-cont{last}"></span>"#);
            }
            let lead = if lead { " mv-lead" } else { "" };
            let dir = match side {
                '-' => "moved to",
                _ if m.extracted => "extracted from",
                _ => "moved from",
            };
            let target = match self.item(&m.other) {
                Some(o) if m.other != it.info.id => {
                    // The module, if it is another one: the name alone is
                    // often the same.
                    let module = if o.info.module == it.info.module {
                        String::new()
                    } else {
                        format!(
                            " in <code>{}</code>",
                            esc_name(&self.path_apart(&o.info.module, &it.info.module))
                        )
                    };
                    format!(
                        r#"<a class="ref" data-id="{}" data-kind="{}" data-path="{}"{}>{}</a>{module}, line {}"#,
                        esc(&o.info.id),
                        o.info.kind.css(),
                        esc(&o.info.id),
                        crate::nav::item_href(&o.info.id),
                        esc_name(&self.display_name(o)),
                        m.other_line
                    )
                }
                _ => format!("line {}", m.other_line),
            };
            format!(
                r#"<span class="mv-note{lead}{last}"><span class="mv-t">{dir} {target}</span></span>"#
            )
        };
        let (old_rails, new_rails) = {
            let mut old_row = vec![None; old.len()];
            let mut new_row = vec![None; new.len()];
            for (r, &(o, n)) in rows.iter().enumerate() {
                if let Some(a) = o {
                    old_row[a].get_or_insert(r);
                }
                if let Some(b) = n {
                    new_row[b].get_or_insert(r);
                }
            }
            use crate::code::brackets::{Rail, Side};
            let by_row = |p: &crate::code::brackets::Pairs, row: &[Option<usize>], removed| {
                p.rails
                    .iter()
                    .filter_map(|&r| {
                        let (first, last) = (row[r.first]?, row[r.last]?);
                        let side = if removed {
                            Side::Removed
                        } else if rows[first..=last]
                            .iter()
                            .any(|r| r.0.is_some() && changed_row(r))
                        {
                            Side::Added
                        } else {
                            Side::AddedOnly
                        };
                        (!hidden(first) && !hidden(last))
                            .then_some((Rail { first, last, ..r }, side))
                    })
                    .collect::<Vec<_>>()
            };
            let (o, n) = (
                by_row(&old_pairs, &old_row, true),
                by_row(&new_pairs, &new_row, false),
            );
            if split {
                (
                    crate::code::brackets::rails_html(rows.len(), &o, |_| None),
                    crate::code::brackets::rails_html(rows.len(), &n, |_| None),
                )
            } else {
                let both: Vec<_> = o.into_iter().chain(n).collect();
                // Rows with a line of one side only; reformatted lines are
                // shown on both.
                // A blank line has no code for the rail to cross.
                let indent = |l: &str| {
                    if l.trim().is_empty() {
                        usize::MAX
                    } else {
                        l.chars().take_while(|c| c.is_whitespace()).count()
                    }
                };
                let only_on = |k: usize| match rows[k] {
                    (Some(a), None) => Some((true, indent(old[a]))),
                    (None, Some(b)) if !rf_row(&rows[k]) => Some((false, indent(new[b]))),
                    _ => None,
                };
                (
                    crate::code::brackets::rails_html(rows.len(), &both, only_on),
                    vec![String::new(); rows.len()],
                )
            }
        };
        // Inline, a gap sets each pair, and each run of lines without a
        // partner, apart from the next.
        let pair_gaps = if split {
            Vec::new()
        } else {
            crate::code::pair_gaps(
                &rows,
                |a| partners.get(&a).copied(),
                |r| matches!(rows[r], (Some(_), None) | (None, Some(_))) && !rf_row(&rows[r]),
            )
        };
        let row_line_html = |r: usize, shown: bool| -> String {
            let (o, n) = rows[r];
            let rail = |side: &str| {
                if side == "o" {
                    &old_rails[r]
                } else {
                    &new_rails[r]
                }
            };
            if split {
                let same = !changed_row(&(o, n));
                let rf = rf_row(&(o, n));
                let rt = rt_row(&(o, n));
                let cell = |idx: Option<usize>,
                            start: usize,
                            class: &str,
                            side: &str,
                            code: &dyn Fn(usize) -> String| match idx {
                    Some(i) => {
                        let tag = if class == "del" { '-' } else { '+' };
                        let mv = !same && moved(tag, i).is_some();
                        let (un, un_note) = uns(side == "o", start + i);
                        // An unchanged line is the PR's on both sides.
                        let lc = match n {
                            Some(b) if same => lc_attr(false, new_start + b),
                            _ => lc_attr(side == "o", start + i),
                        };
                        format!(
                            r#"<span class="no {side}"{lc}>{}</span><span class="ln {}{}{}{un}" data-t="{}">{un_note}{}{}{}</span>"#,
                            start + i,
                            if rf && class == "add" && rf_adds(i) {
                                "add rfa"
                            } else if rf && class == "del" && rf_removes(i) {
                                "del rfa"
                            } else if rf {
                                "rf"
                            } else if rt {
                                "rt"
                            } else if same {
                                ""
                            } else {
                                class
                            },
                            if mv { " mv" } else { "" },
                            if !same && !rf && !rt && class == "del" {
                                gone(i)
                            } else {
                                ""
                            },
                            if same || rf && !changed_row(&(o, n)) {
                                String::new()
                            } else if rt {
                                "~".to_string()
                            } else {
                                tag.to_string()
                            },
                            if mv {
                                moved_note(tag, i)
                            } else if rt {
                                rt_note(side == "o", i)
                            } else {
                                String::new()
                            },
                            rail(side),
                            nonempty(quiet(code(i), side == "o", shown))
                        )
                    }
                    None => {
                        format!(
                            r#"<span class="no {side}"></span><span class="ln gap">{} </span>"#,
                            rail(side)
                        )
                    }
                };
                cell(o, old_start, "del", "o", &old_code)
                    + &cell(n, new_start, "add", "n", &new_code)
            } else {
                let (class, tag, idx, no, code) = match (o, n) {
                    // A line whose names refer to other items, with the
                    // same text.
                    (Some(_), Some(b)) if rt_row(&(o, n)) => {
                        ("rt", '~', b, new_start + b, new_code(b))
                    }
                    (_, Some(b)) if o.is_some() => ("", ' ', b, new_start + b, new_code(b)),
                    // A reformatted line: wholly added, with some tokens
                    // added or removed (`~`), or only reformatted.
                    (None, Some(b)) if rf_adds(b) => {
                        ("add rfa", '+', b, new_start + b, new_code(b))
                    }
                    (None, Some(b))
                        if rf_new.get(&b).is_some_and(|g| g.changes_new_line(b as u32)) =>
                    {
                        ("rf", '~', b, new_start + b, new_code(b))
                    }
                    (None, Some(b)) if rf_new.contains_key(&b) => {
                        ("rf", ' ', b, new_start + b, new_code(b))
                    }
                    (None, Some(b)) => ("add", '+', b, new_start + b, new_code(b)),
                    (Some(a), _) => ("del", '-', a, old_start + a, old_code(a)),
                    (None, None) => unreachable!(),
                };
                let mv =
                    matches!(tag, '+' | '-') && class != "add rfa" && moved(tag, idx).is_some();
                let (un, un_note) = uns(tag == '-', no);
                let pg = if pair_gaps[r] { " pg" } else { "" };
                format!(
                    r#"<span class="ln {class}{}{}{pg}{un}" data-t="{}" data-no="{no}"{}>{}{}{un_note}{}{}</span>"#,
                    if mv { " mv" } else { "" },
                    if class == "del" { gone(idx) } else { "" },
                    if tag == ' ' {
                        String::new()
                    } else {
                        tag.to_string()
                    },
                    lc_attr(tag == '-', no),
                    // First, so that on a phone the note can go above the
                    // line number in the row's flow.
                    if mv {
                        moved_note(tag, idx)
                    } else if tag == '~' && class == "rt" {
                        rt_note(false, idx)
                    } else {
                        String::new()
                    },
                    crate::code::gutter(o.map(|a| old_start + a), n.map(|b| new_start + b), tag),
                    old_rails[r],
                    nonempty(quiet(code, tag == '-', shown))
                )
            }
        };
        // One row of the diff, with the threads on its line.
        let row_html = |r: usize, shown: bool| -> String {
            let list = threads_at(r);
            row_line_html(r, shown)
                + &crate::threads::row_html(self, &list, split)
                + &lnotes.boxes_at(self, &row_lines(r))
        };
        // The rows that the folds of unchanged lines are made of: past the
        // folded doc comment, whose changes need no context in the code,
        // and up to the closing brace.
        let code_rows = if doc_fold { doc_rows } else { 0 }..end;
        // Unchanged lines more than `CONTEXT` rows away from a change are
        // folded: a button in their place shows them. Runs of fewer than
        // `MIN_FOLD` lines are shown, since the button takes a line too.
        const CONTEXT: usize = 3;
        const MIN_FOLD: usize = 2;
        let mut gaps: Vec<std::ops::Range<usize>> = Vec::new();
        if doc_fold {
            gaps.push(0..doc_rows);
        }
        if rows[code_rows.clone()].iter().any(changed_row) {
            // Lines with a review thread stay shown, like changed ones, and
            // so do all reformatted lines of a group with changed tokens:
            // the rest of the call or literal that changed.
            let in_changed_group = |(o, n): (Option<usize>, Option<usize>)| {
                o.and_then(|a| rf_old.get(&a))
                    .or_else(|| n.and_then(|b| rf_new.get(&b)))
                    .is_some_and(|g| !g.only_reformatted())
            };
            let near = |i: usize| {
                in_changed_group(rows[i])
                    || (i.saturating_sub(CONTEXT).max(code_rows.start)..(i + CONTEXT + 1).min(end))
                        .any(|r| {
                            changed_row(&rows[r])
                                || !threads_at(r).is_empty()
                                || row_lines(r).iter().any(|&(o, l)| lnotes.ends_at(o, l))
                        })
            };
            let mut i = code_rows.start;
            while i < end {
                let start = i;
                while i < end && !near(i) {
                    i += 1;
                }
                if i - start >= MIN_FOLD {
                    gaps.push(start..i);
                }
                i += 1;
            }
        }
        // In review mode, each part between folds starts with the review
        // controls of the hunks that start in it (see `review::hunks`), and
        // a part with controls is boxed together with them (`.hunk`), so
        // that the controls clearly belong to the lines below them. `lines`:
        // what shows the part's rows (the folded doc comment's row, then
        // the lines after it).
        let part_html = |part: std::ops::Range<usize>, lines: String| -> String {
            let (mut olds, mut news) = (Vec::new(), Vec::new());
            for &(o, n) in rows[part.clone()].iter().filter(|r| changed_row(r)) {
                olds.extend(o.map(|a| old_start + a));
                news.extend(n.map(|b| new_start + b));
            }
            // A link to the part's first changed line on GitHub, for its
            // review bar.
            let first_added = rows[part.clone()]
                .iter()
                .find(|r| changed_row(r))
                .is_some_and(|r| r.0.is_none());
            let hunk = crate::review::Hunk {
                id: String::new(),
                new: news.clone(),
                old: olds.clone(),
                starts_added: first_added,
                ..Default::default()
            };
            let gh = self.hunk_link(it, &hunk);
            match crate::review::hunk_controls(&it.info.id, &olds, &news) {
                // Outside review mode, a change has no link of its own: the
                // item's link (in a card's header or an item's row) leads to
                // its first change.
                c if c.is_empty() => lines,
                c => format!(
                    r#"<span class="hunk"><span class="hunk-rv">{c}{gh}</span>{lines}</span>"#
                ),
            }
        };
        let rows_html =
            |part: std::ops::Range<usize>| -> String { part.map(|r| row_html(r, true)).collect() };
        let mut folded = 0;
        let mut body = String::new();
        let mut r = 0;
        // The doc comment's row, which goes in the part after it: a change
        // can go on from the docs into the code. A change to the docs or
        // signature alone has its controls above the source (see
        // `item_body_html`), so the row is then in no change's box.
        let mut docs_row = String::new();
        let docs_apart = {
            use crate::review::Part;
            let hunks = crate::review::hunks_of(&it.info.id);
            hunks.iter().any(|h| h.part != Part::Source)
                && !hunks.iter().any(|h| {
                    h.part == Part::Source
                        && (h.old.iter().any(|&l| l < old_start + oh)
                            || h.new.iter().any(|&l| l < new_start + nh))
                })
        };
        for g in &gaps {
            if !(doc_fold && g.start == 0) {
                let from = if docs_row.is_empty() { r } else { 0 };
                body += &part_html(
                    from..g.start,
                    std::mem::take(&mut docs_row) + &rows_html(r..g.start),
                );
            }
            let shown = unfolded.contains(&g.start);
            let inner: String = g.clone().map(|r| row_html(r, shown)).collect();
            if doc_fold && g.start == 0 {
                docs_row = if shown {
                    inner
                } else {
                    let (mut plus, mut minus) = (0, 0);
                    for r in g.clone().filter(|&r| changed_row(&rows[r])) {
                        plus += usize::from(rows[r].1.is_some());
                        minus += usize::from(rows[r].0.is_some());
                    }
                    let what = match (od + nd > 0, oh + nh > od + nd) {
                        (true, true) => "docs and signature",
                        (false, true) => "signature",
                        _ => "docs",
                    };
                    let what = format!(
                        "{} {} of {what}",
                        g.len(),
                        if g.len() == 1 { "line" } else { "lines" }
                    );
                    let what = if plus + minus == 0 {
                        what
                    } else {
                        format!("{what}, changed +{plus} −{minus}")
                    };
                    format!(
                        r#"<span class="{}unfold docs-fold" data-unfold="0" title="Show these lines">↑ {what}, shown above</span><span class="fold" hidden>{inner}</span>"#,
                        if split { "skip " } else { "ln skip " },
                    )
                };
                if docs_apart {
                    body += &std::mem::take(&mut docs_row);
                }
                r = g.end;
                continue;
            }
            if shown {
                body += &inner;
            } else {
                folded += 1;
                let arrow = if g.start == 0 {
                    "↑"
                } else if g.end == end {
                    "↓"
                } else {
                    "↕"
                };
                body += &format!(
                    r#"<span class="{}unfold" data-unfold="{}" title="Show these lines">{arrow} {} unchanged lines</span><span class="fold" hidden>{inner}</span>"#,
                    if split { "skip " } else { "ln skip " },
                    g.start,
                    g.len()
                );
            }
            r = g.end;
        }
        let from = if docs_row.is_empty() { r } else { 0 };
        body += &part_html(from..end, docs_row + &rows_html(r..end));
        body += &lnotes.stale_html(self);
        let code = format!(
            r#"<div class="src-code" data-item="{}">{}{}</div>"#,
            esc(&it.info.id),
            if split {
                format!(r#"<div class="sbs">{body}</div>"#)
            } else {
                format!(
                    "<pre {}>{body}</pre>",
                    crate::code::gutter_style((old_start + old.len()).max(new_start + new.len()))
                )
            },
            if folded > 1 {
                format!(
                    r#"<button class="mini unfold-all" data-unfold-all>Show all {} lines</button>"#,
                    rows.len()
                )
            } else {
                String::new()
            }
        );
        // A change to the body or definition starts open, whatever its
        // size: the largest changes need the most attention, and their
        // unchanged lines are folded. So does a new function, and a small
        // new item of another kind, whose definition is shown above its
        // source already. An impl's members follow it with their own
        // source. An open review thread opens the source too.
        let starts_open = match it.status {
            Status::Changed => it.changes.body && added + removed > 0,
            Status::Added => match it.info.kind {
                Kind::Impl => false,
                Kind::Fn | Kind::Method | Kind::TraitMethod => true,
                _ => it.source.len() <= SMALL_BODY,
            },
            _ => false,
        };
        let open = open.unwrap_or(starts_open || threads.iter().any(|t| !t.resolved));
        // Changed lines that were moved, on either side.
        let moved_count = rows
            .iter()
            .filter(|&&(o, n)| changed_row(&(o, n)))
            .map(|&(o, n)| {
                usize::from(o.is_some_and(|a| moved('-', a).is_some()))
                    + usize::from(n.is_some_and(|b| moved('+', b).is_some()))
            })
            .sum::<usize>();
        // A new type alias's lines are extracted from a signature rather
        // than moved as they are.
        let moved_word = if !it.moved_lines.is_empty() && it.moved_lines.iter().all(|m| m.extracted)
        {
            "extracted"
        } else {
            "moved"
        };
        // Names that refer to other items with the same text.
        let retargeted = it.retargeted.len();
        // Retargeted lines alone change no text: no `+0 −0`.
        let counts = if added + removed == 0 && retargeted > 0 {
            String::new()
        } else {
            format!(r#"<span class="d-add">+{added}</span> <span class="d-del">−{removed}</span>"#)
        };
        let stats = format!(
            r#"{counts}{}{}{}"#,
            if moved_count > 0 {
                format!(r#" <span class="d-mv">({moved_count} {moved_word})</span>"#)
            } else {
                String::new()
            },
            match retargeted {
                0 => String::new(),
                1 => r#" <span class="d-mv">(a name refers to another item)</span>"#.to_string(),
                n => format!(r#" <span class="d-mv">({n} names refer to other items)</span>"#),
            },
            // A formatting-only item says so below.
            match (opts.ignore_ws, !rf_new.is_empty() && !it.changes.cosmetic) {
                (true, true) => r#" <span class="dim">(whitespace and reformatting hidden)</span>"#,
                (true, false) => r#" <span class="dim">(whitespace hidden)</span>"#,
                (false, true) => r#" <span class="dim">(reformatting hidden)</span>"#,
                (false, false) => "",
            }
        );
        // A long path wraps after a `/` rather than past a card's edge.
        let where_ = format!(
            "{}{}:{}{}",
            self.moved_from_line(it)
                .map_or(String::new(), |from| format!("{from} → ")),
            esc(&it.info.file).replace('/', "/<wbr>"),
            it.info.line,
            crate::threads::summary_note(&threads)
        );
        let (class, summary) = match it.status {
            Status::Changed if it.changes.body => {
                let what = if it.info.kind.is_callable() {
                    "Body changed"
                } else {
                    "Definition changed"
                };
                ("m-chg", format!("<b>{what}</b> {stats} · {where_}"))
            }
            Status::Added | Status::Removed => {
                let moved = if moved_count > 0 {
                    format!(r#", <span class="d-mv">{moved_count} {moved_word}</span>"#)
                } else {
                    String::new()
                };
                let what = if it.status == Status::Added {
                    "Source"
                } else {
                    "Removed source"
                };
                let n = it.source.len();
                ("", format!("<b>{what}</b> · {where_} · {n} lines{moved}"))
            }
            _ if it.changes.cosmetic => (
                "",
                format!("<b>Source</b> {stats} (formatting, comments or imports only) · {where_}"),
            ),
            _ if added + removed + retargeted > 0 => {
                ("", format!("<b>Source</b> {stats} · {where_}"))
            }
            _ => (
                "",
                format!("<b>Source</b> · {where_} · {} lines", it.source.len()),
            ),
        };
        // On a `stage` page, the imports it brings along, in the same fold.
        let (imports, imports_html) = self.imports_html(it);
        let summary = match imports {
            0 => summary,
            1 => format!("{summary} · 1 import change"),
            n => format!("{summary} · {n} import changes"),
        };
        let html = format!(
            r#"<details class="src {}" {} {}><summary>{summary}</summary>{code}{imports_html}</details>"#,
            // The marker is drawn around it; this only colors the summary.
            class.replace("m-", "src-"),
            match (card, open) {
                // See `canvas::on_details_toggle`.
                (true, true) => format!(r#"data-src="{}" data-rendered-open"#, esc(&it.info.id)),
                (true, false) => format!(r#"data-src="{}""#, esc(&it.info.id)),
                (false, _) => String::new(),
            },
            if open { "open" } else { "" },
        );
        Some(Seg::new(class, html))
    }

    fn sig_inner(&self, it: &Item, scope: &str) -> String {
        use crate::code::{Links, code_html, sig_diff_html};
        let new = self.sig_for(it, scope);
        let refs = &it.info.sig_refs;
        // Where the shown signature links names.
        let at: &[u32] = if it.info.sig_public.as_deref() == Some(new) {
            &it.info.sig_public_links
        } else {
            &it.info.sig_links
        };
        let plain = |note: &str| {
            let note = if note.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="sig-note">{note}</div>"#)
            };
            format!(
                r#"<pre class="sig">{}</pre>{note}"#,
                code_html(
                    self,
                    new,
                    Links::Sig {
                        refs,
                        at,
                        base: 0,
                        diff_of: None,
                    }
                )
            )
        };
        if !it.changes.signature {
            return plain("");
        }
        let public_view = !within(scope, self.mod_of(it));
        let has_public = it.info.sig_public.is_some() || it.old_sig_public.is_some();
        let structured = if public_view && has_public {
            it.sig_diff_public.as_ref()
        } else {
            it.sig_diff.as_ref()
        };
        match structured {
            Some(diff)
                if diff
                    .spans
                    .iter()
                    .any(|s| !matches!(s, model::DiffSpan::Same { .. })) =>
            {
                crate::code::structured_diff_html(self, diff, refs, at, &it.info.id)
            }
            Some(_) if public_view && has_public => plain(
                "Only private parts of the definition changed; expand the full definition below.",
            ),
            Some(_) => plain("The signature changed in a way the diff can't show."),
            // The analysis could not parse the signatures: token diff.
            None => match &it.old_sig {
                Some(old_full) => {
                    let old = if public_view {
                        it.old_sig_public.as_deref().unwrap_or(old_full)
                    } else {
                        old_full
                    };
                    if old == new {
                        plain(
                            "Only private parts of the definition changed; expand the full definition below.",
                        )
                    } else {
                        format!(
                            r#"<div class="sig-block"><pre class="sig sig-diff">{}</pre></div>"#,
                            sig_diff_html(self, old, new, refs, at, &it.info.id)
                        )
                    }
                }
                None => {
                    plain("Same text, but names in the signature now refer to different items.")
                }
            },
        }
    }
}

/// The trait and self type of an impl, as written in its header
/// (`impl<T> Log for Arc<T> where …` → `Some("Log")`, `Some("Arc<T>")`).
pub fn impl_parts(header: &str) -> (Option<String>, Option<String>) {
    let line = header.lines().next().unwrap_or("");
    let line = line.split(" where ").next().unwrap_or(line).trim();
    let rest = line.strip_prefix("unsafe ").unwrap_or(line);
    let Some(mut rest) = rest.strip_prefix("impl") else {
        return (None, None);
    };
    // Skip the impl's own generic parameters.
    if rest.starts_with('<') {
        let mut depth = 0;
        for (i, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                // `->` in `F: Fn() -> u8` is not a closing bracket.
                '>' if rest[..i].ends_with('-') => {}
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        rest = &rest[i + 1..];
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let rest = rest.trim();
    // ` for ` outside of angle brackets separates trait and self type.
    let mut depth = 0i32;
    let mut split = None;
    for (i, c) in rest.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if rest[..i].ends_with('-') => {}
            '>' | ')' | ']' => depth -= 1,
            ' ' if depth == 0 && rest[i..].starts_with(" for ") => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let clean = |s: &str| {
        let s = s.trim().trim_start_matches('!');
        // Paths are shown by their last segment, like everywhere else.
        let base = s.split('<').next().unwrap_or(s);
        let short = base.rsplit("::").next().unwrap_or(base);
        format!("{short}{}", &s[base.len()..])
    };
    match split {
        Some(i) => (
            Some(clean(&rest[..i])),
            Some(rest[i + 5..].trim().to_string()),
        ),
        None if rest.is_empty() => (None, None),
        None => (None, Some(rest.to_string())),
    }
}

/// Sort order of items in listings: by kind (as rustdoc does), then name.
/// How many of an item's first lines are its doc comment: `///` and
/// `//!` lines, `/** */` blocks and `#[doc = ...]` attributes.
pub fn leading_doc_lines(lines: &[&str]) -> usize {
    let mut n = 0;
    while let Some(l) = lines.get(n).map(|l| l.trim_start()) {
        let line_doc = (l.starts_with("///") && !l.starts_with("////")) || l.starts_with("//!");
        let attr = l
            .strip_prefix("#[doc")
            .is_some_and(|a| a.trim_start().starts_with('='));
        if line_doc || (attr && l.trim_end().ends_with(']')) {
            n += 1;
        } else if (l.starts_with("/**") && !l.starts_with("/***") && !l.starts_with("/**/"))
            || l.starts_with("/*!")
        {
            // A block, up to the line that closes it.
            let Some(end) = (n..lines.len()).find(|&k| {
                let from = if k == n { 3 } else { 0 };
                lines[k]
                    .trim_start()
                    .get(from..)
                    .is_some_and(|t| t.contains("*/"))
            }) else {
                break;
            };
            n = end + 1;
        } else {
            break;
        }
    }
    n
}

/// How many of a function's first lines (after its doc comment) are its
/// attributes and signature, up to the line that opens its body: `None`
/// if there is no such line, as with a body on the signature's line or
/// a declaration without one.
pub fn signature_end(lines: &[&str]) -> Option<usize> {
    let (mut parens, mut braces) = (0i32, 0i32);
    for (i, l) in lines.iter().enumerate() {
        let code = l.split("//").next().unwrap_or("").trim_end();
        for c in code.chars() {
            match c {
                '(' | '[' => parens += 1,
                ')' | ']' => parens -= 1,
                '{' => braces += 1,
                '}' => braces -= 1,
                _ => {}
            }
        }
        if parens == 0 && braces == 1 && code.ends_with('{') {
            return Some(i + 1);
        }
        if braces != 0 || (parens == 0 && code.ends_with(';')) {
            return None;
        }
    }
    None
}

pub fn kind_order(a: &Item, b: &Item) -> std::cmp::Ordering {
    let rank = |k: Kind| {
        [
            Kind::Mod,
            Kind::Macro,
            Kind::Struct,
            Kind::Enum,
            Kind::Union,
            Kind::Trait,
            Kind::TypeAlias,
            Kind::Fn,
            Kind::Const,
            Kind::Static,
            Kind::Impl,
        ]
        .iter()
        .position(|&x| x == k)
        .unwrap_or(99)
    };
    rank(a.info.kind)
        .cmp(&rank(b.info.kind))
        .then_with(|| a.info.name.cmp(&b.info.name))
}

/// Whether the item changed, and, while one commit is selected, whether
/// that commit changed it.
pub fn changed(it: &Item) -> bool {
    it.status != Status::Unchanged && crate::commit_filter::item_in(&it.info.id)
}

/// The switch between the two pages of `rust-semantic-review local`, in
/// the header: the unstaged changes and the staged ones, the current one
/// pressed. It switches the whole page, so it shows in every view. Empty
/// on other pages.
pub fn stage_switch_html(d: &Data) -> String {
    let Some(stage) = &d.out.meta.stage else {
        return String::new();
    };
    let button = |name: &str, here: bool| match (&stage.other, here) {
        (_, true) => format!(r#"<button class="on" aria-pressed="true">{name}</button>"#),
        (Some(file), false) => format!(
            r#"<button data-stage-page="{}" title="Open the page of the {} changes, in the same view">{name}</button>"#,
            esc(file),
            name.to_lowercase()
        ),
        // Nothing is staged (or left to stage), so there is no such page.
        (None, false) => format!(
            r#"<button disabled title="{}: no page of them. Make the pages again with rust-semantic-review local once there are.">{name} (none)</button>"#,
            if stage.staged {
                "Nothing is left to stage"
            } else {
                "Nothing is staged"
            }
        ),
    };
    format!(
        r#"<div class="seg" role="group" aria-label="Changes">{}{}</div>"#,
        button("Unstaged", !stage.staged),
        button("Staged", stage.staged)
    )
}

/// How much of a moved item's code is the same as before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Same {
    /// Every line.
    Text,
    /// Every line, apart from whitespace.
    Indented,
    Edited,
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::PrMeta;

    #[test]
    fn retarget_notes_leave_out_the_segments_both_paths_share() {
        let shared = |a, b| model::shared_segments(a, b);
        assert_eq!(shared("a::b::C::x", "a::b::D::x"), 2);
        assert_eq!(shared("a::f", "a::tests::f"), 1);
        assert_eq!(shared("a::f", "b::f"), 0);
        // The last segment of each stays.
        assert_eq!(shared("a::b", "a::b::c"), 1);
    }

    #[test]
    fn stage_pages_switch_in_the_header() {
        let mut out = data(PrMeta::default()).out;
        out.meta.pr = None;
        let mut stage = model::StageMeta {
            other: Some("review-staged.html".into()),
            ..Default::default()
        };
        out.meta.stage = Some(stage.clone());
        let d = Data::new(out.clone());
        assert_eq!(d.compared_html(), "");
        let html = stage_switch_html(&d);
        assert!(
            html.contains(r#"<button class="on" aria-pressed="true">Unstaged</button>"#),
            "{html}"
        );
        assert!(
            html.contains(r#"data-stage-page="review-staged.html""#),
            "{html}"
        );
        // Nothing staged: no other page.
        stage.other = None;
        out.meta.stage = Some(stage);
        let html = stage_switch_html(&Data::new(out.clone()));
        assert!(html.contains("disabled"), "{html}");
        assert!(html.contains("Staged (none)"), "{html}");
        out.meta.stage = None;
        assert_eq!(stage_switch_html(&Data::new(out)), "");
    }
    fn data(pr: PrMeta) -> Data {
        Data::new(Output {
            meta: model::Meta {
                pr: Some(pr),
                ..Default::default()
            },
            crates: Vec::new(),
            items: Default::default(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    #[test]
    fn the_module_pages_start_at_the_first_changed_crate() {
        let item = |id: &str, module: &str, status: Status| {
            let mut it = Item::default();
            it.info.id = id.to_string();
            it.info.kind = Kind::Fn;
            it.info.module = module.to_string();
            it.status = status;
            (id.to_string(), it)
        };
        let mut out = data(PrMeta::default()).out;
        out.crates = vec!["example:demo".into(), "core".into(), "cli".into()];
        out.items = [
            item("example:demo::main", "example:demo", Status::Unchanged),
            item("core::run", "core", Status::Unchanged),
            item("cli::args::parse", "cli::args", Status::Changed),
        ]
        .into_iter()
        .collect();
        assert_eq!(Data::new(out.clone()).start_root(), "cli");
        // Without a change in a crate (only files changed), the first one.
        out.items.get_mut("cli::args::parse").unwrap().status = Status::Unchanged;
        assert_eq!(Data::new(out).start_root(), "example:demo");
        assert_eq!(data(PrMeta::default()).start_root(), "");
    }

    #[test]
    fn compared_links_the_commits_and_leaves_out_the_title() {
        let html = data(PrMeta {
            repo: "o/r".to_string(),
            number: 7,
            title: Some("Fix the parser".to_string()),
            base_ref: "main".to_string(),
            base_rev: "6a1039ba07".to_string(),
            head_ref: Some("fix-parser".to_string()),
            head_rev: "2704086310".to_string(),
            head_commit: "2704086310abcdef2704086310abcdef27040863".to_string(),
            ..Default::default()
        })
        .compared_html();
        assert!(!html.contains("Fix the parser"), "{html}");
        assert!(
            html.contains(r#"href="https://github.com/o/r/commit/6a1039ba07""#),
            "{html}"
        );
        // The head links the full commit, but shows it abbreviated.
        assert!(
            html.contains(
                r#"href="https://github.com/o/r/commit/2704086310abcdef2704086310abcdef27040863""#
            ),
            "{html}"
        );
        assert!(html.contains("<code>2704086310</code>"), "{html}");
        assert!(
            html.contains(r#"<code class="pm-ref">fix-parser</code>"#),
            "{html}"
        );
    }

    #[test]
    fn a_since_page_lists_the_conflicted_files() {
        let pr = PrMeta {
            repo: "o/r".to_string(),
            base_rev: "6a1039ba07".to_string(),
            since: Some("6a1039ba07".to_string()),
            ..Default::default()
        };
        let html = data(pr.clone()).compared_html();
        assert!(!html.contains("conflicted"), "{html}");
        let html = data(PrMeta {
            conflicted: vec!["src/a.rs".to_string(), "b<c>.rs".to_string()],
            ..pr
        })
        .compared_html();
        assert!(
            html.contains(r#"<code>src/a.rs</code>, <code>b&lt;c&gt;.rs</code>"#),
            "{html}"
        );
    }

    #[test]
    fn the_heading_links_the_pr_by_its_number() {
        let d = data(PrMeta {
            repo: "o/r".to_string(),
            number: 7,
            title: Some("Fix <the> parser".to_string()),
            ..Default::default()
        });
        let html = d.heading_html();
        assert!(html.starts_with("Fix &lt;the&gt; parser "), "{html}");
        assert!(
            html.contains(r#"href="https://github.com/o/r/pull/7""#),
            "{html}"
        );
        assert!(html.contains(">#7</a>"), "{html}");
        // The number is next to the title only, not again below it.
        assert!(
            !d.compared_html().contains("/pull/7"),
            "{}",
            d.compared_html()
        );
    }

    #[test]
    fn trait_impl_items_are_named_by_type_then_trait() {
        let item = |id: &str, kind, name: &str, parent: Option<&str>, sig: &str| {
            let info = ItemInfo {
                id: id.to_string(),
                kind,
                name: name.to_string(),
                parent: parent.map(str::to_string),
                module: "c".to_string(),
                sig: sig.to_string(),
                self_ty: (kind == Kind::Impl).then(|| "c::Key".to_string()),
                ..Default::default()
            };
            (
                id.to_string(),
                Item {
                    info,
                    ..Default::default()
                },
            )
        };
        let d = Data::new(Output {
            meta: Default::default(),
            crates: vec!["c".into()],
            items: [
                item("c::Key", Kind::Struct, "Key", None, "pub struct Key;"),
                item(
                    "c::Key::<impl From<Raw>>",
                    Kind::Impl,
                    "impl From<Raw> for Key",
                    None,
                    "impl From<Raw> for Key",
                ),
                item(
                    "c::Key::<impl From<Raw>>::from",
                    Kind::Method,
                    "from",
                    Some("c::Key::<impl From<Raw>>"),
                    "fn from(raw: Raw) -> Self",
                ),
                item("c::Key::<impl>", Kind::Impl, "impl Key", None, "impl Key"),
                item(
                    "c::Key::<impl>::new",
                    Kind::Method,
                    "new",
                    Some("c::Key::<impl>"),
                    "fn new() -> Self",
                ),
            ]
            .into_iter()
            .collect(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        let from = d.item("c::Key::<impl From<Raw>>::from").unwrap();
        assert_eq!(d.display_name(from), "Key::from (From<Raw>)");
        assert_eq!(
            d.qualified_name(from).as_deref(),
            Some("<Key as From<Raw>>::from")
        );
        let html = d.title_html(from, None);
        assert!(
            html.contains(r#"title="&lt;Key as From&lt;Raw&gt;&gt;::from in c""#),
            "{html}"
        );
        let new = d.item("c::Key::<impl>::new").unwrap();
        assert_eq!(d.display_name(new), "Key::new");
        assert_eq!(d.qualified_name(new), None);

        // On a canvas card, the type links to its own card.
        assert!(!html.contains("<a "), "{html}");
        for (it, own) in [(from, "from"), (new, "new")] {
            let html = d.title_html_with(it, None, true);
            assert!(html.contains(r#"data-id="c::Key""#), "{html}");
            assert!(
                html.contains(&format!(">Key</a>::<wbr>{own}</span>")),
                "{html}"
            );
        }
        // So does the type in its impl's header, not a parameter's name.
        let mut plain = new.clone();
        plain.info.parent = Some("c::Key".to_string());
        plain.info.self_ty = Some("c::Key".to_string());
        let html = crate::pages::member_impl_html(&d, &plain, "impl<K: Key> Key<K>");
        assert_eq!(html.matches("<a ").count(), 1, "{html}");
        assert!(html.contains(">Key</a>&lt;K&gt;"), "{html}");
        let key = d.item("c::Key").unwrap();
        assert!(!d.title_html_with(key, None, true).contains("<a "));
    }

    #[test]
    fn removed_items_sort_where_they_were() {
        let item = |id: &str, file: &str, line: usize, old_line: Option<usize>, status| Item {
            info: ItemInfo {
                id: id.to_string(),
                kind: Kind::Fn,
                module: "c".to_string(),
                file: file.to_string(),
                line,
                ..Default::default()
            },
            old_line,
            status,
            ..Default::default()
        };
        // Base: parse (1), validate (6), report (11). Head: read (1),
        // trim (6), parse (11), report (16). A line diff pairs the old
        // `parse` with `read` and `trim`, and would put `validate` before
        // the new `parse`; it was between `parse` and `report`.
        let lib = "src/lib.rs";
        let items = [
            item("c::read", lib, 1, None, Status::Added),
            item("c::trim", lib, 6, None, Status::Added),
            item("c::parse", lib, 11, Some(1), Status::Changed),
            item("c::validate", lib, 6, None, Status::Removed),
            item("c::report", lib, 16, Some(11), Status::Changed),
            // In a deleted file: by their old lines.
            item("c::z", "src/old.rs", 1, None, Status::Removed),
            item("c::y", "src/old.rs", 5, None, Status::Removed),
        ];
        let d = Data::new(Output {
            items: items
                .iter()
                .map(|it| (it.info.id.clone(), it.clone()))
                .collect(),
            ..data(PrMeta::default()).out
        });
        let mut list: Vec<&Item> = items.iter().collect();
        list.sort_by(|a, b| d.reading_order(a, b));
        let ids: Vec<&str> = list.iter().map(|it| it.info.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "c::read",
                "c::trim",
                "c::parse",
                "c::validate",
                "c::report",
                "c::z",
                "c::y"
            ]
        );
    }
}
