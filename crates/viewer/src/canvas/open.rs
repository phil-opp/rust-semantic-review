//! Opening and closing cards and tabs, and expanding an item's relatives.

use super::{
    Canvas, EXPAND_LIMIT, Expansion, Group, MIN_W, apply_pan, card_el,
    edges::{Rect, call_site_y, card_rect, draw_edges, frame_boxes, frames_clash},
    height_of,
    layout::arrange_by_module,
    place, render, spot, visible, width_of,
    zoom::bring_end_in,
};
use crate::data::{Data, changed};
use crate::{App, View, dom, toast};
use model::{Item, Kind};
use std::collections::HashMap;
use web_sys::Element;

/// Places `id` on the canvas, next to the card of `from` if given.
pub fn open(app: &mut App, id: &str, from: Option<&str>, switch_view: bool) {
    open_at(app, id, from, switch_view, None);
}

/// Opens the next item to review, for a top-down walk through the call
/// graph: right of a card that calls it, in the next column, or else in a
/// new column right of every card. Then moves the view to it.
pub fn open_for_review(app: &mut App, id: &str, reviewed: Option<&str>) {
    let d = app.d.clone();
    let c = &app.s.canvas;
    let vis: Vec<&super::Group> = c.groups.iter().filter(|g| visible(&d, c, g)).collect();
    // A card it is connected to: one that calls it, else one it calls or
    // uses, preferring the card just reviewed. Not the card just reviewed
    // if it is neither, so that the connectors stay short.
    let on = |f: &str| vis.iter().copied().find(|g| g.active == f);
    let pick = |ids: &[String]| {
        reviewed
            .filter(|r| ids.iter().any(|f| f == r))
            .and_then(on)
            .or_else(|| ids.iter().find_map(|f| on(f)))
    };
    let callees: Vec<String> = d.item(id).map_or(Vec::new(), |it| {
        it.info
            .calls
            .iter()
            .map(|c| c.to.clone())
            .chain(it.info.uses.iter().map(|u| u.to.clone()))
            .collect()
    });
    let caller = d
        .callers
        .get(id)
        .and_then(|callers| pick(callers))
        .or_else(|| pick(&callees));
    // Next to it: placed like a card opened from it.
    let at = (c.group_of(id).is_none() && !vis.is_empty() && caller.is_none()).then(|| {
        let x = vis
            .iter()
            .map(|g| g.x + width_of(g))
            .fold(f64::MIN, f64::max)
            + 120.0;
        let y = reviewed
            .and_then(|r| vis.iter().find(|g| g.active == r))
            .map_or_else(|| vis.iter().map(|g| g.y).fold(f64::MAX, f64::min), |g| g.y);
        (x, y)
    });
    let from = caller.map(|g| g.active.clone());
    if let Some(gid) = open_at(app, id, from.as_deref(), true, at) {
        // Also when the card is partly in view.
        reveal(gid, true);
    }
}

