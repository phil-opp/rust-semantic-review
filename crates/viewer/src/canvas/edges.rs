//! Connectors between cards, and frames around the cards of a module.

use super::detour::{self, HEAD_CLEAR, Seg};
use super::{Canvas, Group, card_el, minimap, visible};
use crate::code::esc;
use crate::data::{Data, within};
use crate::indirect;
use crate::{App, dom, route};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
}

pub(super) fn card_rect(g: &Group) -> Option<Rect> {
    let el = card_el(g.gid)?;
    let (w, h) = dom::offset_size(&el);
    Some(Rect {
        x: g.x,
        y: g.y,
        w,
        h,
    })
}

/// A cubic Bézier curve: start, two control points, end.
type Cubic = [(f64, f64); 4];

fn cubic_d(c: Cubic) -> String {
    let [p1, c1, c2, p2] = c;
    format!(
        "M{},{} C{},{} {},{} {},{}",
        p1.0, p1.1, c1.0, c1.1, c2.0, c2.1, p2.0, p2.1
    )
}

/// The point halfway along a curve.
fn cubic_mid(c: Cubic) -> (f64, f64) {
    let [p1, c1, c2, p2] = c;
    (
        (p1.0 + 3.0 * c1.0 + 3.0 * c2.0 + p2.0) / 8.0,
        (p1.1 + 3.0 * c1.1 + 3.0 * c2.1 + p2.1) / 8.0,
    )
}

/// Points along a curve, to tell where it leaves the view.
fn cubic_points([p0, p1, p2, p3]: Cubic) -> Vec<(f64, f64)> {
    (0..=16)
        .map(|i| {
            let t = f64::from(i) / 16.0;
            let u = 1.0 - t;
            let f = |a: f64, b: f64, c: f64, d: f64| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            (f(p0.0, p1.0, p2.0, p3.0), f(p0.1, p1.1, p2.1, p3.1))
        })
        .collect()
}

