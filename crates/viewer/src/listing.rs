//! The overview's list of every changed item with its diff, after the
//! summary of the changed call graphs: a linear review like GitHub's
//! "Files changed", but item by item.
//!
//! Each call graph gets a section with the types and constants that only
//! it uses, then its functions in call order (as the graph lists them),
//! then the changed tests and test helpers that reach it, each under a
//! heading of its own. An item that several
//! graphs list (a shared type, a test of two graphs) is shown under the
//! first. The changes that no graph lists follow in sections of their
//! own: other types and constants, removed items, the rest (such as trait
//! impls and module docs) and, last, the other tests, so that the changes
//! to the code under test come before them. The overview shows those
//! tests at the very end, after the changed files.
//!
//! Impls and the members of a type follow the item they belong to when
//! that is listed, so that `impl Display for Token` comes right after
//! `Token`. Every review unit (see `review::is_unit_item`) is placed
//! somewhere, so that nothing is only reachable through other views.

use crate::code::{esc, esc_name};
use crate::data::{Data, changed};
use crate::graphs::{Graph, Graphs};
use model::{Item, Kind, Status};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    Element, IntersectionObserver, IntersectionObserverEntry, ResizeObserver, ResizeObserverEntry,
};

/// What a section of the list holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Modules and types that moved with unchanged items, a group each
    /// (see [`crate::moves`]).
    Moved,
    /// The `i`th changed call graph.
    Graph(usize),
    /// Changed types and constants that several graphs use.
    Shared,
    /// Changed tests and test helpers that reach no graph.
    Tests,
    /// Changed types and constants that no graph uses.
    Types,
    /// Removed items outside tests.
    Removed,
    /// Everything else: impls of unlisted types, module docs, items of
    /// other crates.
    Other,
}

/// A section: groups of items, each an item followed by the impls and
/// members that belong to it.
#[derive(Debug)]
pub struct Section {
    pub part: Part,
    pub groups: Vec<Vec<String>>,
}

/// Where each changed item goes on the overview.
pub fn sections(d: &Data, gs: &Graphs) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    // Section and group of every placed item.
    let mut at: HashMap<String, (usize, usize)> = HashMap::new();
    let moved: Vec<Vec<String>> = crate::moves::shown(d).map(|m| m.items.clone()).collect();
    for (i, g) in gs.graphs.iter().enumerate() {
        for id in graph_ids(d, g) {
            match listed_trait(d, id) {
                Some(tr) => after_trait(&mut out, &mut at, Part::Graph(i), tr, id),
                None => head(&mut out, &mut at, Part::Graph(i), id),
            }
        }
    }
    for id in &gs.shared {
        head(&mut out, &mut at, Part::Shared, id);
    }
    // The rest: next to what it belongs to, if that is listed.
    let mut rest: Vec<(Part, &str)> = Vec::new();
    rest.extend(gs.tests.iter().map(|id| (Part::Tests, id.as_str())));
    rest.extend(gs.other.iter().map(|id| (Part::Types, id.as_str())));
    rest.extend(gs.removed.iter().map(|id| (Part::Removed, id.as_str())));
    let mut unlisted: Vec<&Item> = d
        .items()
        .filter(|it| shown(it))
        .filter(|it| !at.contains_key(&it.info.id))
        .filter(|it| !d.moved_along(&it.info.id))
        .filter(|it| !rest.iter().any(|(_, r)| *r == it.info.id))
        .collect();
    unlisted.sort_by(|a, b| d.reading_order(a, b));
    rest.extend(unlisted.iter().map(|it| (Part::Other, it.info.id.as_str())));
    for (part, id) in rest {
        if at.contains_key(id) {
            continue;
        }
        match owner(d, id, &at) {
            Some((s, g)) => {
                out[s].groups[g].push(id.to_string());
                at.insert(id.to_string(), (s, g));
            }
            None => head(&mut out, &mut at, part, id),
        }
    }
    // The other tests last. They were placed first, so that what belongs
    // to a test helper (its impls, say) goes with it.
    out.sort_by_key(|s| s.part == Part::Tests);
    // What belongs to an item in reading order, after it.
    for s in &mut out {
        for g in &mut s.groups {
            // An impl listed with its method (as its type isn't listed):
            // the impl's header first, as in the source.
            let imp = d.item(&g[0]).and_then(|it| it.info.parent.as_deref());
            if let Some(k) = imp
                .filter(|p| d.item(p).is_some_and(|p| p.info.kind == Kind::Impl))
                .and_then(|p| g.iter().position(|x| x == p))
            {
                let imp = g.remove(k);
                g.insert(0, imp);
            }
            g[1..].sort_by(|a, b| match (d.item(a), d.item(b)) {
                (Some(a), Some(b)) => d.reading_order(a, b),
                _ => a.cmp(b),
            });
        }
    }
    // Quick to review, and good to know before the rest is read.
    if !moved.is_empty() {
        out.insert(
            0,
            Section {
                part: Part::Moved,
                groups: moved,
            },
        );
    }
    out
}

/// Places `id` as the head of a new group of the last section, or of a
/// new section when that is of another part.
fn head(out: &mut Vec<Section>, at: &mut HashMap<String, (usize, usize)>, part: Part, id: &str) {
    if at.contains_key(id) {
        return;
    }
    if out.last().is_none_or(|s| s.part != part) {
        out.push(Section {
            part,
            groups: Vec::new(),
        });
    }
    let s = out.len() - 1;
    out[s].groups.push(vec![id.to_string()]);
    at.insert(id.to_string(), (s, out[s].groups.len() - 1));
}

/// The trait that member `id` belongs to, if the overview lists that
/// trait: the member is listed right after it.
fn listed_trait<'a>(d: &'a Data, id: &str) -> Option<&'a str> {
    let it = d.item(id)?;
    if !it.info.kind.is_member() {
        return None;
    }
    let tr = d.item(it.info.parent.as_deref()?)?;
    (tr.info.kind == Kind::Trait && shown(tr) && !d.moved_along(&tr.info.id))
        .then_some(tr.info.id.as_str())
}

