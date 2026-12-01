//! The structure view: how a change spreads over the modules, as a module
//! map (drawn in [`crate::map`]).

use crate::{App, dom};
use wasm_bindgen::JsCast;
use web_sys::Element;

pub struct Space {
    pub show_unchanged: bool,
    pub show_uses: bool,
    /// While the background is dragged: where the pointer went down, and
    /// the scroll position then.
    drag: Option<(f64, f64, i32, i32)>,
}

impl Space {
    pub fn new() -> Space {
        Space {
            show_unchanged: false,
            show_uses: false,
            drag: None,
        }
    }
}

fn render_bar(app: &App) {
    let sp = &app.s.space;
    dom::set_html(
        "space-bar",
        &format!(
            r#"<label><input type="checkbox" id="space-uses" {}> uses</label>
            <label><input type="checkbox" id="space-unchanged" {}> all items</label>
            <span style="flex:1"></span><span class="dim">hover a module to highlight its calls · click an item to open it</span>"#,
            if sp.show_uses { "checked" } else { "" },
            if sp.show_unchanged { "checked" } else { "" },
        ),
    );
}

pub fn show(app: &mut App) {
    render_bar(app);
    crate::map::render_map(app);
}

pub fn on_change(app: &mut App, el: &Element) -> bool {
    let on = el
        .dyn_ref::<web_sys::HtmlInputElement>()
        .is_some_and(|i| i.checked());
    match el.id().as_str() {
        "space-uses" => app.s.space.show_uses = on,
        "space-unchanged" => app.s.space.show_unchanged = on,
        _ => return false,
    }
    show(app);
    true
}

/// Starts panning the view by dragging its background, as on the canvas.
/// Links and buttons keep their clicks.
pub fn on_pointer_down(app: &mut App, el: &Element, ev: &web_sys::PointerEvent) -> bool {
    let Some(alt) = dom::closest(el, "#space-alt") else {
        return false;
    };
    if ev.button() != 0 || dom::closest(el, "a, button, input, select, label, .mm-more").is_some() {
        return false;
    }
    ev.prevent_default();
    app.s.space.drag = Some((
        ev.client_x() as f64,
        ev.client_y() as f64,
        alt.scroll_left(),
        alt.scroll_top(),
    ));
    dom::toggle_class(&alt, "panning", true);
    true
}

pub fn on_pointer_move(app: &mut App, ev: &web_sys::PointerEvent) {
    let (Some((sx, sy, left, top)), Some(alt)) = (app.s.space.drag, dom::by_id("space-alt")) else {
        return;
    };
    alt.set_scroll_left(left - (ev.client_x() as f64 - sx).round() as i32);
    alt.set_scroll_top(top - (ev.client_y() as f64 - sy).round() as i32);
}

pub fn on_pointer_up(app: &mut App) {
    if app.s.space.drag.take().is_some()
        && let Some(alt) = dom::by_id("space-alt")
    {
        dom::toggle_class(&alt, "panning", false);
    }
}
