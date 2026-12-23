//! Files the Rust analysis doesn't cover: `Cargo.toml` changes, Python
//! definitions, YAML keys, CSS selectors, Markdown sections, and plain line
//! diffs for the
//! rest. For analyzed Rust files, the code that belongs to no item: tests,
//! macro calls and `extern` blocks as parts, and the remaining lines.

use crate::code::{
    Links, Seg, code_html, esc, has_marks, mark_changed_lines, markdown_diff_segs,
    markdown_file_html, marked_html, sig_diff_html,
};
use crate::css;
use crate::data::Data;
use crate::esc_name;
use crate::js;
use crate::toml;
use crate::yaml;
use crate::yaml_summary;
use model::{
    ChangedFile, DepKind, Kind, LockChange, ManifestChange, ManifestKeyChange, PartChange,
    SourceLine, Status,
};
use std::collections::{BTreeMap, BTreeSet};

/// Changes up to this many lines are shown directly, larger ones folded.
const SMALL: u32 = 12;

fn badge(status: Status) -> &'static str {
    match status {
        Status::Added => r#"<span class="st st-added badge">New</span>"#,
        Status::Removed => r#"<span class="st st-removed badge">Removed</span>"#,
        _ => "",
    }
}

fn stats(added: u32, removed: u32) -> String {
    format!(r#"<span class="d-add">+{added}</span> <span class="d-del">−{removed}</span>"#)
}

/// Hunks of a line diff. Rust, Python, JavaScript, YAML and CSS get
/// syntax colors; nothing
/// is linked.
pub fn hunks_html(d: &Data, lines: &[SourceLine], lang: &str) -> String {
    diff_html(d, lines, lang, &Diff::default())
}

/// What a file's diff adds to [`hunks_html`].
#[derive(Default)]
pub struct Diff<'a> {
    /// The file it is a diff of: its lines can be commented on (see
    /// `line_notes`).
    pub path: Option<&'a str>,
    /// The review controls of hunks: the hunk of the file that starts at
    /// the `N`th `@` line of the diff, by its key (`lines:N`), else the
    /// hunk of a box.
    pub hunk: Option<&'a dyn Fn(usize) -> Option<String>>,
    /// No "⋯ line N" before the first line: a box's diff, whose summary
    /// says where it starts.
    pub no_first_skip: bool,
    /// The unchanged lines between hunks that the page holds: a gap with
    /// all its lines here expands in place. Else, with a pull request, it
    /// links to the file on GitHub.
    pub gaps: &'a [model::Gap],
}

/// What stands for the unchanged lines before hunk `k`, which starts at
/// `at` (base and head line) after the hunk that ends before head line
/// `next`: the lines themselves, folded, if the page holds them; else a link
/// to them on GitHub, or only `shown`, the number of the hunk's first line.
fn gap_html(
    d: &Data,
    lang: &str,
    opts: &Diff,
    k: usize,
    (old_at, new_at): (usize, usize),
    shown: usize,
    next: usize,
) -> String {
    let len = new_at.saturating_sub(next);
    let gap = opts
        .gaps
        .iter()
        .find(|g| g.line as usize == next && g.lines.len() == len);
    if let Some(g) = gap.filter(|_| len > 0) {
        let old_first = old_at.saturating_sub(len);
        let (mut yaml_st, mut js_st, mut css_st, mut toml_st) = (
            yaml::State::default(),
            js::State::default(),
            css::State::default(),
            toml::State::default(),
        );
        let rows: String = g
            .lines
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let code = match lang {
                    "rust" | "python" => code_html(d, text, Links::None),
                    "yaml" => yaml::line_html(&mut yaml_st, text),
                    "javascript" => js::line_html(&mut js_st, text),
                    "css" => css::line_html(&mut css_st, text),
                    "toml" => toml::line_html(&mut toml_st, text),
                    _ => esc(text),
                };
                format!(
                    r#"<span class="ln " data-t="" data-no="{}">{}{}</span>"#,
                    next + i,
                    crate::code::gutter(Some(old_first + i), Some(next + i), ' '),
                    if code.is_empty() {
                        " ".to_string()
                    } else {
                        code
                    }
                )
            })
            .collect();
        let arrow = if k == 0 { "↑" } else { "↕" };
        return format!(
            r#"<span class="ln skip unfold" data-unfold="{k}" title="Show these lines">{arrow} {len} unchanged line{}</span><span class="fold" hidden>{rows}</span>"#,
            if len == 1 { "" } else { "s" }
        );
    }
    match (&d.out.meta.pr, opts.path) {
        (Some(pr), Some(path)) if len > 0 && d.out.meta.stage.is_none() => {
            let url = crate::post::blob_url(pr, path, "RIGHT", Some((next, new_at - 1)));
            format!(
                r#"<a class="ln skip gap-link" href="{}" target="_blank" rel="noopener" title="Show these lines on GitHub">⋯ {len} unchanged lines · line {new_at} ↗</a>"#,
                esc(&url)
            )
        }
        // Nothing left out before a hunk at the top of the file.
        _ if len == 0 && k == 0 => String::new(),
        _ => format!(r#"<span class="ln skip">⋯ line {shown}</span>"#),
    }
}

/// [`hunks_html`] with the review controls and line comments of a file's
/// diff.
pub fn diff_html(d: &Data, lines: &[SourceLine], lang: &str, opts: &Diff) -> String {
    let unit = opts.path.map(crate::review::file_unit);
    let lnotes = unit
        .as_deref()
        .map(|u| crate::line_notes::ForUnit::of(d, u));
    let mut new_line = 0usize;
    let mut old_line = 0usize;
    let mut max_line = 0usize;
    // YAML block scalars span lines; each side keeps its own state.
    let (mut old_yaml, mut new_yaml) = (yaml::State::default(), yaml::State::default());
    // So do JavaScript comments and template literals.
    let (mut old_js, mut new_js) = (js::State::default(), js::State::default());
    // So do CSS comments.
    let (mut old_css, mut new_css) = (css::State::default(), css::State::default());
    // And TOML multi-line strings.
    let (mut old_toml, mut new_toml) = (toml::State::default(), toml::State::default());
    let mut body = String::new();
    let mut codes: Vec<String> = Vec::with_capacity(lines.len());
    for l in lines {
        if l.0 == '@' {
            (old_yaml, new_yaml) = (yaml::State::default(), yaml::State::default());
            (old_js, new_js) = (js::State::default(), js::State::default());
            (old_css, new_css) = (css::State::default(), css::State::default());
            (old_toml, new_toml) = (toml::State::default(), toml::State::default());
        }
        codes.push(match lang {
            "rust" | "python" => code_html(d, &l.1, Links::None),
            "yaml" => match l.0 {
                '-' => yaml::line_html(&mut old_yaml, &l.1),
                '+' => yaml::line_html(&mut new_yaml, &l.1),
                _ => {
                    yaml::line_html(&mut old_yaml, &l.1);
                    yaml::line_html(&mut new_yaml, &l.1)
                }
            },
            "javascript" => match l.0 {
                '-' => js::line_html(&mut old_js, &l.1),
                '+' => js::line_html(&mut new_js, &l.1),
                _ => {
                    js::line_html(&mut old_js, &l.1);
                    js::line_html(&mut new_js, &l.1)
                }
            },
            "css" => match l.0 {
                '-' => css::line_html(&mut old_css, &l.1),
                '+' => css::line_html(&mut new_css, &l.1),
                _ => {
                    css::line_html(&mut old_css, &l.1);
                    css::line_html(&mut new_css, &l.1)
                }
            },
            "toml" => match l.0 {
                '-' => toml::line_html(&mut old_toml, &l.1),
                '+' => toml::line_html(&mut new_toml, &l.1),
                _ => {
                    toml::line_html(&mut old_toml, &l.1);
                    toml::line_html(&mut new_toml, &l.1)
                }
            },
            _ => esc(&l.1),
        });
    }
    // Removed lines directly followed by added ones get their changed
    // words marked, compared as a block.
    let mut i = 0;
    while i < lines.len() {
        let dels = lines[i..].iter().take_while(|l| l.0 == '-').count();
        let adds = lines[i + dels..].iter().take_while(|l| l.0 == '+').count();
        if dels > 0
            && adds > 0
            && let Some((a, b)) =
                mark_changed_lines(&codes[i..i + dels], &codes[i + dels..i + dels + adds])
        {
            codes.splice(i..i + dels + adds, a.into_iter().chain(b));
        }
        i += (dels + adds).max(1);
    }
    link_brackets(lines, &mut codes);
    // The `@` hunk the lines are in, and whether it is in a box.
    let mut at: Option<usize> = None;
    let mut boxed = false;
    for (i, (l, code)) in lines.iter().zip(codes).enumerate() {
        if l.0 == '@' {
            // The head line after the previous hunk.
            let next = new_line.max(1);
            let mut it = l.1.split(' ').filter_map(|n| n.parse::<usize>().ok());
            old_line = it.next().unwrap_or(1);
            new_line = it.next().unwrap_or(1);
            if std::mem::take(&mut boxed) {
                body.push_str("</span>");
            }
            let k = at.map_or(0, |k| k + 1);
            if !(opts.no_first_skip && at.is_none()) {
                // A removed line has only a number in the base.
                let shown = match lines.get(i + 1) {
                    Some(l) if l.0 == '-' => old_line,
                    _ => new_line,
                };
                let at = (old_line, new_line);
                body.push_str(&gap_html(d, lang, opts, k, at, shown, next));
            }
            at = Some(k);
            if let Some(bar) = opts.hunk.and_then(|f| f(k)) {
                body.push_str(&format!(
                    r#"<span class="hunk"><span class="hunk-rv">{bar}</span>"#
                ));
                boxed = true;
            }
            continue;
        }
        // A removed line of which nothing lives on in an added line is
        // faded, as in item diffs.
        let (class, no) = match l.0 {
            '+' => ("add", new_line),
            '-' if !has_marks(&code) => ("del gone", old_line),
            '-' => ("del", old_line),
            _ => ("", new_line),
        };
        let gutter = crate::code::gutter(
            (l.0 != '+').then_some(old_line),
            (l.0 != '-').then_some(new_line),
            l.0,
        );
        max_line = max_line.max(old_line).max(new_line);
        match l.0 {
            '+' => new_line += 1,
            '-' => old_line += 1,
            _ => {
                new_line += 1;
                old_line += 1;
            }
        }
        // Line comments: a removed line by its base number, any other by
        // the PR's.
        let side_old = l.0 == '-';
        let lc = lnotes.as_ref().map_or(String::new(), |n| {
            format!(
                r#" data-lc="{}"{}"#,
                crate::line_notes::key(side_old, no),
                if n.covers(side_old, no) {
                    " data-lc-on"
                } else {
                    ""
                }
            )
        });
        body.push_str(&format!(
            r#"<span class="ln {class}" data-t="{}" data-no="{no}"{lc}>{gutter}{}</span>"#,
            if l.0 == ' ' {
                String::new()
            } else {
                l.0.to_string()
            },
            if code.is_empty() {
                " ".to_string()
            } else {
                code
            }
        ));
        if let Some(n) = &lnotes {
            body.push_str(&n.boxes_at(d, &[(side_old, no)]));
        }
    }
    if boxed {
        body.push_str("</span>");
    }
    if let Some(n) = &lnotes {
        body.push_str(&n.stale_html(d));
    }
    let pre = format!(
        r#"<pre class="hunks" {}>{body}</pre>"#,
        crate::code::gutter_style(max_line)
    );
    match unit {
        Some(u) => format!(
            r#"<div class="src-code" data-item="{}">{pre}</div>"#,
            esc(&u)
        ),
        None => pre,
    }
}

/// Wraps the brackets of a diff's code whose partners are on changed lines
/// and puts rails beside the blocks that changed whole (see
/// [`crate::code::brackets`]), each hunk on its own.
fn link_brackets(lines: &[SourceLine], codes: &mut [String]) {
    use crate::code::brackets::{Line, Pairs, Side, line_ids, pair, rails_html, wrap};
    let mut start = 0;
    for (h, hunk) in lines.split(|l| l.0 == '@').enumerate() {
        let range = start..start + hunk.len();
        start = range.end + 1;
        // A side's lines, as indices into the hunk, and their pairs.
        let side = |sign: char| -> (Vec<usize>, Pairs) {
            let idx: Vec<usize> = (0..hunk.len()).filter(|&k| hunk[k].0 != sign).collect();
            let side: Vec<Line> = idx
                .iter()
                .map(|&k| Line {
                    html: &codes[range.start + k],
                    changed: hunk[k].0 != ' ',
                })
                .collect();
            let prefix = format!("{}{h}-", if sign == '+' { 'o' } else { 'n' });
            (idx, pair(&side, &prefix, false))
        };
        let (old_idx, old) = side('+');
        let (new_idx, new) = side('-');
        let mut per_line: Vec<Vec<&[Option<String>]>> = vec![Vec::new(); hunk.len()];
        let mut rails = Vec::new();
        for (idx, p, removed) in [(&old_idx, &old, true), (&new_idx, &new, false)] {
            for (&k, line) in idx.iter().zip(&p.ids) {
                per_line[k].push(line);
            }
            rails.extend(p.rails.iter().map(|&r| {
                let mut r = r;
                (r.first, r.last) = (idx[r.first], idx[r.last]);
                let side = if removed {
                    Side::Removed
                } else if hunk[r.first..=r.last].iter().any(|l| l.0 == '-') {
                    Side::Added
                } else {
                    Side::AddedOnly
                };
                (r, side)
            }));
        }
        let rails = rails_html(hunk.len(), &rails, |_| None);
        for (k, sides) in per_line.iter().enumerate() {
            let i = range.start + k;
            codes[i] = rails[k].clone() + &wrap(&codes[i], &line_ids(sides), false);
        }
    }
}

