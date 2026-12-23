//! The canvas: item cards arranged freely, with connectors, tabs and a
//! module scope that follows Rust's privacy rules.

use crate::code::esc;
use crate::data::Data;
use crate::{App, dom, toast};
use model::Item;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use web_sys::Element;

mod border;
mod card;
mod detour;
mod edges;
mod events;
mod hints;
mod isolate;
mod layout;
mod minimap;
mod open;
mod preview;
mod reflow;
mod spot;
mod undo;
mod zoom;

pub use card::far_name_html as name_parts_html;
pub use edges::draw_edges;
pub use events::{
    active_item_of_card, highlight_card_of, on_click, on_dblclick, on_details_toggle,
    on_pointer_down, on_pointer_move, on_pointer_up, on_unfold, on_wheel, swallow_click,
};
pub use hints::html as hints_html;
pub use isolate::Isolate;
pub use layout::{show_impact, show_items, show_module_graph};
pub use open::{open, open_for_review, reveal_item};
pub use preview::html as preview_html;
pub use undo::{Saved, after_change, before_change, restore, save, undo};
pub use zoom::on_transition_end;

use card::card_html;

/// The width of a card whose code fits in it, and the least width a card
/// gets by default.
const MIN_W: f64 = 580.0;
/// How wide a card grows to show its code without scrolling it sideways:
/// 100 columns of code (rustfmt's default) with line numbers fit easily
/// in the default font; more for a side-by-side diff.
const MAX_W: f64 = 1000.0;
const MAX_SPLIT_W: f64 = 1600.0;
/// The range of widths a card can be resized to by hand.
const RESIZE_MIN: f64 = 320.0;
const RESIZE_MAX: f64 = 2400.0;
/// At most this many cards are opened by one "calls"/"callers" click.
const EXPAND_LIMIT: usize = 10;

#[derive(Clone)]
pub struct Group {
    pub gid: u32,
    pub tabs: Vec<String>,
    pub active: String,
    pub x: f64,
    pub y: f64,
    /// Items whose source view the reader opened (`true`) or closed.
    pub open_src: BTreeMap<String, bool>,
    /// Folds of unchanged source lines that were expanded, by item and
    /// first row.
    pub unfolded: BTreeMap<String, BTreeSet<usize>>,
    /// Unchanged items whose card the reader expanded beyond the signature.
    pub expanded: BTreeSet<String>,
    /// Items whose long unchanged docs the reader showed in full.
    pub open_docs: BTreeSet<String>,
    /// The width the reader gave the card by dragging its right edge; by
    /// default (`None`) the card is as wide as its code, see
    /// [`fit_width`].
    pub w: Option<f64>,
}

#[derive(Clone, Copy)]
pub struct Pan {
    pub x: f64,
    pub y: f64,
    pub k: f64,
}

pub enum Drag {
    Card {
        gid: u32,
        sx: f64,
        sy: f64,
        gx: f64,
        gy: f64,
    },
    /// The cards of a module and its submodules, moved by the module's frame.
    Frame {
        sx: f64,
        sy: f64,
        cards: Vec<(u32, f64, f64)>,
    },
    Pan {
        sx: f64,
        sy: f64,
        px: f64,
        py: f64,
    },
    /// A card's right edge, dragged from `sx` when the card was `w0` wide.
    Resize {
        gid: u32,
        sx: f64,
        w0: f64,
    },
    /// Two fingers on a touch screen: their distance zooms, their midpoint
    /// pans. `d0` and `mx`, `my` are the distance and the midpoint (in
    /// viewport coordinates) when the pinch started, with the view at `pan`.
    Pinch {
        d0: f64,
        mx: f64,
        my: f64,
        pan: Pan,
    },
    /// The view, dragged on the minimap by the point `ox`, `oy` of it (in
    /// canvas pixels from its top left corner).
    Map {
        ox: f64,
        oy: f64,
    },
}

