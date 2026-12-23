//! An unchanged item in a dialog over the page: what a name on the
//! overview or a module page opens when the page doesn't list its item.
//! The reader sees its docs and source without losing their place, and
//! Back, Esc or a click beside the dialog returns to the page.
//!
//! The dialog is part of the page's history entry (`…/peek/<id>`, see
//! [`crate::nav`]). A name in it opens in the dialog too, with an entry of
//! its own, or closes the dialog if the page lists the item.

use crate::code::esc;
use crate::data::{Data, changed};
use crate::{App, View, dom, nav};
use model::Item;
use web_sys::Element;

/// Whether a link to `id` on the open page, which doesn't list it, shows it
/// in the dialog. On a phone, the call view has the whole screen for it.
pub fn takes(app: &App, id: &str) -> bool {
    matches!(app.s.view, View::Overview | View::Module)
        && !crate::narrow()
        && app.d.item(id).is_some_and(|it| !changed(it))
}

/// Shows `id` in the dialog, with a history entry.
pub fn open(app: &mut App, id: &str) {
    app.s.peek = Some(id.to_string());
    render(app);
    nav::record(app);
}

/// Shows the dialog of `app.s.peek`.
pub fn render(app: &App) {
    let Some(it) = app.s.peek.as_deref().and_then(|id| app.d.item(id)) else {
        return;
    };
    crate::hide_tooltip();
    crate::open_modal(&title_html(&app.d, it), &body_html(&app.d, it));
    if let Some(b) = dom::html_by_id("modal-b") {
        b.set_scroll_top(0);
        // The arrow and Page Down keys scroll the dialog.
        let _ = b.focus();
    }
}

/// Closes the dialog without touching the history, for what shows another
/// place.
pub fn close(app: &mut App) {
    if app.s.peek.take().is_some() {
        crate::close_modal();
    }
}

fn title_html(d: &Data, it: &Item) -> String {
    let id = &it.info.id;
    let what = if d.external(id).is_some() {
        "Outside the analyzed crates"
    } else if d.touched(it) {
        "Not changed itself"
    } else {
        "Not changed"
    };
    format!(
        r#"<span class="peek-what">{what}</span><a class="btn" data-calls-focus="{0}"{1} title="Show it with its callers and callees in the call view">Calls ▸</a> <a class="btn" data-open-canvas="{0}"{2} title="Open on the canvas">Canvas ▸</a>"#,
        esc(id),
        nav::href(&nav::Route::Calls(Some(id.clone()))),
        nav::item_href(id),
    )
}

fn body_html(d: &Data, it: &Item) -> String {
    let card = crate::canvas::whole_card_html(d, d.mod_of(it), &it.info.id);
    format!(r#"<div class="peek cg-focus">{card}</div>"#)
}

/// Handles a click in the dialog. Returns whether it was consumed.
pub fn on_click(app: &mut App, el: &Element) -> bool {
    if dom::closest(el, ".peek").is_none() {
        return false;
    }
    if let Some(a) = dom::closest(el, "a.ref[data-id]") {
        let id = dom::data(&a, "id").unwrap_or_default();
        let page = dom::by_id(&format!("view-{}", app.s.view.name()));
        match page.and_then(|p| crate::item_row_in(&p, &id)) {
            Some(row) => {
                close(app);
                crate::jump_to_row(app, id, &row);
            }
            None if takes(app, &id) => open(app, &id),
            None => crate::open_item(app, &id),
        }
        return true;
    }
    if dom::closest(el, r#"[data-act="page"], [data-act="drill"]"#).is_some() {
        if let Some(id) = app.s.peek.clone() {
            app.s.module = id;
            crate::set_view(app, View::Module);
        }
        return true;
    }
    false
}
