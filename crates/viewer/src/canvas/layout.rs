//! Arranging cards: by calls or by module, fitting the view, and opening
//! call graphs.

use super::{
    Canvas, Pan, apply_pan,
    edges::{Rect, card_rect},
    height_of, move_cards, render, visible, width_of,
};
use crate::data::{Data, changed, within};
use crate::nav::OnCanvas;
use crate::{App, View, dom, toast};
use model::{Item, Kind, Status};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Lays out the visible cards in nested module regions: exposed items on
/// top, private items below them, submodules underneath.
pub fn arrange_by_module(app: &mut App) {
    app.s.canvas.frames = true;
    render(app);
    place_by_module(app);
}

/// [`arrange_by_module`] for cards that are rendered with module frames on
/// already.
fn place_by_module(app: &mut App) {
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let sizes: HashMap<u32, (f64, f64)> = c
        .groups
        .iter()
        .map(|g| (g.gid, (width_of(g), height_of(&d, g))))
        .collect();
    let mut by_mod: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, g) in c.groups.iter().enumerate() {
        if visible(&d, c, g)
            && let Some(it) = d.item(&g.active)
        {
            by_mod.entry(d.mod_of(it).to_string()).or_default().push(i);
        }
    }
    const COLS: usize = 2;
    const GAP: f64 = 40.0;
    // Wider between columns: connectors between the columns run there, each
    // in a lane of its own.
    const COL_GAP: f64 = 80.0;
    struct Layout<'a> {
        d: &'a Data,
        c: &'a mut Canvas,
        by_mod: &'a HashMap<String, Vec<usize>>,
        sizes: &'a HashMap<u32, (f64, f64)>,
    }
    impl Layout<'_> {
        fn has_cards(&self, m: &str) -> bool {
            self.by_mod.keys().any(|k| within(k, m))
        }
        fn row(&mut self, mut list: Vec<usize>, x: f64, cy: &mut f64, w: &mut f64) {
            let d = self.d;
            let depth = call_depths(d, self.c, &list);
            list.sort_by(|&a, &b| {
                let (ia, ib) = (
                    d.item(&self.c.groups[a].active),
                    d.item(&self.c.groups[b].active),
                );
                let (ca, cb) = (ia.is_some_and(changed), ib.is_some_and(changed));
                // Callers before (left of and above) what they call, then
                // changed items first.
                depth[&a].cmp(&depth[&b]).then(cb.cmp(&ca)).then_with(|| {
                    let na = ia.map(|i| d.display_name(i)).unwrap_or_default();
                    let nb = ib.map(|i| d.display_name(i)).unwrap_or_default();
                    na.cmp(&nb)
                })
            });
            let sizes: Vec<(usize, (f64, f64))> = list
                .iter()
                .map(|&gi| {
                    let gid = self.c.groups[gi].gid;
                    let size = self.sizes.get(&gid).copied();
                    (gi, size.unwrap_or((super::MIN_W, 200.0)))
                })
                .collect();
            // Columns as wide as their widest card.
            let mut cols = [0.0f64; COLS];
            for row in sizes.chunks(COLS) {
                for (j, &(_, (cw, _))) in row.iter().enumerate() {
                    cols[j] = cols[j].max(cw);
                }
            }
            for row in sizes.chunks(COLS) {
                let mut rh: f64 = 0.0;
                let mut cx = x + 24.0;
                for (j, &(gi, (_, ch))) in row.iter().enumerate() {
                    let g = &mut self.c.groups[gi];
                    g.x = cx;
                    g.y = *cy;
                    cx += cols[j] + COL_GAP;
                    rh = rh.max(ch);
                }
                *w = w.max(cx - x - 24.0 - COL_GAP + GAP);
                *cy += rh + GAP;
            }
        }
        fn layout(&mut self, m: &str, x: f64, y: f64) -> (f64, f64) {
            // Below the frame's name, see `frame_boxes`.
            let mut cy = y + 56.0;
            let mut w: f64 = 0.0;
            let own = self.by_mod.get(m).cloned().unwrap_or_default();
            let (private, public): (Vec<usize>, Vec<usize>) = own.into_iter().partition(|&gi| {
                self.d
                    .item(&self.c.groups[gi].active)
                    .is_some_and(|it| self.d.private_to(it, m))
            });
            self.row(public, x, &mut cy, &mut w);
            if !private.is_empty() {
                cy += 20.0;
                self.row(private, x, &mut cy, &mut w);
            }
            let mut subs: Vec<String> = self
                .d
                .mod_children_items(m)
                .iter()
                .filter(|c| c.info.kind == Kind::Mod && self.has_cards(&c.info.id))
                .map(|c| c.info.id.clone())
                .collect();
            subs.sort();
            let mut sx = x + 24.0;
            let mut max_h: f64 = 0.0;
            for s in &subs {
                let (sw, sh) = self.layout(s, sx, cy);
                sx += sw + GAP;
                max_h = max_h.max(sh);
            }
            w = w.max(sx - x);
            cy += max_h + if subs.is_empty() { 0.0 } else { GAP };
            (w + 24.0, cy - y)
        }
    }
    let roots: Vec<String> = d.roots().to_vec();
    let mut layout = Layout {
        d: &d,
        c,
        by_mod: &by_mod,
        sizes: &sizes,
    };
    let mut x = 0.0;
    for r in roots {
        if layout.has_cards(&r) {
            let (w, _) = layout.layout(&r, x, 0.0);
            x += w + 80.0;
        }
    }
    move_cards(c);
}

