//! Showing only what one commit of the PR changed, like GitHub's view of a
//! single commit: a menu in the header picks the commit, and every page
//! then lists only the items and files it touched. Buttons beside the
//! menu, and the `[` and `]` keys, step to the previous and next entry.
//!
//! Which items a commit touched comes from the analysis (see
//! `Commit::items`). The items are still shown with their whole change,
//! from the PR's base to its head: the page holds no other versions.

use crate::code::esc;
use crate::data::Data;
use model::Commit;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

struct Filter {
    /// Index in `Meta::commits`.
    index: usize,
    items: HashSet<String>,
    files: HashSet<String>,
    /// `Data::touched` under the filter, once computed.
    touched: Option<HashMap<String, bool>>,
}

thread_local! {
    static FILTER: RefCell<Option<Filter>> = const { RefCell::new(None) };
}

/// Whether an item passes the filter (always without one).
pub fn item_in(id: &str) -> bool {
    FILTER.with(|f| f.borrow().as_ref().is_none_or(|f| f.items.contains(id)))
}

/// Whether a changed file passes the filter (always without one).
pub fn file_in(path: &str) -> bool {
    FILTER.with(|f| f.borrow().as_ref().is_none_or(|f| f.files.contains(path)))
}

/// `Data::touched` under the active filter, if there is one.
pub fn touched(id: &str) -> Option<bool> {
    FILTER.with(|f| {
        let f = f.borrow();
        let f = f.as_ref()?;
        Some(f.touched.as_ref()?.get(id).copied().unwrap_or(false))
    })
}

/// The selected entry of the menu, if any: a commit, or (past the last
/// commit) the changed items no commit was found for.
fn selected() -> Option<usize> {
    FILTER.with(|f| f.borrow().as_ref().map(|f| f.index))
}

/// The selected commit, if any.
pub fn current(d: &Data) -> Option<&Commit> {
    d.out.meta.commits.get(selected()?)
}

/// Changed items that no commit's lines account for, such as those whose
/// only change is a public path that a `pub use` elsewhere gave or took.
fn untraced(d: &Data) -> Vec<String> {
    let traced: HashSet<&str> = d
        .out
        .meta
        .commits
        .iter()
        .flat_map(|c| c.items.iter().map(String::as_str))
        .collect();
    d.out
        .items
        .values()
        .filter(|it| it.info.kind != model::Kind::Mod && it.status != model::Status::Unchanged)
        .filter(|it| !traced.contains(it.info.id.as_str()))
        .map(|it| it.info.id.clone())
        .collect()
}

/// Shows only what menu entry `index` stands for, or everything with
/// `None`.
pub fn set(d: &Data, index: Option<usize>) {
    let commits = &d.out.meta.commits;
    let (items, files): (HashSet<String>, HashSet<String>) = match index {
        Some(i) if i < commits.len() => (
            commits[i].items.iter().cloned().collect(),
            commits[i].files.iter().cloned().collect(),
        ),
        Some(i) if i == commits.len() && !commits.is_empty() => {
            (untraced(d).into_iter().collect(), HashSet::new())
        }
        _ => {
            FILTER.with(|f| *f.borrow_mut() = None);
            return;
        }
    };
    FILTER.with(|f| {
        *f.borrow_mut() = Some(Filter {
            index: index.unwrap_or_default(),
            items,
            files,
            touched: None,
        })
    });
    // With the filter in place, `changed` only counts the commit's items.
    let touched = d.compute_all_touched();
    FILTER.with(|f| {
        if let Some(f) = f.borrow_mut().as_mut() {
            f.touched = Some(touched);
        }
    });
}

/// The number of entries in the menu besides "All": the commits, and the
/// untraced changes if there are any. 0 if the menu isn't shown.
fn entries(d: &Data) -> usize {
    let commits = d.out.meta.commits.len();
    let untraced = !untraced(d).is_empty();
    if commits == 0 || (commits == 1 && !untraced) {
        0
    } else {
        commits + usize::from(untraced)
    }
}

/// The entry one step from the selected one, if there is one there. From
/// "All", the next entry is the first and the previous one the last.
pub fn neighbor(selected: Option<usize>, entries: usize, forward: bool) -> Option<usize> {
    match (selected, forward) {
        _ if entries == 0 => None,
        (None, true) => Some(0),
        (None, false) => Some(entries - 1),
        (Some(i), true) => Some(i + 1).filter(|&n| n < entries),
        (Some(i), false) => i.checked_sub(1),
    }
}

