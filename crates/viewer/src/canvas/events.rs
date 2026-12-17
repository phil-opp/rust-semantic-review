//! Clicks, drags, wheel and toggle events on the canvas.

use super::{
    Canvas, Drag, RESIZE_MAX, RESIZE_MIN, apply_pan, card_el,
    edges::draw_edges,
    layout::{arrange_by_calls, arrange_by_module, fit_view},
    minimap,
    open::{Related, close_tab, expand, follow, go_to_end, members_as_tabs},
    place, render, set_privacy_view, visible, zoom,
};
use crate::data::within;
use crate::{App, View, dom, toast};
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent, WheelEvent};

/// How long a finger rests on a card's header before the card follows it.
const HOLD_MS: i32 = 450;
/// How far a finger may move, in pixels, and still count as resting (or,
/// when lifted, as a tap rather than a pan).
pub(super) const SLOP: f64 = 10.0;

/// A finger resting on what a mouse would drag right away: a card's
/// header or a module frame. On a touch screen a drag there pans the view
/// like anywhere else, so that moving the view doesn't move cards by
/// accident; a card or frame follows the finger only after it rested for
/// [`HOLD_MS`].
pub struct Hold {
    pointer: i32,
    what: Lift,
    sx: f64,
    sy: f64,
}

#[derive(Clone)]
enum Lift {
    Card(u32),
    Frame(String),
}

/// Handles a click inside the canvas, at `at` (client coordinates).
/// Returns whether it was consumed.
pub fn on_click(app: &mut App, el: &Element, at: (f64, f64)) -> bool {
    // The label of a call through an item without a card: opens that
    // item's card next to the caller's.
    if let Some(tag) = dom::closest(el, "[data-via]") {
        let via = dom::data(&tag, "via").unwrap_or_default();
        let from = dom::data(&tag, "from");
        crate::nav::jump(app, |app| {
            super::open(app, &via, from.as_deref(), false);
            Some(via)
        });
        return true;
    }
    // The tag of a connector that leaves the view: goes to the card at its
    // other end.
    let tag = dom::closest(el, "[data-tag-gid]");
    for t in dom::query_all("#edge-tags .open") {
        if Some(&t) != tag.as_ref() {
            dom::toggle_class(&t, "open", false);
        }
    }
    if let Some(tag) = tag {
        // A tag shrunk to its arrow shows its name first, on a screen
        // without hover.
        if tag.class_list().contains("compact")
            && !tag.class_list().contains("open")
            && super::border::no_hover()
        {
            dom::toggle_class(&tag, "open", true);
            return true;
        }
        let gid = dom::data(&tag, "tag-gid").and_then(|g| g.parse::<u32>().ok());
        let end: Vec<f64> = dom::data(&tag, "tag-end")
            .unwrap_or_default()
            .split(',')
            .filter_map(|v| v.parse().ok())
            .collect();
        if let (Some(gid), &[x, y]) = (gid, end.as_slice()) {
            crate::nav::jump(app, |app| go_to_end(app, gid, (x, y)));
        }
        return true;
    }
    // A connector: jumps to its other end.
    if let Some(hit) = dom::closest(el, ".edge-hit") {
        crate::nav::jump(app, |app| follow(app, &hit, at));
        return true;
    }
    let gid = dom::closest(el, ".card")
        .and_then(|c| dom::data(&c, "gid"))
        .and_then(|g| g.parse::<u32>().ok());
    if let Some(x) = dom::closest(el, "[data-close]")
        && let Some(gi) = gid.and_then(|g| app.s.canvas.by_gid(g))
    {
        close_tab(app, gi, &dom::data(&x, "close").unwrap_or_default());
        render(app);
        return true;
    }
    if let Some(t) = dom::closest(el, "[data-tab]")
        && let Some(gi) = gid.and_then(|g| app.s.canvas.by_gid(g))
    {
        app.s.canvas.groups[gi].active = dom::data(&t, "tab").unwrap_or_default();
        render(app);
        return true;
    }
    if let Some(b) = dom::closest(el, "[data-act]")
        && let Some(gi) = gid.and_then(|g| app.s.canvas.by_gid(g))
    {
        let id = app.s.canvas.groups[gi].active.clone();
        match dom::data(&b, "act").as_deref() {
            Some(act) if let Some(kind) = Related::of_act(act) => expand(app, &id, kind),
            Some("tabs") => members_as_tabs(app, &id),
            Some("isolate") => {
                let gid = app.s.canvas.groups[gi].gid;
                super::isolate::toggle(app, gid);
            }
            Some("expand") => {
                app.s.canvas.groups[gi].expanded.insert(id);
                render(app);
            }
            Some("fold") => {
                app.s.canvas.groups[gi].expanded.remove(&id);
                render(app);
            }
            Some("drill") => set_privacy_view(app, Some(id)),
            Some("page") => {
                app.s.module = id;
                crate::set_view(app, View::Module);
            }
            Some("detach") => {
                let d = app.d.clone();
                let c = &mut app.s.canvas;
                let g = &mut c.groups[gi];
                g.tabs.retain(|t| *t != id);
                g.active = g.tabs[0].clone();
                let (x, y) = (g.x + super::width_of(g) + 60.0, g.y);
                let ni = c.add_group(&id, x, y);
                place(&d, c, ni);
                render(app);
            }
            _ => return false,
        }
        return true;
    }
    match el
        .closest("button")
        .ok()
        .flatten()
        .map(|b| b.id())
        .as_deref()
    {
        Some("cv-arrange") => {
            arrange_by_module(app);
            fit_view();
        }
        Some("cv-arrange-calls") => {
            arrange_by_calls(app);
            fit_view();
        }
        Some("cv-frames") => {
            app.s.canvas.frames = !app.s.canvas.frames;
            // Cards laid out by calls: their modules' frames would run
            // across each other.
            if app.s.canvas.frames && super::open::frames_clash_now(app) {
                arrange_by_module(app);
                fit_view();
            }
            render(app);
        }
        Some("cv-hide-reviewed") => super::toggle_hide_reviewed(app),
        Some("cv-fit") => fit_view(),
        Some("mm-hide") => minimap::set_hidden(app, true),
        Some("mm-show") => minimap::set_hidden(app, false),
        Some("cv-zoom-in") => super::zoom::zoom_by(app, super::zoom::BUTTON_STEP),
        Some("cv-zoom-out") => super::zoom::zoom_by(app, 1.0 / super::zoom::BUTTON_STEP),
        Some("cv-zoom-reset") => {
            let k = app.s.canvas.pan.k;
            super::zoom::zoom_by(app, 1.0 / k);
        }
        Some("cv-clear") => {
            app.s.canvas.groups.clear();
            app.s.canvas.links.clear();
            app.s.canvas.expansions.clear();
            render(app);
            toast("Cleared the canvas (Undo brings the cards back)");
        }
        Some("cv-undo") => super::undo(app),
        Some("cv-show-all") => {
            super::isolate::end(app);
            toast("Showing all cards again");
        }
        _ => return false,
    }
    true
}

