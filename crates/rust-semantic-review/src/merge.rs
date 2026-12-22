//! Compares the base and head analyses item by item.

use crate::analyze::{Analysis, ItemData};
use crate::hand_written::Impls;
use crate::semver;
use model::{Changes, Item, Kind, Meta, Output, Ref, Retarget, SigDiff, SourceLine, Status};
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, HashMap, HashSet};

pub fn merge(base: Analysis, head: Analysis, meta: Meta) -> Output {
    let mut base_items = base.items;
    let mut head_items = head.items;
    let mut items = BTreeMap::new();

    // Items that only changed location count as moved, not removed + added.
    let moves = find_moves(&base_items, &head_items);
    let base_public: HashSet<String> = base_items
        .iter()
        .filter(|(_, b)| b.info.public)
        .map(|(id, _)| id.clone())
        .collect();
    let head_impls = Impls::new(head_items.values());
    let ctx = semver::Context {
        base_public: &base_public,
        head_impls: &head_impls,
    };
    let moved_to: HashMap<&str, &str> = moves
        .iter()
        .map(|(new, old)| (old.as_str(), new.as_str()))
        .collect();
    let extracted = extracted_aliases(&base_items, &head_items, &moves);

    for (id, h) in std::mem::take(&mut head_items) {
        let b = match moves.get(&id) {
            Some(old) => base_items.remove(old),
            None => base_items.remove(&id),
        };
        let item = match b {
            Some(b) => compare(&ctx, b, h, moves.get(&id).cloned(), &moved_to),
            None => Item {
                api: semver::classify(&ctx, None, Some(&h), &[], &[], None),
                unsafe_code: crate::unsafety::compare(&[], &h.unsafe_sites),
                source: lines(&h.source, '+'),
                info: h.info,
                status: Status::Added,
                ..Default::default()
            },
        };
        items.insert(id, item);
    }
    for (id, b) in base_items {
        items.insert(
            id,
            Item {
                api: semver::classify(&ctx, Some(&b), None, &[], &[], None),
                unsafe_code: crate::unsafety::compare(&b.unsafe_sites, &[]),
                source: lines(&b.source, '-'),
                old_line: Some(b.info.line),
                info: b.info,
                status: Status::Removed,
                ..Default::default()
            },
        );
    }

    crate::moved::mark(&mut items);
    for (alias, block) in extracted {
        if let Some(it) = items.get_mut(&alias) {
            it.moved_lines.push(block);
        }
    }

    let mut crates = head.crates;
    for c in base.crates {
        if !crates.contains(&c) {
            crates.push(c);
        }
    }
    let mut warnings: Vec<String> = base
        .warnings
        .into_iter()
        .map(|w| format!("base: {w}"))
        .collect();
    warnings.extend(head.warnings.into_iter().map(|w| format!("head: {w}")));
    // Externals are not part of the review; the head's view wins.
    let mut externals = base.externals;
    externals.extend(head.externals);
    Output {
        meta,
        crates,
        items,
        externals,
        files: Vec::new(),
        warnings,
        semver_checks: None,
    }
}

