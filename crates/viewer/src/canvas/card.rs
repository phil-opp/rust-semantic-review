//! The HTML of one card: its tabs, the active item and its links.

use super::open::Related;
use super::{Canvas, Group};
use crate::code::esc;
use crate::data::{Data, DocsFold, changed, kind_order};
use crate::impact::CardImpact;
use model::{Item, Kind, Status, UseCtx};
use std::collections::{BTreeMap, BTreeSet};

/// With the privacy view on, a badge that counts the related items it
/// hides; its tooltip names the modules they are private to.
fn hidden_badge(d: &Data, scope: Option<&str>, list: &[String], what: &str) -> String {
    let Some(scope) = scope else {
        return String::new();
    };
    let hidden: Vec<&String> = list
        .iter()
        .filter(|t| d.item(t).is_some() && !d.visible_from(t, scope))
        .collect();
    if hidden.is_empty() {
        return String::new();
    }
    let mut mods: Vec<String> = hidden
        .iter()
        .filter_map(|t| d.hiding_module(t, scope))
        .collect();
    mods.sort();
    mods.dedup();
    let n = hidden.len();
    let title = format!(
        "{n} {what}{} private to {}, so hidden by the privacy view from {}.",
        if n > 1 { "s are" } else { " is" },
        mods.iter()
            .map(|m| d.mod_label(m))
            .collect::<Vec<_>>()
            .join(", "),
        d.mod_label(scope),
    );
    format!(
        r#"<span class="card-badge private" title="{}">{n} hidden {what}{}</span>"#,
        esc(&title),
        if n > 1 { "s" } else { "" }
    )
}

/// A "calls", "callers" or "used by" button. Once clicked, it is shown
/// pressed, and a second click closes the cards it opened.
fn toggle_button(
    c: &Canvas,
    id: &str,
    kind: Related,
    act: &str,
    title: &str,
    label: &str,
) -> String {
    if c.is_expanded(id, kind) {
        format!(
            r#"<button data-act="{act}" class="on" aria-pressed="true" title="Close the cards this opened (Undo or Ctrl+Z also does)">{label}</button>"#
        )
    } else {
        format!(
            r#"<button data-act="{act}" title="{}">{label}</button>"#,
            esc(title)
        )
    }
}

/// The button that isolates the card: shows only it and the cards
/// connected to it. Pressed while it is isolated.
fn isolate_button(c: &Canvas, gid: u32) -> String {
    let on = c.isolate.as_ref().is_some_and(|i| i.focus == gid);
    format!(
        r#"<button class="iso{}" data-act="isolate" aria-pressed="{on}" title="{}" aria-label="Isolate">{}</button>"#,
        if on { " on" } else { "" },
        if on {
            "Show all cards again, each where it was"
        } else {
            "Isolate: show only this card and the cards connected to it, closer together"
        },
        crate::icons::ISOLATE,
    )
}

/// GitHub's icon, linking the item's first changed line in the pull
/// request's diff, and the item's permalink.
fn gh_link(d: &Data, it: &Item) -> String {
    crate::post::item_links(d, it)
}

/// A card's name for the label it shows while zoomed out: the type before
/// the last `::`, the name itself, and the trait in parentheses, each in
/// a part of its own. Only the name is set in bold, and a label that
/// needs several lines breaks between the parts before it breaks inside
/// one: `Echo::` / `execute` / `(Executable)`.
pub fn far_name_html(name: &str) -> String {
    use crate::code::esc_name;
    let (path, of_trait) = match name.rsplit_once(" (") {
        Some((path, tr)) if tr.ends_with(')') => (path, Some(tr)),
        _ => (name, None),
    };
    // Not inside generics or an impl's header (`impl From<a::B> for C`).
    let (owner, own) = match path.rsplit_once("::") {
        Some((owner, own)) if !own.contains(['>', ' ']) => (Some(owner), own),
        _ => (None, path),
    };
    let mut html = String::new();
    if let Some(owner) = owner {
        html.push_str(&format!(
            r#"<span class="cf-owner">{}::<wbr></span>"#,
            esc_name(owner)
        ));
    }
    html.push_str(&format!(
        r#"<span class="cf-name">{}</span>"#,
        esc_name(own)
    ));
    if let Some(tr) = of_trait {
        html.push_str(&format!(
            r#" <span class="cf-trait">({}</span>"#,
            esc_name(tr)
        ));
    }
    html
}

