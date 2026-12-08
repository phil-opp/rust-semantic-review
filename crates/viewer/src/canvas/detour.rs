//! Detours for connectors whose lane would run behind a card, along the
//! border of a module frame, or on top of another connector.
//!
//! A detour is the cheapest path on a sparse grid. Its lines run beside
//! the cards, keeping clear of them, a few side by side in the gaps
//! between them, and through the connectors' ends and along either side
//! of each frame border. Moving along a line costs its length; running
//! close along a frame border or over a frame's label costs much more, a
//! bend more, and a piece of a line that another connector uses, or one
//! right next to it, costs more too, so that detours spread over the
//! lines of a gap. Crossing the end of another connector close to its
//! card, where its arrowhead is, costs more as well.
//!
//! The grid has a few lines per gap rather than one per pixel, so routing
//! stays fast enough to run on every move while a card is dragged.

use super::edges::Rect;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Space kept between a detour and the cards it runs past.
const CARD_CLEAR: f64 = 20.0;
/// Space kept between a connector and a frame border that runs along it.
const FRAME_CLEAR: f64 = 16.0;
/// How far below its top border a frame's label reaches, also at the
/// larger size it has while the canvas is zoomed out (see the room that
/// `frame_boxes` keeps above a frame's first card).
const FRAME_LABEL: f64 = 48.0;
/// How far above its top border a private zone's label reaches.
const PRIVATE_LABEL: f64 = 16.0;
/// The least distance between the lines of a gap.
const LINE_GAP: f64 = 12.0;
/// Lines closer than this look like one: a detour along one of them,
/// next to a connector on the other, costs much more.
const TOUCH: f64 = 6.0;
/// At most this many lines per gap.
const MAX_LINES: usize = 6;
/// How far outside every card the outermost lines run.
const OUTSIDE: f64 = 48.0;
/// The cost of a bend, as of a move this many pixels long.
const BEND: u32 = 48;
/// How far beyond its two ends a detour may run.
const NEAR: f64 = 800.0;
/// How far out from its card the end of a connector, with its arrowhead,
/// is kept clear: a detour that crosses it closer to the card runs right
/// past the arrowhead, and looks like it might end there.
pub(super) const HEAD_CLEAR: f64 = 40.0;
/// The end of a connector: where it meets its card, and its last corner
/// (or a point further out from the card, if it has none yet).
pub(super) type Head = ((f64, f64), (f64, f64));
/// The cost of a detour running through a point of another connector's
/// end (see [`HEAD_CLEAR`]), as of a move this many pixels long.
const HEAD: u32 = 96;

/// A straight run, of a connector or of a frame border: vertical at x =
/// `at` from y = `lo` to `hi`, or horizontal at y = `at` from x = `lo` to
/// `hi`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seg {
    pub(super) vertical: bool,
    pub(super) at: f64,
    pub(super) lo: f64,
    pub(super) hi: f64,
}

impl Seg {
    /// The run from `a` to `b`, if they differ and are on one horizontal or
    /// vertical line.
    pub(super) fn of(a: (f64, f64), b: (f64, f64)) -> Option<Seg> {
        if a.0 == b.0 && a.1 != b.1 {
            Some(Seg {
                vertical: true,
                at: a.0,
                lo: a.1.min(b.1),
                hi: a.1.max(b.1),
            })
        } else if a.1 == b.1 && a.0 != b.0 {
            Some(Seg {
                vertical: false,
                at: a.1,
                lo: a.0.min(b.0),
                hi: a.0.max(b.0),
            })
        } else {
            None
        }
    }