/// Lays the visible cards out by calls, the way call graphs open: callers
/// left of what they call, one column per call depth (see [`call_flow`]).
/// Module frames are off, since one module's cards end up in several
/// columns; each card names its module in a colored tag instead.
pub fn arrange_by_calls(app: &mut App) {
    app.s.canvas.frames = false;
    render(app);
    place_by_calls(app);
}

/// [`arrange_by_calls`] for cards that are rendered with module frames off
/// already.
fn place_by_calls(app: &mut App) {
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let list: Vec<usize> = (0..c.groups.len())
        .filter(|&i| visible(&d, c, &c.groups[i]))
        .collect();
    let sizes: Vec<(f64, f64)> = list
        .iter()
        .map(|&i| (width_of(&c.groups[i]), height_of(&d, &c.groups[i])))
        .collect();
    let depth = call_depths(&d, c, &list);
    let depths: Vec<usize> = list.iter().map(|i| depth[i]).collect();
    let local: HashMap<usize, usize> = list.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let calls: HashSet<(usize, usize)> = call_edges(&d, c, &list)
        .into_iter()
        .map(|(a, b)| (local[&a], local[&b]))
        .collect();
    for (k, (x, y)) in call_flow(&sizes, &depths, &calls).into_iter().enumerate() {
        let g = &mut c.groups[list[k]];
        g.x = x;
        g.y = y;
    }
    move_cards(c);
}

/// The calls between the cards of `list`, as pairs of their indices in
/// `c.groups`: (caller, callee).
fn call_edges(d: &Data, c: &Canvas, list: &[usize]) -> Vec<(usize, usize)> {
    list.iter()
        .flat_map(|&a| list.iter().map(move |&b| (a, b)))
        .filter(|&(a, b)| {
            a != b
                && d.item(&c.groups[a].active).is_some_and(|it| {
                    it.info
                        .calls
                        .iter()
                        .any(|call| call.to == c.groups[b].active)
                })
        })
        .collect()
}

/// Space between two cards of a column.
const FLOW_GAP: f64 = 60.0;
/// The narrowest gap between two columns, and how much wider it gets for
/// each connector that runs through it, so that each has a lane of its own.
const FLOW_COL_GAP: f64 = 120.0;
const FLOW_LANE: f64 = 16.0;
/// How far below a card's top its callees' tops are put: about where its
/// code starts, so that the connectors out of it run mostly straight.
const FLOW_DROP: f64 = 60.0;