/// `moved_to`: the head ids of moved items by their base ids.
fn compare(
    ctx: &semver::Context,
    mut b: ItemData,
    h: ItemData,
    moved_from: Option<String>,
    moved_to: &HashMap<&str, &str>,
) -> Item {
    // A name of an item that only moved to another module still refers to
    // the same item. Names in an item that moved itself may also point to
    // others that moved along without being found by `find_moves`.
    let modules = moved_from
        .is_some()
        .then(|| (b.info.module.clone(), h.info.module.clone()));
    let same = |old: &str, new: &str| {
        old == new
            || follow_move(old, moved_to).is_some_and(|p| p == new)
            || modules.as_ref().is_some_and(|(om, nm)| {
                old.strip_prefix(om.as_str())
                    .zip(new.strip_prefix(nm.as_str()))
                    .is_some_and(|(o, n)| o == n && o.starts_with("::"))
            })
    };
    let mut signature = !same_norm(&b.sig_norm, &h.sig_norm, same);
    let mut body = !same_norm(&b.body_norm, &h.body_norm, same);
    let docs = b.info.docs != h.info.docs;
    // Public paths gained or lost, e.g. by adding or removing a `pub use`.
    let exports_added: Vec<String> = h
        .info
        .public_paths
        .iter()
        .filter(|p| !b.info.public_paths.contains(p))
        .cloned()
        .collect();
    let exports_removed: Vec<String> = b
        .info
        .public_paths
        .iter()
        .filter(|p| !h.info.public_paths.contains(p))
        .cloned()
        .collect();
    let exports = !exports_added.is_empty() || !exports_removed.is_empty();
    // Lines with the same text can still differ in what their names refer
    // to (which counts as a change): those are shown as removed and added,
    // with what changed in `retargeted`.
    let diff = TextDiff::from_lines(&b.source, &h.source);
    let equal: Vec<(usize, usize)> = diff
        .iter_all_changes()
        .filter(|c| c.tag() == ChangeTag::Equal)
        .filter_map(|c| Some((c.old_index()?, c.new_index()?)))
        .collect();
    let retargeted = if signature || body || docs || exports || moved_from.is_some() {
        retargets(&b, &h, &equal, same)
    } else {
        Vec::new()
    };
    // The same text with no name that resolves elsewhere: the normalized
    // code differs only in names resolved in one version, which may well
    // refer to the same item in both (see `retargets`). E.g. a base tree
    // rebuilt from a conflicting rebase can lack an import the code needs.
    if b.source == h.source && retargeted.is_empty() {
        (signature, body) = (false, false);
    }
    // What is compared below sees names of moved items as unchanged, too.
    if !signature {
        b.sig_norm = h.sig_norm.clone();
    }
    for (name, was) in &mut b.info.sig_refs {
        if let Some(now) = h.info.sig_refs.get(name)
            && same(&was.path, &now.path)
        {
            *was = now.clone();
        }
    }
    let structural = signature || body || docs || exports;
    let cosmetic = !structural && b.source != h.source && h.info.kind != Kind::Mod;
    let status = if structural || moved_from.is_some() {
        Status::Changed
    } else {
        Status::Unchanged
    };
    let source = if b.source == h.source && retargeted.is_empty() {
        lines(&h.source, ' ')
    } else {
        let mut out = Vec::new();
        for c in diff.iter_all_changes() {
            let text = c.value().trim_end_matches('\n').to_string();
            match c.tag() {
                ChangeTag::Equal
                    if retargeted
                        .iter()
                        .any(|r| Some(r.line as usize) == c.new_index()) =>
                {
                    out.push(SourceLine('-', text.clone()));
                    out.push(SourceLine('+', text));
                }
                ChangeTag::Equal => out.push(SourceLine(' ', text)),
                ChangeTag::Insert => out.push(SourceLine('+', text)),
                ChangeTag::Delete => out.push(SourceLine('-', text)),
            }
        }
        out
    };
    let source_differs = b.source != h.source || !retargeted.is_empty();
    // Structured diffs of the full and the public (private fields hidden)
    // signatures.
    // Computed whenever the signature's meaning changed, which includes
    // names that now refer to other items with the same text.
    let refs = (&b.info.sig_refs, &h.info.sig_refs);
    let sig_diff = signature
        .then(|| crate::sigdiff::diff(h.info.kind, &b.info.sig, &h.info.sig, refs))
        .flatten();
    let has_public = b.info.sig_public.is_some() || h.info.sig_public.is_some();
    let sig_diff_public = (signature && has_public)
        .then(|| {
            let old = b.info.sig_public.as_deref().unwrap_or(&b.info.sig);
            let new = h.info.sig_public.as_deref().unwrap_or(&h.info.sig);
            crate::sigdiff::diff(h.info.kind, old, new, refs)
        })
        .flatten();
    let (sig_diff, sig_diff_public) = {
        let docs = (member_docs(&b.source), member_docs(&h.source));
        let fill = |d: Option<SigDiff>| {
            d.map(|mut d| {
                for n in &mut d.notes {
                    n.docs = n
                        .member
                        .as_ref()
                        .and_then(|m| docs.1.get(m).or_else(|| docs.0.get(m)))
                        .cloned();
                    n.old_docs = n.old_member.as_ref().and_then(|m| docs.0.get(m)).cloned();
                }
                d
            })
        };
        (fill(sig_diff), fill(sig_diff_public))
    };
    let api = semver::classify(
        ctx,
        Some(&b),
        Some(&h),
        &exports_added,
        &exports_removed,
        sig_diff.as_ref(),
    );
    let reformatted = if b.source != h.source {
        let lines = |s: &str| s.lines().map(str::to_string).collect::<Vec<_>>();
        let (old, new) = (lines(&b.source), lines(&h.source));
        let old: Vec<&str> = old.iter().map(String::as_str).collect();
        let new: Vec<&str> = new.iter().map(String::as_str).collect();
        // A path that was shortened or spelled out still names the
        // same item if it resolves to the same one in both versions.
        let (old_refs, new_refs) = (refs_by_pos(&b), refs_by_pos(&h));
        crate::reformat::find(&old, &new, |o, n| {
            match (old_refs.get(&o), new_refs.get(&n)) {
                (Some(was), Some(now)) => same(&was.path, &now.path),
                _ => false,
            }
        })
    } else {
        Vec::new()
    };
    Item {
        api,
        unsafe_code: crate::unsafety::compare(&b.unsafe_sites, &h.unsafe_sites),
        sig_diff,
        sig_diff_public,
        old_sig_public: (b.info.sig != h.info.sig)
            .then(|| b.info.sig_public.clone())
            .flatten(),
        old_sig: (b.info.sig != h.info.sig).then(|| b.info.sig.clone()),
        old_docs: docs.then(|| b.info.docs.clone()),
        old_line: Some(b.info.line),
        old_file: (b.info.file != h.info.file).then(|| b.info.file.clone()),
        old_source_refs: if source_differs {
            b.info.source_refs
        } else {
            BTreeMap::new()
        },
        reformatted,
        source,
        moved_lines: Vec::new(),
        retargeted,
        info: h.info,
        status,
        changes: Changes {
            signature,
            body,
            docs,
            cosmetic,
            moved_from,
            exports_added,
            exports_removed,
        },
    }
}

