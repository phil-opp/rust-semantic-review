//! Phase timings on stderr, when `RUST_SEMANTIC_REVIEW_TIMING` is set.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static START: OnceLock<Option<Instant>> = OnceLock::new();
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// Prints the time since the start and since the previous mark.
pub fn mark(label: &str) {
    let start = *START
        .get_or_init(|| std::env::var_os("RUST_SEMANTIC_REVIEW_TIMING").map(|_| Instant::now()));
    let Some(start) = start else {
        return;
    };
    let now = Instant::now();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let since = now.duration_since(last.unwrap_or(start)).as_secs_f64();
    *last = Some(now);
    eprintln!(
        "[timing] {:8.2} s  +{since:7.2} s  {label}",
        now.duration_since(start).as_secs_f64()
    );
}
