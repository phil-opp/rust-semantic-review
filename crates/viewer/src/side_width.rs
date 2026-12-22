//! The sidebar's width, set by dragging its right edge and remembered in
//! the browser.

use crate::dom;
use std::cell::Cell;
use wasm_bindgen::JsCast;
use web_sys::{Event, PointerEvent};

// Next to the tool's other settings, under its old name.
const KEY: &str = "rust-pr-explorer.sidebar-width";
const MIN: f64 = 180.0;
const DEFAULT: f64 = 260.0;

thread_local! {
    /// While a drag is on: the pointer's x and the width when it started.
    static DRAG: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
}

fn storage() -> Option<web_sys::Storage> {
    dom::window().local_storage().ok().flatten()
}

/// The widest the sidebar may be: half the window, so that the view keeps
/// room.
fn max() -> f64 {
    let w = dom::window()
        .inner_width()
        .ok()
        .and_then(|w| w.as_f64())
        .unwrap_or(1200.0);
    (w / 2.0).max(MIN)
}

fn set(width: f64) {
    let width = width.clamp(MIN, max()).round();
    if let Some(root) = dom::document()
        .document_element()
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = root.style().set_property("--side-w", &format!("{width}px"));
    }
}

fn width() -> f64 {
    dom::by_id("sidebar").map_or(DEFAULT, |s| s.get_bounding_client_rect().width())
}

/// Applies the remembered width and lets the handle change it.
pub fn install() {
    if let Some(w) = storage()
        .and_then(|s| s.get_item(KEY).ok().flatten())
        .and_then(|w| w.parse().ok())
    {
        set(w);
    }
    let Some(handle) = dom::by_id("side-resize") else {
        return;
    };
    let target: web_sys::EventTarget = handle.clone().into();
    let h = handle.clone();
    dom::listen_with(&target, "pointerdown", false, false, move |ev| {
        let Ok(pev) = ev.dyn_into::<PointerEvent>() else {
            return;
        };
        if pev.button() != 0 {
            return;
        }
        pev.prevent_default();
        let _ = h.set_pointer_capture(pev.pointer_id());
        DRAG.with(|d| d.set(Some((f64::from(pev.client_x()), width()))));
        dom::toggle_class(&h, "on", true);
    });
    dom::listen(&target, "pointermove", |ev| {
        let Ok(pev) = ev.dyn_into::<PointerEvent>() else {
            return;
        };
        if let Some((x, w)) = DRAG.with(Cell::get) {
            set(w + f64::from(pev.client_x()) - x);
        }
    });
    let h = handle.clone();
    let end = move |_: Event| {
        if DRAG.with(|d| d.take()).is_none() {
            return;
        }
        dom::toggle_class(&h, "on", false);
        if let Some(s) = storage() {
            let _ = s.set_item(KEY, &width().round().to_string());
        }
        // The canvas draws its edges for the view's width.
        if let Ok(ev) = Event::new("resize") {
            let _ = dom::window().dispatch_event(&ev);
        }
    };
    let end2 = end.clone();
    dom::listen(&target, "pointerup", end);
    dom::listen(&target, "pointercancel", end2);
    // A double click goes back to the default width.
    dom::listen(&target, "dblclick", |_| {
        set(DEFAULT);
        if let Some(s) = storage() {
            let _ = s.remove_item(KEY);
        }
        if let Ok(ev) = Event::new("resize") {
            let _ = dom::window().dispatch_event(&ev);
        }
    });
}