    /// The straight runs of a polyline.
    pub(super) fn all(points: &[(f64, f64)]) -> impl Iterator<Item = Seg> + '_ {
        points.windows(2).filter_map(|w| Seg::of(w[0], w[1]))
    }

    /// Whether `other` runs along this one, closer than `dist`, for more
    /// than a few pixels.
    pub(super) fn along(&self, other: &Seg, dist: f64) -> bool {
        self.vertical == other.vertical
            && (self.at - other.at).abs() < dist
            && self.hi.min(other.hi) - self.lo.max(other.lo) > 4.0
    }

    /// Whether this run passes through the inside of `r`, grown by `grow`
    /// on every side.
    pub(super) fn through(&self, r: &Rect, grow: f64) -> bool {
        let (x0, x1) = (r.x - grow, r.x + r.w + grow);
        let (y0, y1) = (r.y - grow, r.y + r.h + grow);
        let (a0, a1, b0, b1) = if self.vertical {
            (x0, x1, y0, y1)
        } else {
            (y0, y1, x0, x1)
        };
        self.at > a0 && self.at < a1 && self.hi > b0 && self.lo < b1
    }
}

/// A strip along a border of a module frame, or over its label, that
/// connectors should not run along: vertical from x = `lo` to `hi` and
/// from y = `from` to `to`, or horizontal the other way round. Crossing it
/// is fine.
#[derive(Clone, Copy, Debug)]
pub(super) struct Band {
    vertical: bool,
    lo: f64,
    hi: f64,
    from: f64,
    to: f64,
}

impl Band {
    /// Whether `s` runs inside this strip for more than a few pixels.
    pub(super) fn holds(&self, s: &Seg) -> bool {
        s.vertical == self.vertical
            && s.at > self.lo
            && s.at < self.hi
            && s.hi.min(self.to) - s.lo.max(self.from) > 4.0
    }
}

/// The strips along the borders of module frames and private zones (those
/// with `true`), and over their labels: a frame's is inside it below its
/// top border, a private zone's above it.
pub(super) fn bands(frames: &[(Rect, bool)]) -> Vec<Band> {
    let c = FRAME_CLEAR;
    frames
        .iter()
        .flat_map(|&(r, private)| {
            let (x1, y1) = (r.x + r.w, r.y + r.h);
            let (top_lo, top_hi) = if private {
                (r.y - PRIVATE_LABEL, r.y + c)
            } else {
                (r.y - c, r.y + FRAME_LABEL)
            };
            let across = |lo, hi| Band {
                vertical: false,
                lo,
                hi,
                from: r.x - c,
                to: x1 + c,
            };
            let down = |x: f64| Band {
                vertical: true,
                lo: x - c,
                hi: x + c,
                from: r.y - c,
                to: y1 + c,
            };
            [
                across(top_lo, top_hi),
                across(y1 - c, y1 + c),
                down(r.x),
                down(x1),
            ]
        })
        .collect()
}

/// The positions of the lines along one axis, for cards that span `lo`
/// to `hi` along it and `across_lo` to `across_hi` across it: one line
/// [`CARD_CLEAR`] outside either side of each card; in the gap between a
/// card and the next one that faces it, as many as fit [`LINE_GAP`] apart
/// (at least one, at most [`MAX_LINES`]); one [`OUTSIDE`] of all cards on
/// either side; and `extra`.
fn lines(cards: &[(f64, f64, f64, f64)], extra: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = extra.to_vec();
    for &(lo, hi, a0, a1) in cards {
        out.extend([lo - CARD_CLEAR, hi + CARD_CLEAR]);
        let next = cards
            .iter()
            .filter(|b| b.0 >= hi && b.2 < a1 && b.3 > a0)
            .map(|b| b.0)
            .min_by(f64::total_cmp);
        let Some(next) = next else {
            continue;
        };
        let (from, to) = (hi + CARD_CLEAR, next - CARD_CLEAR);
        let width = to - from;
        if width <= 0.0 {
            out.push((hi + next) / 2.0);
            continue;
        }
        let n = ((width / LINE_GAP).floor() as usize + 1).min(MAX_LINES);
        if n == 1 {
            out.push(from + width / 2.0);
        } else {
            out.extend((0..n).map(|k| from + width * k as f64 / (n - 1) as f64));
        }
    }
    let lo = cards.iter().map(|c| c.0).fold(f64::MAX, f64::min);
    let hi = cards.iter().map(|c| c.1).fold(f64::MIN, f64::max);
    if !cards.is_empty() {
        out.extend([lo - CARD_CLEAR - OUTSIDE, hi + CARD_CLEAR + OUTSIDE]);
    }
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    out
}

