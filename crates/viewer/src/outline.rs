//! The sidebar of the canvas and the call view: an outline of the changed
//! call graphs that the cards on the canvas (or the call view's focused
//! item) belong to, with each function's review state, so that the
//! reader sees where they are in a graph and what is left in it. A click
//! on a row shows the item's card, or opens it next to its caller.
//!
//! Also whether the sidebar is collapsed, which is remembered per view.

use crate::code::{esc, esc_name};
use crate::graphs::{self, Graph, Graphs, Row};
use crate::review::{self, Mark, Verdict};
use crate::{App, View, dom};
use model::Status;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use web_sys::Element;

thread_local! {
    /// The PR's call graphs: they depend only on the analysis, and the
    /// outline is drawn again after every change to the canvas.
    static GRAPHS: RefCell<Option<Rc<Graphs>>> = const { RefCell::new(None) };
    /// The views whose sidebar the reader collapsed.
    static CLOSED: RefCell<Option<BTreeSet<String>>> = const { RefCell::new(None) };
}

fn all_graphs(app: &App) -> Rc<Graphs> {
    GRAPHS.with(|g| {
        g.borrow_mut()
            .get_or_insert_with(|| Rc::new(graphs::graphs(&app.d)))
            .clone()
    })
}

/// Whether the view shows the outline instead of the modules and files:
/// the canvas and the call view, when the PR has a changed call graph.
pub fn shown(app: &App) -> bool {
    matches!(app.s.view, View::Canvas | View::Calls) && !all_graphs(app).graphs.is_empty()
}

/// The items the view shows: the canvas's cards (every tab), or the
/// call view's focused item.
fn present(app: &App) -> Vec<String> {
    match app.s.view {
        View::Calls => app.s.calls.focus.iter().cloned().collect(),
        _ => crate::canvas::items_on_canvas(app),
    }
}

fn in_graph(g: &Graph, id: &str) -> bool {
    g.rows.iter().any(|r| r.id == id)
        || g.types.iter().any(|t| t == id)
        || g.tests.iter().any(|t| t == id)
        || g.helpers.iter().any(|t| t == id)
}

/// The review state of a changed item, in review mode: ✓, ✗ or ✎ for
/// its verdict, ↻ for a mark its diff has changed since.
fn state_html(id: &str) -> &'static str {
    if !review::is_on() {
        return "";
    }
    match review::mark(id) {
        Some(Mark::Done) => match review::note(id).verdict {
            Verdict::Approve => r#"<span class="rv-all" title="Approved">✓</span>"#,
            Verdict::Changes => r#"<span class="ol-chg" title="Changes requested">✗</span>"#,
            Verdict::Comment => r#"<span class="ol-cmt" title="Commented">✎</span>"#,
        },
        Some(Mark::Stale) => r#"<span class="ol-stale" title="Changed since your review">↻</span>"#,
        Some(Mark::Open) | None => "",
    }
}

/// The ids of a graph that can be reviewed, for its "n left" count.
fn reviewable(g: &Graph) -> impl Iterator<Item = &str> {
    g.rows
        .iter()
        .map(|r| r.id.as_str())
        .chain(g.types.iter().map(String::as_str))
}

/// "3 left" or ✓ for a graph, in review mode.
fn left_html(g: &Graph) -> String {
    left_html_of(reviewable(g))
}

/// "3 left" or ✓ for some items, in review mode.
fn left_html_of<'a>(ids: impl Iterator<Item = &'a str>) -> String {
    if !review::is_on() {
        return String::new();
    }
    let ids: Vec<&str> = ids.collect();
    match review::open_count(ids.iter().copied()) {
        0 => r#"<span class="rv-all" title="All reviewed">✓</span>"#.to_string(),
        n => format!(
            r#"<span title="{n} of {} not reviewed yet">{n} left</span>"#,
            ids.len()
        ),
    }
}

/// A graph's root in the outline's heading of the graph. The trait of a trait impl's method is
/// dimmed after it and kept on one line, so that a long name wraps
/// between the two rather than inside the trait's name.
fn name_html(app: &App, id: &str) -> String {
    let d = &app.d;
    let Some(it) = d.item(id) else {
        return esc_name(id);
    };
    match d.impl_member_name(it) {
        Some((name, Some(tr))) => format!(
            r#"{} <span class="dim ol-tr">({})</span>"#,
            esc_name(&name),
            esc(&tr)
        ),
        _ => esc_name(&d.display_name(it)),
    }
}