fn open_at(
    app: &mut App,
    id: &str,
    from: Option<&str>,
    switch_view: bool,
    at: Option<(f64, f64)>,
) -> Option<u32> {
    let d = app.d.clone();
    let it = d.item(id)?;
    super::isolate::reveal(app, &[id.to_string()]);
    let c = &mut app.s.canvas;
    super::keep_reviewed(c, &[id.to_string()]);
    // Opening an item never hides cards: if the privacy view would hide
    // it, the privacy view goes off rather than to another module.
    if let Some(s) = &c.scope
        && !d.visible_from(id, s)
    {
        toast(&format!(
            "Privacy view off: {} is not visible from {}",
            d.display_name(it),
            d.mod_label(s)
        ));
        c.scope = None;
    }
    let added = c.group_of(id).is_none();
    let gi = match c.group_of(id) {
        Some(gi) => {
            c.groups[gi].active = id.to_string();
            gi
        }
        None => {
            let gi = c.add_group(id, 0.0, 0.0);
            let (x, y) = match (at, from.and_then(|f| c.group_of(f))) {
                (Some(at), _) => at,
                (None, Some(fi)) => spot_next_to(&d, c, gi, fi),
                (None, None) => {
                    let width = dom::by_id("viewport")
                        .map_or(1000.0, |v| v.get_bounding_client_rect().width());
                    (
                        (width / 2.0 - c.pan.x) / c.pan.k - MIN_W / 2.0,
                        (80.0 - c.pan.y) / c.pan.k,
                    )
                }
            };
            c.groups[gi].x = x;
            c.groups[gi].y = y;
            place(&d, c, gi);
            if let Some(f) = from {
                c.add_link(f, id);
            }
            gi
        }
    };
    let gid = c.groups[gi].gid;
    if added && at.is_none() && app.s.view == View::Canvas {
        // Placed again with its real size, once it is rendered: a card
        // wider than estimated would overlap the card it is placed left of.
        render(app);
        let c = &mut app.s.canvas;
        if let (Some(gi), Some(fi)) = (c.by_gid(gid), from.and_then(|f| c.group_of(f))) {
            let (x, y) = spot_next_to(&d, c, gi, fi);
            c.groups[gi].x = x;
            c.groups[gi].y = y;
        }
    }
    if added && app.s.view == View::Canvas {
        keep_arranged(app, from.unwrap_or(id));
    }
    if switch_view {
        // Opened from outside the canvas, or jumped to: a history entry.
        app.s.canvas_focus = Some(crate::nav::OnCanvas::Item(id.to_string()));
        app.s.canvas_at = None;
    }
    if switch_view && app.s.view != View::Canvas {
        crate::set_view(app, View::Canvas);
    } else {
        render(app);
        if switch_view {
            crate::nav::record(app);
        }
    }
    flash(gid);
    settle(gid);
    if switch_view {
        reveal(gid, false);
    } else if from.is_some() {
        nudge_into_view(gid);
    }
    Some(gid)
}

/// With module frames on, lays the cards out by module again after cards
/// were opened or closed, if the frames now get in each other's way: a
/// card placed next to the cards it is connected to can stretch its
/// module's frame across other modules. Where it doesn't, the card stays
/// next to them. Moves the view along so that the card of `keep` stays
/// where it is on screen.
fn keep_arranged(app: &mut App, keep: &str) {
    if !app.s.canvas.frames || !frames_clash_now(app) {
        return;
    }
    let at = |c: &Canvas| c.group_of(keep).map(|gi| (c.groups[gi].x, c.groups[gi].y));
    let before = at(&app.s.canvas);
    arrange_by_module(app);
    let c = &mut app.s.canvas;
    if let (Some((x0, y0)), Some((x1, y1))) = (before, at(c)) {
        c.pan.x += (x0 - x1) * c.pan.k;
        c.pan.y += (y0 - y1) * c.pan.k;
    }
    render(app);
}

/// Whether the module frames, drawn around the cards as they are now
/// shown, get in each other's way (see [`frames_clash`]).
pub(super) fn frames_clash_now(app: &mut App) -> bool {
    render(app);
    let d = app.d.clone();
    let c = &app.s.canvas;
    let vis: Vec<&Group> = c.groups.iter().filter(|g| visible(&d, c, g)).collect();
    let rects: HashMap<u32, Rect> = vis
        .iter()
        .filter_map(|g| Some((g.gid, card_rect(g)?)))
        .collect();
    let cards: Vec<(String, Rect)> = vis
        .iter()
        .filter_map(|g| {
            let it = d.item(&g.active)?;
            Some((d.mod_of(it).to_string(), *rects.get(&g.gid)?))
        })
        .collect();
    frames_clash(&frame_boxes(&d, c, &rects), &cards)
}

