//! The minimap at the bottom right of the canvas: every shown card as a
//! box at its real place and size, colored by its change, the connectors
//! as thin lines, and a frame around the part of the canvas in view.
//! Pressing on it moves the view there, and dragging moves the view along,
//! which is quicker than scrolling both ways with a mouse wheel.
//!
//! The boxes and lines are drawn in canvas coordinates, so the SVG's
//! `viewBox` alone decides what the minimap covers: the cards and the view,
//! whichever reaches farther.

use super::{Canvas, Drag, Pan, apply_pan, edges::Rect};
use crate::code::esc;
use crate::{App, dom};
use std::cell::{Cell, RefCell};
use web_sys::{Element, PointerEvent};

/// The largest and the least size of the minimap, in pixels: it takes the
/// shape of what it shows, the cards and the view, within these.
const MAX_W: f64 = 240.0;
const MAX_H: f64 = 180.0;
const MIN_W: f64 = 90.0;
const MIN_H: f64 = 70.0;
/// Room around the cards and the view, in canvas pixels.
const PAD: f64 = 80.0;
/// Room the frame around the view keeps from the minimap's edges while
/// dragged, in minimap pixels, so that its whole outline stays visible,
/// also in a corner, where the minimap's 8px rounded corner cuts in.
const EDGE: f64 = 3.5;
/// The localStorage key that remembers that the reader hid the minimap.
const KEY: &str = "rust-semantic-review.minimap";

/// What the minimap shows, in canvas coordinates: left, top, and pixels
/// of the minimap per canvas pixel; and its size in pixels.
#[derive(Clone, Copy)]
struct Frame {
    x: f64,
    y: f64,
    s: f64,
    w: f64,
    h: f64,
}

thread_local! {
    /// The box around all cards at the last draw, if any card is shown.
    static CARDS: Cell<Option<Rect>> = const { Cell::new(None) };
    /// What the minimap shows now.
    static FRAME: Cell<Option<Frame>> = const { Cell::new(None) };
    /// Whether the reader hid it; read from localStorage on first use.
    static HIDDEN: RefCell<Option<bool>> = const { RefCell::new(None) };
}

fn hidden() -> bool {
    HIDDEN.with(|h| {
        *h.borrow_mut().get_or_insert_with(|| {
            dom::window()
                .local_storage()
                .ok()
                .flatten()
                .and_then(|s| s.get_item(KEY).ok().flatten())
                .is_some_and(|v| v == "hidden")
        })
    })
}

/// Shows or hides the minimap, and remembers the choice.
pub(super) fn set_hidden(app: &App, hide: bool) {
    HIDDEN.with(|h| *h.borrow_mut() = Some(hide));
    if let Some(s) = dom::window().local_storage().ok().flatten() {
        let _ = if hide {
            s.set_item(KEY, "hidden")
        } else {
            s.remove_item(KEY)
        };
    }
    if let Some(m) = dom::by_id("minimap") {
        dom::toggle_class(&m, "off", hide);
    }
    view(&app.s.canvas);
}

/// A card on the minimap: where it is, the item it shows, the item's change
/// (see [`super::status_class`]) and its name.
pub(super) struct MapCard<'a> {
    pub r: Rect,
    pub id: &'a str,
    pub status: &'static str,
    pub name: String,
}

/// Draws the cards and the connectors (as SVG path data), after the canvas
/// drew its connectors.
pub(super) fn draw(cards: &[MapCard], paths: &[&str]) {
    let Some(m) = dom::by_id("minimap") else {
        return;
    };
    let bbox = cards.iter().map(|c| c.r).reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect {
            x,
            y,
            w: (a.x + a.w).max(b.x + b.w) - x,
            h: (a.y + a.h).max(b.y + b.h) - y,
        }
    });
    CARDS.set(bbox);
    dom::toggle_class(&m, "empty", bbox.is_none());
    dom::toggle_class(&m, "off", hidden());
    if m.first_element_child().is_none() {
        m.set_inner_html(&format!(
            r#"<svg id="mm-map" aria-hidden="true"><g id="mm-edges"></g><g id="mm-cards"></g><rect id="mm-view"/></svg><button id="mm-hide" title="Hide the minimap" aria-label="Hide the minimap">×</button><button id="mm-show" title="Show the minimap: where the view is among all cards" aria-label="Show the minimap">{}</button>"#,
            MAP_ICON
        ));
    }
    let lines: String = paths
        .iter()
        .filter(|d| !d.is_empty())
        .map(|d| format!(r#"<path d="{d}"/>"#))
        .collect();
    let boxes: String = cards
        .iter()
        .map(|c| {
            format!(
                r#"<rect class="mm-{}{}" data-id="{}" x="{:.0}" y="{:.0}" width="{:.0}" height="{:.0}" rx="14"><title>{}</title></rect>"#,
                c.status,
                if reviewed(c.id) { " mm-done" } else { "" },
                esc(c.id),
                c.r.x,
                c.r.y,
                c.r.w,
                c.r.h,
                esc(&c.name)
            )
        })
        .collect();
    dom::set_html("mm-edges", &lines);
    dom::set_html("mm-cards", &boxes);
}

/// Whether the item `id` is marked as reviewed, and its diff didn't change
/// since.
fn reviewed(id: &str) -> bool {
    crate::review::mark(id) == Some(crate::review::Mark::Done)
}

/// Shows which cards are reviewed, after a mark changed.
pub fn show_marks() {
    for r in dom::query_all("#mm-cards rect[data-id]") {
        let id = dom::data(&r, "id").unwrap_or_default();
        dom::toggle_class(&r, "mm-done", reviewed(&id));
    }
}

/// The part of the canvas in view, in canvas coordinates.
fn in_view(pan: Pan) -> Option<Rect> {
    let r = dom::by_id("viewport")?.get_bounding_client_rect();
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return None;
    }
    Some(Rect {
        x: -pan.x / pan.k,
        y: -pan.y / pan.k,
        w: r.width() / pan.k,
        h: r.height() / pan.k,
    })
}

