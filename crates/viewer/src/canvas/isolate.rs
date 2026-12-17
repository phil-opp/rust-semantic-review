//! Isolating a card: the canvas shows only the card and the cards it is
//! connected to, moved closer together, until the reader turns it off
//! again, which puts every card back where it was.
//!
//! What the reader changes while a card is isolated is kept, except for
//! where the shown cards are: those places are only for the isolated
//! view. Cards opened meanwhile stay open and move along with the
//! isolated card.

use super::edges::{Rect, calls_via, card_rect};
use super::layout::fit_view;
use super::{Canvas, Group, Pan, apply_pan, place, render, visible};
use crate::data::Data;
use crate::{App, dom, toast};
use std::collections::BTreeSet;

/// Gaps between the shown cards wider than this, across and down, are
/// narrowed to it. Wide enough across for connectors to run side by side
/// between columns of cards.
const GAPS: (f64, f64) = (120.0, 60.0);
/// The same with module frames drawn, which take room around the cards
/// and above them for their labels.
const FRAMED_GAPS: (f64, f64) = (160.0, 110.0);

#[derive(Clone)]
pub struct Isolate {
    /// The card isolated.
    pub focus: u32,
    /// The cards hidden while it is isolated.
    hidden: BTreeSet<u32>,
    /// Where the shown cards were before, to put them back.
    home: Vec<(u32, f64, f64)>,
    /// Their sizes then, as last rendered (see `reflow`).
    sizes: Vec<(u32, (f64, f64))>,
    /// The view before.
    pan: Pan,
}

impl Isolate {
    pub(super) fn hides(&self, gid: u32) -> bool {
        self.hidden.contains(&gid)
    }

    /// Card `focus` isolated, with no card hidden, for tests.
    #[cfg(test)]
    pub(super) fn for_test(focus: u32) -> Isolate {
        Isolate {
            focus,
            hidden: BTreeSet::new(),
            home: Vec::new(),
            sizes: Vec::new(),
            pan: Pan {
                x: 0.0,
                y: 0.0,
                k: 1.0,
            },
        }
    }

    /// Whether `other` isolates the same card with the same cards hidden.
    pub(super) fn same(&self, other: &Isolate) -> bool {
        self.focus == other.focus && self.hidden == other.hidden
    }
}

/// The cards that a connector joins to card `focus`, as the canvas draws
/// them now: calls either way, also through items without a card, uses,
/// members and where a card was opened from.
fn connected(d: &Data, c: &Canvas, focus: u32) -> BTreeSet<u32> {
    let vis: Vec<&Group> = c.groups.iter().filter(|g| visible(d, c, g)).collect();
    let Some(f) = vis.iter().copied().find(|g| g.gid == focus) else {
        return BTreeSet::new();
    };
    // Whether `a` calls or uses `b`, or `b` is a member of `a`.
    let joins = |a: &Group, b: &Group| {
        d.item(&a.active).is_some_and(|ia| {
            ia.info.calls.iter().any(|x| x.to == b.active)
                || ia.info.uses.iter().any(|u| u.to == b.active)
        }) || d.item(&b.active).and_then(|ib| ib.info.parent.as_deref()) == Some(a.active.as_str())
    };
    let mut out: BTreeSet<u32> = vis
        .iter()
        .filter(|g| g.gid != focus && (joins(f, g) || joins(g, f)))
        .map(|g| g.gid)
        .collect();
    let mut pair = |a: u32, b: u32| {
        if a == focus && b != focus {
            out.insert(b);
        } else if b == focus && a != focus {
            out.insert(a);
        }
    };
    for (a, b, _) in calls_via(d, &vis) {
        pair(a.gid, b.gid);
    }
    for (from, to) in &c.links {
        let (Some(a), Some(b)) = (c.group_of(from), c.group_of(to)) else {
            continue;
        };
        let (ga, gb) = (&c.groups[a], &c.groups[b]);
        if visible(d, c, ga) && visible(d, c, gb) {
            pair(ga.gid, gb.gid);
        }
    }
    out
}