/// Where to put the new card `gi`, opened from card `fi`: see [`spot`].
fn spot_next_to(d: &Data, c: &Canvas, gi: usize, fi: usize) -> (f64, f64) {
    let id = c.groups[gi].active.as_str();
    let rect = |g: &Group| {
        card_rect(g).unwrap_or(Rect {
            x: g.x,
            y: g.y,
            w: width_of(g),
            h: height_of(d, g),
        })
    };
    let others: Vec<&Group> = c
        .groups
        .iter()
        .enumerate()
        .filter(|&(i, g)| i != gi && visible(d, c, g))
        .map(|(_, g)| g)
        .collect();
    let it = d.item(id);
    let called = |g: &Group| {
        it.is_some_and(|it| {
            it.info.calls.iter().any(|x| x.to == g.active)
                || it.info.uses.iter().any(|x| x.to == g.active)
        })
    };
    let calls_new = |g: &Group| {
        (g.active == c.groups[fi].active && !called(g))
            || d.callers.get(id).is_some_and(|v| v.contains(&g.active))
            || d.used_by
                .get(id)
                .is_some_and(|v| v.iter().any(|(f, _)| *f == g.active))
    };
    let related: Vec<spot::Related> = others
        .iter()
        .filter_map(|&g| {
            let r = rect(g);
            if calls_new(g) {
                let at = call_site_y(g, id, c.pan.k).unwrap_or(r.y + 40.0);
                Some(spot::Related {
                    r,
                    dir: spot::Dir::In,
                    at,
                })
            } else if called(g) {
                Some(spot::Related {
                    r,
                    dir: spot::Dir::Out,
                    at: r.y + 40.0,
                })
            } else {
                None
            }
        })
        .collect();
    let cards: Vec<Rect> = others.iter().map(|&g| rect(g)).collect();
    spot::best_spot(
        // Not rendered yet: the least width, or the width it was resized to.
        width_of(&c.groups[gi]),
        height_of(d, &c.groups[gi]),
        rect(&c.groups[fi]),
        &related,
        &cards,
    )
}

/// After following a link from one card to another: pans only as far as
/// needed to show the new card, whole where it fits and else from its head,
/// so that the card the link was clicked in stays where it is as far as
/// possible.
fn nudge_into_view(gid: u32) {
    nudge(gid, 1.0 / 3.0);
}

/// Pans only as far as needed to show the card, down by at most `max_down`
/// of the view's height.
fn nudge(gid: u32, max_down: f64) {
    const MARGIN: f64 = 24.0;
    dom::raf(move || {
        crate::with_app(|app| {
            let d = app.d.clone();
            let c = &mut app.s.canvas;
            let Some(gi) = c.by_gid(gid) else { return };
            let Some(vp) = dom::by_id("viewport") else {
                return;
            };
            let r = vp.get_bounding_client_rect();
            let g = &c.groups[gi];
            let left = g.x * c.pan.k + c.pan.x;
            let right = left + width_of(g) * c.pan.k;
            let top = g.y * c.pan.k + c.pan.y;
            let bottom = top + height_of(&d, g) * c.pan.k;
            // Right edge first, but never past the left edge.
            let dx = if left < MARGIN {
                MARGIN - left
            } else {
                bring_end_in(left, right, r.width())
            };
            // Vertically when the card is cut off: pushed below other
            // cards, or above the view when the link was far down in a long
            // card (then by at most `max_down`, so the link stays in sight).
            let dy = if top < 0.0 {
                (MARGIN - top).min(r.height() * max_down)
            } else {
                bring_end_in(top, bottom, r.height())
            };
            if dx != 0.0 || dy != 0.0 {
                c.pan.x += dx;
                c.pan.y += dy;
                apply_pan(c);
                draw_edges(app);
            }
        });
    });
}

/// After a new card is rendered, moves it if its real height makes it
/// overlap another card.
fn settle(gid: u32) {
    dom::raf(move || {
        crate::with_app(|app| {
            let d = app.d.clone();
            let c = &mut app.s.canvas;
            let Some(gi) = c.by_gid(gid) else { return };
            let (x, y) = (c.groups[gi].x, c.groups[gi].y);
            place(&d, c, gi);
            if (c.groups[gi].x, c.groups[gi].y) != (x, y) {
                render(app);
            }
        });
    });
}

fn flash(gid: u32) {
    dom::raf(move || {
        if let Some(el) = card_el(gid) {
            dom::toggle_class(&el, "flash", false);
            let _ = dom::offset_size(&el);
            dom::toggle_class(&el, "flash", true);
        }
    });
}

