//! Browser history for the views. Each view change, each jump to an item
//! further down a page, and each item opened on the canvas or the call
//! view from elsewhere gets its own entry in the URL's fragment
//! (`#/module/<id>`, `#/overview/item/<id>`, `#/canvas/<id>`, …), so that
//! the browser's Back and Forward buttons move between them, and a link to
//! a fragment opens that view.
//!
//! The fragment is set through `location.hash`, not `history.pushState`:
//! a fragment change is allowed wherever the page is shown, also as a local
//! file and when it is served from an opaque origin (a sandboxed workflow
//! artifact). For the same reason the scroll position of each entry is kept
//! here, by its fragment, and not in the entry's state; the browser can't
//! restore it itself, since the pages scroll inside their view, not the
//! window.
//!
//! The same fragments are the `href` of the links and of the buttons that
//! switch views (see [`href`]), so that a middle click or Ctrl+click opens
//! the view in a new tab, while a plain click is handled by the app (see
//! `lib.rs`). A canvas that shows a call graph has a route of its own
//! ([`OnCanvas`]), which a new tab lays out again.
//!
//! A page that the action uploaded is opened from the PR comment through
//! its artifact's address on github.com, which redirects to a storage host
//! whose address can't be shared. The comment's links tell the page its
//! artifact's id (`#~<id>/…`), and the page's permalinks (see
//! [`permalink`]) and links (see [`href`]) are the artifact's address with
//! a fragment, so that a new tab goes through GitHub's redirect again: the
//! storage host's address expires after a few minutes. Browsers keep the
//! fragment across the redirect, since its target has none.
//!
//! A link on the canvas that jumps to another card (a name in a card, a
//! connector, the label of a call through an item without a card) adds an
//! entry too, which names the card it jumped to (`…/at/<id>`), so that Back
//! returns to the cards and the view before the jump. Moving the view by
//! hand doesn't.
//!
//! An unchanged item that a name on a page opens in a dialog over the page
//! (see [`crate::peek`]) adds an entry that names the page and the item
//! (`…/peek/<id>`), so that Back closes the dialog. Closing it by hand goes
//! back to the page's entry too, instead of adding another.
//!
//! Stepping through the review (Next ▸, `j`, `k`) adds one entry for the
//! first step that changes the view and replaces it for the steps after,
//! so that Back returns to where the review steps started instead of going
//! through every unit.

use crate::{App, View, dom};
use model::Kind;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use web_sys::Event;

/// A place further down a page that a link jumped to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Anchor {
    /// An item's row.
    Item(String),
    /// A changed file's entry on the overview, by its path.
    File(String),
}

/// The anchor of the page that the app shows, with the page it is on.
pub struct PageAnchor {
    pub view: View,
    /// The module of a module page.
    pub module: String,
    pub to: Anchor,
}

