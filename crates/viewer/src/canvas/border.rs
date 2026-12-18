//! Tags at the border of the view for connectors that leave it: where a
//! connector from a card in view runs off screen, a tag at the border
//! names the card at its other end, and a click on the tag goes there.
//!
//! The connectors are drawn in canvas coordinates by [`draw_edges`], which
//! keeps their shapes here; the tags are placed in screen coordinates,
//! again each time the view moves (see [`super::apply_pan`]).
//!
//! [`draw_edges`]: super::draw_edges

use super::Pan;
use crate::code::esc;
use crate::dom;
use std::cell::RefCell;

/// A connector as [`draw_edges`](super::draw_edges) drew it.
pub(super) struct Line {
    /// The cards at its ends (by group), from where it starts to where its
    /// arrow points.
    pub gids: [u32; 2],
    /// The cards' boxes, in canvas coordinates.
    pub rects: [super::edges::Rect; 2],
    /// The names of their items.
    pub names: [String; 2],
    /// The connector, from its start to its end, in canvas coordinates: its
    /// corners, or points along a curve.
    pub points: Vec<(f64, f64)>,
    /// What it shows, as in its class: `call`, `use`, `member`, `link`.
    pub kind: &'static str,
    /// For a call, its color (see `call_colors`).
    pub color: usize,
    /// Its tooltip, such as "`a` calls `b`".
    pub title: String,
}

