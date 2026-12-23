//! Every file a PR changes, with a line diff, and structured changes where
//! the format is understood (`Cargo.toml`, lock files, Python, JavaScript,
//! YAML, CSS, Markdown).

use crate::imports::Imports;
use crate::parts::{Def, Span, compare_defs, rust_outline};
use model::{
    ChangedFile, HeldKind, HeldLines, ImportChange, ImportSummary, ManifestChange,
    ManifestKeyChange, PartChange, SourceLine, Status,
};
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Files larger than this are listed, but not diffed.
const MAX_BYTES: u64 = 1 << 20;
/// Lines of context around changes.
const CONTEXT: usize = 3;

/// Directories of build output and downloaded packages. A plain directory
/// usually has them; they are neither copied nor listed (see
/// [`changed_files`]).
pub const BUILD_DIRS: &[&str] = &["target", "node_modules"];

/// All regular files and symlinks under `root`, by path relative to it,
/// except version control data and directories named in `skip`. Symlinks
/// are not followed.
fn files(root: &Path, skip: &[&str]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    fn walk(root: &Path, dir: &Path, skip: &[&str], out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(ty) = e.file_type() else { continue };
            let name = e.file_name();
            if name == ".git" {
                continue;
            }
            if ty.is_dir() {
                if !name.to_str().is_some_and(|n| skip.contains(&n)) {
                    walk(root, &path, skip, out);
                }
            } else if (ty.is_file() || ty.is_symlink())
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(root, root, skip, &mut out);
    out
}

fn lang(path: &str, binary: bool) -> &'static str {
    if binary {
        return "binary";
    }
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "css" => "css",
        _ => "text",
    }
}

/// Why a file counts as generated or vendored: by its name, its directory,
/// or a marker in its first lines.
fn generated(path: &str, text: Option<&str>) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let locks = [
        "Cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "poetry.lock",
        "Pipfile.lock",
        "uv.lock",
        "go.sum",
        "Gemfile.lock",
        "composer.lock",
    ];
    if locks.contains(&name) {
        return Some("lock file".into());
    }
    if path
        .split('/')
        .any(|d| matches!(d, "vendor" | "third_party" | "node_modules"))
    {
        return Some("vendored".into());
    }
    if name.ends_with(".min.js") || name.ends_with(".min.css") {
        return Some("minified".into());
    }
    let head: String = text?.lines().take(5).collect::<Vec<_>>().join("\n");
    let lower = head.to_lowercase();
    if lower.contains("@generated") || lower.contains("do not edit") {
        return Some("marked as generated".into());
    }
    None
}

/// Changed lines with context, in hunks that start with an `@` line
/// holding "old_line new_line" (1-based).
fn hunks(old: &str, new: &str) -> (Vec<SourceLine>, u32, u32) {
    let diff = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for group in diff.grouped_ops(CONTEXT) {
        let first = &group[0];
        out.push(SourceLine(
            '@',
            format!(
                "{} {}",
                first.old_range().start + 1,
                first.new_range().start + 1
            ),
        ));
        for op in &group {
            for c in diff.iter_changes(op) {
                let tag = match c.tag() {
                    ChangeTag::Equal => ' ',
                    ChangeTag::Insert => {
                        added += 1;
                        '+'
                    }
                    ChangeTag::Delete => {
                        removed += 1;
                        '-'
                    }
                };
                out.push(SourceLine(
                    tag,
                    c.value().trim_end_matches(['\n', '\r']).to_string(),
                ));
            }
        }
    }
    (out, added, removed)
}

/// Like [`hunks`], but with the given lines (1-based) of each version
/// never paired with a line of the other: those that the items' diffs show
/// as removed or added. For `stage` pages, so that the lines that the file
/// shows (outside items) agree with the items' and none is in both. A
/// diff of the whole file can pair a function's closing `}` with the one
/// of the `impl` before it, which the item's diff keeps, and then show a
/// `}` as added that the items don't: staging or unstaging both would
/// leave one `}` too many or too few.
pub fn hunks_apart(
    old: &str,
    new: &str,
    old_apart: &BTreeSet<usize>,
    new_apart: &BTreeSet<usize>,
) -> Vec<SourceLine> {
    let lines = |text: &str| -> Vec<String> {
        text.split_inclusive('\n')
            .map(|l| l.trim_end_matches(['\n', '\r']).to_string())
            .collect()
    };
    let (a, b) = (lines(old), lines(new));
    // NUL ends no line of a text file that the page shows line by line.
    let key = |list: &[String], apart: &BTreeSet<usize>, side: char| -> Vec<String> {
        list.iter()
            .enumerate()
            .map(|(i, l)| match apart.contains(&(i + 1)) {
                true => format!("\0{side}{i}"),
                false => l.clone(),
            })
            .collect()
    };
    let (ka, kb) = (key(&a, old_apart, '-'), key(&b, new_apart, '+'));
    let ops = similar::capture_diff_slices(similar::Algorithm::Myers, &ka, &kb);
    let mut out = Vec::new();
    for group in similar::group_diff_ops(ops, CONTEXT) {
        let first = &group[0];
        out.push(SourceLine(
            '@',
            format!(
                "{} {}",
                first.old_range().start + 1,
                first.new_range().start + 1
            ),
        ));
        for op in &group {
            let (tag, old_range, new_range) = op.as_tag_tuple();
            match tag {
                similar::DiffTag::Equal => {
                    out.extend(old_range.map(|i| SourceLine(' ', a[i].clone())));
                }
                _ => {
                    out.extend(old_range.map(|i| SourceLine('-', a[i].clone())));
                    out.extend(new_range.map(|i| SourceLine('+', b[i].clone())));
                }
            }
        }
    }
    out
}

/// The line numbers of the added lines (in the new version) and of the
/// removed lines (in the old one) of a file's hunks.
pub fn changed_lines(hunks: &[SourceLine]) -> (Vec<u32>, Vec<u32>) {
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let (mut o, mut n) = (0u32, 0u32);
    for l in hunks {
        match l.0 {
            '@' => {
                let mut it = l.1.split(' ').filter_map(|x| x.parse::<u32>().ok());
                o = it.next().unwrap_or(1);
                n = it.next().unwrap_or(1);
            }
            '+' => {
                added.push(n);
                n += 1;
            }
            '-' => {
                removed.push(o);
                o += 1;
            }
            _ => {
                o += 1;
                n += 1;
            }
        }
    }
    (added, removed)
}

/// Text of a file, if it is text and not too large. `Err` means binary.
/// A symlink reads as the path it points to; it is never followed.
fn read(path: &Path) -> Result<Option<String>, ()> {
    if let Ok(target) = std::fs::read_link(path) {
        return Ok(Some(format!("symbolic link to {}\n", target.display())));
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if meta.len() > MAX_BYTES {
        return Ok(None);
    }
    let bytes = std::fs::read(path).map_err(|_| ())?;
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Err(());
    }
    String::from_utf8(bytes).map(Some).map_err(|_| ())
}

/// Hash of one side of a changed file (see `ChangedFile::new_hash`): of
/// its bytes, or of the path a symlink points to. Empty without the file.
fn side_hash(present: bool, path: &Path) -> String {
    if !present {
        return String::new();
    }
    match std::fs::read_link(path) {
        Ok(target) => model::content_hash(format!("symlink {}", target.display()).as_bytes()),
        Err(_) => std::fs::read(path)
            .map(|b| model::content_hash(&b))
            .unwrap_or_default(),
    }
}

