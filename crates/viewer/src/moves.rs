//! Items that moved unchanged together: all of a module's, or a type with
//! its members. The overview lists them as one entry, reviewed with one
//! verdict, since nothing but their place changed.
//!
//! A module moved if it is gone in the PR's version and a new module has
//! most of what it held. Items that were edited while moving, and those
//! that were added or removed, are listed on their own, like any change.

use crate::code::{esc, esc_name};
use crate::data::{Data, changed, within};
use model::{ApiLevel, Item, Kind, Status};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A module or type that moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub kind: Kind,
    /// Its id before and after.
    pub old: String,
    pub new: String,
    /// The items that moved with it unchanged, in reading order: for a
    /// type itself and its members, for a module those in it and in its
    /// submodules. At least two. The first one carries the review mark of
    /// the entry.
    pub items: Vec<String>,
}

/// The modules and types that moved, each with at least two items that
/// are the same as before.
pub fn find(d: &Data) -> Vec<Move> {
    let mut same: Vec<&Item> = d
        .out
        .items
        .values()
        .filter(|it| it.info.kind != Kind::Mod && d.moved_unchanged(it))
        // A review comment needs its item in view.
        .filter(|it| d.item_threads(&it.info.id).is_empty())
        .collect();
    same.sort_by(|a, b| {
        (&a.info.module, &a.info.file)
            .cmp(&(&b.info.module, &b.info.file))
            .then_with(|| d.reading_order(a, b))
    });
    let old_modules = module_pairs(d);
    let mut out: Vec<Move> = Vec::new();
    let mut taken: HashSet<&str> = HashSet::new();
    for (new, old) in &old_modules {
        let items: Vec<&Item> = same
            .iter()
            .copied()
            .filter(|it| within(&it.info.module, new))
            .filter(|it| (it.changes.moved_from.as_ref()).is_some_and(|f| within(f, old)))
            .collect();
        if items.len() > 1 {
            taken.extend(items.iter().map(|it| it.info.id.as_str()));
            out.push(Move {
                kind: Kind::Mod,
                old: old.clone(),
                new: new.clone(),
                items: items.iter().map(|it| it.info.id.clone()).collect(),
            });
        }
    }
    // Types with members, outside those modules.
    for ty in &same {
        if ty.info.kind.is_callable() || taken.contains(ty.info.id.as_str()) {
            continue;
        }
        let Some(old) = ty.changes.moved_from.clone() else {
            continue;
        };
        let members = same.iter().filter(|it| {
            !taken.contains(it.info.id.as_str()) && belongs_to(d, it, &ty.info.id) && it != &ty
        });
        let mut items = vec![ty.info.id.clone()];
        items.extend(members.map(|it| it.info.id.clone()));
        if items.len() > 1 {
            out.push(Move {
                kind: ty.info.kind,
                old,
                new: ty.info.id.clone(),
                items,
            });
        }
    }
    out
}

/// Whether `it` is a member of type or trait `ty`, or of one of its impls.
fn belongs_to(d: &Data, it: &Item, ty: &str) -> bool {
    let of = |i: &Item| {
        i.info.parent.as_deref() == Some(ty)
            || i.info.kind == Kind::Impl && i.info.self_ty.as_deref() == Some(ty)
    };
    of(it)
        || (it.info.parent.as_deref())
            .and_then(|p| d.item(p))
            .is_some_and(|p| p.info.kind == Kind::Impl && of(p))
}

/// The modules that moved, by their new path: a new one for a removed
/// one, when most of the items that were paired in either are in the
/// other. Submodules that moved along are left out.
fn module_pairs(d: &Data) -> BTreeMap<String, String> {
    let is = |id: &str, status: Status| d.item(id).is_some_and(|m| m.status == status);
    let parent = |m: &str| m.rsplit_once("::").map(|(p, _)| p.to_string());
    // How many items went from one module to another.
    let mut n: BTreeMap<(String, &str), usize> = BTreeMap::new();
    for it in d.out.items.values() {
        let (Some(from), None) = (&it.changes.moved_from, &it.info.parent) else {
            continue;
        };
        if let Some(old) = parent(from).filter(|_| it.info.kind != Kind::Impl) {
            *n.entry((old, it.info.module.as_str())).or_default() += 1;
        }
    }
    let mut from: HashMap<&str, usize> = HashMap::new();
    let mut to: HashMap<&str, usize> = HashMap::new();
    for ((old, new), k) in &n {
        *from.entry(old).or_default() += k;
        *to.entry(new).or_default() += k;
    }
    let pairs: Vec<(String, String)> = n
        .iter()
        .filter(|((old, new), k)| {
            is(old, Status::Removed)
                && is(new, Status::Added)
                && 2 * **k > from[old.as_str()]
                && 2 * **k > to[new]
        })
        .map(|((old, new), _)| (old.clone(), new.to_string()))
        .collect();
    // The outermost modules that moved: the parents, as long as all pairs
    // in the old one are at the same place in the new one.
    let mut out = BTreeMap::new();
    for (old, new) in &pairs {
        let (mut old, mut new) = (old.clone(), new.clone());
        while let (Some(o), Some(n)) = (parent(&old), parent(&new)) {
            let along = |(po, pn): &(String, String)| {
                !within(po, &o) || *pn == format!("{n}{}", &po[o.len()..])
            };
            let nested =
                old[o.len()..] == new[n.len()..] || pairs.contains(&(o.clone(), n.clone()));
            if !(nested && is(&o, Status::Removed) && is(&n, Status::Added)) {
                break;
            }
            if !pairs.iter().all(along) {
                break;
            }
            (old, new) = (o, n);
        }
        out.insert(new, old);
    }
    out
}