/// Places trait member `id` of a graph in the group of its trait `tr`,
/// placing the trait first if it isn't yet, so that a trait's method
/// that the graph calls follows the trait's declaration rather than
/// being listed apart from it. If the trait is already listed in an
/// earlier section, the member stays in this one, where the graph calls
/// it, and links to the trait (see `trait_line_html`).
fn after_trait(
    out: &mut Vec<Section>,
    at: &mut HashMap<String, (usize, usize)>,
    part: Part,
    tr: &str,
    id: &str,
) {
    if at.contains_key(id) {
        return;
    }
    head(out, at, part, tr);
    let (s, g) = at[tr];
    if s + 1 == out.len() && out[s].part == part {
        out[s].groups[g].push(id.to_string());
        at.insert(id.to_string(), (s, g));
    } else {
        head(out, at, part, id);
    }
}

/// What a graph's section lists, in order: the types and constants that
/// only it uses, its functions, and its changed tests and test helpers.
/// The types come first, so that what the functions work with is read
/// before them.
fn graph_ids<'a>(d: &Data, g: &'a Graph) -> Vec<&'a str> {
    let tests = g
        .tests
        .iter()
        .chain(&g.helpers)
        .filter(|t| d.item(t).is_some_and(changed));
    // A trait impl's method that the graph lists for its type follows
    // that type (see `owner`).
    g.own_types()
        .chain(g.rows.iter().filter(|r| r.impl_of.is_none()).map(|r| &r.id))
        .chain(tests)
        .map(String::as_str)
        .collect()
}

/// Whether the overview shows an item in full: every review unit (which
/// includes the modules whose docs changed).
fn shown(it: &Item) -> bool {
    crate::review::is_unit_item(it)
}

/// The group of the listed item that `id` belongs to: its impl, trait or
/// type, or theirs (a method of a trait impl goes with the type); for an
/// impl whose type isn't listed, the group of one of its members.
fn owner(d: &Data, id: &str, at: &HashMap<String, (usize, usize)>) -> Option<(usize, usize)> {
    let mut cur = d.item(id)?;
    for _ in 0..4 {
        let up = [&cur.info.parent, &cur.info.self_ty]
            .into_iter()
            .flatten()
            .filter(|o| *o != &cur.info.id)
            .filter_map(|o| d.item(o))
            .find(|o| o.info.kind != Kind::Mod);
        let Some(up) = up else { break };
        if let Some(&g) = at.get(&up.info.id) {
            return Some(g);
        }
        cur = up;
    }
    let it = d.item(id)?;
    if it.info.kind == Kind::Impl {
        return d
            .members(it)
            .iter()
            .find_map(|m| at.get(&m.info.id).copied());
    }
    None
}

/// Whether the overview lists item `id` in full.
pub fn lists(d: &Data, id: &str) -> bool {
    sections(d, &crate::graphs::graphs(d))
        .iter()
        .flat_map(|s| &s.groups)
        .any(|g| g.iter().any(|x| x == id))
}

/// The sections as HTML, for the overview: all but the other tests, and
/// those apart, since the overview shows them last, after the changed
/// files. Each is empty when it has no sections.
pub fn overview_html(d: &Data, gs: &Graphs) -> (String, String) {
    let (tests, secs): (Vec<Section>, Vec<Section>) = sections(d, gs)
        .into_iter()
        .partition(|s| s.part == Part::Tests);
    let body: String = secs.iter().map(|s| section_html(d, gs, s)).collect();
    let main = if secs.is_empty() {
        String::new()
    } else {
        // With one graph or none, the sections are no diffs "by call graph"
        // (as the summary says), and stepping section by section is left
        // out: the graph's section is the only big one, and the others
        // (other types, removed items, other changes) are usually short.
        let several = gs.graphs.len() > 1;
        format!(
            r#"<h2>{} {}{}</h2>{body}"#,
            if several {
                "Diffs by call graph"
            } else {
                "Diffs"
            },
            crate::help::html(
                "Every changed item with its diff, by call graph: each graph's types and constants that only it uses, then its functions in call order, then the tests that reach it. Types and constants that several graphs use follow the graphs, once each, with the graphs that use them. A test of several graphs is shown under the first. Changes that no graph lists come last. Impls and members follow the item they belong to. Changed tests that reach no graph follow the changed files, at the end of the page."
            ),
            if several {
                r#" <a class="btn cgi-focus-btn" data-cgi-focus title="Show the sections one at a time, with buttons to step through them"><span class="cgi-focus-on">One at a time</span><span class="cgi-focus-off">Show all</span></a>"#
            } else {
                ""
            }
        )
    };
    let body: String = tests.iter().map(|s| section_html(d, gs, s)).collect();
    let tests = if tests.is_empty() {
        String::new()
    } else {
        format!(
            r#"<h2>Diffs of other tests {}</h2>{body}"#,
            crate::help::html(
                "The changed tests and test helpers that reach no call graph, with their diffs, by module or integration test. They come last, after the changes to the code itself."
            )
        )
    };
    (main, tests)
}