thread_local! {
    static LINES: RefCell<Vec<Line>> = const { RefCell::new(Vec::new()) };
    /// The boxes of the cards shown, in canvas coordinates, which tags
    /// don't cover.
    static CARDS: RefCell<Vec<super::edges::Rect>> = const { RefCell::new(Vec::new()) };
    /// The tags last shown, to leave the page alone while panning doesn't
    /// change them.
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Keeps the connectors just drawn, and the cards, and tags the connectors
/// that leave the view.
pub(super) fn set_lines(lines: Vec<Line>, cards: Vec<super::edges::Rect>, pan: Pan) {
    LINES.with(|l| *l.borrow_mut() = lines);
    CARDS.with(|c| *c.borrow_mut() = cards);
    draw(pan);
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

/// One tag: where a connector leaves the view, and the card it goes to.
#[derive(Debug)]
struct Tag {
    side: Side,
    /// Where it leaves the view, along the side (from the top or left).
    at: f64,
    /// How far from the side the tag sits: 0 at the border, or, where the
    /// connector ends in view at a card whose head is out of view, where it
    /// meets the card's edge, so the tag sits just outside the card.
    inset: f64,
    /// The card it goes to, and the connector's end there.
    gid: u32,
    end: (f64, f64),
    name: String,
    kind: &'static str,
    color: usize,
    title: String,
    /// How far the end is from the view, to keep the closest where there
    /// is no room for all.
    away: f64,
}

/// How long a stretch of a connector that passes through the view must be
/// in view, in pixels, for tags.
const MIN_SHOWN: f64 = 40.0;
/// How close, in pixels, connectors to one card leave the view on one side
/// to get one tag.
const NEAR: f64 = 80.0;
/// Space between tags along a side, and between a tag and the border.
const GAP: f64 = 4.0;
/// Room left free in each corner of the left and right sides, for the tags
/// at the top and bottom.
const CORNER: f64 = 28.0;
/// Approximate width of a character of the tags' font, as in `LABEL_CHAR`.
const CHAR: f64 = 6.6;
/// A tag's padding and arrow, beside its name.
const PAD: f64 = 26.0;
/// The widest a tag gets, as a share of the view's width; its name is cut
/// short beyond that.
const MAX_SHARE: f64 = 0.4;
const MAX_W: f64 = 240.0;

/// Places the tags for the view at `pan`.
pub(super) fn draw(pan: Pan) {
    let Some(vp) = dom::by_id("viewport") else {
        return;
    };
    let (w, h) = (vp.client_width() as f64, vp.client_height() as f64);
    // A touch screen gets larger tags, to be tapped.
    let coarse = dom::window()
        .match_media("(pointer: coarse)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    let th = if coarse { 28.0 } else { 20.0 };
    let max_w = (w * MAX_SHARE).min(MAX_W);
    let tags = LINES.with(|l| tags(&l.borrow(), pan, w, h));
    let html = if w > 0.0 && h > 0.0 {
        let avoid = minimap_box(&vp);
        let cards: Vec<(f64, f64, f64, f64)> = CARDS.with(|c| {
            c.borrow()
                .iter()
                .map(|r| {
                    let (x, y) = (r.x * pan.k + pan.x, r.y * pan.k + pan.y);
                    (x, y, x + r.w * pan.k, y + r.h * pan.k)
                })
                .collect()
        });
        layout(tags, w, h, th, max_w, avoid, &cards)
    } else {
        String::new()
    };
    let changed = SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        let changed = *s != html;
        if changed {
            s.clone_from(&html);
        }
        changed
    });
    if changed {
        dom::set_html("edge-tags", &html);
    }
}

/// Whether the screen has no hover, as a touch screen: a tag shrunk to its
/// arrow then shows its name on a first tap.
pub(super) fn no_hover() -> bool {
    dom::window()
        .match_media("(hover: none)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches())
}

/// The box of the minimap in the view's coordinates, if one is shown:
/// the tags leave it free.
fn minimap_box(vp: &web_sys::Element) -> Option<(f64, f64, f64, f64)> {
    let m = dom::by_id("minimap")?;
    let r = m.get_bounding_client_rect();
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return None;
    }
    let v = vp.get_bounding_client_rect();
    Some((
        r.left() - v.left(),
        r.top() - v.top(),
        r.right() - v.left(),
        r.bottom() - v.top(),
    ))
}

/// Where the connectors leave a view `w` by `h` at `pan`: for each end of
/// a connector that is out of view, where the connector runs in view, one
/// tag where it last leaves the view towards that end, naming the card
/// there. A connector that only passes through the view gets a tag at
/// each side. None for a card whose head is in view, whose name can be
/// read there; but one for a card partly in view without its head, just
/// outside the card where the connector meets it, since its name can't be
/// read.
fn tags(lines: &[Line], pan: Pan, w: f64, h: f64) -> Vec<Tag> {
    let screen = |(x, y): (f64, f64)| (x * pan.k + pan.x, y * pan.k + pan.y);
    let inside = |(x, y): (f64, f64)| x >= 0.0 && x <= w && y >= 0.0 && y <= h;
    // Whether the card's name can be read: its head is in view from top
    // to bottom, and so is where its name starts, at its left.
    let head_in_view = |r: &super::edges::Rect| {
        let (x0, y0) = screen((r.x, r.y));
        let y1 = y0 + (40.0 * pan.k).min(r.h * pan.k);
        y0 >= 0.0 && y1 <= h && x0 >= -8.0 * pan.k && x0 + 60.0 <= w
    };
    let mut out = Vec::new();
    for l in lines {
        let mut pts: Vec<(f64, f64)> = l.points.iter().map(|&p| screen(p)).collect();
        // How much of it is in view: a connector that only passes by a
        // corner of the view gets no tags, which would only crowd the
        // border. One that ends in view gets one however little of it is
        // in view, such as where a card fills a phone's screen.
        let ends_in_view =
            pts.first().is_some_and(|&p| inside(p)) || pts.last().is_some_and(|&p| inside(p));
        let shown: f64 = pts
            .windows(2)
            .filter_map(|s| {
                let (t0, t1) = clip(s[0], s[1], w, h)?;
                Some((t1 - t0) * (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1))
            })
            .sum();
        if shown == 0.0 || (!ends_in_view && shown < MIN_SHOWN) {
            continue;
        }
        // The end at `b` first, then the one at `a`, with the connector
        // reversed to run towards it.
        for far in [1, 0] {
            if far == 0 {
                pts.reverse();
            }
            let end = pts[pts.len() - 1];
            if head_in_view(&l.rects[far]) {
                continue;
            }
            let place = if inside(end) {
                pts.len()
                    .checked_sub(2)
                    .and_then(|i| entry(pts[i], end, w, h))
            } else {
                last_exit(&pts, w, h).map(|(side, at)| (side, at, 0.0))
            };
            let Some((side, at, inset)) = place else {
                continue;
            };
            let (ex, ey) = end;
            out.push(Tag {
                side,
                at,
                inset,
                gid: l.gids[far],
                end: l.points[if far == 0 { 0 } else { l.points.len() - 1 }],
                name: l.names[far].clone(),
                kind: l.kind,
                color: l.color,
                title: l.title.clone(),
                away: (ex - ex.clamp(0.0, w)).hypot(ey - ey.clamp(0.0, h)),
            });
        }
    }
    out
}

/// Where the connector `pts` (in screen coordinates), whose end is out of
/// a view `w` by `h`, last leaves the view on its way there: the side, and
/// the place along it.
fn last_exit(pts: &[(f64, f64)], w: f64, h: f64) -> Option<(Side, f64)> {
    pts.windows(2)
        .filter_map(|s| {
            let (t0, t1) = clip(s[0], s[1], w, h)?;
            let t = (t0 + t1) / 2.0;
            let mid = (
                s[0].0 + t * (s[1].0 - s[0].0),
                s[0].1 + t * (s[1].1 - s[0].1),
            );
            Some((mid, s[1]))
        })
        .next_back()
        .and_then(|(p, q)| exit(p, q, w, h))
}

/// Where a tag goes for a connector whose last stretch, from `p` to `end`,
/// ends in a view `w` by `h` at the edge of a card: on the side the card
/// lies on, as seen from the connector, inset to the card's edge. None
/// where the card's edge leaves no room beside it.
fn entry(p: (f64, f64), end: (f64, f64), w: f64, h: f64) -> Option<(Side, f64, f64)> {
    let (dx, dy) = (end.0 - p.0, end.1 - p.1);
    let (side, at, inset, room) = if dx.abs() >= dy.abs() {
        if dx < 0.0 {
            (Side::Left, end.1, end.0, w - end.0)
        } else {
            (Side::Right, end.1, w - end.0, end.0)
        }
    } else if dy < 0.0 {
        (Side::Top, end.0, end.1, h - end.1)
    } else {
        (Side::Bottom, end.0, h - end.1, end.1)
    };
    (room >= COMPACT + 2.0 * GAP && (dx, dy) != (0.0, 0.0)).then_some((side, at, inset))
}

/// The part of the segment from `p` to `q` that is in a view `w` by `h`,
/// as shares of its length from `p`; none if no part of it is.
fn clip(p: (f64, f64), q: (f64, f64), w: f64, h: f64) -> Option<(f64, f64)> {
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (d, lo, hi) in [(dx, -p.0, w - p.0), (dy, -p.1, h - p.1)] {
        if d == 0.0 {
            if lo > 0.0 || hi < 0.0 {
                return None;
            }
            continue;
        }
        let (a, b) = (lo / d, hi / d);
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    (t0 < t1).then_some((t0, t1))
}

/// Where the segment from `p` (in the view `w` by `h`) to `q` (out of it)
/// crosses the border: the side, and the place along it.
fn exit(p: (f64, f64), q: (f64, f64), w: f64, h: f64) -> Option<(Side, f64)> {
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    // The first border the segment reaches, as a share `t` of its length.
    let mut best: Option<(f64, Side, f64)> = None;
    let mut try_side = |t: f64, side: Side, at: f64| {
        if (0.0..=1.0).contains(&t) && best.is_none_or(|b| t < b.0) {
            best = Some((t, side, at));
        }
    };
    if dx > 0.0 {
        let t = (w - p.0) / dx;
        try_side(t, Side::Right, p.1 + t * dy);
    }
    if dx < 0.0 {
        let t = -p.0 / dx;
        try_side(t, Side::Left, p.1 + t * dy);
    }
    if dy > 0.0 {
        let t = (h - p.1) / dy;
        try_side(t, Side::Bottom, p.0 + t * dx);
    }
    if dy < 0.0 {
        let t = -p.1 / dy;
        try_side(t, Side::Top, p.0 + t * dx);
    }
    best.map(|(_, side, at)| (side, at))
}

/// A tag as placed: its group of tags for one card, and its box along the
/// side.
struct Placed<'a> {
    tags: Vec<&'a Tag>,
    at: f64,
    /// Its length along the side, and its width across it.
    size: f64,
    across: f64,
    /// Shrunk to an arrow, since the whole tag would cover a card.
    compact: bool,
}

/// How far a shrunk tag reaches into the view: less than the margin the
/// view keeps beside a card it shows from its edge (see `zoom::MARGIN`).
const COMPACT: f64 = 16.0;

/// The tags' HTML, placed along the sides of a view `w` by `h`: one tag
/// for connectors to one card that leave close together on one side,
/// tags pushed apart where they would overlap, and where a side has no
/// room for all, the ones going farthest put together into one "+N" tag.
/// A tag that would cover one of the `cards` (boxes in the view's
/// coordinates: left, top, right, bottom) is shrunk to an arrow at the
/// border, which shows the name on hover or a first tap. `th` is a tag's
/// height, `max_w` its greatest width. Tags leave the box `avoid` free.
fn layout(
    tags: Vec<Tag>,
    w: f64,
    h: f64,
    th: f64,
    max_w: f64,
    avoid: Option<(f64, f64, f64, f64)>,
    cards: &[(f64, f64, f64, f64)],
) -> String {
    // Touch screens' larger tags have a larger font (see the style sheet).
    let ch = if th > 20.0 { CHAR * 12.0 / 11.0 } else { CHAR };
    let mut out = String::new();
    // Each side, and each place inside the view where tags sit beside a
    // card (see `Tag::inset`), in turn.
    let mut lanes: Vec<(Side, f64)> = tags.iter().map(|t| (t.side, t.inset)).collect();
    lanes.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    lanes.dedup_by(|a, b| a.0 == b.0 && (a.1 - b.1).abs() < 0.5);
    for (side, inset) in lanes {
        let vertical = matches!(side, Side::Left | Side::Right);
        // How wide a tag may get, in the room left beside a card.
        let max_w = max_w.min(if vertical { w } else { h } - inset - 2.0 * GAP);
        let width = |name: &str| (name.chars().count() as f64 * ch + PAD).min(max_w);
        // The stretch of the side the tags may use.
        let (mut lo, mut hi) = if vertical {
            (CORNER, h - CORNER)
        } else {
            (GAP, w - GAP)
        };
        if let Some((x0, y0, x1, y1)) = avoid {
            match side {
                Side::Right if x1 >= w - inset - max_w && x0 <= w - inset => hi = hi.min(y0 - GAP),
                Side::Left if x0 <= inset + max_w && x1 >= inset => lo = lo.max(y1 + GAP),
                Side::Bottom if y1 >= h - inset - th - GAP && y0 <= h - inset => {
                    hi = hi.min(x0 - GAP)
                }
                Side::Top if y0 <= inset + th + GAP && y1 >= inset => lo = lo.max(x1 + GAP),
                _ => {}
            }
        }
        if hi - lo < th {
            continue;
        }
        let mut all: Vec<Placed> = Vec::new();
        let mut on_side: Vec<&Tag> = tags
            .iter()
            .filter(|t| t.side == side && (t.inset - inset).abs() < 0.5)
            .collect();
        on_side.sort_by(|a, b| a.at.total_cmp(&b.at));
        for t in on_side {
            // Close by: one tag for both, where the first one leaves.
            let near = |g: &&mut Placed| {
                g.tags[0].gid == t.gid && t.at - g.tags[g.tags.len() - 1].at < NEAR
            };
            match all.iter_mut().find(near) {
                Some(g) => g.tags.push(t),
                None => all.push(Placed {
                    at: t.at,
                    size: th,
                    across: th,
                    tags: vec![t],
                    compact: false,
                }),
            }
        }
        // By distance of the closest card, for where a side has no room
        // for all: the tags of the closest cards stay, and one more tag
        // counts the others.
        all.sort_by(|a, b| {
            let away = |g: &Placed| g.tags.iter().map(|t| t.away).fold(f64::MAX, f64::min);
            away(a).total_cmp(&away(b))
        });
        let more_size = if vertical { th } else { width("+99") };
        // Placed again with the tags that would cover a card shrunk, until
        // none does (shrinking moves the others less, so this ends soon).
        let (rest, mut starts);
        loop {
            for g in &mut all {
                // With room for the count of connectors.
                let n = if g.tags.len() > 1 { 22.0 } else { 0.0 };
                let full = (width(&g.tags[0].name) + n).min(max_w);
                (g.size, g.across) = match (g.compact, vertical) {
                    (true, _) => (th, COMPACT),
                    (false, true) => (th, full),
                    (false, false) => (full, th),
                };
            }
            let mut n = all.len();
            let used = |gs: &[Placed]| gs.iter().map(|g| g.size + GAP).sum::<f64>();
            if used(&all) > hi - lo {
                while n > 0 && used(&all[..n]) + more_size + GAP > hi - lo {
                    n -= 1;
                }
            }
            let mut shown: Vec<&Placed> = all[..n].iter().collect();
            shown.sort_by(|a, b| a.at.total_cmp(&b.at));
            let mut boxes: Vec<(f64, f64)> = shown.iter().map(|g| (g.at, g.size)).collect();
            if n < all.len() {
                // At the end of the side, past the others.
                boxes.push((hi, more_size));
            }
            starts = spread(&boxes, lo, hi);
            let covering: Vec<f64> = shown
                .iter()
                .zip(&starts)
                .filter(|(g, start)| {
                    let b = tag_box(side, inset, **start, g.size, g.across, w, h);
                    !g.compact && cards.iter().any(|c| overlap(b, *c))
                })
                .map(|(g, _)| g.at)
                .collect();
            if covering.is_empty() {
                rest = all.len() - n;
                break;
            }
            for g in &mut all {
                g.compact |= covering.contains(&g.at);
            }
        }
        let mut shown: Vec<&Placed> = all[..all.len() - rest].iter().collect();
        shown.sort_by(|a, b| a.at.total_cmp(&b.at));
        for (g, &start) in shown.iter().zip(&starts) {
            out.push_str(&tag_html(side, inset, start, g, th, max_w));
        }
        if rest > 0 {
            let names: Vec<&str> = all[all.len() - rest..]
                .iter()
                .map(|g| g.tags[0].name.as_str())
                .collect();
            out.push_str(&more_html(
                side,
                inset,
                starts[starts.len() - 1],
                more_size,
                &names,
                th,
            ));
        }
    }
    out
}

/// The box of a tag on `side` of a view `w` by `h`, `inset` from it,
/// starting at `start` along the side, `size` long and `across` wide: left,
/// top, right, bottom.
fn tag_box(
    side: Side,
    inset: f64,
    start: f64,
    size: f64,
    across: f64,
    w: f64,
    h: f64,
) -> (f64, f64, f64, f64) {
    let d = inset + GAP;
    match side {
        Side::Left => (d, start, d + across, start + size),
        Side::Right => (w - d - across, start, w - d, start + size),
        Side::Top => (start, d, start + size, d + across),
        Side::Bottom => (start, h - d - across, start + size, h - d),
    }
}

fn overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
}

