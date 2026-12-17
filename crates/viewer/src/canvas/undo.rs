//! Undo for the canvas: every click, key press or drag that changes which
//! cards are open, their tabs, their places, the connectors, the scope,
//! the isolated card, the module frames or hiding reviewed cards can be taken back, with the
//! Undo button or Ctrl+Z.

use super::{Canvas, Expansion, Group, Isolate, Pan, apply_pan, render};
use crate::{App, dom, toast};
use std::collections::BTreeSet;

/// At most this many changes can be undone.
const LIMIT: usize = 50;

#[derive(Clone)]
pub struct Snapshot {
    groups: Vec<Group>,
    links: Vec<(String, String)>,
    scope: Option<String>,
    /// The card isolated: undoing isolating it shows all cards again.
    isolate: Option<Isolate>,
    /// Whether module frames were drawn: laying the cards out by module
    /// turns them on, and undoing that turns them off again.
    frames: bool,
    /// Whether reviewed cards were hidden, and which of them were shown
    /// anyway.
    hide_reviewed: bool,
    kept: BTreeSet<String>,
    /// What the "calls", "callers" and "used by" buttons had opened, so
    /// that they show as pressed again after an undo.
    expansions: Vec<Expansion>,
}

impl Snapshot {
    fn of(c: &Canvas) -> Snapshot {
        Snapshot {
            groups: c.groups.clone(),
            links: c.links.clone(),
            scope: c.scope.clone(),
            isolate: c.isolate.clone(),
            frames: c.frames,
            hide_reviewed: c.hide_reviewed,
            kept: c.kept.clone(),
            expansions: c.expansions.clone(),
        }
    }

    /// Whether `c` shows the same layout: the same cards with the same
    /// tabs in the same places and widths, connectors, scope and frames.
    /// What a card shows inside (an open source view, unfolded lines)
    /// doesn't count.
    fn same_layout(&self, c: &Canvas) -> bool {
        self.links == c.links
            && self.scope == c.scope
            && match (&self.isolate, &c.isolate) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
            && self.frames == c.frames
            && self.hide_reviewed == c.hide_reviewed
            && self.kept == c.kept
            && self.groups.len() == c.groups.len()
            && self.groups.iter().zip(&c.groups).all(|(a, b)| {
                a.gid == b.gid
                    && a.tabs == b.tabs
                    && a.active == b.active
                    && a.x == b.x
                    && a.y == b.y
                    && a.w == b.w
            })
    }
}

/// Remembers the layout before an event that may change it.
pub fn before_change(app: &mut App) {
    let c = &mut app.s.canvas;
    c.before = Some(Snapshot::of(c));
}

/// After the event: if it changed the layout, the layout before it can
/// be restored with [`undo`].
pub fn after_change(app: &mut App) {
    crate::nav::remember_canvas(app);
    let c = &mut app.s.canvas;
    let Some(before) = c.before.take() else {
        return;
    };
    if before.same_layout(c) {
        return;
    }
    c.history.push(before);
    if c.history.len() > LIMIT {
        c.history.remove(0);
    }
    update_button(c);
}

/// Restores the layout before the last change.
pub fn undo(app: &mut App) {
    let c = &mut app.s.canvas;
    c.before = None;
    let Some(s) = c.history.pop() else {
        toast("Nothing to undo");
        return;
    };
    c.groups = s.groups;
    c.links = s.links;
    c.scope = s.scope;
    c.isolate = s.isolate;
    c.frames = s.frames;
    c.hide_reviewed = s.hide_reviewed;
    c.kept = s.kept;
    c.expansions = s.expansions;
    // The restored places already fit the restored sizes: no card should
    // move because another one changed size.
    c.sizes.clear();
    render(app);
    toast("Undone");
}

fn update_button(c: &Canvas) {
    if let Some(b) = dom::by_id("cv-undo") {
        if c.history.is_empty() {
            let _ = b.set_attribute("disabled", "");
        } else {
            let _ = b.remove_attribute("disabled");
        }
    }
}

/// The cards of a history entry of the canvas, with the view's position,
/// so that Back and Forward show them as the reader left them.
#[derive(Clone)]
pub struct Saved {
    layout: Snapshot,
    frames: bool,
    pan: Pan,
}

pub fn save(c: &Canvas) -> Saved {
    Saved {
        layout: Snapshot::of(c),
        frames: c.frames,
        pan: c.pan,
    }
}

/// Shows saved cards again. Not an undo step of its own: the event that
/// restores them is one, like any other (see `before_change`).
pub fn restore(app: &mut App, s: &Saved) {
    let c = &mut app.s.canvas;
    c.groups = s.layout.groups.clone();
    c.links = s.layout.links.clone();
    c.scope = s.layout.scope.clone();
    c.isolate = s.layout.isolate.clone();
    c.frames = s.frames;
    c.hide_reviewed = s.layout.hide_reviewed;
    c.kept = s.layout.kept.clone();
    c.expansions = s.layout.expansions.clone();
    c.pan = s.pan;
    apply_pan(c);
}
