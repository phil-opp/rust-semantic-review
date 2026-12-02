//! The "?" next to a section's heading, whose explanation would otherwise
//! be read again on every page. The explanation shows in a popover while
//! the mouse is over the "?" or the keyboard focus is on it. A tap or a
//! click keeps it open until a tap or click elsewhere or Esc, so that it
//! also works on a touch screen, which has no hover.

use crate::code::esc;
use crate::dom;
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent};

thread_local! {
    /// The "?" whose explanation shows, and whether a tap or click keeps it
    /// open.
    static SHOWN: RefCell<Option<(Element, bool)>> = const { RefCell::new(None) };
}

/// The "?" for a section heading, with `text` as its explanation. Screen
/// readers read the explanation as the button's name.
pub fn html(text: &str) -> String {
    format!(
        r#"<button type="button" class="help" data-help="{0}" aria-label="{0}">?</button>"#,
        esc(text)
    )
}

pub fn install() {
    let doc: web_sys::EventTarget = dom::document().into();
    // Hover is for the mouse only: a tap fires `pointerover` too, before its
    // click, which then toggles the explanation.
    dom::listen(&doc, "pointerover", |ev| {
        if let Some(b) = mouse_on_help(&ev) {
            show(&b, false);
        }
    });
    dom::listen(&doc, "pointerout", |ev| {
        if mouse_on_help(&ev).is_some() {
            hide_unpinned();
        }
    });
    // Only a focus from the keyboard: a click focuses the button too.
    dom::listen(&doc, "focusin", |ev| {
        if let Some(b) = dom::target_element(&ev)
            .filter(|el| el.class_list().contains("help"))
            .filter(|el| el.matches(":focus-visible").unwrap_or(false))
        {
            show(&b, false);
        }
    });
    dom::listen(&doc, "focusout", |ev| {
        if dom::target_element(&ev).is_some_and(|el| el.class_list().contains("help")) {
            hide_unpinned();
        }
    });
    // In the capture phase, so that a click on the "?" does nothing else
    // (such as toggling a section it is the heading of).
    dom::listen_with(&doc, "click", true, false, |ev| {
        let Some(el) = dom::target_element(&ev) else {
            return;
        };
        if let Some(b) = dom::closest(&el, ".help[data-help]") {
            ev.prevent_default();
            ev.stop_propagation();
            let pinned = SHOWN.with_borrow(|s| s.as_ref().is_some_and(|(e, p)| *p && *e == b));
            if pinned {
                hide();
            } else {
                show(&b, true);
            }
        } else if dom::closest(&el, "#help-tip").is_none() {
            hide();
        }
    });
    dom::listen(&doc, "keydown", |ev| {
        if ev
            .dyn_ref::<web_sys::KeyboardEvent>()
            .is_some_and(|k| k.key() == "Escape")
        {
            hide();
        }
    });
    // Any scrolling container, so in the capture phase: the explanation
    // stays next to its "?".
    dom::listen_with(&doc, "scroll", true, true, |_| place());
    dom::listen(&dom::window().into(), "resize", |_| place());
}

/// The "?" a mouse pointer event happened on.
fn mouse_on_help(ev: &web_sys::Event) -> Option<Element> {
    let pev = ev.dyn_ref::<PointerEvent>()?;
    if pev.pointer_type() != "mouse" {
        return None;
    }
    dom::closest(&dom::target_element(ev)?, ".help[data-help]")
}

fn tip() -> Option<Element> {
    if let Some(t) = dom::by_id("help-tip") {
        return Some(t);
    }
    let doc = dom::document();
    let t = doc.create_element("div").ok()?;
    t.set_id("help-tip");
    // Screen readers already read the text as the button's name.
    let _ = t.set_attribute("aria-hidden", "true");
    doc.body()?.append_child(&t).ok()?;
    Some(t)
}

fn show(b: &Element, pin: bool) {
    let Some(t) = tip() else {
        return;
    };
    // A hover or focus doesn't unpin the explanation a tap opened.
    let pinned = SHOWN.with_borrow(|s| s.as_ref().is_some_and(|(e, p)| *p && e == b));
    if let Some((old, _)) = SHOWN.take() {
        let _ = old.set_attribute("aria-expanded", "false");
    }
    t.set_text_content(dom::data(b, "help").as_deref());
    let _ = b.set_attribute("aria-expanded", "true");
    SHOWN.set(Some((b.clone(), pin || pinned)));
    dom::toggle_class(&t, "open", true);
    place();
}

fn hide() {
    if let Some((b, _)) = SHOWN.take() {
        let _ = b.set_attribute("aria-expanded", "false");
    }
    if let Some(t) = dom::by_id("help-tip") {
        dom::toggle_class(&t, "open", false);
    }
}

fn hide_unpinned() {
    if SHOWN.with_borrow(|s| s.as_ref().is_some_and(|(_, pinned)| !pinned)) {
        hide();
    }
}

/// Puts the explanation below its "?", or above it where there is no room
/// below, inside the window. Hides it once the page re-rendered its "?".
fn place() {
    let Some(b) = SHOWN.with_borrow(|s| s.as_ref().map(|(b, _)| b.clone())) else {
        return;
    };
    if !b.is_connected() {
        hide();
        return;
    }
    let Some(t) = dom::by_id("help-tip") else {
        return;
    };
    let win = dom::window();
    let size = |v: Result<wasm_bindgen::JsValue, _>| v.ok().and_then(|v| v.as_f64());
    let (vw, vh) = (
        size(win.inner_width()).unwrap_or(1000.0),
        size(win.inner_height()).unwrap_or(800.0),
    );
    let r = b.get_bounding_client_rect();
    let (w, h) = dom::offset_size(&t);
    let left = (r.left() - 8.0).min(vw - w - 8.0).max(8.0);
    let below = r.bottom() + 6.0;
    let top = if below + h > vh - 8.0 && r.top() - h - 6.0 >= 8.0 {
        r.top() - h - 6.0
    } else {
        below
    };
    dom::set_style(&t, "left", &format!("{left}px"));
    dom::set_style(&t, "top", &format!("{top}px"));
}