fn edge_curve(a: Rect, b: Rect) -> Cubic {
    let (acx, acy) = (a.x + a.w / 2.0, a.y + a.h / 2.0);
    let (bcx, bcy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
    if (bcx - acx).abs() > (a.w + b.w) / 2.0 - 40.0 {
        let dir = if bcx > acx { 1.0 } else { -1.0 };
        let p1 = (
            if dir > 0.0 { a.x + a.w } else { a.x },
            (a.y + 40.0).min(acy),
        );
        let p2 = (
            if dir > 0.0 { b.x } else { b.x + b.w },
            (b.y + 40.0).min(bcy),
        );
        let dx = ((p2.0 - p1.0).abs() / 2.0).max(40.0);
        [p1, (p1.0 + dir * dx, p1.1), (p2.0 - dir * dx, p2.1), p2]
    } else {
        let dir = if bcy > acy { 1.0 } else { -1.0 };
        let p1 = (acx, if dir > 0.0 { a.y + a.h } else { a.y });
        let p2 = (bcx, if dir > 0.0 { b.y } else { b.y + b.h });
        let dy = ((p2.1 - p1.1).abs() / 2.0).max(30.0);
        [p1, (p1.0, p1.1 + dir * dy), (p2.0, p2.1 - dir * dy), p2]
    }
}

/// A connector from a call site at height `y` in card `a` to card `b`: it
/// leaves `a` at the side facing `b`, level with the call.
fn site_curve(a: Rect, y: f64, b: Rect) -> Cubic {
    let dir = if b.x + b.w / 2.0 >= a.x + a.w / 2.0 {
        1.0
    } else {
        -1.0
    };
    let p1 = (if dir > 0.0 { a.x + a.w } else { a.x }, y);
    // Into the near side of `b` if it is beside `a`, else into its top.
    let (p2, c2) = if (dir > 0.0 && b.x > p1.0 + 20.0) || (dir < 0.0 && b.x + b.w < p1.0 - 20.0) {
        let p2 = (
            if dir > 0.0 { b.x } else { b.x + b.w },
            b.y + 40.0_f64.min(b.h / 2.0),
        );
        let dx = ((p2.0 - p1.0).abs() / 2.0).max(40.0);
        (p2, (p2.0 - dir * dx, p2.1))
    } else {
        let p2 = (b.x + b.w / 2.0, b.y);
        (p2, (p2.0, p2.1 - ((p2.1 - y).abs() / 2.0).max(40.0)))
    };
    let dx = ((p2.0 - p1.0).abs() / 2.0).max(40.0);
    [p1, (p1.0 + dir * dx, p1.1), c2, p2]
}

/// The heights, in canvas coordinates, of the call sites of `to` in the
/// expanded source of card `g`, top to bottom. A call in folded lines is at
/// the row that unfolds them. Calls on removed lines count only if no other
/// line calls `to`: the connectors show the current calls.
fn call_site_ys(g: &Group, to: &str, k: f64) -> Vec<f64> {
    let Some(card) = card_el(g.gid) else {
        return Vec::new();
    };
    let top = card.get_bounding_client_rect().top();
    let (removed, current): (Vec<_>, Vec<_>) =
        dom::query_all_in(&card, "details.src[open] a.ref[data-id]")
            .into_iter()
            .filter(|a| dom::data(a, "id").as_deref() == Some(to))
            .partition(|a| dom::closest(a, ".ln.del").is_some());
    let sites = if current.is_empty() { removed } else { current };
    let mut ys: Vec<f64> = sites
        .iter()
        .filter_map(|a| {
            let r = a.get_bounding_client_rect();
            if r.height() > 0.0 {
                return Some(r);
            }
            let fold = dom::closest(a, ".fold[hidden]")?;
            let r = fold.previous_element_sibling()?.get_bounding_client_rect();
            (r.height() > 0.0).then_some(r)
        })
        .map(|r| g.y + (r.top() + r.height() / 2.0 - top) / k)
        .collect();
    ys.sort_by(f64::total_cmp);
    // Calls on one line, or in one fold, share a connector.
    ys.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    ys
}

/// The height of the first call site of `to` in card `g`, see
/// [`call_site_ys`].
pub(super) fn call_site_y(g: &Group, to: &str, k: f64) -> Option<f64> {
    call_site_ys(g, to, k).first().copied()
}

/// Cards closer than this, side by side, are connected through their tops
/// and bottoms instead.
const MIN_GAP: f64 = 16.0;
/// Distance between connectors that end on one side of a card.
const PORT_GAP: f64 = 14.0;
/// Least distance between connectors that run through one gap between
/// cards (see [`LANE_SPREAD`]).
const LANE_GAP: f64 = 12.0;
/// How far right of two cards a connector between their right sides runs.
const BESIDE: f64 = 24.0;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Start and end point of a connector.
type Ends = ((f64, f64), (f64, f64));

#[derive(Clone, Copy)]
enum Route {
    /// Leaves `a` and enters `b` at right angles, through a lane in the
    /// gap between them: horizontal for left and right sides.
    Ortho(Side, Side),
    /// From a call site to the top of a card that is not beside the caller.
    Site(f64),
    /// The cards overlap: a plain curve between them.
    Curve,
}

struct Conn {
    a: (u32, Rect),
    b: (u32, Rect),
    class: String,
    title: String,
    /// Height of the call site in `a`, which the connector starts at.
    site_y: Option<f64>,
    /// Heights of further call sites in `a`, whose connectors join this
    /// one on the way to `b`.
    more_sites: Vec<f64>,
    route: Route,
    /// For a call through items without a card: those items, whose call
    /// sites in `a` the connector starts at.
    via: Vec<String>,
}

fn choose_route(a: Rect, b: Rect, site_y: Option<f64>) -> Route {
    if b.x >= a.x + a.w + MIN_GAP {
        Route::Ortho(Side::Right, Side::Left)
    } else if b.x + b.w <= a.x - MIN_GAP {
        Route::Ortho(Side::Left, Side::Right)
    } else if site_y.is_some() && b.x >= a.x + a.w {
        // Closer than `MIN_GAP`, but still beside each other: a call site
        // has to leave from the side.
        Route::Ortho(Side::Right, Side::Left)
    } else if site_y.is_some() && b.x + b.w <= a.x {
        Route::Ortho(Side::Left, Side::Right)
    } else if site_y.is_some() && (b.y >= a.y + a.h || b.y + b.h <= a.y) {
        // Above or below the caller, in its column, however close: out of
        // the caller's right side level with the call, down (or up) beside
        // the cards, and into the right side of the callee. A curve into
        // the callee's top would run behind the caller whenever the callee
        // isn't clearly below it.
        Route::Ortho(Side::Right, Side::Right)
    } else if let Some(y) = site_y {
        Route::Site(y)
    } else if b.y >= a.y + a.h + MIN_GAP {
        Route::Ortho(Side::Bottom, Side::Top)
    } else if b.y + b.h <= a.y - MIN_GAP {
        Route::Ortho(Side::Top, Side::Bottom)
    } else {
        Route::Curve
    }
}

/// Where connectors end on the sides of the cards: spread along each side,
/// ordered by where their other end is, so that they neither share an
/// arrowhead nor cross next to the card. A connector that starts at a call
/// site keeps that height. Returns the start and end point of each
/// orthogonal connector.
fn ports(conns: &[Conn]) -> Vec<Ends> {
    // Per card side: (where the other end is, connector, whether it starts here).
    type Slots = BTreeMap<(u32, Side), Vec<(f64, usize, bool)>>;
    let mut slots: Slots = BTreeMap::new();
    let along = |r: Rect, side: Side, fixed: Option<f64>| match side {
        Side::Left | Side::Right => fixed.unwrap_or(r.y + r.h / 2.0),
        Side::Top | Side::Bottom => r.x + r.w / 2.0,
    };
    for (i, c) in conns.iter().enumerate() {
        let Route::Ortho(sa, sb) = c.route else {
            continue;
        };
        if c.site_y.is_none() {
            slots
                .entry((c.a.0, sa))
                .or_default()
                .push((along(c.b.1, sa, None), i, true));
        }
        slots
            .entry((c.b.0, sb))
            .or_default()
            .push((along(c.a.1, sb, c.site_y), i, false));
    }
    let mut out: Vec<Ends> = conns
        .iter()
        .map(|c| {
            let y = c.site_y.unwrap_or(0.0);
            let x = match c.route {
                Route::Ortho(Side::Left, _) => c.a.1.x,
                _ => c.a.1.x + c.a.1.w,
            };
            ((x, y), (0.0, 0.0))
        })
        .collect();
    for ((_, side), list) in &mut slots {
        list.sort_by(|x, y| x.0.total_cmp(&y.0));
        let n = list.len() as f64;
        for (k, &(_, i, from)) in list.iter().enumerate() {
            let r = if from { conns[i].a.1 } else { conns[i].b.1 };
            let k = k as f64;
            let p = match side {
                Side::Left | Side::Right => {
                    // From the title row down, closer together on short cards.
                    let first = 40.0_f64.min(r.h / 2.0);
                    let gap = PORT_GAP.min((r.h - first - 12.0) / n).max(2.0);
                    let y = r.y + first + k * gap;
                    let x = if *side == Side::Left { r.x } else { r.x + r.w };
                    (x, y)
                }
                Side::Top | Side::Bottom => {
                    let x = (r.x + r.w / 2.0 + (k - (n - 1.0) / 2.0) * 2.0 * PORT_GAP)
                        .clamp(r.x + 12.0, r.x + r.w - 12.0);
                    let y = if *side == Side::Top { r.y } else { r.y + r.h };
                    (x, y)
                }
            };
            if from {
                out[i].0 = p;
            } else {
                out[i].1 = p;
            }
        }
    }
    out
}

/// The lane of each orthogonal connector: the x of its vertical run, or the
/// y of its horizontal run between a bottom and a top. Connectors through
/// one gap get lanes of their own, ordered so that they cross as little as
/// they can.
fn lanes(conns: &[Conn], ends: &[Ends]) -> Vec<f64> {
    // Per gap (whether horizontal, from, to): (order, connector).
    type Gaps = BTreeMap<(bool, i64, i64), Vec<GapLane>>;
    let mut gaps: Gaps = BTreeMap::new();
    let mut out = vec![0.0; conns.len()];
    // Connectors between two cards' right sides run beside the cards: per
    // column edge, each in a lane of its own, further out the longer it is.
    let mut beside: BTreeMap<i64, Vec<(f64, usize)>> = BTreeMap::new();
    for (i, c) in conns.iter().enumerate() {
        let Route::Ortho(sa, sb) = c.route else {
            continue;
        };
        if sa == sb {
            let (p, q) = ends[i];
            beside
                .entry(p.0.max(q.0).round() as i64)
                .or_default()
                .push(((p.1 - q.1).abs(), i));
            continue;
        }
        let horizontal = matches!(sa, Side::Left | Side::Right);
        // In horizontal coordinates: `u` across the gap, `v` along it.
        let (p, q) = ends[i];
        let (p, q) = if horizontal {
            (p, q)
        } else {
            ((p.1, p.0), (q.1, q.0))
        };
        let (near, far) = if p.0 <= q.0 { (p, q) } else { (q, p) };
        // A connector that goes down from the near side to the far side
        // crosses none of the others that do if those that start higher
        // run closer to the far side; and the other way round for
        // connectors that go up.
        let down = near.1 <= far.1;
        let order = if down { -near.1 } else { near.1 };
        // Cards in between would hide a bend in the middle of a long
        // vertical connector: it bends just below the upper card instead.
        let far_u = if horizontal {
            far.0
        } else {
            far.0.min(near.0 + 40.0)
        };
        // Where the connector meets the cards, along the gap: its first
        // call site and any further ones are on `a`'s side.
        let a_near = p.0 <= q.0;
        let mut at_a = vec![p.1];
        at_a.extend(c.more_sites.iter().copied());
        let (near_vs, far_vs) = if a_near {
            (at_a, vec![q.1])
        } else {
            (vec![q.1], at_a)
        };
        gaps.entry((horizontal, near.0.round() as i64, far_u.round() as i64))
            .or_default()
            .push((
                (!down, order),
                i,
                Crossing {
                    near: near_vs,
                    far: far_vs,
                },
            ));
    }
    for (edge, mut list) in beside {
        list.sort_by(|x, y| x.0.total_cmp(&y.0));
        for (k, &(_, i)) in list.iter().enumerate() {
            out[i] = edge as f64 + BESIDE + k as f64 * LANE_GAP;
        }
    }
    // Gaps that overlap, with connectors that run near each other along
    // them, share their lanes: each alone would take the middle of its own
    // gap, and two gaps from cards of slightly different widths have
    // middles a few pixels apart.
    let mut groups: Vec<(bool, f64, f64, Vec<GapLane>)> = gaps
        .into_iter()
        .map(|((h, u0, u1), list)| (h, u0 as f64, u1 as f64, list))
        .collect();
    while let Some((x, y)) = (0..groups.len())
        .flat_map(|x| (x + 1..groups.len()).map(move |y| (x, y)))
        .find(|&(x, y)| share_lanes(&groups[x], &groups[y]))
    {
        let (_, u0, u1, list) = groups.remove(y);
        let g = &mut groups[x];
        g.1 = g.1.max(u0);
        g.2 = g.2.min(u1);
        g.3.extend(list);
    }
    for (_, u0, u1, mut list) in groups {
        list.sort_by(|x, y| x.0.0.cmp(&y.0.0).then(x.0.1.total_cmp(&y.0.1)));
        let shapes: Vec<Crossing> = list.iter().map(|x| x.2.clone()).collect();
        let order = lane_order(&shapes);
        let n = list.len() as f64;
        // Spread evenly over the gap, up to `LANE_SPREAD` apart.
        let gap = ((u1 - u0) / (n + 1.0)).min(LANE_SPREAD);
        for (k, &o) in order.iter().enumerate() {
            out[list[o].1] = (u0 + u1) / 2.0 + (k as f64 - (n - 1.0) / 2.0) * gap;
        }
    }
    out
}

/// A connector in a gap, as [`lanes`] orders them: (whether it goes up,
/// where it starts), its index, and where it meets the cards.
type GapLane = ((bool, f64), usize, Crossing);

/// The widest distance between the lanes of a gap: in a wide gap, lanes
/// spread out evenly up to it, so that they can be told apart and
/// followed also when zoomed out, rather than bunch up in the middle.
const LANE_SPREAD: f64 = 120.0;

/// Whether two gaps (whether horizontal, from, to, their connectors) share
/// their lanes: they run the same way and overlap by enough to hold all of
/// their lanes, and some of their connectors run along the gaps within
/// two lane gaps of each other.
fn share_lanes(a: &(bool, f64, f64, Vec<GapLane>), b: &(bool, f64, f64, Vec<GapLane>)) -> bool {
    let n = (a.3.len() + b.3.len()) as f64;
    a.0 == b.0
        && a.2.min(b.2) - a.1.max(b.1) >= (n + 1.0) * LANE_GAP
        && a.3.iter().any(|x| {
            let (lo, hi) = x.2.span();
            b.3.iter().any(|y| {
                let (l, h) = y.2.span();
                lo < h + 2.0 * LANE_GAP && l < hi + 2.0 * LANE_GAP
            })
        })
}

/// Space kept between a connector's lane and a card it runs past.
const CLEAR: f64 = 20.0;

/// Moves the lane of a connector that runs left or right between two cards
/// when, in the middle of the gap, it would run behind other cards: its
/// runs across, at the call sites and at the callee, and its run along the
/// lane would hide behind them, so that it seems to end at a card it does
/// not go to. The lane goes where it crosses the fewest cards: next to the
/// caller, next to the callee, or beside one of the cards in between.
fn avoid_cards(conns: &[Conn], ends: &[Ends], lanes: &mut [f64], cards: &[(u32, Rect)]) {
    // Lanes moved so far, with the heights they span.
    let mut moved: Vec<(f64, f64, f64)> = Vec::new();
    for (i, c) in conns.iter().enumerate() {
        let Route::Ortho(sa, sb) = c.route else {
            continue;
        };
        if sa == sb || !matches!(sa, Side::Left | Side::Right) {
            continue;
        }
        let (p, q) = ends[i];
        let dir = if q.0 >= p.0 { 1.0 } else { -1.0 };
        let mut ys = vec![p.1];
        ys.extend(c.more_sites.iter().copied());
        let (lo, hi) = ys
            .iter()
            .chain([&q.1])
            .fold((f64::MAX, f64::MIN), |(lo, hi), &y| (lo.min(y), hi.max(y)));
        let others: Vec<Rect> = cards
            .iter()
            .filter(|(g, _)| *g != c.a.0 && *g != c.b.0)
            .map(|&(_, r)| r)
            .collect();
        let hits = |lane: f64| -> usize {
            others
                .iter()
                .filter(|r| {
                    let across = |y: f64, x0: f64, x1: f64| {
                        y > r.y && y < r.y + r.h && x0.max(x1) > r.x && x0.min(x1) < r.x + r.w
                    };
                    ys.iter().any(|&y| across(y, p.0, lane))
                        || across(q.1, lane, q.0)
                        || (lane > r.x && lane < r.x + r.w && hi > r.y && lo < r.y + r.h)
                })
                .count()
        };
        let lane = lanes[i];
        if hits(lane) == 0 {
            continue;
        }
        let inside = |x: f64| (x - p.0) * dir > 0.0 && (q.0 - x) * dir > 0.0;
        let mut options = vec![p.0 + dir * CLEAR, q.0 - dir * CLEAR];
        for r in &others {
            options.extend([r.x - CLEAR, r.x + r.w + CLEAR]);
        }
        let Some(mut best) = options
            .into_iter()
            .filter(|&x| inside(x))
            .map(|x| (hits(x), (x - lane).abs(), x))
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .filter(|&(n, _, _)| n < hits(lane))
            .map(|(_, _, x)| x)
        else {
            continue;
        };
        // Apart from lanes moved to the same place, towards the callee.
        while moved
            .iter()
            .any(|&(x, l, h)| (x - best).abs() < LANE_GAP / 2.0 && l < hi && h > lo)
        {
            best += dir * LANE_GAP;
        }
        moved.push((best, lo, hi));
        lanes[i] = best;
    }
}

/// The corners of a connector's detour, see [`detours`].
type Detour = Option<Vec<(f64, f64)>>;

/// The outward direction of a side, as [`detour::Grid::route`] takes it.
fn out_dir(side: Side) -> usize {
    match side {
        Side::Right => 0,
        Side::Bottom => 1,
        Side::Left => 2,
        Side::Top => 3,
    }
}

/// Detours for the orthogonal connectors that can't run in their lane:
/// where the lane, or a run to or from it, would pass behind a card that
/// it doesn't connect, run along the border of a module frame (`frames`,
/// with their private zones), or run on top of another connector. The
/// others keep their lanes, and the detours keep off them. `None` where
/// the lane is fine, or where there is no detour.
fn detours(
    conns: &[Conn],
    ends: &[Ends],
    lanes: &[f64],
    cards: &[(u32, Rect)],
    frames: &[(Rect, bool)],
) -> Vec<Detour> {
    /// Connectors closer than this, side by side, need a detour.
    const MIN_SEP: f64 = 6.0;
    let bands = detour::bands(frames);
    let mut kept: Vec<Seg> = Vec::new();
    let mut need: Vec<usize> = Vec::new();
    // Where each connector meets the card it ends at, and its last corner.
    let mut heads: Vec<detour::Head> = Vec::new();
    for (i, c) in conns.iter().enumerate() {
        let Route::Ortho(_, sb) = c.route else {
            continue;
        };
        let lines = conn_path(c, ends[i], lanes[i], None).lines;
        let segs: Vec<Seg> = lines.iter().flat_map(|l| Seg::all(l)).collect();
        let bad = |s: &Seg| {
            cards.iter().any(|(g, r)| {
                let own = *g == c.a.0 || *g == c.b.0;
                s.through(r, if own { -0.5 } else { 2.0 })
            }) || bands.iter().any(|b| b.holds(s))
                || kept.iter().any(|k| s.along(k, MIN_SEP))
        };
        let q = ends[i].1;
        if segs.iter().any(bad) {
            need.push(i);
            // Its detour leaves the card straight out.
            let (dx, dy) = match sb {
                Side::Left => (-1.0, 0.0),
                Side::Right => (1.0, 0.0),
                Side::Top => (0.0, -1.0),
                Side::Bottom => (0.0, 1.0),
            };
            heads.push((q, (q.0 + dx * HEAD_CLEAR, q.1 + dy * HEAD_CLEAR)));
        } else {
            kept.extend(segs);
            let main = &lines[0];
            if main.len() >= 2 {
                heads.push((q, main[main.len() - 2]));
            }
        }
    }
    let mut out = vec![None; conns.len()];
    if need.is_empty() {
        return out;
    }
    // Grid lines through the connectors' ends and the kept lanes.
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for &i in &need {
        for p in [ends[i].0, ends[i].1] {
            xs.push(p.0);
            ys.push(p.1);
        }
    }
    for s in &kept {
        if s.vertical {
            xs.push(s.at)
        } else {
            ys.push(s.at)
        }
    }
    let rects: Vec<Rect> = cards.iter().map(|c| c.1).collect();
    let mut grid = detour::Grid::new(&rects, &bands, &xs, &ys, &heads);
    for s in &kept {
        grid.mark(s);
    }
    // Short ones first: they have the fewest ways around.
    let len = |i: usize| {
        let (p, q) = ends[i];
        (p.0 - q.0).abs() + (p.1 - q.1).abs()
    };
    need.sort_by(|&x, &y| len(x).total_cmp(&len(y)));
    for i in need {
        let Route::Ortho(sa, sb) = conns[i].route else {
            continue;
        };
        let (p, q) = ends[i];
        out[i] = grid.route(p, out_dir(sa), q, (out_dir(sb) + 2) % 4);
    }
    out
}

/// The SVG paths of a connector.
#[derive(Default)]
struct Paths {
    /// The connector itself, from the first call site.
    main: String,
    /// The connectors of further call sites, up to where they join `main`.
    branches: String,
    /// Where the branches join `main`.
    joins: Vec<(f64, f64)>,
    /// The corners of `main` and of each branch, for orthogonal connectors.
    lines: Vec<Vec<(f64, f64)>>,
    /// Where a label of the connector goes: halfway along the longest
    /// straight run of `main`, or halfway along a curve.
    label: (f64, f64),
    /// Where `main` starts (at the first call site) and ends (at the card
    /// of `b`): the places a click on the connector jumps between.
    ends: [(f64, f64); 2],
    /// `main` as points: its corners, or points along its curve.
    points: Vec<(f64, f64)>,
}

/// Where a connector through a gap meets the cards on either side, along
/// the gap (`v` in [`lanes`]): it runs from each of these points across
/// to its lane, and along the lane between them.
#[derive(Clone)]
struct Crossing {
    near: Vec<f64>,
    far: Vec<f64>,
}

impl Crossing {
    fn span(&self) -> (f64, f64) {
        let all = self.near.iter().chain(&self.far).copied();
        let lo = all.clone().fold(f64::MAX, f64::min);
        (lo, all.fold(f64::MIN, f64::max))
    }
}

/// Up to this many connectors through one gap, [`lane_order`] tries every
/// order of their lanes.
const MAX_EXACT: usize = 7;

/// The order of the lanes in a gap, from the near side: the one with the
/// fewest crossings, then the one whose connectors cross others at the
/// fewest places of their own (a connector that crosses two others in one
/// run is easier to follow than one that crosses them on two), then the
/// one closest to the given order. With more than [`MAX_EXACT`]
/// connectors, the given order.
fn lane_order(shapes: &[Crossing]) -> Vec<usize> {
    let n = shapes.len();
    if n > MAX_EXACT {
        return (0..n).collect();
    }
    let spans: Vec<(f64, f64)> = shapes.iter().map(Crossing::span).collect();
    let inside = |v: f64, (lo, hi): (f64, f64)| v > lo + 0.5 && v < hi - 0.5;
    let count = |vs: &[f64], span| vs.iter().filter(|&&v| inside(v, span)).count();
    let score = |order: &[usize]| {
        let (mut total, mut places, mut moved) = (0, 0, 0);
        for (k, &i) in order.iter().enumerate() {
            // Crossings on the runs to the near side, the runs to the far
            // side, and the run along the lane.
            let (mut near, mut far, mut along) = (0, 0, 0);
            for (l, &j) in order.iter().enumerate() {
                if l < k {
                    near += count(&shapes[i].near, spans[j]);
                    along += count(&shapes[j].far, spans[i]);
                } else if l > k {
                    far += count(&shapes[i].far, spans[j]);
                    along += count(&shapes[j].near, spans[i]);
                    moved += usize::from(j < i);
                }
            }
            total += near + far;
            places += [near, far, along].iter().filter(|&&x| x > 0).count();
        }
        (total, places, moved)
    };
    let mut order: Vec<usize> = (0..n).collect();
    let mut best = (score(&order), order.clone());
    // Heap's algorithm: every permutation, one swap at a time.
    let mut c = vec![0; n];
    let mut k = 1;
    while k < n {
        if c[k] < k {
            order.swap(if k % 2 == 0 { 0 } else { c[k] }, k);
            let s = score(&order);
            if s < best.0 {
                best = (s, order.clone());
            }
            c[k] += 1;
            k = 1;
        } else {
            c[k] = 0;
            k += 1;
        }
    }
    best.1
}

/// The corners of an orthogonal connector that runs in its lane.
fn lane_points(sa: Side, sb: Side, (p, q): Ends, lane: f64) -> Vec<(f64, f64)> {
    match sa {
        _ if sa != sb && (p.0 == q.0 || p.1 == q.1) => vec![p, q],
        Side::Left | Side::Right => vec![p, (lane, p.1), (lane, q.1), q],
        Side::Top | Side::Bottom => vec![p, (p.0, lane), (q.0, lane), q],
    }
}

/// The paths of a connector, along `detour` if it has one (see
/// [`detours`]), else in its lane.
fn conn_path(c: &Conn, ends: Ends, lane: f64, detour: Option<&[(f64, f64)]>) -> Paths {
    let mut out = Paths::default();
    match c.route {
        Route::Ortho(sa, sb) => {
            let (p, q) = ends;
            let points = match detour {
                Some(d) => d.to_vec(),
                None => lane_points(sa, sb, ends, lane),
            };
            // Further call sites join the first run along the gap next to
            // `a`: the lane, or a detour's first vertical run.
            let (lane, toward) = match detour {
                Some(d) if d.len() >= 3 && d[1].1 == p.1 => (d[1].0, d[2].1),
                _ => (lane, q.1),
            };
            let (lo, hi) = (p.1.min(toward), p.1.max(toward));
            out.main = route::path_d(&points);
            out.label = points
                .windows(2)
                .max_by(|x, y| {
                    let len = |w: &[(f64, f64)]| (w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs();
                    len(x).total_cmp(&len(y))
                })
                .map_or(p, |w| ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0));
            if let (Some(&s), Some(&e)) = (points.first(), points.last()) {
                out.ends = [s, e];
            }
            out.points.clone_from(&points);
            out.lines.push(points);
            // Further call sites run into the main connector's lane and
            // join it where its run along the lane is straight (its bends
            // are rounded).
            let r = 8.0_f64.min((hi - lo) / 2.0);
            let (lo, hi) = (lo + r, hi - r);
            for &y in &c.more_sites {
                let join = y.clamp(lo, hi);
                let end = if join == y {
                    // Beside the lane: a bend into it, towards `b`.
                    let s = if toward >= y { 1.0 } else { -1.0 };
                    (y + s * 12.0).clamp(lo, hi)
                } else {
                    join
                };
                let points = vec![(p.0, y), (lane, y), (lane, end)];
                out.branches.push_str(&route::path_d(&points));
                out.lines.push(points);
                out.branches.push(' ');
                out.joins.push((lane, join));
            }
        }
        Route::Site(y) => {
            let curve = site_curve(c.a.1, y, c.b.1);
            out.main = cubic_d(curve);
            out.label = cubic_mid(curve);
            out.ends = [curve[0], curve[3]];
            out.points = cubic_points(curve);
            for &y in &c.more_sites {
                out.branches.push_str(&cubic_d(site_curve(c.a.1, y, c.b.1)));
                out.branches.push(' ');
            }
        }
        Route::Curve => {
            let curve = edge_curve(c.a.1, c.b.1);
            out.main = cubic_d(curve);
            out.label = cubic_mid(curve);
            out.ends = [curve[0], curve[3]];
            out.points = cubic_points(curve);
        }
    }
    out
}

/// Which connectors cross a longer one: those are drawn over it, a bit
/// bolder, with a gap cut into the longer one. Only orthogonal connectors
/// are checked, by their straight runs.
fn over_longer(lines: &[&[Vec<(f64, f64)>]]) -> Vec<bool> {
    type Seg = ((f64, f64), (f64, f64));
    let segs: Vec<Vec<Seg>> = lines
        .iter()
        .map(|ls| {
            ls.iter()
                .flat_map(|l| l.windows(2).map(|w| (w[0], w[1])))
                .collect()
        })
        .collect();
    let len = |i: usize| -> f64 {
        lines[i]
            .first()
            .map(|l| {
                l.windows(2)
                    .map(|w| (w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs())
                    .sum()
            })
            .unwrap_or(0.0)
    };
    let between = |v: f64, a: f64, b: f64| v > a.min(b) + 1.0 && v < a.max(b) - 1.0;
    let cross = |(a, b): Seg, (c, d): Seg| {
        let horizontal = |p: (f64, f64), q: (f64, f64)| p.1 == q.1 && p.0 != q.0;
        let vertical = |p: (f64, f64), q: (f64, f64)| p.0 == q.0 && p.1 != q.1;
        let hv = |(a, b): Seg, (c, d): Seg| {
            horizontal(a, b) && vertical(c, d) && between(c.0, a.0, b.0) && between(a.1, c.1, d.1)
        };
        hv((a, b), (c, d)) || hv((c, d), (a, b))
    };
    let n = lines.len();
    let mut out = vec![false; n];
    for i in 0..n {
        for j in 0..n {
            if i != j
                && len(i) < len(j)
                && segs[i]
                    .iter()
                    .any(|&x| segs[j].iter().any(|&y| cross(x, y)))
            {
                out[i] = true;
            }
        }
    }
    out
}

/// Number of colors for call connectors (`--call-0` … in the CSS).
const CALL_COLORS: usize = 5;

/// The bounding box of a connector: (x0, y0, x1, y1).
fn conn_box(
    c: &Conn,
    ends: Ends,
    lane: f64,
    detour: Option<&[(f64, f64)]>,
) -> (f64, f64, f64, f64) {
    let (p, q) = ends;
    let mut xs = vec![c.a.1.x, c.a.1.x + c.a.1.w];
    let mut ys = vec![];
    match c.route {
        Route::Ortho(..) if let Some(d) = detour => {
            xs = d.iter().map(|p| p.0).collect();
            ys = d.iter().map(|p| p.1).collect();
        }
        Route::Ortho(sa, _) => {
            xs = vec![p.0, q.0];
            ys = vec![p.1, q.1];
            if matches!(sa, Side::Left | Side::Right) {
                xs.push(lane);
            } else {
                ys.push(lane);
            }
        }
        Route::Site(y) => {
            ys.push(y);
            xs.extend([c.b.1.x, c.b.1.x + c.b.1.w]);
            ys.push(c.b.1.y);
        }
        Route::Curve => {
            xs.extend([c.b.1.x, c.b.1.x + c.b.1.w]);
            ys.extend([c.a.1.y, c.b.1.y]);
        }
    }
    ys.extend(c.more_sites.iter().copied());
    let min = |v: &[f64]| v.iter().copied().fold(f64::MAX, f64::min);
    let max = |v: &[f64]| v.iter().copied().fold(f64::MIN, f64::max);
    (min(&xs), min(&ys), max(&xs), max(&ys))
}

/// A color for each call connector, one per callee: callees whose
/// connectors run near each other get different colors where there are
/// enough, so that one can tell neighboring connectors apart.
fn call_colors(conns: &[Conn], ends: &[Ends], lanes: &[f64], detours: &[Detour]) -> Vec<usize> {
    const NEAR: f64 = 24.0;
    let calls: Vec<usize> = (0..conns.len())
        .filter(|&i| conns[i].class.split(' ').next() == Some("call"))
        .collect();
    let boxes: HashMap<usize, (f64, f64, f64, f64)> = calls
        .iter()
        .map(|&i| {
            let b = conn_box(&conns[i], ends[i], lanes[i], detours[i].as_deref());
            (i, b)
        })
        .collect();
    let near = |i: usize, j: usize| {
        let (a, b) = (boxes[&i], boxes[&j]);
        a.0 <= b.2 + NEAR && b.0 <= a.2 + NEAR && a.1 <= b.3 + NEAR && b.1 <= a.3 + NEAR
    };
    // Callees in reading order, top to bottom.
    let mut targets: Vec<(u32, Rect)> = calls.iter().map(|&i| conns[i].b).collect();
    targets.sort_by(|x, y| x.1.y.total_cmp(&y.1.y).then(x.1.x.total_cmp(&y.1.x)));
    targets.dedup_by_key(|t| t.0);
    let mut color: HashMap<u32, usize> = HashMap::new();
    for (t, _) in targets {
        let mine: Vec<usize> = calls
            .iter()
            .copied()
            .filter(|&i| conns[i].b.0 == t)
            .collect();
        let mut taken = [0usize; CALL_COLORS];
        for &j in &calls {
            if let Some(&cj) = color.get(&conns[j].b.0)
                && mine.iter().any(|&i| near(i, j))
            {
                taken[cj] += 1;
            }
        }
        // The first free color, or else the one used least nearby.
        let pick = (0..CALL_COLORS).min_by_key(|&k| (taken[k], k)).unwrap_or(0);
        color.insert(t, pick);
    }
    conns
        .iter()
        .map(|c| color.get(&c.b.0).copied().unwrap_or(0))
        .collect()
}

/// Calls from one card to another through items that have no card, such
/// as a test that calls a changed function through an unchanged helper:
/// (caller, callee, the paths of items in between, see
/// [`indirect::reach`]). Only where the canvas shows no path of calls
/// between the two cards otherwise.
pub(super) type CallsVia<'a> = Vec<(&'a Group, &'a Group, Vec<Vec<String>>)>;

pub(super) fn calls_via<'a>(d: &Data, vis: &[&'a Group]) -> CallsVia<'a> {
    let mut on: HashMap<&str, usize> = HashMap::new();
    for (i, g) in vis.iter().enumerate() {
        on.entry(g.active.as_str()).or_insert(i);
    }
    let calls = |id: &str| -> Vec<String> {
        d.item(id)
            .map(|it| it.info.calls.iter().map(|c| c.to.clone()).collect())
            .unwrap_or_default()
    };
    let direct: Vec<Vec<usize>> = vis
        .iter()
        .map(|g| {
            calls(&g.active)
                .iter()
                .filter_map(|to| on.get(to.as_str()).copied())
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    for (i, ga) in vis.iter().enumerate() {
        let mut reached: BTreeSet<usize> = BTreeSet::from([i]);
        let mut stack = vec![i];
        while let Some(x) = stack.pop() {
            for &y in &direct[x] {
                if reached.insert(y) {
                    stack.push(y);
                }
            }
        }
        for r in indirect::reach(&ga.active, calls, |x| on.contains_key(x)) {
            let j = on[r.to.as_str()];
            if !reached.contains(&j) {
                out.push((*ga, vis[j], r.paths));
            }
        }
    }
    out
}

/// Draws call, use, member and link connectors between visible cards.
pub fn draw_edges(app: &App) {
    let d = &app.d;
    let c = &app.s.canvas;
    let vis: Vec<&Group> = c.groups.iter().filter(|g| visible(d, c, g)).collect();
    let rects: HashMap<u32, Rect> = vis
        .iter()
        .filter_map(|g| Some((g.gid, card_rect(g)?)))
        .collect();
    let mut seen: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut conns: Vec<Conn> = Vec::new();
    let k = c.pan.k;
    let mut add = |ga: &Group, gb: &Group, class: &str, title: String, via: Vec<String>| {
        let base = class.split(' ').next().unwrap_or("");
        let reverse_seen = base == "link" && seen.contains(&(gb.gid, ga.gid));
        if ga.gid == gb.gid || seen.contains(&(ga.gid, gb.gid)) || reverse_seen {
            return;
        }
        let (Some(&a), Some(&b)) = (rects.get(&ga.gid), rects.get(&gb.gid)) else {
            return;
        };
        seen.insert((ga.gid, gb.gid));
        let mut sites = match base {
            "call" if via.is_empty() => call_site_ys(ga, &gb.active, k),
            "call" => {
                let mut ys: Vec<f64> = via.iter().flat_map(|v| call_site_ys(ga, v, k)).collect();
                ys.sort_by(f64::total_cmp);
                ys.dedup_by(|a, b| (*a - *b).abs() < 1.0);
                ys
            }
            _ => Vec::new(),
        };
        let site_y = (!sites.is_empty()).then(|| sites.remove(0));
        conns.push(Conn {
            a: (ga.gid, a),
            b: (gb.gid, b),
            class: class.to_string(),
            title,
            site_y,
            more_sites: sites,
            route: choose_route(a, b, site_y),
            via,
        });
    };
    for ga in &vis {
        let Some(a) = d.item(&ga.active) else {
            continue;
        };
        for gb in &vis {
            if a.info.calls.iter().any(|c| c.to == gb.active) {
                add(
                    ga,
                    gb,
                    "call",
                    format!(
                        "{} calls {}",
                        d.display_name(a),
                        d.display_name_of(&gb.active)
                    ),
                    Vec::new(),
                );
            }
        }
    }
    let mut via_labels: HashMap<(u32, u32), String> = HashMap::new();
    for (ga, gb, paths) in calls_via(d, &vis) {
        let names =
            |p: &[String]| -> Vec<String> { p.iter().map(|v| d.display_name_of(v)).collect() };
        let all: Vec<String> = paths
            .iter()
            .map(|p| indirect::path_label(&names(p)))
            .collect();
        let mut label = format!("via {}", all[0]);
        if all.len() > 1 {
            label.push_str(&format!(" +{}", all.len() - 1));
        }
        via_labels.insert((ga.gid, gb.gid), label);
        add(
            ga,
            gb,
            "call via",
            format!(
                "{} calls {} via {}, without a card",
                d.display_name_of(&ga.active),
                d.display_name_of(&gb.active),
                all.join(" or via ")
            ),
            paths.into_iter().map(|p| p[0].clone()).collect(),
        );
    }
    for ga in &vis {
        let Some(a) = d.item(&ga.active) else {
            continue;
        };
        for gb in &vis {
            if let Some(u) = a.info.uses.iter().find(|u| u.to == gb.active) {
                add(
                    ga,
                    gb,
                    "use",
                    format!(
                        "{} uses {} ({:?})",
                        d.display_name(a),
                        d.display_name_of(&gb.active),
                        u.ctx
                    ),
                    Vec::new(),
                );
            }
        }
    }
    for ga in &vis {
        for gb in &vis {
            if d.item(&gb.active).and_then(|b| b.info.parent.as_deref()) == Some(ga.active.as_str())
            {
                add(
                    ga,
                    gb,
                    "member",
                    format!(
                        "{} belongs to {}",
                        d.display_name_of(&gb.active),
                        d.display_name_of(&ga.active)
                    ),
                    Vec::new(),
                );
            }
        }
    }
    for (from, to) in &c.links {
        let (Some(ia), Some(ib)) = (c.group_of(from), c.group_of(to)) else {
            continue;
        };
        let (ga, gb) = (&c.groups[ia], &c.groups[ib]);
        if visible(d, c, ga) && visible(d, c, gb) {
            add(ga, gb, "link", "opened from here".into(), Vec::new());
        }
    }
    let ends = ports(&conns);
    let mut lanes = lanes(&conns, &ends);
    let mut cards: Vec<(u32, Rect)> = rects.iter().map(|(&g, &r)| (g, r)).collect();
    // In a fixed order, so that ties between lanes are broken the same way
    // on every draw.
    cards.sort_by_key(|c| c.0);
    avoid_cards(&conns, &ends, &mut lanes, &cards);
    let frames: Vec<(Rect, bool)> = if c.frames {
        frame_boxes(d, c, &rects)
            .into_iter()
            .flat_map(|f| [Some((f.b, false)), f.private.map(|p| (p, true))])
            .flatten()
            .collect()
    } else {
        Vec::new()
    };
    let detours = detours(&conns, &ends, &lanes, &cards, &frames);
    let colors = call_colors(&conns, &ends, &lanes, &detours);
    let ids: HashMap<u32, &str> = vis.iter().map(|g| (g.gid, g.active.as_str())).collect();
    mark_callees(&conns, &colors, &ids);
    let paths: Vec<Paths> = conns
        .iter()
        .enumerate()
        .map(|(i, c)| conn_path(c, ends[i], lanes[i], detours[i].as_deref()))
        .collect();
    let lines: Vec<&[Vec<(f64, f64)>]> = paths.iter().map(|p| p.lines.as_slice()).collect();
    let over = over_longer(&lines);
    // Those drawn over others last.
    let mut order: Vec<usize> = (0..conns.len()).collect();
    order.sort_by_key(|&i| over[i]);
    let mut out = String::new();
    for i in order {
        let c = &conns[i];
        let base = c.class.split(' ').next().unwrap_or("");
        let (mut class, marker) = match base {
            "call" => (
                format!("{} c{}", c.class, colors[i]),
                format!(r#"marker-end="url(#arrow-call-{})""#, colors[i]),
            ),
            "use" => (c.class.clone(), r#"marker-end="url(#arrow-use)""#.into()),
            _ => (c.class.clone(), String::new()),
        };
        let paths = &paths[i];
        out.push_str(&conn_group(c));
        if over[i] {
            class.push_str(" over");
            // A gap in the connectors below, along this one.
            out.push_str(&format!(
                r#"<path class="edge-gap" d="{} {}"/>"#,
                paths.branches, paths.main
            ));
        }
        let title = esc(&c.title);
        if !paths.branches.is_empty() {
            out.push_str(&format!(
                r#"<path class="edge {class} branch" d="{}"><title>{title}</title></path>"#,
                paths.branches
            ));
        }
        out.push_str(&format!(
            r#"<path class="edge {class}" d="{}" {marker}><title>{title}</title></path>"#,
            paths.main
        ));
        for &(x, y) in &paths.joins {
            out.push_str(&format!(
                r#"<circle class="join c{}" cx="{x:.1}" cy="{y:.1}" r="3"/>"#,
                colors[i]
            ));
        }
        // Wider than the line and invisible, so that it is easy to hit: a
        // click jumps to the end farther from the click (see `follow`).
        let [(x1, y1), (x2, y2)] = paths.ends;
        out.push_str(&format!(
            r#"<path class="edge-hit" d="{} {}" data-ends="{x1:.1},{y1:.1},{x2:.1},{y2:.1}"><title>{title}. Click to go to the other end.</title></path>"#,
            paths.branches, paths.main
        ));
        out.push_str("</g>");
    }
    // Labels of calls through items without a card, over the connectors.
    for (i, c) in conns.iter().enumerate() {
        if let (Some(first), Some(text)) = (c.via.first(), via_labels.get(&(c.a.0, c.b.0))) {
            out.push_str(&conn_group(c));
            out.push_str(&via_label(
                text,
                paths[i].label,
                colors[i],
                &c.title,
                first,
                ids[&c.a.0],
            ));
            out.push_str("</g>");
        }
    }
    let call_markers: String = (0..CALL_COLORS)
        .map(|k| {
            format!(
                r#"<marker id="arrow-call-{k}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,0 L10,5 L0,10 z" fill="var(--call-{k})"/></marker>"#
            )
        })
        .collect();
    dom::set_html(
        "edges",
        &format!(
            r#"<defs>{call_markers}
            <marker id="arrow-use" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,0 L10,5 L0,10 z" fill="var(--type)"/></marker>
            </defs>{out}"#
        ),
    );
    draw_frames(app, &rects);
    HOVERED.with(|h| show_hovered(&h.borrow()));
    let boxes: Vec<minimap::MapCard> = vis
        .iter()
        .filter_map(|g| {
            Some(minimap::MapCard {
                r: *rects.get(&g.gid)?,
                id: &g.active,
                status: super::status_class(d, &g.active),
                name: d.display_name_of(&g.active),
            })
        })
        .collect();
    let lines: Vec<&str> = paths
        .iter()
        .flat_map(|p| [p.main.as_str(), p.branches.as_str()])
        .collect();
    minimap::draw(&boxes, &lines);
    minimap::view(c);
    let lines = conns
        .iter()
        .zip(paths)
        .zip(colors)
        .map(|((c, p), color)| super::border::Line {
            gids: [c.a.0, c.b.0],
            rects: [c.a.1, c.b.1],
            names: [
                d.display_name_of(ids[&c.a.0]),
                d.display_name_of(ids[&c.b.0]),
            ],
            points: p.points,
            kind: match c.class.split(' ').next() {
                Some("call") => "call",
                Some("use") => "use",
                Some("member") => "member",
                _ => "link",
            },
            color,
            title: c.title.clone(),
        })
        .collect();
    super::border::set_lines(lines, rects.values().copied().collect(), c.pan);
}

/// Opens a connector's group: the cards it connects in `data-a` and
/// `data-b`, for [`hover`].
fn conn_group(c: &Conn) -> String {
    format!(r#"<g class="conn" data-a="{}" data-b="{}">"#, c.a.0, c.b.0)
}

/// What the mouse is over on the canvas.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Hover {
    /// The card under the mouse, whose connectors stand out.
    pub card: Option<u32>,
    /// With the mouse over a pressed "calls", "callers", "used by" or
    /// "public API" button: the cards (by group) that a click would close.
    /// They are outlined, and only the connectors among them and the
    /// hovered card stand out.
    pub opened: Vec<u32>,
    /// Cards that were open already but got a connector from the same
    /// click; those connectors stand out too.
    pub linked: Vec<u32>,
}

thread_local! {
    static HOVERED: std::cell::RefCell<Hover> = std::cell::RefCell::new(Hover::default());
}

/// With the mouse over a card (or none), shows its connectors in front and
/// dims the others, so that they can be followed where many run side by
/// side, and outlines the cards they connect it to.
pub(super) fn hover(h: Hover) {
    let changed = HOVERED.with(|cur| {
        let changed = *cur.borrow() != h;
        if changed {
            *cur.borrow_mut() = h;
        }
        changed
    });
    if changed {
        HOVERED.with(|cur| show_hovered(&cur.borrow()));
    }
}

fn show_hovered(h: &Hover) {
    let Some(edges) = dom::by_id("edges") else {
        return;
    };
    let card = h.card.map(|g| g.to_string());
    let button = !h.opened.is_empty() || !h.linked.is_empty();
    let group: Vec<String> = h
        .card
        .iter()
        .chain(&h.opened)
        .chain(&h.linked)
        .map(|g| g.to_string())
        .collect();
    let mut any = false;
    // The cards at the other end of the hovered card's connectors.
    let mut linked = Vec::new();
    for el in dom::query_all("#edges .conn") {
        let (a, b) = (dom::data(&el, "a"), dom::data(&el, "b"));
        let hot = if button {
            // Only the connectors the click added, which run among these cards.
            [&a, &b]
                .iter()
                .all(|g| g.as_ref().is_some_and(|g| group.contains(g)))
        } else {
            card.is_some() && (a == card || b == card)
        };
        if hot && !button {
            linked.extend(if a == card { b } else { a });
        }
        any |= hot;
        dom::toggle_class(&el, "hot", hot);
    }
    dom::toggle_class(&edges, "focus", any);
    for el in dom::query_all("#cards .card") {
        let gid = dom::data(&el, "gid");
        let opened = gid
            .as_ref()
            .and_then(|g| g.parse::<u32>().ok())
            .is_some_and(|g| h.opened.contains(&g));
        dom::toggle_class(&el, "opened-hover", opened);
        let link = gid.is_some_and(|g| linked.contains(&g) && Some(&g) != card.as_ref());
        dom::toggle_class(&el, "linked-hover", link);
    }
}

/// Approximate width of a character of the labels' font, in pixels.
const LABEL_CHAR: f64 = 6.6;

/// The label ("via `a` → `b`") of a call through items without a card,
/// centered at `at`. A click opens the first item's card (`via`) next to
/// the caller's.
fn via_label(
    text: &str,
    at: (f64, f64),
    color: usize,
    title: &str,
    via: &str,
    from: &str,
) -> String {
    let w = text.chars().count() as f64 * LABEL_CHAR + 12.0;
    let h = 18.0;
    format!(
        r#"<g class="via-tag" data-callc="{color}" data-via="{}" data-from="{}"><title>{}. Click to open its card.</title><rect x="{:.1}" y="{:.1}" width="{w:.1}" height="{h}" rx="9"/><text x="{:.1}" y="{:.1}">{}</text></g>"#,
        esc(via),
        esc(from),
        esc(title),
        at.0 - w / 2.0,
        at.1 - h / 2.0,
        at.0,
        at.1 + 4.0,
        esc(text)
    )
}

/// Gives each callee card, and the names that call it in the source of
/// its callers' cards, the color of the connectors that reach it. For a
/// call through an item without a card, the names of that item are marked
/// as where the connector starts.
fn mark_callees(conns: &[Conn], colors: &[usize], ids: &HashMap<u32, &str>) {
    for el in dom::query_all("#cards [data-callc]") {
        let _ = el.remove_attribute("data-callc");
        dom::toggle_class(&el, "via-site", false);
    }
    for (c, &color) in conns.iter().zip(colors) {
        if c.class.split(' ').next() != Some("call") {
            continue;
        }
        let color = color.to_string();
        let (Some(caller), Some(callee)) = (card_el(c.a.0), card_el(c.b.0)) else {
            continue;
        };
        let _ = callee.set_attribute("data-callc", &color);
        let Some(&id) = ids.get(&c.b.0) else {
            continue;
        };
        for a in dom::query_all_in(&caller, "a.ref[data-id]") {
            let to = dom::data(&a, "id").unwrap_or_default();
            if c.via.is_empty() && to == id {
                let _ = a.set_attribute("data-callc", &color);
            } else if c.via.contains(&to) && !a.has_attribute("data-callc") {
                let _ = a.set_attribute("data-callc", &color);
                dom::toggle_class(&a, "via-site", true);
            }
        }
    }
}

/// Module boundaries around the cards they contain, with a private zone.
/// A module's frame: the module, its box and the box of its private zone.
pub(super) struct Frame {
    pub(super) module: String,
    pub(super) b: Rect,
    pub(super) private: Option<Rect>,
}

/// The frames around the visible cards, innermost first. `rects` are the
/// cards' boxes by group.
pub(super) fn frame_boxes(d: &Data, c: &Canvas, rects: &HashMap<u32, Rect>) -> Vec<Frame> {
    #[derive(Default)]
    struct Entry {
        public: Vec<Rect>,
        private: Vec<Rect>,
        frames: Vec<Rect>,
    }
    let mut by_mod: HashMap<String, Entry> = HashMap::new();
    for g in c.groups.iter().filter(|g| visible(d, c, g)) {
        let Some(it) = d.item(&g.active) else {
            continue;
        };
        let m = d.mod_of(it).to_string();
        for anc in d.mod_chain(&m) {
            by_mod.entry(anc).or_default();
        }
        let Some(&r) = rects.get(&g.gid) else {
            continue;
        };
        // Items outside the analyzed crates have no module frame.
        let Some(e) = by_mod.get_mut(&m) else {
            continue;
        };
        if d.private_to(it, &m) {
            e.private.push(r)
        } else {
            e.public.push(r)
        }
    }
    let union = |rs: &[Rect], pad: f64| -> Option<Rect> {
        if rs.is_empty() {
            return None;
        }
        let x1 = rs.iter().map(|r| r.x).fold(f64::MAX, f64::min) - pad;
        let y1 = rs.iter().map(|r| r.y).fold(f64::MAX, f64::min) - pad;
        let x2 = rs.iter().map(|r| r.x + r.w).fold(f64::MIN, f64::max) + pad;
        let y2 = rs.iter().map(|r| r.y + r.h).fold(f64::MIN, f64::max) + pad;
        Some(Rect {
            x: x1,
            y: y1,
            w: x2 - x1,
            h: y2 - y1,
        })
    };
    let mut mods: Vec<String> = by_mod.keys().cloned().collect();
    // Innermost first, so parents can enclose their children's frames.
    mods.sort_by_key(|m| std::cmp::Reverse(d.mod_depth(m)));
    let mut out = Vec::new();
    for m in mods {
        let e = by_mod.remove(&m).unwrap();
        let private_box = union(&e.private, 14.0);
        let mut inner = e.public.clone();
        inner.extend(private_box);
        inner.extend(e.frames.iter().copied());
        let Some(mut b) = union(&inner, 22.0) else {
            continue;
        };
        // Room for the module's name, also at the size it has while the
        // canvas is zoomed out (`#world.far` in explorer.css), and for
        // "private to …" below it when the private box comes first.
        let extra = if private_box.is_some() && e.public.is_empty() {
            46.0
        } else {
            32.0
        };
        b.y -= extra;
        b.h += extra;
        let Some(it) = d.item(&m) else { continue };
        if !d.is_root(it)
            && let Some(parent) = by_mod.get_mut(&it.info.module)
        {
            parent.frames.push(b);
        }
        out.push(Frame {
            module: m,
            b,
            private: private_box,
        });
    }
    out
}

/// Whether module frames get in each other's way: two frames of which
/// neither is inside the other overlap, or a frame overlaps a card of
/// another module that it is not part of. `cards` are the cards' boxes
/// with their modules.
pub(super) fn frames_clash(frames: &[Frame], cards: &[(String, Rect)]) -> bool {
    let meet = |a: &Rect, b: &Rect| {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    };
    frames.iter().enumerate().any(|(i, f)| {
        frames[i + 1..].iter().any(|g| {
            !within(&f.module, &g.module) && !within(&g.module, &f.module) && meet(&f.b, &g.b)
        }) || cards
            .iter()
            .any(|(m, r)| !within(m, &f.module) && meet(&f.b, r))
    })
}

fn draw_frames(app: &App, rects: &HashMap<u32, Rect>) {
    let d = &app.d;
    let c = &app.s.canvas;
    if !c.frames {
        dom::set_html("frames", "");
        return;
    }
    let mut out: Vec<String> = Vec::new();
    for Frame {
        module: m,
        b,
        private: private_box,
    } in frame_boxes(d, c, rects)
    {
        let Some(it) = d.item(&m) else { continue };
        let label = d.mod_label(&m);
        let mut s = format!(
            r#"<g class="frame"><rect class="frame-bg" x="{x}" y="{y}" width="{w}" height="{h}" rx="12"/><rect x="{x}" y="{y}" width="{w}" height="{h}" rx="12"/><rect class="frame-grip" data-frame="{m}" x="{x}" y="{y}" width="{w}" height="{h}" rx="12"><title>Drag to move this module's cards</title></rect><text data-frame="{m}" x="{}" y="{}"><tspan class="fr-full">{}{}</tspan><tspan class="fr-short">{}</tspan></text>"#,
            b.x + 12.0,
            b.y + 20.0,
            esc(&label),
            if it.info.vis_scope.is_some() {
                format!("  ({})", esc(&it.info.vis_label))
            } else {
                String::new()
            },
            esc(&short_label(&label)),
            m = esc(&m),
            x = b.x,
            y = b.y,
            w = b.w,
            h = b.h
        );
        if let Some(p) = private_box {
            s.push_str(&format!(
                r#"<rect class="priv" x="{}" y="{}" width="{}" height="{}" rx="8"/><text class="priv" x="{}" y="{}">private to {}</text>"#,
                p.x,
                p.y,
                p.w,
                p.h,
                p.x + 8.0,
                p.y - 4.0,
                esc(&it.info.name)
            ));
        }
        s.push_str("</g>");
        out.push(s);
    }
    // Outer frames first so inner ones are drawn on top.
    out.reverse();
    dom::set_html("frames", &out.concat());
}

/// A module frame's label while the canvas is zoomed out, where labels
/// are larger and whole paths would run into each other: the module's own
/// name, `mod echo` for `mod cli::command::echo`. The frames around it
/// name the rest.
pub(super) fn short_label(label: &str) -> String {
    match label.split_once(' ') {
        Some((kind, path)) => format!("{kind} {}", path.rsplit("::").next().unwrap_or(path)),
        None => label.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_far_away_is_labeled_with_the_modules_own_name() {
        assert_eq!(short_label("mod cli::command::echo"), "mod echo");
        assert_eq!(short_label("crate dora_cli"), "crate dora_cli");
        assert_eq!(short_label("binary tool"), "binary tool");
    }

    fn rect(x: f64, y: f64, h: f64) -> Rect {
        Rect { x, y, w: 580.0, h }
    }

    fn conn(a: (u32, Rect), b: (u32, Rect)) -> Conn {
        Conn {
            a,
            b,
            class: "use".into(),
            title: String::new(),
            site_y: None,
            more_sites: Vec::new(),
            route: choose_route(a.1, b.1, None),
            via: Vec::new(),
        }
    }

    /// Two cards in the left column connected to one card in the right
    /// column, like an arranged module: each connector runs in its own
    /// lane and ends at its own point on the shared card.
    #[test]
    fn connectors_through_one_gap_stay_apart() {
        let top = (1, rect(0.0, 0.0, 400.0));
        let low = (2, rect(0.0, 1000.0, 300.0));
        let right = (3, rect(660.0, 500.0, 300.0));
        let conns = vec![conn(top, right), conn(low, right)];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        assert_ne!(ends[0].1, ends[1].1);
        assert_ne!(lanes[0], lanes[1]);
        for l in &lanes {
            assert!(*l > 580.0 && *l < 660.0, "lane {l} outside the gap");
        }
        // The lower connector enters the right card lower down.
        assert!(ends[0].1.1 < ends[1].1.1);
    }

    /// Two calls across one wide gap from cards of slightly different
    /// widths, one starting about where the other ends: each was alone in
    /// its gap and took its middle, so the two ran a few pixels apart down
    /// the middle of the gap. They share the gap's lanes instead.
    #[test]
    fn connectors_from_different_edges_share_the_lanes_of_a_gap() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rect { x, y, w, h };
        let a = (1, r(0.0, 0.0, 580.0, 400.0));
        let b = (2, r(1400.0, 0.0, 580.0, 200.0));
        let c = (3, r(0.0, 500.0, 570.0, 400.0));
        let d = (4, r(1400.0, 300.0, 580.0, 300.0));
        let call = |from: (u32, Rect), to: (u32, Rect), site: f64| Conn {
            site_y: Some(site),
            route: choose_route(from.1, to.1, Some(site)),
            ..conn(from, to)
        };
        let conns = vec![call(a, b, 340.0), call(c, d, 800.0)];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        assert!(
            (lanes[0] - lanes[1]).abs() >= LANE_GAP,
            "lanes {} and {}",
            lanes[0],
            lanes[1]
        );
        // The first one turns up before the second one turns right, so
        // that its run across doesn't run along the other's.
        assert!(lanes[0] < lanes[1]);
    }

    /// Frames that overlap without one being inside the other clash, and
    /// so does a frame over a card of another module; a submodule's frame
    /// inside its parent's doesn't.
    #[test]
    fn module_frames_clash_only_across_modules() {
        let frame = |m: &str, x: f64, y: f64, w: f64, h: f64| Frame {
            module: m.into(),
            b: Rect { x, y, w, h },
            private: None,
        };
        let card = |m: &str, x: f64, y: f64| (m.to_string(), rect(x, y, 300.0));
        // `post::tests` right of a `post` card, all inside `post`.
        let frames = [
            frame("c::post::tests", 640.0, -40.0, 660.0, 380.0),
            frame("c::post", -40.0, -80.0, 1400.0, 480.0),
        ];
        let cards = [
            card("c::post", 0.0, 0.0),
            card("c::post::tests", 680.0, 0.0),
        ];
        assert!(!frames_clash(&frames, &cards));
        // A card of `post` inside the frame of `post::tests`.
        let cards = [
            card("c::post", 700.0, 100.0),
            card("c::post::tests", 680.0, 0.0),
        ];
        assert!(frames_clash(&frames, &cards));
        // Two sibling modules' frames overlapping.
        let frames = [
            frame("c::a", 0.0, 0.0, 600.0, 400.0),
            frame("c::b", 500.0, 300.0, 600.0, 400.0),
        ];
        assert!(frames_clash(&frames, &[]));
    }

    /// A call from a card on the right to a card further up on the left,
    /// past a card in between: in the middle of the gap, the connector
    /// would run behind the card in between and seem to end there. Its
    /// lane moves between that card and the caller instead, where it
    /// crosses nothing.
    #[test]
    fn connector_runs_around_a_card_in_between() {
        let callee = (1, rect(0.0, 0.0, 300.0));
        let between = (2, rect(660.0, 400.0, 800.0));
        let caller = (3, rect(1320.0, 500.0, 600.0));
        let site = 700.0;
        let c = Conn {
            site_y: Some(site),
            more_sites: vec![780.0, 860.0],
            route: choose_route(caller.1, callee.1, Some(site)),
            ..conn(caller, callee)
        };
        assert!(matches!(c.route, Route::Ortho(Side::Left, Side::Right)));
        let conns = vec![c];
        let ends = ports(&conns);
        let mut lanes = lanes(&conns, &ends);
        // In the middle of the gap: behind the card in between.
        assert!(lanes[0] > 660.0 && lanes[0] < 1240.0, "lane {}", lanes[0]);
        let cards = [callee, between, caller];
        avoid_cards(&conns, &ends, &mut lanes, &cards);
        assert!(lanes[0] > 1240.0 && lanes[0] < 1320.0, "lane {}", lanes[0]);
    }

    /// Whether any straight run of `points` passes through a card.
    fn behind_a_card(points: &[(f64, f64)], cards: &[(u32, Rect)]) -> bool {
        Seg::all(points).any(|s| cards.iter().any(|(_, r)| s.through(r, -0.5)))
    }

    /// A call past a card in between that is taller than both ends: every
    /// lane runs behind it, so the connector takes a detour around it.
    #[test]
    fn connector_behind_cards_takes_a_detour() {
        let caller = (1, rect(0.0, 200.0, 400.0));
        let between = (2, rect(660.0, 0.0, 1200.0));
        let callee = (3, rect(1320.0, 300.0, 300.0));
        let c = Conn {
            site_y: Some(350.0),
            route: choose_route(caller.1, callee.1, Some(350.0)),
            ..conn(caller, callee)
        };
        let conns = vec![c];
        let ends = ports(&conns);
        let mut lanes = lanes(&conns, &ends);
        let cards = [caller, between, callee];
        avoid_cards(&conns, &ends, &mut lanes, &cards);
        let lane = conn_path(&conns[0], ends[0], lanes[0], None);
        assert!(behind_a_card(&lane.lines[0], &cards));
        let detours = detours(&conns, &ends, &lanes, &cards, &[]);
        let d = detours[0].as_deref().expect("a detour");
        assert!(!behind_a_card(d, &cards), "{d:?}");
        assert_eq!((d[0], *d.last().unwrap()), ends[0]);
        // Around the card in between, above or below it.
        assert!(d.iter().any(|p| p.1 < 0.0 || p.1 > 1200.0), "{d:?}");
    }

    /// A call to a card below in one column runs beside the column, 24
    /// pixels from it: along the border of the module frame around the
    /// two cards. It takes a detour outside the frame instead. Without the
    /// frame, it keeps its lane.
    #[test]
    fn connector_along_a_frame_border_takes_a_detour() {
        let a = (1, rect(0.0, 0.0, 600.0));
        let b = (2, rect(0.0, 650.0, 700.0));
        let site = 350.0;
        let c = Conn {
            site_y: Some(site),
            route: choose_route(a.1, b.1, Some(site)),
            ..conn(a, b)
        };
        let conns = vec![c];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        let cards = [a, b];
        assert!(detours(&conns, &ends, &lanes, &cards, &[])[0].is_none());
        let frame = Rect {
            x: -22.0,
            y: -34.0,
            w: 624.0,
            h: 1406.0,
        };
        let detours = detours(&conns, &ends, &lanes, &cards, &[(frame, false)]);
        let d = detours[0].as_deref().expect("a detour");
        let bands = detour::bands(&[(frame, false)]);
        for s in Seg::all(d) {
            assert!(!bands.iter().any(|b| b.holds(&s)), "{s:?} in {d:?}");
        }
        assert!(!behind_a_card(d, &cards), "{d:?}");
    }

    /// A call from a card's source to a card below it in the same column
    /// leaves at the call, runs down right of both cards and enters the
    /// callee's right side, instead of looping into its top.
    #[test]
    fn call_to_a_card_below_runs_beside_the_column() {
        let a = (1, rect(0.0, 0.0, 600.0));
        let b = (2, rect(20.0, 650.0, 700.0));
        let site = 350.0;
        let c = Conn {
            site_y: Some(site),
            route: choose_route(a.1, b.1, Some(site)),
            ..conn(a, b)
        };
        assert!(matches!(c.route, Route::Ortho(Side::Right, Side::Right)));
        let conns = vec![c];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        assert_eq!(ends[0].0, (580.0, site));
        assert_eq!(ends[0].1, (600.0, 690.0));
        assert_eq!(lanes[0], 600.0 + BESIDE);
    }

    /// A call into a card just below the caller, closer than `MIN_GAP`,
    /// still runs beside the column rather than in a curve from the side
    /// of the caller facing the callee into the callee's top, which ran
    /// behind the caller.
    #[test]
    fn call_to_a_card_just_below_does_not_run_behind_the_caller() {
        let a = rect(0.0, 0.0, 600.0);
        for b in [
            rect(-20.0, 605.0, 300.0),
            rect(20.0, 600.0, 300.0),
            Rect {
                w: 900.0,
                ..rect(-200.0, 610.0, 300.0)
            },
        ] {
            assert!(matches!(
                choose_route(a, b, Some(350.0)),
                Route::Ortho(Side::Right, Side::Right)
            ));
        }
        // Beside, however close.
        assert!(matches!(
            choose_route(a, rect(585.0, 300.0, 300.0), Some(350.0)),
            Route::Ortho(Side::Right, Side::Left)
        ));
        assert!(matches!(
            choose_route(a, rect(-585.0, 300.0, 300.0), Some(350.0)),
            Route::Ortho(Side::Left, Side::Right)
        ));
    }

    /// A connector between cards of one column that skips a card bends
    /// just below the upper card, not behind the card in between.
    #[test]
    fn vertical_connector_bends_next_to_a_card() {
        let top = (1, rect(0.0, 0.0, 400.0));
        let low = (2, rect(0.0, 1000.0, 300.0));
        let conns = vec![conn(low, top), conn((3, rect(0.0, 440.0, 520.0)), top)];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        assert!(lanes[0] > 400.0 && lanes[0] < 440.0, "lane {}", lanes[0]);
    }

    /// A card that calls another one from two lines gets a connector from
    /// each line; the second joins the first in its lane, so that both end
    /// in one arrow head on the callee.
    #[test]
    fn every_call_site_gets_a_connector() {
        let a = (1, rect(0.0, 0.0, 600.0));
        let b = (2, rect(660.0, 100.0, 300.0));
        let mut c = conn(a, b);
        c.class = "call".into();
        c.site_y = Some(120.0);
        c.more_sites = vec![480.0];
        c.route = choose_route(a.1, b.1, c.site_y);
        let conns = vec![c];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        let paths = conn_path(&conns[0], ends[0], lanes[0], None);
        let (q, lane) = (ends[0].1, lanes[0]);
        // The main connector starts at the first call and ends at `b`.
        assert!(paths.main.starts_with("M580.0,120.0"), "{}", paths.main);
        let end = format!("L{:.1},{:.1}", q.0, q.1);
        assert!(paths.main.ends_with(&end), "{}", paths.main);
        // The second one runs into the main one's lane and ends there.
        let b = &paths.branches;
        assert_eq!(b.matches('M').count(), 1, "{b}");
        assert!(b.starts_with("M580.0,480.0"), "{b}");
        assert_eq!(paths.joins.len(), 1);
        assert_eq!(paths.joins[0].0, lane);
        assert!(paths.joins[0].1 > 120.0 && paths.joins[0].1 < q.1.max(480.0));
    }

    /// A short connector that crosses a long one is drawn over it.
    #[test]
    fn short_connectors_cross_over_long_ones() {
        let long = vec![vec![(0.0, 0.0), (50.0, 0.0), (50.0, 500.0), (100.0, 500.0)]];
        let short = vec![vec![
            (0.0, 200.0),
            (40.0, 200.0),
            (40.0, 100.0),
            (100.0, 100.0),
        ]];
        let over = over_longer(&[long.as_slice(), short.as_slice()]);
        assert_eq!(over, vec![false, true]);
    }

    fn data(calls: &[(&str, &[&str])]) -> Data {
        use model::{Call, Item, ItemInfo, Kind, Meta, Output};
        let items = calls
            .iter()
            .map(|(id, calls)| {
                let info = ItemInfo {
                    id: id.to_string(),
                    kind: Kind::Fn,
                    name: id.to_string(),
                    module: "c".into(),
                    calls: calls.iter().map(|t| Call { to: t.to_string() }).collect(),
                    ..Default::default()
                };
                (
                    id.to_string(),
                    Item {
                        info,
                        ..Default::default()
                    },
                )
            })
            .collect();
        Data::new(Output {
            meta: Meta::default(),
            crates: vec!["c".into()],
            items,
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn group(gid: u32, id: &str) -> Group {
        Group {
            gid,
            tabs: vec![id.into()],
            active: id.into(),
            x: 0.0,
            y: 0.0,
            open_src: Default::default(),
            unfolded: Default::default(),
            expanded: Default::default(),
            open_docs: Default::default(),
            w: None,
        }
    }

    /// A test that calls a changed function through unchanged helpers
    /// without a card is connected to it, via the helpers: through one or
    /// two, not three. Once the helper has a card, or the canvas shows
    /// another path, it is not.
    #[test]
    fn calls_through_items_without_a_card() {
        let d = data(&[
            ("test", &["helper", "other", "deep", "deeper2"]),
            ("helper", &["changed", "test"]),
            ("other", &["changed"]),
            ("changed", &[]),
            ("deep", &["deeper"]),
            ("deeper", &["far"]),
            ("far", &[]),
            ("deeper2", &["d3"]),
            ("d3", &["d4"]),
            ("d4", &["farther"]),
            ("farther", &[]),
        ]);
        let pairs = |gs: &[Group]| -> Vec<(String, String, Vec<Vec<String>>)> {
            let vis: Vec<&Group> = gs.iter().collect();
            calls_via(&d, &vis)
                .into_iter()
                .map(|(a, b, v)| (a.active.clone(), b.active.clone(), v))
                .collect()
        };
        let v = |p: &[&str]| p.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let gs = [
            group(1, "test"),
            group(2, "changed"),
            group(3, "far"),
            group(4, "farther"),
        ];
        assert_eq!(
            pairs(&gs),
            vec![
                (
                    "test".to_string(),
                    "changed".to_string(),
                    vec![v(&["helper"]), v(&["other"])]
                ),
                (
                    "test".to_string(),
                    "far".to_string(),
                    vec![v(&["deep", "deeper"])]
                ),
            ]
        );
        // The helper has a card: its own connectors show the path.
        let with_helper = [group(1, "test"), group(2, "changed"), group(3, "helper")];
        assert!(pairs(&with_helper).is_empty());
        // A path through cards on the canvas: no second one.
        let d2 = data(&[
            ("test", &["helper", "mid"]),
            ("helper", &["changed"]),
            ("mid", &["changed"]),
            ("changed", &[]),
        ]);
        let gs = [group(1, "test"), group(2, "mid"), group(3, "changed")];
        let vis: Vec<&Group> = gs.iter().collect();
        assert!(calls_via(&d2, &vis).is_empty());
    }

    /// Calls into two callees whose connectors run through one gap get
    /// different colors; a third, far away, may reuse one.
    #[test]
    fn neighboring_call_connectors_differ_in_color() {
        let a = (1, rect(0.0, 0.0, 600.0));
        let call = |b: (u32, Rect), y: f64| {
            let mut c = conn(a, b);
            c.class = "call".into();
            c.site_y = Some(y);
            c.route = choose_route(a.1, b.1, c.site_y);
            c
        };
        let far = (
            9,
            Rect {
                x: 5000.0,
                y: 5000.0,
                w: 100.0,
                h: 100.0,
            },
        );
        let conns = vec![
            // Crossing in the gap: down from the first call, up from the
            // second.
            call((2, rect(660.0, 400.0, 300.0)), 100.0),
            call((3, rect(660.0, 0.0, 300.0)), 200.0),
            call(far, 300.0),
        ];
        let ends = ports(&conns);
        let lanes = lanes(&conns, &ends);
        let colors = call_colors(&conns, &ends, &lanes, &[None, None, None]);
        assert_ne!(colors[0], colors[1]);
    }
}
