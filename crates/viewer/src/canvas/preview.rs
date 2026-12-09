//! A small sketch of a call graph as the canvas lays it out, for the
//! overview: a box per function, colored by its change, and a line per
//! call. Drawn from the same layout as "Arrange by calls", with card sizes
//! estimated rather than measured, since the cards aren't rendered.

use super::layout::{call_flow, longest_paths};
use super::{MAX_W, MIN_W};
use crate::code::esc;
use crate::data::Data;
use model::Status;
use std::collections::{HashMap, HashSet};

/// The largest size of the sketch, in pixels.
const MAX_PX_W: f64 = 360.0;
const MAX_PX_H: f64 = 280.0;
/// The largest scale: a small graph isn't drawn larger than this.
const MAX_SCALE: f64 = 0.1;
/// How far below a card's top its outgoing and incoming connectors are
/// drawn: about where its code starts and where its name is.
const OUT_Y: f64 = 110.0;
const IN_Y: f64 = 40.0;

/// About the size a card of `id` gets on the canvas: as wide as its widest
/// signature line, and as tall as its source, up to where a card's source
/// stops growing.
fn card_size(d: &Data, id: &str) -> (f64, f64) {
    let Some(it) = d.item(id) else {
        return (MIN_W, 300.0);
    };
    let widest = it.info.sig.lines().map(str::len).max().unwrap_or(0) as f64;
    let w = (widest * 8.0 + 80.0).clamp(MIN_W, MAX_W);
    let h = 260.0 + 14.0 * it.source.len().min(20) as f64;
    (w, h)
}

/// The sketch of the functions `ids` of graph `i`, as a link that opens
/// them on the canvas. `via` holds calls (caller, callee) through unchanged
/// items; they are drawn dashed, as on the canvas, and don't change the
/// layout. Empty for fewer than two functions.
pub fn html(d: &Data, i: usize, ids: &[String], via: &[(&str, &str)]) -> String {
    let mut seen = HashSet::new();
    let ids: Vec<String> = ids.iter().filter(|id| seen.insert(*id)).cloned().collect();
    if ids.len() < 2 {
        return String::new();
    }
    let index: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(k, id)| (id.as_str(), k))
        .collect();
    let calls: Vec<(usize, usize)> = ids
        .iter()
        .enumerate()
        .flat_map(|(a, id)| {
            let mut to: Vec<usize> = d
                .item(id)
                .map(|it| {
                    it.info
                        .calls
                        .iter()
                        .filter_map(|c| index.get(c.to.as_str()).copied())
                        .filter(|&b| b != a)
                        .collect()
                })
                .unwrap_or_default();
            to.sort_unstable();
            to.dedup();
            to.into_iter().map(move |b| (a, b))
        })
        .collect();
    let sizes: Vec<(f64, f64)> = ids.iter().map(|id| card_size(d, id)).collect();
    let depth = longest_paths(ids.len(), &calls);
    let set: HashSet<(usize, usize)> = calls.iter().copied().collect();
    let at = call_flow(&sizes, &depth, &set);
    let w = at
        .iter()
        .zip(&sizes)
        .map(|(p, s)| p.0 + s.0)
        .fold(0.0, f64::max);
    let h = at
        .iter()
        .zip(&sizes)
        .map(|(p, s)| p.1 + s.1)
        .fold(0.0, f64::max);
    let k = (MAX_PX_W / w).min(MAX_PX_H / h).min(MAX_SCALE);
    let line = |a: usize, b: usize, class: &str| {
        let (x1, y1) = (at[a].0 + sizes[a].0, at[a].1 + OUT_Y);
        let (x2, y2) = (at[b].0, at[b].1 + IN_Y);
        let d = if x2 > x1 {
            // Across the gap, turning in a lane just left of the callee.
            let lane = x2 - 50.0;
            format!("M{x1:.0} {y1:.0}H{lane:.0}V{y2:.0}H{x2:.0}")
        } else {
            format!("M{x1:.0} {y1:.0}L{x2:.0} {y2:.0}")
        };
        format!(r#"<path class="{class}" d="{d}"/>"#)
    };
    let mut lines: String = calls.iter().map(|&(a, b)| line(a, b, "sk-call")).collect();
    for (a, b) in via {
        if let (Some(&a), Some(&b)) = (index.get(a), index.get(b))
            && a != b
            && !set.contains(&(a, b))
        {
            lines.push_str(&line(a, b, "sk-call sk-via"));
        }
    }
    let boxes: String = ids
        .iter()
        .enumerate()
        .map(|(n, id)| {
            let st = match d.item(id).map(|it| it.status) {
                Some(Status::Added) => "added",
                Some(Status::Removed) => "removed",
                Some(Status::Changed) => "changed",
                _ => "unchanged",
            };
            let ((x, y), (cw, ch)) = (at[n], sizes[n]);
            format!(
                r#"<g class="sk-card sk-{st}" data-id="{}"><title>{}</title><rect x="{x:.0}" y="{y:.0}" width="{cw:.0}" height="{ch:.0}" rx="24"/><rect class="sk-head" x="{x:.0}" y="{y:.0}" width="{cw:.0}" height="70" rx="24"/></g>"#,
                esc(id),
                esc(&d.display_name_of(id)),
            )
        })
        .collect();
    format!(
        r#"<a class="cg-sketch" data-cgraph="{i}"{} title="Open the graph's functions on the canvas"><svg width="{:.0}" height="{:.0}" viewBox="0 0 {w:.0} {h:.0}" aria-hidden="true">{lines}{boxes}</svg></a>"#,
        crate::nav::href(&crate::nav::Route::Canvas(Some(
            crate::nav::OnCanvas::Items(ids.clone())
        ))),
        w * k,
        h * k,
    )
}