/// The top left corners of cards of `sizes` (width, height) laid out by
/// calls (`calls` holds (caller, callee) pairs of indices): a column per
/// `depth`, left to right. Each column is ordered by where the cards it is
/// connected to sit in the columns next to it, a few times over, which
/// takes out most of the crossings. Then each card goes as high as its
/// callers, but never over the card above it.
pub(super) fn call_flow(
    sizes: &[(f64, f64)],
    depth: &[usize],
    calls: &HashSet<(usize, usize)>,
) -> Vec<(f64, f64)> {
    let n = depth.iter().max().map_or(0, |m| m + 1);
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, &k) in depth.iter().enumerate() {
        cols[k].push(i);
    }
    // The first column holds the outer functions: the one that leads to
    // the most cards goes at the top, and the column keeps that order, so
    // the call graph starts at the top left.
    let reach = |i: usize| {
        let mut seen = HashSet::from([i]);
        let mut todo = vec![i];
        while let Some(a) = todo.pop() {
            for &(x, b) in calls {
                if x == a && seen.insert(b) {
                    todo.push(b);
                }
            }
        }
        seen.len()
    };
    if let Some(roots) = cols.first_mut() {
        roots.sort_by_key(|&i| std::cmp::Reverse(reach(i)));
    }
    let mut pos: Vec<f64> = vec![0.0; sizes.len()];
    let place = |cols: &[Vec<usize>], pos: &mut [f64]| {
        for col in cols {
            for (p, &i) in col.iter().enumerate() {
                pos[i] = p as f64;
            }
        }
    };
    place(&cols, &mut pos);
    // Down the columns by callers, then back up by callees (except the
    // first column), three times.
    for sweep in 0..6 {
        let down = sweep % 2 == 0;
        let order: Vec<usize> = if down {
            (1..n).collect()
        } else {
            (1..n.saturating_sub(1)).rev().collect()
        };
        for k in order {
            let key = |i: usize| {
                let ns: Vec<f64> = (0..sizes.len())
                    .filter(|&j| {
                        if down {
                            depth[j] < k && calls.contains(&(j, i))
                        } else {
                            depth[j] > k && calls.contains(&(i, j))
                        }
                    })
                    .map(|j| pos[j])
                    .collect();
                if ns.is_empty() {
                    pos[i]
                } else {
                    ns.iter().sum::<f64>() / ns.len() as f64
                }
            };
            let mut keyed: Vec<(f64, usize)> = cols[k].iter().map(|&i| (key(i), i)).collect();
            // Stable: cards with the same key keep their order.
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            cols[k] = keyed.into_iter().map(|(_, i)| i).collect();
            place(&cols, &mut pos);
        }
    }
    let mut at = vec![(0.0, 0.0); sizes.len()];
    let mut x = 0.0;
    for (k, col) in cols.iter().enumerate() {
        let mut y: f64 = 0.0;
        for &i in col {
            let callers: Vec<f64> = (0..sizes.len())
                .filter(|&j| depth[j] < k && calls.contains(&(j, i)))
                .map(|j| at[j].1)
                .collect();
            let want = if callers.is_empty() {
                y
            } else {
                callers.iter().sum::<f64>() / callers.len() as f64 + FLOW_DROP
            };
            at[i] = (x, want.max(y));
            y = at[i].1 + sizes[i].1 + FLOW_GAP;
        }
        let width = col.iter().map(|&i| sizes[i].0).fold(0.0, f64::max);
        let through = calls
            .iter()
            .filter(|&&(a, b)| depth[a].min(depth[b]) <= k && depth[a].max(depth[b]) > k)
            .count();
        x += width + FLOW_COL_GAP.max(80.0 + FLOW_LANE * through as f64);
    }
    at
}

/// For each card of `list`, the length of the longest chain of calls that
/// leads to it from the other cards of `list`: 0 for a card none of them
/// calls. In a cycle, depths stop growing after `list.len()` rounds.
fn call_depths(d: &Data, c: &Canvas, list: &[usize]) -> HashMap<usize, usize> {
    let local: HashMap<usize, usize> = list.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let edges: Vec<(usize, usize)> = call_edges(d, c, list)
        .into_iter()
        .map(|(a, b)| (local[&a], local[&b]))
        .collect();
    list.iter()
        .copied()
        .zip(longest_paths(list.len(), &edges))
        .collect()
}