pub struct Canvas {
    /// The module the privacy view looks from, if it is on: then only the
    /// cards of items that code in this module can name are shown. Off by
    /// default, so that every card is shown.
    pub scope: Option<String>,
    /// The card isolated, if any: then only it and the cards connected
    /// to it are shown (see [`isolate`]).
    pub isolate: Option<Isolate>,
    /// Whether the cards of reviewed items are hidden (see
    /// [`hides_reviewed`]).
    pub hide_reviewed: bool,
    /// Reviewed items whose card stays shown while reviewed cards are
    /// hidden, because the reader opened them since.
    pub kept: BTreeSet<String>,
    pub groups: Vec<Group>,
    /// Connectors recording where a card was opened from.
    pub links: Vec<(String, String)>,
    next_gid: u32,
    pub pan: Pan,
    pub frames: bool,
    pub drag: Option<Drag>,
    /// The touch points on the canvas: pointer id and client position.
    touches: Vec<(i32, f64, f64)>,
    /// The last rendered size (width, height) of each card, to tell how
    /// much it changed.
    sizes: HashMap<u32, (f64, f64)>,
    /// What each "calls", "callers" and "used by" click opened, oldest
    /// first, so that a second click can close it again.
    expansions: Vec<Expansion>,
    /// Earlier layouts, oldest first, for Undo.
    history: Vec<undo::Snapshot>,
    /// The layout before the current click, key press or drag.
    before: Option<undo::Snapshot>,
    /// A finger resting on a card's header (or a module frame) that lifts
    /// the card when it stays put long enough.
    hold: Option<events::Hold>,
    /// Whether the last touch moved the view, so that lifting the finger
    /// doesn't also click what it started on.
    panned: bool,
    /// For a touch that started on code wider than its card: the code's
    /// box, its scroll position then, and once the finger moved, whether
    /// it moves sideways (scrolling the code) or not (panning the view).
    sideways: Option<(Element, f64, Option<bool>)>,
}

/// The cards and connectors one expansion of an item added.
#[derive(Clone)]
struct Expansion {
    item: String,
    kind: open::Related,
    /// The cards it opened (by group), with the item each one shows.
    cards: Vec<(u32, String)>,
    /// Connectors it added between cards that were already open.
    links: Vec<(String, String)>,
}

impl Canvas {
    /// Whether the card of item `id` is shown: always, unless the privacy
    /// view is on and code in its module can't name the item.
    pub fn shows(&self, d: &Data, id: &str) -> bool {
        self.scope.as_deref().is_none_or(|s| d.visible_from(id, s))
    }

    /// The module that the card of `it` looks from: the privacy view's,
    /// or else the item's own, which sees all of it (private fields, say).
    pub fn looks_from<'a>(&'a self, d: &Data, it: &'a Item) -> &'a str {
        self.scope.as_deref().unwrap_or(d.mod_of(it))
    }

    pub fn new(scope: Option<String>) -> Canvas {
        Canvas {
            scope,
            isolate: None,
            hide_reviewed: false,
            kept: BTreeSet::new(),
            groups: Vec::new(),
            links: Vec::new(),
            next_gid: 1,
            pan: Pan {
                x: 60.0,
                y: 30.0,
                k: 1.0,
            },
            frames: false,
            drag: None,
            touches: Vec::new(),
            sizes: HashMap::new(),
            expansions: Vec::new(),
            history: Vec::new(),
            before: None,
            hold: None,
            panned: false,
            sideways: None,
        }
    }

    /// Whether a card (or a tab of one) shows the item.
    pub fn has_card(&self, id: &str) -> bool {
        self.group_of(id).is_some()
    }

    fn group_of(&self, id: &str) -> Option<usize> {
        self.groups
            .iter()
            .position(|g| g.tabs.iter().any(|t| t == id))
    }

    /// Whether the canvas was never used: no card on it, and none that
    /// Undo could bring back.
    pub fn untouched(&self) -> bool {
        self.groups.is_empty() && self.history.is_empty()
    }

    fn by_gid(&self, gid: u32) -> Option<usize> {
        self.groups.iter().position(|g| g.gid == gid)
    }

    fn add_group(&mut self, id: &str, x: f64, y: f64) -> usize {
        self.groups.push(Group {
            gid: self.next_gid,
            tabs: vec![id.to_string()],
            active: id.to_string(),
            x,
            y,
            open_src: BTreeMap::new(),
            unfolded: BTreeMap::new(),
            expanded: BTreeSet::new(),
            open_docs: BTreeSet::new(),
            w: None,
        });
        self.next_gid += 1;
        self.groups.len() - 1
    }

    /// Adds a connector; `false` if there already was one.
    fn add_link(&mut self, from: &str, to: &str) -> bool {
        if from != to
            && !self
                .links
                .iter()
                .any(|(a, b)| (a == from && b == to) || (a == to && b == from))
        {
            self.links.push((from.to_string(), to.to_string()));
            return true;
        }
        false
    }