/// An item's name in a row of a graph's tree, in parts as in the
/// overview's graphs: a method's `Type::` in the type color and its
/// trait muted, so that the method's own name stands out.
fn row_name_html(app: &App, id: &str) -> String {
    match app.d.item(id) {
        Some(it) => crate::canvas::name_parts_html(&app.d.display_name(it)),
        None => esc_name(id),
    }
}

/// A graph's name: its first root, and how many others it has, "+2",
/// named in that count's tooltip. The graph's tree lists them all below.
fn graph_name(app: &App, g: &Graph) -> String {
    let Some((first, rest)) = g.roots.split_first() else {
        return String::new();
    };
    let mut name = name_html(app, first);
    if !rest.is_empty() {
        let names: Vec<String> = rest.iter().map(|r| app.d.display_name_of(r)).collect();
        name.push_str(&format!(
            r#" <span class="dim more-roots" title="Also its roots: {}">+{}</span>"#,
            esc(&names.join(", ")),
            rest.len()
        ));
    }
    name
}

/// For a graph with a single root: the root, the rows below it, and the
/// rows of the trait impl methods that joined the graph (see
/// [`graphs`]), which follow the root's rows at its depth. None for a
/// graph with several roots.
fn split_root(g: &Graph) -> Option<(&str, &[Row], &[Row])> {
    let (first, rest) = g.rows.split_first()?;
    if g.roots.len() != 1 || first.depth != 0 || first.id != g.roots[0] {
        return None;
    }
    let end = rest.iter().position(|r| r.depth == 0).unwrap_or(rest.len());
    let (below, joined) = rest.split_at(end);
    joined
        .iter()
        .all(|r| r.depth > 0 || r.impl_of.is_some())
        .then_some((first.id.as_str(), below, joined))
}

/// `rows` without the methods listed for one of the types `own` (see
/// [`Row::impl_of`]), which the overview lists with their type. The
/// functions those methods call stay, one level less deep for each
/// method left out above them.
fn without_typed(rows: &[Row], own: &[&String]) -> Vec<Row> {
    let mut out = Vec::new();
    // The depths of the left-out methods above the current row.
    let mut cut: Vec<usize> = Vec::new();
    for r in rows {
        while cut.last().is_some_and(|&c| r.depth <= c) {
            cut.pop();
        }
        if r.impl_of.as_ref().is_some_and(|t| own.contains(&t)) {
            cut.push(r.depth);
            continue;
        }
        out.push(Row {
            depth: r.depth - cut.len(),
            ..r.clone()
        });
    }
    out
}

/// The package and target headings before the `i`th graph, when the
/// graphs are grouped (`prev`: the graph listed before it); see
/// [`graphs::heads`].
fn crate_head(app: &App, gs: &Graphs, i: usize, prev: Option<usize>) -> String {
    let d = &app.d;
    let (package, target) = graphs::heads(d, gs, i, prev);
    let Some(h) = gs.home(i) else {
        return String::new();
    };
    let mut out = String::new();
    if package {
        out.push_str(&format!(
            r#"<div class="ol-crate" title="{}">{}</div>"#,
            esc(&d.target(h).manifest),
            graphs::box_title_html(d, gs, h)
        ));
    }
    if target {
        out.push_str(&format!(
            r#"<div class="ol-crate ol-tgt" title="{}">{}</div>"#,
            esc(&d.item(h).map_or(String::new(), |it| it.info.file.clone())),
            graphs::crate_html(d, h)
        ));
    }
    out
}