/// After a click on a connector at `at` (client coordinates): moves the
/// view to the connector's end farther from the click, the call site in
/// the caller's card or where it meets the callee's card. `hit` is the
/// connector's hit area (see [`draw_edges`]).
/// Returns the item of the card that it moved to.
pub(super) fn follow(app: &mut App, hit: &Element, at: (f64, f64)) -> Option<String> {
    let conn = dom::closest(hit, ".conn")?;
    let gid = |k: &str| dom::data(&conn, k).and_then(|g| g.parse::<u32>().ok());
    let ends: Vec<f64> = dom::data(hit, "ends")
        .unwrap_or_default()
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let (Some(a), Some(b), &[x1, y1, x2, y2]) = (gid("a"), gid("b"), ends.as_slice()) else {
        return None;
    };
    let r = dom::by_id("viewport")?.get_bounding_client_rect();
    let c = &app.s.canvas;
    let p = (
        (at.0 - r.left() - c.pan.x) / c.pan.k,
        (at.1 - r.top() - c.pan.y) / c.pan.k,
    );
    let dist = |x: f64, y: f64| (x - p.0).hypot(y - p.1);
    let (gid, x, y) = if dist(x1, y1) > dist(x2, y2) {
        (a, x1, y1)
    } else {
        (b, x2, y2)
    };
    go_to_end(app, gid, (x, y))
}

/// Moves the view to the card `gid`, with a connector's end there at
/// `(x, y)` in view: after a click on a connector (see [`follow`]) or on
/// its tag at the border of the view (see `border`). Returns the item of
/// the card.
pub(super) fn go_to_end(app: &mut App, gid: u32, (x, y): (f64, f64)) -> Option<String> {
    const MARGIN: f64 = 24.0;
    let r = dom::by_id("viewport")?.get_bounding_client_rect();
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let gi = c.by_gid(gid)?;
    let g = &c.groups[gi];
    let id = g.active.clone();
    let k = c.pan.k;
    // The card centered (or from its left edge or head, where it is larger
    // than the view), unless that leaves the end out of view. In a card
    // taller than the view, the end a third down the view, so that the code
    // after a call site is in view too, but no further down than the head.
    let h = height_of(&d, g);
    c.pan.x = super::zoom::show_along(g.x, width_of(g), k, r.width());
    let sx = x * k + c.pan.x;
    if sx < MARGIN || sx > r.width() - MARGIN {
        c.pan.x = r.width() / 2.0 - x * k;
    }
    c.pan.y = super::zoom::show_along(g.y, h, k, r.height());
    let sy = y * k + c.pan.y;
    if sy < MARGIN || sy > r.height() - MARGIN {
        c.pan.y = (r.height() / 3.0 - y * k).min(MARGIN - g.y * k);
    }
    apply_pan(c);
    draw_edges(app);
    flash(gid);
    Some(id)
}

/// Moves the view to the card of item `id`, if there is one.
pub fn reveal_item(app: &App, id: &str) -> bool {
    let c = &app.s.canvas;
    let Some(gi) = c.group_of(id) else {
        return false;
    };
    reveal(c.groups[gi].gid, true);
    true
}

/// Moves the view to a card: always if `force`, otherwise only if the card
/// is out of view.
fn reveal(gid: u32, force: bool) {
    dom::raf(move || {
        crate::with_app(|app| {
            let c = &mut app.s.canvas;
            let Some(gi) = c.by_gid(gid) else { return };
            let Some(vp) = dom::by_id("viewport") else {
                return;
            };
            let r = vp.get_bounding_client_rect();
            let g = &c.groups[gi];
            let sx = g.x * c.pan.k + c.pan.x;
            let sy = g.y * c.pan.k + c.pan.y;
            if force || sx < 0.0 || sy < 0.0 || sx > r.width() - 100.0 || sy > r.height() - 100.0 {
                // Centered, or from its left edge if it is wider than the
                // view (on a phone), where its name and code start.
                c.pan.x = super::zoom::show_along(g.x, width_of(g), c.pan.k, r.width());
                c.pan.y = 60.0 - g.y * c.pan.k;
                apply_pan(c);
                draw_edges(app);
            }
        });
    });
}