/// The entry one step from the selected one: see [`neighbor`].
pub fn step(d: &Data, forward: bool) -> Option<usize> {
    neighbor(selected(), entries(d), forward)
}

/// Shows only what menu entry `index` stands for (see [`set`]), and
/// updates the menu and its buttons to match.
pub fn select(d: &Data, index: Option<usize>) {
    set(d, index);
    if let Some(s) = crate::dom::by_id("commit-filter")
        .and_then(|e| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlSelectElement>(e).ok())
    {
        s.set_value(&index.map(|i| i.to_string()).unwrap_or_default());
    }
    crate::dom::set_html("commit-steps", &steps_html(d));
}

/// The previous and next buttons beside the menu, while an entry is
/// selected. At either end, the button that leads nowhere is disabled.
fn steps_html(d: &Data) -> String {
    let Some(i) = selected() else {
        return String::new();
    };
    let n = entries(d);
    let button = |forward: bool, label: &str, arrow: &str| {
        let title = match (forward, neighbor(Some(i), n, forward)) {
            (_, None) => format!(
                "This is the {} entry",
                if forward { "last" } else { "first" }
            ),
            (true, Some(_)) => "Next commit (])".to_string(),
            (false, Some(_)) => "Previous commit ([)".to_string(),
        };
        format!(
            r#"<button class="commit-step" data-commit-step="{}" title="{title}" aria-label="{label}"{}>{arrow}</button>"#,
            if forward { "next" } else { "prev" },
            if neighbor(Some(i), n, forward).is_none() {
                " disabled"
            } else {
                ""
            },
        )
    };
    format!(
        "{}{}",
        button(false, "Previous commit", "‹"),
        button(true, "Next commit", "›")
    )
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// "3 items, 1 file".
fn counts(c: &Commit) -> String {
    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (c.items.len(), c.files.len()) {
        (0, 0) => "nothing on this page".to_string(),
        (i, f) => format!("{}, {}", plural(i, "item"), plural(f, "file")),
    }
}

/// The commit menu for the header; empty without commits.
pub fn menu_html(d: &Data) -> String {
    let list = &d.out.meta.commits;
    if list.is_empty() {
        return String::new();
    }
    let options: String = list
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut title: String = c.title.chars().take(70).collect();
            if title.len() < c.title.len() {
                title.push('…');
            }
            format!(
                r#"<option value="{i}">{} {}{} ({})</option>"#,
                short(&c.sha),
                esc(&title),
                if c.merge { " [merge]" } else { "" },
                counts(c)
            )
        })
        .collect();
    let untraced = untraced(d).len();
    if list.len() == 1 && untraced == 0 {
        // The one commit is the whole change: nothing to pick.
        return String::new();
    }
    let options = if untraced == 0 {
        options
    } else {
        format!(
            r#"{options}<option value="{}">Changes no commit was found for ({untraced} item{})</option>"#,
            list.len(),
            if untraced == 1 { "" } else { "s" }
        )
    };
    format!(
        r#"<label class="commit-pick" title="Show only what one commit changed"><span class="dim">Commits</span> <select id="commit-filter"><option value="">{}</option>{options}</select></label><span id="commit-steps" class="commit-steps">{}</span>"#,
        if list.len() == 1 {
            "All changes".to_string()
        } else {
            format!("All {} commits", list.len())
        },
        steps_html(d)
    )
}