fn section_html(d: &Data, gs: &Graphs, s: &Section) -> String {
    // The module that most items are in is named once, and the cards show
    // only where an item is somewhere else.
    let modules = match s.part {
        // A graph's heading or call tree names the module of all its items.
        Part::Graph(_) if shared_module(d, s).is_some() => Modules::Hidden,
        // Under the heading of their module or integration test.
        Part::Tests => Modules::Hidden,
        _ => base_module(d, s).map_or(Modules::Full, Modules::Near),
    };
    // Each function's caller in the graph, named on top of its card.
    let callers: HashMap<&str, String> = match s.part {
        Part::Graph(i) => callers_html(d, &gs.graphs[i]),
        Part::Shared => gs
            .shared
            .iter()
            .map(|id| {
                (
                    id.as_str(),
                    format!(
                        r#"<div class="cg-caller">{}</div>"#,
                        crate::graphs::used_by_html(gs, id, "cgitems")
                    ),
                )
            })
            .collect(),
        _ => HashMap::new(),
    };
    // Where the graph is reached from, as its band says: an item's own
    // "Reached from the public API" line is left out when it names only
    // those items.
    let starts: HashSet<String> = match s.part {
        Part::Graph(i) => reached_from(d, &gs.graphs[i]),
        _ => HashSet::new(),
    };
    // Tests that reach no graph are under the heading of their module or
    // integration test.
    let by_module = s.part == Part::Tests;
    let mut last_module: Option<String> = None;
    // A graph's types and constants, functions and tests, each under a
    // heading when it has more than one of them, as in the sidebar.
    let kinds: Vec<Option<Group>> = s
        .groups
        .iter()
        .map(|g| match s.part {
            Part::Graph(i) => Some(group_kind(d, &gs.graphs[i], g)),
            _ => None,
        })
        .collect();
    let headed = kinds.iter().skip(1).any(|k| *k != kinds[0]);
    let mut last_kind = None;
    let mut groups: String = s
        .groups
        .iter()
        .zip(&kinds)
        .map(|(g, kind)| {
            let sub = match kind {
                Some(k) if headed && last_kind != Some(*k) => {
                    last_kind = Some(*k);
                    format!(
                        r#"<div class="cg-mod-h cgi-mod-h cgi-sub">{}</div>"#,
                        k.title()
                    )
                }
                _ => String::new(),
            };
            let heading = match g.first().filter(|_| by_module) {
                Some(id) => {
                    let m = crate::graphs::test_group(d, id);
                    if last_module.as_ref() == Some(&m) {
                        String::new()
                    } else {
                        let h = format!(
                            r#"<div class="cg-mod-h cgi-mod-h">{}</div>"#,
                            crate::graphs::module_heading_html(d, &m, gs.by_crate)
                        );
                        last_module = Some(m);
                        h
                    }
                }
                None => String::new(),
            };
            // Of the group's item, not of an impl listed before it.
            let first = g
                .iter()
                .find(|id| d.item(id).is_some_and(|it| it.info.kind != Kind::Impl))
                .or(g.first());
            let above = !starts.is_empty()
                && first.is_some_and(|id| {
                    let paths = crate::impact::impact(d, id).paths;
                    !paths.is_empty() && paths.iter().all(|p| starts.contains(&p[0]))
                });
            sub + &heading + &group_html(d, g, &callers, modules, above)
        })
        .collect();
    if s.part == Part::Moved {
        groups = crate::moves::shown(d)
            .map(|m| crate::moves::entry_html(d, m))
            .collect();
    } else if let Modules::Near(base) = modules {
        groups = format!(
            r#"<div class="cgi-base">Items are in <code>{}</code>, unless their name starts with another path.</div>"#,
            esc_name(d.short_path(base))
        ) + &groups;
    }
    // The graph's structure, under the heading, so that the section can be
    // read without going back to the summaries.
    if let Part::Graph(i) = s.part {
        groups = crate::graphs::graph_html(
            d,
            i,
            gs.graphs.len(),
            &gs.graphs[i],
            gs.home(i),
            true,
            false,
        ) + &groups;
    }
    let (id, head) = match s.part {
        Part::Graph(i) => (format!("cgitems-{i}"), graph_head(d, i, gs, &gs.graphs[i])),
        part => {
            let (key, title, what) = match part {
                Part::Moved => (
                    "moved",
                    "Moved",
                    "modules and types whose code is unchanged",
                ),
                Part::Shared => (
                    "shared",
                    "Used by several graphs",
                    "changed types and constants",
                ),
                Part::Tests => ("tests", "Other changed tests", "reach no graph"),
                Part::Types => (
                    "types",
                    "Other changed types and constants",
                    "used by no graph",
                ),
                Part::Removed => ("removed", "Removed", ""),
                _ => ("other", "Other changes", "impls, module docs and more"),
            };
            (
                format!("cgitems-{key}"),
                format!(
                    r#"<span class="cgi-title">{title}</span> <span class="dim">{what}</span>"#
                ),
            )
        }
    };
    // A section whose items are all reviewed starts folded to its heading
    // in review mode. Only when the overview is rendered, so that the
    // last mark doesn't fold the items away under the pointer.
    let reviewed = crate::review::all_reviewed(s.groups.iter().flatten().map(String::as_str));
    let (class, toggle) = if reviewed {
        (
            "cgi cgi-done",
            r#"<a class="btn cgi-toggle" data-cgi-toggle title="All reviewed: show or hide the items"><span class="cgi-show">✓ Show items ▾</span><span class="cgi-hide">Hide items ▴</span></a>"#,
        )
    } else {
        ("cgi", "")
    };
    // Shown in focus mode only.
    let step = r#"<span class="cgi-step"><a class="btn" data-cgi-step="-1" title="The previous section">◂ Previous section</a><a class="btn" data-cgi-step="1" title="The next section">Next section ▸</a></span>"#;
    // Also at its end, for when its last item is read.
    let foot = r#"<div class="cgi-foot"><a class="btn" data-cgi-step="1" title="The next section">Next section ▸</a></div>"#;
    format!(
        r#"<section class="{class}" id="{id}"><div class="cgi-h">{head}{toggle}{step}</div>{groups}{foot}</section>"#
    )
}

/// What a group in a graph's section is, by the item it is listed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Types,
    Functions,
    Tests,
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Group::Types => "Types and constants",
            Group::Functions => "Functions",
            Group::Tests => "Tests",
        }
    }
}

/// Whether group `ids` of graph `g`'s section holds a type or constant,
/// a function or a test: that of its first item that isn't an impl
/// (which can come before its member, see `sections`).
fn group_kind(d: &Data, g: &Graph, ids: &[String]) -> Group {
    let first = ids
        .iter()
        .find(|id| d.item(id).is_some_and(|it| it.info.kind != Kind::Impl))
        .or(ids.first());
    match first {
        Some(id) if g.tests.contains(id) || g.helpers.contains(id) => Group::Tests,
        Some(id) if g.own_types().any(|t| t == id) => Group::Types,
        _ => Group::Functions,
    }
}

