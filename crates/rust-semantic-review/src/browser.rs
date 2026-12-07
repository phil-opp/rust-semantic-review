//! Opening the page in the browser when it is written (`--open`).

use std::io::IsTerminal;
use std::path::Path;
use std::process::{Command, Stdio};

/// Whether to open the page when neither `--open` nor `--no-open` is given:
/// only for a person at a terminal who can see a browser, not in CI, in a
/// script or over SSH.
pub fn wanted_by_default() -> bool {
    let var = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let display =
        cfg!(any(target_os = "macos", windows)) || var("DISPLAY") || var("WAYLAND_DISPLAY");
    std::io::stderr().is_terminal() && !var("CI") && !var("SSH_CONNECTION") && display
}

/// Opens the page with the system's handler for HTML files. A failure is
/// only a warning: the page is written either way.
pub fn open(page: &Path) {
    let page = std::path::absolute(page).unwrap_or_else(|_| page.to_owned());
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("xdg-open")
    };
    // The browser's own messages would clutter the terminal.
    let status = command
        .arg(&page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let program = command.get_program().to_string_lossy().into_owned();
    match status {
        Ok(s) if s.success() => eprintln!("opened {} in the browser", page.display()),
        Ok(s) => eprintln!(
            "warning: `{program}` failed ({s}); open {} in a browser",
            page.display()
        ),
        Err(e) => eprintln!(
            "warning: could not run `{program}` ({e}); open {} in a browser",
            page.display()
        ),
    }
}