/// The path in the head of what `path` named in the base, if that is an
/// item that moved, or something in one (such as an enum's variant).
fn follow_move(path: &str, moved_to: &HashMap<&str, &str>) -> Option<String> {
    let mut end = path.len();
    loop {
        if let Some(new) = moved_to.get(&path[..end]) {
            return Some(format!("{new}{}", &path[end..]));
        }
        end = path[..end].rfind("::")?;
    }
}

/// Whether two normalized forms (code, `|`, and the list of the paths its
/// names refer to) are equal, with the paths compared by `same`.
fn same_norm(old: &str, new: &str, same: impl Fn(&str, &str) -> bool) -> bool {
    if old == new {
        return true;
    }
    let (Some((old_code, old_paths)), Some((new_code, new_paths))) =
        (old.rsplit_once("|["), new.rsplit_once("|["))
    else {
        return false;
    };
    let (old_paths, new_paths): (Vec<&str>, Vec<&str>) = (
        old_paths.split('"').collect(),
        new_paths.split('"').collect(),
    );
    old_code == new_code
        && old_paths.len() == new_paths.len()
        && old_paths.iter().zip(&new_paths).all(|(o, n)| same(o, n))
}

/// The names on lines with the same text in both versions (`equal`, as
/// line indices of the base and head sources) that refer to different
/// things: by `same`, which treats a moved item's old and new path as
/// equal.
fn retargets(
    b: &ItemData,
    h: &ItemData,
    equal: &[(usize, usize)],
    same: impl Fn(&str, &str) -> bool,
) -> Vec<Retarget> {
    let (old, new) = (refs_by_pos(b), refs_by_pos(h));
    let head_lines: Vec<&str> = h.source.lines().collect();
    let mut out = Vec::new();
    for &(o, n) in equal {
        let on_line = |m: &BTreeMap<(usize, usize), Ref>, l: usize| -> BTreeMap<usize, Ref> {
            m.range((l, 0)..(l + 1, 0))
                .map(|(&(_, c), r)| (c, r.clone()))
                .collect()
        };
        let (olds, mut news) = (on_line(&old, o), on_line(&new, n));
        // A name resolved in only one version may well refer to the same
        // item in both: only certain resolutions are recorded.
        for (col, was) in olds {
            let Some(now) = news.remove(&col) else {
                continue;
            };
            if same(&was.path, &now.path) {
                continue;
            }
            let name: String = head_lines
                .get(n)
                .map(|l| {
                    l.chars()
                        .skip(col)
                        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | ':'))
                        .collect()
                })
                .unwrap_or_default();
            out.push(Retarget {
                old_line: o as u32,
                line: n as u32,
                col: col as u32,
                name: name.trim_end_matches(':').to_string(),
                old: Some(was),
                new: Some(now),
            });
        }
    }
    out
}