/// A changed entry's lines: one per changed key if it is a table on both
/// sides, else its whole value as one line with an empty key.
fn manifest_lines(e: &ManifestChange) -> Vec<ManifestKeyChange> {
    if e.keys.is_empty() {
        vec![ManifestKeyChange {
            key: String::new(),
            old: e.old.clone(),
            new: e.new.clone(),
            ..Default::default()
        }]
    } else {
        e.keys.clone()
    }
}

/// Where a section goes in a `Cargo.toml`, in the order manifests are
/// usually written in: the workspace first, as in workspace roots that
/// are also a package, then `[package]`, the targets, the dependency
/// sections together (each target's after the plain ones), features and
/// lints, the sources replaced for the whole build, and the profiles.
/// Arrays of tables such as `[[bin]]` have their section in brackets
/// (`[bin]`).
fn section_rank(section: &str) -> (u8, &str, u8) {
    let deps = |s: &str| match s {
        "dependencies" => Some(0),
        "dev-dependencies" => Some(1),
        "build-dependencies" => Some(2),
        _ => None,
    };
    if let Some(k) = deps(section) {
        return (12, "", k);
    }
    if let Some(rest) = section.strip_prefix("target.")
        && let Some((cfg, kind)) = rest.rsplit_once('.')
        && let Some(k) = deps(kind)
    {
        return (13, cfg, k);
    }
    let group = match section {
        "" => 0,
        "workspace" => 1,
        "workspace.package" => 2,
        "workspace.dependencies" => 3,
        s if s.starts_with("workspace.lints") => 4,
        s if s.starts_with("workspace.") => 5,
        "package" => 6,
        "lib" => 7,
        "[bin]" => 8,
        "[example]" => 9,
        "[test]" => 10,
        "[bench]" => 11,
        "features" => 14,
        s if s == "lints" || s.starts_with("lints.") => 15,
        "badges" => 16,
        s if s.starts_with("patch.") => 17,
        "replace" => 18,
        s if s.starts_with("profile.") => 19,
        _ => 20,
    };
    (group, section, 0)
}

/// Where a key goes in `[package]`: `name` and `version` first, as the
/// Rust style guide asks, then the others alphabetically.
fn package_key_rank(key: &str) -> (u8, &str) {
    match key {
        "name" => (0, ""),
        "version" => (1, ""),
        k => (2, k),
    }
}