/// Prefixes that tell apart cards of the same name in the modules `mods`
/// (ids, the crate first): the fewest last segments of each module's path
/// inside its crate that make them differ, none for an item at the crate
/// root, so that `start` and `nav::start` sit side by side. Cards of
/// different crates that no such prefix tells apart get the whole path.
fn distinct_prefixes(mods: &[&str]) -> Vec<String> {
    let inner: Vec<Vec<&str>> = mods
        .iter()
        .map(|m| m.split("::").skip(1).collect())
        .collect();
    let longest = inner.iter().map(Vec::len).max().unwrap_or(0);
    for k in 0..=longest {
        let labels: Vec<String> = inner
            .iter()
            .map(|segs| segs[segs.len().saturating_sub(k)..].join("::"))
            .collect();
        if labels.iter().collect::<BTreeSet<_>>().len() == labels.len() {
            return labels;
        }
    }
    mods.iter().map(|m| m.to_string()).collect()
}

/// For a card whose name another card on the canvas also shows: the path
/// of its module to put before the name (see [`distinct_prefixes`]).
fn clash_prefix(d: &Data, c: &Canvas, it: &Item) -> Option<String> {
    if d.external(&it.info.id).is_some() {
        return None;
    }
    let name = d.display_name(it);
    let mut mods: BTreeSet<&str> = c
        .groups
        .iter()
        .filter(|g| g.active != it.info.id && super::visible(d, c, g))
        .filter_map(|g| d.item(&g.active))
        .filter(|o| d.external(&o.info.id).is_none() && d.display_name(o) == name)
        .map(|o| o.info.module.as_str())
        .collect();
    if mods.is_empty() || !mods.insert(&it.info.module) {
        return None;
    }
    let mods: Vec<&str> = mods.into_iter().collect();
    let k = mods.iter().position(|&m| m == it.info.module)?;
    Some(distinct_prefixes(&mods).swap_remove(k)).filter(|p| !p.is_empty())
}

/// The module `m` as a tag in a color of its own, so that the cards of a
/// module can be told apart from the others without frames around them.
fn mod_tag(d: &Data, m: &str) -> String {
    format!(
        r#"<span class="mod-tag" style="--mod-hue:{}">{}</span>"#,
        mod_hue(m),
        mod_label_wrapping(&d.mod_label(m))
    )
}

/// A module label ("mod a::b::c") for a card: a long path wraps after a
/// `::` instead of running past the card's edge, and the kind stays on the
/// line of the path's start.
fn mod_label_wrapping(label: &str) -> String {
    let (kind, path) = match label.split_once(' ') {
        Some((kind, path)) => (format!("{}&nbsp;", esc(kind)), path),
        None => (String::new(), label),
    };
    format!("{kind}{}", esc(path).replace("::", "::<wbr>"))
}

/// The hue of the module `m`'s tags: one of twelve, from a hash of its
/// path, so that it stays the same whatever else is on the canvas.
fn mod_hue(m: &str) -> u32 {
    // FNV-1a.
    let h = m.bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    (h % 12) * 30
}