/// What the names in an item's source refer to, by (line index in the
/// item's source, column in chars) of their first segment.
fn refs_by_pos(d: &ItemData) -> BTreeMap<(usize, usize), Ref> {
    d.info
        .source_refs
        .iter()
        .filter_map(|(k, r)| {
            let (l, c) = k.split_once(':')?;
            let l = l.parse::<usize>().ok()?.checked_sub(d.info.line)?;
            Some(((l, c.parse().ok()?), r.clone()))
        })
        .collect()
}

fn lines(text: &str, tag: char) -> Vec<SourceLine> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines()
        .map(|l| SourceLine(tag, l.to_string()))
        .collect()
}

/// Maps head ids to base ids of items that were moved to another module.
/// New type aliases whose type another item's signature spelled out before
/// and now names through the alias: by alias, the alias's lines, marked as
/// extracted from that item (from one of them, if there are several).
fn extracted_aliases(
    base: &BTreeMap<String, ItemData>,
    head: &BTreeMap<String, ItemData>,
    moves: &HashMap<String, String>,
) -> Vec<(String, model::MovedLines)> {
    let padded = |s: &str| format!(" {s} ");
    let mut out = Vec::new();
    for (id, alias) in head {
        let Some(ty) = alias
            .expanded
            .as_ref()
            .and_then(|e| e.alias_type.as_deref())
        else {
            continue;
        };
        if base.contains_key(id) || moves.contains_key(id) {
            continue;
        }
        let ty = padded(ty);
        // Items that name the alias now and spelled its type out before,
        // those whose signature still means the same first.
        let mut from: Vec<(bool, &String, &ItemData)> = head
            .iter()
            .filter(|(x, h)| *x != id && h.info.uses.iter().any(|u| u.to == *id))
            .filter_map(|(x, h)| {
                let b = base.get(moves.get(x).unwrap_or(x))?;
                let (old, new) = (b.expanded.as_ref()?, h.expanded.as_ref()?);
                padded(&old.sig)
                    .contains(&ty)
                    .then_some((old.sig != new.sig, x, b))
            })
            .collect();
        from.sort_by_key(|f| (f.0, f.1));
        let Some((_, other, b)) = from.first() else {
            continue;
        };
        // From the line with the alias's name (after its docs and
        // attributes) to its end.
        let lines = alias.source.lines().count();
        let start = alias
            .name_pos
            .map_or(0, |p| p.line.saturating_sub(alias.info.line))
            .min(lines.saturating_sub(1));
        out.push((
            id.clone(),
            model::MovedLines {
                side: '+',
                start: start as u32,
                len: (lines - start) as u32,
                other: (*other).clone(),
                other_line: b.name_pos.map_or(b.info.line, |p| p.line) as u32,
                extracted: true,
            },
        ));
    }
    out
}

