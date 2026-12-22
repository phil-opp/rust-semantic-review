//! How to zoom and move around the canvas, in a closed disclosure at the
//! foot of its sidebar. A mouse and a touch screen each get their own list;
//! the stylesheet shows the one that fits the device.

use crate::dom;

/// The disclosure, open if `open`, with ⌘ for Ctrl on a Mac.
pub fn html(open: bool) -> String {
    html_for(is_mac(), open)
}

fn html_for(mac: bool, open: bool) -> String {
    let ctrl = if mac { "⌘" } else { "Ctrl" };
    let mouse = [
        r#"Scroll: move up and down, <span class="nw"><kbd>Shift</kbd>+scroll</span>: sideways"#,
        &format!(r#"<span class="nw"><kbd>{ctrl}</kbd>+scroll</span> or a touchpad pinch: zoom"#),
        "Drag the background (or with the middle button anywhere): move the view",
        "Drag a card's header: move the card, onto another header: merge them into tabs",
        "Double-click a card: zoom to it, the background: zoom in there",
        "Drag a card's right edge: resize it",
        &format!(
            r#"<span class="nw"><kbd>{ctrl}</kbd>+<kbd>Z</kbd></span>: undo, <kbd>?</kbd>: all keyboard shortcuts"#
        ),
    ];
    let touch = [
        "Drag with one finger: move the view",
        "Pinch with two fingers: zoom",
        "Hold a card's header, then drag: move the card",
        "Double-tap a card: zoom to it, the background: zoom in there",
        "Drag a card's right edge: resize it",
    ];
    format!(
        r#"<details class="side-legend side-nav"{}><summary>Zoom and move around</summary>{}{}</details>"#,
        if open { " open" } else { "" },
        lines("nav-mouse", &mouse),
        lines("nav-touch", &touch),
    )
}

fn lines(class: &str, lines: &[&str]) -> String {
    lines
        .iter()
        .map(|l| format!(r#"<div class="{class}">{l}</div>"#))
        .collect()
}

/// Whether the browser runs on macOS (or on an iPad, which says it does,
/// and where ⌘ is the key on a hardware keyboard too).
fn is_mac() -> bool {
    dom::window()
        .navigator()
        .user_agent()
        .is_ok_and(|ua| ua.contains("Mac"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_gets_the_command_key() {
        let mac = html_for(true, false);
        assert!(mac.contains(r#"<span class="nw"><kbd>⌘</kbd>+scroll</span>"#));
        assert!(mac.contains("<kbd>⌘</kbd>+<kbd>Z</kbd>"));
        assert!(!mac.contains("Ctrl"));
        assert!(html_for(false, false).contains("<kbd>Ctrl</kbd>+scroll"));
    }

    #[test]
    fn stays_open_when_drawn_again() {
        assert!(
            html_for(false, true).starts_with(r#"<details class="side-legend side-nav" open>"#)
        );
        assert!(html_for(false, false).starts_with(r#"<details class="side-legend side-nav">"#));
    }
}
