//! Version changes of the packages that a release can follow: on some
//! projects, a new version in `Cargo.toml` triggers a release (with
//! release-plz, for example), so the overview names them at the top.

use crate::code::esc;
use crate::data::Data;
use model::{ChangedFile, VersionChange};

/// The version changes that may trigger a release: those of packages that
/// may be published, and of the package at the top of the analyzed
/// directory (an application with `publish = false` may still be released
/// on its own). Other unpublished packages, such as examples or test
/// helpers in a workspace, are left out.
pub fn flagged(d: &Data) -> impl Iterator<Item = &VersionChange> {
    d.out
        .meta
        .version_changes
        .iter()
        .filter(|v| v.publish || v.manifest == "Cargo.toml")
}

/// The changed manifest that sets the workspace's version
/// (`[workspace.package] version`), if the PR changes it.
fn workspace_manifest(d: &Data) -> Option<&ChangedFile> {
    d.out.files.iter().find(|f| {
        f.manifest
            .iter()
            .any(|e| e.section == "workspace.package" && e.name == "version")
    })
}

/// Which `version` rows of a changed manifest to mark: its `[package]`
/// one, and its `[workspace.package]` one.
pub fn marked_rows(d: &Data, path: &str) -> (bool, bool) {
    let package = flagged(d).any(|v| !v.workspace && v.manifest == path);
    let workspace =
        flagged(d).any(|v| v.workspace) && workspace_manifest(d).is_some_and(|f| f.path == path);
    (package, workspace)
}

/// The mark on a manifest's `version` row.
pub const ROW_TAG: &str = r#"<span class="rel-tag" title="A new version of a package that may be released: on some projects, merging it triggers the release">⚑ release</span>"#;

/// A link to a changed file's card, around `label`.
fn file_link(path: &str, label: &str) -> String {
    format!(
        r#"<a data-goto-file="{}"{}>{label}</a>"#,
        esc(path),
        crate::nav::file_href(path)
    )
}

/// `old → new`, with the update's label when it is breaking or lowers
/// the version.
fn versions_html(old: &str, new: &str) -> String {
    format!(
        "<code>{}</code> → <code>{}</code>{}",
        esc(old),
        esc(new),
        match crate::files::bump_html(old, new, true) {
            s if s.is_empty() => s,
            s => format!(" {s}"),
        }
    )
}

/// The box at the top of the overview that lists the new versions, one
/// row per package and one for the packages that take the workspace's
/// version. Empty without any.
pub fn overview_html(d: &Data) -> String {
    let changes: Vec<&VersionChange> = flagged(d).collect();
    if changes.is_empty() {
        return String::new();
    }
    let has_file = |path: &str| d.out.files.iter().any(|f| f.path == path);
    let package = |v: &VersionChange| {
        let name = format!("<code>{}</code>", esc(&v.package));
        if v.workspace || !has_file(&v.manifest) {
            name
        } else {
            file_link(&v.manifest, &name)
        }
    };
    let mut rows = Vec::new();
    // The packages that take the workspace's version, grouped by their
    // versions (one group, unless a package only starts or stops taking
    // it).
    let mut groups: Vec<((&str, &str), Vec<&VersionChange>)> = Vec::new();
    for v in changes.iter().filter(|v| v.workspace) {
        let key = (v.base.as_str(), v.head.as_str());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(v),
            None => groups.push((key, vec![v])),
        }
    }
    for ((old, new), list) in groups {
        let label = match workspace_manifest(d) {
            Some(f) => file_link(&f.path, "Workspace version"),
            None => "Workspace version".to_string(),
        };
        let names: Vec<String> = list.iter().map(|v| package(v)).collect();
        rows.push(format!(
            r#"<li>{label} {} <span class="dim">for {} package{}: {}</span></li>"#,
            versions_html(old, new),
            names.len(),
            if names.len() == 1 { "" } else { "s" },
            names.join(", ")
        ));
    }
    for v in changes.iter().filter(|v| !v.workspace) {
        rows.push(format!(
            "<li>{} {}</li>",
            package(v),
            versions_html(&v.base, &v.head)
        ));
    }
    let n = changes.len();
    format!(
        r#"<section class="release-box"><h2><span class="rel-sign">⚑</span> New version <span class="h-note">{n} package{} · may trigger a release</span> {}</h2><ul class="rel-list">{}</ul></section>"#,
        if n == 1 { "" } else { "s" },
        crate::help::html(
            "The PR changes the version of these packages in their Cargo.toml. On projects that release new versions automatically (with release-plz, for example), merging it publishes them. Listed are the packages that may be published (no publish = false) and the package at the top of the analyzed directory; other unpublished packages are left out."
        ),
        rows.join("")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{ManifestChange, Meta, Output};

    fn change(package: &str, manifest: &str, publish: bool, workspace: bool) -> VersionChange {
        VersionChange {
            package: package.into(),
            manifest: manifest.into(),
            base: "0.4.1".into(),
            head: "0.5.0".into(),
            publish,
            workspace,
        }
    }

    fn data(changes: Vec<VersionChange>, files: Vec<ChangedFile>) -> Data {
        Data::new(Output {
            meta: Meta {
                version_changes: changes,
                ..Default::default()
            },
            crates: Vec::new(),
            items: Default::default(),
            files,
            externals: Default::default(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn manifest(path: &str, section: &str) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            manifest: vec![ManifestChange {
                section: section.into(),
                name: "version".into(),
                old: Some("\"0.4.1\"".into()),
                new: Some("\"0.5.0\"".into()),
                keys: Vec::new(),
                defaults: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn published_and_root_packages_are_flagged() {
        let d = data(
            vec![
                change("app", "Cargo.toml", false, false),
                change("core", "core/Cargo.toml", true, false),
                change("example", "examples/demo/Cargo.toml", false, false),
            ],
            Vec::new(),
        );
        let names: Vec<&str> = flagged(&d).map(|v| v.package.as_str()).collect();
        assert_eq!(names, ["app", "core"]);
        assert_eq!(overview_html(&data(Vec::new(), Vec::new())), "");
    }

    #[test]
    fn packages_with_the_workspace_version_share_a_row() {
        let d = data(
            vec![
                change("a", "a/Cargo.toml", true, true),
                change("b", "b/Cargo.toml", true, true),
                change("tool", "tool/Cargo.toml", true, false),
            ],
            vec![
                manifest("Cargo.toml", "workspace.package"),
                manifest("tool/Cargo.toml", "package"),
            ],
        );
        let html = overview_html(&d);
        assert!(html.contains("3 packages"), "{html}");
        assert_eq!(html.matches("<li>").count(), 2, "{html}");
        assert!(html.contains(r#"<a data-goto-file="Cargo.toml""#), "{html}");
        assert!(html.contains(">Workspace version</a>"), "{html}");
        assert!(html.contains("for 2 packages: <code>a</code>, <code>b</code>"));
        assert!(html.contains("<code>0.4.1</code> → <code>0.5.0</code>"));
        assert!(html.contains(r#"<span class="lk-bump lk-major">breaking</span>"#));
        // The workspace's row on the root manifest, the package's on its
        // own.
        assert_eq!(marked_rows(&d, "Cargo.toml"), (false, true));
        assert_eq!(marked_rows(&d, "tool/Cargo.toml"), (true, false));
        assert_eq!(marked_rows(&d, "a/Cargo.toml"), (false, false));
    }
}