fn find_moves(
    base: &BTreeMap<String, ItemData>,
    head: &BTreeMap<String, ItemData>,
) -> HashMap<String, String> {
    fn key(item: &ItemData) -> (Kind, String, String) {
        let item = &item.info;
        let parent = item
            .parent
            .as_deref()
            .and_then(|p| p.rsplit("::").next())
            .unwrap_or("")
            .to_string();
        (item.kind, item.name.clone(), parent)
    }
    let mut removed: HashMap<_, Vec<&String>> = HashMap::new();
    for (id, item) in base {
        if !head.contains_key(id) && item.info.kind != Kind::Mod {
            removed.entry(key(item)).or_default().push(id);
        }
    }
    let mut added: HashMap<_, Vec<&String>> = HashMap::new();
    for (id, item) in head {
        if !base.contains_key(id) && item.info.kind != Kind::Mod {
            added.entry(key(item)).or_default().push(id);
        }
    }
    // The code compared: the body for items that have one (a function
    // whose visibility changed while moving still counts as the same), the
    // whole definition otherwise.
    fn code(item: &ItemData) -> &str {
        let has_body = item.info.kind.is_callable()
            || matches!(
                item.info.kind,
                Kind::Const | Kind::Static | Kind::AssocConst | Kind::Macro
            );
        if has_body {
            &item.body_norm
        } else {
            &item.sig_norm
        }
    }
    // Names of items that moved along (siblings, `Self`) point into the new
    // module: compare with the old module's paths rewritten.
    let same = |old_id: &str, new_id: &str| {
        let (old, new) = (&base[old_id], &head[new_id]);
        rewrite_module(code(old), &old.info.module, &new.info.module) == code(new)
    };
    let similar = |old_id: &str, new_id: &str| {
        let (old, new) = (&base[old_id], &head[new_id]);
        let old_code = rewrite_module(code(old), &old.info.module, &new.info.module);
        old_code == code(new) || similar_code(&old_code, code(new))
    };
    let parent = |items: &BTreeMap<String, ItemData>, id: &str| items[id].info.parent.clone();

    let mut moves: HashMap<String, String> = HashMap::new();
    // Pairs that are too different, which later rounds need not compare.
    let mut rejected: HashSet<(String, String)> = HashSet::new();
    // Each pair can settle others: the members of a moved type, or the
    // candidates that are left once the exact copies are paired.
    loop {
        let mut found: Vec<(String, String)> = Vec::new();
        // Where most of each module's paired items were before.
        let mut came_from: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for (new_id, old_id) in &moves {
            let (old, new) = (&base[old_id].info.module, &head[new_id].info.module);
            *came_from.entry(new).or_default().entry(old).or_default() += 1;
        }
        let came_from = |new_id: &str| -> Option<&str> {
            let from = came_from.get(head[new_id].info.module.as_str())?;
            let total: usize = from.values().sum();
            let (old, n) = from.iter().max_by_key(|(_, n)| **n)?;
            (2 * n > total).then_some(*old)
        };
        for (k, new_ids) in &added {
            let Some(old_ids) = removed.get(k) else {
                continue;
            };
            let mut pair = |old_id: &str, new_id: &str| {
                if rejected.contains(&(old_id.to_string(), new_id.to_string())) {
                    return false;
                }
                let ok = similar(old_id, new_id);
                if ok {
                    found.push((new_id.to_string(), old_id.to_string()));
                } else {
                    rejected.insert((old_id.to_string(), new_id.to_string()));
                }
                ok
            };
            if let ([old_id], [new_id]) = (old_ids.as_slice(), new_ids.as_slice()) {
                pair(old_id, new_id);
                continue;
            }
            // Several items of this name moved: first the members of a type
            // that moved, then those with the same code.
            let mut done = false;
            for new_id in new_ids {
                let from = parent(head, new_id).and_then(|p| moves.get(&p).cloned());
                let Some(from) = from else {
                    continue;
                };
                let mut of_type = old_ids
                    .iter()
                    .filter(|o| parent(base, o).as_ref() == Some(&from));
                if let (Some(old_id), None) = (of_type.next(), of_type.next()) {
                    done |= pair(old_id, new_id);
                }
            }
            if done {
                continue;
            }
            for new_id in new_ids {
                // Short code can be the same by chance.
                if code(&head[*new_id]).split_whitespace().count() < MIN_SHARED_TOKENS {
                    continue;
                }
                let mut olds = old_ids.iter().filter(|o| same(o, new_id));
                let (Some(old_id), None) = (olds.next(), olds.next()) else {
                    continue;
                };
                // Not if it was copied to several places.
                if new_ids.iter().filter(|n| same(old_id, n)).count() == 1 {
                    done |= pair(old_id, new_id);
                }
            }
            if done {
                continue;
            }
            // Then those from the module that the items around them are from.
            for new_id in new_ids {
                let Some(from) = came_from(new_id) else {
                    continue;
                };
                let mut olds = old_ids.iter().filter(|o| base[**o].info.module == from);
                let (Some(old_id), None) = (olds.next(), olds.next()) else {
                    continue;
                };
                let rivals = new_ids.iter().filter(|n| came_from(n) == Some(from));
                if rivals.count() == 1 {
                    done |= pair(old_id, new_id);
                }
            }
            if done {
                continue;
            }
            // Then those whose modules have the same name: they moved with
            // them, as when `peak` and `total` move into `folds`.
            let module = |items: &BTreeMap<String, ItemData>, id: &str| {
                let module = &items[id].info.module;
                module.rsplit("::").next().unwrap_or(module).to_string()
            };
            for new_id in new_ids {
                let name = module(head, new_id);
                let mut olds = old_ids.iter().filter(|o| module(base, o) == name);
                let (Some(old_id), None) = (olds.next(), olds.next()) else {
                    continue;
                };
                if new_ids.iter().filter(|n| module(head, n) == name).count() == 1 {
                    pair(old_id, new_id);
                }
            }
        }
        if found.is_empty() {
            break;
        }
        for (new_id, old_id) in found {
            for ids in added.values_mut() {
                ids.retain(|i| **i != new_id);
            }
            for ids in removed.values_mut() {
                ids.retain(|i| **i != old_id);
            }
            moves.insert(new_id, old_id);
        }
    }
    moves
}