/// The entry of a moved module or type on the overview: what moved where,
/// one set of review buttons, and the items, folded.
pub fn entry_html(d: &Data, m: &Move) -> String {
    let items: Vec<&Item> = m.items.iter().filter_map(|id| d.item(id)).collect();
    let Some(lead) = items.first() else {
        return String::new();
    };
    let (from, to) = model::without_shared_segments(d.short_path(&m.old), d.short_path(&m.new));
    let what = if m.kind == Kind::Mod {
        format!("{} items unchanged", items.len())
    } else {
        match items.len() - 1 {
            1 => "with 1 member, unchanged".to_string(),
            n => format!("with {n} members, unchanged"),
        }
    };
    // What the entry doesn't cover: the rest of the module or type.
    let mut rest: BTreeMap<&str, usize> = BTreeMap::new();
    for it in d.items().filter(|it| crate::review::is_unit_item(it)) {
        let id = it.info.id.as_str();
        let word = match it.status {
            Status::Removed if within(id, &m.old) => "removed",
            Status::Added if within(id, &m.new) => "new",
            Status::Changed if within(id, &m.new) && !m.items.contains(&it.info.id) => "edited",
            _ => continue,
        };
        *rest.entry(word).or_default() += 1;
    }
    let rest = if rest.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = rest.iter().map(|(w, n)| format!("{n} {w}")).collect();
        format!(
            r#"<div class="mv-rest">Not covered here, listed on their own: {}.</div>"#,
            list.join(", ")
        )
    };
    // Its public items are at another path now.
    let breaking = items
        .iter()
        .filter(|it| {
            (it.api.as_ref()).is_some_and(|a| a.level == ApiLevel::Breaking)
                && !d.breaking_allowed(it)
        })
        .count();
    let breaking = if breaking == 0 {
        String::new()
    } else {
        format!(
            r#"<span class="api api-{}" title="Public items that lost a path with the move. They are listed under Breaking changes.">⚠ {breaking} breaking</span>"#,
            ApiLevel::Breaking.css()
        )
    };
    let rows: String = items.iter().map(|it| item_html(d, it)).collect();
    format!(
        r#"<div class="ientry mv-entry"><div class="irow" data-id="{}">
        <div class="ihead"><span class="kind">{}</span><span class="title-name" title="{}">{} → {}</span> <span class="st st-moved">moved</span> <span class="dim">{what}</span> {breaking}</div>
        <div class="iacts">{}</div>
        {rest}<details class="mv-items"><summary>Show the {} items</summary>{rows}</details></div></div>"#,
        esc(&lead.info.id),
        if m.kind == Kind::Mod {
            "module"
        } else {
            m.kind.label()
        },
        esc(&format!("from {}\nto {}", m.old, m.new)),
        esc_name(from),
        esc_name(to),
        crate::review::control_html(&lead.info.id),
        items.len(),
    )
}

/// One of the items, which a click opens. Its body is rendered then (see
/// `listing::observe`).
fn item_html(d: &Data, it: &Item) -> String {
    let id = esc(&it.info.id);
    format!(
        r#"<details class="mv-item" data-id="{id}"><summary><span class="kind">{}</span><span class="title-name">{}</span> {}</summary><div class="irow"><div class="lazy-body" data-lazy="{id}"></div></div></details>"#,
        it.info.kind.label(),
        esc_name(&d.display_name(it)),
        d.api_badge(it),
    )
}

/// The move that review unit `id` stands for, as its first item.
pub fn of_step<'a>(d: &'a Data, id: &str) -> Option<&'a Move> {
    d.moves.iter().find(|m| m.items[0] == id)
}