    /// Whether anything an expansion added is still on the canvas.
    fn expansion_live(&self, e: &Expansion) -> bool {
        e.cards.iter().any(|(gid, id)| {
            self.by_gid(*gid)
                .is_some_and(|gi| self.groups[gi].tabs.contains(id))
        }) || e.links.iter().any(|l| self.links.contains(l))
    }

    /// The live expansion of `item` by `kind`, if any; forgets ones whose
    /// cards and connectors were all closed by hand.
    fn live_expansion(&mut self, item: &str, kind: open::Related) -> Option<usize> {
        let e: Vec<Expansion> = std::mem::take(&mut self.expansions);
        self.expansions = e.into_iter().filter(|e| self.expansion_live(e)).collect();
        self.expansions
            .iter()
            .rposition(|e| e.item == item && e.kind == kind)
    }

    /// Whether `item`'s `kind` button would close what it opened.
    fn is_expanded(&self, item: &str, kind: open::Related) -> bool {
        self.expansions
            .iter()
            .any(|e| e.item == item && e.kind == kind && self.expansion_live(e))
    }

    /// For the pressed `kind` button of `item`: the cards (by group) it
    /// opened that are still open, and the cards that were open already
    /// but got a connector from it that is still there.
    fn expansion_cards(&self, item: &str, kind: open::Related) -> (Vec<u32>, Vec<u32>) {
        let mut opened = Vec::new();
        let mut linked = Vec::new();
        for e in self
            .expansions
            .iter()
            .filter(|e| e.item == item && e.kind == kind)
        {
            for (gid, id) in &e.cards {
                if self
                    .by_gid(*gid)
                    .is_some_and(|gi| self.groups[gi].tabs.contains(id))
                {
                    opened.push(*gid);
                }
            }
            for (a, b) in e.links.iter().filter(|l| self.links.contains(l)) {
                linked.extend([a, b].iter().filter_map(|id| self.group_of(id)));
            }
        }
        let mut linked: Vec<u32> = linked.into_iter().map(|gi| self.groups[gi].gid).collect();
        linked.retain(|g| !opened.contains(g));
        (opened, linked)
    }

    /// Closes what an expansion opened; returns how many cards.
    fn collapse(&mut self, i: usize) -> usize {
        let e = self.expansions.remove(i);
        let mut closed = 0;
        for (gid, id) in &e.cards {
            let Some(gi) = self.by_gid(*gid) else {
                continue;
            };
            if !self.groups[gi].tabs.contains(id) {
                continue;
            }
            closed += 1;
            self.groups[gi].tabs.retain(|t| t != id);
            self.links.retain(|(a, b)| a != id && b != id);
            if self.groups[gi].tabs.is_empty() {
                self.groups.remove(gi);
            } else if self.groups[gi].active == *id {
                self.groups[gi].active = self.groups[gi].tabs[0].clone();
            }
        }
        self.links.retain(|l| !e.links.contains(l));
        closed
    }
}

/// Whether a card is shown: the privacy view shows its item, isolating
/// another card doesn't hide it, and it isn't a reviewed card while those
/// are hidden.
fn visible(d: &Data, c: &Canvas, g: &Group) -> bool {
    c.shows(d, &g.active)
        && !c.isolate.as_ref().is_some_and(|i| i.hides(g.gid))
        && !hides_reviewed(c, g)
}

/// Whether "Hide reviewed" hides card `g`: in review mode, when every tab
/// of it is reviewed (unchanged items, which have nothing to review, keep
/// their card), unless the reader opened one of them since or it is the
/// isolated card.
fn hides_reviewed(c: &Canvas, g: &Group) -> bool {
    use crate::review::{Mark, is_on, mark};
    c.hide_reviewed
        && is_on()
        && !c.isolate.as_ref().is_some_and(|i| i.focus == g.gid)
        && !g.tabs.iter().any(|t| c.kept.contains(t))
        && g.tabs.iter().all(|t| mark(t) == Some(Mark::Done))
}

/// Turns hiding reviewed cards on or off. Turned on, it hides every
/// reviewed card again, also those the reader opened since.
pub(super) fn toggle_hide_reviewed(app: &mut App) {
    let c = &mut app.s.canvas;
    c.hide_reviewed = !c.hide_reviewed;
    c.kept.clear();
    let n = c.groups.iter().filter(|g| hides_reviewed(c, g)).count();
    toast(&match (c.hide_reviewed, n) {
        (false, _) => "Showing reviewed cards again".to_string(),
        (true, 0) => "No card is reviewed yet: reviewed cards will be hidden".to_string(),
        (true, n) => format!("Hid {n} reviewed card{}", if n > 1 { "s" } else { "" }),
    });
    render(app);
}