/// The note at the top of each page while a commit is selected.
pub fn banner_html(d: &Data) -> String {
    if selected().is_none() {
        return String::new();
    }
    let Some(c) = current(d) else {
        let n = untraced(d).len();
        return format!(
            r#"<div class="commit-banner"><div><b>Changes no commit was found for</b></div><div class="dim">{n} changed item{} whose changed lines no commit accounts for, such as items whose only change is a public path that a <code>pub use</code> elsewhere added or removed.</div><button class="mini" data-commit-clear>Show all commits</button></div>"#,
            if n == 1 { "" } else { "s" }
        );
    };
    let what = if c.merge {
        "This is a merge commit; its changes are not traced, so nothing is listed.".to_string()
    } else {
        format!(
            "Showing only what this commit changed: {}. Items show their whole change in the PR, not only this commit's part.",
            counts(c)
        )
    };
    format!(
        r#"<div class="commit-banner"><div><b>Commit <code>{}</code></b> {} <span class="dim">· {} of {} · {} · {}</span></div><div class="dim">{what}</div><button class="mini" data-commit-clear>Show all commits</button></div>"#,
        short(&c.sha),
        esc(&c.title),
        selected().unwrap_or_default() + 1,
        d.out.meta.commits.len(),
        esc(&c.author),
        esc(c.date.get(..10).unwrap_or(&c.date)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Item, Kind, Output, Status};

    fn item(id: &str, kind: Kind, status: Status, module: &str, parent: Option<&str>) -> Item {
        let mut it = Item::default();
        it.info.id = id.to_string();
        it.info.kind = kind;
        it.info.module = module.to_string();
        it.info.parent = parent.map(str::to_string);
        it.status = status;
        it
    }

    #[test]
    fn a_commit_shows_only_its_items() {
        let items = vec![
            item("c", Kind::Mod, Status::Changed, "c", None),
            {
                let mut t = item("c::T", Kind::Struct, Status::Unchanged, "c", None);
                t.info.children = vec!["c::T::m".to_string()];
                t
            },
            item("c::T::m", Kind::Method, Status::Changed, "c", Some("c::T")),
            item("c::f", Kind::Fn, Status::Changed, "c", None),
        ];
        let mut out = Output {
            meta: Default::default(),
            crates: vec!["c".to_string()],
            items: items
                .into_iter()
                .map(|it| (it.info.id.clone(), it))
                .collect(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        };
        out.meta.commits = vec![Commit {
            sha: "0123456789abcdef".to_string(),
            title: "Change m".to_string(),
            items: vec!["c::T::m".to_string()],
            files: vec!["src/lib.rs".to_string()],
            ..Default::default()
        }];
        let d = Data::new(out);
        let get = |id: &str| d.item(id).unwrap();
        assert!(crate::data::changed(get("c::f")));
        set(&d, Some(0));
        assert!(!crate::data::changed(get("c::f")));
        assert!(crate::data::changed(get("c::T::m")));
        assert!(d.touched(get("c::T")) && !d.touched(get("c::f")));
        assert!(file_in("src/lib.rs") && !file_in("README.md"));
        assert!(banner_html(&d).contains("1 item, 1 file"));
        assert!(banner_html(&d).contains("· 1 of 1 ·"));
        assert!(menu_html(&d).contains("0123456 Change m"));
        // `c::f` is in no commit.
        assert!(menu_html(&d).contains("Changes no commit was found for (1 item)"));
        // The first entry: no previous one.
        assert_eq!((step(&d, false), step(&d, true)), (None, Some(1)));
        assert!(menu_html(&d).contains(r#"data-commit-step="prev" title="This is the first entry" aria-label="Previous commit" disabled"#));
        set(&d, Some(1));
        assert!(crate::data::changed(get("c::f")) && !crate::data::changed(get("c::T::m")));
        assert_eq!((step(&d, false), step(&d, true)), (Some(0), None));
        assert!(steps_html(&d).contains(r#"title="Previous commit ([)""#));
        set(&d, None);
        assert!(crate::data::changed(get("c::f")) && file_in("README.md"));
        assert!(banner_html(&d).is_empty());
        assert!(steps_html(&d).is_empty());
        assert_eq!((step(&d, false), step(&d, true)), (Some(1), Some(0)));
        // One commit that holds every change: nothing to pick.
        let mut out = d.out.clone();
        out.meta.commits[0].items.push("c::f".to_string());
        let d = Data::new(out);
        assert_eq!(menu_html(&d), "");
        assert_eq!(step(&d, true), None);
    }

    #[test]
    fn neighbors() {
        assert_eq!(neighbor(None, 0, true), None);
        assert_eq!(neighbor(None, 3, true), Some(0));
        assert_eq!(neighbor(None, 3, false), Some(2));
        assert_eq!(neighbor(Some(0), 3, false), None);
        assert_eq!(neighbor(Some(1), 3, false), Some(0));
        assert_eq!(neighbor(Some(1), 3, true), Some(2));
        assert_eq!(neighbor(Some(2), 3, true), None);
    }
}