/// Where boxes along a line start: each centered on its place (`at`,
/// `size`) where it can be, but pushed apart so that none overlap, all
/// between `lo` and `hi`. The boxes are in order of their places and fit.
fn spread(boxes: &[(f64, f64)], lo: f64, hi: f64) -> Vec<f64> {
    let mut starts: Vec<f64> = Vec::with_capacity(boxes.len());
    // Forwards: no box before `lo` or over the one before it.
    let mut next = lo;
    for &(at, size) in boxes {
        let s = (at - size / 2.0).max(next);
        starts.push(s);
        next = s + size + GAP;
    }
    // Backwards: none past `hi` or over the one after it.
    let mut limit = hi;
    for (s, &(_, size)) in starts.iter_mut().zip(boxes).rev() {
        *s = s.min(limit - size);
        limit = *s - GAP;
    }
    starts
}

/// The arrow on a tag, pointing out of the view.
fn arrow(side: Side) -> &'static str {
    match side {
        Side::Top => "↑",
        Side::Right => "→",
        Side::Bottom => "↓",
        Side::Left => "←",
    }
}

/// Where a tag goes, as CSS: from the border it sits at (`inset` from
/// it), and along it.
fn position(side: Side, inset: f64, start: f64) -> String {
    let d = inset + GAP;
    match side {
        Side::Top => format!("top:{d:.0}px;left:{start:.0}px"),
        Side::Bottom => format!("bottom:{d:.0}px;left:{start:.0}px"),
        Side::Left => format!("left:{d:.0}px;top:{start:.0}px"),
        Side::Right => format!("right:{d:.0}px;top:{start:.0}px"),
    }
}