/// Before opening `ids`: while reviewed cards are hidden, the reviewed
/// ones among them stay shown. Hiding never hides a card the reader asks
/// for. Items not reviewed yet aren't kept: reviewing them later, after
/// **Next ▸** or a click on their name opened them, hides their card.
pub(super) fn keep_reviewed(c: &mut Canvas, ids: &[String]) {
    use crate::review::{Mark, mark};
    if c.hide_reviewed {
        c.kept.extend(
            ids.iter()
                .filter(|id| mark(id) == Some(Mark::Done))
                .cloned(),
        );
    }
}

/// After a review mark changed, or review mode was turned on or off:
/// shows which cards are reviewed on the minimap, and while reviewed
/// cards are hidden, hides a card just reviewed (or shows one again).
pub fn marks_changed() {
    minimap::show_marks();
    dom::raf(|| {
        crate::with_app(|app| {
            let d = app.d.clone();
            let c = &app.s.canvas;
            let rendered: BTreeSet<u32> = dom::query_all("#cards > .card[data-gid]")
                .iter()
                .filter_map(|el| dom::data(el, "gid")?.parse().ok())
                .collect();
            let shown: BTreeSet<u32> = c
                .groups
                .iter()
                .filter(|g| visible(&d, c, g))
                .map(|g| g.gid)
                .collect();
            if rendered == shown {
                // The count of hidden cards, or the button itself when
                // review mode was turned on or off.
                set_bar(&bar_html(&d, c));
                return;
            }
            let n = rendered.difference(&shown).count();
            render(app);
            if n > 0 {
                toast(&format!(
                    "Hid {n} reviewed card{}: \"Hide reviewed\" is on",
                    if n > 1 { "s" } else { "" }
                ));
            }
        });
    });
}

/// The change of item `id` as a class name: added, removed, changed or
/// unchanged, for the sketches of cards (see [`preview`] and [`minimap`]).
fn status_class(d: &Data, id: &str) -> &'static str {
    match d.item(id).map(|it| it.status) {
        Some(model::Status::Added) => "added",
        Some(model::Status::Removed) => "removed",
        Some(model::Status::Changed) => "changed",
        _ => "unchanged",
    }
}

/// A card's element, by its id: the canvas looks cards up for every edge
/// and on every layout pass, and an attribute selector scans the whole
/// page each time, which froze the canvas for minutes on a large PR.
fn card_el(gid: u32) -> Option<Element> {
    dom::by_id(&format!("card-{gid}"))
}

fn height_of(d: &Data, g: &Group) -> f64 {
    if let Some(el) = card_el(g.gid) {
        let (_, h) = dom::offset_size(&el);
        if h > 0.0 {
            return h;
        }
    }
    let it = d.item(&g.active);
    120.0
        + it.map_or(0.0, |it| it.info.sig.lines().count() as f64 * 18.0)
        + if it.is_some_and(|it| !it.info.docs.is_empty()) {
            40.0
        } else {
            0.0
        }
}

/// The width of a card: as rendered, else as set by the reader, else the
/// least default width.
fn width_of(g: &Group) -> f64 {
    if let Some(el) = card_el(g.gid) {
        let (w, _) = dom::offset_size(&el);
        if w > 0.0 {
            return w;
        }
    }
    g.w.unwrap_or(MIN_W)
}

/// Makes a rendered card as wide as the widest code it shows (signature,
/// source, code in docs), between [`MIN_W`] and [`MAX_W`], unless the
/// reader resized it. Called after each render and when a card shows more
/// code: an opened source view, unfolded lines.
///
/// Measured rather than computed from the text, since the code's font,
/// line numbers and the badges after names all take room.
fn fit_widths(cards: &[(Element, Option<f64>)]) {
    // All cards at their least width first, then all measured, so that the
    // page is laid out once.
    for (el, w) in cards {
        let w = w.map_or(MIN_W, |w| w.clamp(RESIZE_MIN, RESIZE_MAX));
        dom::set_style(el, "width", &format!("{w}px"));
    }
    let fits: Vec<Option<f64>> = cards
        .iter()
        .map(|(el, w)| {
            if w.is_some() {
                return None;
            }
            let more = dom::query_all_in(el, "pre, .sig, .sbs")
                .iter()
                .map(|b| b.scroll_width() - b.client_width())
                .max()
                .unwrap_or(0);
            let max = if dom::query_all_in(el, ".sbs")
                .iter()
                .any(|b| b.client_width() > 0)
            {
                MAX_SPLIT_W
            } else {
                MAX_W
            };
            (more > 0).then(|| (MIN_W + more as f64).min(max))
        })
        .collect();
    for ((el, _), w) in cards.iter().zip(fits) {
        if let Some(w) = w {
            dom::set_style(el, "width", &format!("{w}px"));
        }
    }
}