/// New starts for spans (start, length) along one axis: every gap between
/// them wider than `max_gap` is narrowed to it, and the span `anchor`
/// stays where it is. Spans keep their order, and spans that didn't
/// overlap still don't.
fn squeeze(spans: &[(f64, f64)], max_gap: f64, anchor: usize) -> Vec<f64> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by(|&a, &b| spans[a].0.total_cmp(&spans[b].0));
    let mut out = vec![0.0; spans.len()];
    let mut end = f64::NEG_INFINITY;
    let mut cut = 0.0;
    for i in order {
        let (start, len) = spans[i];
        if end.is_finite() && start > end + max_gap {
            cut += start - end - max_gap;
        }
        out[i] = start - cut;
        end = end.max(start + len);
    }
    let shift = spans.get(anchor).map_or(0.0, |s| s.0 - out[anchor]);
    out.iter().map(|s| s + shift).collect()
}

/// New places for cards `rects` close together: the gaps between them
/// narrowed to at most `gaps` across and down, with card `anchor` where
/// it is. A card left of (or above) another one stays left of (or above)
/// it.
fn compact(rects: &[Rect], anchor: usize, gaps: (f64, f64)) -> Vec<(f64, f64)> {
    let xs: Vec<(f64, f64)> = rects.iter().map(|r| (r.x, r.w)).collect();
    let ys: Vec<(f64, f64)> = rects.iter().map(|r| (r.y, r.h)).collect();
    squeeze(&xs, gaps.0, anchor)
        .into_iter()
        .zip(squeeze(&ys, gaps.1, anchor))
        .collect()
}

/// Isolates card `gid`, or turns isolating it off if it is isolated.
/// Isolating another card while one is isolated starts from all cards.
pub fn toggle(app: &mut App, gid: u32) {
    match &app.s.canvas.isolate {
        Some(i) if i.focus == gid => {
            end(app);
            toast("Showing all cards again");
            return;
        }
        Some(_) => end(app),
        None => {}
    }
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let Some(fi) = c.by_gid(gid) else { return };
    let mut shown = connected(&d, c, gid);
    shown.insert(gid);
    let hidden: BTreeSet<u32> = c
        .groups
        .iter()
        .filter(|g| visible(&d, c, g) && !shown.contains(&g.gid))
        .map(|g| g.gid)
        .collect();
    let name = d.display_name_of(&c.groups[fi].active);
    if hidden.is_empty() {
        toast(&format!("Every card is connected to {name}"));
        return;
    }
    // Measured while all of them are rendered.
    let cards: Vec<(u32, Rect)> = c
        .groups
        .iter()
        .filter(|g| shown.contains(&g.gid))
        .filter_map(|g| Some((g.gid, card_rect(g)?)))
        .collect();
    let Some(anchor) = cards.iter().position(|(g, _)| *g == gid) else {
        return;
    };
    let rects: Vec<Rect> = cards.iter().map(|(_, r)| *r).collect();
    let gaps = if c.frames { FRAMED_GAPS } else { GAPS };
    let home = c
        .groups
        .iter()
        .filter(|g| shown.contains(&g.gid))
        .map(|g| (g.gid, g.x, g.y))
        .collect();
    for ((g, _), (x, y)) in cards.iter().zip(compact(&rects, anchor, gaps)) {
        if let Some(gi) = c.by_gid(*g) {
            c.groups[gi].x = x;
            c.groups[gi].y = y;
        }
    }
    let sizes = shown
        .iter()
        .filter_map(|g| Some((*g, *c.sizes.get(g)?)))
        .collect();
    let n = hidden.len();
    c.isolate = Some(Isolate {
        focus: gid,
        hidden,
        home,
        sizes,
        pan: c.pan,
    });
    render(app);
    if !in_view(&app.s.canvas) {
        fit_view();
    }
    toast(&format!(
        "Isolated {name}: {n} card{} hidden",
        if n > 1 { "s" } else { "" }
    ));
}