/// What the minimap shows to cover the cards `cards` and the view `v`.
fn frame_of(cards: Rect, v: Rect) -> Frame {
    let x1 = cards.x.min(v.x) - PAD;
    let y1 = cards.y.min(v.y) - PAD;
    let (bw, bh) = (
        (cards.x + cards.w).max(v.x + v.w) + PAD - x1,
        (cards.y + cards.h).max(v.y + v.h) + PAD - y1,
    );
    let s = (MAX_W / bw).min(MAX_H / bh);
    let (w, h) = ((bw * s).max(MIN_W), (bh * s).max(MIN_H));
    // Centered where the least size leaves room.
    Frame {
        x: x1 - (w / s - bw) / 2.0,
        y: y1 - (h / s - bh) / 2.0,
        s,
        w,
        h,
    }
}

/// Moves the frame around the part in view, and fits the minimap to the
/// cards and the view. While the reader drags on the minimap, what it
/// covers stays put, so that the pointer stays over the same place.
pub(super) fn view(c: &Canvas) {
    let (Some(svg), Some(v)) = (dom::by_id("mm-map"), in_view(c.pan)) else {
        return;
    };
    let frame = match FRAME.get() {
        Some(f) if matches!(c.drag, Some(Drag::Map { .. })) => f,
        _ => match CARDS.get() {
            Some(cards) => frame_of(cards, v),
            None => return,
        },
    };
    FRAME.set(Some(frame));
    let attr = |el: &Element, k: &str, v: String| {
        let _ = el.set_attribute(k, &v);
    };
    attr(&svg, "width", format!("{:.0}", frame.w));
    attr(&svg, "height", format!("{:.0}", frame.h));
    attr(
        &svg,
        "viewBox",
        format!(
            "{:.1} {:.1} {:.1} {:.1}",
            frame.x,
            frame.y,
            frame.w / frame.s,
            frame.h / frame.s
        ),
    );
    if let Some(r) = dom::by_id("mm-view") {
        attr(&r, "x", format!("{:.1}", v.x));
        attr(&r, "y", format!("{:.1}", v.y));
        attr(&r, "width", format!("{:.1}", v.w));
        attr(&r, "height", format!("{:.1}", v.h));
    }
}

/// The canvas point under the client point `x`, `y` on the minimap.
fn canvas_at(x: f64, y: f64) -> Option<(f64, f64)> {
    let r = dom::by_id("mm-map")?.get_bounding_client_rect();
    let f = FRAME.get()?;
    Some((f.x + (x - r.left()) / f.s, f.y + (y - r.top()) / f.s))
}

/// A press on the minimap: on the frame around the view it picks the view
/// up where it was pressed; elsewhere it centers the view on that point
/// first. Returns whether the press was on the minimap's map.
pub(super) fn press(app: &mut App, el: &Element, ev: &PointerEvent) -> bool {
    if dom::closest(el, "#mm-map").is_none() || ev.button() != 0 {
        return false;
    }
    ev.prevent_default();
    let (x, y) = (ev.client_x() as f64, ev.client_y() as f64);
    let c = &mut app.s.canvas;
    let (Some((px, py)), Some(v)) = (canvas_at(x, y), in_view(c.pan)) else {
        return true;
    };
    let inside = px >= v.x && px <= v.x + v.w && py >= v.y && py <= v.y + v.h;
    let (ox, oy) = if inside {
        (px - v.x, py - v.y)
    } else {
        (v.w / 2.0, v.h / 2.0)
    };
    c.drag = Some(Drag::Map { ox, oy });
    if let Some(m) = dom::by_id("minimap") {
        dom::toggle_class(&m, "dragging", true);
    }
    move_to(c, x, y, ox, oy);
    true
}