/// [`fit_widths`] for all rendered cards. Also called when a font has
/// loaded, since the code's font may arrive after the cards were rendered.
pub fn refit(c: &Canvas) {
    let rendered: Vec<(Element, Option<f64>)> = c
        .groups
        .iter()
        .filter_map(|g| Some((card_el(g.gid)?, g.w)))
        .collect();
    fit_widths(&rendered);
}

/// [`fit_widths`] for one card, after it shows more code.
fn fit_width(c: &Canvas, card: &Element) {
    let w = dom::data(card, "gid")
        .and_then(|g| g.parse::<u32>().ok())
        .and_then(|g| c.by_gid(g))
        .and_then(|gi| c.groups[gi].w);
    fit_widths(&[(card.clone(), w)]);
}

/// Moves a card down until it no longer overlaps another visible card.
fn free_spot(d: &Data, c: &Canvas, gi: usize, x: f64, mut y: f64) -> (f64, f64) {
    let h = height_of(d, &c.groups[gi]);
    let w = width_of(&c.groups[gi]);
    for _ in 0..80 {
        let hit = c.groups.iter().enumerate().find(|(i, o)| {
            *i != gi && visible(d, c, o) && {
                let oh = height_of(d, o);
                x < o.x + width_of(o) + 20.0
                    && x + w + 20.0 > o.x
                    && y < o.y + oh + 20.0
                    && y + h + 20.0 > o.y
            }
        });
        match hit {
            None => break,
            Some((_, o)) => y = o.y + height_of(d, o) + 30.0,
        }
    }
    (x, y)
}

fn place(d: &Data, c: &mut Canvas, gi: usize) {
    let (x, y) = free_spot(d, c, gi, c.groups[gi].x, c.groups[gi].y);
    c.groups[gi].x = x;
    c.groups[gi].y = y;
}

/// The items of the cards that the canvas shows, with the view it looks
/// from: what a new tab lays out again (see `nav::update_view_links`).
pub fn shown_items(app: &App) -> Vec<String> {
    let c = &app.s.canvas;
    c.groups
        .iter()
        .filter(|g| visible(&app.d, c, g))
        .map(|g| g.active.clone())
        .collect()
}

/// The card of item `id` as the canvas would show it, looking from
/// `scope`, for a view outside the canvas (see [`crate::calls`]). `full`
/// shows an unchanged item's docs and source, not only its signature.
pub fn card_html_for(d: &Data, scope: &str, id: &str, full: bool) -> String {
    let mut c = Canvas::new(Some(scope.to_string()));
    let gi = c.add_group(id, 0.0, 0.0);
    if full {
        c.groups[gi].expanded.insert(id.to_string());
    }
    card_html(d, &c, &c.groups[gi])
}

/// Like [`card_html_for`] with everything shown, also the source.
pub fn whole_card_html(d: &Data, scope: &str, id: &str) -> String {
    let mut c = Canvas::new(Some(scope.to_string()));
    let gi = c.add_group(id, 0.0, 0.0);
    c.groups[gi].expanded.insert(id.to_string());
    c.groups[gi].open_src.insert(id.to_string(), true);
    card_html(d, &c, &c.groups[gi])
}

/// The privacy view's menu: off, or the module to look from. It offers
/// the modules of the open cards and the modules around them.
fn privacy_picker(d: &Data, c: &Canvas) -> String {
    let mut mods: BTreeSet<String> = c
        .groups
        .iter()
        .flat_map(|g| &g.tabs)
        .filter_map(|t| d.item(t))
        .flat_map(|it| d.mod_chain(d.mod_of(it)))
        .collect();
    if let Some(s) = &c.scope {
        mods.extend(d.mod_chain(s));
    }
    let options: String = mods
        .iter()
        .map(|m| {
            format!(
                r#"<option value="{}"{}>from {}</option>"#,
                esc(m),
                if c.scope.as_ref() == Some(m) {
                    " selected"
                } else {
                    ""
                },
                esc(&d.mod_label(m))
            )
        })
        .collect();
    format!(
        r#"<label class="privacy-pick" title="Show only the cards of items that code in the chosen module can name, under Rust's privacy rules"><span>Privacy view</span> <select id="cv-scope"><option value="">off: all cards</option>{options}</select></label>"#
    )
}