/// Whether every shown card is in the viewport.
fn in_view(c: &Canvas) -> bool {
    let Some(vp) = dom::by_id("viewport") else {
        return true;
    };
    let r = vp.get_bounding_client_rect();
    let k = c.pan.k;
    c.groups
        .iter()
        .filter(|g| !c.isolate.as_ref().is_some_and(|i| i.hides(g.gid)))
        .filter_map(card_rect)
        .all(|b| {
            let (x, y) = (b.x * k + c.pan.x, b.y * k + c.pan.y);
            x >= 0.0 && y >= 0.0 && x + b.w * k <= r.width() && y + b.h * k <= r.height()
        })
}

/// Ends isolating: the hidden cards show again, and the cards that were
/// shown go back to where they were, as does the view. Cards opened while
/// isolated move by as much as the isolated card, to a free spot.
pub fn end(app: &mut App) {
    let d = app.d.clone();
    let c = &mut app.s.canvas;
    let Some(iso) = c.isolate.take() else { return };
    let moved = c
        .by_gid(iso.focus)
        .and_then(|fi| {
            let (_, x, y) = iso.home.iter().find(|h| h.0 == iso.focus)?;
            Some((x - c.groups[fi].x, y - c.groups[fi].y))
        })
        .unwrap_or((0.0, 0.0));
    let mut opened = Vec::new();
    for g in &mut c.groups {
        if let Some((_, x, y)) = iso.home.iter().find(|h| h.0 == g.gid) {
            g.x = *x;
            g.y = *y;
        } else if !iso.hides(g.gid) {
            g.x += moved.0;
            g.y += moved.1;
            opened.push(g.gid);
        }
    }
    // A card that changed size while isolated may now reach into a card
    // it was apart from: given its size from before, it pushes such cards
    // along once rendered, as if it changed size now (see `reflow`).
    c.sizes.extend(iso.sizes.iter().copied());
    c.pan = iso.pan;
    render(app);
    if opened.is_empty() {
        return;
    }
    // Placed once every card is rendered, with its real size.
    let c = &mut app.s.canvas;
    for gid in opened {
        if let Some(gi) = c.by_gid(gid) {
            place(&d, c, gi);
        }
    }
    apply_pan(c);
    render(app);
}

/// Before opening `ids`: ends isolating if any of them has a hidden card.
/// Isolating never hides a card the reader asks for.
pub(super) fn reveal(app: &mut App, ids: &[String]) {
    let c = &app.s.canvas;
    let Some(iso) = &c.isolate else { return };
    let Some(id) = ids
        .iter()
        .find(|id| c.group_of(id).is_some_and(|gi| iso.hides(c.groups[gi].gid)))
    else {
        return;
    };
    let name = app.d.display_name_of(id);
    end(app);
    toast(&format!("Showing all cards again: {name} was hidden"));
}