/// The files that differ between two trees, leaving out directories named
/// in `skip`.
pub fn changed_files(base: &Path, head: &Path, skip: &[&str]) -> Vec<ChangedFile> {
    let (a, b) = (files(base, skip), files(head, skip));
    let mut out = Vec::new();
    for path in a.union(&b) {
        let (pa, pb) = (base.join(path), head.join(path));
        let status = match (a.contains(path), b.contains(path)) {
            (true, true) => {
                let same = match (std::fs::read_link(&pa), std::fs::read_link(&pb)) {
                    (Ok(x), Ok(y)) => x == y,
                    (Err(_), Err(_)) => std::fs::read(&pa).ok() == std::fs::read(&pb).ok(),
                    _ => false,
                };
                if same {
                    continue;
                }
                Status::Changed
            }
            (false, true) => Status::Added,
            _ => Status::Removed,
        };
        let read_side = |present: bool, p: &Path| {
            if present {
                read(p)
            } else {
                Ok(Some(String::new()))
            }
        };
        let (ta, tb) = (
            read_side(a.contains(path), &pa),
            read_side(b.contains(path), &pb),
        );
        let binary = ta.is_err() || tb.is_err();
        let (ta, tb) = (ta.ok().flatten(), tb.ok().flatten());
        let symlink = [&pa, &pb].iter().any(|p| std::fs::read_link(p).is_ok());
        let mut file = ChangedFile {
            path: path.clone(),
            status,
            lang: if symlink {
                "symlink".to_string()
            } else {
                lang(path, binary).to_string()
            },
            generated: generated(path, tb.as_deref().or(ta.as_deref())),
            old_hash: side_hash(a.contains(path), &pa),
            new_hash: side_hash(b.contains(path), &pb),
            ..Default::default()
        };
        match (&ta, &tb) {
            (Some(old), Some(new)) => {
                let (lines, added, removed) = hunks(old, new);
                file.hunks = lines;
                file.added = added;
                file.removed = removed;
                match file.lang.as_str() {
                    "python" => file.parts = crate::python::compare(old, new),
                    "javascript" => file.parts = crate::javascript::compare(old, new),
                    "yaml" => {
                        use crate::parts::{compare_defs, yaml_outline};
                        file.parts = compare_defs(&yaml_outline(old), &yaml_outline(new), old, new);
                    }
                    "css" => file.styles = crate::css::compare(old, new),
                    "markdown" => {
                        file.old_text = Some(old.clone());
                        file.new_text = Some(new.clone());
                    }
                    _ => {}
                }
                if path == "Cargo.toml" || path.ends_with("/Cargo.toml") {
                    file.manifest = manifest_changes(old, new);
                    static SOURCES: std::sync::OnceLock<Vec<std::path::PathBuf>> =
                        std::sync::OnceLock::new();
                    let trees = crate::default_features::Trees {
                        head,
                        manifest: path,
                        sources: SOURCES.get_or_init(crate::lockfile::registry_sources),
                    };
                    crate::default_features::add(&mut file.manifest, old, new, &trees);
                }
                if crate::lockfile::is_lock(path) {
                    file.lock = crate::lockfile::compare(path, old, new);
                }
            }
            _ => file.too_large = !binary,
        }
        out.push(file);
    }
    out
}

/// The changes of an analyzed Rust file that the item view doesn't show:
/// code outside every item. Code the analysis skips (tests, macro calls,
/// `extern` blocks, …) is split into parts (`texts` are the base and head
/// file); the rest are changed lines outside items and parts. Imports and
/// module declarations (their effect is on the items), blank lines and
/// comments don't count, unless `all` is set: a `stage` page needs every
/// changed line to be part of something that can be staged. With `all`,
/// the changed imports that changed items depend on (see
/// [`import_changes`]) and the other lines that go with items (see
/// [`held_lines`]) are not counted either, and the hunks leave them out.
pub fn outside_items<'a>(
    file: &ChangedFile,
    items: impl Iterator<Item = &'a model::Item>,
    texts: (&str, &str),
    all: bool,
) -> Outside {
    let items: Vec<&model::Item> = items.collect();
    // Line spans (1-based, inclusive) of the items on each side.
    let (old_parts, old_decls) = rust_outline(texts.0);
    let (new_parts, new_decls) = rust_outline(texts.1);
    let spans = item_spans(&file.path, &items);
    let mut old: Vec<Span> = spans[0].iter().map(|s| s.0).collect();
    let mut new: Vec<Span> = spans[1].iter().map(|s| s.0).collect();
    let inside = |spans: &[Span], l: usize| spans.iter().any(|&(a, b)| a <= l && l <= b);
    // Parts that no item covers (in test targets, tests are items).
    let outside = |parts: Vec<Def>, items: &[Span]| -> Vec<Def> {
        parts
            .into_iter()
            .filter(|d| !(d.first + 1..=d.last + 1).any(|l| inside(items, l)))
            .collect()
    };
    let (old_parts, new_parts) = (outside(old_parts, &old), outside(new_parts, &new));
    let parts = compare_defs(&old_parts, &new_parts, texts.0, texts.1);
    for (spans, decls, parts) in [
        (&mut old, old_decls, &old_parts),
        (&mut new, new_decls, &new_parts),
    ] {
        if !all {
            spans.extend(decls);
        }
        spans.extend(parts.iter().map(|d| (d.first + 1, d.last + 1)));
    }
    let ignorable = |text: &str| {
        let t = text.trim();
        if all {
            return false;
        }
        t.is_empty()
            || t.starts_with("//")
            || t.starts_with("use ")
            || t.starts_with("pub use ")
            || (t.starts_with("pub(") && t.contains(") use "))
            || (t.ends_with(';') && (t.starts_with("mod ") || t.starts_with("pub mod ")))
            || t == "}"
            // Inherent impl headers: their methods are the items, and their
            // cards show the header.
            || ((t.starts_with("impl ") || t.starts_with("impl<") || t.starts_with("unsafe impl"))
                && t.ends_with('{'))
    };
    // Each line of the hunks with its base and head line numbers, and
    // whether it is a change outside every item.
    let (mut o, mut n) = (0usize, 0usize);
    let mut rows: Vec<(usize, usize, bool)> = Vec::new();
    // The changed lines that an item shows: never context here, else a
    // new item's lines next to a change outside it would show twice.
    let mut in_item: Vec<bool> = Vec::new();
    for l in &file.hunks {
        let (lo, ln) = (o, n);
        let (outside, item) = match l.0 {
            '@' => {
                let mut it = l.1.split(' ').filter_map(|x| x.parse::<usize>().ok());
                o = it.next().unwrap_or(1);
                n = it.next().unwrap_or(1);
                (false, false)
            }
            '+' => {
                n += 1;
                let item = inside(&new, ln);
                (!item && !ignorable(&l.1), item)
            }
            '-' => {
                o += 1;
                let item = inside(&old, lo);
                (!item && !ignorable(&l.1), item)
            }
            _ => {
                o += 1;
                n += 1;
                (false, false)
            }
        };
        rows.push((lo, ln, outside));
        in_item.push(item);
    }
    // Lines that go with items, and those of the imports, which their
    // items show instead.
    let mut held = vec![false; rows.len()];
    let (with_items, imports, only_imports) = if all {
        let names = Imports::new(&file.path, &items, texts);
        let mut with = held_lines(file, &items, &spans, texts, &mut rows, &mut held);
        let imports = import_changes(file, &items, texts, &names, &mut rows, &mut held);
        let gone = gone_imports(file, &spans[0], &names, &mut rows, &mut held);
        with.extend(gone);
        let blank = blank_lines(file, &spans, &with, &imports, &mut rows, &mut held);
        with.extend(blank);
        // What is left can be nothing but imports.
        let left: Vec<(usize, usize)> = (rows.iter().zip(&file.hunks))
            .filter(|(r, l)| r.2 && !l.1.trim().is_empty())
            .map(|(r, l)| if l.0 == '-' { (0, r.0) } else { (1, r.1) })
            .collect();
        let only_imports = parts.is_empty().then(|| names.summary(&left)).flatten();
        (with, imports, only_imports)
    } else {
        Default::default()
    };
    let count = rows.iter().filter(|r| r.2).count() as u32;
    // Only those changes, with context, in hunks of their own.
    let mut out = Vec::new();
    let mut open = false;
    for (i, l) in file.hunks.iter().enumerate() {
        let keep = l.0 != '@'
            && !held[i]
            && (rows[i].2 || (!in_item[i] && near_change(&rows, &file.hunks, i)));
        if keep {
            if !open {
                out.push(SourceLine('@', format!("{} {}", rows[i].0, rows[i].1)));
                open = true;
            }
            out.push(l.clone());
        } else {
            open = false;
        }
    }
    Outside {
        count,
        hunks: out,
        parts,
        imports,
        held: with_items,
        only_imports,
    }
}