/// Whether a click ends a touch that moved the view (or a card) rather
/// than tapped: then it shouldn't also open or press what it started on.
pub fn swallow_click(app: &mut App) -> bool {
    std::mem::take(&mut app.s.canvas.panned)
}

/// Starts dragging a card (by its header or tabs) or panning the canvas.
pub fn on_pointer_down(app: &mut App, el: &Element, ev: &PointerEvent) -> bool {
    if minimap::press(app, el, ev) {
        return true;
    }
    if dom::closest(el, "#viewport").is_none() {
        return false;
    }
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    let far = zoom::far(app.s.canvas.pan.k);
    zoom::on_press(zoom_target(el, ev, x, y, far), ev);
    TEXT_PRESS.set(None);
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    if ev.pointer_type() != "touch" || c.touches.is_empty() {
        c.panned = false;
    }
    if ev.pointer_type() == "touch" {
        c.touches.retain(|t| t.0 != ev.pointer_id());
        c.touches.push((ev.pointer_id(), x, y));
        if c.touches.len() > 1 {
            zoom::cancel_press();
            c.panned = true;
            c.hold = None;
            // A second finger turns panning into a pinch.
            if matches!(c.drag, None | Some(Drag::Pan { .. }))
                && let Some((d0, mx, my)) = pinch_geometry(&c.touches)
            {
                ev.prevent_default();
                c.drag = Some(Drag::Pinch {
                    d0,
                    mx,
                    my,
                    pan: c.pan,
                });
            }
            return true;
        }
    }
    // The middle mouse button moves the view from anywhere, also from text
    // (but not from a link, which it opens in a new tab).
    if ev.pointer_type() == "mouse" && ev.button() == 1 && dom::closest(el, "a").is_none() {
        ev.prevent_default();
        start_pan(c, x, y);
        return true;
    }
    if let Some(card) = dom::closest(el, ".card-rs").and_then(|h| dom::closest(&h, ".card"))
        && let Some(gid) = dom::data(&card, "gid").and_then(|g| g.parse::<u32>().ok())
    {
        // The right edge: resizes the card right away, also on a touch
        // screen, where the handle is wider.
        ev.prevent_default();
        c.hold = None;
        c.sideways = None;
        c.drag = Some(Drag::Resize {
            gid,
            sx: x,
            w0: dom::offset_size(&card).0,
        });
        if let Some(vp) = dom::by_id("viewport") {
            dom::toggle_class(&vp, "resizing", true);
        }
        return true;
    }
    let lift = if let Some(frame) = dom::closest(el, "[data-frame]") {
        Some(Lift::Frame(dom::data(&frame, "frame").unwrap_or_default()))
    } else if let Some(card) = dom::closest(el, ".card") {
        // Cards are moved by their header, tabs, location line, footer, or
        // border; not by code or text, which can be selected.
        let handle = el == &card
            || dom::closest(el, ".card-h, .card-tabs, .card-loc").is_some()
            || el
                .matches(".card-foot, .card-acts, .card-rv")
                .unwrap_or(false);
        let control = dom::closest(el, "[data-close], button, a, input, textarea").is_some();
        let gid = dom::data(&card, "gid").and_then(|g| g.parse::<u32>().ok());
        match gid {
            Some(gid) if handle && !control => Some(Lift::Card(gid)),
            // On a touch screen, a finger on the rest of a card (its code,
            // a button) pans the view; with a mouse, a press on text
            // selects it and a press on a control clicks it, and a press
            // anywhere else (next to a paragraph, after the end of a line
            // of code, on the line numbers) pans the view like the
            // background.
            _ if ev.pointer_type() == "touch" => None,
            _ => match spot_at(el, x, y, far) {
                Some(Spot::Pan) => None,
                Some(Spot::Text) => {
                    arm_text_press(ev, x, y);
                    return false;
                }
                None => return false,
            },
        }
    } else {
        None
    };
    if ev.pointer_type() == "touch" {
        start_pan(c, x, y);
        c.sideways = sideways_box(el).map(|b| {
            let left = b.scroll_left() as f64;
            (b, left, None)
        });
        if let Some(what) = lift {
            c.hold = Some(Hold {
                pointer: ev.pointer_id(),
                what,
                sx: x,
                sy: y,
            });
            let pointer = ev.pointer_id();
            dom::timeout(HOLD_MS, move || {
                crate::with_app(|app| lift_held(app, pointer));
            });
        }
        return true;
    }
    match lift {
        Some(what) => {
            ev.prevent_default();
            start_lift(c, &d, what, x, y);
        }
        None => {
            // Not a text selection.
            ev.prevent_default();
            start_pan(c, x, y);
            // As with a finger: a mostly sideways drag on code that is
            // wider than its card scrolls the code.
            c.sideways = sideways_box(el).map(|b| {
                let left = b.scroll_left() as f64;
                (b, left, None)
            });
        }
    }
    true
}