/// The toolbar's note while a card is isolated, with a button that ends it.
pub(super) fn bar_html(d: &Data, c: &Canvas) -> String {
    let Some(iso) = &c.isolate else {
        return String::new();
    };
    let Some(fi) = c.by_gid(iso.focus) else {
        return String::new();
    };
    let n = iso
        .hidden
        .iter()
        .filter(|g| c.by_gid(**g).is_some())
        .count();
    format!(
        r#"<span class="chip isolating" title="Only this card and the cards connected to it are shown">Isolated: <span class="iso-name">{}</span> · {n} card{} hidden</span><button id="cv-show-all" title="Show all cards again, each where it was">Show all</button>"#,
        crate::code::esc(&d.display_name_of(&c.groups[fi].active)),
        if n > 1 { "s" } else { "" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn connected_cards_are_those_a_connector_joins() {
        use model::{Call, Item, Output, Use, UseCtx};
        let item = |id: &str| {
            let mut it = Item::default();
            it.info.id = id.to_string();
            it
        };
        let mut a = item("c::a");
        a.info.calls.insert(Call { to: "c::b".into() });
        let mut user = item("c::user");
        user.info.uses.insert(Use {
            to: "c::a".into(),
            ctx: UseCtx::Body,
        });
        let mut member = item("c::a::m");
        member.info.parent = Some("c::a".into());
        let mut far = item("c::far");
        far.info.calls.insert(Call { to: "c::b".into() });
        let items = [a, item("c::b"), user, member, far, item("c::opened")];
        let d = Data::new(Output {
            meta: Default::default(),
            crates: vec!["c".into()],
            items: items
                .into_iter()
                .map(|it| (it.info.id.clone(), it))
                .collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        let mut c = Canvas::new(None);
        for id in ["c::a", "c::b", "c::user", "c::a::m", "c::far", "c::opened"] {
            c.add_group(id, 0.0, 0.0);
        }
        c.add_link("c::opened", "c::a");
        let gid = |id: &str| c.groups[c.group_of(id).unwrap()].gid;
        let names = |set: BTreeSet<u32>| -> Vec<String> {
            let mut v: Vec<String> = c
                .groups
                .iter()
                .filter(|g| set.contains(&g.gid))
                .map(|g| g.active.clone())
                .collect();
            v.sort();
            v
        };
        // Its callee, its user, its member and the card opened from it,
        // but not a card that only calls its callee.
        assert_eq!(
            names(connected(&d, &c, gid("c::a"))),
            ["c::a::m", "c::b", "c::opened", "c::user"]
        );
        assert_eq!(names(connected(&d, &c, gid("c::b"))), ["c::a", "c::far"]);
    }

    #[test]
    fn wide_gaps_narrow_and_the_anchor_stays() {
        // Two cards 1000 apart and one overlapping the first.
        let spans = [(0.0, 500.0), (1500.0, 500.0), (400.0, 500.0)];
        assert_eq!(squeeze(&spans, 120.0, 0), [0.0, 1020.0, 400.0]);
        // Anchored on the right card, the others come to it.
        assert_eq!(squeeze(&spans, 120.0, 1), [480.0, 1500.0, 880.0]);
        // Narrow gaps stay as they are.
        assert_eq!(
            squeeze(&[(0.0, 100.0), (150.0, 100.0)], 120.0, 0),
            [0.0, 150.0]
        );
    }

    #[test]
    fn compacted_cards_keep_their_order_and_dont_overlap() {
        let rects = [
            rect(0.0, 0.0, 600.0, 300.0),
            rect(2000.0, 900.0, 600.0, 200.0),
            rect(1000.0, 2400.0, 580.0, 400.0),
            rect(-1800.0, 500.0, 600.0, 300.0),
        ];
        let at = compact(&rects, 0, GAPS);
        assert_eq!(at[0], (0.0, 0.0));
        let moved: Vec<Rect> = rects
            .iter()
            .zip(&at)
            .map(|(r, &(x, y))| rect(x, y, r.w, r.h))
            .collect();
        for i in 0..rects.len() {
            for j in 0..rects.len() {
                if i == j {
                    continue;
                }
                let (a, b, p, q) = (rects[i], rects[j], moved[i], moved[j]);
                if a.x < b.x {
                    assert!(p.x < q.x, "{i} stays left of {j}");
                }
                if a.y < b.y {
                    assert!(p.y < q.y, "{i} stays above {j}");
                }
                let apart = |r: Rect, s: Rect| {
                    r.x + r.w <= s.x || s.x + s.w <= r.x || r.y + r.h <= s.y || s.y + s.h <= r.y
                };
                assert!(apart(p, q), "{i} and {j} don't overlap");
            }
        }
        // Closer together than before.
        let span = |rs: &[Rect]| {
            rs.iter().map(|r| r.x + r.w).fold(f64::MIN, f64::max)
                - rs.iter().map(|r| r.x).fold(f64::MAX, f64::min)
        };
        assert!(span(&moved) < span(&rects));
    }
}