/// The tabs of a card with several, for its label while the canvas is zoomed
/// out: one small tab each, in the color of the item's status, and their
/// number.
fn far_tabs_html(d: &Data, g: &Group) -> String {
    let tabs: Vec<&Item> = g.tabs.iter().filter_map(|t| d.item(t)).collect();
    if tabs.len() < 2 {
        return String::new();
    }
    let ears: String = tabs
        .iter()
        .map(|t| {
            let active = if t.info.id == g.active { " active" } else { "" };
            format!(r#"<i class="{}{active}"></i>"#, t.status.css())
        })
        .collect();
    format!(
        r#"<div class="cf-tabs">{ears}</div><span class="cf-count">{} tabs</span>"#,
        tabs.len()
    )
}

pub(super) fn card_html(d: &Data, c: &Canvas, g: &Group) -> String {
    let Some(it) = d.item(&g.active) else {
        return String::new();
    };
    let scope = c.looks_from(d, it);
    let id = &it.info.id;
    let tabs = if g.tabs.len() > 1 {
        format!(
            r#"<div class="card-tabs">{}</div>"#,
            g.tabs
                .iter()
                .filter_map(|t| d.item(t))
                .map(|t| format!(
                    r#"<div class="card-tab {}" data-tab="{}"><span class="dot {}"></span>{}<span class="x" data-close="{}" title="Close tab">×</span></div>"#,
                    if t.info.id == g.active { "active" } else { "" },
                    esc(&t.info.id),
                    t.status.css(),
                    esc(&d.display_name(t)),
                    esc(&t.info.id)
                ))
                .collect::<String>()
        )
    } else {
        String::new()
    };
    let mut callees: Vec<String> = it.info.calls.iter().map(|c| c.to.clone()).collect();
    callees.dedup();
    let mut callers: Vec<String> = d.callers.get(id).map_or(Vec::new(), |v| v.to_vec());
    callers.sort();
    callers.dedup();
    let used_by = d.used_by.get(id).cloned().unwrap_or_default();
    let mut users: Vec<String> = used_by.iter().map(|(f, _)| f.clone()).collect();
    users.sort();
    users.dedup();

    let impact = crate::impact::card_impact(d, it);
    let mut acts = String::new();
    if it.info.kind == Kind::Mod {
        acts.push_str(r#"<button data-act="drill">Drill in</button><button data-act="page">Module page</button>"#);
    } else {
        // What opens to the left of the card first, the furthest first:
        // the chains from the public API, then the callers. Callees open to
        // the right.
        if let CardImpact::Chains { count, title } = &impact {
            acts.push_str(&toggle_button(
                c,
                id,
                Related::PublicApi,
                "public-api",
                title,
                &format!(r#"◂ public API <span class="n">{count}</span>"#),
            ));
        }
        if !callers.is_empty() {
            acts.push_str(&toggle_button(
                c,
                id,
                Related::Callers,
                "callers",
                "Show what calls this",
                &format!(r#"◂ callers <span class="n">{}</span>"#, callers.len()),
            ));
        }
        if !callees.is_empty() {
            acts.push_str(&toggle_button(
                c,
                id,
                Related::Callees,
                "callees",
                "Show what this calls",
                &format!(r#"calls ▸ <span class="n">{}</span>"#, callees.len()),
            ));
        }
        if !users.is_empty() {
            let mut ctxs: BTreeMap<UseCtx, usize> = BTreeMap::new();
            for (_, ctx) in &used_by {
                *ctxs.entry(*ctx).or_default() += 1;
            }
            let wher = ctxs
                .iter()
                .map(|(c, n)| format!("{n} in {}", c.plural()))
                .collect::<Vec<_>>()
                .join(", ");
            acts.push_str(&toggle_button(
                c,
                id,
                Related::UsedBy,
                "uses",
                &format!("Show where this is used: {wher}"),
                &format!(
                    r#"◂ used by <span class="n">{} ({})</span>"#,
                    users.len(),
                    esc(&wher)
                ),
            ));
        }
        if !super::open::tab_members(d, c, it).is_empty() {
            acts.push_str(
                r#"<button data-act="tabs" title="Open members as tabs">members as tabs</button>"#,
            );
        }
    }
    if g.tabs.len() > 1 {
        acts.push_str(r#"<button data-act="detach" title="Move this tab into its own card">detach tab</button>"#);
    }

    // Unchanged items (context, such as an unchanged callee) show only
    // their signature until expanded.
    let context = !changed(it) && !d.touched(it);
    let folded = context
        && it.info.kind != Kind::Mod
        && d.external(id).is_none()
        && !g.expanded.contains(id);
    if context && it.info.kind != Kind::Mod && d.external(id).is_none() {
        acts.push_str(if folded {
            r#"<button data-act="expand" title="Show the documentation, source and members">docs &amp; source ▾</button>"#
        } else {
            r#"<button data-act="fold" title="Show only the signature">signature only ▴</button>"#
        });
    }

    // Signature, docs and source, with changes marked. Long unchanged
    // docs are folded too, so they don't push the source out of view.
    let open_docs = g.open_docs.contains(id);
    let body = if folded {
        crate::code::marked_html(d.sig_segs(it, scope))
    } else if d.external(id).is_some() {
        // External docs (e.g. the standard library's) can be long: folded,
        // except for their `# Safety` sections.
        crate::code::marked_html(d.sig_segs(it, scope))
            + &d.docs_block_html(it, DocsFold::Card(open_docs))
    } else {
        d.item_body_html(
            it,
            scope,
            DocsFold::Card(open_docs),
            d.source_seg(
                it,
                g.open_src.get(id).copied(),
                true,
                g.unfolded.get(id).unwrap_or(&BTreeSet::new()),
            ),
        )
    };
    let external = d.external(id).map(|e| {
        format!(
            r#"<div class="ext-note">Outside the analyzed crates, as rust-analyzer describes it.{}{}</div>"#,
            e.location
                .as_deref()
                .map(|l| format!(" {}", crate::data::location_html(d, l)))
                .unwrap_or_default(),
            e.url
                .as_deref()
                // The URL comes from the dependency (`html_root_url`).
                .filter(|u| crate::code::web_url(u))
                .map(|u| format!(
                    r#" <a href="{}" target="_blank" rel="noopener">Documentation ↗</a>"#,
                    esc(u)
                ))
                .unwrap_or_default()
        )
    });
    // Members, like a rustdoc type or module page.
    let ms: Vec<&Item> = if it.info.kind == Kind::Mod {
        d.mod_children_items(id)
    } else {
        d.members(it)
    };
    let members = if ms.is_empty() || folded {
        String::new()
    } else {
        let vis: Vec<&Item> = ms
            .iter()
            .copied()
            .filter(|m| c.shows(d, &m.info.id))
            .collect();
        let mut groups: BTreeMap<String, Vec<&Item>> = BTreeMap::new();
        for m in &vis {
            let label = if m.info.kind == Kind::Impl {
                if it.info.kind == Kind::Trait {
                    "Implementors".to_string()
                } else {
                    "Trait implementations".to_string()
                }
            } else if it.info.kind == Kind::Mod {
                format!("{}s", m.info.kind.label())
            } else {
                "Methods & items".to_string()
            };
            groups.entry(label).or_default().push(m);
        }
        let mut html = String::from(r#"<div class="members">"#);
        for (label, mut list) in groups {
            list.sort_by(|a, b| kind_order(a, b));
            html.push_str(&format!(
                r#"<div class="mgroup"><div class="mlabel">{label}</div>"#
            ));
            for m in list {
                let dot = if m.status == Status::Unchanged && d.touched(m) {
                    "changed"
                } else {
                    m.status.css()
                };
                html.push_str(&format!(
                    r#"<div class="mitem {}"><span class="dot {dot}"></span><a class="ref" data-id="{}" data-kind="{}" data-path="{}"{}>{}</a>{}{}</div>"#,
                    if m.info.vis_scope.is_some() { "private" } else { "" },
                    esc(&m.info.id),
                    m.info.kind.css(),
                    esc(&m.info.id),
                    crate::nav::item_href(&m.info.id),
                    esc(&m.info.name),
                    crate::data::test_tag_of(m).to_string() + &crate::unsafety::tag(m),
                    if m.info.vis_scope.is_some() { format!(r#"<span class="vis">{}</span>"#, esc(&m.info.vis_label)) } else { String::new() }
                ));
            }
            html.push_str("</div>");
        }
        if ms.len() > vis.len() {
            html.push_str(&format!(
                r#"<div class="hidden-note">{} more not visible from {}</div>"#,
                ms.len() - vis.len(),
                esc(&d.mod_label(scope))
            ));
        }
        html.push_str("</div>");
        html
    };

    let impl_header = it
        .info
        .impl_header
        .as_deref()
        .map(|h| {
            format!(
                r#"<div class="card-impl">{}</div>"#,
                crate::pages::member_impl_html(d, it, h)
            )
        })
        .unwrap_or_default();
    let unsafe_lines = crate::unsafety::lines_html(&it.unsafe_code);
    let context = match (context, folded) {
        (false, _) => "",
        (true, false) => "context",
        (true, true) => "context folded",
    };
    // The name alone, shown over the card while the canvas is zoomed out
    // too far to read it (see `zoom::far`). The header has it already.
    let prefix = clash_prefix(d, c, it);
    let far = format!(
        r#"<div class="card-far" aria-hidden="true">{}<span class="kind">{}</span> {}{}</div>"#,
        far_tabs_html(d, g),
        it.info.kind.label(),
        far_name_html(&match &prefix {
            Some(p) => format!("{p}::{}", d.display_name(it)),
            None => d.display_name(it),
        }),
        if external.is_some() {
            String::new()
        } else {
            let m = d.mod_of(it);
            format!(
                r#" <span class="mod-tag" style="--mod-hue:{}">{}</span>"#,
                mod_hue(m),
                esc(&super::edges::short_label(&d.mod_label(m)))
            )
        }
    );
    format!(
        r#"<div class="card cs-{} {context}" id="card-{}" data-gid="{}" style="left:{}px;top:{}px">
        {tabs}
        <div class="card-h">{}<span class="kind">{}</span>{} {}{}<span class="grow"></span>{}{}{}<span class="x" data-close="{}" title="Close">×</span></div>
        <div class="card-loc">{}</div>
        <div class="card-b">{impl_header}{unsafe_lines}{body}{}</div>{members}{}{}<div class="card-rs" title="Drag to resize. Double-click to fit the code again."></div>{far}</div>"#,
        it.status.css(),
        g.gid,
        g.gid,
        g.x,
        g.y,
        crate::data::test_label(it),
        it.info.kind.label(),
        d.title_html_with(it, prefix.as_deref(), true),
        d.vis_html(it),
        d.status_html(it) + &crate::pages::new_or_gone_moved(d, it),
        crate::unsafety::tag(it),
        gh_link(d, it),
        isolate_button(c, g.gid),
        esc(id),
        if external.is_some() {
            String::new()
        } else if d.reexported(it) {
            format!(
                "{} · public as {}",
                mod_tag(d, d.mod_of(it)),
                it.info
                    .public_paths
                    .iter()
                    .map(|p| format!("<code>{}</code>", esc(p)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            mod_tag(d, d.mod_of(it))
        },
        external.unwrap_or_default(),
        {
            // Footer: what can be opened next, and badges for what is not
            // shown (details in their tooltips).
            let badges = (if it.info.unresolved_calls > 0 {
                let n = it.info.unresolved_calls;
                let why = if d.out.meta.resolution.starts_with("rust-analyzer") {
                    "rust-analyzer could not determine their targets"
                } else {
                    "method calls and calls inside macros need rust-analyzer"
                };
                format!(
                    r#"<span class="card-badge" title="{n} call site{} not resolved ({why}), so not shown as {}.">{n} unresolved</span>"#,
                    if n > 1 { "s" } else { "" },
                    if n > 1 { "calls" } else { "a call" }
                )
            } else {
                String::new()
            } + &hidden_badge(d, c.scope.as_deref(), &callees, "callee")
                + &hidden_badge(d, c.scope.as_deref(), &callers, "caller")
                + match &impact {
                    CardImpact::Unreached(badge) => badge,
                    _ => "",
                });
            if badges.is_empty() && acts.is_empty() {
                String::new()
            } else {
                let badges = if badges.is_empty() {
                    badges
                } else {
                    format!(r#"<span class="grow"></span>{badges}"#)
                };
                format!(
                    r#"<div class="card-foot"><div class="card-acts">{acts}{badges}</div></div>"#
                )
            }
        },
        match crate::review::control_html(id) {
            c if c.is_empty() => c,
            c => format!(r#"<div class="card-rv">{c}</div>"#),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_labels_wrap_after_path_separators() {
        assert_eq!(
            mod_label_wrapping("mod a::b_c::d"),
            "mod&nbsp;a::<wbr>b_c::<wbr>d"
        );
        assert_eq!(mod_label_wrapping("shapes"), "shapes");
    }

    #[test]
    fn module_tags_keep_their_hue() {
        assert_eq!(mod_hue("a::b"), mod_hue("a::b"));
        assert!(mod_hue("a::b") < 360 && mod_hue("a::b").is_multiple_of(30));
        let hues: std::collections::HashSet<u32> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|m| mod_hue(m))
            .collect();
        assert!(hues.len() > 1);
    }

    #[test]
    fn cards_of_the_same_name_get_the_shortest_prefix_that_tells_them_apart() {
        assert_eq!(distinct_prefixes(&["viewer", "viewer::nav"]), ["", "nav"]);
        assert_eq!(
            distinct_prefixes(&["a::x::io", "a::y::io", "a::z"]),
            ["x::io", "y::io", "z"]
        );
        // The crate roots of two crates: only the crate names differ.
        assert_eq!(distinct_prefixes(&["a", "b"]), ["a", "b"]);
    }

    #[test]
    fn a_far_label_sets_the_name_apart_from_its_type_and_trait() {
        assert_eq!(
            far_name_html("Echo::execute (Executable)"),
            r#"<span class="cf-owner">Echo::<wbr></span><span class="cf-name">execute</span> <span class="cf-trait">(Executable)</span>"#
        );
        assert_eq!(
            far_name_html("open_sources"),
            r#"<span class="cf-name">open_<wbr>sources</span>"#
        );
        // A path inside generics is not the name's owner.
        assert_eq!(
            far_name_html("impl From<a::B> for C"),
            r#"<span class="cf-name">impl From&lt;a::<wbr>B&gt; for C</span>"#
        );
    }
}