/// The moves whose items are shown (with one commit selected, those that
/// it changed).
pub fn shown(d: &Data) -> impl Iterator<Item = &Move> {
    d.moves
        .iter()
        .filter(|m| (m.items.iter()).filter_map(|id| d.item(id)).any(changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Meta, Output, SourceLine};

    /// An item of module `id`'s parent, or of type `parent`.
    fn item(id: &str, kind: Kind, from: Option<&str>, parent: Option<&str>) -> Item {
        let module = parent.unwrap_or(id).rsplit_once("::").map_or("c", |p| p.0);
        let mut it = Item {
            status: match from {
                Some(_) => Status::Changed,
                None => Status::Added,
            },
            source: vec![SourceLine(' ', "fn f() {}".into())],
            ..Default::default()
        };
        it.changes.moved_from = from.map(str::to_string);
        it.info.id = id.into();
        it.info.name = id.rsplit("::").next().unwrap().into();
        it.info.kind = kind;
        it.info.module = module.into();
        it.info.parent = parent.map(str::to_string);
        it
    }

    fn module(id: &str, status: Status) -> Item {
        let mut it = item(id, Kind::Mod, None, None);
        it.status = status;
        it
    }

    fn data(items: Vec<Item>) -> Data {
        Data::new(Output {
            meta: Meta::default(),
            crates: vec!["c".into()],
            items: (items.into_iter().map(|it| (it.info.id.clone(), it))).collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn moves(d: &Data) -> Vec<(&str, &str, Vec<&str>)> {
        (d.moves.iter())
            .map(|m| {
                let items = m.items.iter().map(String::as_str).collect();
                (m.old.as_str(), m.new.as_str(), items)
            })
            .collect()
    }

    #[test]
    fn a_module_with_its_submodules_is_one_move() {
        use Status::{Added, Removed};
        let mut edited = item("c::t::peak::d", Kind::Fn, Some("c::peak::d"), None);
        edited.source = vec![SourceLine('+', "fn d() { 1 }".into())];
        edited.changes.body = true;
        let d = data(vec![
            module("c::peak", Removed),
            module("c::peak::sub", Removed),
            module("c::t", Added),
            module("c::t::peak", Added),
            module("c::t::peak::sub", Added),
            item("c::t::peak::a", Kind::Fn, Some("c::peak::a"), None),
            item("c::t::peak::b", Kind::Fn, Some("c::peak::b"), None),
            item("c::t::peak::new", Kind::Fn, None, None),
            item(
                "c::t::peak::sub::e",
                Kind::Fn,
                Some("c::peak::sub::e"),
                None,
            ),
            edited,
        ]);
        assert_eq!(
            moves(&d),
            [(
                "c::peak",
                "c::t::peak",
                vec!["c::t::peak::a", "c::t::peak::b", "c::t::peak::sub::e"]
            )]
        );
        let html = entry_html(&d, &d.moves[0]);
        assert!(html.contains("peak → t::<wbr>peak"), "{html}");
        assert!(html.contains("3 items unchanged"), "{html}");
        assert!(html.contains("on their own: 1 edited, 1 new."), "{html}");
        // The edited and the new one are listed as before.
        let secs = crate::listing::sections(&d, &crate::graphs::graphs(&d));
        let listed: Vec<&String> = secs
            .iter()
            .flat_map(|s| s.groups.iter().flatten())
            .collect();
        for id in d.items().filter(|it| crate::review::is_unit_item(it)) {
            let n = listed.iter().filter(|l| **l == &id.info.id).count();
            assert_eq!(n, 1, "{}", id.info.id);
        }
    }

    #[test]
    fn items_that_left_a_module_that_stayed_are_no_module_move() {
        let d = data(vec![
            module("c::a", Status::Unchanged),
            module("c::b", Status::Added),
            item("c::b::f", Kind::Fn, Some("c::a::f"), None),
            item("c::b::g", Kind::Fn, Some("c::a::g"), None),
            item("c::b::T", Kind::Struct, Some("c::a::T"), None),
            item(
                "c::b::T::new",
                Kind::Method,
                Some("c::a::T::new"),
                Some("c::b::T"),
            ),
        ]);
        // Only the type with its method.
        assert_eq!(
            moves(&d),
            [("c::a::T", "c::b::T", vec!["c::b::T", "c::b::T::new"])]
        );
        assert!(entry_html(&d, &d.moves[0]).contains("with 1 member, unchanged"));
    }

    #[test]
    fn a_split_module_did_not_move() {
        let d = data(vec![
            module("c::a", Status::Removed),
            module("c::b", Status::Added),
            module("c::e", Status::Added),
            item("c::b::f", Kind::Fn, Some("c::a::f"), None),
            item("c::b::g", Kind::Fn, Some("c::a::g"), None),
            item("c::e::h", Kind::Fn, Some("c::a::h"), None),
            item("c::e::i", Kind::Fn, Some("c::a::i"), None),
        ]);
        assert_eq!(moves(&d), []);
    }

    #[test]
    fn one_verdict_covers_all_items_of_a_move() {
        let d = data(vec![
            module("c::a", Status::Removed),
            module("c::b", Status::Added),
            item("c::b::f", Kind::Fn, Some("c::a::f"), None),
            item("c::b::g", Kind::Fn, Some("c::a::g"), None),
            item("c::x", Kind::Fn, None, None),
        ]);
        crate::review::set_for_test(&d, &[]);
        assert_eq!(crate::review::moved_with("c::b::g"), ["c::b::f"]);
        assert_eq!(crate::review::moved_with("c::x"), [""; 0]);
        // One step of the review, not two.
        assert_eq!(crate::review::progress(), (0, 2));
        // The finished review counts it once too.
        let verdict = crate::review::Verdict::Changes;
        crate::review::set_for_test(&d, &[("c::b::f", verdict), ("c::b::g", verdict)]);
        let s = crate::post::summary(&d);
        assert_eq!((s.changes, s.open), (1, 1));
        assert_eq!(crate::post::unit_name(&d, "c::b::f"), "mod b");
    }
}