/// Sets the module the privacy view looks from, or turns it off.
pub fn set_privacy_view(app: &mut App, scope: Option<String>) {
    match &scope {
        Some(m) => toast(&format!(
            "Privacy view: viewing from {}",
            app.d.mod_label(m)
        )),
        None => toast("Privacy view off: all cards are shown"),
    }
    app.s.canvas.scope = scope;
    render(app);
}

thread_local! {
    static BAR_OBSERVER: std::cell::OnceCell<Option<web_sys::ResizeObserver>> =
        const { std::cell::OnceCell::new() };
}

/// Shows `html` in the canvas toolbar, and marks the toolbar `tight` while
/// its controls don't fit, also after it changes width: then the style
/// sheet puts what is needed most first.
fn set_bar(html: &str) {
    use wasm_bindgen::JsCast;
    dom::set_html("canvas-bar", html);
    let Some(bar) = dom::by_id("canvas-bar") else {
        return;
    };
    BAR_OBSERVER.with(|o| {
        o.get_or_init(|| {
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(fit_bar);
            let o = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()).ok()?;
            cb.forget();
            // The border box, which `fit_bar` doesn't change: its padding
            // changes the content box, which would notify the observer
            // again from its own callback.
            let opts = web_sys::ResizeObserverOptions::new();
            opts.set_box(web_sys::ResizeObserverBoxOptions::BorderBox);
            o.observe_with_options(&bar, &opts);
            Some(o)
        });
    });
    fit_bar();
}

/// Marks the canvas toolbar `tight` if its controls are wider than it, in
/// their usual order.
fn fit_bar() {
    let Some(bar) = dom::by_id("canvas-bar") else {
        return;
    };
    dom::toggle_class(&bar, "tight", false);
    let over = bar.scroll_width() > bar.client_width();
    dom::toggle_class(&bar, "tight", over);
}

/// The canvas toolbar.
fn bar_html(d: &Data, c: &Canvas) -> String {
    let hidden = c.groups.iter().filter(|g| !c.shows(d, &g.active)).count();
    let reviewed_hidden = c.groups.iter().filter(|g| hides_reviewed(c, g)).count();
    format!(
        r#"<button id="cv-undo" title="Undo the last change to the cards (Ctrl+Z)"{undo}>{}Undo</button>{}{}{}
        <span class="sep"></span>
        <button id="cv-arrange-calls" title="Lay cards out by calls: callers left of what they call">Arrange by calls</button>
        <button id="cv-arrange" title="Lay cards out inside their modules">Arrange by module</button>
        <button id="cv-frames" class="{}" title="Draw module boundaries (lays the cards out by module if the frames would overlap)">Module frames</button>{}
        <span class="cv-zoom"><button id="cv-zoom-out" title="Zoom out (Ctrl+wheel, or pinch)" aria-label="Zoom out">−</button><button id="cv-zoom-reset" title="The zoom of the canvas. Click for 100%">{zoom}%</button><button id="cv-zoom-in" title="Zoom in (Ctrl+wheel, or pinch)" aria-label="Zoom in">+</button></span>
        <button id="cv-fit" title="Zoom out until every card is in view">Fit</button>
        <button id="cv-clear">Clear</button>"#,
        crate::icons::UNDO,
        privacy_picker(d, c),
        if hidden > 0 {
            format!(
                r#"<span class="chip" title="Not visible from the module the privacy view looks from">{hidden} card{} hidden</span>"#,
                if hidden > 1 { "s" } else { "" }
            )
        } else {
            String::new()
        },
        isolate::bar_html(d, c),
        if c.frames { "on" } else { "" },
        if crate::review::is_on() {
            format!(
                r#"<button id="cv-hide-reviewed" class="{}" title="Hide the cards of reviewed items, to see what is left to review. A reviewed item you open stays shown">Hide reviewed{}</button>"#,
                if c.hide_reviewed { "on" } else { "" },
                if reviewed_hidden > 0 {
                    format!(" <span class=\"n\">{reviewed_hidden}</span>")
                } else {
                    String::new()
                },
            )
        } else {
            String::new()
        },
        zoom = (c.pan.k * 100.0).round(),
        undo = if c.history.is_empty() {
            " disabled"
        } else {
            ""
        },
    )
}