/// What a mouse press on a card's content does, where it does neither
/// lift the card nor press a control.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    /// On text: selects it.
    Text,
    /// Next to text: moves the view.
    Pan,
}

/// What can be pressed in a card: a press there is left to it.
const CONTROLS: &str =
    "[data-close], button, a, input, textarea, select, summary, label, [data-unfold], .hunk-rv";

/// What a mouse press at `x`, `y` on `el` does, if `el` is a card's
/// content and not one of its controls or a scroll bar. Zoomed out too
/// `far` to read, text moves the view too.
fn spot_at(el: &Element, x: f64, y: f64, far: bool) -> Option<Spot> {
    if code_block(el).is_some() {
        return Some(if far || beside_code(el, x, y) {
            Spot::Pan
        } else {
            Spot::Text
        });
    }
    dom::closest(el, ".card")?;
    if dom::closest(el, CONTROLS).is_some() || on_scrollbar(el, x, y) {
        return None;
    }
    if far {
        return Some(Spot::Pan);
    }
    // The pointer is on `el` itself and not on an element in it, so only
    // `el`'s own text can be under it.
    let kids = el.child_nodes();
    let own_text = (0..kids.length())
        .filter_map(|i| kids.get(i))
        .filter(|n| n.node_type() == web_sys::Node::TEXT_NODE)
        .any(|n| text_node_at(&n, x, y));
    Some(if own_text { Spot::Text } else { Spot::Pan })
}

/// The card a press at `x`, `y` on `el` may zoom to, as half of a double
/// click: anywhere on a card except its controls and its right edge (where
/// a double click resets its width), and with a mouse, where text can be
/// read, except on text, where a double click selects a word.
fn zoom_target(el: &Element, ev: &PointerEvent, x: f64, y: f64, far: bool) -> Option<u32> {
    let card = dom::closest(el, "#cards .card")?;
    if dom::closest(el, CONTROLS).is_some() || dom::closest(el, ".card-rs").is_some() {
        return None;
    }
    let on_text = ev.pointer_type() == "mouse"
        && dom::closest(el, ".card-h").is_none()
        && spot_at(el, x, y, far) == Some(Spot::Text);
    if on_text {
        return None;
    }
    dom::data(&card, "gid").and_then(|g| g.parse().ok())
}

/// How long the mouse has to rest on text before a drag selects the text
/// rather than moving the view, in milliseconds.
const SELECT_MS: f64 = 300.0;

/// A mouse press on a card's text: pointer id, position and time.
#[derive(Clone, Copy)]
struct TextPress {
    pointer: i32,
    x: f64,
    y: f64,
    t: f64,
}