pub(super) fn close_tab(app: &mut App, gi: usize, id: &str) {
    let c = &mut app.s.canvas;
    c.groups[gi].tabs.retain(|t| t != id);
    c.links.retain(|(a, b)| a != id && b != id);
    if c.groups[gi].tabs.is_empty() {
        c.groups.remove(gi);
    } else if c.groups[gi].active == id {
        c.groups[gi].active = c.groups[gi].tabs[0].clone();
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Related {
    Callees,
    Callers,
    UsedBy,
    /// The chains of callers and users from the public API down to the
    /// item (see [`crate::impact`]).
    PublicApi,
}

impl Related {
    /// The kind of a card's button, by its `data-act`.
    pub(crate) fn of_act(act: &str) -> Option<Related> {
        match act {
            "callees" => Some(Related::Callees),
            "callers" => Some(Related::Callers),
            "uses" => Some(Related::UsedBy),
            "public-api" => Some(Related::PublicApi),
            _ => None,
        }
    }
}

/// Opens callees, callers or users of an item next to its card.
/// A second click closes what the first one opened.
pub(crate) fn expand(app: &mut App, id: &str, kind: Related) {
    let d = app.d.clone();
    let Some(it) = d.item(id) else { return };
    if let Some(i) = app.s.canvas.live_expansion(id, kind) {
        let n = app.s.canvas.collapse(i);
        render(app);
        keep_arranged(app, id);
        toast(&format!("Closed {n} {}", kind.noun(n)));
        return;
    }
    if kind == Related::PublicApi {
        open_chains(app, id);
        return;
    }
    let mut targets: Vec<String> = match kind {
        Related::Callees => it.info.calls.iter().map(|c| c.to.clone()).collect(),
        Related::Callers => d.callers.get(id).map_or(Vec::new(), |v| v.to_vec()),
        Related::UsedBy => d
            .used_by
            .get(id)
            .map_or(Vec::new(), |v| v.iter().map(|(f, _)| f.clone()).collect()),
        Related::PublicApi => Vec::new(),
    };
    targets.sort();
    targets.dedup();
    targets.retain(|t| d.item(t).is_some());
    let c = &mut app.s.canvas;
    let (mut vis, hidden): (Vec<String>, Vec<String>) =
        targets.into_iter().partition(|t| c.shows(&d, t));
    if vis.is_empty() {
        toast(&if hidden.is_empty() {
            "Nothing to show".to_string()
        } else {
            format!(
                "All {} are hidden by the privacy view from {}",
                hidden.len(),
                d.mod_label(c.scope.as_deref().unwrap_or_default())
            )
        });
        return;
    }
    super::isolate::reveal(app, &vis);
    let c = &mut app.s.canvas;
    super::keep_reviewed(c, &vis);
    // Changed items first; unchanged ones are only context.
    vis.sort_by(|a, b| {
        let (ia, ib) = (d.item(a).unwrap(), d.item(b).unwrap());
        changed(ib).cmp(&changed(ia)).then_with(|| a.cmp(b))
    });
    let side = if kind == Related::Callees { 1.0 } else { -1.0 };
    let Some(fi) = c.group_of(id) else { return };
    let (fx, fy) = (c.groups[fi].x, c.groups[fi].y);
    let fw = width_of(&c.groups[fi]);
    let mut offset = 0.0;
    let mut opened = 0;
    let mut skipped = 0;
    let mut record = Expansion {
        item: id.to_string(),
        kind,
        cards: Vec::new(),
        links: Vec::new(),
    };
    for t in &vis {
        let c = &mut app.s.canvas;
        let (from, to) = if side > 0.0 {
            (id, t.as_str())
        } else {
            (t.as_str(), id)
        };
        if c.group_of(t).is_some() {
            if c.add_link(from, to) {
                record.links.push((from.to_string(), to.to_string()));
            }
            continue;
        }
        if opened == EXPAND_LIMIT {
            skipped += 1;
            continue;
        }
        // Right of the card, or left of it with its right edge 90 pixels
        // away, once its width is known.
        let x = if side > 0.0 {
            fx + fw + 90.0
        } else {
            fx - MIN_W - 90.0
        };
        let gi = c.add_group(t, x, fy + offset);
        place(&d, c, gi);
        c.add_link(from, to);
        let gid = c.groups[gi].gid;
        record.cards.push((gid, t.clone()));
        opened += 1;
        // Render now, so the next card is placed using this card's real
        // size.
        render(app);
        let c = &mut app.s.canvas;
        if side < 0.0
            && let Some(gi) = c.by_gid(gid)
        {
            let w = width_of(&c.groups[gi]);
            if w != MIN_W {
                c.groups[gi].x = fx - w - 90.0;
                c.groups[gi].y = fy + offset;
                place(&d, c, gi);
                render(app);
            }
        }
        let c = &app.s.canvas;
        if let Some(gi) = c.by_gid(gid) {
            offset = c.groups[gi].y - fy + height_of(&d, &c.groups[gi]) + 30.0;
        }
    }
    let added = !record.cards.is_empty() || !record.links.is_empty();
    let opened_cards = !record.cards.is_empty();
    let first_opened = record.cards.first().map(|&(gid, _)| gid);
    if added {
        app.s.canvas.expansions.push(record);
    }
    render(app);
    if opened_cards {
        keep_arranged(app, id);
    }
    // The cards open beside the card, which is often at the edge of the
    // view: bring the first one in, as for a card opened from a name. The
    // others are below it.
    if let Some(gid) = first_opened {
        nudge_into_view(gid);
    }
    let mut notes = Vec::new();
    if opened > 0 {
        notes.push(format!(
            "Opened {opened} {} (click again or press Undo to close them)",
            kind.noun(opened)
        ));
    }
    if skipped > 0 {
        notes.push(format!(
            "{skipped} more not opened (use Add to canvas… in the header to open them)"
        ));
    }
    if !hidden.is_empty() {
        notes.push(format!(
            "{} {} hidden by the privacy view",
            hidden.len(),
            if hidden.len() > 1 { "are" } else { "is" }
        ));
    }
    if !notes.is_empty() {
        toast(&notes.join(" · "));
    }
}

impl Related {
    fn noun(self, n: usize) -> &'static str {
        match (self, n) {
            (Related::Callees, 1) => "callee",
            (Related::Callees, _) => "callees",
            (Related::Callers, 1) => "caller",
            (Related::Callers, _) => "callers",
            (Related::UsedBy, 1) => "item that uses it",
            (Related::UsedBy, _) => "items that use it",
            (Related::PublicApi, 1) => "card on the way from the public API",
            (Related::PublicApi, _) => "cards on the way from the public API",
        }
    }
}

/// Opens the chains from the public API down to `id` left of its card,
/// like "◂ callers" clicked again and again: each item a column further
/// left the more calls it is away, with connectors along the chains. Cards
/// already open are connected, not moved.
fn open_chains(app: &mut App, id: &str) {
    let d = app.d.clone();
    let paths = crate::impact::impact(&d, id).paths;
    // Each item's distance from `id`. The chains come from one search, so
    // an item shared by several has the same distance in each.
    let mut dist: Vec<(String, usize)> = Vec::new();
    let mut links: Vec<(String, String)> = Vec::new();
    for path in &paths {
        let n = path.len();
        for (i, p) in path.iter().enumerate().take(n - 1) {
            if !dist.iter().any(|(q, _)| q == p) {
                dist.push((p.clone(), n - 1 - i));
            }
            let l = (p.clone(), path[i + 1].clone());
            if !links.contains(&l) {
                links.push(l);
            }
        }
    }
    if dist.is_empty() {
        return;
    }
    let ids: Vec<String> = dist.iter().map(|(t, _)| t.clone()).collect();
    super::isolate::reveal(app, &ids);
    let c = &mut app.s.canvas;
    super::keep_reviewed(c, &ids);
    let Some(fi) = c.group_of(id) else { return };
    let (fx, fy) = (c.groups[fi].x, c.groups[fi].y);
    let mut record = Expansion {
        item: id.to_string(),
        kind: Related::PublicApi,
        cards: Vec::new(),
        links: Vec::new(),
    };
    // Nearest column first: each column's right edge is 90 pixels left of
    // the column right of it, whose width is known once it is rendered.
    dist.sort_by_key(|(_, k)| *k);
    let mut right = fx - 90.0;
    let mut left = fx;
    let mut col = 0;
    let mut next_y = fy;
    for (t, k) in &dist {
        if *k != col {
            if col > 0 {
                right = left - 90.0;
            }
            col = *k;
            left = right;
            next_y = fy;
        }
        let c = &mut app.s.canvas;
        if let Some(gi) = c.group_of(t) {
            left = left.min(c.groups[gi].x);
            continue;
        }
        let gi = c.add_group(t, right - MIN_W, next_y);
        place(&d, c, gi);
        let gid = c.groups[gi].gid;
        record.cards.push((gid, t.clone()));
        // Render now, so the card is placed using its real size.
        render(app);
        let c = &mut app.s.canvas;
        let Some(gi) = c.by_gid(gid) else { continue };
        let w = width_of(&c.groups[gi]);
        if w != MIN_W {
            c.groups[gi].x = right - w;
            c.groups[gi].y = next_y;
            place(&d, c, gi);
            render(app);
        }
        let c = &app.s.canvas;
        if let Some(gi) = c.by_gid(gid) {
            left = left.min(c.groups[gi].x);
            next_y = c.groups[gi].y + height_of(&d, &c.groups[gi]) + 30.0;
        }
    }
    let c = &mut app.s.canvas;
    let opened: Vec<&str> = record.cards.iter().map(|(_, t)| t.as_str()).collect();
    for (from, to) in &links {
        let new = opened.contains(&from.as_str()) || opened.contains(&to.as_str());
        if c.add_link(from, to) && !new {
            record.links.push((from.clone(), to.clone()));
        }
    }
    let n = record.cards.len();
    if n > 0 || !record.links.is_empty() {
        c.expansions.push(record);
    }
    render(app);
    if n > 0 {
        keep_arranged(app, id);
    }
    let tops = paths.len();
    let from = format!(
        "{tops} public item{} reach{} it",
        if tops > 1 { "s" } else { "" },
        if tops > 1 { "" } else { "es" }
    );
    let what = if n > 0 {
        format!(
            "{from}: opened {n} {} (click again or press Undo to close them)",
            Related::PublicApi.noun(n)
        )
    } else {
        format!("{from}, all already open")
    };
    let c = &app.s.canvas;
    let hidden = dist.iter().filter(|(t, _)| !c.shows(&d, t)).count();
    let hidden_note = if hidden > 0 {
        format!(
            " · {hidden} {} hidden by the privacy view",
            if hidden > 1 { "are" } else { "is" }
        )
    } else {
        String::new()
    };
    toast(&(what + &hidden_note));
}

/// The members of `it` that "members as tabs" opens: not its trait impls,
/// which have no card of their own to show, nor what the privacy view hides.
pub(super) fn tab_members<'a>(d: &'a Data, c: &Canvas, it: &Item) -> Vec<&'a Item> {
    d.members(it)
        .into_iter()
        .filter(|m| m.info.kind != Kind::Impl && c.shows(d, &m.info.id))
        .collect()
}