pub fn render(app: &mut App) {
    // The isolated card was closed, or all cards replaced: the others
    // show again, and `end` renders them.
    if let Some(i) = &app.s.canvas.isolate
        && app.s.canvas.by_gid(i.focus).is_none()
    {
        isolate::end(app);
        return;
    }
    let d = app.d.clone();
    let c = &app.s.canvas;
    set_bar(&bar_html(&d, c));
    let cards: String = c
        .groups
        .iter()
        .filter(|g| visible(&d, c, g))
        .map(|g| card_html(&d, c, g))
        .collect();
    let scrolled = tab_scrolls();
    dom::set_html("cards", &cards);
    refit(c);
    restore_tab_scrolls(&scrolled);
    reflow::observe_cards();
    let any = c.groups.iter().any(|g| visible(&d, c, g));
    dom::set_html(
        "canvas-empty",
        if any {
            ""
        } else {
            "<div>Nothing on the canvas yet.<br>Open items from the <b>Overview</b> or a <b>module page</b>, or use <b>Add to canvas…</b> in the header.<br>Click any name in a card to place its item next to it.</div>"
        },
    );
    apply_pan(c);
    mark_on_canvas(app);
    // The sidebar's outline marks which items have a card.
    if app.s.view == crate::View::Canvas {
        crate::pages::render_sidebar(app);
    }
    draw_soon(false);
    dom::raf(|| {
        crate::with_app(|app| mark_on_canvas(app));
    });
}

/// How far the tabs of each card are scrolled sideways, by card.
fn tab_scrolls() -> BTreeMap<String, i32> {
    dom::query_all("#cards .card-tabs")
        .into_iter()
        .filter_map(|t| {
            let gid = dom::data(&dom::closest(&t, ".card")?, "gid")?;
            Some((gid, t.scroll_left()))
        })
        .collect()
}

/// After the cards were rendered again: scrolls their tabs back to where
/// they were, and as far as needed to show the active one.
fn restore_tab_scrolls(scrolled: &BTreeMap<String, i32>) {
    for active in dom::query_all("#cards .card-tab.active") {
        let Some(tabs) = dom::closest(&active, ".card-tabs") else {
            continue;
        };
        let before = dom::closest(&tabs, ".card")
            .and_then(|c| dom::data(&c, "gid"))
            .and_then(|gid| scrolled.get(&gid).copied());
        if let Some(left) = before {
            tabs.set_scroll_left(left);
        }
        // On screen, so scaled by the zoom.
        let (t, a) = (
            tabs.get_bounding_client_rect(),
            active.get_bounding_client_rect(),
        );
        if t.width() == 0.0 {
            // The canvas is not shown.
            continue;
        }
        let k = t.width() / dom::offset_size(&tabs).0;
        let by = if a.left() < t.left() {
            a.left() - t.left()
        } else {
            (a.right() - t.right()).max(0.0).min(a.left() - t.left())
        };
        if by != 0.0 {
            let by = by / k;
            let by = if by < 0.0 { by.floor() } else { by.ceil() };
            tabs.set_scroll_left(tabs.scroll_left() + by as i32);
        }
    }
}