thread_local! {
    /// The press on text that a quick drag turns into moving the view.
    static TEXT_PRESS: std::cell::Cell<Option<TextPress>> = const { std::cell::Cell::new(None) };
    /// The last press on text, to tell the second press of a double click.
    static LAST_TEXT_PRESS: std::cell::Cell<Option<TextPress>> = const { std::cell::Cell::new(None) };
    static HINTED_SELECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A mouse press on text starts selecting it, as usual. But a drag that
/// starts right away moves the view instead (see [`text_drag_pans`]), so
/// that the view can be moved from anywhere without selecting text by
/// accident. Not with Shift, which extends a selection, nor on the second
/// press of a double click, whose drag selects word by word.
fn arm_text_press(ev: &PointerEvent, x: f64, y: f64) {
    let press = TextPress {
        pointer: ev.pointer_id(),
        x,
        y,
        t: js_sys::Date::now(),
    };
    let second = LAST_TEXT_PRESS.replace(Some(press)).is_some_and(|p| {
        press.t - p.t < 500.0 && (press.x - p.x).hypot(press.y - p.y) < 2.0 * SLOP
    });
    if ev.button() == 0 && !ev.shift_key() && !second {
        TEXT_PRESS.set(Some(press));
    }
}

/// When the mouse moves with a press on text: whether it moved away within
/// [`SELECT_MS`], which turns the press into moving the view. The text
/// the press started to select is unselected again.
fn text_drag_pans(c: &mut Canvas, ev: &PointerEvent, x: f64, y: f64) -> bool {
    let Some(press) = TEXT_PRESS.get() else {
        return false;
    };
    if press.pointer != ev.pointer_id() || ev.buttons() & 1 == 0 {
        TEXT_PRESS.set(None);
        return false;
    }
    if (x - press.x).hypot(y - press.y) <= SLOP {
        return false;
    }
    TEXT_PRESS.set(None);
    if js_sys::Date::now() - press.t >= SELECT_MS {
        return false;
    }
    if let Ok(Some(sel)) = dom::window().get_selection() {
        let _ = sel.remove_all_ranges();
    }
    start_pan(c, press.x, press.y);
    if !HINTED_SELECT.with(|h| h.replace(true)) {
        toast("Dragging moves the view. To select text, rest the mouse on it for a moment first");
    }
    true
}

/// The code block (signature, source, side-by-side diff) around `el` in a
/// card, if `el` is one of its lines or line numbers, or the block itself.
fn code_block(el: &Element) -> Option<Element> {
    let block = dom::closest(el, "#cards pre, #cards .sig, #cards .sbs")?;
    let on_line =
        el == &block || dom::closest(el, ".ln, .no").is_some_and(|l| block.contains(Some(&l)));
    // Not on what is clickable in a block: links, unfold rows, review bars.
    let control = dom::closest(el, "a, button, [data-unfold], .hunk-rv").is_some();
    (on_line && !control).then_some(block)
}

/// Whether the pointer at `x`, `y` is on a code block's empty space or line
/// numbers rather than on its text.
fn beside_code(el: &Element, x: f64, y: f64) -> bool {
    let Some(block) = code_block(el) else {
        return false;
    };
    // The block's own scroll bar scrolls the code, as usual.
    if on_scrollbar(&block, x, y) {
        return false;
    }
    let line = dom::closest(el, ".ln").unwrap_or(block);
    !text_at(&line, x, y)
}

/// Whether `x`, `y` is on a scroll bar of `el`: below or right of its
/// content and padding, but inside its border box.
fn on_scrollbar(el: &Element, x: f64, y: f64) -> bool {
    let r = el.get_bounding_client_rect();
    let left = r.left() + el.client_left() as f64;
    let top = r.top() + el.client_top() as f64;
    let inside = x >= r.left() && x <= r.right() && y >= r.top() && y <= r.bottom();
    inside && (y >= top + el.client_height() as f64 || x >= left + el.client_width() as f64)
}

/// Whether text of `el` (not its line numbers or sign) is at `x`, `y`,
/// give or take a few pixels.
fn text_at(el: &Element, x: f64, y: f64) -> bool {
    let mut stack: Vec<web_sys::Node> = vec![el.clone().into()];
    while let Some(n) = stack.pop() {
        if n.node_type() == web_sys::Node::TEXT_NODE {
            if text_node_at(&n, x, y) {
                return true;
            }
            continue;
        }
        if let Some(e) = n.dyn_ref::<Element>()
            && e.matches(".lno, .sg").unwrap_or(false)
        {
            continue;
        }
        let kids = n.child_nodes();
        for i in 0..kids.length() {
            stack.extend(kids.get(i));
        }
    }
    false
}

/// Whether the text node `n` is at `x`, `y`, give or take a few pixels.
fn text_node_at(n: &web_sys::Node, x: f64, y: f64) -> bool {
    const SLACK: f64 = 3.0;
    let Ok(range) = dom::document().create_range() else {
        return true;
    };
    if range.select_node_contents(n).is_err() {
        return false;
    }
    let Some(rects) = range.get_client_rects() else {
        return false;
    };
    (0..rects.length())
        .filter_map(|i| rects.get(i))
        .any(|r| x >= r.left() - SLACK && x <= r.right() + SLACK && y >= r.top() && y <= r.bottom())
}

/// With a mouse over a card's content: the cursor shows whether a press
/// there selects text or moves the view.
fn hover_spot(el: &Element, x: f64, y: f64, far: bool) {
    thread_local! {
        static SPOT: std::cell::RefCell<Option<(Element, Spot)>> = const { std::cell::RefCell::new(None) };
    }
    // A code block has the text cursor from the style sheet, and is marked
    // as a whole where a press moves the view. Other content is marked
    // either way, on the element under the pointer.
    let block = code_block(el);
    let spot = spot_at(el, x, y, far)
        .filter(|s| block.is_none() || *s == Spot::Pan)
        .map(|s| (block.unwrap_or_else(|| el.clone()), s));
    SPOT.with(|s| {
        let mut s = s.borrow_mut();
        if *s != spot {
            if let Some((old, _)) = s.take() {
                dom::toggle_class(&old, "pan-spot", false);
                dom::toggle_class(&old, "text-spot", false);
            }
            if let Some((e, kind)) = &spot {
                let class = match kind {
                    Spot::Pan => "pan-spot",
                    Spot::Text => "text-spot",
                };
                dom::toggle_class(e, class, true);
            }
            *s = spot;
        }
    });
}

/// The box around `el` inside its card that is wider than it shows (code,
/// a side-by-side diff, tabs), which a sideways swipe scrolls.
fn sideways_box(el: &Element) -> Option<Element> {
    let mut cur = Some(el.clone());
    while let Some(e) = cur {
        if e.class_list().contains("card") {
            return None;
        }
        if e.scroll_width() > e.client_width()
            && e.matches("pre, .sig, .sbs, .card-tabs").unwrap_or(false)
        {
            return Some(e);
        }
        cur = e.parent_element();
    }
    None
}

fn start_pan(c: &mut super::Canvas, x: f64, y: f64) {
    c.hold = None;
    c.sideways = None;
    c.drag = Some(Drag::Pan {
        sx: x,
        sy: y,
        px: c.pan.x,
        py: c.pan.y,
    });
    if let Some(vp) = dom::by_id("viewport") {
        dom::toggle_class(&vp, "panning", true);
    }
}

/// Starts moving a card or a module frame's cards from pointer position
/// `x`, `y`.
fn start_lift(c: &mut super::Canvas, d: &crate::data::Data, what: Lift, x: f64, y: f64) {
    match what {
        Lift::Frame(m) => {
            let cards = c
                .groups
                .iter()
                .filter(|g| {
                    visible(d, c, g) && d.item(&g.active).is_some_and(|it| within(d.mod_of(it), &m))
                })
                .map(|g| (g.gid, g.x, g.y))
                .collect();
            c.drag = Some(Drag::Frame {
                sx: x,
                sy: y,
                cards,
            });
        }
        Lift::Card(gid) => {
            let Some(gi) = c.by_gid(gid) else { return };
            let g = &c.groups[gi];
            c.drag = Some(Drag::Card {
                gid,
                sx: x,
                sy: y,
                gx: g.x,
                gy: g.y,
            });
            if let Some(card) = card_el(gid) {
                dom::set_style(&card, "z-index", "10");
                dom::set_style(&card, "pointer-events", "none");
            }
        }
    }
}

thread_local! {
    static HINTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Says once how to move a card on a touch screen, the first time a
/// swipe on a card's header pans the view instead.
fn hint_hold() {
    if !HINTED.with(|h| h.replace(true)) {
        toast("To move a card, hold its header for a moment, then drag");
    }
}

/// After a finger rested on a card's header or a frame for [`HOLD_MS`]:
/// from now on the card or frame follows the finger instead of the view.
fn lift_held(app: &mut App, pointer: i32) {
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let Some(hold) = c.hold.take_if(|h| h.pointer == pointer) else {
        return;
    };
    if !matches!(c.drag, Some(Drag::Pan { .. })) || c.touches.len() != 1 {
        return;
    }
    // The view moved by at most the slop; put it back where it was.
    if let Some(Drag::Pan { px, py, .. }) = c.drag {
        c.pan.x = px;
        c.pan.y = py;
        apply_pan(c);
    }
    if let Some(vp) = dom::by_id("viewport") {
        dom::toggle_class(&vp, "panning", false);
        dom::toggle_class(&vp, "lifting", true);
    }
    if let Lift::Card(gid) = hold.what
        && let Some(card) = card_el(gid)
    {
        dom::toggle_class(&card, "lifted", true);
    }
    start_lift(c, &d, hold.what, hold.sx, hold.sy);
    // A short buzz where supported, like a long press elsewhere.
    let _ = dom::window().navigator().vibrate_with_duration(15);
}

/// The card whose header is under the pointer, if the pointer is close
/// enough to the top to mean "drop here to merge into tabs".
fn drop_target(x: f64, y: f64, dragged: u32) -> Option<Element> {
    let under = dom::document().element_from_point(x as f32, y as f32)?;
    let card = dom::closest(&under, ".card")?;
    let gid = dom::data(&card, "gid")?.parse::<u32>().ok()?;
    (gid != dragged && y - card.get_bounding_client_rect().top() < 60.0).then_some(card)
}

/// The distance between the first two touch points, and their midpoint in
/// viewport coordinates.
fn pinch_geometry(touches: &[(i32, f64, f64)]) -> Option<(f64, f64, f64)> {
    let &[(_, x1, y1), (_, x2, y2), ..] = touches else {
        return None;
    };
    let r = dom::by_id("viewport")?.get_bounding_client_rect();
    let d = (x2 - x1).hypot(y2 - y1).max(1.0);
    Some((d, (x1 + x2) / 2.0 - r.left(), (y1 + y2) / 2.0 - r.top()))
}

pub fn on_pointer_move(app: &mut App, ev: &PointerEvent) {
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    let c = &mut app.s.canvas;
    if let Some(t) = c.touches.iter_mut().find(|t| t.0 == ev.pointer_id()) {
        (t.1, t.2) = (x, y);
    }
    match c.drag {
        Some(Drag::Card {
            gid,
            sx,
            sy,
            gx,
            gy,
        }) => {
            let Some(gi) = c.by_gid(gid) else { return };
            c.panned = true;
            let g = &mut c.groups[gi];
            g.x = gx + (x - sx) / c.pan.k;
            g.y = gy + (y - sy) / c.pan.k;
            if let Some(el) = card_el(gid) {
                dom::set_style(&el, "left", &format!("{}px", g.x));
                dom::set_style(&el, "top", &format!("{}px", g.y));
            }
            draw_edges(app);
            for el in dom::query_all(".card.hover-target") {
                dom::toggle_class(&el, "hover-target", false);
            }
            if let Some(target) = drop_target(x, y, gid) {
                dom::toggle_class(&target, "hover-target", true);
            }
        }
        Some(Drag::Resize { gid, sx, w0 }) => {
            let Some(gi) = c.by_gid(gid) else { return };
            c.panned = true;
            let w = (w0 + (x - sx) / c.pan.k).clamp(RESIZE_MIN, RESIZE_MAX);
            c.groups[gi].w = Some(w);
            if let Some(el) = card_el(gid) {
                dom::set_style(&el, "width", &format!("{w}px"));
            }
            draw_edges(app);
        }
        Some(Drag::Frame { sx, sy, ref cards }) => {
            let (dx, dy) = ((x - sx) / c.pan.k, (y - sy) / c.pan.k);
            for &(gid, gx, gy) in cards {
                let Some(gi) = c.by_gid(gid) else { continue };
                let g = &mut c.groups[gi];
                g.x = gx + dx;
                g.y = gy + dy;
                if let Some(el) = card_el(gid) {
                    dom::set_style(&el, "left", &format!("{}px", g.x));
                    dom::set_style(&el, "top", &format!("{}px", g.y));
                }
            }
            draw_edges(app);
        }
        Some(Drag::Pan { sx, sy, px, py }) => {
            if (x - sx).hypot(y - sy) > SLOP {
                if c.hold.take().is_some() {
                    hint_hold();
                }
                c.panned = true;
            }
            // A finger on code that is wider than its card: a mostly
            // sideways swipe scrolls the code, anything else the view.
            // (The browser can't do it: it would take over the touch from
            // the canvas.)
            if let Some((b, left, mode)) = &mut c.sideways {
                if mode.is_none() && (x - sx).hypot(y - sy) > SLOP {
                    *mode = Some((x - sx).abs() > (y - sy).abs());
                }
                if *mode == Some(true) {
                    b.set_scroll_left((*left - (x - sx)) as i32);
                    return;
                }
            }
            c.pan.x = px + x - sx;
            c.pan.y = py + y - sy;
            apply_pan(c);
        }
        Some(Drag::Map { ox, oy }) => minimap::move_to(c, x, y, ox, oy),
        Some(Drag::Pinch { d0, mx, my, pan }) => {
            let Some((d, nx, ny)) = pinch_geometry(&c.touches) else {
                return;
            };
            // The point that was under the fingers' midpoint stays under it.
            let k = (pan.k * d / d0).clamp(0.2, 2.0);
            c.pan.x = nx - (mx - pan.x) * k / pan.k;
            c.pan.y = ny - (my - pan.y) * k / pan.k;
            c.pan.k = k;
            apply_pan(c);
        }
        None => {
            if text_drag_pans(c, ev, x, y) {
                on_pointer_move(app, ev);
                return;
            }
            if ev.pointer_type() == "mouse"
                && ev.buttons() == 0
                && let Some(el) = dom::target_element(ev)
            {
                hover_spot(&el, x, y, zoom::far(c.pan.k));
                super::edges::hover(hovered(c, &el));
            }
        }
    }
}

/// What the mouse over `el` points at: a card, and if it is over the
/// card's pressed "calls", "callers", "used by" or "public API" button,
/// the cards that a click would close.
fn hovered(c: &Canvas, el: &Element) -> super::edges::Hover {
    let card = dom::closest(el, "#cards .card")
        .and_then(|card| dom::data(&card, "gid"))
        .and_then(|g| g.parse::<u32>().ok());
    let (opened, linked) = match (
        card.and_then(|g| c.by_gid(g)),
        dom::closest(el, "button.on[data-act]"),
    ) {
        (Some(gi), Some(b)) => match dom::data(&b, "act").as_deref().and_then(Related::of_act) {
            Some(kind) => c.expansion_cards(&c.groups[gi].active, kind),
            None => Default::default(),
        },
        _ => Default::default(),
    };
    super::edges::Hover {
        card,
        opened,
        linked,
    }
}

pub fn on_pointer_up(app: &mut App, ev: &PointerEvent) {
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    app.s.canvas.touches.retain(|t| t.0 != ev.pointer_id());
    app.s.canvas.hold = None;
    TEXT_PRESS.set(None);
    let double_click = zoom::on_release(ev);
    let Some(drag) = app.s.canvas.drag.take() else {
        return;
    };
    if let Drag::Map { .. } = drag {
        minimap::release(&app.s.canvas);
        return;
    }
    if let Some(vp) = dom::by_id("viewport") {
        dom::toggle_class(&vp, "panning", false);
        dom::toggle_class(&vp, "lifting", false);
        dom::toggle_class(&vp, "resizing", false);
    }
    for el in dom::query_all(".card.lifted") {
        dom::toggle_class(&el, "lifted", false);
    }
    for el in dom::query_all(".card.hover-target") {
        dom::toggle_class(&el, "hover-target", false);
    }
    if let Drag::Card { gid, .. } = drag {
        // Look for a drop target while the dragged card ignores the pointer.
        let target = drop_target(x, y, gid)
            .and_then(|t| dom::data(&t, "gid"))
            .and_then(|g| g.parse::<u32>().ok());
        let c = &mut app.s.canvas;
        if let (Some(tgid), Some(si)) = (target, c.by_gid(gid)) {
            let source = c.groups.remove(si);
            if let Some(ti) = c.by_gid(tgid) {
                let t = &mut c.groups[ti];
                for tab in source.tabs {
                    if !t.tabs.contains(&tab) {
                        t.tabs.push(tab);
                    }
                }
                t.active = source.active;
                toast("Merged into tabs");
            }
        }
        render(app);
    }
    if let Some(gid) = double_click {
        zoom::zoom_to(app, gid);
    }
}

/// Wheel input as in other canvas and map tools: scrolling moves the view
/// vertically, Shift+scrolling horizontally, and Ctrl+scrolling (or a
/// pinch on a touchpad, which arrives as such) zooms around the pointer.
/// A sideways touchpad swipe moves the view horizontally.
pub fn on_wheel(app: &mut App, el: &Element, ev: &WheelEvent) {
    let Some(vp) = dom::by_id("viewport") else {
        return;
    };
    let r = vp.get_bounding_client_rect();
    // Deltas in lines or pages, as some mice send them, in pixels.
    let unit = match ev.delta_mode() {
        WheelEvent::DOM_DELTA_LINE => 16.0,
        WheelEvent::DOM_DELTA_PAGE => r.height(),
        _ => 1.0,
    };
    let (mut dx, mut dy) = (ev.delta_x() * unit, ev.delta_y() * unit);
    let c = &mut app.s.canvas;
    if ev.ctrl_key() || ev.meta_key() {
        ev.prevent_default();
        let (mx, my) = (
            ev.client_x() as f64 - r.left(),
            ev.client_y() as f64 - r.top(),
        );
        c.pan = super::zoom::zoomed(c.pan, (-dy * 0.0015).exp(), mx, my);
        apply_pan(c);
        return;
    }
    if ev.shift_key() && dx == 0.0 {
        (dx, dy) = (dy, 0.0);
    }
    // Leave sideways scrolling to code that is wider than its card.
    if dy == 0.0 && scrolls_sideways(el, dx) {
        return;
    }
    ev.prevent_default();
    c.pan.x -= dx;
    c.pan.y -= dy;
    apply_pan(c);
}

/// Whether a sideways scrolling box around `el` inside its card (code
/// blocks, tabs) can still scroll by `dx`.
fn scrolls_sideways(el: &Element, dx: f64) -> bool {
    let mut cur = Some(el.clone());
    while let Some(e) = cur {
        if e.class_list().contains("card") {
            return false;
        }
        let max = (e.scroll_width() - e.client_width()) as f64;
        if max > 0.0 && e.matches("pre, .sig, .sbs, .card-tabs").unwrap_or(false) {
            let left = e.scroll_left() as f64;
            if (dx < 0.0 && left > 0.0) || (dx > 0.0 && left < max - 1.0) {
                return true;
            }
        }
        cur = e.parent_element();
    }
    false
}

/// A double click on a card's right edge undoes a resize: the card is as
/// wide as its code again. Returns whether it was consumed.
pub fn on_dblclick(app: &mut App, el: &Element) -> bool {
    let Some(card) = dom::closest(el, ".card-rs").and_then(|h| dom::closest(&h, ".card")) else {
        return false;
    };
    let Some(gi) = dom::data(&card, "gid")
        .and_then(|g| g.parse::<u32>().ok())
        .and_then(|g| app.s.canvas.by_gid(g))
    else {
        return false;
    };
    app.s.canvas.groups[gi].w = None;
    super::fit_width(&app.s.canvas, &card);
    draw_edges(app);
    true
}

/// Remembers which source views and long docs are expanded across
/// re-renders.
pub fn on_details_toggle(app: &mut App, el: &Element) {
    let Some(details) = dom::closest(el, "details.src, details.dunfold") else {
        return;
    };
    let src = dom::data(&details, "src");
    let Some(id) = src.clone().or_else(|| dom::data(&details, "docs")) else {
        return;
    };
    let open = details.has_attribute("open");
    // A section rendered open fires `toggle` too, once it is in the
    // page. The render already fit the card and draws the connectors, and
    // doing that for each of a few hundred cards took minutes.
    if details.has_attribute("data-rendered-open") {
        let _ = details.remove_attribute("data-rendered-open");
        if open {
            return;
        }
    }
    let card = dom::closest(&details, "#cards .card");
    let gid = card
        .as_ref()
        .and_then(|c| dom::data(c, "gid"))
        .and_then(|g| g.parse::<u32>().ok());
    if let Some(gi) = gid.and_then(|g| app.s.canvas.by_gid(g)) {
        let g = &mut app.s.canvas.groups[gi];
        if src.is_some() {
            g.open_src.insert(id, open);
        } else if open {
            g.open_docs.insert(id);
        } else if card
            .as_ref()
            .is_none_or(|c| dom::query_all_in(c, "details.dunfold[open]").is_empty())
        {
            // Docs with a `# Safety` section can fold in two places;
            // they stay open while either is.
            g.open_docs.remove(&id);
        }
    }
    if let Some(card) = card {
        super::fit_width(&app.s.canvas, &card);
    }
    draw_edges(app);
}

/// Shows folded unchanged source lines: those behind `button`, or with
/// `data-unfold-all`, all of its source view. Inside a card, remembers
/// them across re-renders.
pub fn on_unfold(app: &mut App, button: &Element) {
    let Some(code) = dom::closest(button, ".src-code") else {
        // A gap of a diff without line comments: only the lines to show.
        if let Some(fold) = button.next_element_sibling() {
            let _ = fold.remove_attribute("hidden");
        }
        button.remove();
        return;
    };
    let folds = if button.has_attribute("data-unfold-all") {
        dom::query_all_in(&code, "[data-unfold]")
    } else {
        vec![button.clone()]
    };
    let mut starts = Vec::new();
    for b in folds {
        if let Some(fold) = b.next_element_sibling() {
            let _ = fold.remove_attribute("hidden");
        }
        starts.extend(dom::data(&b, "unfold").and_then(|s| s.parse::<usize>().ok()));
        b.remove();
    }
    if dom::query_all_in(&code, "[data-unfold]").is_empty() {
        for b in dom::query_all_in(&code, "[data-unfold-all]") {
            b.remove();
        }
    }
    let gid = dom::closest(&code, ".card")
        .and_then(|c| dom::data(&c, "gid"))
        .and_then(|g| g.parse::<u32>().ok());
    if let (Some(gi), Some(id)) = (
        gid.and_then(|g| app.s.canvas.by_gid(g)),
        dom::data(&code, "item"),
    ) {
        app.s.canvas.groups[gi]
            .unfolded
            .entry(id)
            .or_default()
            .extend(starts);
        if let Some(card) = dom::closest(&code, "#cards .card") {
            super::fit_width(&app.s.canvas, &card);
        }
        draw_edges(app);
    }
}

/// Outlines the card of the item a hovered name refers to.
pub fn highlight_card_of(app: &App, id: &str) {
    let c = &app.s.canvas;
    if let Some(gi) = c.group_of(id)
        && visible(&app.d, c, &c.groups[gi])
        && let Some(el) = card_el(c.groups[gi].gid)
    {
        dom::toggle_class(&el, "hover-target", true);
    }
}

pub fn active_item_of_card(app: &App, card: &Element) -> Option<String> {
    let gid = dom::data(card, "gid")?.parse::<u32>().ok()?;
    let gi = app.s.canvas.by_gid(gid)?;
    Some(app.s.canvas.groups[gi].active.clone())
}