/// What [`outside_items`] finds.
#[derive(Debug, Default)]
pub struct Outside {
    /// The number of changed lines outside items.
    pub count: u32,
    /// The hunks reduced to them, with context.
    pub hunks: Vec<SourceLine>,
    /// The changed parts.
    pub parts: Vec<PartChange>,
    /// With `all`: the changed imports that changed items depend on.
    pub imports: Vec<ImportChange>,
    /// With `all`: the other changed lines that go with items.
    pub held: Vec<HeldLines>,
    /// With `all`: what changed, if the changed lines outside items are all
    /// in private imports.
    pub only_imports: Option<ImportSummary>,
}

/// The items of a file other than modules, with their line spans (1-based,
/// inclusive) in the base and in the head.
fn item_spans<'a>(path: &str, items: &[&'a model::Item]) -> [Vec<(Span, &'a model::Item)>; 2] {
    let mut out: [Vec<(Span, &model::Item)>; 2] = Default::default();
    for &it in items.iter().filter(|i| i.info.kind != model::Kind::Mod) {
        let count = |tags: &[char]| it.source.iter().filter(|l| tags.contains(&l.0)).count();
        let old_file = it.old_file.as_deref().unwrap_or(&it.info.file);
        if it.status != Status::Added && old_file == path {
            let start = it.old_line.unwrap_or(it.info.line);
            let n = count(&[' ', '-']);
            out[0].push(((start, start + n.saturating_sub(1)), it));
        }
        if it.status != Status::Removed && it.info.file == path {
            let n = count(&[' ', '+']);
            out[1].push(((it.info.line, it.info.line + n.saturating_sub(1)), it));
        }
    }
    out
}

/// The code of one version of a Rust file that holds items without being
/// one: its module docs and inner attributes, its `mod x;` declarations
/// and the headers and closing braces of its inherent `impl` blocks.
#[derive(Default)]
struct Scaffold {
    /// The last line of the module docs and inner attributes, or 0.
    docs_end: usize,
    /// Each `mod x;` with its attributes, and the module's path from the
    /// file's module (`x`, or `a::x` in an inline module `a`).
    decls: Vec<(Span, String)>,
    /// Each inherent `impl` block: from its first line (attributes
    /// included) to the line of its `{`, and the line of its `}`.
    impls: Vec<(Span, usize)>,
}

fn scaffold(text: &str) -> Scaffold {
    use syn::spanned::Spanned;
    fn start(attrs: &[syn::Attribute], item: &syn::Item) -> usize {
        attrs
            .iter()
            .map(|a| a.span().start().line)
            .chain([item.span().start().line])
            .min()
            .unwrap_or(1)
    }
    fn walk(items: &[syn::Item], prefix: &str, out: &mut Scaffold) {
        for item in items {
            match item {
                syn::Item::Mod(m) => match &m.content {
                    None => out.decls.push((
                        (start(&m.attrs, item), item.span().end().line),
                        format!("{prefix}{}", m.ident),
                    )),
                    Some((_, inner)) => walk(inner, &format!("{prefix}{}::", m.ident), out),
                },
                syn::Item::Impl(i) if i.trait_.is_none() => {
                    let brace = &i.brace_token.span;
                    out.impls.push((
                        (start(&i.attrs, item), brace.open().start().line),
                        brace.close().start().line,
                    ));
                }
                _ => {}
            }
        }
    }
    let mut out = Scaffold::default();
    if let Ok(file) = syn::parse_file(text) {
        out.docs_end = file
            .attrs
            .iter()
            .map(|a| a.span().end().line)
            .max()
            .unwrap_or(0);
        walk(&file.items, "", &mut out);
    }
    out
}

/// Whether an item moved out of the module whose path (with a trailing
/// `::`) is `inside`.
fn moved_out(it: &model::Item, inside: &str) -> bool {
    (it.changes.moved_from.as_ref()).is_some_and(|from| from.starts_with(inside))
}

/// For a `stage` page: the changed lines outside items that only make
/// sense with items (see [`HeldKind`]), each held by the changed items it
/// goes with, so that staging one of those stages them too. A line that
/// no changed item goes with stays outside items, where it can be staged
/// on its own. The rows of the held lines (see [`outside_items`]) are no
/// longer counted as outside items, and `held` marks them.
fn held_lines(
    file: &ChangedFile,
    items: &[&model::Item],
    spans: &[Vec<(Span, &model::Item)>; 2],
    texts: (&str, &str),
    rows: &mut [(usize, usize, bool)],
    held: &mut [bool],
) -> Vec<HeldLines> {
    use model::Kind;
    let scaffolds = [scaffold(texts.0), scaffold(texts.1)];
    let lines: [Vec<&str>; 2] = [texts.0.split('\n').collect(), texts.1.split('\n').collect()];
    let blank = |side: usize, l: usize| {
        lines[side]
            .get(l.wrapping_sub(1))
            .is_none_or(|t| t.trim().is_empty())
    };
    let changed = |it: &&model::Item| it.status != Status::Unchanged;
    // The file's module on each side.
    let module = |side: usize| crate::imports::file_module(items, &file.path, side);
    // A module that is new on this side (removed on the base side).
    let gone_or_new = |side: usize, it: &model::Item| {
        it.status
            == if side == 0 {
                Status::Removed
            } else {
                Status::Added
            }
    };
    // The groups of lines: what they are, which module or block, and on
    // which side a block is (a block's index is that side's).
    type Key = (u8, usize, String);
    let mut groups: BTreeMap<Key, (HeldKind, Vec<usize>, BTreeSet<String>)> = BTreeMap::new();
    for (k, l) in file.hunks.iter().enumerate() {
        let (side, line) = match l.0 {
            '-' => (0, rows[k].0),
            '+' => (1, rows[k].1),
            _ => continue,
        };
        if !rows[k].2 {
            continue;
        }
        let sc = &scaffolds[side];
        let t = l.1.trim();
        let (key, kind, holders): (Key, HeldKind, Vec<&model::Item>) = if line <= sc.docs_end
            || (sc.docs_end > 0 && (sc.docs_end + 1..=line).all(|x| blank(side, x)))
        {
            // Module docs: with the module if its docs changed, and with
            // the items of a new or removed module.
            let Some(m) = module(side) else { continue };
            let mut with: Vec<&model::Item> = Vec::new();
            if m.changes.docs {
                with.push(m);
            }
            if gone_or_new(side, m) {
                with.extend(spans[side].iter().map(|s| s.1).filter(changed));
            }
            ((0, 0, String::new()), HeldKind::ModuleDocs, with)
        } else if let Some((_, name)) = sc.decls.iter().find(|((a, b), _)| *a <= line && line <= *b)
        {
            // A new or removed module's declaration: with its items.
            let Some(id) = module(side).map(|m| format!("{}::{name}", m.info.id)) else {
                continue;
            };
            let Some(m) = items
                .iter()
                .find(|it| it.info.id == id && it.info.kind == Kind::Mod)
            else {
                continue;
            };
            if !gone_or_new(side, m) {
                continue;
            }
            let inside = format!("{id}::");
            let mut with: Vec<&model::Item> = items
                .iter()
                .copied()
                .filter(|it| it.info.kind != Kind::Mod && it.info.id.starts_with(&inside))
                .filter(changed)
                .collect();
            if side == 0 {
                // The items that moved out of the removed module.
                with.extend(items.iter().copied().filter(|it| moved_out(it, &inside)));
            }
            if m.changes.docs {
                with.push(m);
            }
            ((1, 0, id), HeldKind::ModDecl, with)
        } else if let Some(i) = sc
            .impls
            .iter()
            .enumerate()
            .filter(|(_, ((a, _), close))| *a <= line && line <= *close)
            .max_by_key(|(_, ((a, _), _))| *a)
            .map(|(i, _)| i)
        {
            // An inherent `impl` block's header, closing brace, and the
            // blank lines and comments between its items: with the items
            // in it.
            let ((_, open), close) = sc.impls[i];
            if !(line <= open || line == close || t.is_empty() || t.starts_with("//")) {
                continue;
            }
            let with = spans[side]
                .iter()
                .filter(|((a, b), _)| open < *a && *b < close)
                .map(|s| s.1)
                .filter(changed)
                .collect();
            ((2, side, i.to_string()), HeldKind::ImplBlock, with)
        } else {
            continue;
        };
        if holders.is_empty() {
            continue;
        }
        let g = groups
            .entry(key)
            .or_insert_with(|| (kind, Vec::new(), BTreeSet::new()));
        g.1.push(k);
        g.2.extend(holders.iter().map(|it| it.info.id.clone()));
    }
    let mut out = Vec::new();
    for ((_, _, id), (kind, ks, with)) in groups {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for k in ks {
            rows[k].2 = false;
            held[k] = true;
            match file.hunks[k].0 {
                '-' => old.push(rows[k].0 as u32),
                _ => new.push(rows[k].1 as u32),
            }
        }
        let module = match kind {
            HeldKind::ImplBlock | HeldKind::BlankLines | HeldKind::Imports => None,
            HeldKind::ModDecl => Some(id),
            HeldKind::ModuleDocs => module(1).or_else(|| module(0)).map(|m| m.info.id.clone()),
        };
        let mut with: Vec<&model::Item> = with
            .iter()
            .filter_map(|id| items.iter().copied().find(|it| it.info.id == *id))
            .collect();
        with.sort_by_key(|it| (it.info.line, it.info.id.clone()));
        // Items that did not move yet still need the old module.
        let all = kind == HeldKind::ModDecl
            && module.as_ref().is_some_and(|m| {
                let inside = format!("{m}::");
                with.iter().any(|it| moved_out(it, &inside))
            });
        out.push(HeldLines {
            kind,
            all,
            module,
            old,
            new,
            items: with.iter().map(|it| it.info.id.clone()).collect(),
        });
    }
    out
}

/// For a `stage` page: the private imports that are only removed, and which
/// items used that moved to another file, or that go with their whole file.
/// The items that aren't staged yet still need them, so they are held by
/// all of these items together. The rows of the held lines (see
/// [`outside_items`]) are no longer counted as outside items, and `held`
/// marks them.
fn gone_imports(
    file: &ChangedFile,
    old_items: &[(Span, &model::Item)],
    imported: &Imports,
    rows: &mut [(usize, usize, bool)],
    held: &mut [bool],
) -> Vec<HeldLines> {
    let hunks = &file.hunks;
    let mut out: Vec<HeldLines> = Vec::new();
    let mut i = 0;
    while i < hunks.len() {
        let start = i;
        while i < hunks.len() && rows[i].2 && !hunks[i].1.trim().is_empty() {
            i += 1;
        }
        let run = start..i;
        i = i.max(start + 1);
        let lines: Vec<(usize, usize)> = (run.clone())
            .map(|k| match hunks[k].0 {
                '-' => (0, rows[k].0),
                _ => (1, rows[k].1),
            })
            .collect();
        // The names must only go away.
        let Some(names) = imported.removed_at(&lines) else {
            continue;
        };
        let with: Vec<&model::Item> = if file.status == Status::Removed {
            (old_items.iter().map(|s| s.1))
                .filter(|it| it.status != Status::Unchanged)
                .collect()
        } else {
            let uses = |it: &model::Item, name: &str| {
                (it.source.iter())
                    .filter(|l| l.0 != '+')
                    .flat_map(|l| l.1.split(|c: char| !(c.is_alphanumeric() || c == '_')))
                    .any(|w| w == name)
            };
            let moved = (old_items.iter().map(|s| s.1))
                .filter(|it| it.info.file != file.path)
                .collect::<Vec<_>>();
            if !(names.iter()).all(|n| moved.iter().any(|it| uses(it, n))) {
                continue;
            }
            (moved.into_iter())
                .filter(|it| names.iter().any(|n| uses(it, n)))
                .collect()
        };
        if with.is_empty() {
            continue;
        }
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for k in run {
            rows[k].2 = false;
            held[k] = true;
            match hunks[k].0 {
                '-' => old.push(rows[k].0 as u32),
                _ => new.push(rows[k].1 as u32),
            }
        }
        out.push(HeldLines {
            kind: HeldKind::Imports,
            old,
            new,
            items: with.iter().map(|it| it.info.id.clone()).collect(),
            all: true,
            ..Default::default()
        });
    }
    out
}

/// For a `stage` page: the changed blank lines that are still left outside
/// items, such as the one after the closing brace of a removed `impl`,
/// each held by the items of the closest changed line that has any (see
/// [`held_lines`]). There is nothing to review in them. Those near other
/// changes outside items stay with these, and so do all of them if the
/// file has no changed line that goes with an item: there would be no way
/// to stage them. The rows of the held lines (see [`outside_items`]) are
/// no longer counted as outside items, and `held` marks them.
fn blank_lines(
    file: &ChangedFile,
    spans: &[Vec<(Span, &model::Item)>; 2],
    with_items: &[HeldLines],
    imports: &[ImportChange],
    rows: &mut [(usize, usize, bool)],
    held: &mut [bool],
) -> Vec<HeldLines> {
    let hunks = &file.hunks;
    let blank = |k: usize| hunks[k].1.trim().is_empty();
    // The other changes outside items.
    let code: Vec<_> = (rows.iter().enumerate())
        .map(|(k, &(o, n, outside))| (o, n, outside && !blank(k)))
        .collect();
    let left: Vec<usize> = (0..rows.len())
        .filter(|&k| rows[k].2 && blank(k) && !near_change(&code, hunks, k))
        .collect();
    if left.is_empty() {
        return Vec::new();
    }
    // The changed lines that go with items, and those items.
    let lines_of = (with_items.iter().map(|h| (&h.old, &h.new, &h.items, h.all)))
        .chain((imports.iter()).map(|i| (&i.old, &i.new, &i.items, false)));
    let lines_of: Vec<_> = lines_of.collect();
    let owned: Vec<(usize, Vec<String>, bool)> = (0..rows.len())
        .filter_map(|k| {
            let (side, line) = match hunks[k].0 {
                '-' => (0, rows[k].0),
                '+' => (1, rows[k].1),
                _ => return None,
            };
            let mut ids: Vec<String> = (spans[side].iter())
                .filter(|((a, b), it)| *a <= line && line <= *b && it.status != Status::Unchanged)
                .map(|(_, it)| it.info.id.clone())
                .collect();
            let mut together = false;
            for (old, new, items, all) in &lines_of {
                if [old, new][side].contains(&(line as u32)) {
                    ids.extend(items.iter().cloned());
                    together = *all;
                }
            }
            (!ids.is_empty()).then_some((k, ids, together))
        })
        .collect();
    let mut out: Vec<HeldLines> = Vec::new();
    for k in left {
        // The line before, if one after is as close.
        let Some((_, items, all)) = owned.iter().min_by_key(|o| o.0.abs_diff(k)) else {
            continue;
        };
        rows[k].2 = false;
        held[k] = true;
        let at = match out.iter().position(|h| h.items == *items && h.all == *all) {
            Some(i) => i,
            None => {
                out.push(HeldLines {
                    kind: HeldKind::BlankLines,
                    items: items.clone(),
                    all: *all,
                    ..Default::default()
                });
                out.len() - 1
            }
        };
        match hunks[k].0 {
            '-' => out[at].old.push(rows[k].0 as u32),
            _ => out[at].new.push(rows[k].1 as u32),
        }
    }
    out
}

/// The changed imports of a file that changed items depend on, for a
/// `stage` page: each run of changed lines that lies within `use`
/// declarations, with the items that start using a name it adds (by the
/// names in their signature and body) or stop using one it drops (in
/// their removed lines). Staging such an item without its imports
/// wouldn't compile. A private import whose path changed because its item
/// moved goes with that item, too. The rows of those lines (see
/// [`outside_items`]) are no longer counted as outside items, and `held`
/// marks them.
fn import_changes(
    file: &ChangedFile,
    items: &[&model::Item],
    texts: (&str, &str),
    imported: &Imports,
    rows: &mut [(usize, usize, bool)],
    held: &mut [bool],
) -> Vec<ImportChange> {
    let (old_uses, new_uses) = (use_decls(texts.0), use_decls(texts.1));
    // The names that the `use` declarations at a line import.
    let names_at = |uses: &[(Span, BTreeSet<String>)], line: usize| -> Option<BTreeSet<String>> {
        uses.iter()
            .find(|((a, b), _)| *a <= line && line <= *b)
            .map(|(_, n)| n.clone())
    };
    let words = |text: &str| -> BTreeSet<String> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let hunks = &file.hunks;
    // A changed line outside items in `use` declarations, or a blank one.
    let fits = |k: usize, rows: &[(usize, usize, bool)]| {
        let (lo, ln, outside) = rows[k];
        let at = match hunks[k].0 {
            '-' => names_at(&old_uses, lo),
            '+' => names_at(&new_uses, ln),
            _ => return false,
        };
        outside && (at.is_some() || hunks[k].1.trim().is_empty())
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < hunks.len() {
        if !fits(i, rows) {
            i += 1;
            continue;
        }
        let start = i;
        while i < hunks.len() && fits(i, rows) {
            i += 1;
        }
        let run = start..i;
        // Which names the run's lines import on each side.
        let (mut old_names, mut new_names) = (BTreeSet::new(), BTreeSet::new());
        let (mut old_words, mut new_words) = (BTreeSet::new(), BTreeSet::new());
        for k in run.clone() {
            let (lo, ln, _) = rows[k];
            let (line, uses, names, ws) = match hunks[k].0 {
                '-' => (lo, &old_uses, &mut old_names, &mut old_words),
                _ => (ln, &new_uses, &mut new_names, &mut new_words),
            };
            if let Some(n) = names_at(uses, line) {
                names.extend(n);
                ws.extend(words(&hunks[k].1));
            }
        }
        // Imported on the line now and not before, or the other way.
        let added: BTreeSet<&String> = new_words
            .difference(&old_words)
            .filter(|w| new_names.contains(*w))
            .collect();
        let dropped: BTreeSet<&String> = old_words
            .difference(&new_words)
            .filter(|w| old_names.contains(*w))
            .collect();
        let first = |path: &str| path.split("::").next().unwrap_or(path).to_string();
        let mut users: Vec<&model::Item> = items
            .iter()
            .copied()
            .filter(|it| it.info.kind != model::Kind::Mod && it.status != Status::Unchanged)
            .filter(|it| {
                // By the name as written, or a module on the path it
                // resolves to (`use std::fmt;` for `fmt::Debug`).
                let refs = || it.info.sig_refs.iter().chain(&it.info.body_refs);
                let starts = it.status != Status::Removed
                    && it.info.file == file.path
                    && refs().any(|(name, r)| {
                        added.contains(&first(name))
                            || r.path.split("::").any(|s| added.iter().any(|a| *a == s))
                    });
                let stops = it.status != Status::Added
                    && it.old_file.as_deref().unwrap_or(&it.info.file) == file.path
                    && it
                        .source
                        .iter()
                        .filter(|l| l.0 == '-')
                        .any(|l| words(&l.1).iter().any(|w| dropped.contains(w)));
                starts || stops
            })
            .collect();
        // Items that moved, and which are imported from there now.
        let lines: Vec<(usize, usize)> = (run.clone())
            .filter(|&k| !hunks[k].1.trim().is_empty())
            .map(|k| match hunks[k].0 {
                '-' => (0, rows[k].0),
                _ => (1, rows[k].1),
            })
            .collect();
        let (moved, only_moved) = imported.moved_at(&lines);
        if users.is_empty() && !only_moved {
            continue;
        }
        for it in items.iter().filter(|it| moved.contains(&it.info.id)) {
            if !users.iter().any(|u| u.info.id == it.info.id) {
                users.push(it);
            }
        }
        users.sort_by_key(|it| (it.info.line, it.info.id.clone()));
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for k in run.clone() {
            rows[k].2 = false;
            held[k] = true;
            match hunks[k].0 {
                '-' => old.push(rows[k].0 as u32),
                _ => new.push(rows[k].1 as u32),
            }
        }
        // With up to two lines of context in the same hunk.
        let ctx = |k: usize| hunks[k].0 == ' ';
        let mut from = run.start;
        while from > 0 && run.start - from < 2 && ctx(from - 1) {
            from -= 1;
        }
        let mut to = run.end;
        while to < hunks.len() && to - run.end < 2 && ctx(to) {
            to += 1;
        }
        let mut lines = vec![SourceLine(
            '@',
            format!("{} {}", rows[from].0, rows[from].1),
        )];
        lines.extend(hunks[from..to].iter().cloned());
        out.push(ImportChange {
            lines,
            old,
            new,
            items: users.iter().map(|it| it.info.id.clone()).collect(),
        });
    }
    out
}

/// The `use` declarations of a Rust file, also in inline modules: their
/// line spans (1-based, inclusive) and the names they import (renames by
/// their new name; globs import none by name).
fn use_decls(text: &str) -> Vec<(Span, BTreeSet<String>)> {
    fn tree(t: &syn::UseTree, out: &mut BTreeSet<String>) {
        match t {
            syn::UseTree::Path(p) => tree(&p.tree, out),
            syn::UseTree::Name(n) => {
                out.insert(n.ident.to_string());
            }
            syn::UseTree::Rename(r) => {
                out.insert(r.rename.to_string());
            }
            syn::UseTree::Glob(_) => {}
            syn::UseTree::Group(g) => g.items.iter().for_each(|t| tree(t, out)),
        }
    }
    fn walk(items: &[syn::Item], out: &mut Vec<(Span, BTreeSet<String>)>) {
        use syn::spanned::Spanned;
        for item in items {
            match item {
                syn::Item::Use(u) => {
                    let mut names = BTreeSet::new();
                    tree(&u.tree, &mut names);
                    out.push(((u.span().start().line, u.span().end().line), names));
                }
                syn::Item::Mod(m) => {
                    if let Some((_, inner)) = &m.content {
                        walk(inner, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(file) = syn::parse_file(text) {
        walk(&file.items, &mut out);
    }
    out
}

/// The longest gap between hunks that a page of a pull request holds, to
/// show in place. Longer ones link to the file on GitHub.
const SMALL_GAP: usize = 20;

/// The longest gap a page holds at all: a local page (`stage`, `git`,
/// `dirs`) has no GitHub to link to, so it holds every gap up to this.
const LARGE_GAP: usize = 5000;

/// The unchanged lines of `new` (the head version) before each hunk, up to
/// [`SMALL_GAP`] lines each, or [`LARGE_GAP`] if `all`.
pub fn gaps(hunks: &[SourceLine], new: &str, all: bool) -> Vec<model::Gap> {
    let max = if all { LARGE_GAP } else { SMALL_GAP };
    let lines: Vec<&str> = new
        .split_inclusive('\n')
        .map(|l| l.trim_end_matches(['\n', '\r']))
        .collect();
    let mut out = Vec::new();
    // The head line after the previous hunk (1-based).
    let mut next = 1usize;
    for l in hunks {
        match l.0 {
            '@' => {
                let start =
                    l.1.split(' ')
                        .nth(1)
                        .and_then(|n| n.parse::<usize>().ok())
                        .unwrap_or(1);
                let len = start.saturating_sub(next);
                if len > 0 && len <= max && start - 1 <= lines.len() {
                    out.push(model::Gap {
                        line: next as u32,
                        lines: lines[next - 1..start - 1]
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                    });
                }
                next = start;
            }
            '-' => {}
            _ => next += 1,
        }
    }
    out
}

/// Whether hunk line `i` is within [`CONTEXT`] lines of a change outside
/// every item, in the same hunk.
fn near_change(rows: &[(usize, usize, bool)], hunks: &[SourceLine], i: usize) -> bool {
    let same_hunk = |a: usize, b: usize| !hunks[a.min(b) + 1..=a.max(b)].iter().any(|l| l.0 == '@');
    let lo = i.saturating_sub(CONTEXT);
    let hi = (i + CONTEXT).min(rows.len() - 1);
    (lo..=hi).any(|j| rows[j].2 && same_hunk(i, j))
}

/// One `Cargo.toml` entry as written, on one line.
fn show(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => format!("{s:?}"),
        toml::Value::Table(t) => {
            let parts: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{k} = {}", show(v)))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
        toml::Value::Array(a) => {
            format!("[{}]", a.iter().map(show).collect::<Vec<_>>().join(", "))
        }
        other => other.to_string(),
    }
}

/// A key as written in a TOML table header: bare if it can be, else
/// quoted.
fn toml_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if bare {
        key.to_string()
    } else if !key.contains('\'') {
        format!("'{key}'")
    } else {
        format!("{key:?}")
    }
}

/// Every entry of a manifest, by (section, name). A section is a table
/// header such as `package`, `target.'cfg(unix)'.dependencies` or
/// `profile.release`, and its entries are its keys: a table nested in
/// it (a dependency's `{ version = … }`, `package.metadata`) is one entry.
/// The tables that only group sections (`target`, `profile`, `patch`,
/// `lints`, `workspace` and `workspace.lints`) are split into their
/// sections. An array of tables such as `[[bin]]` is the section `[bin]`,
/// with an entry for each table, by its `name`. Keys outside every table
/// are in the section `""`.
fn entries(text: &str) -> Option<BTreeMap<(String, String), toml::Value>> {
    let t: toml::Table = text.parse().ok()?;
    let mut out = BTreeMap::new();
    add_section(&mut out, &[], &t);
    Some(out)
}

fn add_section(
    out: &mut BTreeMap<(String, String), toml::Value>,
    path: &[&str],
    table: &toml::Table,
) {
    let groups_sections = matches!(
        path,
        [] | ["target" | "profile" | "patch" | "lints" | "workspace"]
            | ["target", _]
            | ["workspace", "lints"]
    );
    let section = path
        .iter()
        .map(|k| toml_key(k))
        .collect::<Vec<_>>()
        .join(".");
    for (k, v) in table {
        match v {
            toml::Value::Table(sub) if groups_sections => {
                let mut path = path.to_vec();
                path.push(k);
                add_section(out, &path, sub);
            }
            toml::Value::Array(list)
                if path.is_empty() && !list.is_empty() && list.iter().all(|v| v.is_table()) =>
            {
                for (i, v) in list.iter().enumerate() {
                    let name = match v.get("name").and_then(|n| n.as_str()) {
                        Some(n) => n.to_string(),
                        None => format!("#{}", i + 1),
                    };
                    out.insert((format!("[{}]", toml_key(k)), name), v.clone());
                }
            }
            _ => {
                out.insert((section.clone(), k.clone()), v.clone());
            }
        }
    }
}

/// The keys whose values differ between two tables, in key order, as
/// `prefix` + key. The keys of a table on both sides are listed, dotted
/// (`docs.rs.features`), instead of the whole table on one line.
fn key_changes(
    x: &toml::Table,
    y: &toml::Table,
    (section, name): (&str, &str),
    prefix: &str,
) -> Vec<ManifestKeyChange> {
    let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
    let mut out = Vec::new();
    for key in keys {
        let path = format!("{prefix}{}", toml_key(key));
        match (x.get(key), y.get(key)) {
            (Some(toml::Value::Table(a)), Some(toml::Value::Table(b))) => {
                out.extend(key_changes(a, b, (section, name), &format!("{path}.")));
            }
            (a, b) => {
                let (old, new) = (a.map(show), b.map(show));
                if old != new {
                    let set = set_noun(section, name, &path);
                    let items = a.zip(b).and_then(|(a, b)| array_items(a, b, set.is_some()));
                    out.push(ManifestKeyChange {
                        key: path,
                        old,
                        new,
                        items: items.unwrap_or_default(),
                        unordered: set.unwrap_or_default().to_string(),
                    });
                }
            }
        }
    }
    out
}

/// What the items of an array are called, if Cargo ignores their order:
/// the workspace's members, default members and excluded paths, a
/// package's keywords and categories, and lists of features (a feature's
/// own, a dependency's `features`, a target's `required-features`).
/// `include` and `exclude` of a package are left in order: their
/// patterns are gitignore-style, where a `!` pattern undoes an earlier
/// one. `key` is the key in the entry `name` of `section`, empty for the
/// entry itself.
fn set_noun(section: &str, name: &str, key: &str) -> Option<&'static str> {
    let deps = ["dependencies", "dev-dependencies", "build-dependencies"]
        .iter()
        .any(|d| section == *d || section.ends_with(&format!(".{d}")));
    match (section, name, key) {
        ("workspace", "members", "") => Some("members"),
        ("workspace", "default-members", "") => Some("default members"),
        ("workspace", "exclude", "") => Some("excluded paths"),
        ("package" | "workspace.package", "keywords", "") => Some("keywords"),
        ("package" | "workspace.package", "categories", "") => Some("categories"),
        ("features", _, "") => Some("features"),
        (_, _, "features") if deps => Some("features"),
        ("[bin]" | "[example]" | "[test]" | "[bench]", _, "required-features") => Some("features"),
        _ => None,
    }
}

/// How an array changed, item by item (see [`model::ArrayItem`]); `None`
/// unless both values are arrays. An array whose order doesn't matter
/// (`unordered`) lists its removed items, then its added ones, then how
/// many it kept, wherever they are.
fn array_items(a: &toml::Value, b: &toml::Value, unordered: bool) -> Option<Vec<model::ArrayItem>> {
    let (toml::Value::Array(a), toml::Value::Array(b)) = (a, b) else {
        return None;
    };
    let a: Vec<String> = a.iter().map(show).collect();
    let b: Vec<String> = b.iter().map(show).collect();
    let mut out = Vec::new();
    if unordered {
        // Each item of `b` matches one equal item of `a`, at most.
        let mut left = b.clone();
        let mut same = 0u32;
        for item in &a {
            match left.iter().position(|x| x == item) {
                Some(k) => {
                    left.remove(k);
                    same += 1;
                }
                None => out.push(model::ArrayItem::Removed(item.clone())),
            }
        }
        // What is left of `b` is added, in its order.
        out.extend(left.into_iter().map(model::ArrayItem::Added));
        if same > 0 {
            out.push(model::ArrayItem::Same(same));
        }
        return Some(out);
    }
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        let (old, new) = (op.old_range(), op.new_range());
        match op.tag() {
            similar::DiffTag::Equal => out.push(model::ArrayItem::Same(old.len() as u32)),
            _ => {
                out.extend(a[old].iter().cloned().map(model::ArrayItem::Removed));
                out.extend(b[new].iter().cloned().map(model::ArrayItem::Added));
            }
        }
    }
    Some(out)
}

/// `{ version = "…" }`, the long form of a dependency's version.
fn version_table(version: String) -> toml::Value {
    let mut t = toml::Table::new();
    t.insert("version".into(), toml::Value::String(version));
    toml::Value::Table(t)
}

/// What changed in a `Cargo.toml`: each entry of each section (see
/// [`entries`]) that was added, removed or changed.
pub fn manifest_changes(old: &str, new: &str) -> Vec<ManifestChange> {
    let (Some(a), Some(b)) = (entries(old), entries(new)) else {
        return Vec::new();
    };
    let names: BTreeSet<&(String, String)> = a.keys().chain(b.keys()).collect();
    names
        .into_iter()
        .filter_map(|k| {
            let (old, new) = (a.get(k).map(show), b.get(k).map(show));
            if old == new {
                return None;
            }
            // A dependency written `serde = "1"` is short for `serde = {
            // version = "1" }`: next to a table, it is compared as one, so
            // that turning it into a table shows the keys that came.
            let (x, y) = (a.get(k).cloned(), b.get(k).cloned());
            let (x, y) = match (x, y) {
                (Some(toml::Value::String(v)), Some(t @ toml::Value::Table(_)))
                    if crate::default_features::is_dependencies(&k.0) =>
                {
                    (Some(version_table(v)), Some(t))
                }
                (Some(t @ toml::Value::Table(_)), Some(toml::Value::String(v)))
                    if crate::default_features::is_dependencies(&k.0) =>
                {
                    (Some(t), Some(version_table(v)))
                }
                other => other,
            };
            if x.as_ref().map(show) == y.as_ref().map(show) {
                return None;
            }
            let keys = match (x.as_ref(), y.as_ref()) {
                (Some(toml::Value::Table(x)), Some(toml::Value::Table(y))) => {
                    key_changes(x, y, (&k.0, &k.1), "")
                }
                (Some(x), Some(y)) => {
                    let set = set_noun(&k.0, &k.1, "");
                    array_items(x, y, set.is_some())
                        .map(|items| {
                            vec![ManifestKeyChange {
                                key: String::new(),
                                old: old.clone(),
                                new: new.clone(),
                                items,
                                unordered: set.unwrap_or_default().to_string(),
                            }]
                        })
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            Some(ManifestChange {
                section: k.0.clone(),
                name: k.1.clone(),
                old,
                new,
                keys,
                defaults: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn gaps_before_hunks() {
        let old: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let new = old
            .replace("line 5\n", "five\n")
            .replace("line 35\n", "35\n");
        let (h, _, _) = hunks(&old, &new);
        // Hunks from line 2 to 8 and from 32 to 38.
        let starts = |g: &[model::Gap]| -> Vec<(u32, usize)> {
            g.iter().map(|g| (g.line, g.lines.len())).collect()
        };
        assert_eq!(starts(&gaps(&h, &new, false)), [(1, 1)]);
        let all = gaps(&h, &new, true);
        assert_eq!(starts(&all), [(1, 1), (9, 23)]);
        assert_eq!(all[1].lines[0], "line 9");
        assert_eq!(all[1].lines[22], "line 31");
    }

    #[test]
    fn hunks_apart_pairs_lines_as_the_items_do() {
        // A method added to an `impl`, and a function after it.
        let old = "impl A {\n    a\n}\n\nz\n";
        let new = "impl A {\n    a\n    b\n}\n\nfn f() {\n}\n\nz\n";
        // A diff of the whole file keeps the `impl`'s `}` as the function's.
        let (plain, _, _) = hunks(old, new);
        assert_eq!(changed_lines(&plain), (vec![3, 4, 5, 6], vec![]));
        // The function's lines are its own: the `impl` keeps its `}`.
        let f: BTreeSet<usize> = [6, 7].into();
        let apart = hunks_apart(old, new, &BTreeSet::new(), &f);
        assert_eq!(changed_lines(&apart), (vec![3, 6, 7, 8], vec![]));
    }

    use super::*;

    #[test]
    fn stage_imports_go_with_the_items_that_use_them() {
        let old = "use std::sync::{\n    mpsc::{Receiver, Sender},\n    Arc,\n};\nuse std::fmt;\n\npub struct Desk {\n    rx: Receiver<u32>,\n}\n";
        let new = "use std::sync::{\n    mpsc::{Receiver, Sender, TryRecvError},\n    Arc,\n};\nuse std::fmt::{self, Write};\n\npub struct Desk {\n    rx: Receiver<u32>,\n    last: Option<TryRecvError>,\n}\n";
        let (hunks, added, removed) = hunks(old, new);
        let file = ChangedFile {
            path: "src/lib.rs".into(),
            analyzed: true,
            hunks,
            added,
            removed,
            ..Default::default()
        };
        // `Desk` starts to use `TryRecvError` (in a field). Nothing uses
        // the new `Write`.
        let mut desk = model::Item {
            status: Status::Changed,
            source: vec![
                SourceLine(' ', "pub struct Desk {".into()),
                SourceLine(' ', "    rx: Receiver<u32>,".into()),
                SourceLine('+', "    last: Option<TryRecvError>,".into()),
                SourceLine(' ', "}".into()),
            ],
            ..Default::default()
        };
        desk.info.id = "c::Desk".into();
        desk.info.kind = model::Kind::Struct;
        desk.info.file = "src/lib.rs".into();
        desk.info.line = 7;
        desk.old_line = Some(7);
        for r in ["Receiver", "Option", "TryRecvError"] {
            let path = format!("x::{r}");
            desk.info.sig_refs.insert(
                r.into(),
                model::Ref {
                    id: None,
                    path,
                    member: None,
                },
            );
        }
        let Outside {
            count,
            hunks: rest,
            imports,
            ..
        } = outside_items(&file, [&desk].into_iter(), (old, new), true);
        let found: Vec<(Vec<u32>, Vec<u32>, Vec<String>)> = imports
            .iter()
            .map(|i| (i.old.clone(), i.new.clone(), i.items.clone()))
            .collect();
        assert_eq!(found, [(vec![2], vec![2], vec!["c::Desk".to_string()])]);
        assert_eq!(imports[0].lines[0], SourceLine('@', "1 1".into()));
        // The `fmt` import stays outside items, and so does nothing else.
        assert_eq!(count, 2, "{rest:#?}");
        assert!(rest.iter().any(|l| l.1.contains("Write")), "{rest:#?}");
        assert!(
            !rest.iter().any(|l| l.1.contains("TryRecvError")),
            "{rest:#?}"
        );
        // Without `all` (a review), imports aren't counted at all.
        let Outside { count, imports, .. } =
            outside_items(&file, [&desk].into_iter(), (old, new), false);
        assert_eq!((count, imports.len()), (0, 0));
    }

    #[test]
    fn manifest_entries() {
        let old = "[package]\nname = \"t\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \"1\"\nlog = { version = \"0.4\", features = [\"std\"] }\n";
        let new = "[package]\nname = \"t\"\nversion = \"0.2.0\"\n[dependencies]\nlog = { version = \"0.4\", features = [\"std\", \"kv\"] }\nregex = \"1\"\n[target.'cfg(windows)'.dependencies]\nwinapi = \"0.3\"\n[features]\nfast = [\"regex\"]\n";
        let c = manifest_changes(old, new);
        let show: Vec<(&str, &str, Option<&str>, Option<&str>)> = c
            .iter()
            .map(|m| {
                (
                    m.section.as_str(),
                    m.name.as_str(),
                    m.old.as_deref(),
                    m.new.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            show,
            [
                (
                    "dependencies",
                    "log",
                    Some("{ features = [\"std\"], version = \"0.4\" }"),
                    Some("{ features = [\"std\", \"kv\"], version = \"0.4\" }")
                ),
                ("dependencies", "regex", None, Some("\"1\"")),
                ("dependencies", "serde", Some("\"1\""), None),
                ("features", "fast", None, Some("[\"regex\"]")),
                ("package", "version", Some("\"0.1.0\""), Some("\"0.2.0\"")),
                (
                    "target.'cfg(windows)'.dependencies",
                    "winapi",
                    None,
                    Some("\"0.3\"")
                ),
            ]
        );
    }

    #[test]
    fn changed_files_with_hunks() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let lines: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        std::fs::write(a.path().join("notes.txt"), &lines).unwrap();
        std::fs::write(
            b.path().join("notes.txt"),
            lines.replace("line 10\n", "line ten\n"),
        )
        .unwrap();
        std::fs::write(a.path().join("same.txt"), "x").unwrap();
        std::fs::write(b.path().join("same.txt"), "x").unwrap();
        std::fs::create_dir(b.path().join("vendor")).unwrap();
        std::fs::write(b.path().join("vendor/lib.js"), "x").unwrap();
        std::fs::write(b.path().join("logo.png"), [0u8, 1, 2]).unwrap();
        let files = changed_files(a.path(), b.path(), &[]);
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["logo.png", "notes.txt", "vendor/lib.js"]);
        assert_eq!(files[0].lang, "binary");
        assert!(files[0].hunks.is_empty());
        let notes = &files[1];
        assert_eq!((notes.added, notes.removed), (1, 1));
        // One hunk: 3 lines of context on each side.
        assert_eq!(notes.hunks[0], SourceLine('@', "7 7".into()));
        assert_eq!(notes.hunks.len(), 1 + 3 + 2 + 3);
        // The changed line is line 10 in both versions.
        assert_eq!(changed_lines(&notes.hunks), (vec![10], vec![10]));
        assert_eq!(files[2].generated.as_deref(), Some("vendored"));
        assert_eq!(files[2].status, Status::Added);
        // Each side's content hash, none for the side without the file.
        assert_eq!(notes.old_hash, model::content_hash(lines.as_bytes()));
        assert_ne!(notes.new_hash, notes.old_hash);
        assert_eq!(files[0].old_hash, "");
        assert_eq!(files[0].new_hash, model::content_hash(&[0, 1, 2]));
    }

    #[test]
    fn manifest_table_entries_list_their_changed_keys() {
        let old = "[workspace.dependencies]\ncore = { path = \"core\", version = \"=1.1.0\" }\nlog = \"0.4\"\n";
        let new = "[workspace.dependencies]\ncore = { path = \"core\", version = \"=1.2.0\", optional = true }\nlog = { version = \"0.4\" }\n";
        let c = manifest_changes(old, new);
        let key = |key: &str, old: Option<&str>, new: Option<&str>| ManifestKeyChange {
            key: key.into(),
            old: old.map(str::to_string),
            new: new.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(
            c[0].keys,
            [
                key("optional", None, Some("true")),
                key("version", Some("\"=1.1.0\""), Some("\"=1.2.0\"")),
            ]
        );
        // A version that is only written in its long form is no change.
        assert_eq!(c.len(), 1);
        // A version that became a table with more keys: the keys that came.
        let c = manifest_changes(
            "[dependencies]\ntoml = \"1.2\"\n",
            "[dependencies]\ntoml = { version = \"1.2\", default-features = false }\n",
        );
        assert_eq!(c[0].old.as_deref(), Some("\"1.2\""));
        assert_eq!(c[0].keys, [key("default-features", None, Some("false"))]);
    }

    #[test]
    fn manifest_arrays_by_item() {
        let list = |names: &[&str]| {
            let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
            format!("[{}]", quoted.join(", "))
        };
        let manifest = |members: &[&str], include: &[&str], extra: &str| {
            format!(
                "[workspace]\nmembers = {}\n[package]\ninclude = {}\nkeywords = {}\n\
                 [dependencies]\ntokio = {{ version = \"1\", features = {} }}\n\
                 [package.metadata.docs.rs]\nfeatures = {}\n",
                list(members),
                list(include),
                if extra.is_empty() {
                    r#"["a", "b"]"#
                } else {
                    r#"["b", "a"]"#
                },
                if extra.is_empty() {
                    r#"["rt"]"#
                } else {
                    r#"["rt", "time"]"#
                },
                if extra.is_empty() {
                    r#"["x"]"#
                } else {
                    r#"["x", "y"]"#
                },
            )
        };
        let old = manifest(
            &["a", "b", "c", "d", "e", "f", "g"],
            &["/src", "/docs", "!/docs/big"],
            "",
        );
        let new = manifest(
            &["a", "b", "b2", "c", "d", "f", "g", "h"],
            &["/src", "/benches", "/docs", "!/docs/big"],
            "x",
        );
        let c = manifest_changes(&old, &new);
        use model::ArrayItem::{Added, Removed, Same};
        let q = |s: &str| format!("\"{s}\"");
        let entry = |name: &str| c.iter().find(|c| c.name == name).unwrap();
        // Cargo ignores the order of the members: what was removed and
        // added, then how many stayed.
        let m = entry("members");
        assert_eq!(m.keys.len(), 1);
        assert_eq!(m.keys[0].key, "");
        assert_eq!(m.keys[0].unordered, "members");
        assert_eq!(
            m.keys[0].items,
            [Removed(q("e")), Added(q("b2")), Added(q("h")), Same(6)]
        );
        // `include` patterns are in order: unchanged runs where they are.
        let inc = entry("include");
        assert_eq!(inc.keys[0].unordered, "");
        assert_eq!(inc.keys[0].items, [Same(1), Added(q("/benches")), Same(2)]);
        // Only the order of the keywords changed.
        assert_eq!(entry("keywords").keys[0].items, [Same(2)]);
        // A short list of a dependency's features, by item too.
        let tokio = entry("tokio");
        assert_eq!(tokio.keys.len(), 1);
        assert_eq!(tokio.keys[0].key, "features");
        assert_eq!(tokio.keys[0].unordered, "features");
        assert_eq!(tokio.keys[0].items, [Added(q("time")), Same(1)]);
        // A nested table lists its changed keys, dotted.
        let meta = entry("metadata");
        assert_eq!(meta.keys.len(), 1);
        assert_eq!(meta.keys[0].key, "docs.rs.features");
        assert_eq!(meta.keys[0].unordered, "");
        assert_eq!(meta.keys[0].items, [Same(1), Added(q("y"))]);
    }

    #[test]
    fn manifest_entries_of_every_section() {
        let old = r#"
[workspace]
members = ["a"]
exclude = ["fixtures"]

[workspace.lints.rust]
unsafe_code = "warn"

[package]
name = "t"
description = "Old"

[lib]
crate-type = ["rlib"]

[[bin]]
name = "t"
path = "src/main.rs"

[target.x86_64-pc-windows-msvc.dependencies]
winapi = "0.3"

[profile.release]
opt-level = 3
"#;
        let new = r#"
cargo-features = ["edition2027"]

[workspace]
members = ["a"]
exclude = ["fixtures", "b"]

[workspace.lints.rust]
unsafe_code = "deny"

[package]
name = "t"
description = "New"
publish = false
metadata.docs.rs.all-features = true

[lib]
crate-type = ["cdylib", "rlib"]

[[bin]]
name = "t"
path = "src/bin/t.rs"

[[bin]]
name = "u"

[target.x86_64-pc-windows-msvc.dependencies]
winapi = "0.4"

[profile.release]
opt-level = "s"
"#;
        let c = manifest_changes(old, new);
        let keys: Vec<(&str, &str)> = c
            .iter()
            .map(|m| (m.section.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ("", "cargo-features"),
                ("[bin]", "t"),
                ("[bin]", "u"),
                ("lib", "crate-type"),
                ("package", "description"),
                ("package", "metadata"),
                ("package", "publish"),
                ("profile.release", "opt-level"),
                ("target.x86_64-pc-windows-msvc.dependencies", "winapi"),
                ("workspace", "exclude"),
                ("workspace.lints.rust", "unsafe_code"),
            ]
        );
        // A target is compared by its keys.
        assert_eq!(c[1].keys.len(), 1);
        assert_eq!(c[1].keys[0].key, "path");
        // A key that needs quotes in a header gets them.
        let quoted = manifest_changes("", "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n");
        assert_eq!(quoted[0].section, "target.'cfg(unix)'.dependencies");
    }

    #[test]
    fn manifest_patches() {
        let old = "[patch.crates-io]\nserde = { path = \"../serde\" }\n";
        let new = "[patch.crates-io]\nserde = { git = \"https://example.com/serde\" }\n[replace]\n\"log:0.4.0\" = { path = \"log\" }\n";
        let c = manifest_changes(old, new);
        let keys: Vec<(&str, &str)> = c
            .iter()
            .map(|m| (m.section.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            keys,
            [("patch.crates-io", "serde"), ("replace", "log:0.4.0")]
        );
    }
}