thread_local! {
    /// A draw of the connectors waiting for the next frame, and whether
    /// the view is fit to the cards first: see [`draw_soon`].
    static DRAW_SOON: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Draws the connectors in the next frame, when the cards are laid out,
/// after fitting the view to the cards if `fit`. Asked for more than once
/// until then, it draws once: opening a call graph renders the cards and
/// fits the view, and each draw takes about a second for a few hundred
/// cards.
pub(super) fn draw_soon(fit: bool) {
    let fit = fit || DRAW_SOON.get() == Some(true);
    if DRAW_SOON.replace(Some(fit)).is_some() {
        return;
    }
    dom::raf(|| {
        let fit = DRAW_SOON.take() == Some(true);
        crate::with_app(|app| {
            if fit {
                layout::fit_now(app);
            }
            draw_edges(app);
        });
    });
}

/// Moves the rendered cards to where their groups are now, as rendering
/// them again would.
pub(super) fn move_cards(c: &Canvas) {
    for g in &c.groups {
        if let Some(el) = card_el(g.gid) {
            dom::set_style(&el, "left", &format!("{}px", g.x));
            dom::set_style(&el, "top", &format!("{}px", g.y));
        }
    }
}

pub fn apply_pan(c: &Canvas) {
    if let Some(world) = dom::by_id("world") {
        dom::set_style(
            &world,
            "transform",
            &format!("translate({}px, {}px) scale({})", c.pan.x, c.pan.y, c.pan.k),
        );
        // Zoomed out too far to read a card, each card shows its name and
        // each module frame its label at a fixed size on screen, which
        // the style sheet works out from the zoom.
        dom::set_style(&world, "--k", &c.pan.k.to_string());
        dom::toggle_class(&world, "far", zoom::far(c.pan.k));
    }
    // The toolbar shows the zoom, whatever changed it.
    if let Some(b) = dom::by_id("cv-zoom-reset") {
        b.set_text_content(Some(&format!("{}%", (c.pan.k * 100.0).round())));
    }
    minimap::view(c);
    // After the minimap, whose size can change with the view: the tags
    // leave it free.
    border::draw(c.pan);
}

/// Highlights names that refer to items already on the canvas.
fn mark_on_canvas(app: &App) {
    let d = &app.d;
    let c = &app.s.canvas;
    let on: BTreeSet<&str> = c
        .groups
        .iter()
        .filter(|g| visible(d, c, g))
        .map(|g| g.active.as_str())
        .collect();
    let actives: HashMap<u32, &str> = c
        .groups
        .iter()
        .map(|g| (g.gid, g.active.as_str()))
        .collect();
    for a in dom::query_all("#cards a.ref[data-id]") {
        let id = dom::data(&a, "id").unwrap_or_default();
        let own = dom::closest(&a, ".card")
            .and_then(|card| dom::data(&card, "gid"))
            .and_then(|g| g.parse::<u32>().ok())
            .and_then(|g| actives.get(&g).copied());
        dom::toggle_class(
            &a,
            "on-canvas",
            on.contains(id.as_str()) && own != Some(id.as_str()),
        );
    }
}

/// The items that have a card (as any of its tabs), also those hidden by
/// the privacy view.
pub fn items_on_canvas(app: &App) -> Vec<String> {
    app.s
        .canvas
        .groups
        .iter()
        .flat_map(|g| g.tabs.iter().cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{self, Verdict::Approve};
    use model::{Output, Status};

    fn data() -> Data {
        let item = |id: &str, status| {
            let mut it = Item::default();
            it.info.id = id.into();
            it.info.module = "c".into();
            it.info.kind = model::Kind::Fn;
            it.status = status;
            (it.info.id.clone(), it)
        };
        Data::new(Output {
            meta: Default::default(),
            crates: vec!["c".into()],
            items: [
                item("c::done", Status::Added),
                item("c::open", Status::Added),
                item("c::same", Status::Unchanged),
            ]
            .into_iter()
            .collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn shown(d: &Data, c: &Canvas) -> Vec<String> {
        c.groups
            .iter()
            .filter(|g| visible(d, c, g))
            .map(|g| g.tabs.join("+"))
            .collect()
    }

    #[test]
    fn hide_reviewed_hides_only_cards_whose_tabs_are_all_reviewed() {
        let d = data();
        review::set_for_test(&d, &[("c::done", Approve)]);
        let mut c = Canvas::new(None);
        for id in ["c::done", "c::open", "c::same"] {
            c.add_group(id, 0.0, 0.0);
        }
        // A card with a reviewed tab and one left to review.
        let gi = c.add_group("c::done", 0.0, 0.0);
        c.groups[gi].tabs.push("c::open".into());
        let all = ["c::done", "c::open", "c::same", "c::done+c::open"];
        assert_eq!(shown(&d, &c), all);
        c.hide_reviewed = true;
        // Unchanged items have nothing to review: their cards stay.
        assert_eq!(shown(&d, &c), ["c::open", "c::same", "c::done+c::open"]);
        // An item the reader opens again stays shown.
        keep_reviewed(&mut c, &["c::done".to_string()]);
        assert_eq!(shown(&d, &c), all);
        c.kept.clear();
        // One opened before it was reviewed (by Next, say) is hidden once
        // it is reviewed.
        keep_reviewed(&mut c, &["c::open".to_string()]);
        review::set_for_test(&d, &[("c::done", Approve), ("c::open", Approve)]);
        assert_eq!(shown(&d, &c), ["c::same"]);
        review::set_for_test(&d, &[("c::done", Approve)]);
        // The isolated card stays shown too.
        c.isolate = Some(Isolate::for_test(c.groups[0].gid));
        assert_eq!(shown(&d, &c), all);
        c.isolate = None;
        // Out of review mode, nothing is hidden.
        review::set_on_for_test(false);
        assert_eq!(shown(&d, &c), all);
    }
}
