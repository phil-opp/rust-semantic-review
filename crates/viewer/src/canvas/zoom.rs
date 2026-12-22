//! Zooming to a card by double-clicking (or double-tapping) it: the first
//! time to a comfortable reading size, then one step closer each
//! time, and after the closest step back to the reading size. A double
//! click on the canvas's background zooms in at the pointer.

use super::{Pan, apply_pan, card_el, edges::draw_edges, events::SLOP};
use crate::{App, dom, toast};
use std::cell::Cell;
use web_sys::{Element, PointerEvent};

/// Below this zoom a card's text is too small to read (13 pixel code is
/// under 8 pixels), so its name is shown over it instead.
const FAR: f64 = 0.6;

/// Whether cards show their name over their content at zoom `k`.
pub fn far(k: f64) -> bool {
    k < FAR
}

/// The code font size, in screen pixels, at each zoom step.
const STEPS: [f64; 3] = [16.0, 20.0, 25.0];
/// The zoom range of the canvas, as for the wheel and a pinch.
const MIN_K: f64 = 0.2;
const MAX_K: f64 = 2.0;
/// How much one click on the toolbar's + or − zooms.
pub const BUTTON_STEP: f64 = 1.25;
/// How much a double click on the background zooms in, as on maps.
const POINT_STEP: f64 = 2.0;
/// The longest press that still counts as a click, and the longest pause
/// between the two clicks of a double click, in milliseconds.
const CLICK_MS: f64 = 450.0;
const DOUBLE_MS: f64 = 400.0;
/// The space kept between the card and the edge of the view.
const MARGIN: f64 = 24.0;
/// When a glide counts as ended if the browser reports no end, in
/// milliseconds: well after the transition of `#world.zooming`.
const GLIDE_FALLBACK_MS: i32 = 600;

/// What a double click zooms to.
#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    /// The card with this group id.
    Card(u32),
    /// The point of the background under the pointer.
    Point,
}

#[derive(Clone, Copy)]
struct Press {
    target: Target,
    x: f64,
    y: f64,
    t: f64,
}

thread_local! {
    /// The pointer pressed on a card or the background and not yet lifted.
    static PRESS: Cell<Option<Press>> = const { Cell::new(None) };
    /// The last click on a card or the background, which a second one makes a
    /// double click.
    static CLICK: Cell<Option<Press>> = const { Cell::new(None) };
    /// The card the last double click zoomed to, and the zoom it set.
    static ZOOMED: Cell<Option<(u32, f64)>> = const { Cell::new(None) };
    /// Counts the starts and ends of glides, so that a glide's fallback
    /// timer does nothing once that glide ended or another one started.
    static GLIDES: Cell<u32> = const { Cell::new(0) };
}

/// Remembers a press on `target`, which may be half of a double click.
/// Where a press doesn't count (`target` is `None`), it forgets the last
/// one.
pub fn on_press(target: Option<Target>, ev: &PointerEvent) {
    let target = target.filter(|_| ev.is_primary() && ev.button() == 0);
    PRESS.set(target.map(|target| Press {
        target,
        x: ev.client_x() as f64,
        y: ev.client_y() as f64,
        t: js_sys::Date::now(),
    }));
}

/// A second finger: a pinch, not a click.
pub fn cancel_press() {
    PRESS.set(None);
    CLICK.set(None);
}

/// When the pointer is lifted: what it double clicked, if it did.
pub fn on_release(ev: &PointerEvent) -> Option<Target> {
    let press = PRESS.take()?;
    if ev.type_() == "pointercancel" {
        CLICK.set(None);
        return None;
    }
    let (x, y, t) = (
        ev.client_x() as f64,
        ev.client_y() as f64,
        js_sys::Date::now(),
    );
    if (x - press.x).hypot(y - press.y) > SLOP || t - press.t > CLICK_MS {
        CLICK.set(None);
        return None;
    }
    match CLICK.take() {
        Some(first)
            if first.target == press.target
                && press.t - first.t < DOUBLE_MS
                && (press.x - first.x).hypot(press.y - first.y) < 2.0 * SLOP =>
        {
            Some(press.target)
        }
        _ => {
            CLICK.set(Some(press));
            None
        }
    }
}

/// The zoom of each step, with the code font at `code` pixels.
fn steps(code: f64) -> Vec<f64> {
    let mut ks: Vec<f64> = STEPS
        .iter()
        .map(|s| (s / code).clamp(MIN_K, MAX_K))
        .collect();
    ks.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    ks
}