/// Whether two normalized forms are close enough for an item that is the
/// only candidate on both sides to count as moved and edited, rather than
/// removed and added.
///
/// The forms are compared token by token. At least half of the tokens must
/// be the same, and at least [`MIN_SHARED_TOKENS`] of them, so that small
/// unrelated items with the same name (`fn f() -> u8 { 1 }` and
/// `fn f() -> u8 { 2 }`) are not paired.
fn similar_code(old: &str, new: &str) -> bool {
    let old: Vec<&str> = old.split_whitespace().collect();
    let new: Vec<&str> = new.split_whitespace().collect();
    let diff = TextDiff::configure()
        .timeout(std::time::Duration::from_millis(100))
        .diff_slices(&old, &new);
    let shared: usize = diff
        .ops()
        .iter()
        .filter(|op| op.tag() == similar::DiffTag::Equal)
        .map(|op| op.old_range().len())
        .sum();
    shared >= MIN_SHARED_TOKENS && 2 * shared >= old.len().max(new.len())
}

/// See [`similar_code`].
const MIN_SHARED_TOKENS: usize = 10;

/// `norm` (a normalized form, with full paths in quotes) with paths into
/// module `old` pointing into module `new` instead.
fn rewrite_module(norm: &str, old: &str, new: &str) -> String {
    if old == new {
        return norm.to_string();
    }
    norm.replace(&format!("\"{old}::"), &format!("\"{new}::"))
}

/// The doc comments of a struct's or union's fields and of an enum's
/// variants, by name (tuple fields by index), and of the variants' fields
/// as `Variant.field`. Only non-empty ones.
fn member_docs(source: &str) -> HashMap<String, String> {
    use crate::analyze::extract_docs;
    let mut out = HashMap::new();
    let fields = |fields: &syn::Fields, out: &mut HashMap<String, String>| {
        for (i, f) in fields.iter().enumerate() {
            let name = f.ident.as_ref().map_or(i.to_string(), |n| n.to_string());
            out.insert(name, extract_docs(&f.attrs));
        }
    };
    match syn::parse_str::<syn::Item>(source.trim()) {
        Ok(syn::Item::Struct(s)) => fields(&s.fields, &mut out),
        Ok(syn::Item::Union(u)) => fields(&syn::Fields::Named(u.fields), &mut out),
        Ok(syn::Item::Enum(e)) => {
            for v in &e.variants {
                let mut of_variant = HashMap::new();
                fields(&v.fields, &mut of_variant);
                for (field, docs) in of_variant {
                    out.insert(format!("{}.{field}", v.ident), docs);
                }
                out.insert(v.ident.to_string(), extract_docs(&v.attrs));
            }
        }
        _ => {}
    }
    out.retain(|_, d| !d.is_empty());
    out
}