/// What the canvas was asked to show from outside it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum OnCanvas {
    /// An item, added to the cards there are.
    Item(String),
    /// Items in place of the cards there are, arranged by calls: a call
    /// graph.
    Items(Vec<String>),
    /// A module's internal call graph (see `canvas::show_module_graph`).
    ModuleGraph(String),
    /// The chains from the public API down to an item (see
    /// `canvas::show_impact`).
    Impact(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Route {
    Overview(Option<Anchor>),
    Module(String, Option<Anchor>),
    /// One of the two pages above with an unchanged item in a dialog over it
    /// (see [`crate::peek`]).
    Peek(Box<Route>, String),
    /// The canvas, with what it was last asked to show from elsewhere.
    Canvas(Option<OnCanvas>),
    /// The canvas after a link on it jumped to the card of an item (see
    /// [`jump`]).
    CanvasAt(OnCanvas, String),
    /// The call view, focused on an item.
    Calls(Option<String>),
    Space,
}

impl Route {
    pub fn hash(&self) -> String {
        let at = |a: &Option<Anchor>| match a {
            None => String::new(),
            Some(Anchor::Item(id)) => format!("/item/{}", enc(id)),
            Some(Anchor::File(path)) => format!("/file/{}", enc(path)),
        };
        match self {
            Route::Overview(None) => "#/".to_string(),
            Route::Overview(a) => format!("#/overview{}", at(a)),
            Route::Module(m, a) => format!("#/module/{}{}", enc(m), at(a)),
            Route::Peek(page, id) => {
                let page = match &**page {
                    Route::Overview(None) => "#/overview".to_string(),
                    page => page.hash(),
                };
                format!("{page}/peek/{}", enc(id))
            }
            Route::Canvas(None) => "#/canvas".to_string(),
            Route::Canvas(Some(OnCanvas::Item(id))) => format!("#/canvas/{}", enc(id)),
            Route::Canvas(Some(OnCanvas::Items(ids))) => {
                let ids: Vec<String> = ids.iter().map(|id| enc(id)).collect();
                format!("#/graph/{}", ids.join(","))
            }
            Route::Canvas(Some(OnCanvas::ModuleGraph(m))) => format!("#/module-graph/{}", enc(m)),
            Route::Canvas(Some(OnCanvas::Impact(id))) => format!("#/impact/{}", enc(id)),
            Route::CanvasAt(shows, at) => format!(
                "{}/at/{}",
                Route::Canvas(Some(shows.clone())).hash(),
                enc(at)
            ),
            Route::Calls(None) => "#/calls".to_string(),
            Route::Calls(Some(id)) => format!("#/calls/{}", enc(id)),
            Route::Space => "#/structure".to_string(),
        }
    }

    /// The route of a fragment, with or without its `#`. Anything unknown,
    /// including no fragment, is the overview.
    pub fn parse(hash: &str, decode: impl Fn(&str) -> Option<String>) -> Route {
        let path = hash.trim_start_matches('#').trim_start_matches('/');
        // Ids and paths are encoded, so `/` only separates the parts.
        let parts: Vec<&str> = path.split('/').collect();
        let arg = |i: usize| {
            parts
                .get(i)
                .filter(|a| !a.is_empty())
                .and_then(|a| decode(a))
        };
        let anchor = |i: usize| match parts.get(i).copied() {
            Some("item") => arg(i + 1).map(Anchor::Item),
            Some("file") => arg(i + 1).map(Anchor::File),
            _ => None,
        };
        let route = match parts[0] {
            "overview" => Route::Overview(anchor(1)),
            "module" => match arg(1) {
                Some(m) => Route::Module(m, anchor(2)),
                None => Route::Overview(None),
            },
            "canvas" => Route::Canvas(arg(1).map(OnCanvas::Item)),
            // Ids are encoded, so `,` only separates them.
            "graph" => {
                let ids: Vec<String> = parts
                    .get(1)
                    .into_iter()
                    .flat_map(|list| list.split(','))
                    .filter(|id| !id.is_empty())
                    .filter_map(&decode)
                    .collect();
                Route::Canvas((!ids.is_empty()).then_some(OnCanvas::Items(ids)))
            }
            "module-graph" => Route::Canvas(arg(1).map(OnCanvas::ModuleGraph)),
            "impact" => Route::Canvas(arg(1).map(OnCanvas::Impact)),
            "calls" => Route::Calls(arg(1)),
            "structure" => Route::Space,
            _ => Route::Overview(None),
        };
        // The item in a dialog over a page, after the page and its anchor.
        let peek = |i: usize| {
            (parts.get(i) == Some(&"peek"))
                .then(|| arg(i + 1))
                .flatten()
        };
        let end = match &route {
            Route::Overview(a) if parts[0] == "overview" => Some((1, a.is_some())),
            Route::Module(_, a) => Some((2, a.is_some())),
            _ => None,
        };
        if let Some(id) = end.and_then(|(i, anchored)| peek(if anchored { i + 2 } else { i })) {
            return Route::Peek(Box::new(route), id);
        }
        // The card a link on the canvas jumped to, after what the canvas
        // shows (one part).
        match (route, parts.get(2).copied(), arg(3)) {
            (Route::Canvas(Some(shows)), Some("at"), Some(at)) => Route::CanvasAt(shows, at),
            (route, ..) => route,
        }
    }

    /// The element that scrolls the route's view, for a view that scrolls
    /// like a page.
    fn scroller(&self) -> Option<&'static str> {
        match self {
            Route::Overview(_) => Some("view-overview"),
            Route::Module(..) => Some("view-module"),
            Route::Peek(page, _) => page.scroller(),
            Route::Calls(_) => Some("view-calls"),
            Route::Canvas(_) | Route::CanvasAt(..) | Route::Space => None,
        }
    }
}