/// `release`: whether to mark the `[package]` and the
/// `[workspace.package]` version (see [`crate::release::marked_rows`]).
fn manifest_html(entries: &[ManifestChange], release: (bool, bool)) -> String {
    let mut sorted: Vec<&ManifestChange> = entries.iter().collect();
    // Stable: other entries keep their order, by name.
    sorted.sort_by(|a, b| {
        section_rank(&a.section)
            .cmp(&section_rank(&b.section))
            .then_with(|| match a.section.as_str() {
                "package" => package_key_rank(&a.name).cmp(&package_key_rank(&b.name)),
                _ => std::cmp::Ordering::Equal,
            })
    });
    let mut html = format!(r#"<table class="manifest">{}"#, columns_row(0));
    for list in sorted.chunk_by(|a, b| a.section == b.section) {
        html.push_str(&format!(
            r#"<tr><th colspan="3" class="mf-sec">[{}]</th></tr>"#,
            esc(&list[0].section)
        ));
        for e in list {
            let (class, what) = match (&e.old, &e.new) {
                (None, Some(_)) => ("m-add", "added"),
                (Some(_), None) => ("m-del", "removed"),
                _ => ("m-chg", "changed"),
            };
            let marked = e.name == "version"
                && match e.section.as_str() {
                    "package" => release.0,
                    "workspace.package" => release.1,
                    _ => false,
                };
            let name = format!(
                "<code>{}</code>{}",
                esc(&e.name),
                if marked { crate::release::ROW_TAG } else { "" }
            );
            let note = e.defaults.as_ref().map(defaults_note);
            html.push_str(&manifest_rows(class, what, &name, &manifest_lines(e), note));
        }
    }
    html.push_str("</table>");
    html
}

/// The rows of one entry: one per changed key (or one for the whole
/// value), with the name spanning them. A long array that changed is
/// listed item by item instead (see [`array_rows`]).
fn manifest_rows(
    class: &str,
    what: &str,
    name: &str,
    lines: &[ManifestKeyChange],
    note: Option<String>,
) -> String {
    // Each row: what goes in the name column, then the value cells. A key
    // whose array is listed item by item names its rows there
    // (`tokio.features`), not in the value columns.
    let mut rows: Vec<(String, String)> = Vec::new();
    for l in lines {
        let key = if l.key.is_empty() {
            String::new()
        } else {
            format!(r#"<span class="mf-key">{} = </span>"#, esc(&l.key))
        };
        if !l.items.is_empty() {
            let label = if l.key.is_empty() {
                String::new()
            } else {
                format!(r#"<code class="mf-sub">.{}</code>"#, esc(&l.key))
            };
            for (k, cells) in array_rows(&l.items, &l.unordered).into_iter().enumerate() {
                let label = if k == 0 { label.clone() } else { String::new() };
                rows.push((label, cells));
            }
            continue;
        }
        let old = l
            .old
            .as_deref()
            .map(|o| format!("<code>{key}<del>{}</del></code>", toml::value_html(o)))
            .unwrap_or_default();
        let new = l
            .new
            .as_deref()
            .map(|n| format!("<code>{key}{}</code>", toml::value_html(n)))
            .unwrap_or_default();
        rows.push((
            String::new(),
            format!(r#"<td class="mf-old">{old}</td><td class="mf-new">{new}</td>"#),
        ));
    }
    if let Some(note) = note {
        rows.push((
            String::new(),
            format!(r#"<td colspan="2" class="mf-note">{note}</td>"#),
        ));
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, (label, cells))| {
            if i == 0 {
                format!(
                    r#"<tr class="{class}" title="{what}"><td class="mf-name">{name}{label}</td>{cells}</tr>"#
                )
            } else {
                // The entry's bar runs on through its other rows.
                format!(r#"<tr class="{class} mf-cont"><td class="mf-name">{label}</td>{cells}</tr>"#)
            }
        })
        .collect()
}

/// The cells of an array's rows: one row per removed or added item, a
/// removed one beside the item added in its place, and the unchanged
/// items between them counted on one muted row each, so that a few
/// items added to a list of many stand out as in a line diff. `unordered`
/// names the items of an array whose order Cargo ignores ("members"):
/// its unchanged items are one run, at the end.
fn array_rows(items: &[model::ArrayItem], unordered: &str) -> Vec<String> {
    use model::ArrayItem;
    let mut rows = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if let ArrayItem::Same(n) = items[i] {
            let what = match (unordered, n) {
                ("", 1) => "item".to_string(),
                ("", _) => "items".to_string(),
                (noun, 1) => singular(noun),
                (noun, _) => noun.to_string(),
            };
            // Only the order changed, which Cargo ignores.
            let note = if items.len() == 1 && !unordered.is_empty() {
                ", in another order"
            } else {
                ""
            };
            rows.push(format!(
                r#"<td colspan="2" class="mf-same">{n} unchanged {}{note}</td>"#,
                esc(&what)
            ));
            i += 1;
            continue;
        }
        let mut removed = Vec::new();
        let mut added = Vec::new();
        while let Some(item) = items.get(i) {
            match item {
                ArrayItem::Removed(o) => removed.push(o),
                ArrayItem::Added(n) => added.push(n),
                ArrayItem::Same(_) => break,
            }
            i += 1;
        }
        // In a list whose order Cargo ignores, a removed item and an added
        // one have nothing to do with each other: each gets its own row.
        let pairs: Vec<(Option<&String>, Option<&String>)> = if unordered.is_empty() {
            (0..removed.len().max(added.len()))
                .map(|k| (removed.get(k).copied(), added.get(k).copied()))
                .collect()
        } else {
            let gone = removed.iter().map(|o| (Some(*o), None));
            gone.chain(added.iter().map(|n| (None, Some(*n)))).collect()
        };
        for (old, new) in pairs {
            let old = old
                .map(|o| {
                    format!(
                        r#"<code><span class="mf-sg">-</span><del>{}</del></code>"#,
                        toml::value_html(o)
                    )
                })
                .unwrap_or_default();
            let new = new
                .map(|n| {
                    format!(
                        r#"<code><span class="mf-sg">+</span>{}</code>"#,
                        toml::value_html(n)
                    )
                })
                .unwrap_or_default();
            rows.push(format!(
                r#"<td class="mf-old mf-item">{old}</td><td class="mf-new mf-item">{new}</td>"#
            ));
        }
    }
    rows
}

/// What turning a dependency's default features off or on does: the
/// features it builds without (or with) now.
fn defaults_note(d: &model::DefaultFeatures) -> String {
    let found = if d.found.is_empty() {
        String::new()
    } else {
        format!(r#" <span class="mf-found">({})</span>"#, esc(&d.found))
    };
    let Some(features) = &d.features else {
        return format!(
            "Default features {}: which ones is unknown, since the dependency is neither in the analyzed tree nor in Cargo's cache of downloaded crates.",
            if d.off { "turned off" } else { "turned on" }
        );
    };
    let list: Vec<String> = features
        .iter()
        .map(|f| format!("<code>{}</code>", esc(f)))
        .collect();
    match (d.off, list.is_empty()) {
        (true, false) => format!(
            r#"<span class="mf-lost">Default features no longer enabled:</span> {}{found}"#,
            list.join(", ")
        ),
        (false, false) => format!(
            r#"<span class="mf-gained">Default features now enabled:</span> {}{found}"#,
            list.join(", ")
        ),
        (true, true) => format!(
            "No feature turned off: the dependency has no default features, or <code>features</code> lists them{found}"
        ),
        (false, true) => format!(
            "No feature turned on: the dependency has no default features, or <code>features</code> listed them{found}"
        ),
    }
}

/// "member" for "members", "category" for "categories".
fn singular(noun: &str) -> String {
    match noun.strip_suffix("ies") {
        Some(stem) => format!("{stem}y"),
        None => noun.strip_suffix('s').unwrap_or(noun).to_string(),
    }
}

/// The row that names the columns of a table of changes: before on the
/// left, after on the right, so that the side-by-side layout reads as
/// such. `extra` empty header cells follow, for the columns after them.
fn columns_row(extra: usize) -> String {
    format!(
        r#"<tr class="mf-cols"><th></th><th class="mf-old">Before</th><th class="mf-new">After</th>{}</tr>"#,
        "<th></th>".repeat(extra)
    )
}

/// "2 tests and 1 macro call": the parts counted by kind.
fn parts_summary(parts: &[PartChange]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for p in parts {
        match counts.iter_mut().find(|c| c.0 == p.kind) {
            Some(c) => c.1 += 1,
            None => counts.push((&p.kind, 1)),
        }
    }
    let list: Vec<String> = counts
        .iter()
        .map(|&(kind, n)| {
            let (one, many) = match kind {
                "fn" => ("function", "functions"),
                "test" => ("test", "tests"),
                "bench" => ("benchmark", "benchmarks"),
                "impl" => ("impl block", "impl blocks"),
                "extern" => ("extern block", "extern blocks"),
                "macro call" => ("macro call", "macro calls"),
                "macro" => ("macro", "macros"),
                "struct" => ("struct", "structs"),
                "enum" => ("enum", "enums"),
                "const" => ("constant", "constants"),
                "static" => ("static", "statics"),
                "type" => ("type alias", "type aliases"),
                "trait" => ("trait", "traits"),
                _ => ("other part", "other parts"),
            };
            format!("{n} {}", if n == 1 { one } else { many })
        })
        .collect();
    match list.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => list.join(""),
    }
}

/// A file's changed parts (see [`PartChange`]), one box each; with its
/// hunk's review controls at the top if the file is reviewed hunk by hunk.
fn parts_html(d: &Data, path: &str, list: &[PartChange], lang: &str) -> String {
    let no_refs = BTreeMap::new();
    // Rust and Python headers are highlighted (and diffed) as code; YAML
    // and JavaScript ones with their own highlighters.
    let code = lang == "rust" || lang == "python";
    let plain = |text: &str| -> String {
        if lang == "javascript" {
            js::text_html(text)
        } else {
            yaml::line_html(&mut yaml::State::default(), text)
        }
    };
    list.iter()
        .enumerate()
        .map(|(i, c)| {
            if c.kind == "module" {
                return format!(
                    r#"<div class="irow member part"><div class="ihead"><span class="kind">module</span><span class="title-name">top-level code</span></div><div class="mark m-chg"><div class="note">Statements outside functions and classes changed; see the line diff{}.</div></div></div>"#,
                    match line_hunks_label(path) {
                        Some(l) => format!(" below <span class=\"rv-in\">({l})</span>"),
                        None => String::new(),
                    }
                );
            }
            let sig = match &c.old_sig {
                Some(old) if code => format!(
                    r#"<pre class="sig sig-diff">{}</pre>"#,
                    sig_diff_html(d, old, &c.sig, &no_refs, &[], "")
                ),
                Some(old) => format!(
                    r#"<pre class="sig"><del>{}</del>
{}</pre>"#,
                    plain(old),
                    plain(&c.sig)
                ),
                None if code => {
                    format!(r#"<pre class="sig">{}</pre>"#, code_html(d, &c.sig, Links::None))
                }
                None => format!(r#"<pre class="sig">{}</pre>"#, plain(&c.sig)),
            };
            let (sig_bar, sig_class) = match c.status {
                Status::Added | Status::Removed => ("", ""),
                _ if c.old_sig.is_some() => ("m-chg", ""),
                // Faded beside a change, like a Rust item's signature.
                Status::Changed => ("", "m-ref faded"),
                _ => ("", "m-ref"),
            };
            let mut segs = Vec::new();
            // A YAML key's line repeats its name, unless it changed.
            if lang != "yaml" || c.old_sig.is_some() {
                segs.push(Seg::new(
                    sig_bar,
                    format!(r#"<div class="sigbox {sig_class}">{sig}</div>"#),
                ));
            }
            if c.doc_changed {
                segs.push(Seg::new(
                    "m-chg",
                    format!(
                        r#"<div class="note">{} changed.</div>"#,
                        match lang {
                            "python" => "Docstring",
                            "javascript" => "JSDoc comment",
                            _ => "Doc comment",
                        }
                    ),
                ));
            }
            let added = c.lines.iter().filter(|l| l.0 == '+').count() as u32;
            let removed = c.lines.iter().filter(|l| l.0 == '-').count() as u32;
            let (what, bar) = match c.status {
                Status::Added | Status::Removed => ("Source", ""),
                _ if c.cosmetic => ("Formatting or comments only", ""),
                _ if c.body_changed => ("<b>Body changed</b>", "m-chg"),
                _ => ("Source", ""),
            };
            // Like Rust items' bodies: changes start open. A new YAML key
            // starts open when it is small, like a new Rust item other
            // than a function.
            let size = c.lines.iter().filter(|l| l.0 != '@').count();
            let small = size <= crate::data::SMALL_BODY;
            let starts_open = match c.status {
                Status::Changed => true,
                Status::Added => lang == "yaml" && small,
                _ => false,
            };
            // A YAML key that starts closed or is long lists its child
            // keys or items and what happened to them, so that the reader
            // sees what changed without its raw lines. A short open one
            // shows the same in its source.
            if lang == "yaml" && !c.cosmetic && !(starts_open && small) {
                segs.push(Seg::new("", yaml_summary::html(c.status, &c.lines)));
            }
            segs.push(Seg::new(
                bar,
                format!(
                    r#"<details class="src {}" {}><summary>{what} {} · line {}</summary>{}</details>"#,
                    if bar.is_empty() { "" } else { "src-chg" },
                    if starts_open { "open" } else { "" },
                    stats(added, removed),
                    c.line,
                    diff_html(
                        d,
                        &c.lines,
                        lang,
                        &Diff {
                            path: Some(path),
                            no_first_skip: true,
                            ..Default::default()
                        }
                    )
                ),
            ));
            let status_class = match c.status {
                Status::Added => "added",
                Status::Removed => "removed",
                _ => "",
            };
            let part = format!(
                r#"<div class="irow member part {status_class}"><div class="ihead"><span class="kind">{}</span><span class="title-name">{}</span>{}{}</div>{}{}</div>"#,
                esc(&c.kind),
                esc(&c.name),
                badge(c.status),
                crate::unsafety::part_tag(c),
                crate::unsafety::lines_html(&c.unsafe_code),
                marked_html(segs)
            );
            match hunk_box(d, path, &format!("part:{i}")) {
                Some((open, close)) => format!("{open}{part}{close}"),
                None => part,
            }
        })
        .collect()
}

/// A part of a Markdown file from one heading to the next.
#[derive(Debug)]
struct Section {
    /// The heading path (`Usage › Flags`), made unique.
    key: String,
    /// The heading's line (two for a setext heading), empty before the
    /// first heading.
    heading: String,
    text: String,
    /// Its first and last line in the file (1-based).
    first: usize,
    last: usize,
}

impl Section {
    fn title(&self) -> &str {
        let title = self
            .heading
            .lines()
            .next()
            .unwrap_or("")
            .trim_start_matches('#')
            .trim();
        if title.is_empty() {
            "(before the first heading)"
        } else {
            title
        }
    }
}

/// Markdown split at headings (outside code fences).
fn sections(md: &str) -> Vec<Section> {
    let section = |key: String, heading: String, first: usize| Section {
        key,
        heading,
        text: String::new(),
        first,
        last: 0,
    };
    let mut out: Vec<Section> = vec![section(String::new(), String::new(), 1)];
    let mut path: Vec<(usize, String)> = Vec::new();
    let mut fence: Option<&str> = None;
    let lines: Vec<&str> = md.lines().collect();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        let indent = line.len() - t.len();
        match fence {
            Some(f) if t.starts_with(f) => fence = None,
            Some(_) => {}
            None if t.starts_with("```") => fence = Some("```"),
            None if t.starts_with("~~~") => fence = Some("~~~"),
            None => {}
        }
        let atx = (fence.is_none() && indent <= 3)
            .then(|| {
                let level = t.chars().take_while(|c| *c == '#').count();
                let rest = &t[level..];
                ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with(' ')))
                    .then(|| (level, rest.trim().trim_end_matches('#').trim().to_string()))
            })
            .flatten();
        // Setext: a text line underlined with `=` or `-`.
        let setext = (atx.is_none()
            && fence.is_none()
            && !t.is_empty()
            && indent <= 3
            && i + 1 < lines.len()
            // A one-line paragraph: the line before is blank.
            && (i == 0 || lines[i - 1].trim().is_empty()))
        .then(|| {
            let next = lines[i + 1].trim();
            if !next.is_empty() && next.chars().all(|c| c == '=') {
                Some(1)
            } else if next.len() >= 2 && next.chars().all(|c| c == '-') {
                Some(2)
            } else {
                None
            }
        })
        .flatten()
        .map(|level| (level, t.trim().to_string()));
        if let Some((level, title)) = atx.clone().or(setext.clone()) {
            while path.last().is_some_and(|(l, _)| *l >= level) {
                path.pop();
            }
            path.push((level, title));
            let mut key = path
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(" › ");
            let n = seen.entry(key.clone()).or_default();
            *n += 1;
            if *n > 1 {
                key = format!("{key} ({n})");
            }
            let heading = if setext.is_some() {
                format!("{line}\n{}", lines[i + 1])
            } else {
                line.to_string()
            };
            out.push(section(key, heading, i + 1));
            i += if setext.is_some() { 2 } else { 1 };
            continue;
        }
        let last = out.last_mut().unwrap();
        last.text.push_str(line);
        last.text.push('\n');
        i += 1;
    }
    let ends: Vec<usize> = out.iter().skip(1).map(|s| s.first - 1).collect();
    for (s, end) in out.iter_mut().zip(ends.into_iter().chain([lines.len()])) {
        s.last = end;
    }
    if out[0].text.trim().is_empty() {
        out.remove(0);
    }
    out
}

/// A changed section: its index in the base's sections and in the PR's.
type SectionChange = (Option<usize>, Option<usize>);

/// The sections of a Markdown file that changed, in the order the file's
/// view shows them: the PR's sections that are new or changed, each with
/// its base version (by key), then the removed ones.
fn section_changes(a: &[Section], b: &[Section]) -> (Vec<SectionChange>, usize) {
    let old_by_key: BTreeMap<&str, usize> = a
        .iter()
        .enumerate()
        .map(|(i, s)| (s.key.as_str(), i))
        .collect();
    let new_keys: BTreeSet<&str> = b.iter().map(|s| s.key.as_str()).collect();
    let mut out = Vec::new();
    let mut unchanged = 0;
    for (j, s) in b.iter().enumerate() {
        match old_by_key.get(s.key.as_str()) {
            Some(&i) if a[i].heading == s.heading && a[i].text == s.text => unchanged += 1,
            o => out.push((o.copied(), Some(j))),
        }
    }
    for (i, o) in a.iter().enumerate() {
        if !new_keys.contains(o.key.as_str()) {
            out.push((Some(i), None));
        }
    }
    (out, unchanged)
}

/// A Markdown file compared section by section: changed sections show
/// their changes (paragraph and word level), unchanged ones are counted.
/// With `path`, each changed section is a box with its hunk's review
/// controls, if the file is reviewed hunk by hunk.
pub fn markdown_html(d: &Data, old: &str, new: &str, path: Option<&str>) -> String {
    let (a, b) = (sections(old), sections(new));
    let heading = |s: &Section| {
        format!(
            r#"<div class="md-h" title="{}">{}</div>"#,
            esc(&s.key),
            esc(s.title())
        )
    };
    let (changes, unchanged) = section_changes(&a, &b);
    let mut html = String::new();
    let mut all: Vec<Seg> = Vec::new();
    for (o, n) in changes {
        let mut segs: Vec<Seg> = Vec::new();
        match (o.map(|i| &a[i]), n.map(|j| &b[j])) {
            (Some(o), Some(s)) => {
                let head_changed = o.heading != s.heading;
                segs.push(Seg::new(
                    if head_changed { "m-chg" } else { "" },
                    heading(s),
                ));
                segs.extend(markdown_diff_segs(d, &o.text, &s.text));
            }
            (None, Some(s)) => {
                let body = markdown_file_html(d, &s.text);
                segs.push(Seg::new(
                    "m-add",
                    format!(r#"{}<div class="docs">{body}</div>"#, heading(s)),
                ));
            }
            (Some(o), None) => segs.push(Seg::new(
                "m-del",
                format!(r#"<div class="md-removed">{}</div>"#, heading(o)),
            )),
            (None, None) => {}
        }
        let key = n.map_or_else(|| a[o.unwrap_or(0)].key.clone(), |j| b[j].key.clone());
        let side = if n.is_some() { "sec" } else { "sec-removed" };
        match path.and_then(|p| hunk_box(d, p, &format!("{side}:{key}"))) {
            Some((open, close)) => {
                html.push_str(&marked_html(std::mem::take(&mut all)));
                html.push_str(&open);
                html.push_str(&marked_html(segs));
                html.push_str(&close);
            }
            // Neighboring sections with the same marker share one bar.
            None => all.extend(segs),
        }
    }
    html.push_str(&marked_html(all));
    if unchanged > 0 {
        html.push_str(&format!(
            r#"<div class="collapsed-note">{unchanged} unchanged section{}</div>"#,
            if unchanged == 1 { "" } else { "s" }
        ));
    }
    html
}

/// Which of a file's hunks its line diff shows ("change 2 of 2",
/// "changes 2 and 3 of 3"), if it shows any: the changed lines that no box
/// holds. The line diff then starts open, so that they aren't missed.
fn line_hunks_label(path: &str) -> Option<String> {
    let all = crate::review::hunks_of(&crate::review::file_unit(path));
    let mine: Vec<String> = all
        .iter()
        .enumerate()
        .filter(|(_, h)| h.key.starts_with("lines:"))
        .map(|(i, _)| (i + 1).to_string())
        .collect();
    let (last, rest) = mine.split_last()?;
    Some(if rest.is_empty() {
        format!("change {last} of {}", all.len())
    } else {
        format!("changes {} and {last} of {}", rest.join(", "), all.len())
    })
}

/// The start and end of the box around a hunk of a file, if the file is
/// reviewed hunk by hunk and has the hunk `key`: its review controls and a
/// link to its lines on GitHub at the top.
fn hunk_box(d: &Data, path: &str, key: &str) -> Option<(String, String)> {
    let h = crate::review::file_hunk(path, key)?;
    Some((
        format!(
            r#"<div class="hunk fhunk"><div class="hunk-rv">{}{}</div>"#,
            crate::review::file_hunk_controls(path, &h),
            hunk_link(d, path, &h)
        ),
        "</div>".to_string(),
    ))
}

/// A link to a file's hunk on GitHub, for its review bar.
fn hunk_link(d: &Data, path: &str, h: &crate::review::Hunk) -> String {
    crate::post::github_link(
        d,
        crate::post::file_hunk_loc(&d.out.files, path, h),
        "gh-link",
        "GitHub ↗",
        "this change",
    )
}

/// A line of a diff with `@` lines: its tag, its numbers in the base and
/// in the PR (one of them is meaningless for `+` and `-` lines), its
/// text, and which `@` hunk it is in.
struct Row<'a> {
    tag: char,
    old: usize,
    new: usize,
    text: &'a str,
    hunk: usize,
}

/// The changed lines of a diff with `@` lines (see `rows`): the removed
/// ones by their base line number, the added ones by their new one.
pub fn changed_lines(lines: &[SourceLine]) -> (Vec<usize>, Vec<usize>) {
    let rows = rows(lines);
    let pick = |tag: char| {
        rows.iter()
            .filter(|r| r.tag == tag)
            .map(|r| if tag == '-' { r.old } else { r.new })
            .collect()
    };
    (pick('-'), pick('+'))
}

fn rows(lines: &[SourceLine]) -> Vec<Row<'_>> {
    let (mut o, mut n) = (1, 1);
    let mut hunk = 0;
    let mut out = Vec::new();
    for l in lines {
        if l.0 == '@' {
            let mut it = l.1.split(' ').filter_map(|x| x.parse::<usize>().ok());
            o = it.next().unwrap_or(1);
            n = it.next().unwrap_or(1);
            hunk += usize::from(!out.is_empty());
            continue;
        }
        let tag = if matches!(l.0, '+' | '-') { l.0 } else { ' ' };
        out.push(Row {
            tag,
            old: o,
            new: n,
            text: &l.1,
            hunk,
        });
        o += usize::from(tag != '+');
        n += usize::from(tag != '-');
    }
    out
}

/// The hunks a changed file outside the Rust analysis is reviewed by, if
/// it has more than one: the boxes of its view (Markdown sections, Python
/// and JavaScript functions and classes, YAML keys, Rust code outside
/// items), each with the changed lines in it, and then the changed lines
/// of its line diff that no box holds, one hunk per hunk of that diff.
/// Their `key` says where the view shows them: `sec:KEY` and
/// `sec-removed:KEY` for a section, `part:N` for the file's N-th part and
/// `lines:N` for the N-th hunk of its line diff.
///
/// A box's id hashes what the box shows, not its line numbers, and a line
/// hunk's its changed lines, so a box that a later push leaves alone
/// keeps its mark. Added, removed, generated, binary and very large files
/// have no hunks.
pub fn review_hunks(f: &ChangedFile) -> Vec<crate::review::Hunk> {
    let out = file_changes(f);
    if out.len() < 2 {
        return Vec::new();
    }
    out
}

/// The changes of a file, as [`review_hunks`], also when it has only one.
pub fn file_changes(f: &ChangedFile) -> Vec<crate::review::Hunk> {
    // A package file is reviewed as a whole, by its summary.
    if f.status != Status::Changed
        || f.generated.is_some()
        || f.too_large
        || f.lang == "binary"
        || package_file(f)
    {
        return Vec::new();
    }
    // The changed lines that a box can hold: for an analyzed Rust file all
    // of them (its line diff only has those outside items and parts).
    let diff = rows(&f.hunks);
    let all: Vec<(char, usize)> = if f.analyzed {
        let mut v: Vec<(char, usize)> = (f.removed_lines.iter().map(|&l| ('-', l as usize)))
            .chain(f.added_lines.iter().map(|&l| ('+', l as usize)))
            .collect();
        v.sort_by_key(|&(t, l)| (l, t == '+'));
        v
    } else {
        diff.iter()
            .filter(|r| r.tag != ' ')
            .map(|r| (r.tag, if r.tag == '-' { r.old } else { r.new }))
            .collect()
    };
    // Each box: key, name, what it shows, and the lines it spans on each
    // side.
    type Claim = BTreeSet<usize>;
    let mut boxes: Vec<(String, String, String, Claim, Claim)> = Vec::new();
    match (f.lang.as_str(), &f.old_text, &f.new_text) {
        ("markdown", Some(old), Some(new)) => {
            let (a, b) = (sections(old), sections(new));
            for (o, n) in section_changes(&a, &b).0 {
                let (o, n) = (o.map(|i| &a[i]), n.map(|j| &b[j]));
                let span = |s: Option<&Section>| -> Claim {
                    s.map(|s| (s.first..=s.last).collect()).unwrap_or_default()
                };
                let show = |s: Option<&Section>| {
                    s.map(|s| format!("{}\n{}", s.heading, s.text))
                        .unwrap_or_default()
                };
                let Some(s) = n.or(o) else { continue };
                let key = format!(
                    "{}:{}",
                    if n.is_some() { "sec" } else { "sec-removed" },
                    s.key
                );
                boxes.push((
                    key,
                    format!("section {}", s.title()),
                    format!("section\n{}\n{}\0{}", s.key, show(o), show(n)),
                    span(o),
                    span(n),
                ));
            }
        }
        ("python" | "javascript" | "yaml" | "rust", _, _) => {
            for (i, p) in f.parts.iter().enumerate() {
                if p.kind == "module" {
                    continue;
                }
                let lines = rows(&p.lines);
                let shown: String = lines
                    .iter()
                    .map(|r| format!("{}{}\n", r.tag, r.text))
                    .collect();
                boxes.push((
                    format!("part:{i}"),
                    format!("{} {}", p.kind, p.name),
                    format!(
                        "part\n{}\n{}\n{:?}\n{:?}\n{shown}",
                        p.kind, p.name, p.status, p.old_sig
                    ),
                    lines
                        .iter()
                        .filter(|r| r.tag != '+')
                        .map(|r| r.old)
                        .collect(),
                    lines
                        .iter()
                        .filter(|r| r.tag != '-')
                        .map(|r| r.new)
                        .collect(),
                ));
            }
        }
        _ => {}
    }
    let held = |claims: &(Claim, Claim), (tag, line): (char, usize)| {
        if tag == '-' {
            claims.0.contains(&line)
        } else {
            claims.1.contains(&line)
        }
    };
    let mut out: Vec<(String, crate::review::Hunk)> = Vec::new();
    let mut claimed: Vec<(Claim, Claim)> = Vec::new();
    for (key, name, text, old, new) in boxes {
        let claims = (old, new);
        let mine: Vec<(char, usize)> = all.iter().copied().filter(|&c| held(&claims, c)).collect();
        out.push((
            text,
            crate::review::Hunk {
                new: mine.iter().filter(|c| c.0 == '+').map(|c| c.1).collect(),
                old: mine.iter().filter(|c| c.0 == '-').map(|c| c.1).collect(),
                starts_added: mine.first().is_some_and(|c| c.0 == '+'),
                name,
                key,
                ..Default::default()
            },
        ));
        claimed.push(claims);
    }
    // The other changed lines of the line diff, by its hunks.
    let rest: Vec<&Row> = diff
        .iter()
        .filter(|r| r.tag != ' ')
        .filter(|r| {
            let c = (r.tag, if r.tag == '-' { r.old } else { r.new });
            !claimed.iter().any(|cl| held(cl, c))
        })
        .collect();
    for group in rest.chunk_by(|a, b| a.hunk == b.hunk) {
        let first = group[0];
        out.push((
            group
                .iter()
                .map(|r| format!("{}{}\n", r.tag, r.text))
                .collect(),
            crate::review::Hunk {
                new: group
                    .iter()
                    .filter(|r| r.tag == '+')
                    .map(|r| r.new)
                    .collect(),
                old: group
                    .iter()
                    .filter(|r| r.tag == '-')
                    .map(|r| r.old)
                    .collect(),
                starts_added: first.tag == '+',
                name: format!(
                    "line {}",
                    if first.tag == '+' {
                        first.new
                    } else {
                        first.old
                    }
                ),
                key: format!("lines:{}", first.hunk),
                ..Default::default()
            },
        ));
    }
    crate::review::with_ids(&crate::review::file_unit(&f.path), out)
}

fn file_card(d: &Data, f: &ChangedFile) -> String {
    format!(
        r#"<div class="ientry file {}" data-file="{}"><div class="irow"><div class="ihead"><span class="title-name">{}</span>{}{}{}{}</div><div class="iacts">{}{}</div></div>{}{}</div>"#,
        match f.status {
            Status::Added => "whole whole-added",
            Status::Removed => "whole whole-removed",
            _ => "",
        },
        esc(&f.path),
        crate::code::esc_path(&f.path),
        crate::logos::lang_html(&f.lang),
        badge(f.status),
        f.generated
            .as_deref()
            .map(|g| format!(r#"<span class="st st-unchanged">{}</span>"#, esc(g)))
            .unwrap_or_default(),
        if untracked(d, f) { UNTRACKED_CHIP } else { "" },
        stats(f.added, f.removed),
        crate::review::control_html(&crate::review::file_unit(&f.path)),
        file_body(d, f),
        crate::threads::file_html(d, &f.path),
    )
}

const UNTRACKED_CHIP: &str = r#"<span class="st st-unchanged" title="Not in the index yet: it stays untracked unless staged">untracked</span>"#;

/// What a file's card shows below its heading: the changed code that
/// belongs to no item, the file's structured changes and its line diff.
fn file_body(d: &Data, f: &ChangedFile) -> String {
    file_body_with(d, f, true)
}

/// [`file_body`], without the line diff unless `lines`.
fn file_body_with(d: &Data, f: &ChangedFile, lines: bool) -> String {
    // An analyzed file's items are on its module's page; what is left here
    // is code that belongs to no item.
    let module = f
        .analyzed
        .then(|| {
            d.items()
                .find(|it| it.info.kind == Kind::Mod && it.info.file == f.path)
        })
        .flatten();
    let outside = if f.only_imports.is_some() {
        // One line, which the summary of the diff is.
        String::new()
    } else if f.analyzed {
        let mut what = Vec::new();
        if !f.parts.is_empty() {
            what.push(format!("{}, one box each", parts_summary(&f.parts)));
        }
        if f.outside_items > 0 {
            what.push(format!(
                "{} other changed line{}",
                f.outside_items,
                if f.outside_items == 1 { "" } else { "s" }
            ));
        }
        format!(
            r#"<div class="note">This file's items and docs are shown {}. Below is only the changed code that belongs to no item: {}.</div>"#,
            match module {
                Some(m) => format!(
                    r#"on the page of <a data-mod="{}"{}><code>{}</code></a>"#,
                    esc(&m.info.id),
                    crate::nav::module_href(&m.info.id),
                    esc(&d.mod_label(&m.info.id))
                ),
                None => "with the Rust items".to_string(),
            },
            what.join(", and "),
        )
    } else {
        String::new()
    };
    let structured = match f.lang.as_str() {
        _ if !f.lock.is_empty() => lock_html(d, &f.path, &f.lock),
        _ if !f.manifest.is_empty() => {
            manifest_html(&f.manifest, crate::release::marked_rows(d, &f.path))
        }
        // Compared, and no setting changed.
        _ if package_file(f) && !f.hunks.is_empty() && f.status == Status::Changed => {
            r#"<div class="note">No setting changed: only comments or formatting.</div>"#
                .to_string()
        }
        "python" | "javascript" | "yaml" | "rust" if !f.parts.is_empty() => {
            parts_html(d, &f.path, &f.parts, &f.lang)
        }
        "css" if !f.styles.is_empty() => css::styles_html(&f.styles),
        // Compared, and no property changed.
        "css" if !f.hunks.is_empty() && f.status == Status::Changed => {
            r#"<div class="note">No property changed: only comments, formatting or the order of rules (which can matter where selectors of equal specificity overlap).</div>"#
                .to_string()
        }
        "markdown" => match (&f.old_text, &f.new_text) {
            (Some(o), Some(n)) => markdown_html(d, o, n, Some(&f.path)),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let lines = if !lines {
        String::new()
    } else if f.lang == "binary" {
        r#"<div class="note">Binary file, not shown.</div>"#.to_string()
    } else if f.too_large {
        r#"<div class="note">Too large to compare line by line.</div>"#.to_string()
    } else if f.hunks.is_empty() {
        String::new()
    } else if let Some(imports) = &f.only_imports {
        format!(
            r#"<details class="src"><summary>{}</summary>{}</details>"#,
            imports_summary(imports),
            lines_html(d, f)
        )
    } else {
        let small = if f.analyzed {
            f.outside_items <= SMALL
        } else {
            f.added + f.removed <= SMALL && structured.is_empty()
        };
        // Hunks to review in the line diff: open, and named in its summary.
        let to_review = line_hunks_label(&f.path);
        format!(
            r#"<details class="src" {}><summary>{} {}{}</summary>{}</details>"#,
            if small || to_review.is_some() {
                "open"
            } else {
                ""
            },
            if f.analyzed && !f.parts.is_empty() {
                "Other lines outside items"
            } else if f.analyzed {
                "Lines outside items"
            } else if structured.is_empty() {
                "Diff"
            } else {
                "Line diff"
            },
            if f.analyzed {
                // The hunks' context lines are not part of the count.
                format!(r#"<span class="dim">{}</span>"#, f.outside_items)
            } else {
                stats(f.added, f.removed)
            },
            to_review
                .map(|l| format!(r#" <span class="dim rv-in">· {l}</span>"#))
                .unwrap_or_default(),
            lines_html(d, f)
        )
    };
    format!("{outside}{structured}{lines}")
}

/// A file's line diff, with the review controls of its hunks.
fn lines_html(d: &Data, f: &ChangedFile) -> String {
    diff_html(
        d,
        &f.hunks,
        &f.lang,
        &Diff {
            path: Some(&f.path),
            gaps: &f.gaps,
            hunk: Some(&|k| {
                let h = crate::review::file_hunk(&f.path, &format!("lines:{k}"))?;
                Some(format!(
                    "{}{}",
                    crate::review::file_hunk_controls(&f.path, &h),
                    hunk_link(d, &f.path, &h)
                ))
            }),
            ..Default::default()
        },
    )
}

/// What a file that only changes private imports does, in one line.
fn imports_summary(s: &model::ImportSummary) -> String {
    let names = |list: &[&String]| -> String {
        // A long list is cut, unless that hides only one name.
        let shown = if list.len() > 5 { 4 } else { list.len() };
        let mut parts: Vec<String> = (list[..shown].iter())
            .map(|n| format!("<code>{}</code>", esc_name(n)))
            .collect();
        if shown < list.len() {
            parts.push(format!("{} more", list.len() - shown));
        }
        match parts.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => parts.concat(),
        }
    };
    let mut out = Vec::new();
    let mut say = |list: &[&String], what: &str| {
        if !list.is_empty() {
            out.push(format!("{} {what}", names(list)));
        }
    };
    say(&s.added.iter().collect::<Vec<_>>(), "added");
    say(&s.removed.iter().collect::<Vec<_>>(), "removed");
    let mut by_path: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for (name, from) in &s.repathed {
        by_path.entry(from).or_default().push(name);
    }
    for (from, list) in by_path {
        say(&list, &format!("now from <code>{}</code>", esc_name(from)));
    }
    say(
        &s.edited.iter().collect::<Vec<_>>(),
        "with other attributes",
    );
    if out.is_empty() {
        out.push("the same names, written differently".into());
    }
    format!("Imports: {}", out.join("; "))
}

/// An untracked file outside the Rust analysis, on one line: its path,
/// line counts and choice. Its diff is made only once it is shown, since
/// a repository can have many such files, which mostly stay untracked.
fn loose_row(f: &ChangedFile) -> String {
    format!(
        r#"<div class="ientry file loose" data-file="{}"><div class="irow"><div class="ihead"><span class="title-name">{}</span>{}</div><div class="iacts">{}<button class="btn" data-loose-show title="Show the file's diff">Diff</button>{}</div></div><details class="loose-body"><summary></summary><div class="lazy-file" data-lazy-file="{}"></div></details></div>"#,
        esc(&f.path),
        crate::code::esc_path(&f.path),
        crate::logos::lang_html(&f.lang),
        stats(f.added, f.removed),
        crate::review::control_html(&crate::review::file_unit(&f.path)),
        esc(&f.path),
    )
}

/// Makes the diff of an untracked file's row once it is opened (see
/// `loose_row`).
pub fn on_details_toggle(el: &web_sys::Element) {
    if !el.class_list().contains("loose-body") {
        return;
    }
    for w in crate::dom::query_all_in(&el.clone().into(), ".lazy-file") {
        let path = crate::dom::data(&w, "lazy-file").unwrap_or_default();
        let html = crate::listing::with_data(|d| {
            d.out
                .files
                .iter()
                .find(|f| f.path == path)
                .map(|f| file_body(d, f))
        })
        .flatten()
        .unwrap_or_default();
        w.set_outer_html(&html);
    }
}

/// The numeric parts of a version (`1.2.3-rc.1` gives `[1, 2, 3]`) and
/// whether it is a pre-release.
fn version_parts(v: &str) -> (Vec<u64>, bool) {
    let core = v.split('+').next().unwrap_or(v);
    let (core, pre) = match core.split_once('-') {
        Some((c, _)) => (c, true),
        None => (core, false),
    };
    let parts = core
        .split('.')
        .map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().unwrap_or(0)
        })
        .collect();
    (parts, pre)
}

/// What an update from `old` to `new` is: a downgrade, or which part of
/// the version changed. For Cargo, by its semver rules: a change of the
/// leftmost non-zero part is breaking (`0.3` to `0.4` is), others are
/// compatible and get no label (an empty one).
fn bump(old: &str, new: &str, cargo: bool) -> (&'static str, &'static str) {
    let ((a, a_pre), (b, b_pre)) = (version_parts(old), version_parts(new));
    let n = a.len().max(b.len()).max(3);
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    let Some(first) = (0..n).find(|&i| at(&a, i) != at(&b, i)) else {
        return match (a_pre, b_pre) {
            (true, false) => ("", "release of the pre-release"),
            (false, true) => ("lk-major", "to a pre-release"),
            _ => ("", "pre-release changed"),
        };
    };
    if at(&b, first) < at(&a, first) {
        return ("lk-down", "downgrade");
    }
    if cargo {
        let leftmost = (0..n).find(|&i| at(&a, i) != 0).unwrap_or(n - 1).min(2);
        if first <= leftmost {
            ("lk-major", "breaking")
        } else {
            // Unlabeled: what Cargo picks by itself.
            ("", "")
        }
    } else {
        match first {
            0 => ("lk-major", "major"),
            1 => ("", "minor"),
            _ => ("", "patch"),
        }
    }
}

/// The label of an update, if it gets one: a compatible Cargo update
/// doesn't.
pub fn bump_html(old: &str, new: &str, cargo: bool) -> String {
    match bump(old, new, cargo) {
        (_, "") => String::new(),
        (class, label) => format!(r#"<span class="lk-bump {class}">{label}</span>"#),
    }
}

/// A link that opens in a new tab.
fn ext_link(url: &str, label: &str, title: &str) -> String {
    format!(
        r#"<a href="{}" target="_blank" rel="noopener" title="{}">{label}</a>"#,
        esc(url),
        esc(title)
    )
}

/// A `Cargo.lock` package's role: workspace crate, direct or transitive
/// dependency.
fn dep_tag(c: &LockChange) -> &'static str {
    match c.dep {
        Some(DepKind::Local) => {
            r#" <span class="lk-dep" title="A crate of the workspace, or a path dependency">workspace</span>"#
        }
        Some(DepKind::Direct) => {
            r#" <span class="lk-dep lk-direct" title="A dependency of a crate of the workspace">direct</span>"#
        }
        Some(DepKind::Transitive) => {
            r#" <span class="lk-dep" title="Only a dependency of other dependencies">transitive</span>"#
        }
        None => "",
    }
}

/// "required by `a`, `b` and 3 more", for packages that aren't direct
/// dependencies of an updated version (`was` for removed packages).
fn dependents_note(c: &LockChange, was: bool) -> String {
    if c.dependents.is_empty() {
        return String::new();
    }
    const SHOWN: usize = 3;
    let mut names: Vec<String> = c
        .dependents
        .iter()
        .take(SHOWN)
        .map(|d| format!("<code>{}</code>", esc(d)))
        .collect();
    if c.dependents.len() > SHOWN {
        names.push(format!("{} more", c.dependents.len() - SHOWN));
    }
    let list = match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let what = if was {
        "was required by"
    } else {
        "required by"
    };
    format!(r#"<div class="note">{what} {list}</div>"#)
}

/// What an added crate does at build time, and its description.
fn crate_notes(c: &LockChange) -> String {
    let Some(info) = &c.info else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(d) = &info.description {
        out.push_str(&format!(r#"<div class="note lk-desc">{}</div>"#, esc(d)));
    }
    let runs: Vec<&str> = [
        (info.build_script, "a build script"),
        (info.proc_macro, "a procedural macro"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, what)| *what)
    .collect();
    if !runs.is_empty() {
        out.push_str(&format!(
            r#"<div class="note lk-warn">runs code at build time: {}</div>"#,
            runs.join(" and ")
        ));
    }
    out
}

/// Links to review a crates.io package's update (`from` the old version)
/// or new version: the published code's diff or source on diff.rs, its
/// changelog on docs.rs or else its repository, and crates.io.
fn crate_links(c: &LockChange, from: Option<&str>, to: &str) -> String {
    if !c.crates_io {
        return String::new();
    }
    let name = &c.name;
    let mut links = Vec::new();
    match from {
        Some(from) => links.push(ext_link(
            &format!("https://diff.rs/{name}/{from}/{to}"),
            "diff",
            &format!("The published code of {name} {from} and {to} compared, on diff.rs"),
        )),
        None => links.push(ext_link(
            &format!("https://diff.rs/browse/{name}/{to}"),
            "source",
            &format!("The published code of {name} {to}, on diff.rs"),
        )),
    }
    let info = c.info.clone().unwrap_or_default();
    match (&info.changelog, &info.repository) {
        (Some(file), _) => links.push(ext_link(
            &format!("https://docs.rs/crate/{name}/{to}/source/{file}"),
            "changelog",
            &format!("{file} of {name} {to}, on docs.rs"),
        )),
        (None, Some(repo)) => links.push(ext_link(repo, "repository", repo)),
        (None, None) => {}
    }
    if from.is_none() {
        links.push(ext_link(
            &format!("https://crates.io/crates/{name}/{to}"),
            "crates.io",
            &format!("{name} {to} on crates.io"),
        ));
    }
    format!(r#"<div class="note lk-links">{}</div>"#, links.join(" · "))
}

/// A git dependency's repository on GitHub and locked commit, from its
/// `Cargo.lock` source: `git+https://github.com/o/r?branch=main#<commit>`.
fn github_commit(source: &str) -> Option<(String, &str)> {
    let rest = source.strip_prefix("git+https://github.com/")?;
    let (url, commit) = rest.split_once('#')?;
    let path = url.split('?').next()?.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(repo) && !commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| (format!("https://github.com/{owner}/{repo}"), commit))
}

/// Links to review a git dependency from GitHub: the commits between the
/// old and the new locked commit, or the new commit's tree.
fn git_links(c: &LockChange) -> String {
    let Some((repo, to)) = c.new_source.as_deref().and_then(github_commit) else {
        return String::new();
    };
    let short = |s: &str| s.chars().take(10).collect::<String>();
    let link = match c.old_source.as_deref().and_then(github_commit) {
        Some((old_repo, from)) if old_repo == repo && from != to => ext_link(
            &format!("{repo}/compare/{from}...{to}"),
            "compare",
            &format!(
                "The commits from {} to {}, on GitHub",
                short(from),
                short(to)
            ),
        ),
        _ => ext_link(
            &format!("{repo}/tree/{to}"),
            "source",
            &format!("The locked commit {}, on GitHub", short(to)),
        ),
    };
    format!(r#"<div class="note lk-links">{link}</div>"#)
}

/// The RustSec advisories for a package's locked versions: those that
/// affect the head's (a vulnerability in red), and those that only
/// affected the base's.
fn advisory_notes(c: &LockChange) -> String {
    c.advisories
        .iter()
        .map(|a| {
            let link = ext_link(
                &format!("https://rustsec.org/advisories/{}.html", a.id),
                &esc(&a.id),
                &format!("{} on rustsec.org", a.id),
            );
            let kind = a.informational.as_deref().unwrap_or("vulnerability");
            let (class, what) = match (a.old, a.new) {
                (_, true) if c.new.len() > 1 => ("lk-vuln", "a locked version is affected by"),
                (true, true) => ("lk-vuln", "still affected by"),
                (false, true) => ("lk-vuln", "affected by"),
                _ if c.new.is_empty() => ("lk-fixed", "was affected by"),
                _ => ("lk-fixed", "no longer affected by"),
            };
            // An informational advisory (unmaintained, unsound) is no
            // vulnerability: in the warning color instead.
            let class = if class == "lk-vuln" && a.informational.is_some() {
                "lk-warn"
            } else {
                class
            };
            format!(
                r#"<div class="note {class}">{what} {link} ({}): {}</div>"#,
                esc(kind),
                esc(&a.title)
            )
        })
        .collect()
}

/// Whether the head's locked versions of a package have a vulnerability.
fn vulnerable(c: &LockChange) -> bool {
    c.advisories
        .iter()
        .any(|a| a.new && a.informational.is_none())
}

/// Whether the RustSec advisory database was checked, and how recent it
/// is, for a `Cargo.lock`.
fn advisory_db_note(d: &Data) -> String {
    match &d.out.meta.advisory_db {
        Some(db) => format!(
            r#"<div class="note lk-db">Checked against the <a href="https://rustsec.org" target="_blank" rel="noopener">RustSec</a> advisory database{}.</div>"#,
            db.date
                .as_deref()
                .map(|d| format!(" as of {}", esc(d)))
                .unwrap_or_default()
        ),
        None => r#"<div class="note lk-db">Not checked for RustSec advisories: no advisory database was given.</div>"#.to_string(),
    }
}

/// How many dependencies were updated (and how many of them by a breaking
/// version or a downgrade), added and removed, direct and transitive, for
/// a `Cargo.lock`.
fn lock_summary(list: &[LockChange]) -> String {
    let count = |added: bool, kind: DepKind| {
        list.iter()
            .filter(|c| c.dep == Some(kind) && (if added { &c.old } else { &c.new }).is_empty())
            .count()
    };
    let part = |added: bool| {
        let (d, t) = (
            count(added, DepKind::Direct),
            count(added, DepKind::Transitive),
        );
        let mut out = Vec::new();
        if d > 0 {
            out.push(format!("{d} direct"));
        }
        if t > 0 {
            let s = format!("{t} transitive");
            // New code nobody asked for by name.
            out.push(if added {
                format!(r#"<span class="lk-warn">{s}</span>"#)
            } else {
                s
            });
        }
        out.join(", ")
    };
    // Updates of a single version, by their label.
    let updates: Vec<&str> = list
        .iter()
        .filter(|c| c.dep != Some(DepKind::Local))
        .filter_map(|c| match (c.old.as_slice(), c.new.as_slice()) {
            ([o], [n]) if o != n => Some(bump(o, n, true).1),
            _ => None,
        })
        .collect();
    let updated = if updates.is_empty() {
        String::new()
    } else {
        let notable: Vec<String> = ["breaking", "downgrade"]
            .iter()
            .filter_map(|label| {
                let n = updates.iter().filter(|u| *u == label).count();
                let what = if *label == "downgrade" && n > 1 {
                    "downgrades".to_string()
                } else {
                    label.to_string()
                };
                (n > 0).then(|| format!(r#"<span class="lk-warn">{n} {what}</span>"#))
            })
            .collect();
        format!(
            "Updated: {}{}",
            updates.len(),
            if notable.is_empty() {
                String::new()
            } else {
                format!(" ({})", notable.join(", "))
            }
        )
    };
    let (added, removed) = (part(true), part(false));
    let mut parts = Vec::new();
    if !updated.is_empty() {
        parts.push(updated);
    }
    if !added.is_empty() {
        parts.push(format!("New: {added}"));
    }
    if !removed.is_empty() {
        parts.push(format!("Removed: {removed}"));
    }
    let vulnerable = list.iter().filter(|c| vulnerable(c)).count();
    if vulnerable > 0 {
        parts.push(format!(
            r#"<span class="lk-vuln">{vulnerable} with a known vulnerability</span>"#
        ));
    }
    let fixed: BTreeSet<&str> = list
        .iter()
        .flat_map(|c| &c.advisories)
        .filter(|a| a.old && !a.new)
        .map(|a| a.id.as_str())
        .collect();
    if !fixed.is_empty() {
        parts.push(format!(
            "Fixes {} advisor{}",
            fixed.len(),
            if fixed.len() == 1 { "y" } else { "ies" }
        ));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!(
        r#"<div class="note lk-summary">{}</div>"#,
        parts.join(" · ")
    )
}

/// A lock file's changed packages, grouped: updated, added, removed, and
/// those whose version stayed but whose source or checksum changed.
fn lock_html(d: &Data, path: &str, list: &[LockChange]) -> String {
    let cargo = path.rsplit('/').next() == Some("Cargo.lock");
    let code = |v: &[String]| {
        v.iter()
            .map(|x| format!(r#"<code><span class="num">{}</span></code>"#, esc(x)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source_note = |c: &LockChange| match (&c.old_source, &c.new_source) {
        // Another commit of the same repository on GitHub.
        (Some(o), Some(n))
            if let (Some((repo, from)), Some((new_repo, to))) =
                (github_commit(o), github_commit(n))
                && repo == new_repo =>
        {
            let short = |s: &str| s.chars().take(10).collect::<String>();
            format!(
                r#"<div class="note">git commit <code>{}</code> → <code>{}</code> of {}</div>"#,
                short(from),
                short(to),
                esc(repo.trim_start_matches("https://"))
            )
        }
        (Some(o), Some(n)) => format!(
            r#"<div class="note lk-warn">source: <del>{}</del> → {}</div>"#,
            esc(o),
            esc(n)
        ),
        (None, Some(n)) if !c.old.is_empty() => {
            format!(r#"<div class="note lk-warn">now from {}</div>"#, esc(n))
        }
        (None, Some(n)) => format!(r#"<div class="note lk-warn">from {}</div>"#, esc(n)),
        (Some(o), None) => format!(
            r#"<div class="note">back to the default registry (was {})</div>"#,
            esc(o)
        ),
        (None, None) => String::new(),
    };
    let checksum = |c: &LockChange| {
        if c.checksum_changed {
            r#"<div class="note lk-warn">checksum changed for the same version: the published package differs</div>"#
        } else {
            ""
        }
    };
    let mut groups: [(&str, Vec<String>); 4] = [
        ("Updated", Vec::new()),
        ("Added", Vec::new()),
        ("Removed", Vec::new()),
        ("Same version, other source or checksum", Vec::new()),
    ];
    for c in list {
        // Versions on only one side; one of each is an update.
        let gone: Vec<String> = c
            .old
            .iter()
            .filter(|v| !c.new.contains(v))
            .cloned()
            .collect();
        let came: Vec<String> = c
            .new
            .iter()
            .filter(|v| !c.old.contains(v))
            .cloned()
            .collect();
        let name = format!(
            r#"<td class="mf-name"><code>{}</code>{}</td>"#,
            esc(&c.name),
            dep_tag(c)
        );
        let notes = format!(
            "{}{}{}{}",
            advisory_notes(c),
            source_note(c),
            checksum(c),
            git_links(c)
        );
        let transitive = c.dep == Some(DepKind::Transitive);
        let (group, row) = if c.old.is_empty() {
            (
                1,
                format!(
                    r#"<tr class="m-add">{name}<td class="mf-old"></td><td class="mf-new">{}</td><td>{}{notes}{}{}</td></tr>"#,
                    code(&c.new),
                    crate_notes(c),
                    dependents_note(c, false),
                    c.new
                        .last()
                        .map(|v| crate_links(c, None, v))
                        .unwrap_or_default(),
                ),
            )
        } else if c.new.is_empty() {
            (
                2,
                format!(
                    r#"<tr class="m-del">{name}<td class="mf-old"><del>{}</del></td><td class="mf-new"></td><td>{notes}{}</td></tr>"#,
                    code(&c.old),
                    dependents_note(c, true),
                ),
            )
        } else if gone.is_empty() && came.is_empty() {
            (
                3,
                format!(
                    r#"<tr class="m-chg">{name}<td class="mf-old"></td><td class="mf-new">{}</td><td>{notes}</td></tr>"#,
                    code(&c.new)
                ),
            )
        } else {
            let (what, links) = match (gone.as_slice(), came.as_slice()) {
                ([o], [n]) => (bump_html(o, n, cargo), crate_links(c, Some(o), n)),
                // From several versions to one: compared with the newest.
                ([.., o], [n]) => (
                    format!(
                        r#"{}<div class="note">from {} versions to one</div>"#,
                        bump_html(o, n, cargo),
                        gone.len()
                    ),
                    crate_links(c, Some(o), n),
                ),
                ([], [.., n]) => (
                    r#"<span class="lk-bump">another version added</span>"#.to_string(),
                    crate_links(c, None, n),
                ),
                (_, []) => (
                    r#"<span class="lk-bump">a version dropped</span>"#.to_string(),
                    String::new(),
                ),
                _ => (String::new(), String::new()),
            };
            // Why a transitive dependency is there.
            let why = if transitive {
                dependents_note(c, false)
            } else {
                String::new()
            };
            (
                0,
                format!(
                    r#"<tr class="m-chg">{name}<td class="mf-old"><del>{}</del></td><td class="mf-new">{}</td><td>{what}{notes}{why}{links}</td></tr>"#,
                    code(&c.old),
                    code(&c.new)
                ),
            )
        };
        groups[group].1.push(row);
    }
    let counts: Vec<String> = groups
        .iter()
        .take(3)
        .filter(|g| !g.1.is_empty())
        .map(|g| format!("{} {}", g.1.len(), g.0.to_lowercase()))
        .collect();
    let mut table = format!(r#"<table class="manifest lock">{}"#, columns_row(1));
    for (title, rows) in &groups {
        if rows.is_empty() {
            continue;
        }
        table.push_str(&format!(
            r#"<tr><th colspan="4" class="mf-sec">{title}</th></tr>{}"#,
            rows.concat()
        ));
    }
    table.push_str("</table>");
    let summary = if cargo {
        format!("{}{}", lock_summary(list), advisory_db_note(d))
    } else {
        String::new()
    };
    // Long lists (a `cargo update`) are folded, unless a package has a
    // known vulnerability.
    if list.len() > 25 {
        format!(
            r#"{summary}<details class="lock-all"{}><summary>{} packages changed: {}</summary>{table}</details>"#,
            if list.iter().any(vulnerable) {
                " open"
            } else {
                ""
            },
            list.len(),
            counts.join(", ")
        )
    } else {
        format!("{summary}{table}")
    }
}

/// Whether a file is a package file: a `Cargo.toml` or a lock file whose
/// packages were compared. Its card, with its summary, its line diff and
/// its review mark, is under "Dependencies and package settings" at the
/// top of the overview, and nowhere else.
pub fn package_file(f: &ChangedFile) -> bool {
    !f.manifest.is_empty()
        || !f.lock.is_empty()
        || f.path == "Cargo.toml"
        || f.path.ends_with("/Cargo.toml")
}

/// What makes two `Cargo.toml` changes the same, for [`same_edits`]: the
/// changed settings, the rows marked for a release, and the changed lines
/// hunk by hunk, without their line numbers or context. `None` for a file
/// that is never grouped: anything but a changed `Cargo.toml` with a line
/// diff, and a file with review threads, which are about that file.
fn same_edit_key(d: &Data, f: &ChangedFile) -> Option<String> {
    let cargo = f.path == "Cargo.toml" || f.path.ends_with("/Cargo.toml");
    if !cargo
        || f.status != Status::Changed
        || !f.lock.is_empty()
        || f.generated.is_some()
        || f.too_large
        || f.hunks.is_empty()
        || d.placement.by_file.contains_key(&f.path)
    {
        return None;
    }
    let lines: Vec<(char, &str)> = f
        .hunks
        .iter()
        .filter(|l| l.0 != ' ')
        .map(|l| (l.0, if l.0 == '@' { "" } else { l.1.as_str() }))
        .collect();
    let release = crate::release::marked_rows(d, &f.path);
    serde_json::to_string(&(&f.manifest, release, lines)).ok()
}

/// The package files in groups of the same change: `Cargo.toml` files
/// whose change is the same (see [`same_edit_key`]) are one group, in the
/// order of their first file; every other file is a group of its own.
/// Such a group is reviewed as one: a verdict on one of its files is a
/// verdict on all (see `review::set_mark`).
pub fn same_edits<'a>(
    d: &Data,
    files: impl IntoIterator<Item = &'a ChangedFile>,
) -> Vec<Vec<&'a ChangedFile>> {
    let mut groups: Vec<Vec<&ChangedFile>> = Vec::new();
    let mut by_key: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        match same_edit_key(d, f) {
            Some(key) => match by_key.get(&key) {
                Some(&i) => groups[i].push(f),
                None => {
                    by_key.insert(key, groups.len());
                    groups.push(vec![f]);
                }
            },
            None => groups.push(vec![f]),
        }
    }
    groups
}

/// One card for package files with the same change: the files it was
/// made in, the changed settings once, and each file's line diff with its
/// own line numbers. Its review controls are those of the first file that
/// still needs a review, and give every file the verdict.
fn same_edit_card(d: &Data, files: &[&ChangedFile]) -> String {
    let f = files
        .iter()
        .find(|f| {
            crate::review::mark(&crate::review::file_unit(&f.path))
                != Some(crate::review::Mark::Done)
        })
        .unwrap_or(&files[0]);
    let list: String = files
        .iter()
        .map(|o| {
            let unit = crate::review::file_unit(&o.path);
            let done = crate::review::mark(&unit) == Some(crate::review::Mark::Done);
            format!(
                r#"<li data-same-file="{}"><code class="rv-it{}" data-rv-it="{}">{}</code></li>"#,
                esc(&o.path),
                if done { " done" } else { "" },
                esc(&unit),
                esc(&o.path)
            )
        })
        .collect();
    let diffs: String = files
        .iter()
        .map(|o| {
            format!(
                r#"<div class="same-diff"><div class="same-diff-h"><code>{}</code></div>{}</div>"#,
                esc(&o.path),
                diff_html(
                    d,
                    &o.hunks,
                    &o.lang,
                    &Diff {
                        path: Some(&o.path),
                        gaps: &o.gaps,
                        ..Default::default()
                    }
                )
            )
        })
        .collect();
    format!(
        r#"<div class="ientry file same-edit" data-file="{}"><div class="irow"><div class="ihead"><span class="title-name">Same change in {} files</span>{}</div><div class="iacts">{} <span class="dim">each</span>{}</div></div><ul class="same-files">{list}</ul>{}<details class="src"><summary>Line diffs <span class="dim">· {} files</span></summary>{diffs}</details></div>"#,
        esc(&f.path),
        files.len(),
        crate::logos::lang_html(&f.lang),
        stats(f.added, f.removed),
        crate::review::control_html(&crate::review::file_unit(&f.path)),
        file_body_with(d, f, false),
        files.len(),
    )
}

/// The cards of the package files, shown first in the overview.
pub fn manifests_html(d: &Data) -> String {
    let shown = d
        .out
        .files
        .iter()
        .filter(|f| package_file(f) && crate::commit_filter::file_in(&f.path));
    let cards: String = same_edits(d, shown)
        .iter()
        .map(|g| match g.as_slice() {
            [f] => file_card(d, f),
            _ => same_edit_card(d, g),
        })
        .collect();
    if cards.is_empty() {
        return String::new();
    }
    format!(
        r#"<h2>Dependencies and package settings {}</h2>{cards}"#,
        crate::help::html("Changes in Cargo.toml and lock files, each with its line diff below.")
    )
}

/// The groups of changed files, in review order. Package files are shown
/// under "Dependencies and package settings" at the top of the overview,
/// the others under "Changed files".
const GROUPS: [&str; 8] = [
    "Package files",
    "Rust code outside items",
    "Python",
    "JavaScript",
    "CSS",
    "YAML",
    "Docs",
    "Other files",
];

/// The group of a changed file under "Changed files": its language or
/// kind.
fn file_group(f: &ChangedFile) -> &'static str {
    if package_file(f) {
        return "Package files";
    }
    if f.analyzed || f.lang == "rust" {
        return "Rust code outside items";
    }
    match f.lang.as_str() {
        "python" => "Python",
        "javascript" => "JavaScript",
        "css" => "CSS",
        "yaml" => "YAML",
        "markdown" => "Docs",
        _ => "Other files",
    }
}

/// Whether a file is untracked: on a `stage` page, one that the index
/// doesn't have.
pub fn untracked(d: &Data, f: &ChangedFile) -> bool {
    d.out.meta.stage.as_ref().is_some_and(|s| !s.staged) && f.status == Status::Added
}

/// Whether a file is untracked and outside the Rust analysis: listed by
/// path at the end. An untracked Rust module belongs with the code that
/// uses it, and is shown with the other files, so that it isn't forgotten
/// when that code is staged.
pub fn loose(d: &Data, f: &ChangedFile) -> bool {
    untracked(d, f) && !f.analyzed
}

/// Where a file comes under "Changed files": untracked files outside the
/// analysis and generated files last, the others by group. The review
/// order follows it.
pub fn file_rank(d: &Data, f: &ChangedFile) -> (bool, bool, usize) {
    let group = file_group(f);
    (
        loose(d, f),
        f.generated.is_some(),
        GROUPS
            .iter()
            .position(|g| *g == group)
            .unwrap_or(GROUPS.len()),
    )
}

/// Every changed file that the item sections don't show in full, grouped
/// by language.
pub fn other_files_html(d: &Data) -> String {
    // Rust files count as covered unless some of their changes are outside
    // every item.
    let others: Vec<&ChangedFile> = d
        .out
        .files
        .iter()
        .filter(|f| crate::review::is_unit_file(f) && !package_file(f))
        .filter(|f| crate::commit_filter::file_in(&f.path))
        .collect();
    let (new, others): (Vec<&ChangedFile>, Vec<&ChangedFile>) =
        others.into_iter().partition(|f| loose(d, f));
    let (generated, mut own): (Vec<&ChangedFile>, Vec<&ChangedFile>) =
        others.into_iter().partition(|f| f.generated.is_some());
    own.sort_by_key(|f| file_rank(d, f));
    if own.is_empty() && generated.is_empty() && new.is_empty() {
        return String::new();
    }
    let mut html = format!(
        r#"<h2>Changed files {}</h2>"#,
        crate::help::html(
            "Each changed file, by language, except Rust code that the sections above show as items."
        )
    );
    // Group headings only when there is more than one group and some group
    // has several files: otherwise each card's language logo or kind label says as much.
    let groups: BTreeSet<&str> = own.iter().map(|f| file_group(f)).collect();
    let mut last = None;
    for f in &own {
        let group = file_group(f);
        if groups.len() > 1 && own.len() > groups.len() && last != Some(group) {
            let n = own.iter().filter(|o| file_group(o) == group).count();
            html.push_str(&format!(
                r#"<h3 class="files-group">{group} <span class="h-note">{n}</span></h3>"#
            ));
        }
        last = Some(group);
        html.push_str(&file_card(d, f));
    }
    if !generated.is_empty() {
        html.push_str(&format!(
            r#"<details class="generated"><summary>{} generated or vendored file{} ({})</summary>{}</details>"#,
            generated.len(),
            if generated.len() == 1 { "" } else { "s" },
            generated
                .iter()
                .filter_map(|f| f.generated.as_deref())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", "),
            generated.iter().map(|f| file_card(d, f)).collect::<String>()
        ));
    }
    // On a `stage` page: by path, since often most are not to be committed.
    if !new.is_empty() {
        let mut new = new;
        new.sort_by_key(|f| file_rank(d, f));
        html.push_str(&format!(
            r#"<h3 class="files-group" id="untracked-files">Untracked files <span class="h-note">{} · not in the index; they stay so unless staged</span></h3><div class="loose-list">{}</div>"#,
            new.len(),
            new.iter().map(|f| loose_row(f)).collect::<String>()
        ));
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_dependency_links() {
        let source = |c: &str| format!("git+https://github.com/o/r.git?branch=main#{c}");
        assert_eq!(
            github_commit(&source("abc123")),
            Some(("https://github.com/o/r".to_string(), "abc123"))
        );
        assert_eq!(github_commit("git+https://gitlab.com/o/r#abc"), None);
        assert_eq!(github_commit("git+https://github.com/o/r/x#abc"), None);
        assert_eq!(github_commit("git+https://github.com/o/r#\"x"), None);
        let mut c = LockChange {
            name: "r".into(),
            old_source: Some(source("aaa111")),
            new_source: Some(source("bbb222")),
            ..Default::default()
        };
        assert!(git_links(&c).contains(r#"href="https://github.com/o/r/compare/aaa111...bbb222""#));
        // From crates.io to git: the new commit's tree.
        c.old_source = None;
        assert!(git_links(&c).contains(r#"href="https://github.com/o/r/tree/bbb222""#));
        c.new_source = None;
        assert_eq!(git_links(&c), "");
    }

    #[test]
    fn lock_summary_counts_updates() {
        let pkg = |name: &str, old: &[&str], new: &[&str], dep: DepKind| LockChange {
            name: name.into(),
            old: old.iter().map(|v| v.to_string()).collect(),
            new: new.iter().map(|v| v.to_string()).collect(),
            dep: Some(dep),
            ..Default::default()
        };
        use DepKind::*;
        let list = [
            pkg("a", &["1.0.0"], &["1.0.1"], Direct),
            pkg("b", &["0.3.0"], &["0.4.0"], Transitive),
            pkg("c", &["1.2.0"], &["1.1.0"], Transitive),
            pkg("d", &[], &["1.0.0"], Transitive),
            pkg("e", &["1.0.0"], &[], Direct),
            pkg("app", &["0.1.0"], &["0.2.0"], Local),
        ];
        let text = lock_summary(&list)
            .replace(r#"<span class="lk-warn">"#, "")
            .replace("</span>", "");
        assert_eq!(
            text,
            r#"<div class="note lk-summary">Updated: 3 (1 breaking, 1 downgrade) · New: 1 transitive · Removed: 1 direct</div>"#
        );
        assert_eq!(
            lock_summary(&list[..1]),
            r#"<div class="note lk-summary">Updated: 1</div>"#
        );
    }

    #[test]
    fn gaps_between_hunks_expand_or_link_to_github() {
        let l = |t: char, s: &str| SourceLine(t, s.into());
        // Hunks at lines 3 and 40 of the head: lines 1–2 and 6–39 are
        // left out.
        let hunks = vec![
            l('@', "3 3"),
            l(' ', "c"),
            l('-', "d"),
            l('+', "D"),
            l(' ', "e"),
            l('@', "40 40"),
            l(' ', "x"),
            l('+', "y"),
            l(' ', "z"),
        ];
        // The page holds the short gap only.
        let gaps = [model::Gap {
            line: 1,
            lines: vec!["a".into(), "b".into()],
        }];
        let html = |pr: Option<model::PrMeta>| {
            let mut out = model::Output {
                meta: Default::default(),
                crates: Vec::new(),
                items: Default::default(),
                files: Vec::new(),
                externals: Default::default(),
                warnings: Vec::new(),
                semver_checks: None,
            };
            out.meta.pr = pr;
            let opts = Diff {
                path: Some("notes.txt"),
                gaps: &gaps,
                ..Default::default()
            };
            diff_html(&Data::new(out), &hunks, "text", &opts)
        };
        let pr = model::PrMeta {
            repo: "o/r".into(),
            head_commit: "head1".into(),
            ..Default::default()
        };
        let with_pr = html(Some(pr));
        // The held gap expands in place, with both line numbers.
        assert!(
            with_pr.contains(r#"data-unfold="0" title="Show these lines">↑ 2 unchanged lines</span><span class="fold" hidden>"#),
            "{with_pr}"
        );
        assert!(with_pr.contains(r#"data-o="2" data-n="2""#), "{with_pr}");
        // The other one links to its lines on GitHub.
        assert!(
            with_pr.contains(r#"href="https://github.com/o/r/blob/head1/notes.txt#L6-L39""#),
            "{with_pr}"
        );
        assert!(
            with_pr.contains("⋯ 34 unchanged lines · line 40 ↗"),
            "{with_pr}"
        );
        // Without a pull request, there is nothing to link to.
        let local = html(None);
        assert!(local.contains("↑ 2 unchanged lines"), "{local}");
        assert!(
            local.contains(r#"<span class="ln skip">⋯ line 40</span>"#),
            "{local}"
        );
        assert!(!local.contains("github.com"), "{local}");
    }

    #[test]
    fn import_summaries_name_what_changed() {
        let list = |names: &str| names.split(' ').map(str::to_string).collect::<Vec<_>>();
        let mut s = model::ImportSummary::default();
        assert_eq!(
            imports_summary(&s),
            "Imports: the same names, written differently"
        );
        s.added = list("Foo Bar");
        s.removed = list("Baz");
        s.repathed = vec![("Qux".into(), "super::a".into())];
        assert_eq!(
            imports_summary(&s).replace("<wbr>", ""),
            "Imports: <code>Foo</code> and <code>Bar</code> added; <code>Baz</code> removed; \
             <code>Qux</code> now from <code>super::a</code>"
        );
        s = Default::default();
        s.added = list("A B C D E F");
        let html = imports_summary(&s);
        assert!(html.ends_with("<code>D</code> and 2 more added"), "{html}");
    }

    #[test]
    fn gaps_of_a_removed_file_have_the_numbers_of_its_lines() {
        let l = |t: char, s: &str| SourceLine(t, s.into());
        let hunks = [
            l('@', "27 1"),
            l('-', "// one"),
            l('@', "86 1"),
            l('-', "// two"),
        ];
        let d = Data::new(model::Output {
            meta: Default::default(),
            crates: Vec::new(),
            items: Default::default(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        let html = hunks_html(&d, &hunks, "text");
        assert!(html.contains("⋯ line 86</span>"), "{html}");
        assert!(!html.contains("line 1<"), "{html}");
    }

    #[test]
    fn untracked_files_outside_the_analysis_are_listed_by_path() {
        let file = |path: &str, analyzed: bool| ChangedFile {
            path: path.into(),
            status: Status::Added,
            lang: if analyzed { "rust" } else { "text" }.into(),
            analyzed,
            outside_items: 1,
            added: 1,
            hunks: vec![SourceLine('@', "1 1".into()), SourceLine('+', "x".into())],
            ..Default::default()
        };
        let mut out = model::Output {
            meta: Default::default(),
            crates: Vec::new(),
            items: Default::default(),
            files: vec![file("notes.txt", false), file("src/env.rs", true)],
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        };
        out.meta.stage = Some(Default::default());
        let d = Data::new(out);
        let html = other_files_html(&d);
        // The new module: a card with the others, before the list.
        let module = html.find(r#"data-file="src/env.rs""#).unwrap();
        let list = html.find("Untracked files").unwrap();
        assert!(module < list, "{html}");
        assert!(html.contains(">untracked</span>"), "{html}");
        // The other file: one line, its diff made once shown.
        assert!(html[list..].contains(r#"class="ientry file loose" data-file="notes.txt""#));
        assert!(html.contains(r#"data-lazy-file="notes.txt""#));
        assert!(!html[list..].contains("ln add"), "{html}");
    }

    #[test]
    fn version_bumps() {
        assert_eq!(bump("1.0.200", "1.0.210", true).1, "");
        assert_eq!(bump("1.4.0", "2.0.0", true).1, "breaking");
        assert_eq!(bump("0.3.9", "0.4.0", true).1, "breaking");
        assert_eq!(bump("0.3.9", "0.3.10", true).1, "");
        assert_eq!(bump("0.0.3", "0.0.4", true).1, "breaking");
        assert_eq!(bump("2.31.0", "2.32.0", false).1, "minor");
        assert_eq!(bump("1.2.0", "1.1.9", true).1, "downgrade");
        assert_eq!(
            bump("1.0.0-rc.1", "1.0.0", true).1,
            "release of the pre-release"
        );
    }

    /// A changed file with its line diff, as the analysis makes it.
    fn changed(path: &str, lang: &str, old: &str, new: &str) -> ChangedFile {
        let side = |t: &str| crate::since::Side {
            lines: t.lines().map(str::to_string).collect(),
            start: 1,
            nos: Vec::new(),
        };
        ChangedFile {
            path: path.into(),
            status: Status::Changed,
            lang: lang.into(),
            hunks: crate::since::interdiff(&side(old), &side(new)),
            ..Default::default()
        }
    }

    fn keys(list: &[crate::review::Hunk]) -> Vec<(&str, &str, &[usize], &[usize])> {
        list.iter()
            .map(|h| (h.key.as_str(), h.name.as_str(), &h.old[..], &h.new[..]))
            .collect()
    }

    #[test]
    fn identical_manifest_changes_share_a_card() {
        let lints = |path: &str, before: &str| ChangedFile {
            manifest: vec![ManifestChange {
                section: "lints".into(),
                name: "workspace".into(),
                old: None,
                new: Some("true".into()),
                keys: Vec::new(),
                defaults: None,
            }],
            ..changed(
                path,
                "toml",
                &format!("[package]\nname = \"x\"\n{before}"),
                &format!("[package]\nname = \"x\"\n{before}\n[lints]\nworkspace = true\n"),
            )
        };
        let other = ChangedFile {
            manifest: vec![ManifestChange {
                section: "dependencies".into(),
                name: "serde".into(),
                old: None,
                new: Some("\"1\"".into()),
                keys: Vec::new(),
                defaults: None,
            }],
            ..changed(
                "c/Cargo.toml",
                "toml",
                "[package]\n",
                "[package]\nserde = \"1\"\n",
            )
        };
        let out = model::Output {
            meta: Default::default(),
            crates: Vec::new(),
            items: Default::default(),
            files: vec![
                lints("a/Cargo.toml", "edition = \"2024\"\n"),
                other,
                // Other context and line numbers: still the same change.
                lints("b/Cargo.toml", "\n[features]\ndefault = []\n"),
            ],
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        };
        let d = Data::new(out);
        let groups: Vec<Vec<&str>> = same_edits(&d, &d.out.files)
            .iter()
            .map(|g| g.iter().map(|f| f.path.as_str()).collect())
            .collect();
        assert_eq!(
            groups,
            [vec!["a/Cargo.toml", "b/Cargo.toml"], vec!["c/Cargo.toml"]]
        );
        crate::review::set_for_test(&d, &[]);
        let html = manifests_html(&d);
        assert!(html.contains("Same change in 2 files"), "{html}");
        assert!(
            html.contains(r#"<li data-same-file="b/Cargo.toml">"#),
            "{html}"
        );
        assert!(html.contains(r#"data-file="c/Cargo.toml""#), "{html}");
        assert!(!html.contains(r#"data-file="b/Cargo.toml""#), "{html}");
        // Each file's own line diff.
        for path in ["a/Cargo.toml", "b/Cargo.toml"] {
            let h = format!(r#"<div class="same-diff-h"><code>{path}</code></div>"#);
            assert!(html.contains(&h), "{html}");
        }
        // One set of buttons, for both files.
        assert!(html.contains("All 2 files:"), "{html}");
        let card = &html[..html.find(r#"data-file="c/Cargo.toml""#).unwrap()];
        assert_eq!(card.matches("data-rv-act=\"approve\"").count(), 1, "{html}");
        assert_eq!(
            crate::review::same_files("file:a/Cargo.toml"),
            ["file:b/Cargo.toml"]
        );
        // Once the first is reviewed, the card's buttons are the other's.
        crate::review::set_for_test(
            &d,
            &[("file:a/Cargo.toml", crate::review::Verdict::Approve)],
        );
        let html = manifests_html(&d);
        assert!(html.contains(r#"data-rv="file:b/Cargo.toml""#), "{html}");
        assert!(
            html.contains(r#"<code class="rv-it done" data-rv-it="file:a/Cargo.toml">"#),
            "{html}"
        );
    }

    #[test]
    fn manifest_table_entries_show_their_changed_keys() {
        let bump = |name: &str| ManifestChange {
            section: "workspace.dependencies".into(),
            name: name.into(),
            old: Some(format!("{{ path = \"{name}\", version = \"=1.1.0\" }}")),
            new: Some(format!("{{ path = \"{name}\", version = \"=1.2.0\" }}")),
            keys: vec![ManifestKeyChange {
                key: "version".into(),
                old: Some("\"=1.1.0\"".into()),
                new: Some("\"=1.2.0\"".into()),
                ..Default::default()
            }],
            defaults: None,
        };
        let html = manifest_html(&[bump("a"), bump("b"), bump("c")], (false, false));
        // Each entry keeps its own row and name.
        assert_eq!(html.matches("<tr class=\"m-chg\"").count(), 3);
        assert!(html.contains("<code>b</code>"));
        assert!(html.contains(r#"version = </span><span class="str">&quot;=1.2.0&quot;</span>"#));
        assert!(!html.contains("path ="));
    }

    #[test]
    fn default_features_turned_off_list_what_is_lost() {
        let d = |off: bool, features: Option<&[&str]>| model::DefaultFeatures {
            off,
            found: "toml 1.2.2".into(),
            features: features.map(|f| f.iter().map(|s| s.to_string()).collect()),
        };
        let off = defaults_note(&d(true, Some(&["std", "display"])));
        assert!(off.contains("no longer enabled:</span> <code>std</code>, <code>display</code>"));
        assert!(off.contains("(toml 1.2.2)"));
        assert!(defaults_note(&d(false, Some(&["std"]))).contains("now enabled:"));
        assert!(defaults_note(&d(true, None)).contains("unknown"));
        // The note is a row of the entry.
        let entry = ManifestChange {
            section: "dependencies".into(),
            name: "toml".into(),
            old: Some("\"1\"".into()),
            new: Some("{ default-features = false, version = \"1\" }".into()),
            keys: Vec::new(),
            defaults: Some(d(true, Some(&["std"]))),
        };
        let html = manifest_html(&[entry], (false, false));
        assert_eq!(html.matches(r#"<tr class="m-chg mf-cont">"#).count(), 1);
        assert!(html.contains(r#"<td colspan="2" class="mf-note">"#));
    }

    #[test]
    fn a_key_listed_by_item_is_named_in_the_name_column() {
        let tokio = ManifestChange {
            section: "dependencies".into(),
            name: "tokio".into(),
            old: Some("…".into()),
            new: Some("…".into()),
            keys: vec![ManifestKeyChange {
                key: "features".into(),
                items: vec![
                    model::ArrayItem::Added("\"time\"".into()),
                    model::ArrayItem::Same(2),
                ],
                unordered: "features".into(),
                ..Default::default()
            }],
            defaults: None,
        };
        let html = manifest_html(&[tokio], (false, false));
        assert!(html.contains(
            r#"<td class="mf-name"><code>tokio</code><code class="mf-sub">.features</code></td><td class="mf-old mf-item"></td>"#
        ));
        assert!(!html.contains("mf-key"));
    }

    #[test]
    fn unordered_arrays_count_their_unchanged_items_at_the_end() {
        use model::ArrayItem::{Added, Removed, Same};
        let rows = array_rows(
            &[Removed("\"x\"".into()), Added("\"y\"".into()), Same(80)],
            "members",
        );
        // `x` and `y` are unrelated: a row each, then the count.
        assert_eq!(rows.len(), 3);
        assert!(
            rows[0].contains("<del>") && rows[0].ends_with(r#"<td class="mf-new mf-item"></td>"#)
        );
        assert!(rows[1].starts_with(r#"<td class="mf-old mf-item"></td>"#));
        assert!(rows[2].contains(">80 unchanged members</td>"));
        assert!(
            array_rows(&[Added("1".into()), Same(1)], "categories")[1]
                .contains(">1 unchanged category</td>")
        );
        // Only the order changed.
        assert!(
            array_rows(&[Same(3)], "features")[0]
                .contains(">3 unchanged features, in another order</td>")
        );
    }

    #[test]
    fn long_arrays_show_only_their_changed_items() {
        use model::ArrayItem::{Added, Removed, Same};
        let members = ManifestChange {
            section: "workspace".into(),
            name: "members".into(),
            old: Some("[…]".into()),
            new: Some("[…]".into()),
            keys: vec![ManifestKeyChange {
                items: vec![
                    Same(18),
                    Added("\"c\"".into()),
                    Same(1),
                    Removed("\"x\"".into()),
                    Added("\"y\"".into()),
                    Added("\"z\"".into()),
                ],
                ..Default::default()
            }],
            defaults: None,
        };
        let html = manifest_html(&[members], (false, false));
        // The columns, the section, then one row per changed item and one
        // per run of unchanged ones; `x` beside the `y` that took its
        // place, `z` alone. The rows after the first carry on its bar.
        assert_eq!(html.matches("<tr").count(), 7);
        assert_eq!(html.matches(r#"<tr class="m-chg mf-cont">"#).count(), 4);
        assert!(html.contains("18 unchanged items</td>"));
        assert!(html.contains("1 unchanged item</td>"));
        let row = |old: &str, new: &str| {
            let cell = |sign: &str, v: &str, del: bool| {
                if v.is_empty() {
                    return String::new();
                }
                let v = format!(r#"<span class="str">&quot;{v}&quot;</span>"#);
                let v = if del { format!("<del>{v}</del>") } else { v };
                format!(r#"<code><span class="mf-sg">{sign}</span>{v}</code>"#)
            };
            format!(
                r#"<td class="mf-old mf-item">{}</td><td class="mf-new mf-item">{}</td>"#,
                cell("-", old, true),
                cell("+", new, false)
            )
        };
        assert!(html.contains(&row("", "c")));
        assert!(html.contains(&row("x", "y")));
        assert!(html.contains(&row("", "z")));
    }

    #[test]
    fn manifest_sections_are_in_the_usual_order() {
        let entry = |section: &str, name: &str| ManifestChange {
            section: section.into(),
            name: name.into(),
            new: Some("\"1\"".into()),
            ..Default::default()
        };
        let entries = [
            entry("build-dependencies", "cc"),
            entry("dependencies", "log"),
            entry("dev-dependencies", "proptest"),
            entry("features", "std"),
            entry("package", "edition"),
            entry("package", "name"),
            entry("package", "rust-version"),
            entry("package", "version"),
            entry("patch.crates-io", "log"),
            entry("target.'cfg(unix)'.dependencies", "libc"),
            entry("target.'cfg(windows)'.dependencies", "windows-sys"),
            entry("target.'cfg(windows)'.build-dependencies", "winres"),
            entry("workspace", "members"),
            entry("workspace.dependencies", "log"),
        ];
        let html = manifest_html(&entries, (false, false));
        // Only the marked version gets the release tag.
        assert!(!html.contains("rel-tag"));
        let marked = manifest_html(&entries, (true, false));
        assert_eq!(marked.matches("rel-tag").count(), 1);
        assert!(marked.contains(&format!("<code>version</code>{}", crate::release::ROW_TAG)));
        let sections: Vec<&str> = html
            .split("class=\"mf-sec\">[")
            .skip(1)
            .map(|s| s.split_once("]</th>").unwrap().0)
            .collect();
        assert_eq!(
            sections,
            [
                "workspace",
                "workspace.dependencies",
                "package",
                "dependencies",
                "dev-dependencies",
                "build-dependencies",
                "target.'cfg(unix)'.dependencies",
                "target.'cfg(windows)'.dependencies",
                "target.'cfg(windows)'.build-dependencies",
                "features",
                "patch.crates-io",
            ]
        );
        let package = html.split("[package]").nth(1).unwrap();
        let package = package.split("[dependencies]").next().unwrap();
        let keys: Vec<&str> = package
            .split("<td class=\"mf-name\"><code>")
            .skip(1)
            .map(|s| s.split_once("</code>").unwrap().0)
            .collect();
        assert_eq!(keys, ["name", "version", "edition", "rust-version"]);
    }

    #[test]
    fn markdown_hunks_are_sections() {
        let old = "Intro.\n\n# A\n\nalpha\n\n# B\n\nbeta\n";
        let new = "Intro.\n\n# A\n\nalpha2\n\n# B\n\nbeta2\n";
        let mut f = changed("README.md", "markdown", old, new);
        f.old_text = Some(old.into());
        f.new_text = Some(new.into());
        let h = review_hunks(&f);
        assert_eq!(
            keys(&h),
            [
                ("sec:A", "section A", &[5][..], &[5][..]),
                ("sec:B", "section B", &[9][..], &[9][..]),
            ]
        );
        // A later push changes the intro and moves both sections down:
        // they keep their ids, so their marks stay.
        let later = format!("Intro,\nlonger.\n{}", &new["Intro.\n".len()..]);
        let mut g = changed("README.md", "markdown", old, &later);
        g.old_text = Some(old.into());
        g.new_text = Some(later);
        let h2 = review_hunks(&g);
        assert_eq!(h2.len(), 3);
        assert_eq!(h2[1].id, h[0].id);
        assert_eq!(h2[2].id, h[1].id);
        assert_eq!(h2[2].new, [10]);
    }

    #[test]
    fn other_files_are_reviewed_by_the_hunks_of_their_diff() {
        let old: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let new = old
            .replace("line 3\n", "line three\n")
            .replace("line 25\n", "line 25\nline 25b\n");
        let f = changed("notes.txt", "text", &old, &new);
        let h = review_hunks(&f);
        assert_eq!(
            keys(&h),
            [
                ("lines:0", "line 3", &[3][..], &[3][..]),
                ("lines:1", "line 26", &[][..], &[26][..]),
            ]
        );
        assert!(h[0].id.starts_with("file:notes.txt#"));
        // One change: the file's own verdict is enough.
        let one = changed("notes.txt", "text", &old, &old.replace("line 3\n", "x\n"));
        assert!(review_hunks(&one).is_empty());
        // Added files have no hunks.
        let mut added = f.clone();
        added.status = Status::Added;
        assert!(review_hunks(&added).is_empty());
    }

    #[test]
    fn brackets_of_changed_blocks_link_to_their_partners_per_side_and_hunk() {
        let lines: Vec<SourceLine> = [
            ('@', "1 1"),
            (' ', "fn f() {"),
            ('-', "    if a {"),
            ('-', "        g();"),
            ('-', "    }"),
            ('+', "    g();"),
            (' ', "}"),
            ('@', "9 7"),
            ('+', "fn h() {"),
            ('+', "}"),
        ]
        .into_iter()
        .map(|(c, l)| SourceLine(c, l.into()))
        .collect();
        let mut codes: Vec<String> = lines.iter().map(|l| l.1.clone()).collect();
        link_brackets(&lines, &mut codes);
        let rail = |class: &str, at: usize| {
            format!(r#"<span class="rail {class}" style="--rail-at: {at}ch"></span>"#)
        };
        // The removed `if` block's braces, with a rail beside its lines;
        // `f`'s are unchanged on both sides, and `g()` is on one line.
        assert_eq!(codes[1], "fn f() {");
        assert_eq!(
            codes[2],
            rail("del first", 4) + r#"    if a <b class="br" data-br="o1-0">{</b>"#
        );
        assert_eq!(codes[3], rail("del", 4) + "        g();");
        assert_eq!(
            codes[4],
            rail("del last", 4) + r#"    <b class="br" data-br="o1-0">}</b>"#
        );
        assert_eq!(codes[5], "    g();");
        // The next hunk has ids of its own. Its block is only added, with
        // no removed line in it, so its rail is the lighter kind.
        assert_eq!(
            codes[8],
            rail("add only first", 0) + r#"fn h() <b class="br" data-br="n2-0">{</b>"#
        );
        assert_eq!(
            codes[9],
            rail("add only last", 0) + r#"<b class="br" data-br="n2-0">}</b>"#
        );
    }

    #[test]
    fn the_line_diff_names_its_hunks() {
        let old: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let new = old
            .replace("line 3\n", "line three\n")
            .replace("line 25\n", "line 25\nline 25b\n");
        let f = changed("notes.txt", "text", &old, &new);
        crate::review::set_hunks_for_test(&f.path, review_hunks(&f));
        assert_eq!(
            line_hunks_label(&f.path).as_deref(),
            Some("changes 1 and 2 of 2")
        );
        let mut h = review_hunks(&f);
        h[0].key = "part:0".into();
        crate::review::set_hunks_for_test(&f.path, h);
        assert_eq!(line_hunks_label(&f.path).as_deref(), Some("change 2 of 2"));
        crate::review::set_hunks_for_test(&f.path, Vec::new());
        assert_eq!(line_hunks_label(&f.path), None);
    }

    #[test]
    fn boxes_hold_their_lines_and_the_rest_are_line_hunks() {
        // A YAML file whose `on` key is a box; the change at line 20 is in
        // no box.
        let old: String = (1..=30).map(|i| format!("k{i}: {i}\n")).collect();
        let new = old
            .replace("k2: 2\n", "k2: 3\n")
            .replace("k20: 20\n", "k20: x\n");
        let mut f = changed("ci.yml", "yaml", &old, &new);
        f.parts = vec![PartChange {
            name: "k2".into(),
            kind: "key".into(),
            status: Status::Changed,
            line: 2,
            lines: vec![
                SourceLine('@', "2 2".into()),
                SourceLine('-', "k2: 2".into()),
                SourceLine('+', "k2: 3".into()),
            ],
            ..Default::default()
        }];
        let h = review_hunks(&f);
        assert_eq!(
            keys(&h),
            [
                ("part:0", "key k2", &[2][..], &[2][..]),
                ("lines:1", "line 20", &[20][..], &[20][..]),
            ]
        );
    }

    #[test]
    fn markdown_sections_follow_headings_outside_fences() {
        let md = "Intro.\n\n# Usage\n\nRun it.\n\n```sh\n# not a heading\n```\n\n## Flags\n\nSome.\n\nTitle\n=====\n\nText.\n";
        let s = sections(md);
        let keys: Vec<&str> = s.iter().map(|x| x.key.as_str()).collect();
        assert_eq!(keys, ["", "Usage", "Usage › Flags", "Title"]);
        assert!(s[1].text.contains("# not a heading"));
        let spans: Vec<(usize, usize)> = s.iter().map(|x| (x.first, x.last)).collect();
        assert_eq!(spans, [(1, 2), (3, 10), (11, 14), (15, 18)]);
    }

    #[test]
    fn small_new_yaml_keys_start_open_and_long_ones_list_their_children() {
        let d = Data::new(model::Output {
            meta: Default::default(),
            crates: Vec::new(),
            items: Default::default(),
            files: Vec::new(),
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        });
        let part = |status: Status, extra: usize| {
            let tag = if status == Status::Removed { '-' } else { '+' };
            let mut lines = vec![
                SourceLine('@', "1 1".into()),
                SourceLine(tag, "inputs:".into()),
                SourceLine(tag, "  data: source/value".into()),
            ];
            lines.extend((0..extra).map(|k| SourceLine(tag, format!("  more{k}: x"))));
            PartChange {
                name: "inputs".into(),
                kind: "key".into(),
                status,
                sig: "inputs:".into(),
                line: 1,
                lines,
                ..Default::default()
            }
        };
        let html = |c: PartChange| parts_html(&d, "flow.yml", &[c], "yaml");
        // Small: the source is open and shows it all, without a summary.
        let small = html(part(Status::Added, 0));
        assert!(small.contains(r#"<details class="src " open>"#), "{small}");
        assert!(!small.contains("yaml-sum"), "{small}");
        // Long: closed, with the summary above it.
        let long = html(part(Status::Added, 19));
        assert!(long.contains(r#"<details class="src " >"#), "{long}");
        assert!(long.contains("yaml-sum"), "{long}");
        assert!(long.find("yaml-sum") < long.find("<details"), "{long}");
        // A removed key stays closed, so its summary shows at any size.
        let removed = html(part(Status::Removed, 0));
        assert!(removed.contains(r#"<details class="src " >"#), "{removed}");
        assert!(removed.contains("yaml-sum"), "{removed}");
        // Other languages keep new parts closed and have no summary.
        let py = parts_html(&d, "a.py", &[part(Status::Added, 0)], "python");
        assert!(py.contains(r#"<details class="src " >"#), "{py}");
        assert!(!py.contains("yaml-sum"), "{py}");
    }
}