thread_local! {
    /// Focus mode: the id of the one section that the overview shows, if
    /// it is on.
    static FOCUS: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The overview's sections.
fn focus_sections() -> Vec<Element> {
    crate::dom::by_id("view-overview")
        .map(|v| crate::dom::query_all_in(&v.into(), "section.cgi"))
        .unwrap_or_default()
}

/// Shows only section `sec` in focus mode.
fn show_only(sec: &Element) {
    for s in focus_sections() {
        crate::dom::toggle_class(&s, "cgi-shown", &s == sec);
    }
    FOCUS.with(|f| *f.borrow_mut() = Some(sec.id()));
    // The view may not scroll, so the sidebar wouldn't follow by itself.
    crate::outline::sync_overview();
}

/// Turns focus mode on or off. It starts with the section in view.
pub fn toggle_focus() {
    let Some(view) = crate::dom::by_id("view-overview") else {
        return;
    };
    let on = !view.class_list().contains("cgi-focus");
    crate::dom::toggle_class(&view, "cgi-focus", on);
    if !on {
        FOCUS.with(|f| *f.borrow_mut() = None);
        return;
    }
    let secs = focus_sections();
    let top = view.get_bounding_client_rect().top();
    // The first section that reaches below the top of the view.
    let cur = secs
        .iter()
        .find(|s| s.get_bounding_client_rect().bottom() > top + 80.0)
        .or(secs.first());
    if let Some(sec) = cur {
        show_only(sec);
        to_top(sec);
    }
}

/// Shows the section `delta` steps from the one shown, in focus mode.
pub fn step(delta: isize) {
    let secs = focus_sections();
    let Some(k) = secs
        .iter()
        .position(|s| s.class_list().contains("cgi-shown"))
    else {
        return;
    };
    let Some(sec) = k.checked_add_signed(delta).and_then(|k| secs.get(k)) else {
        return;
    };
    show_only(sec);
    to_top(sec);
}

/// In focus mode, shows the section that `el` is in, so that a jump to
/// `el` can find it.
pub fn focus_around(el: &Element) {
    let in_focus =
        crate::dom::by_id("view-overview").is_some_and(|v| v.class_list().contains("cgi-focus"));
    if let Some(sec) = crate::dom::closest(el, "section.cgi")
        && in_focus
        && !sec.class_list().contains("cgi-shown")
    {
        show_only(&sec);
    }
}

/// Shows the focused section again after the overview is drawn anew, or
/// the first if it is gone.
pub fn restore_focus() {
    let Some(id) = FOCUS.with(|f| f.borrow().clone()) else {
        return;
    };
    let secs = focus_sections();
    if let Some(sec) = secs.iter().find(|s| s.id() == id).or(secs.first()) {
        show_only(sec);
    }
}

/// Scrolls section `sec` to the top of the view.
fn to_top(sec: &Element) {
    let opts = web_sys::ScrollIntoViewOptions::new();
    opts.set_block(web_sys::ScrollLogicalPosition::Start);
    sec.scroll_into_view_with_scroll_into_view_options(&opts);
}

/// A graph section's heading: its roots, with links to the graph on the
/// canvas and in the call view, and back to its summary. When the
/// graphs are grouped by crate, the heading names the crate, since the
/// sections have no crate headings: in "one at a time" mode they are
/// shown alone.
fn graph_head(d: &Data, i: usize, gs: &Graphs, g: &Graph) -> String {
    let number = i + 1;
    let n = gs.graphs.len();
    let roots = crate::graphs::roots_html(
        d,
        g,
        |r| format!("<code>{}</code>", esc_name(&d.display_name_of(r))),
        |_| String::new(),
    );
    // Where the roots are: the summary under the heading names their
    // modules in its call tree, but a graph of one function has none.
    let home = gs.by_crate.then_some("");
    let place = match (g.rows.as_slice(), g.roots.first().and_then(|r| d.item(r))) {
        ([_], Some(it)) => crate::graphs::in_module(d, &it.info.module, home),
        (_, Some(it)) if gs.by_crate => {
            crate::graphs::in_module(d, crate::graphs::crate_of(&it.info.id), home)
        }
        _ => String::new(),
    };
    let more = crate::graphs::more_roots_html(d, g);
    let test = crate::graphs::test_label(d, g);
    let canvas = if crate::narrow() {
        String::new()
    } else {
        format!(
            r#"<a class="btn" data-cgraph="{i}"{} title="Open the graph's functions on the canvas">Canvas ▸</a>"#,
            crate::nav::href(&crate::nav::Route::Canvas(Some(
                crate::nav::OnCanvas::Items(g.rows.iter().map(|r| r.id.clone()).collect())
            ))),
        )
    };
    let calls = g.roots.first().map_or(String::new(), |r| {
        format!(
            r#"<a class="btn" data-calls-focus="{}"{} title="Show the graph's root in the call view">Calls ▸</a>"#,
            esc(r),
            crate::nav::href(&crate::nav::Route::Calls(Some(r.clone()))),
        )
    });
    // With one graph, the summary leaves the graph out (see
    // `graphs::overview_html`): no number, and nothing to go back to.
    let (number, summary) = if n == 1 {
        (String::new(), String::new())
    } else {
        (
            format!(
                r#"<span class="gnum" title="Graph {number} of {n}">{number}</span><span class="cgi-of">of {n}</span> "#
            ),
            format!(
                r#"<a class="btn" data-cgraph-summary="{i}" title="The graph's summary above">▴ Summary</a>"#
            ),
        )
    };
    format!(
        r#"<span class="cgi-title">{number}{test}{roots}{more}{place}</span><span class="grow"></span><span class="cgi-acts">{summary}{canvas}{calls}</span>"#
    )
}

/// "↳ called by `f`" for each function of graph `g` but its roots: the
/// function above it in the graph's call order, one level less deep.
fn callers_html<'a>(d: &Data, g: &'a Graph) -> HashMap<&'a str, String> {
    let link = |id: &str| {
        format!(
            r#"<a class="ref" data-id="{}"{}><code>{}</code></a>"#,
            esc(id),
            crate::nav::item_href(id),
            esc_name(&d.display_name_of(id))
        )
    };
    let mut out = HashMap::new();
    for (k, r) in g.rows.iter().enumerate() {
        let Some(parent) = g.rows[..k].iter().rev().find(|p| p.depth + 1 == r.depth) else {
            continue;
        };
        let via = r.via.as_deref().map_or(String::new(), |v| {
            format!(r#" <span class="dim">via</span> {}"#, link(v))
        });
        out.insert(
            r.id.as_str(),
            format!(
                r#"<div class="cg-caller">↳ called by {}{via}</div>"#,
                link(&parent.id)
            ),
        );
    }
    out
}