/// Encodes a part of a fragment like `encodeURIComponent`, which also
/// works where tests run (natively, without JavaScript).
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An `href` attribute that leads to `route`, for a link that the app
/// handles on a plain click (it has `data-nav`, see `lib.rs`): a middle
/// click or Ctrl+click opens the route in a new tab.
pub fn href(route: &Route) -> String {
    format!(r#" href="{}" data-nav"#, crate::code::esc(&link(route)))
}

/// Where a link to `route` leads: through the page's artifact on github.com
/// if the page knows it, so that a new tab gets a fresh address of the
/// storage host (the one the page was opened with expires after a few
/// minutes), else to the fragment on this page.
fn link(route: &Route) -> String {
    ARTIFACT.with(|a| match &*a.borrow() {
        Some(base) => at_artifact(base, route),
        None => route.hash(),
    })
}

/// The address of `route` on the page at `base` (see [`ARTIFACT`]). The
/// fragment repeats the artifact's id (`#~<id>/…`), so that the page opened
/// there knows its artifact also where it can't keep it in local storage.
fn at_artifact(base: &str, route: &Route) -> String {
    let id = base.rsplit('/').next().unwrap_or_default();
    format!("{base}#~{id}{}", route.hash().trim_start_matches('#'))
}

/// The `href` of a link to an item, which opens it on the canvas.
pub fn item_href(id: &str) -> String {
    href(&Route::Canvas(Some(OnCanvas::Item(id.to_string()))))
}

/// The `href` of a link to a module's page.
pub fn module_href(m: &str) -> String {
    href(&Route::Module(m.to_string(), None))
}

/// The `href` of a link to an item's row on the overview (or, if the
/// overview doesn't list it, on its module page; see `show`).
pub fn row_href(id: &str) -> String {
    href(&Route::Overview(Some(Anchor::Item(id.to_string()))))
}

/// The `href` of a link to a changed file's entry on the overview.
pub fn file_href(path: &str) -> String {
    href(&Route::Overview(Some(Anchor::File(path.to_string()))))
}

fn decode(s: &str) -> Option<String> {
    js_sys::decode_uri_component(s).ok().map(String::from)
}

thread_local! {
    /// The route of the current history entry.
    static CURRENT: RefCell<Route> = const { RefCell::new(Route::Overview(None)) };
    /// The last scroll position of each entry's view, by fragment.
    static SCROLL: RefCell<HashMap<String, i32>> = RefCell::new(HashMap::new());
    /// Whether a review step is being shown (see [`step`]).
    static STEPPING: Cell<bool> = const { Cell::new(false) };
    /// Whether the current entry was added by a review step.
    static STEP_ENTRY: Cell<bool> = const { Cell::new(false) };
    /// Whether the view of an entry is being shown (see [`show`]).
    static SHOWING: Cell<bool> = const { Cell::new(false) };
    /// The address of the page's artifact on github.com, if known (see
    /// [`start`]).
    static ARTIFACT: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The items of the canvas's cards when its entry was last set (see
    /// [`sync_canvas`]).
    static CARDS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The cards of each canvas entry as last seen, by fragment.
    static CANVASES: RefCell<HashMap<String, crate::canvas::Saved>> = RefCell::new(HashMap::new());
}

/// Splits the artifact's id (`~<id>`, see the module docs) off a fragment.
fn split_artifact(hash: &str) -> (Option<&str>, &str) {
    let path = hash.trim_start_matches('#');
    let Some(rest) = path.strip_prefix('~') else {
        return (None, hash);
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let id = &rest[..end];
    let id = (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id);
    (id, &rest[end..])
}

/// The address of a page with `fragment` (`#/…`): on github.com, if the
/// page knows its artifact, else where the page is now.
pub fn permalink(route: &Route) -> String {
    if let Some(base) = ARTIFACT.with(|a| a.borrow().clone()) {
        return at_artifact(&base, route);
    }
    let href = dom::window().location().href().unwrap_or_default();
    format!(
        "{}{}",
        href.split('#').next().unwrap_or_default(),
        route.hash()
    )
}

/// A link icon that copies the permalink of `route` (see [`permalink`]),
/// next to a link to GitHub. `what` completes its tooltip.
pub fn permalink_html(route: &Route, what: &str) -> String {
    format!(
        r#"<a class="perma-link" href="{}" data-permalink title="Copy a link to {what} on this page" aria-label="Copy a link to {what}">{}</a>"#,
        crate::code::esc(&permalink(route)),
        crate::icons::LINK
    )
}

/// Learns the page's artifact from the address it was opened with, or
/// from an earlier visit, and removes its id from the address. Before
/// anything with links (see [`href`]) is shown.
pub fn learn_artifact(app: &App) {
    let meta = &app.d.out.meta;
    let Some(run) = meta
        .run_url
        .as_deref()
        .filter(|u| u.starts_with("https://") && !u.contains(['"', '<', '>', '#', '?', ' ']))
    else {
        return;
    };
    // The page of the whole PR and the page of the changes since an
    // earlier commit are two artifacts of one run.
    let since = meta
        .pr
        .as_ref()
        .and_then(|p| p.since.as_deref())
        .unwrap_or("");
    let key = format!("rust-semantic-review.artifact:{run}:{since}");
    let storage = dom::window().local_storage().ok().flatten();
    let location = dom::window().location();
    let hash = location.hash().unwrap_or_default();
    let (id, rest) = split_artifact(&hash);
    let id = match id {
        Some(id) => {
            if let Some(s) = &storage {
                let _ = s.set_item(&key, id);
            }
            Some(id.to_string())
        }
        None => storage.and_then(|s| s.get_item(&key).ok().flatten()),
    };
    if hash.trim_start_matches('#').starts_with('~') {
        let rest = if rest.is_empty() { "#/" } else { rest };
        let _ = location.replace(&format!("#{}", rest.trim_start_matches('#')));
    }
    if let Some(id) = id.filter(|id| id.bytes().all(|b| b.is_ascii_digit())) {
        ARTIFACT.with(|a| *a.borrow_mut() = Some(format!("{run}/artifacts/{id}")));
    }
}

/// After each event on the canvas: keeps its cards for the current entry,
/// so that coming back to the entry with Back or Forward shows them as
/// they were, also after another graph replaced them (see [`show`]).
pub fn remember_canvas(app: &App) {
    if app.s.view != View::Canvas {
        return;
    }
    CURRENT.with(|c| {
        let c = c.borrow();
        if matches!(*c, Route::Canvas(_) | Route::CanvasAt(..)) {
            let saved = crate::canvas::save(&app.s.canvas);
            CANVASES.with(|m| m.borrow_mut().insert(c.hash(), saved));
        }
    });
}

fn location_route() -> Route {
    let hash = dom::window().location().hash().unwrap_or_default();
    Route::parse(split_artifact(&hash).1, decode)
}

/// The route of what the app shows now.
fn route_of(app: &App) -> Route {
    let anchor = |view: View| {
        app.s
            .anchor
            .as_ref()
            .filter(|a| a.view == view && (view != View::Module || a.module == app.s.module))
            .map(|a| a.to.clone())
    };
    let page = |page: Route| match &app.s.peek {
        Some(id) => Route::Peek(Box::new(page), id.clone()),
        None => page,
    };
    match app.s.view {
        View::Overview => page(Route::Overview(anchor(View::Overview))),
        View::Module => page(Route::Module(app.s.module.clone(), anchor(View::Module))),
        View::Canvas => match (app.s.canvas_focus.clone(), app.s.canvas_at.clone()) {
            (Some(shows), Some(at)) => Route::CanvasAt(shows, at),
            (shows, _) => Route::Canvas(shows),
        },
        View::Calls => Route::Calls(app.s.calls.focus.clone()),
        View::Space => Route::Space,
    }
}

/// Adds a history entry for what the app shows now, unless it is the
/// current entry already.
pub fn record(app: &App) {
    if app.s.view == View::Canvas {
        CARDS.with(|c| *c.borrow_mut() = crate::canvas::shown_items(app));
    }
    let route = route_of(app);
    let old = CURRENT.with(|c| std::mem::replace(&mut *c.borrow_mut(), route.clone()));
    if old == route {
        return;
    }
    // The dialog's entry comes after the page's, or after the entry of an
    // item in the dialog that led to it.
    let depth = match (&old, &route) {
        (Route::Peek(..), Route::Peek(..)) => peek_depth().map(|n| n + 1),
        (_, Route::Peek(..)) => Some(1),
        _ => None,
    };
    let stepping = STEPPING.get();
    // A stale position (from an earlier visit) must not be restored.
    SCROLL.with(|s| s.borrow_mut().remove(&route.hash()));
    // Fires `hashchange` later, which then finds the route current.
    // Showing an entry ended up elsewhere (a call graph on a phone opens
    // in the call view): that replaces the entry.
    if (stepping && STEP_ENTRY.get()) || SHOWING.get() {
        let _ = dom::window().location().replace(&route.hash());
    } else {
        let _ = dom::window().location().set_hash(&route.hash());
    }
    STEP_ENTRY.set(stepping);
    if let Route::Peek(..) = route {
        if let Some(n) = depth {
            set_peek_depth(n);
        }
        // The page stays where it is behind the dialog, also when Back or
        // Forward comes here from another view.
        if let Some(sec) = route.scroller().and_then(dom::by_id) {
            SCROLL.with(|s| s.borrow_mut().insert(route.hash(), sec.scroll_top()));
        }
    }
}

/// How many entries the page's own entry is before the current one, which
/// shows an item in the dialog. Kept in the entry's state, so that it holds
/// after Back, Forward and a reload. Unknown for an address opened as is.
fn peek_depth() -> Option<i32> {
    let state = dom::window().history().ok()?.state().ok()?;
    state.as_f64().map(|n| n as i32)
}

fn set_peek_depth(n: i32) {
    if let Ok(h) = dom::window().history() {
        // Without an address, so it is allowed wherever the page is shown.
        let _ = h.replace_state(&n.into(), "");
    }
}

/// The reader closes the dialog: back to the page's entry, or in place of
/// the dialog's entry if the page has none.
pub fn close_peek(app: &mut App) {
    let depth = peek_depth();
    crate::peek::close(app);
    // Fires `hashchange` later, which then shows the page's entry.
    if let Some(n) = depth
        && let Ok(h) = dom::window().history()
        && h.go_with_delta(-n).is_ok()
    {
        return;
    }
    let page = route_of(app);
    CURRENT.with(|c| *c.borrow_mut() = page.clone());
    let _ = dom::window().location().replace(&page.hash());
}

/// The canvas's cards changed (opened, closed, combined): the current
/// entry names them, so that the address shows them, without an entry of
/// its own for each change. A call graph that was laid out keeps its own
/// route as long as its cards are the same.
pub fn sync_canvas(app: &mut App) {
    if app.s.view != View::Canvas {
        return;
    }
    note_cards(app);
    let route = route_of(app);
    let old = CURRENT.with(|c| std::mem::replace(&mut *c.borrow_mut(), route.clone()));
    if old == route {
        return;
    }
    let _ = dom::window().location().replace(&route.hash());
    // The entry's cards (see [`remember_canvas`]) under its new fragment.
    CANVASES.with(|m| m.borrow_mut().remove(&old.hash()));
    remember_canvas(app);
}

/// Points what the canvas shows, for its entry, at its cards (see
/// [`sync_canvas`]).
fn note_cards(app: &mut App) {
    let mut cards = crate::canvas::shown_items(app);
    // A card that a link jumped to and that was closed since.
    if app
        .s
        .canvas_at
        .as_ref()
        .is_some_and(|at| cards.len() < 2 || !cards.contains(at))
    {
        app.s.canvas_at = None;
    }
    let laid_out = matches!(
        app.s.canvas_focus,
        Some(OnCanvas::Items(_) | OnCanvas::ModuleGraph(_) | OnCanvas::Impact(_))
    );
    if laid_out && CARDS.with(|c| *c.borrow() == cards) {
        return;
    }
    CARDS.with(|c| *c.borrow_mut() = cards.clone());
    let shows = match cards.len() {
        0 => None,
        1 => cards.pop().map(OnCanvas::Item),
        _ => Some(OnCanvas::Items(cards)),
    };
    if app.s.canvas_focus == shows {
        return;
    }
    if let Some(OnCanvas::Items(_)) = &shows {
        // Back to this entry keeps the cards.
        app.s.canvas_graph = shows.clone();
    }
    app.s.canvas_focus = shows;
}

/// A link on the canvas jumps to another card through `f`, which returns
/// the card's item: an entry of its own (`…/at/<id>`), so that Back shows
/// the cards and the view as they were before. A second jump to the same
/// card, with the same cards, adds none.
pub fn jump(app: &mut App, f: impl FnOnce(&mut App) -> Option<String>) {
    // The view's position, which moving it by hand doesn't keep.
    remember_canvas(app);
    let Some(at) = f(app) else {
        return;
    };
    if app.s.view != View::Canvas {
        return;
    }
    app.s.canvas_at = Some(at);
    note_cards(app);
    let route = route_of(app);
    let old = CURRENT.with(|c| std::mem::replace(&mut *c.borrow_mut(), route.clone()));
    if old == route {
        return;
    }
    STEP_ENTRY.set(false);
    // Fires `hashchange` later, which then finds the route current.
    let _ = dom::window().location().set_hash(&route.hash());
}

/// Points the view buttons at what each view shows now, so that one opened
/// in a new tab shows the same: the module page of the module shown, the
/// call view's item, and the canvas's cards (laid out again).
pub fn update_view_links(app: &App) {
    for b in dom::query_all("#views [data-view]") {
        let route = match dom::data(&b, "view").and_then(|v| View::from_name(&v)) {
            Some(View::Overview) => Route::Overview(None),
            Some(View::Module) => Route::Module(app.s.module.clone(), None),
            Some(View::Canvas) => {
                let mut ids = crate::canvas::shown_items(app);
                Route::Canvas(match ids.len() {
                    0 => None,
                    1 => ids.pop().map(OnCanvas::Item),
                    _ => Some(OnCanvas::Items(ids)),
                })
            }
            Some(View::Calls) => Route::Calls(app.s.calls.focus.clone()),
            Some(View::Space) => Route::Space,
            None => continue,
        };
        let _ = b.set_attribute("href", &link(&route));
    }
}

/// Runs `f`, which shows a review step: the history entry that it adds
/// replaces one that the step before added.
pub fn step<R>(f: impl FnOnce() -> R) -> R {
    STEPPING.set(true);
    let r = f();
    STEPPING.set(false);
    r
}

/// A view scrolled: keeps the position for the current entry.
pub fn on_scroll(ev: &Event) {
    let Some(el) = dom::target_element(ev) else {
        return;
    };
    CURRENT.with(|c| {
        let c = c.borrow();
        if c.scroller() == Some(el.id().as_str()) {
            SCROLL.with(|s| s.borrow_mut().insert(c.hash(), el.scroll_top()));
        }
    });
}

/// Shows the view that the URL names, when the page loads.
pub fn start(app: &mut App) {
    show(app, location_route(), true);
}

/// After Back or Forward (or an edited URL): shows the entry's view.
pub fn on_hash_change(app: &mut App) {
    let wanted = location_route();
    if CURRENT.with(|c| *c.borrow() != wanted) {
        // The entry left keeps the view's position, which moving it by
        // hand doesn't keep.
        remember_canvas(app);
        show(app, wanted, false);
    }
}

/// The nearest route to `wanted` whose items are there: a route from a link
/// of another analysis can name items that this one doesn't have.
fn existing(app: &App, wanted: Route) -> Route {
    match wanted {
        Route::Module(m, a) if app.d.item(&m).is_some_and(|it| it.info.kind == Kind::Mod) => {
            Route::Module(m, a)
        }
        // Another patch of the series added or removed the module.
        Route::Module(..) if crate::patches::has(&app.d) => {
            Route::Module(app.d.start_root().to_string(), None)
        }
        Route::Module(..) => Route::Overview(None),
        // The overview lists every changed item; links to others (an
        // unchanged item that cargo-semver-checks labeled) open the module
        // page.
        Route::Overview(Some(Anchor::Item(id))) => match app.d.item(&id) {
            Some(_) if crate::listing::lists(&app.d, &id) => {
                Route::Overview(Some(Anchor::Item(id)))
            }
            Some(it) => Route::Module(app.d.mod_of(it).to_string(), Some(Anchor::Item(id))),
            None => Route::Overview(None),
        },
        Route::Peek(page, id) => match existing(app, *page) {
            page @ (Route::Overview(_) | Route::Module(..)) if app.d.item(&id).is_some() => {
                Route::Peek(Box::new(page), id)
            }
            page => page,
        },
        Route::Canvas(Some(OnCanvas::Item(id) | OnCanvas::Impact(id)))
            if app.d.item(&id).is_none() =>
        {
            Route::Canvas(None)
        }
        Route::Canvas(Some(OnCanvas::ModuleGraph(m)))
            if app.d.item(&m).is_none_or(|it| it.info.kind != Kind::Mod) =>
        {
            Route::Canvas(None)
        }
        Route::Canvas(Some(OnCanvas::Items(mut ids))) => {
            ids.retain(|id| app.d.item(id).is_some());
            Route::Canvas((!ids.is_empty()).then_some(OnCanvas::Items(ids)))
        }
        Route::CanvasAt(shows, at) => match existing(app, Route::Canvas(Some(shows))) {
            Route::Canvas(Some(shows)) if app.d.item(&at).is_some() => Route::CanvasAt(shows, at),
            r => r,
        },
        Route::Calls(Some(id)) if app.d.item(&id).is_none() => Route::Calls(None),
        r => r,
    }
}

fn show(app: &mut App, wanted: Route, first: bool) {
    // A route to an item that isn't there: the nearest view that exists,
    // which then replaces the entry.
    let route = existing(app, wanted.clone());
    CURRENT.with(|c| *c.borrow_mut() = route.clone());
    STEP_ENTRY.set(false);
    if route != wanted {
        let _ = dom::window().location().replace(&route.hash());
    }
    crate::close_modal();
    SHOWING.set(true);
    app.s.canvas_at = None;
    let (shown, peek) = match route.clone() {
        Route::Peek(page, id) => (*page, Some(id)),
        r => (r, None),
    };
    app.s.peek = peek;
    match shown {
        Route::Overview(a) => show_page(app, View::Overview, None, a, first),
        Route::Module(m, a) => show_page(app, View::Module, Some(m), a, first),
        // Only over a page, which `shown` is then.
        Route::Peek(..) => {}
        // Back or Forward to a canvas entry seen before: its cards as the
        // reader left them, not laid out again.
        Route::Canvas(shows)
            if !first
                && let Some(saved) = CANVASES.with(|m| m.borrow().get(&route.hash()).cloned()) =>
        {
            crate::canvas::restore(app, &saved);
            app.s.canvas_focus = shows;
            crate::set_view(app, View::Canvas);
        }
        Route::Canvas(Some(OnCanvas::Item(id))) if crate::narrow() => crate::calls::focus(app, &id),
        Route::Canvas(Some(OnCanvas::Item(id))) => crate::canvas::open(app, &id, None, true),
        // Back to the call graph that the canvas shows, or to cards that
        // are all still there: the cards stay as the reader left them.
        Route::Canvas(Some(shows))
            if !first
                && (app.s.canvas_graph.as_ref() == Some(&shows)
                    || matches!(&shows, OnCanvas::Items(ids)
                        if ids.iter().all(|id| app.s.canvas.groups.iter().any(|g| g.active == *id)))) =>
        {
            app.s.canvas_focus = Some(shows);
            crate::set_view(app, View::Canvas);
        }
        Route::Canvas(Some(shows)) => crate::show_on_canvas(app, &shows),
        Route::Canvas(None) => crate::show_canvas(app),
        // Back or Forward to the canvas after a jump: as the reader left it.
        Route::CanvasAt(shows, at)
            if !first
                && let Some(saved) = CANVASES.with(|m| m.borrow().get(&route.hash()).cloned()) =>
        {
            crate::canvas::restore(app, &saved);
            app.s.canvas_focus = Some(shows);
            app.s.canvas_at = Some(at);
            crate::set_view(app, View::Canvas);
        }
        // Not seen in this visit: what the canvas showed, with the card
        // that the link jumped to in view.
        Route::CanvasAt(shows, at) => {
            SHOWING.set(false);
            show(app, Route::Canvas(Some(shows)), first);
            if app.s.view == View::Canvas && crate::canvas::reveal_item(app, &at) {
                app.s.canvas_at = Some(at);
                CURRENT.with(|c| *c.borrow_mut() = route.clone());
            }
            let now = CURRENT.with(|c| c.borrow().hash());
            let _ = dom::window().location().replace(&now);
            return;
        }
        Route::Calls(Some(id)) => crate::calls::focus(app, &id),
        Route::Calls(None) => {
            app.s.calls = Default::default();
            crate::set_view(app, View::Calls);
        }
        Route::Space => crate::set_view(app, View::Space),
    }
    crate::peek::render(app);
    SHOWING.set(false);
    restore_scroll(&route);
}

/// Whether the view of a history entry is being shown.
pub fn showing() -> bool {
    SHOWING.get()
}

/// Shows a page at an anchor. Moving between entries of the page that is
/// shown already (Back after a jump) only scrolls it.
fn show_page(app: &mut App, view: View, module: Option<String>, a: Option<Anchor>, first: bool) {
    let same = !first && app.s.view == view && module.as_ref().is_none_or(|m| *m == app.s.module);
    if let Some(m) = module {
        app.s.module = m;
    }
    if same {
        app.s.anchor = a.map(|to| PageAnchor {
            view,
            module: app.s.module.clone(),
            to,
        });
    } else {
        crate::set_view_at(app, view, a);
    }
}

/// Scrolls the entry's view to where it was when the entry was left, or
/// for an entry not seen in this visit, to its anchor or the top.
fn restore_scroll(route: &Route) {
    let Some(sec) = route.scroller() else {
        return;
    };
    let saved = SCROLL.with(|s| s.borrow().get(&route.hash()).copied());
    let page = match route {
        Route::Peek(page, _) => page,
        r => r,
    };
    let (view, anchor) = match page {
        Route::Overview(a) => (View::Overview, a.clone()),
        Route::Module(_, a) => (View::Module, a.clone()),
        // The call view scrolls to its focused card itself.
        _ => (View::Calls, None),
    };
    // After the call view's own scrolling, a frame later.
    dom::raf(move || {
        let Some(sec) = dom::html_by_id(sec) else {
            return;
        };
        let el = anchor.as_ref().and_then(|a| crate::anchor_el(view, a));
        match (saved, el) {
            (Some(top), el) => {
                // The anchor's group was open, so the position counts it.
                if let Some(el) = el {
                    crate::open_groups_around(&el);
                }
                sec.set_scroll_top(top);
            }
            (None, Some(el)) => crate::reveal(&el),
            (None, None) if view != View::Calls => sec.set_scroll_top(0),
            (None, None) => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(hash: &str) -> Route {
        // Tests run natively, without `decodeURIComponent`.
        Route::parse(hash, |s| Some(s.replace("%3A", ":")))
    }

    #[test]
    fn parses_fragments() {
        assert_eq!(parse(""), Route::Overview(None));
        assert_eq!(parse("#"), Route::Overview(None));
        assert_eq!(parse("#/"), Route::Overview(None));
        assert_eq!(parse("#/nonsense"), Route::Overview(None));
        assert_eq!(parse("#/module"), Route::Overview(None));
        assert_eq!(parse("#/overview"), Route::Overview(None));
        assert_eq!(
            parse("#/overview/item/demo%3A%3Aeval"),
            Route::Overview(Some(Anchor::Item("demo::eval".into())))
        );
        assert_eq!(
            parse("#/overview/file/README.md"),
            Route::Overview(Some(Anchor::File("README.md".into())))
        );
        assert_eq!(
            parse("#/module/demo%3A%3Aast"),
            Route::Module("demo::ast".into(), None)
        );
        assert_eq!(
            parse("#/module/demo%3A%3Aast/item/demo%3A%3Aast%3A%3AExpr"),
            Route::Module(
                "demo::ast".into(),
                Some(Anchor::Item("demo::ast::Expr".into()))
            )
        );
        assert_eq!(
            parse("#/module/demo%3A%3Aast/nonsense"),
            Route::Module("demo::ast".into(), None)
        );
        assert_eq!(
            parse("#/overview/peek/demo%3A%3Aeval"),
            Route::Peek(Box::new(Route::Overview(None)), "demo::eval".into())
        );
        // Without an item: only the page. A module can have the name too.
        assert_eq!(parse("#/overview/peek/"), Route::Overview(None));
        assert_eq!(parse("#/module/peek"), Route::Module("peek".into(), None));
        assert_eq!(parse("#/canvas"), Route::Canvas(None));
        assert_eq!(parse("#/canvas/"), Route::Canvas(None));
        assert_eq!(
            parse("#/canvas/demo%3A%3Aeval"),
            Route::Canvas(Some(OnCanvas::Item("demo::eval".into())))
        );
        assert_eq!(
            parse("#/graph/demo%3A%3Aeval,demo%3A%3Aast%3A%3AExpr"),
            Route::Canvas(Some(OnCanvas::Items(vec![
                "demo::eval".into(),
                "demo::ast::Expr".into()
            ])))
        );
        assert_eq!(parse("#/graph/"), Route::Canvas(None));
        assert_eq!(
            parse("#/module-graph/demo%3A%3Aast"),
            Route::Canvas(Some(OnCanvas::ModuleGraph("demo::ast".into())))
        );
        assert_eq!(
            parse("#/impact/demo%3A%3Aeval"),
            Route::Canvas(Some(OnCanvas::Impact("demo::eval".into())))
        );
        assert_eq!(
            parse("#/graph/demo%3A%3Aeval,demo%3A%3Aast%3A%3AExpr/at/demo%3A%3Aeval"),
            Route::CanvasAt(
                OnCanvas::Items(vec!["demo::eval".into(), "demo::ast::Expr".into()]),
                "demo::eval".into()
            )
        );
        assert_eq!(
            parse("#/module-graph/demo%3A%3Aast/at/demo%3A%3Aeval"),
            Route::CanvasAt(
                OnCanvas::ModuleGraph("demo::ast".into()),
                "demo::eval".into()
            )
        );
        // Without a card, or on what the canvas can't show: no jump.
        assert_eq!(parse("#/graph//at/demo%3A%3Aeval"), Route::Canvas(None));
        assert_eq!(
            parse("#/canvas/demo%3A%3Aeval/at/"),
            Route::Canvas(Some(OnCanvas::Item("demo::eval".into())))
        );
        assert_eq!(parse("#/calls"), Route::Calls(None));
        assert_eq!(
            parse("#/calls/demo%3A%3Aeval"),
            Route::Calls(Some("demo::eval".into()))
        );
        assert_eq!(parse("#/structure"), Route::Space);
    }

    #[test]
    fn splits_the_artifact_id() {
        assert_eq!(split_artifact("#~123"), (Some("123"), ""));
        assert_eq!(
            split_artifact("#~123/overview/item/a"),
            (Some("123"), "/overview/item/a")
        );
        assert_eq!(split_artifact("#~12x/module/m"), (None, "/module/m"));
        assert_eq!(split_artifact("#/module/m"), (None, "#/module/m"));
        assert_eq!(split_artifact(""), (None, ""));
    }

    #[test]
    fn fragments_round_trip() {
        let decode = |s: &str| {
            // `decodeURIComponent` of what `enc` writes.
            let mut out = Vec::new();
            let b = s.as_bytes();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' {
                    out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).ok()?);
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            String::from_utf8(out).ok()
        };
        let routes = [
            Route::Overview(None),
            Route::Overview(Some(Anchor::File("src/a b.rs".into()))),
            Route::Module(
                "demo::ast".into(),
                Some(Anchor::Item("demo::ast::Expr".into())),
            ),
            Route::Peek(
                Box::new(Route::Overview(Some(Anchor::Item("peek".into())))),
                "demo::a/b".into(),
            ),
            Route::Peek(Box::new(Route::Module("peek".into(), None)), "peek".into()),
            Route::Peek(
                Box::new(Route::Module(
                    "demo::ast".into(),
                    Some(Anchor::Item("demo::ast::Expr".into())),
                )),
                "demo::<impl Foo, Bar>::f".into(),
            ),
            Route::Canvas(None),
            Route::Canvas(Some(OnCanvas::Item("demo::<impl Foo, Bar>::f".into()))),
            Route::Canvas(Some(OnCanvas::Items(vec![
                "demo::a,b".into(),
                "demo::c/d".into(),
            ]))),
            Route::Canvas(Some(OnCanvas::ModuleGraph("demo::ast".into()))),
            Route::Canvas(Some(OnCanvas::Impact("demo::eval".into()))),
            Route::CanvasAt(
                OnCanvas::Items(vec!["demo::a".into(), "demo::<impl Foo, Bar>::f".into()]),
                "demo::<impl Foo, Bar>::f".into(),
            ),
            Route::CanvasAt(OnCanvas::Impact("demo::eval".into()), "demo::a".into()),
            Route::Calls(Some("demo::eval".into())),
            Route::Space,
        ];
        for r in routes {
            assert_eq!(Route::parse(&r.hash(), decode), r, "{}", r.hash());
        }
        // Safe in a double-quoted attribute.
        let h = href(&Route::Canvas(Some(OnCanvas::Item(r#"a"<&>'"#.into()))));
        assert_eq!(h, r##" href="#/canvas/a%22%3C%26%3E'" data-nav"##);
    }

    #[test]
    fn links_through_the_artifact() {
        let base = "https://github.com/o/r/actions/runs/1/artifacts/23";
        let route = Route::Module("demo::ast".into(), None);
        let url = at_artifact(base, &route);
        assert_eq!(url, format!("{base}#~23/module/demo%3A%3Aast"));
        // The page opened there finds the id and the route in the fragment.
        let hash = &url[url.find('#').unwrap()..];
        let (id, rest) = split_artifact(hash);
        assert_eq!(id, Some("23"));
        assert_eq!(Route::parse(rest, |s| Some(s.replace("%3A", ":"))), route);
        ARTIFACT.with(|a| *a.borrow_mut() = Some(base.into()));
        let h = href(&route);
        ARTIFACT.with(|a| *a.borrow_mut() = None);
        assert_eq!(
            h,
            format!(r#" href="{base}#~23/module/demo%3A%3Aast" data-nav"#)
        );
    }
}