/// For each of `n` nodes, the length of the longest chain of `edges`
/// (from, to) that leads to it: 0 for a node no edge leads to. In a
/// cycle, lengths stop growing after `n` rounds.
pub(super) fn longest_paths(n: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let mut depth = vec![0; n];
    // Longest paths; at most `n` rounds, which also ends cycles.
    for _ in 0..n {
        let mut moved = false;
        for &(a, b) in edges {
            let da = depth[a];
            if depth[b] < da + 1 && da + 1 < n {
                depth[b] = da + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    depth
}

/// Zooms and pans so that all cards are in view, in the next frame, when
/// they are laid out.
pub fn fit_view() {
    super::draw_soon(true);
}

/// Zooms and pans so that all cards are in view, see [`fit_view`].
pub(super) fn fit_now(app: &mut App) {
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let rects: Vec<Rect> = c
        .groups
        .iter()
        .filter(|g| visible(&d, c, g))
        .filter_map(card_rect)
        .collect();
    if rects.is_empty() {
        return;
    }
    let x1 = rects.iter().map(|r| r.x).fold(f64::MAX, f64::min) - 60.0;
    let y1 =
        rects.iter().map(|r| r.y).fold(f64::MAX, f64::min) - if c.frames { 110.0 } else { 60.0 };
    let x2 = rects.iter().map(|r| r.x + r.w).fold(f64::MIN, f64::max) + 60.0;
    let y2 = rects.iter().map(|r| r.y + r.h).fold(f64::MIN, f64::max) + 60.0;
    let Some(vp) = dom::by_id("viewport") else {
        return;
    };
    let r = vp.get_bounding_client_rect();
    let k = (r.width() / (x2 - x1))
        .min(r.height() / (y2 - y1))
        .clamp(0.25, 1.0);
    c.pan = Pan {
        k,
        x: -x1 * k + ((r.width() - (x2 - x1) * k) / 2.0).max(0.0),
        y: -y1 * k,
    };
    apply_pan(c);
}

/// Opens a module's changed items, and the unchanged items in it that
/// their changed lines call.
pub fn show_module_graph(app: &mut App, m: &str) {
    let d = app.d.clone();
    let own: Vec<&Item> = d
        .changes_in(m, false)
        .into_iter()
        .filter(|it| it.info.kind != Kind::Impl)
        .collect();
    if own.is_empty() {
        // Keep the user's cards.
        toast(&format!("No changed items directly in {}", d.mod_label(m)));
        return;
    }
    let mut ids: Vec<String> = own.iter().map(|it| it.info.id.clone()).collect();
    // Changed neighbours are among `own` already. Unchanged ones are added
    // only where a changed line calls them: callers are unchanged, so their
    // calls are too, and so are calls in unchanged parts of a changed body.
    for it in &own {
        for n in called_on_changed_lines(it) {
            if let Some(ni) = d.item(&n)
                && d.mod_of(ni) == m
                && ni.info.kind != Kind::Impl
                && !ids.contains(&n)
            {
                ids.push(n);
            }
        }
    }
    let c = &mut app.s.canvas;
    // All of the graph is in `m`, so the privacy view, if on, shows it
    // from there.
    if c.scope.is_some() {
        c.scope = Some(m.to_string());
    }
    c.groups.clear();
    c.links.clear();
    for id in &ids {
        c.add_group(id, 0.0, 0.0);
    }
    let shows = OnCanvas::ModuleGraph(m.to_string());
    app.s.canvas_focus = Some(shows.clone());
    app.s.canvas_graph = Some(shows);
    app.s.canvas_at = None;
    // Showing the canvas renders the cards, to be measured and moved.
    app.s.canvas.frames = true;
    crate::set_view(app, View::Canvas);
    place_by_module(app);
    fit_view();
}

/// Opens every chain from the public API down to a changed internal item:
/// the public items, the items in between and the item itself, arranged
/// by calls.
pub fn show_impact(app: &mut App, id: &str) {
    let d = app.d.clone();
    let Some(it) = d.item(id) else {
        return;
    };
    let mut ids: Vec<String> = Vec::new();
    for path in crate::impact::impact(&d, id).paths {
        for p in path {
            if !ids.contains(&p) {
                ids.push(p);
            }
        }
    }
    if ids.is_empty() {
        toast(&format!("No public item reaches {}", d.display_name(it)));
        return;
    }
    show_items_from(app, &ids, d.mod_of(it), OnCanvas::Impact(id.to_string()));
}

/// Opens `ids` on the canvas, arranged by calls. If the privacy view is
/// on, it looks from a module that sees all of them (the first one's if
/// there is one).
pub fn show_items(app: &mut App, ids: &[String]) {
    let d = app.d.clone();
    let Some(first) = ids.first().and_then(|i| d.item(i)) else {
        return;
    };
    show_items_from(app, ids, d.mod_of(first), OnCanvas::Items(ids.to_vec()));
}

/// `shows` is what the history entry names.
fn show_items_from(app: &mut App, ids: &[String], first: &str, shows: OnCanvas) {
    let d = app.d.clone();
    let mut scopes: Vec<String> = ids
        .iter()
        .filter_map(|i| d.item(i))
        .map(|i| d.mod_of(i).to_string())
        .collect();
    scopes.insert(0, first.to_string());
    let scope = scopes
        .iter()
        .find(|s| ids.iter().all(|i| d.visible_from(i, s)))
        .cloned();
    let c = &mut app.s.canvas;
    // If the privacy view is on, it looks from a module that sees all
    // of them, or goes off if there is none.
    if c.scope.is_some() {
        if scope.is_none() {
            toast("Privacy view off: no module sees all of these items");
        }
        c.scope = scope;
    }
    c.groups.clear();
    c.links.clear();
    for id in ids {
        c.add_group(id, 0.0, 0.0);
    }
    app.s.canvas_focus = Some(shows.clone());
    app.s.canvas_graph = Some(shows);
    app.s.canvas_at = None;
    // Showing the canvas renders the cards, to be measured and moved.
    app.s.canvas.frames = false;
    crate::set_view(app, View::Canvas);
    place_by_calls(app);
    fit_view();
}

/// The items that `it` calls on added or changed lines of its source.
fn called_on_changed_lines(it: &Item) -> BTreeSet<String> {
    if it.status == Status::Removed {
        // Calls are only known for the head version.
        return BTreeSet::new();
    }
    let calls: BTreeSet<&str> = it.info.calls.iter().map(|c| c.to.as_str()).collect();
    let mut line = it.info.line;
    let mut lines = BTreeSet::new();
    for l in &it.source {
        match l.0 {
            '-' => continue,
            '+' => {
                lines.insert(line);
            }
            _ => {}
        }
        line += 1;
    }
    it.info
        .source_refs
        .iter()
        .filter(|(pos, _)| {
            pos.split_once(':')
                .and_then(|(l, _)| l.parse::<usize>().ok())
                .is_some_and(|l| lines.contains(&l))
        })
        .filter_map(|(_, r)| r.id.as_deref())
        .filter(|id| calls.contains(id))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(sizes: &[(f64, f64)], depth: &[usize], calls: &[(usize, usize)]) -> Vec<(f64, f64)> {
        call_flow(sizes, depth, &calls.iter().copied().collect())
    }

    #[test]
    fn callers_go_left_of_their_callees_and_callees_level_with_callers() {
        // 0 calls 1 and 2; 3 calls 2.
        let at = flow(
            &[
                (400.0, 300.0),
                (300.0, 100.0),
                (300.0, 100.0),
                (400.0, 100.0),
            ],
            &[0, 1, 1, 0],
            &[(0, 1), (0, 2), (3, 2)],
        );
        assert_eq!(at[0], (0.0, 0.0));
        assert_eq!(at[3], (0.0, 300.0 + FLOW_GAP));
        // The second column starts right of the widest card of the first.
        assert!(at[1].0 > 400.0 && at[1].0 == at[2].0);
        // Just below the top of its caller.
        assert_eq!(at[1].1, FLOW_DROP);
        // Between its callers, but below the card above it.
        assert_eq!(at[2].1, (0.0 + at[3].1) / 2.0 + FLOW_DROP);
        assert!(at[2].1 >= at[1].1 + 100.0 + FLOW_GAP);
    }

    #[test]
    fn a_column_is_ordered_to_take_out_crossings() {
        // 0 calls 3, 1 calls 2: in the order given they would cross.
        let at = flow(&[(100.0, 100.0); 4], &[0, 0, 1, 1], &[(0, 3), (1, 2)]);
        assert!(at[3].1 < at[2].1);
    }

    #[test]
    fn the_outer_function_goes_at_the_top_left() {
        // 0 calls 2; 1 calls 3, which calls 4. 1 leads to more cards, so it
        // goes first, although 0 comes first and its callee would sit
        // level with 3 either way.
        let at = flow(
            &[(100.0, 100.0); 5],
            &[0, 0, 1, 1, 2],
            &[(0, 2), (1, 3), (3, 4)],
        );
        assert_eq!(at[1], (0.0, 0.0));
        assert!(at[0].1 > at[1].1);
        assert!(at[3].1 < at[2].1);
    }

    #[test]
    fn depths_are_the_longest_chains_and_stop_in_cycles() {
        // 0 calls 1 and 2, 1 calls 2; 3 and 4 call each other.
        let depth = longest_paths(5, &[(0, 1), (0, 2), (1, 2), (3, 4), (4, 3)]);
        assert_eq!(&depth[..3], &[0, 1, 2]);
        assert!(depth[3] < 5 && depth[4] < 5);
    }

    #[test]
    fn gaps_widen_with_the_connectors_through_them() {
        let one = flow(&[(100.0, 100.0); 2], &[0, 1], &[(0, 1)]);
        assert_eq!(one[1].0, 100.0 + FLOW_COL_GAP);
        // Twelve calls from the first column into the second.
        let sizes = [(100.0, 100.0); 24];
        let depth: Vec<usize> = (0..24).map(|i| i / 12).collect();
        let calls: Vec<(usize, usize)> = (0..12).map(|i| (i, i + 12)).collect();
        let many = flow(&sizes, &depth, &calls);
        assert_eq!(many[12].0, 100.0 + 80.0 + 12.0 * FLOW_LANE);
    }
}