/// The items the band of graph `g` says it is reached from: its public
/// roots and the start of each way to its other roots.
fn reached_from(d: &Data, g: &Graph) -> HashSet<String> {
    g.roots
        .iter()
        .filter(|r| d.item(r).is_some_and(|it| d.in_public_api(it)))
        .cloned()
        .chain(
            crate::graphs::entries(d, g)
                .into_iter()
                .filter_map(|p| p.into_iter().next()),
        )
        .collect()
}

/// An item and what belongs to it, as one card. `callers`: the line on
/// top of an item's row that names its caller in the graph, if any (for
/// a trait's method that the graph calls, which follows the trait).
fn group_html(
    d: &Data,
    ids: &[String],
    callers: &HashMap<&str, String>,
    modules: Modules,
    reach_above: bool,
) -> String {
    let rows: Vec<String> = ids
        .iter()
        .enumerate()
        .map(|(k, id)| {
            let Some(it) = d.item(id) else {
                return String::new();
            };
            let caller = callers.get(it.info.id.as_str()).map_or("", String::as_str);
            let module = modules.prefix(d, it);
            let module = module.as_deref();
            let lead = format!("{caller}{}", trait_line_html(d, it, &ids[..k]));
            if k == 0 {
                // On top of the group's card.
                lead + &row_html(d, it, false, module, "")
            } else {
                // A member's: inside its own card, not between the cards.
                row_html(d, it, true, module, &lead)
            }
        })
        .collect();
    let mut class = if reach_above {
        "ientry reach-above".to_string()
    } else {
        "ientry".to_string()
    };
    // A new or removed impl or trait and its members that are new or
    // removed with it, which its approval covers (see
    // `review::open_members`), in one marked card.
    let mut html = String::new();
    let mut k = 0;
    while k < ids.len() {
        let whole = d
            .item(&ids[k])
            .filter(|it| matches!(it.info.kind, Kind::Impl | Kind::Trait))
            .filter(|it| matches!(it.status, Status::Added | Status::Removed));
        let end = whole.map_or(k + 1, |w| {
            k + 1
                + ids[k + 1..]
                    .iter()
                    .take_while(|m| {
                        d.item(m).is_some_and(|m| {
                            m.status == w.status
                                && m.info.parent.as_deref() == Some(w.info.id.as_str())
                        })
                    })
                    .count()
        });
        let part = rows[k..end].concat();
        match whole.filter(|_| end > k + 1) {
            // The whole group: marked as a whole.
            Some(w) if k == 0 && end == ids.len() => {
                class.push_str(&format!(" whole whole-{}", w.status.css()));
                html.push_str(&part);
            }
            Some(w) => html.push_str(&format!(
                r#"<div class="whole whole-{}">{part}</div>"#,
                w.status.css()
            )),
            None => html.push_str(&part),
        }
        k = end;
    }
    format!(r#"<div class="{class}">{html}</div>"#)
}

/// For a trait's method, or a method of a trait impl, that is not listed
/// after its trait, impl or type (`before`: what its group lists before
/// it): a line that names and links where it belongs, `in trait Write`
/// or `in impl Write for Vec<u8>`.
fn trait_line_html(d: &Data, it: &Item, before: &[String]) -> String {
    let Some(parent) = it.info.parent.as_deref().and_then(|p| d.item(p)) else {
        return String::new();
    };
    let listed = |id: &str| before.iter().any(|b| b == id);
    let html = match parent.info.kind {
        Kind::Trait if it.info.kind.is_member() => format!(
            r#"in trait <a class="ref" data-id="{}" data-kind="trait"{}><code>{}</code></a>"#,
            esc(&parent.info.id),
            crate::nav::item_href(&parent.info.id),
            esc_name(&d.display_name_of(&parent.info.id))
        ),
        Kind::Impl
            if parent.info.trait_ref.is_some()
                && !parent.info.self_ty.as_deref().is_some_and(listed) =>
        {
            format!(
                "in <code>{}</code>",
                crate::pages::impl_header_html(d, parent)
            )
        }
        _ => return String::new(),
    };
    if listed(&parent.info.id) {
        return String::new();
    }
    format!(r#"<div class="cg-caller">{html}</div>"#)
}

thread_local! {
    /// Renders the bodies of the rows that come near the view.
    static OBSERVER: RefCell<Option<IntersectionObserver>> = const { RefCell::new(None) };
    /// Keeps each call graph's heading height in its section's `--cgi-h`.
    static HEADINGS: RefCell<Option<ResizeObserver>> = const { RefCell::new(None) };
    /// The data the rows are rendered from.
    static DATA: RefCell<Option<Rc<Data>>> = const { RefCell::new(None) };
    /// The rows whose bodies were rendered: the next render of the
    /// overview renders them right away, so that the page has the same
    /// height and Back returns to the same place.
    static FILLED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Whether the overview showed the body of item `id`'s row before (see
/// `FILLED`).
pub fn was_filled(id: &str) -> bool {
    FILLED.with(|f| f.borrow().contains(id))
}

/// How far ahead of the view, above and below, row bodies are rendered.
const AHEAD: &str = "1500px 0px";

/// Renders the bodies of the overview's rows (signature, docs, diff) once
/// they come near the view, instead of all at once: on a PR with a
/// thousand changed items, rendering every body takes seconds and the
/// page holds hundreds of thousands of elements. Called after each render
/// of the overview, which replaces the rows.
pub fn observe(d: &Rc<Data>) {
    DATA.with(|x| *x.borrow_mut() = Some(d.clone()));
    let Some(root) = crate::dom::by_id("view-overview") else {
        return;
    };
    OBSERVER.with(|o| {
        let mut o = o.borrow_mut();
        if o.is_none() {
            let cb = Closure::<dyn FnMut(js_sys::Array, IntersectionObserver)>::new(
                |entries: js_sys::Array, obs: IntersectionObserver| {
                    for e in entries
                        .iter()
                        .filter_map(|e| e.dyn_into::<IntersectionObserverEntry>().ok())
                        .filter(|e| e.is_intersecting())
                    {
                        let el = e.target();
                        obs.unobserve(&el);
                        fill(&el);
                    }
                },
            );
            let init = web_sys::IntersectionObserverInit::new();
            init.set_root(Some(&root));
            init.set_root_margin(AHEAD);
            *o = IntersectionObserver::new_with_options(cb.as_ref().unchecked_ref(), &init).ok();
            cb.forget();
        }
        let Some(o) = o.as_ref() else { return };
        o.disconnect();
        for el in crate::dom::query_all_in(&root.clone().into(), ".lazy-body") {
            o.observe(&el);
        }
    });
    observe_headings(&root);
}

/// Keeps the height of each call graph's sticky heading in `--cgi-h` on
/// its section, so that the review buttons of the item being read stick
/// right below it instead of under it (see `.cgi .irow` in the CSS). The
/// heading is taller where its buttons wrap, as on a phone.
fn observe_headings(root: &Element) {
    HEADINGS.with(|o| {
        let mut o = o.borrow_mut();
        if o.is_none() {
            let cb = Closure::<dyn FnMut(js_sys::Array)>::new(|entries: js_sys::Array| {
                for e in entries
                    .iter()
                    .filter_map(|e| e.dyn_into::<ResizeObserverEntry>().ok())
                {
                    let h = e.target();
                    let (_, height) = crate::dom::offset_size(&h);
                    // A hidden heading has no height: keep the last one.
                    if let (true, Some(section)) = (height > 0.0, h.parent_element()) {
                        crate::dom::set_style(&section, "--cgi-h", &format!("{height}px"));
                    }
                }
            });
            *o = ResizeObserver::new(cb.as_ref().unchecked_ref()).ok();
            cb.forget();
        }
        let Some(o) = o.as_ref() else { return };
        o.disconnect();
        for el in crate::dom::query_all_in(&root.clone().into(), ".cgi > .cgi-h") {
            o.observe(&el);
        }
    });
}

/// Runs `f` with the data of the overview's rows, once it was rendered.
pub fn with_data<R>(f: impl FnOnce(&Data) -> R) -> Option<R> {
    DATA.with(|x| Some(f(x.borrow().as_ref()?)))
}

/// Renders the bodies of the rows in `el` (or of `el` itself) that are
/// still waiting, e.g. before the page scrolls to a row.
pub fn fill_in(el: &Element) {
    let mut waiting = crate::dom::query_all_in(&el.clone().into(), ".lazy-body");
    if el.class_list().contains("lazy-body") {
        waiting.push(el.clone());
    }
    // A closed item of a moved module has no height to get right.
    waiting.retain(|w| crate::dom::closest(w, ".mv-item:not([open])").is_none());
    for w in waiting {
        OBSERVER.with(|o| {
            if let Some(o) = o.borrow().as_ref() {
                o.unobserve(&w);
            }
        });
        fill(&w);
    }
}

fn fill(placeholder: &Element) {
    let Some(id) = crate::dom::data(placeholder, "lazy") else {
        return;
    };
    let html = DATA.with(|x| {
        let d = x.borrow();
        let d = d.as_ref()?;
        let it = d.item(&id)?;
        Some(crate::pages::row_body(d, it, &it.info.module))
    });
    FILLED.with(|f| f.borrow_mut().insert(id));
    let moved = crate::dom::closest(placeholder, ".mv-item");
    placeholder.set_outer_html(&html.unwrap_or_default());
    // An item of a moved module was opened to see its code.
    for src in moved
        .iter()
        .flat_map(|m| crate::dom::query_all_in(m, "details.src"))
    {
        let _ = src.set_attribute("open", "");
    }
}

fn row_html(d: &Data, it: &Item, member: bool, module: Option<&str>, lead: &str) -> String {
    if it.info.kind == Kind::Impl {
        return lead.to_string() + &crate::pages::impl_line(d, it, true);
    }
    crate::pages::overview_row(d, it, member, module, lead)
}

/// The module that all items of section `s` are in, if they share one and
/// it isn't the crate root, which titles leave out anyway.
fn shared_module<'a>(d: &'a Data, s: &Section) -> Option<&'a str> {
    let mut items = s.groups.iter().flatten().filter_map(|id| d.item(id));
    let first = items.next()?;
    let m = first.info.module.as_str();
    if d.item(m).is_some_and(|it| d.is_root(it)) {
        return None;
    }
    items
        .all(|it| it.info.module == m)
        .then(|| d.item(m).map(|it| it.info.id.as_str()))
        .flatten()
}

/// How the titles of a section's items show their modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modules<'a> {
    /// Not at all: a heading names the module.
    Hidden,
    /// Each with its path.
    Full,
    /// Relative to this module, which is named above the items: nothing
    /// for its own items (see [`path_near`]).
    Near(&'a str),
}

impl Modules<'_> {
    /// What the title of `it` has before the name, without the last `::`.
    fn prefix(self, d: &Data, it: &Item) -> Option<String> {
        let m = it.info.module.as_str();
        match self {
            _ if it.info.kind == Kind::Mod => None,
            Modules::Hidden => None,
            Modules::Full => {
                let root = d.item(m).is_some_and(|m| d.is_root(m));
                (!root).then(|| d.short_path(m).to_string())
            }
            Modules::Near(base) => path_near(m, base),
        }
    }
}