/// The zoom after a double click on a card: one step closer than `k` if
/// the last double click zoomed to the same card and the zoom wasn't
/// changed since, else (and after the closest step) the first step.
fn next_zoom(steps: &[f64], k: f64, again: bool) -> (f64, bool) {
    let next = steps
        .iter()
        .copied()
        .find(|&s| again && s > k + 0.01)
        .unwrap_or(steps[0]);
    (next, next == steps[steps.len() - 1])
}

/// Where the view starts along one axis to show a card that starts at
/// `pos` and is `size` long (in canvas coordinates) at zoom `k`, in a view
/// `view` long: centered, but with its start in the view where it doesn't
/// fit, since that's where its name and code start.
pub(super) fn show_along(pos: f64, size: f64, k: f64, view: f64) -> f64 {
    if size * k <= view - 2.0 * MARGIN {
        (view - size * k) / 2.0 - pos * k
    } else {
        MARGIN - pos * k
    }
}

/// How far to move the view along one axis to bring a card that starts at
/// `start` and ends at `end` on screen into a view `view` long, moving it as
/// little as possible: the whole card where it fits, else its start, where
/// its name and code start. Only towards the far side: a card that starts
/// before the view is left to the caller.
pub(super) fn bring_end_in(start: f64, end: f64, view: f64) -> f64 {
    if end > view - MARGIN {
        -(end - (view - MARGIN)).min(start - MARGIN).max(0.0)
    } else {
        0.0
    }
}

/// The view that shows a card at `x`, `y` (`w` by `h`, in canvas
/// coordinates) at zoom `k` in a view `vw` by `vh`, see [`show_along`].
fn view_of(x: f64, y: f64, w: f64, h: f64, k: f64, vw: f64, vh: f64) -> Pan {
    Pan {
        x: show_along(x, w, k, vw),
        y: show_along(y, h, k, vh),
        k,
    }
}

/// `pan` zoomed by `factor`, within the zoom range, with the point `x`, `y`
/// of the view staying where it is.
pub fn zoomed(pan: Pan, factor: f64, x: f64, y: f64) -> Pan {
    let k = (pan.k * factor).clamp(MIN_K, MAX_K);
    Pan {
        x: x - (x - pan.x) * k / pan.k,
        y: y - (y - pan.y) * k / pan.k,
        k,
    }
}

/// Zooms by `factor` around the middle of the view, as the toolbar's
/// buttons do. A zoom within a hundredth of 100% becomes 100%, so that
/// stepping in and out returns to it.
pub fn zoom_by(app: &mut App, factor: f64) {
    let Some(vp) = dom::by_id("viewport") else {
        return;
    };
    let r = vp.get_bounding_client_rect();
    let c = &mut app.s.canvas;
    let near_one = (c.pan.k * factor - 1.0).abs() < 0.01;
    let factor = if near_one { 1.0 / c.pan.k } else { factor };
    c.pan = zoomed(c.pan, factor, r.width() / 2.0, r.height() / 2.0);
    apply_pan(c);
    draw_edges(app);
}

/// Centers the card `gid` and zooms to the next step.
pub fn zoom_to(app: &mut App, gid: u32) {
    let c = &mut app.s.canvas;
    let (Some(gi), Some(card), Some(vp)) = (c.by_gid(gid), card_el(gid), dom::by_id("viewport"))
    else {
        return;
    };
    let code = crate::settings::get().size as f64;
    let steps = steps(code);
    let again = ZOOMED.get().is_some_and(|(g, k)| g == gid && k == c.pan.k);
    let (k, closest) = next_zoom(&steps, c.pan.k, again);
    let (w, h) = dom::offset_size(&card);
    let r = vp.get_bounding_client_rect();
    let g = &c.groups[gi];
    c.pan = view_of(g.x, g.y, w, h, k, r.width(), r.height());
    ZOOMED.set(Some((gid, k)));
    glide();
    apply_pan(c);
    if closest && steps.len() > 1 {
        toast("Closest zoom. Double-click again to zoom back out, or use Fit");
    }
}

/// Zooms in at `x`, `y` (client coordinates), which stays where it is.
pub fn zoom_in_at(app: &mut App, x: f64, y: f64) {
    let Some(vp) = dom::by_id("viewport") else {
        return;
    };
    let c = &mut app.s.canvas;
    if c.pan.k >= MAX_K {
        toast("Closest zoom. Use Fit to zoom back out");
        return;
    }
    let r = vp.get_bounding_client_rect();
    c.pan = zoomed(c.pan, POINT_STEP, x - r.left(), y - r.top());
    glide();
    apply_pan(c);
}

