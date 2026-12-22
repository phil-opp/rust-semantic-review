//! The page of a series of patches (`rust-semantic-review patch` with
//! several files): a menu in the header chooses between the whole series
//! and what one patch changes on top of the ones before it. Buttons beside
//! the menu, and the `[` and `]` keys, step to the previous and next patch.
//!
//! Unlike a commit of the commit menu (see `commit_filter`), each patch is
//! a comparison of its own, so an item shows only that patch's change. The
//! choice is in the page's address (`?patch=2`): choosing loads the page
//! again with that comparison, which the browser's Back undoes, and a link
//! to the page keeps it.

use crate::code::esc;
use crate::commit_filter::neighbor;
use crate::data::Data;
use crate::dom;
use model::Series;
use wasm_bindgen::JsCast;

fn series(d: &Data) -> Option<&Series> {
    d.out.meta.series.as_ref()
}

/// Whether the page has a series of patches, whose menu takes the place
/// of the commit menu.
pub fn has(d: &Data) -> bool {
    series(d).is_some()
}

/// The patch one step from the shown one, if there is one there. From the
/// whole series, the next one is the first and the previous one the last.
pub fn step(d: &Data, forward: bool) -> Option<usize> {
    let s = series(d)?;
    neighbor(s.current, s.patches.len(), forward)
}

/// Loads the page again to show patch `index` (`None` for the whole
/// series), in the same view.
pub fn open(d: &Data, index: Option<usize>) {
    // Back may show this page as it was left: the menu then has to name
    // what the page shows.
    if let Some(menu) =
        dom::by_id("patch-pick").and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok())
    {
        menu.set_value(&value(series(d).and_then(|s| s.current)));
    }
    let location = dom::window().location();
    let _ = location.set_href(&address(&location.href().unwrap_or_default(), index));
}

/// The address of the page with patch `index`, from its current one: in the
/// same view, and on the same module's page, but not at the same item,
/// which the patch may not change.
fn address(href: &str, index: Option<usize>) -> String {
    let (rest, hash) = href.split_once('#').unwrap_or((href, ""));
    let (page, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut query: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("patch="))
        .map(str::to_string)
        .collect();
    query.extend(index.map(|i| format!("patch={}", i + 1)));
    let query = match query.join("&") {
        q if q.is_empty() => q,
        q => format!("?{q}"),
    };
    let mut route = hash.split('/').skip(1);
    let view = route.next().unwrap_or("overview");
    let module = match route.next() {
        Some(m) if view == "module" => format!("/{m}"),
        _ => String::new(),
    };
    format!("{page}{query}#/{view}{module}")
}

fn value(index: Option<usize>) -> String {
    index.map(|i| i.to_string()).unwrap_or_default()
}

/// The menu for the header; empty without a series.
pub fn menu_html(d: &Data) -> String {
    let Some(s) = series(d) else {
        return String::new();
    };
    let n = s.patches.len();
    let option = |index: Option<usize>, label: &str| {
        format!(
            r#"<option value="{}"{}>{}</option>"#,
            value(index),
            if s.current == index { " selected" } else { "" },
            esc(label)
        )
    };
    let options: String = s
        .patches
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut title: String = p.title.chars().take(70).collect();
            if title.len() < p.title.len() {
                title.push('…');
            }
            option(Some(i), &format!("{}/{n} {title}", i + 1))
        })
        .collect();
    let steps = if s.current.is_some() {
        [(false, "Previous patch", "‹"), (true, "Next patch", "›")]
            .map(|(forward, label, arrow)| {
                let end = step(d, forward).is_none();
                format!(
                    r#"<button class="commit-step" data-patch-step="{}" title="{}" aria-label="{label}"{}>{arrow}</button>"#,
                    if forward { "next" } else { "prev" },
                    match (end, forward) {
                        (true, true) => "This is the last patch".to_string(),
                        (true, false) => "This is the first patch".to_string(),
                        (false, _) => format!("{label} ({})", if forward { ']' } else { '[' }),
                    },
                    if end { " disabled" } else { "" },
                )
            })
            .concat()
    } else {
        String::new()
    };
    format!(
        r#"<label class="commit-pick" title="Show the whole series, or only what one patch changes on top of the ones before it"><span class="dim">Patches</span> <select id="patch-pick">{}{options}</select></label><span class="commit-steps">{steps}</span>"#,
        option(None, &format!("All {n} patches")),
    )
}

/// The note at the top of each page while one patch is shown. The
/// overview's heading has the patch's title already.
pub fn banner_html(d: &Data, overview: bool) -> String {
    let Some((s, i)) = series(d).and_then(|s| Some((s, s.current?))) else {
        return String::new();
    };
    let Some(p) = s.patches.get(i) else {
        return String::new();
    };
    let mut about = Vec::new();
    if p.file != p.title {
        about.push(esc(&p.file));
    }
    if !p.author.is_empty() {
        about.push(esc(&p.author));
    }
    format!(
        r#"<div class="commit-banner"><div><b>Patch {} of {}</b>{} <span class="dim">{}</span></div><div class="dim">{}</div><button class="mini" data-patch-clear>Show all patches</button></div>"#,
        i + 1,
        s.patches.len(),
        if overview {
            String::new()
        } else {
            format!(" {}", esc(&p.title))
        },
        about.join(" · "),
        if i == 0 {
            "Showing only what this patch changes."
        } else {
            "Showing only what this patch changes on top of the ones before it."
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Output, Patch};

    fn data(current: Option<usize>) -> Data {
        let patch = |file: &str, title: &str| Patch {
            file: file.to_string(),
            title: title.to_string(),
            ..Default::default()
        };
        Data::new(Output {
            meta: model::Meta {
                series: Some(Series {
                    current,
                    patches: vec![patch("0001-a.patch", "Add <a>"), patch("b.diff", "b.diff")],
                }),
                ..Default::default()
            },
            crates: vec!["c".to_string()],
            items: Default::default(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    #[test]
    fn the_menu_steps_through_the_patches() {
        let all = data(None);
        let menu = menu_html(&all);
        assert!(menu.contains(r#"<option value="" selected>All 2 patches</option>"#));
        assert!(menu.contains(r#"<option value="0">1/2 Add &lt;a&gt;</option>"#));
        assert!(!menu.contains("data-patch-step"));
        assert_eq!((step(&all, false), step(&all, true)), (Some(1), Some(0)));
        assert_eq!(banner_html(&all, false), "");

        let last = data(Some(1));
        let menu = menu_html(&last);
        assert!(menu.contains(r#"<option value="1" selected>2/2 b.diff</option>"#));
        assert!(
            menu.contains(r#"title="This is the last patch" aria-label="Next patch" disabled"#)
        );
        assert_eq!((step(&last, false), step(&last, true)), (Some(0), None));
        assert!(banner_html(&last, false).contains("Patch 2 of 2</b> b.diff"));
        assert!(!banner_html(&last, true).contains("b.diff"));
    }

    #[test]
    fn the_address_has_the_patch() {
        let page = "file:///tmp/r.html";
        assert_eq!(address(page, Some(1)), format!("{page}?patch=2#/overview"));
        assert_eq!(
            address(&format!("{page}?patch=2#/canvas/c%3A%3Af"), Some(0)),
            format!("{page}?patch=1#/canvas")
        );
        assert_eq!(
            address(
                "https://x.org/r?sig=1&patch=2#/module/c%3A%3Am/item/c%3A%3Am%3A%3Af",
                None
            ),
            "https://x.org/r?sig=1#/module/c%3A%3Am"
        );
    }
}