/// Module `m`'s path for the title of an item near module `base`, written
/// as in the graph's call tree above (see `graphs::elsewhere`): `None` for
/// `base` itself, the path within the crate ("`parser::env`") or, where that
/// has fewer segments, relative to `base` ("`super::env`"), and the path
/// with its crate for a module of another crate. The crate root is "`crate`",
/// since a bare name stands for an item of `base`.
fn path_near(m: &str, base: &str) -> Option<String> {
    use crate::graphs::{crate_of, relative_path};
    let k = crate_of(m);
    if m == base {
        return None;
    }
    if k != crate_of(base) {
        return Some(m.to_string());
    }
    let Some(path) = m.strip_prefix(k).and_then(|r| r.strip_prefix("::")) else {
        return Some("crate".to_string());
    };
    let relative = relative_path(m, base).filter(|r| segments(r) < segments(path));
    Some(relative.unwrap_or_else(|| path.to_string()))
}

fn segments(path: &str) -> usize {
    path.split("::").count()
}

/// The module to show the paths of section `s`'s items relative to: of
/// the modules that hold more than half of the items (also in their
/// submodules), the one that leaves the least to show. An item far away
/// from the others thus gets a longer path without making theirs longer.
/// `None` if the full paths have no more segments in total.
fn base_module<'a>(d: &'a Data, s: &'a Section) -> Option<&'a str> {
    let modules: Vec<&str> = s
        .groups
        .iter()
        .flatten()
        .filter_map(|id| d.item(id))
        // The others' titles show no module.
        .filter(|it| !matches!(it.info.kind, Kind::Mod | Kind::Impl))
        .map(|it| it.info.module.as_str())
        .collect();
    let root = |m: &str| !m.contains("::");
    // Each module with those it is in, but no crate roots.
    let mut candidates: Vec<&str> = modules
        .iter()
        .flat_map(|m| std::iter::successors(Some(*m), |m| Some(m.rsplit_once("::")?.0)))
        .filter(|m| !root(m))
        .collect();
    candidates.sort();
    candidates.dedup();
    let within = |m: &str, base: &str| {
        m.strip_prefix(base)
            .is_some_and(|r| r.is_empty() || r.starts_with("::"))
    };
    let full: usize = modules
        .iter()
        .filter(|m| !root(m))
        .map(|m| segments(d.short_path(m)))
        .sum();
    candidates
        .into_iter()
        .filter(|base| modules.iter().filter(|m| within(m, base)).count() * 2 > modules.len())
        .map(|base| {
            let left = modules.iter().filter_map(|m| path_near(m, base));
            let left: usize = left.map(|p| segments(&p)).sum();
            (left + segments(d.short_path(base)), base)
        })
        .min()
        .filter(|(shown, _)| *shown < full)
        .map(|(_, base)| base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Call, ItemInfo, Meta, Output, Status};

    fn item(id: &str, kind: Kind, status: Status, calls: &[&str]) -> (String, Item) {
        let info = ItemInfo {
            id: id.into(),
            kind,
            name: id.rsplit("::").next().unwrap().into(),
            module: "c".into(),
            calls: calls.iter().map(|t| Call { to: t.to_string() }).collect(),
            ..Default::default()
        };
        (
            id.into(),
            Item {
                info,
                status,
                ..Default::default()
            },
        )
    }

    fn data(items: Vec<(String, Item)>) -> Data {
        Data::new(Output {
            meta: Meta::default(),
            crates: vec!["c".into()],
            items: items.into_iter().collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn listed(secs: &[Section]) -> Vec<(Part, Vec<Vec<&str>>)> {
        secs.iter()
            .map(|s| {
                let groups = s
                    .groups
                    .iter()
                    .map(|g| g.iter().map(String::as_str).collect())
                    .collect();
                (s.part, groups)
            })
            .collect()
    }

    #[test]
    fn every_change_is_listed_once_by_graph() {
        use Status::*;
        let mut test = item("c::tests::t", Kind::Fn, Added, &["c::run"]);
        test.1.info.test = true;
        let mut lone = item("c::tests::lone", Kind::Fn, Added, &[]);
        lone.1.info.test = true;
        // A trait impl of a type that no graph uses, with a changed method.
        let mut imp = item("c::impl-Display-Tok", Kind::Impl, Added, &[]);
        imp.1.info.self_ty = Some("c::Tok".into());
        imp.1.info.children = vec!["c::impl-Display-Tok::fmt".into()];
        let mut fmt = item("c::impl-Display-Tok::fmt", Kind::Method, Added, &[]);
        fmt.1.info.parent = Some("c::impl-Display-Tok".into());
        fmt.1.info.self_ty = Some("c::Tok".into());
        // Uses a type that the second graph uses too.
        let mut run = item("c::run", Kind::Fn, Changed, &["c::step"]);
        run.1.info.uses.insert(model::Use {
            to: "c::Ty".into(),
            ctx: model::UseCtx::Body,
        });
        let mut other = item("c::other", Kind::Fn, Changed, &[]);
        other.1.info.uses = run.1.info.uses.clone();
        let d = data(vec![
            run,
            item("c::step", Kind::Fn, Added, &[]),
            other,
            item("c::Ty", Kind::Struct, Changed, &[]),
            item("c::Tok", Kind::Struct, Unchanged, &[]),
            imp,
            fmt,
            item("c::gone", Kind::Fn, Removed, &[]),
            test,
            lone,
        ]);
        let gs = crate::graphs::graphs(&d);
        let secs = sections(&d, &gs);
        assert_eq!(
            listed(&secs),
            vec![
                (
                    Part::Graph(0),
                    vec![vec!["c::run"], vec!["c::step"], vec!["c::tests::t"]]
                ),
                // `fmt` is a graph of its own (nothing calls it), and the
                // impl goes with it, before it, since its type isn't
                // listed.
                (
                    Part::Graph(1),
                    vec![vec!["c::impl-Display-Tok", "c::impl-Display-Tok::fmt"]]
                ),
                (Part::Graph(2), vec![vec!["c::other"]]),
                // `Ty` is used by two graphs: shown once, after them.
                (Part::Shared, vec![vec!["c::Ty"]]),
                (Part::Removed, vec![vec!["c::gone"]]),
                // Tests that reach no graph come last.
                (Part::Tests, vec![vec!["c::tests::lone"]]),
            ]
        );
        let units = d
            .items()
            .filter(|it| crate::review::is_unit_item(it))
            .count();
        let placed: usize = secs.iter().flat_map(|s| &s.groups).map(Vec::len).sum();
        assert_eq!(placed, units);
    }

    /// A graph's own types and constants come before its functions, and
    /// its tests after them.
    #[test]
    fn graph_types_come_first() {
        use Status::*;
        let mut test = item("c::tests::t", Kind::Fn, Added, &["c::run"]);
        test.1.info.test = true;
        let mut run = item("c::run", Kind::Fn, Changed, &["c::step"]);
        for to in ["c::Ty", "c::MAX"] {
            run.1.info.uses.insert(model::Use {
                to: to.into(),
                ctx: model::UseCtx::Body,
            });
        }
        let d = data(vec![
            run,
            item("c::step", Kind::Fn, Added, &[]),
            item("c::Ty", Kind::Struct, Changed, &[]),
            item("c::MAX", Kind::Const, Added, &[]),
            test,
        ]);
        let gs = crate::graphs::graphs(&d);
        let secs = sections(&d, &gs);
        let (part, groups) = &listed(&secs)[0];
        assert_eq!(*part, Part::Graph(0));
        assert_eq!(&groups[2..], [["c::run"], ["c::step"], ["c::tests::t"]]);
        let mut types: Vec<&str> = groups[..2].iter().map(|g| g[0]).collect();
        types.sort();
        assert_eq!(types, ["c::MAX", "c::Ty"]);
        let kinds: Vec<Group> = secs[0]
            .groups
            .iter()
            .map(|g| group_kind(&d, &gs.graphs[0], g))
            .collect();
        use Group::*;
        assert_eq!(kinds, [Types, Types, Functions, Functions, Tests]);
    }

    /// Most items share a module: it is named once, and one far away
    /// doesn't make the others' paths long again.
    #[test]
    fn paths_are_relative_to_the_module_of_most_items() {
        let at = |ids: &[&str]| {
            let items = ids.iter().map(|id| {
                let mut it = item(id, Kind::Fn, Status::Added, &[]);
                it.1.info.module = id.rsplit_once("::").unwrap().0.into();
                it
            });
            let d = data(items.collect());
            let s = Section {
                part: Part::Other,
                groups: ids.iter().map(|id| vec![id.to_string()]).collect(),
            };
            let base = base_module(&d, &s).map(str::to_string);
            let modules = base.as_deref().map_or(Modules::Full, Modules::Near);
            let prefixes: Vec<String> = ids
                .iter()
                .map(|id| modules.prefix(&d, d.item(id).unwrap()).unwrap_or_default())
                .collect();
            (base, prefixes)
        };
        let (base, prefixes) = at(&[
            "c::store::disk::cache::load",
            "c::store::disk::cache::save",
            "c::store::disk::cache::lru::evict",
            "c::store::disk::index::find",
            "c::cli::args::parse",
            "c::main",
            "c::store::disk::cache::clear",
            "c::store::disk::cache::open",
            "other::disk::open",
        ]);
        assert_eq!(base.as_deref(), Some("c::store::disk::cache"));
        assert_eq!(
            prefixes,
            [
                "",
                "",
                "self::lru",
                "super::index",
                "cli::args",
                "crate",
                "",
                "",
                "other::disk"
            ]
        );
        // No module holds most of them, but one is around most.
        let (base, prefixes) = at(&["c::a::b::d::x::f", "c::a::b::d::y::g", "c::a::b::d::z::h"]);
        assert_eq!(base.as_deref(), Some("c::a::b::d"));
        assert_eq!(prefixes, ["self::x", "self::y", "self::z"]);
        // Not `super::span`, which is no shorter.
        let (_, prefixes) = at(&[
            "c::parsing::expr::f",
            "c::parsing::expr::g",
            "c::parsing::span::h",
        ]);
        assert_eq!(prefixes, ["", "", "parsing::span"]);
        // Nothing to gain: one item, or no module in common.
        assert_eq!(at(&["c::a::b::f"]).0, None);
        let (base, prefixes) = at(&["c::a::f", "c::b::g", "c::h"]);
        assert_eq!(base, None);
        assert_eq!(prefixes, ["a", "b", "c"]);
    }

    #[test]
    fn impls_follow_their_listed_type() {
        use Status::*;
        let mut imp = item("c::impl-Tok", Kind::Impl, Changed, &[]);
        imp.1.info.self_ty = Some("c::Tok".into());
        let d = data(vec![item("c::Tok", Kind::Struct, Added, &[]), imp]);
        let gs = crate::graphs::graphs(&d);
        assert_eq!(
            listed(&sections(&d, &gs)),
            vec![(Part::Types, vec![vec!["c::Tok", "c::impl-Tok"]])]
        );
    }

    /// A new trait's method, whether a graph calls it or not, is listed
    /// right after the trait; the trait moves up to where the graph calls
    /// the method. A method of an unchanged trait stays where the graph
    /// lists it, and links to its trait.
    #[test]
    fn trait_methods_follow_their_trait() {
        use Status::*;
        let member = |id: &str, tr: &str, status| {
            let mut m = item(id, Kind::TraitMethod, status, &[]);
            m.1.info.parent = Some(tr.into());
            m
        };
        let mut tr = item("c::Write", Kind::Trait, Added, &[]);
        tr.1.info.line = 10;
        let mut send = member("c::Write::send", "c::Write", Added);
        send.1.info.line = 11;
        let mut flush = member("c::Write::flush", "c::Write", Added);
        flush.1.info.line = 12;
        let mut old = member("c::Read::read", "c::Read", Changed);
        old.1.info.line = 30;
        let d = data(vec![
            item(
                "c::run",
                Kind::Fn,
                Changed,
                &["c::Write::send", "c::Read::read"],
            ),
            tr,
            send,
            flush,
            item("c::Read", Kind::Trait, Unchanged, &[]),
            old,
        ]);
        let gs = crate::graphs::graphs(&d);
        let secs = sections(&d, &gs);
        assert_eq!(
            listed(&secs),
            vec![(
                Part::Graph(0),
                vec![
                    vec!["c::run"],
                    vec!["c::Read::read"],
                    vec!["c::Write", "c::Write::send", "c::Write::flush"],
                ]
            )]
        );
        let html = |id: &str, before: &[&str]| {
            let before: Vec<String> = before.iter().map(|b| b.to_string()).collect();
            trait_line_html(&d, d.item(id).unwrap(), &before)
        };
        assert_eq!(html("c::Write::send", &["c::Write"]), "");
        let line = html("c::Read::read", &[]);
        assert!(
            line.contains(r#"in trait <a class="ref" data-id="c::Read""#),
            "{line}"
        );
    }
}