/// Makes the next change of the view glide rather than jump.
fn glide() {
    let Some(world) = dom::by_id("world") else {
        return;
    };
    dom::toggle_class(&world, "zooming", true);
    let glide = GLIDES.get() + 1;
    GLIDES.set(glide);
    // No transition runs with reduced motion, or if the view stays the same.
    dom::timeout(GLIDE_FALLBACK_MS, move || {
        if GLIDES.get() == glide {
            crate::with_app(|app| end_glide(app));
        }
    });
}

/// When a transition ends on `el`: the end of a glide, if `el` is the
/// canvas's world.
pub fn on_transition_end(app: &App, el: &Element) {
    if el.id() == "world" {
        end_glide(app);
    }
}

/// Connectors are placed by measuring the cards on screen, which is off
/// while the zoom glides; draws them again once it ended.
fn end_glide(app: &App) {
    GLIDES.set(GLIDES.get() + 1);
    if let Some(world) = dom::by_id("world") {
        dom::toggle_class(&world, "zooming", false);
    }
    draw_edges(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_code_font() {
        assert_eq!(steps(16.0), vec![1.0, 1.25, 1.5625]);
        // A small font would need more than the closest zoom.
        assert_eq!(steps(10.0), vec![1.6, 2.0]);
    }

    #[test]
    fn double_clicks_step_closer_then_start_over() {
        let s = [1.0, 1.25, 1.5];
        assert_eq!(next_zoom(&s, 0.6, false), (1.0, false));
        assert_eq!(next_zoom(&s, 1.0, true), (1.25, false));
        assert_eq!(next_zoom(&s, 1.25, true), (1.5, true));
        assert_eq!(next_zoom(&s, 1.5, true), (1.0, false));
        // Another card, or a zoom changed since: the first step, also when
        // that zooms out.
        assert_eq!(next_zoom(&s, 1.8, false), (1.0, false));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let pan = Pan {
            x: 40.0,
            y: -20.0,
            k: 0.5,
        };
        let z = zoomed(pan, 2.0, 300.0, 200.0);
        assert_eq!(z.k, 1.0);
        // The canvas point under (300, 200) is the same before and after.
        let at = |p: Pan| ((300.0 - p.x) / p.k, (200.0 - p.y) / p.k);
        assert_eq!(at(pan), at(z));
        // The zoom stays in its range.
        assert_eq!(zoomed(pan, 100.0, 0.0, 0.0).k, MAX_K);
        assert_eq!(zoomed(pan, 0.001, 0.0, 0.0).k, MIN_K);
    }

    #[test]
    fn a_card_that_fits_is_centered() {
        let p = view_of(100.0, 50.0, 200.0, 100.0, 2.0, 1000.0, 600.0);
        assert_eq!((p.x, p.y), (300.0 - 200.0, 200.0 - 100.0));
    }

    #[test]
    fn a_card_wider_than_a_phone_starts_at_its_left_edge() {
        // 580 wide in a 390 wide view: not centered, which would cut off
        // its name and line numbers on the left.
        assert_eq!(show_along(100.0, 580.0, 1.0, 390.0), MARGIN - 100.0);
        // It fits in a wide view, and is centered there.
        assert_eq!(show_along(100.0, 580.0, 1.0, 1140.0), 280.0 - 100.0);
    }

    #[test]
    fn a_card_below_the_view_comes_in_whole() {
        // Its head 80 above the bottom of a 900 high view, 300 high: moved
        // up until its bottom is in view.
        assert_eq!(bring_end_in(820.0, 1120.0, 900.0), -(220.0 + MARGIN));
        // Taller than the view: its head at the top.
        assert_eq!(bring_end_in(820.0, 2820.0, 900.0), MARGIN - 820.0);
        // Already in view: no move.
        assert_eq!(bring_end_in(100.0, 400.0, 900.0), 0.0);
        // Its head already above the margin: not moved further.
        assert_eq!(bring_end_in(10.0, 2000.0, 900.0), 0.0);
    }

    #[test]
    fn a_card_too_big_shows_its_top_left() {
        let p = view_of(100.0, 50.0, 600.0, 800.0, 1.5, 800.0, 600.0);
        assert_eq!((p.x, p.y), (MARGIN - 150.0, MARGIN - 75.0));
    }
}