/// Opens all members of a type in one tabbed card, below the type's card,
/// and brings it into view.
pub(super) fn members_as_tabs(app: &mut App, id: &str) {
    let d = app.d.clone();
    let Some(it) = d.item(id) else { return };
    let c = &mut app.s.canvas;
    let members = tab_members(&d, c, it);
    if members.is_empty() {
        return;
    }
    let ids: Vec<String> = members.iter().map(|m| m.info.id.clone()).collect();
    super::isolate::reveal(app, &ids);
    let c = &mut app.s.canvas;
    super::keep_reviewed(c, &ids);
    let Some(fi) = c.group_of(id) else { return };
    let gi = match members.iter().find_map(|m| c.group_of(&m.info.id)) {
        Some(gi) => gi,
        None => {
            let (x, y) = (
                c.groups[fi].x,
                c.groups[fi].y + height_of(&d, &c.groups[fi]) + 40.0,
            );
            let gi = c.add_group(&members[0].info.id, x, y);
            place(&d, c, gi);
            c.add_link(id, &members[0].info.id);
            gi
        }
    };
    let gid = c.groups[gi].gid;
    for m in &members {
        let mid = &m.info.id;
        // Take the member out of any other card first.
        if let Some(oi) = c.group_of(mid)
            && c.groups[oi].gid != gid
        {
            c.groups[oi].tabs.retain(|t| t != mid);
            if c.groups[oi].tabs.is_empty() {
                c.groups.remove(oi);
            } else if &c.groups[oi].active == mid {
                c.groups[oi].active = c.groups[oi].tabs[0].clone();
            }
        }
        let gi = c.by_gid(gid).unwrap();
        if !c.groups[gi].tabs.contains(mid) {
            c.groups[gi].tabs.push(mid.clone());
        }
    }
    let gi = c.by_gid(gid).unwrap();
    c.groups[gi].active = members
        .iter()
        .find(|m| changed(m))
        .map_or_else(|| c.groups[gi].tabs[0].clone(), |m| m.info.id.clone());
    render(app);
    // The members' card is below the type's, so often past the bottom of
    // the view. If a member already had a card, that one can be anywhere.
    flash(gid);
    settle(gid);
    nudge(gid, f64::INFINITY);
}