fn side_class(side: Side) -> &'static str {
    match side {
        Side::Top => "top",
        Side::Right => "right",
        Side::Bottom => "bottom",
        Side::Left => "left",
    }
}

fn tag_html(side: Side, inset: f64, start: f64, g: &Placed, th: f64, max_w: f64) -> String {
    let t = g.tags[0];
    let callc = if t.kind == "call" {
        format!(r#" data-callc="{}""#, t.color)
    } else {
        String::new()
    };
    let mut title = format!("{}. Click to go to {}.", t.title, t.name);
    if g.tags.len() > 1 {
        title = format!(
            "{} connectors to {} leave the view here. Click to go there.",
            g.tags.len(),
            t.name
        );
    }
    let count = if g.tags.len() > 1 {
        format!(r#"<span class="et-n">{}</span>"#, g.tags.len())
    } else {
        String::new()
    };
    let name = format!(r#"<span class="et-name">{}</span>{count}"#, esc(&t.name));
    let a = format!(r#"<span class="et-arrow">{}</span>"#, arrow(side));
    // Along the top and bottom, as wide as `layout` made room for. A
    // shrunk tag gets its size from the style sheet, which shows it whole
    // on hover or after a first tap (class `open`, see `events`).
    let size = match (g.compact, side) {
        (true, _) => format!("--th:{th}px;--max-w:{max_w:.0}px"),
        (false, Side::Top | Side::Bottom) => format!("height:{th}px;width:{:.0}px", g.size),
        (false, Side::Left | Side::Right) => format!("height:{th}px;max-width:{max_w:.0}px"),
    };
    let inner = match side {
        Side::Left | Side::Top => format!("{a}{name}"),
        Side::Right | Side::Bottom => format!("{name}{a}"),
    };
    format!(
        r#"<button class="edge-tag {} {}{}"{callc} data-tag-gid="{}" data-tag-end="{:.1},{:.1}" style="{};{size}" title="{}">{inner}</button>"#,
        side_class(side),
        t.kind,
        if g.compact { " compact" } else { "" },
        t.gid,
        t.end.0,
        t.end.1,
        position(side, inset, start),
        esc(&title),
    )
}

/// The tag that stands for the tags with no room on a side.
fn more_html(side: Side, inset: f64, start: f64, size: f64, names: &[&str], th: f64) -> String {
    let w = if matches!(side, Side::Top | Side::Bottom) {
        format!(";width:{size:.0}px")
    } else {
        String::new()
    };
    format!(
        r#"<span class="edge-tag more {}" style="{};height:{th}px{w}" title="{}">+{}</span>"#,
        side_class(side),
        position(side, inset, start),
        esc(&format!(
            "More connectors leave the view here, to {}",
            names.join(", ")
        )),
        names.len(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_finds_the_first_border() {
        // Out to the right, through the right side.
        assert_eq!(
            exit((50.0, 50.0), (150.0, 50.0), 100.0, 100.0),
            Some((Side::Right, 50.0))
        );
        // Out through the bottom right corner region: the bottom comes first.
        assert_eq!(
            exit((50.0, 50.0), (150.0, 250.0), 100.0, 100.0),
            Some((Side::Bottom, 75.0))
        );
        assert_eq!(
            exit((10.0, 10.0), (10.0, -30.0), 100.0, 100.0),
            Some((Side::Top, 10.0))
        );
    }

    #[test]
    fn clip_finds_the_part_in_view() {
        // Passes through the view, from left of it to right of it.
        assert_eq!(
            clip((-100.0, 50.0), (200.0, 50.0), 100.0, 100.0),
            Some((1.0 / 3.0, 2.0 / 3.0))
        );
        assert_eq!(clip((-100.0, 150.0), (200.0, 150.0), 100.0, 100.0), None);
        assert_eq!(
            clip((50.0, 50.0), (50.0, 150.0), 100.0, 100.0),
            Some((0.0, 0.5))
        );
    }

    fn tag(side: Side, at: f64, gid: u32, away: f64) -> Tag {
        Tag {
            side,
            at,
            inset: 0.0,
            gid,
            end: (0.0, 0.0),
            name: format!("item{gid}"),
            kind: "call",
            color: 0,
            title: String::new(),
            away,
        }
    }

    #[test]
    fn layout_groups_tags_of_one_card() {
        let html = layout(
            vec![
                tag(Side::Right, 100.0, 1, 0.0),
                tag(Side::Right, 130.0, 1, 0.0),
                // Far from the others: a tag of its own.
                tag(Side::Right, 400.0, 1, 0.0),
            ],
            800.0,
            600.0,
            20.0,
            240.0,
            None,
            &[],
        );
        assert_eq!(html.matches("edge-tag ").count(), 2);
        assert!(html.contains(r#"<span class="et-n">2</span>"#), "{html}");
    }

    #[test]
    fn layout_counts_the_tags_with_no_room() {
        // Room for four tags on a side 100 pixels long, after the corners:
        // the three closest stay, and one more tag counts the other five.
        let tags = (0..8)
            .map(|i| tag(Side::Left, 40.0 + f64::from(i), i, f64::from(i)))
            .collect();
        let html = layout(tags, 800.0, 100.0 + 2.0 * CORNER, 20.0, 240.0, None, &[]);
        assert_eq!(html.matches("data-tag-gid").count(), 3);
        assert!(html.contains(">+5</span>"));
        for i in 0..3 {
            assert!(html.contains(&format!(r#"data-tag-gid="{i}""#)));
        }
    }

    #[test]
    fn layout_leaves_the_minimap_free() {
        // A minimap in the bottom right corner: no room on the right side
        // below its top.
        let html = layout(
            vec![tag(Side::Right, 550.0, 1, 0.0)],
            800.0,
            600.0,
            20.0,
            240.0,
            Some((550.0, 400.0, 790.0, 590.0)),
            &[],
        );
        let top: f64 = html
            .split("top:")
            .nth(1)
            .and_then(|r| r.split("px").next())
            .and_then(|v| v.parse().ok())
            .unwrap();
        assert!(top + 20.0 <= 400.0, "{html}");
    }

    #[test]
    fn layout_shrinks_a_tag_over_a_card() {
        // A card from 24 pixels right of the left border: the tag would
        // cover it, its arrow alone doesn't.
        let tags = vec![
            tag(Side::Left, 300.0, 1, 0.0),
            tag(Side::Left, 500.0, 2, 0.0),
        ];
        let card = (24.0, 100.0, 700.0, 400.0);
        let html = layout(tags, 800.0, 600.0, 20.0, 240.0, None, &[card]);
        let compact: Vec<&str> = html
            .split("<button")
            .filter(|b| b.contains("compact"))
            .collect();
        assert_eq!(compact.len(), 1, "{html}");
        assert!(compact[0].contains(r#"data-tag-gid="1""#));
        assert!(!overlap(
            tag_box(Side::Left, 0.0, 290.0, 20.0, COMPACT, 800.0, 600.0),
            card
        ));
    }

    /// A connector from a card at the right of an 800 by 600 view to the
    /// right edge, at x = 40, of a card at (`left`, `top`), 1000 high.
    fn line_to_card_at(left: f64, top: f64) -> Vec<Tag> {
        use super::super::edges::Rect;
        let line = Line {
            gids: [1, 2],
            rects: [
                Rect {
                    x: 600.0,
                    y: 100.0,
                    w: 150.0,
                    h: 200.0,
                },
                Rect {
                    x: left,
                    y: top,
                    w: 40.0 - left,
                    h: 1000.0,
                },
            ],
            names: ["a".into(), "b".into()],
            points: vec![(600.0, 250.0), (40.0, 250.0)],
            kind: "call",
            color: 0,
            title: String::new(),
        };
        let pan = Pan {
            x: 0.0,
            y: 0.0,
            k: 1.0,
        };
        tags(&[line], pan, 800.0, 600.0)
    }

    #[test]
    fn tags_a_card_in_view_without_its_head() {
        // Its head above the view: a tag beside its edge, pointing at it.
        let tags = line_to_card_at(-300.0, -400.0);
        assert_eq!(tags.len(), 1, "{tags:?}");
        assert_eq!(tags[0].gid, 2);
        assert_eq!(tags[0].side, Side::Left);
        assert_eq!((tags[0].at, tags[0].inset), (250.0, 40.0));
        // Its head in view, but not where its name starts: still a tag.
        assert_eq!(line_to_card_at(-300.0, 50.0).len(), 1);
        // Its head in view: no tag.
        assert!(line_to_card_at(-5.0, 50.0).is_empty());
    }

    #[test]
    fn entry_points_at_the_card_from_each_side() {
        let (w, h) = (800.0, 600.0);
        // Running left into a card's right edge at x = 40: the card lies
        // to the left.
        assert_eq!(
            entry((300.0, 250.0), (40.0, 250.0), w, h),
            Some((Side::Left, 250.0, 40.0))
        );
        assert_eq!(
            entry((300.0, 250.0), (700.0, 250.0), w, h),
            Some((Side::Right, 250.0, 100.0))
        );
        assert_eq!(
            entry((300.0, 250.0), (300.0, 30.0), w, h),
            Some((Side::Top, 300.0, 30.0))
        );
        assert_eq!(
            entry((300.0, 250.0), (300.0, 500.0), w, h),
            Some((Side::Bottom, 300.0, 100.0))
        );
        // A card that leaves no room beside its edge: none.
        assert_eq!(entry((790.0, 250.0), (785.0, 250.0), w, h), None);
    }

    #[test]
    fn layout_puts_inset_tags_beside_the_card() {
        let mut t = tag(Side::Left, 250.0, 2, 0.0);
        t.inset = 40.0;
        let card = (-300.0, -400.0, 40.0, 600.0);
        let html = layout(vec![t], 800.0, 600.0, 20.0, 240.0, None, &[card]);
        assert!(html.contains("left:44px;top:240px"), "{html}");
        assert!(!html.contains("compact"), "{html}");
    }

    #[test]
    fn spread_pushes_tags_apart_and_inside() {
        let s = spread(&[(10.0, 20.0), (12.0, 20.0), (95.0, 20.0)], 0.0, 100.0);
        assert_eq!(s, vec![0.0, 24.0, 80.0]);
        // Crowded at the end: pushed back from `hi`.
        let s = spread(&[(98.0, 20.0), (99.0, 20.0)], 0.0, 100.0);
        assert_eq!(s, vec![56.0, 80.0]);
    }
}