/// One item's row. `from` is the card a new card opens next to.
fn row_html(app: &App, id: &str, depth: usize, from: Option<&str>, on: &[String]) -> String {
    let d = &app.d;
    let Some(it) = d.item(id) else {
        return String::new();
    };
    let canvas = app.s.view == View::Canvas;
    let off = canvas && !on.iter().any(|o| o == id);
    let sel = match app.s.view {
        View::Calls => app.s.calls.focus.as_deref() == Some(id),
        _ => matches!(&app.s.canvas_focus, Some(crate::nav::OnCanvas::Item(f)) if f == id),
    };
    let hint = match (app.s.view, off) {
        (View::Calls, _) => "focus it",
        (_, true) => "open it on the canvas",
        (_, false) => "show its card",
    };
    // Everything in a graph is changed, so only new and removed items are
    // marked, like in the overview's graphs; other cards can also be
    // unchanged.
    let tag = match it.status {
        Status::Added => r#"<span class="st st-added badge">new</span>"#,
        Status::Removed => r#"<span class="st st-removed badge">removed</span>"#,
        Status::Unchanged if !d.touched(it) => r#"<span class="ol-unch">unchanged</span>"#,
        _ => "",
    };
    format!(
        r#"<li style="--depth:{}"><div class="tree-row ol-row{}{}" data-ol="{}"{} title="{} · click to {hint}"><span class="ol-nm" data-kind="{}">{}</span>{tag}<span class="cnt">{}</span></div></li>"#,
        depth.min(5),
        if off { " off" } else { "" },
        if sel { " sel" } else { "" },
        esc(id),
        from.map_or(String::new(), |f| format!(r#" data-ol-from="{}""#, esc(f))),
        esc(id),
        it.info.kind.css(),
        row_name_html(app, id),
        state_html(id),
    )
}

/// A graph as a call tree, its types and constants after its functions.
fn tree_html(app: &App, g: &Graph, on: &[String]) -> String {
    // The caller of each row: the last row above it one call less deep.
    let mut path: Vec<&str> = Vec::new();
    let mut rows = String::new();
    for r in &g.rows {
        path.truncate(r.depth);
        let from = path.last().copied();
        rows.push_str(&row_html(app, &r.id, r.depth, from, on));
        path.push(&r.id);
    }
    let types: String = g
        .types
        .iter()
        .map(|t| row_html(app, t, 0, None, on))
        .collect();
    let types = if types.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="ol-sub">Types and constants</div><ul class="tree ol">{types}</ul>"#)
    };
    format!(
        r#"<div class="ol-g-h" title="{}"><span class="ol-g-nm">{}</span><span class="cnt">{}</span></div><ul class="tree ol">{rows}</ul>{types}"#,
        match g.rows.len() {
            1 => "1 function".to_string(),
            n => format!("{n} functions"),
        },
        graph_name(app, g),
        left_html(g),
    )
}

/// The sidebar's content.
pub fn html(app: &App) -> String {
    let gs = all_graphs(app);
    let on = present(app);
    type Listed<'a> = Vec<(usize, &'a Graph)>;
    let (current, other): (Listed, Listed) = gs
        .graphs
        .iter()
        .enumerate()
        .partition(|(_, g)| on.iter().any(|id| in_graph(g, id)));
    let mut out = String::new();
    if !current.is_empty() {
        out.push_str(&format!(
            r#"<div class="side-h">{}</div>"#,
            match (app.s.view, current.len()) {
                (View::Calls, _) => "Call graph",
                (_, 1) => "Call graph on the canvas",
                _ => "Call graphs on the canvas",
            }
        ));
        let mut prev = None;
        for (i, g) in &current {
            out.push_str(&crate_head(app, &gs, *i, prev));
            out.push_str(&tree_html(app, g, &on));
            prev = Some(*i);
        }
    }
    // Cards outside those graphs: unchanged callees, types, tests.
    if app.s.view == View::Canvas {
        let rest: String = on
            .iter()
            .filter(|id| !current.iter().any(|(_, g)| in_graph(g, id)))
            .map(|id| row_html(app, id, 0, None, &on))
            .collect();
        if !rest.is_empty() {
            out.push_str(&format!(
                r#"<div class="side-h">Other cards</div><ul class="tree ol">{rest}</ul>"#
            ));
        }
    }
    if !other.is_empty() {
        // One list per crate, under its heading.
        let mut lists = String::new();
        for (k, (i, g)) in other.iter().enumerate() {
            let head = crate_head(app, &gs, *i, k.checked_sub(1).map(|p| other[p].0));
            if k == 0 || !head.is_empty() {
                if k > 0 {
                    lists.push_str("</ul>");
                }
                lists.push_str(&head);
                lists.push_str(r#"<ul class="tree ol">"#);
            }
            lists.push_str(&format!(
                r#"<li><div class="tree-row ol-graph" data-ol-graph="{i}" title="{}"><span class="ol-g-nm">{}</span><span class="cnt">{}</span></div></li>"#,
                if app.s.view == View::Canvas {
                    "Open the graph's functions on the canvas"
                } else {
                    "Focus the graph's root"
                },
                graph_name(app, g),
                match left_html(g) {
                    s if s.is_empty() => g.rows.len().to_string(),
                    s => s,
                }
            ));
        }
        out.push_str(&format!(
            r#"<div class="side-h">{} <span class="side-h-n">{}</span></div>{lists}</ul>"#,
            if current.is_empty() {
                "Changed call graphs"
            } else {
                "Other call graphs"
            },
            other.len()
        ));
    }
    let legend = match app.s.view {
        View::Canvas => {
            "Functions in call order, callees indented. Names in gray italics have no card yet: a click opens one next to its caller, any other name shows its card. The sidebar lists modules and files on the Overview and module pages."
        }
        _ => {
            "Functions in call order, callees indented. A click focuses one. The sidebar lists modules and files on the Overview and module pages."
        }
    };
    out.push_str(&format!(
        r#"<details class="side-legend"{}><summary>How to use this list</summary><div>{legend}</div></details>"#,
        if app.s.side_legend { " open" } else { "" }
    ));
    out
}

/// The overview's call graphs, at the top of its sidebar: one row per
/// graph, and the call tree of the graph in view (see [`sync_overview`]).
/// A click on a name scrolls to its card. Empty without a graph.
pub fn overview_html(app: &App) -> String {
    let gs = all_graphs(app);
    if gs.graphs.is_empty() {
        return String::new();
    }
    let d = &app.d;
    // Only new and removed items are marked: everything else in a graph
    // is changed.
    let tag = |id: &str| match d.item(id).map(|it| it.status) {
        Some(Status::Added) => r#"<span class="st st-added badge">new</span>"#,
        Some(Status::Removed) => r#"<span class="st st-removed badge">removed</span>"#,
        _ => "",
    };
    let row = |id: &str, depth: usize| {
        let Some(it) = d.item(id) else {
            return String::new();
        };
        format!(
            r#"<li style="--depth:{}"><a class="tree-row ol-row" data-ol-row="{}"{} title="{}"><span class="ol-nm" data-kind="{}">{}</span>{}<span class="cnt">{}</span></a></li>"#,
            depth.min(5),
            esc(id),
            crate::nav::row_href(id),
            esc(id),
            it.info.kind.css(),
            row_name_html(app, id),
            tag(id),
            state_html(id),
        )
    };
    let n = gs.graphs.len();
    let graphs: String = gs
        .graphs
        .iter()
        .enumerate()
        .map(|(i, g)| {
            // A graph with a single root is named after it, so its header
            // stands for the root's row rather than repeating it, and the
            // root's callees follow one level less deep.
            // Trait impl methods that joined the graph get a heading of
            // their own: the graph doesn't call them.
            let list = |rows: &[Row], up: usize| -> String {
                let rows: String = rows
                    .iter()
                    .map(|r| row(&r.id, r.depth.saturating_sub(up)))
                    .collect();
                if rows.is_empty() {
                    String::new()
                } else {
                    format!(r#"<ul class="tree ol">{rows}</ul>"#)
                }
            };
            // The methods listed for one of its own types go with that
            // type, as on the page; the rest of the graph keeps its order.
            let own: Vec<&String> = g.own_types().collect();
            let split = split_root(g);
            let root = split.map(|(r, _, _)| r);
            let rows = match split {
                Some((_, below, joined)) => {
                    let joined = without_typed(joined, &own);
                    let heading = if joined.iter().any(|r| r.impl_of.is_some()) {
                        r#"<div class="ol-sub" title="Listed because the graph uses their type or trait, not because it calls them">Trait impls of its types</div>"#
                    } else {
                        r#"<div class="ol-sub" title="Called by methods listed with the graph's types">Called by methods of its types</div>"#
                    };
                    let joined = list(&joined, 0);
                    list(&without_typed(below, &own), 1)
                        + &if joined.is_empty() {
                            String::new()
                        } else {
                            format!("{heading}{joined}")
                        }
                }
                None => list(&without_typed(&g.rows, &own), 0),
            };
            // Its types and constants first, as its diffs list them, each
            // with the methods listed for it, and then its calls under a
            // heading of their own.
            let types: String = own
                .iter()
                .map(|t| {
                    let methods: String = g
                        .rows
                        .iter()
                        .filter(|r| r.impl_of.as_ref() == Some(*t))
                        .map(|r| row(&r.id, 1))
                        .collect();
                    row(t, 0) + &methods
                })
                .collect();
            let types = if types.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="ol-sub">Types and constants</div><ul class="tree ol">{types}</ul>"#)
            };
            let rows = if types.is_empty() || rows.is_empty() {
                rows
            } else {
                format!(r#"<div class="ol-sub">Calls</div>{rows}"#)
            };
            crate_head(app, &gs, i, i.checked_sub(1)) + &format!(
                r#"<div class="ol-og" data-ol-g="{i}"><a class="tree-row ol-graph"{} data-goto-cgi="{i}" title="Graph {} of {n}: go to its diffs"><span class="ol-num">{}</span><span class="ol-g-nm">{}</span>{}<span class="cnt">{}</span></a><div class="ol-og-tree">{types}{rows}</div></div>"#,
                root.map_or(String::new(), |r| format!(r#" data-ol-root="{}""#, esc(r))),
                i + 1,
                i + 1,
                graph_name(app, g),
                root.map_or("", tag),
                // Its shared types are counted with the shared group.
                match left_html_of(
                    g.rows
                        .iter()
                        .map(|r| r.id.as_str())
                        .chain(g.own_types().map(String::as_str))
                ) {
                    s if s.is_empty() => g.rows.len().to_string(),
                    s => s,
                }
            )
        })
        .collect();
    // The types and constants that several graphs use, once, as on the
    // page.
    let shared = if gs.shared.is_empty() {
        String::new()
    } else {
        let rows: String = gs.shared.iter().map(|t| row(t, 0)).collect();
        let left = left_html_of(gs.shared.iter().map(String::as_str));
        format!(
            r#"<div class="ol-og ol-shared" data-ol-g="shared"><a class="tree-row ol-graph" data-goto-cgi="shared" title="Types and constants that several graphs use: go to their diffs"><span class="ol-g-nm">Used by several graphs</span><span class="cnt">{}</span></a><div class="ol-og-tree"><ul class="tree ol">{rows}</ul></div></div>"#,
            match left {
                s if s.is_empty() => gs.shared.len().to_string(),
                s => s,
            }
        )
    };
    format!(
        r#"<div class="side-h">Call graphs <span class="side-h-n">{n}</span></div><div id="ol-overview">{graphs}{shared}</div>"#
    )
}

thread_local! {
    /// The item and graph that [`sync_overview`] last marked.
    static IN_VIEW: RefCell<(Option<String>, Option<String>)> = const { RefCell::new((None, None)) };
}

/// Marks the item card at the top of the overview, and the graph it
/// belongs to, in the sidebar's call graphs: the graph's tree unfolds
/// and the item's row is selected. Called when the overview scrolls.
pub fn sync_overview() {
    let (Some(view), Some(side)) = (dom::by_id("view-overview"), dom::by_id("ol-overview")) else {
        return;
    };
    let top = view.get_bounding_client_rect().top() + 80.0;
    // The first card that reaches below the top of the view.
    let rows = dom::query_all_in(&view.clone().into(), ".cgi .ientry > .irow[data-id]");
    let row = rows
        .iter()
        .find(|r| r.get_bounding_client_rect().bottom() > top);
    let id = row.and_then(|r| dom::data(r, "id"));
    let graph = row
        .and_then(|r| dom::closest(r, ".cgi"))
        .and_then(|s| s.id().strip_prefix("cgitems-").map(str::to_string))
        .filter(|g| g == "shared" || g.parse::<usize>().is_ok());
    let changed = IN_VIEW.with(|v| {
        let mut v = v.borrow_mut();
        let new = (id.clone(), graph.clone());
        let changed = *v != new;
        *v = new;
        changed
    });
    if !changed {
        return;
    }
    let side: web_sys::Element = side;
    for g in dom::query_all_in(&side.clone().into(), "[data-ol-g]") {
        dom::toggle_class(&g, "cur", dom::data(&g, "ol-g") == graph);
    }
    for r in dom::query_all_in(&side.clone().into(), "[data-ol-row]") {
        dom::toggle_class(&r, "sel", dom::data(&r, "ol-row") == id);
    }
    // A graph's header that stands for its root.
    for r in dom::query_all_in(&side.into(), "[data-ol-root]") {
        dom::toggle_class(&r, "sel", dom::data(&r, "ol-root") == id);
    }
}

/// Forgets what [`sync_overview`] marked, after the sidebar is drawn
/// again.
pub fn reset_overview() {
    IN_VIEW.with(|v| *v.borrow_mut() = (None, None));
}

/// A click in the outline. Returns whether it was one.
pub fn on_click(app: &mut App, el: &Element) -> bool {
    if let Some(r) = dom::closest(el, "[data-ol]") {
        let id = dom::data(&r, "ol").unwrap_or_default();
        if app.s.view == View::Calls {
            crate::calls::focus(app, &id);
        } else {
            let on = crate::canvas::items_on_canvas(app);
            // Next to its caller in the graph, else next to any caller
            // that has a card.
            let from = dom::data(&r, "ol-from")
                .filter(|f| on.contains(f))
                .or_else(|| {
                    app.d
                        .callers
                        .get(&id)
                        .and_then(|cs| cs.iter().find(|c| on.contains(c)).cloned())
                });
            crate::canvas::open(app, &id, from.as_deref(), true);
        }
        return true;
    }
    if let Some(r) = dom::closest(el, "[data-ol-graph]") {
        let i = dom::data(&r, "ol-graph")
            .and_then(|i| i.parse().ok())
            .unwrap_or(0);
        let ids = graphs::graph_items(&app.d, i);
        if app.s.view == View::Calls || crate::narrow() {
            if let Some(root) = ids.first() {
                crate::calls::focus(app, root);
            }
        } else {
            crate::canvas::show_items(app, &ids);
        }
        return true;
    }
    false
}

/// Hovering a row outlines its card.
pub fn on_hover(app: &App, el: &Element) {
    if app.s.view == View::Canvas
        && let Some(r) = dom::closest(el, "[data-ol]")
    {
        crate::canvas::highlight_card_of(app, &dom::data(&r, "ol").unwrap_or_default());
    }
}

// Keeps the tool's old name, like the other settings.
const CLOSED_KEY: &str = "rust-pr-explorer.sidebar-closed";

fn storage() -> Option<web_sys::Storage> {
    dom::window().local_storage().ok().flatten()
}

fn with_closed<R>(f: impl FnOnce(&mut BTreeSet<String>) -> R) -> R {
    CLOSED.with(|c| {
        let mut c = c.borrow_mut();
        let set = c.get_or_insert_with(|| {
            storage()
                .and_then(|s| s.get_item(CLOSED_KEY).ok().flatten())
                .map(|v| {
                    v.split(',')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        });
        f(set)
    })
}

/// Whether the reader collapsed the sidebar of `view`.
pub fn closed(view: View) -> bool {
    with_closed(|c| c.contains(view.name()))
}

/// Collapses or opens the sidebar of `view`, and remembers it.
pub fn toggle_closed(view: View) {
    let list = with_closed(|c| {
        if !c.remove(view.name()) {
            c.insert(view.name().to_string());
        }
        c.iter().cloned().collect::<Vec<_>>().join(",")
    });
    if let Some(s) = storage() {
        let _ = s.set_item(CLOSED_KEY, &list);
    }
}

/// What the sidebar shows, for its buttons' labels.
fn what(app: &App) -> &'static str {
    if shown(app) {
        "the call graph"
    } else {
        "modules and files"
    }
}

/// Collapses the sidebar if the reader did so in this view (on a wide
/// screen: on a narrow one it is a drawer anyway), and labels its buttons.
pub fn apply_closed(app: &App) {
    if let Some(body) = dom::document().body() {
        dom::toggle_class(&body, "side-closed", closed(app.s.view));
    }
    let what = what(app);
    for (id, title) in [
        ("side-btn", format!("Show {what}")),
        ("side-hide", format!("Hide {what}")),
        ("side-show", format!("Show {what}")),
    ] {
        if let Some(b) = dom::by_id(id) {
            let _ = b.set_attribute("title", &title);
            let _ = b.set_attribute("aria-label", &title);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, depth: usize, impl_of: Option<&str>) -> Row {
        Row {
            id: id.into(),
            depth,
            via: None,
            impl_of: impl_of.map(str::to_string),
        }
    }

    /// A method listed for an own type goes with the type; what it calls
    /// moves up a level, and a method of another type stays.
    #[test]
    fn typed_methods_leave_the_tree() {
        let rows = [
            row("run", 0, None),
            row("step", 1, None),
            row("Expr::fmt", 0, Some("Expr")),
            row("format", 1, None),
            row("digits", 2, None),
            row("Op::fmt", 0, Some("Op")),
            row("symbol", 1, None),
        ];
        let expr = "Expr".to_string();
        let left = without_typed(&rows, &[&expr]);
        let left: Vec<(&str, usize)> = left.iter().map(|r| (r.id.as_str(), r.depth)).collect();
        assert_eq!(
            left,
            [
                ("run", 0),
                ("step", 1),
                ("format", 0),
                ("digits", 1),
                ("Op::fmt", 0),
                ("symbol", 1),
            ]
        );
    }
}