/// While dragging on the minimap: moves the view so that the point `ox`,
/// `oy` (in canvas pixels from its top left corner) is under the pointer
/// at client point `x`, `y`.
pub(super) fn move_to(c: &mut Canvas, x: f64, y: f64, ox: f64, oy: f64) {
    let (Some((px, py)), Some(f), Some(v)) = (canvas_at(x, y), FRAME.get(), in_view(c.pan)) else {
        return;
    };
    let (vx, vy) = keep_inside(f, px - ox, py - oy, v.w, v.h);
    c.pan.x = -vx * c.pan.k;
    c.pan.y = -vy * c.pan.k;
    apply_pan(c);
}

/// Where the view of size `w`, `h` goes when the pointer would put its top
/// left corner at `x`, `y`: as close to there as it can while it stays
/// within what the minimap `f` shows, so that the frame around it can't
/// leave the minimap.
fn keep_inside(f: Frame, x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
    let axis = |at: f64, start: f64, room: f64, size: f64| {
        if size >= room {
            start + (room - size) / 2.0
        } else {
            at.clamp(start, start + room - size)
        }
    };
    let e = EDGE / f.s;
    (
        axis(x, f.x + e, f.w / f.s - 2.0 * e, w),
        axis(y, f.y + e, f.h / f.s - 2.0 * e, h),
    )
}

/// After dragging on the minimap: it fits the cards and the view again.
pub(super) fn release(c: &Canvas) {
    if let Some(m) = dom::by_id("minimap") {
        dom::toggle_class(&m, "dragging", false);
    }
    view(c);
}

const MAP_ICON: &str = r#"<svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M1.75 2h12.5c.966 0 1.75.784 1.75 1.75v8.5A1.75 1.75 0 0 1 14.25 14H1.75A1.75 1.75 0 0 1 0 12.25v-8.5C0 2.784.784 2 1.75 2Zm0 1.5a.25.25 0 0 0-.25.25v8.5c0 .138.112.25.25.25h12.5a.25.25 0 0 0 .25-.25v-8.5a.25.25 0 0 0-.25-.25Z"/><path d="M3 5h4.5v4H3Z"/></svg>"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    /// Whether `r` lies inside what frame `f` shows.
    fn shows(f: Frame, r: Rect) -> bool {
        r.x >= f.x - 0.01
            && r.y >= f.y - 0.01
            && r.x + r.w <= f.x + f.w / f.s + 0.01
            && r.y + r.h <= f.y + f.h / f.s + 0.01
    }

    #[test]
    fn covers_the_cards_and_the_view() {
        let cards = rect(0.0, 0.0, 3000.0, 2000.0);
        // In the middle of the cards, and far off to the right.
        for v in [
            rect(1000.0, 500.0, 1400.0, 800.0),
            rect(9000.0, 0.0, 1400.0, 800.0),
        ] {
            let f = frame_of(cards, v);
            assert!(shows(f, cards) && shows(f, v));
            assert!(f.w <= MAX_W + 0.01 && f.h <= MAX_H + 0.01);
        }
    }

    #[test]
    fn keeps_the_view_inside_the_minimap() {
        let cards = rect(0.0, 0.0, 3000.0, 2000.0);
        let v = rect(1000.0, 500.0, 1400.0, 800.0);
        let f = frame_of(cards, v);
        // Dragged far past every edge, the view stops at the edge.
        for (x, y) in [(-9000.0, -9000.0), (9000.0, 9000.0), (-9000.0, 9000.0)] {
            let (x, y) = keep_inside(f, x, y, v.w, v.h);
            assert!(shows(f, rect(x, y, v.w, v.h)));
        }
        assert_eq!(
            keep_inside(f, -9000.0, 500.0, v.w, v.h),
            (f.x + EDGE / f.s, 500.0)
        );
        // Within the minimap, it goes where the pointer puts it.
        assert_eq!(keep_inside(f, 200.0, 300.0, v.w, v.h), (200.0, 300.0));
    }

    #[test]
    fn takes_the_shape_of_what_it_shows() {
        let v = rect(0.0, 0.0, 1400.0, 800.0);
        let wide = frame_of(rect(0.0, 0.0, 12000.0, 800.0), v);
        assert_eq!(wide.w, MAX_W);
        let tall = frame_of(rect(0.0, 0.0, 1400.0, 12000.0), v);
        assert_eq!(tall.h, MAX_H);
        assert!(tall.w < MAX_W / 2.0);
        // A very thin column keeps the least width, centered.
        let thin = frame_of(rect(0.0, 0.0, 600.0, 90000.0), rect(0.0, 0.0, 600.0, 400.0));
        assert_eq!(thin.w, MIN_W);
        let mid = thin.x + thin.w / thin.s / 2.0;
        assert!((mid - 300.0).abs() < 0.01);
    }
}