/// One move between neighboring grid points: right, down, left, up.
const STEPS: [(i64, i64); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

/// The grid direction of a move from `a` to `b` on one line.
fn dir_of(a: (f64, f64), b: (f64, f64)) -> usize {
    if b.0 > a.0 {
        0
    } else if b.1 > a.1 {
        1
    } else if b.0 < a.0 {
        2
    } else {
        3
    }
}

/// The grid that detours are routed on, see the module docs.
pub(super) struct Grid {
    /// The positions of the vertical and the horizontal lines.
    xs: Vec<f64>,
    ys: Vec<f64>,
    cards: Vec<Rect>,
    /// Per grid point: whether it is too close to a card.
    blocked: Vec<bool>,
    /// Per grid point, for the move right (0) and down (1) from it: how
    /// many connectors use it.
    used: Vec<u16>,
    /// Per grid point, for the move right and down from it: its length,
    /// and what running in a [`Band`] adds to that.
    len: Vec<u32>,
    banned: Vec<u32>,
    /// Per grid point: how many connectors' ends (see [`HEAD_CLEAR`]) it
    /// is on.
    heads: Vec<u16>,
    /// The ends of connectors: where each meets its card, and its part
    /// closer than [`HEAD_CLEAR`] to the card.
    ends: Vec<((f64, f64), Seg)>,
    /// Per vertical line, the other vertical lines closer than
    /// [`LINE_GAP`]; per horizontal line likewise.
    close_x: Vec<Vec<usize>>,
    close_y: Vec<Vec<usize>>,
    /// The search's cost and previous state per state (grid point and
    /// direction), kept between searches, and the states a search set.
    dist: Vec<u32>,
    prev: Vec<u32>,
    touched: Vec<usize>,
}

impl Grid {
    /// A grid around `cards`, keeping out of `bands` (of module frames),
    /// with lines through each of `xs` and `ys` (where connectors end, and
    /// the lanes of connectors that need no detour). `heads` are the ends
    /// of connectors, each from where it meets its card to its first
    /// corner (or a point further out on that line, if it has none
    /// nearby): detours keep clear of them.
    pub(super) fn new(
        cards: &[Rect],
        bands: &[Band],
        xs: &[f64],
        ys: &[f64],
        heads: &[Head],
    ) -> Grid {
        let wx: Vec<_> = cards
            .iter()
            .map(|r| (r.x, r.x + r.w, r.y, r.y + r.h))
            .collect();
        let wy: Vec<_> = cards
            .iter()
            .map(|r| (r.y, r.y + r.h, r.x, r.x + r.w))
            .collect();
        // Lines along either side of each band. The band is no wall:
        // lines that run inside it cost more where it is, not elsewhere.
        let (mut xs, mut ys) = (xs.to_vec(), ys.to_vec());
        let ends: Vec<_> = heads
            .iter()
            .filter_map(|&(q, to)| Some((q, end_seg(q, to)?)))
            .collect();
        // A line just clear of each end, to cross it at.
        for &(q, to) in heads {
            if q.1 == to.1 {
                xs.push(q.0 + HEAD_CLEAR * (to.0 - q.0).signum());
            } else {
                ys.push(q.1 + HEAD_CLEAR * (to.1 - q.1).signum());
            }
        }
        for b in bands {
            let v = if b.vertical { &mut xs } else { &mut ys };
            v.extend([b.lo, b.hi]);
        }
        // A line through the middle of every card, whose points inside
        // the card are blocked: no move jumps over a card.
        let mid_x = cards.iter().map(|r| r.x + r.w / 2.0);
        let mid_y = cards.iter().map(|r| r.y + r.h / 2.0);
        xs.extend(mid_x);
        ys.extend(mid_y);
        let xs = lines(&wx, &xs);
        let ys = lines(&wy, &ys);
        let (nx, ny) = (xs.len(), ys.len());
        let mut blocked = vec![false; nx * ny];
        // The lines inside a range, by binary search.
        let range = |v: &[f64], lo: f64, hi: f64| {
            v.partition_point(|&x| x <= lo)..v.partition_point(|&x| x < hi)
        };
        let keep = CARD_CLEAR - 0.5;
        for r in cards {
            for j in range(&ys, r.y - keep, r.y + r.h + keep) {
                for i in range(&xs, r.x - keep, r.x + r.w + keep) {
                    blocked[j * nx + i] = true;
                }
            }
        }
        // Per line, the spans where it runs inside a band.
        let inside = |v: &[f64], vertical: bool| -> Vec<Vec<(f64, f64)>> {
            v.iter()
                .map(|&at| {
                    bands
                        .iter()
                        .filter(|b| b.vertical == vertical && at > b.lo + 0.25 && at < b.hi - 0.25)
                        .map(|b| (b.from, b.to))
                        .collect()
                })
                .collect()
        };
        let (in_x, in_y) = (inside(&xs, true), inside(&ys, false));
        let mut len = vec![0; nx * ny * 2];
        let mut banned = vec![0; nx * ny * 2];
        for j in 0..ny {
            for i in 0..nx {
                let n = j * nx + i;
                // Right, along a horizontal line; down, along a vertical one.
                let moves = [
                    (i + 1 < nx).then(|| (xs[i], xs[i + 1], &in_y[j])),
                    (j + 1 < ny).then(|| (ys[j], ys[j + 1], &in_x[i])),
                ];
                for (axis, m) in moves.into_iter().enumerate() {
                    let Some((lo, hi, spans)) = m else {
                        continue;
                    };
                    let l = (hi - lo).round() as u32;
                    len[n * 2 + axis] = l;
                    if spans.iter().any(|&(a, b)| b.min(hi) - a.max(lo) > 0.5) {
                        banned[n * 2 + axis] = 6 * l;
                    }
                }
            }
        }
        let close = |v: &[f64]| -> Vec<Vec<usize>> {
            (0..v.len())
                .map(|i| {
                    let r = range(v, v[i] - LINE_GAP, v[i] + LINE_GAP);
                    r.filter(|&k| k != i).collect()
                })
                .collect()
        };
        let mut grid = Grid {
            len,
            banned,
            close_x: close(&xs),
            close_y: close(&ys),
            xs,
            ys,
            cards: cards.to_vec(),
            blocked,
            used: vec![0; nx * ny * 2],
            dist: vec![u32::MAX; nx * ny * 4],
            prev: vec![u32::MAX; nx * ny * 4],
            touched: Vec::new(),
            heads: vec![0; nx * ny],
            ends,
        };
        for k in 0..grid.ends.len() {
            for n in grid.points_on(&grid.ends[k].1) {
                grid.heads[n] += 1;
            }
        }
        grid
    }

    /// The grid points on `s`.
    fn points_on(&self, s: &Seg) -> Vec<usize> {
        let nx = self.nx();
        let (line, across) = if s.vertical {
            (Self::index(&self.xs, s.at), &self.ys)
        } else {
            (Self::index(&self.ys, s.at), &self.xs)
        };
        let Some(line) = line else {
            return Vec::new();
        };
        let k0 = across.partition_point(|&v| v < s.lo - 0.25);
        let k1 = across.partition_point(|&v| v <= s.hi + 0.25);
        (k0..k1)
            .map(|k| {
                if s.vertical {
                    k * nx + line
                } else {
                    line * nx + k
                }
            })
            .collect()
    }

    fn nx(&self) -> usize {
        self.xs.len()
    }

    fn point(&self, n: usize) -> (f64, f64) {
        (self.xs[n % self.nx()], self.ys[n / self.nx()])
    }

    fn index(v: &[f64], at: f64) -> Option<usize> {
        let i = v.partition_point(|&x| x < at - 0.25);
        (i < v.len() && (v[i] - at).abs() < 0.25).then_some(i)
    }

    /// The node next to `n` in direction `d`.
    fn step(&self, n: usize, d: usize) -> Option<usize> {
        let (i, j) = ((n % self.nx()) as i64, (n / self.nx()) as i64);
        let (ni, nj) = (i + STEPS[d].0, j + STEPS[d].1);
        (ni >= 0 && nj >= 0 && (ni as usize) < self.nx() && (nj as usize) < self.ys.len())
            .then(|| nj as usize * self.nx() + ni as usize)
    }

    /// Where the use count of the move from `n` in direction `d` is.
    fn slot(&self, n: usize, d: usize) -> Option<usize> {
        match d {
            0 => Some(n * 2),
            1 => Some(n * 2 + 1),
            _ => self.step(n, d).map(|m| m * 2 + d - 2),
        }
    }

    /// The cost of the move from `n` in direction `d`, without bends, if
    /// there is a grid point in that direction.
    fn cost(&self, n: usize, d: usize) -> Option<u32> {
        let slot = self.slot(n, d)?;
        let len = self.len[slot];
        let used = |n: usize| self.slot(n, d).map_or(0, |s| u32::from(self.used[s]));
        // The same move on lines close by, and on lines so close that the
        // two would look like one.
        let nx = self.nx();
        let (i, j) = (n % nx, n / nx);
        let (lines, at, near) = if d.is_multiple_of(2) {
            (&self.ys, j, &self.close_y[j])
        } else {
            (&self.xs, i, &self.close_x[i])
        };
        let (mut close, mut touch) = (0, 0);
        for &k in near {
            let u = used(if d.is_multiple_of(2) {
                k * nx + i
            } else {
                j * nx + k
            });
            if (lines[k] - lines[at]).abs() < TOUCH {
                touch += u;
            } else {
                close += u;
            }
        }
        Some(
            len + self.banned[slot]
                + used(n) * (3 * len + 24)
                + close * (len + 12)
                + touch * (8 * len + 96),
        )
    }

    /// Marks the moves along `s` as used by a connector.
    pub(super) fn mark(&mut self, s: &Seg) {
        let nx = self.nx();
        let (Some(line), across) = (if s.vertical {
            (Self::index(&self.xs, s.at), &self.ys)
        } else {
            (Self::index(&self.ys, s.at), &self.xs)
        }) else {
            return;
        };
        let k0 = across.partition_point(|&v| v < s.lo - 0.25);
        let k1 = across.partition_point(|&v| v < s.hi - 0.25);
        for k in k0..k1 {
            let slot = if s.vertical {
                (k * nx + line) * 2 + 1
            } else {
                (line * nx + k) * 2
            };
            self.used[slot] = self.used[slot].saturating_add(1);
        }
    }

    /// The first free grid point from `p` (on the side of a card) outward in
    /// direction `d`, if nothing is in the way.
    fn exit(&self, p: (f64, f64), d: usize) -> Option<usize> {
        let nx = self.nx();
        let mut n = if d.is_multiple_of(2) {
            let j = Self::index(&self.ys, p.1)?;
            let i = if d == 0 {
                self.xs.partition_point(|&x| x <= p.0)
            } else {
                self.xs.partition_point(|&x| x < p.0).checked_sub(1)?
            };
            (i < nx).then_some(j * nx + i)?
        } else {
            let i = Self::index(&self.xs, p.0)?;
            let j = if d == 1 {
                self.ys.partition_point(|&y| y <= p.1)
            } else {
                self.ys.partition_point(|&y| y < p.1).checked_sub(1)?
            };
            (j < self.ys.len()).then_some(j * nx + i)?
        };
        while self.blocked[n] {
            n = self.step(n, d)?;
        }
        let run = Seg::of(p, self.point(n))?;
        (!self.cards.iter().any(|r| run.through(r, -0.5))).then_some(n)
    }

    /// The detour from `p`, leaving its card in direction `pd`, to `q`,
    /// entering its card in direction `qd` (0 right, 1 down, 2 left, 3 up),
    /// and marks it as used. `None` if there is none.
    pub(super) fn route(
        &mut self,
        p: (f64, f64),
        pd: usize,
        q: (f64, f64),
        qd: usize,
    ) -> Option<Vec<(f64, f64)>> {
        let s = self.exit(p, pd)?;
        let t = self.exit(q, (qd + 2) % 4)?;
        // Only near the two ends: on a large canvas, a search that finds
        // no way would otherwise visit all of it.
        let (a, b) = (self.point(s), self.point(t));
        let near = (
            a.0.min(b.0) - NEAR,
            a.1.min(b.1) - NEAR,
            a.0.max(b.0) + NEAR,
            a.1.max(b.1) + NEAR,
        );
        // Its own end is no obstacle.
        let own: Vec<usize> = self
            .ends
            .iter()
            .filter(|e| e.0 == q)
            .flat_map(|e| self.points_on(&e.1))
            .collect();
        for &n in &own {
            self.heads[n] -= 1;
        }
        let nodes = self.search(s, pd, t, qd, near);
        for &n in &own {
            self.heads[n] += 1;
        }
        let nodes = nodes?;
        let mut points = vec![p];
        points.extend(nodes.iter().map(|&n| self.point(n)));
        points.push(q);
        let points = simplify(points);
        for seg in Seg::all(&points).collect::<Vec<_>>() {
            self.mark(&seg);
        }
        Some(points)
    }

    /// The grid points of a cheap path from `s`, leaving in direction
    /// `sd`, to `t`, then going on in direction `td`: moves cost
    /// [`Grid::cost`], bends [`BEND`]. Only through grid points inside
    /// `within` (x0, y0, x1, y1).
    fn search(
        &mut self,
        s: usize,
        sd: usize,
        t: usize,
        td: usize,
        (x0, y0, x1, y1): (f64, f64, f64, f64),
    ) -> Option<Vec<usize>> {
        for st in self.touched.drain(..) {
            self.dist[st] = u32::MAX;
            self.prev[st] = u32::MAX;
        }
        let (mut cost, mut prev) = (
            std::mem::take(&mut self.dist),
            std::mem::take(&mut self.prev),
        );
        let mut touched = std::mem::take(&mut self.touched);
        let goal = self.point(t);
        // Twice the distance left: the search heads for the goal instead of
        // trying every cheap move nearby, which on a large canvas made it a
        // few times slower. The path it finds can cost a little more than
        // the cheapest.
        let h = |n: usize| {
            let a = self.point(n);
            (2.0 * ((a.0 - goal.0).abs() + (a.1 - goal.1).abs())) as u32
        };
        let inside = |n: usize| {
            let a = self.point(n);
            a.0 >= x0 && a.0 <= x1 && a.1 >= y0 && a.1 <= y1
        };
        let mut heap = BinaryHeap::new();
        cost[s * 4 + sd] = 0;
        touched.push(s * 4 + sd);
        heap.push(Reverse((h(s), s * 4 + sd)));
        let mut found = None;
        while let Some(Reverse((f, st))) = heap.pop() {
            let (n, d) = (st / 4, st % 4);
            if f - h(n) > cost[st] {
                continue;
            }
            if n == t {
                found = Some(st);
                break;
            }
            for nd in 0..4 {
                if nd == (d + 2) % 4 {
                    continue;
                }
                let Some(m) = self.step(n, nd) else {
                    continue;
                };
                if self.blocked[m] || !inside(m) {
                    continue;
                }
                let Some(mut c) = self.cost(n, nd) else {
                    continue;
                };
                if nd != d {
                    c += BEND;
                }
                c += HEAD * u32::from(self.heads[m]);
                if m == t {
                    if nd == (td + 2) % 4 {
                        continue;
                    }
                    if nd != td {
                        c += BEND;
                    }
                }
                let ms = m * 4 + nd;
                let new = cost[st].saturating_add(c);
                if new < cost[ms] {
                    if cost[ms] == u32::MAX {
                        touched.push(ms);
                    }
                    cost[ms] = new;
                    prev[ms] = st as u32;
                    heap.push(Reverse((new + h(m), ms)));
                }
            }
        }
        let path = found.map(|mut st| {
            let mut nodes = vec![st / 4];
            while prev[st] != u32::MAX {
                st = prev[st] as usize;
                nodes.push(st / 4);
            }
            nodes.reverse();
            nodes
        });
        (self.dist, self.prev, self.touched) = (cost, prev, touched);
        path
    }
}

/// The part of a connector's end closer than [`HEAD_CLEAR`] to its card,
/// from where it meets the card at `q` towards `to`.
fn end_seg(q: (f64, f64), to: (f64, f64)) -> Option<Seg> {
    let len = ((to.0 - q.0).abs() + (to.1 - q.1).abs()).min(HEAD_CLEAR - 0.5);
    // Not `signum`, which is 1 for 0.
    let towards = |a: f64, b: f64| a + len * f64::from(i8::from(b > a) - i8::from(b < a));
    Seg::of(q, (towards(q.0, to.0), towards(q.1, to.1)))
}

/// Leaves out repeated points and points in the middle of straight runs.
fn simplify(points: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for p in points {
        if out.last() == Some(&p) {
            continue;
        }
        if out.len() >= 2 {
            let (a, b) = (out[out.len() - 2], out[out.len() - 1]);
            if dir_of(a, b) == dir_of(b, p) {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    /// Every run is horizontal or vertical and keeps clear of the cards.
    fn check(points: &[(f64, f64)], cards: &[Rect]) {
        for w in points.windows(2) {
            let s = Seg::of(w[0], w[1]).unwrap_or_else(|| panic!("diagonal {w:?}"));
            for r in cards {
                assert!(!s.through(r, -0.5), "{s:?} through {r:?}");
            }
        }
    }

    #[test]
    fn lines_fill_the_gaps() {
        // Two cards 80 apart: lines 20 from each, 12 to 13 apart.
        let l = lines(&[(0.0, 100.0, 0.0, 50.0), (180.0, 300.0, 0.0, 50.0)], &[]);
        let gap = [120.0, 133.33333333333334, 146.66666666666666, 160.0];
        assert_eq!(l, [&[-68.0, -20.0][..], &gap, &[320.0, 368.0]].concat());
        // Not facing each other: no lines in between.
        let l = lines(&[(0.0, 100.0, 0.0, 50.0), (180.0, 300.0, 60.0, 90.0)], &[]);
        assert_eq!(l, vec![-68.0, -20.0, 120.0, 160.0, 320.0, 368.0]);
        // A narrow gap gets one line, in its middle; `extra` lines are
        // kept.
        let l = lines(
            &[(0.0, 100.0, 0.0, 50.0), (150.0, 300.0, 0.0, 50.0)],
            &[50.0],
        );
        assert_eq!(
            l,
            vec![-68.0, -20.0, 50.0, 120.0, 125.0, 130.0, 320.0, 368.0]
        );
    }

    /// A card in the way between two cards in a row: around it, clear of
    /// it.
    #[test]
    fn detour_around_a_card() {
        let cards = [
            rect(0.0, 0.0, 300.0, 200.0),
            rect(400.0, -50.0, 300.0, 300.0),
            rect(800.0, 0.0, 300.0, 200.0),
        ];
        let (p, q) = ((300.0, 100.0), (800.0, 100.0));
        let mut g = Grid::new(&cards, &[], &[], &[p.1, q.1], &[]);
        let points = g.route(p, 0, q, 0).expect("routed");
        check(&points, &cards);
        assert_eq!(points[0], p);
        assert_eq!(*points.last().unwrap(), q);
        // Above or below the card in between, with room to spare.
        let y = points[2].1;
        assert!(y <= -70.0 || y >= 270.0, "{points:?}");
        // A second detour takes another line.
        let p2 = (300.0, 120.0);
        let q2 = (800.0, 120.0);
        let mut g = Grid::new(&cards, &[], &[], &[p.1, q.1, p2.1, q2.1], &[]);
        let a = g.route(p, 0, q, 0).unwrap();
        let b = g.route(p2, 0, q2, 0).unwrap();
        for s in Seg::all(&a) {
            for t in Seg::all(&b) {
                assert!(!s.along(&t, 1.0), "{a:?} {b:?}");
            }
        }
    }

    /// A frame border along the free space between two cards: the detour
    /// keeps its distance from it.
    #[test]
    fn detour_keeps_clear_of_frame_borders() {
        let cards = [rect(0.0, 0.0, 300.0, 600.0), rect(400.0, 0.0, 300.0, 600.0)];
        let frame = rect(-22.0, -22.0, 344.0, 644.0);
        let bands = bands(&[(frame, false)]);
        let (p, q) = ((300.0, 100.0), (300.0, 500.0));
        let mut g = Grid::new(&cards, &bands, &[], &[p.1, q.1], &[]);
        let points = g.route(p, 0, q, 2).expect("routed");
        check(&points, &cards);
        for s in Seg::all(&points) {
            for b in &bands {
                assert!(!b.holds(&s), "{s:?} in {b:?}");
            }
        }
    }

    /// Connectors that enter a card's left side, and a detour that runs up
    /// past that side: it runs up clear of their arrowheads, not right
    /// next to the card where it would cross them all at the arrowheads.
    #[test]
    fn detour_keeps_clear_of_arrowheads() {
        let target = rect(400.0, 100.0, 300.0, 300.0);
        let cards = [
            rect(450.0, 500.0, 200.0, 100.0),
            target,
            rect(500.0, -300.0, 300.0, 100.0),
        ];
        let (p, q) = ((450.0, 550.0), (500.0, -250.0));
        let heads = [140.0, 154.0, 168.0];
        let mut ys = vec![p.1, q.1];
        ys.extend(heads);
        let ends: Vec<_> = heads.iter().map(|&y| ((400.0, y), (300.0, y))).collect();
        let mut g = Grid::new(&cards, &[], &[300.0], &ys, &ends);
        for y in heads {
            for s in Seg::all(&[(300.0, 800.0), (300.0, y), (400.0, y)]) {
                g.mark(&s);
            }
        }
        let points = g.route(p, 2, q, 0).expect("routed");
        check(&points, &cards);
        for s in Seg::all(&points).filter(|s| s.vertical) {
            let crosses = heads.iter().any(|&y| s.lo < y && s.hi > y);
            assert!(
                !crosses || s.at <= target.x - HEAD_CLEAR,
                "{s:?} crosses next to the arrowheads: {points:?}"
            );
        }
    }

    /// Another connector a few pixels beside the line a detour would take:
    /// the detour takes another line rather than run right next to it.
    #[test]
    fn detour_keeps_off_lines_right_beside_a_connector() {
        let cards = [
            rect(0.0, 0.0, 300.0, 200.0),
            rect(400.0, -50.0, 300.0, 300.0),
            rect(800.0, 0.0, 300.0, 200.0),
        ];
        let (p, q) = ((300.0, 100.0), (800.0, 100.0));
        let mut g = Grid::new(&cards, &[], &[], &[p.1, q.1], &[]);
        let alone = g.route(p, 0, q, 0).expect("routed");
        let y = alone[2].1;
        let other = Seg::of((350.0, y + 3.0), (750.0, y + 3.0)).unwrap();
        let mut g = Grid::new(&cards, &[], &[], &[p.1, q.1, other.at], &[]);
        g.mark(&other);
        let points = g.route(p, 0, q, 0).expect("routed");
        check(&points, &cards);
        for s in Seg::all(&points) {
            assert!(!s.along(&other, TOUCH), "{points:?}");
        }
    }
}
