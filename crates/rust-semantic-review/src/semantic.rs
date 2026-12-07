//! Precise call resolution with rust-analyzer, used as a library.
//!
//! The syntactic analysis in [`crate::analyze`] cannot know the type of a
//! method call's receiver, nor what a macro does with its arguments, so it
//! leaves those call sites unresolved. Here rust-analyzer's type inference
//! answers "what does this function call?" for every function.
//!
//! By default no code from the analyzed project is executed: build scripts
//! are not run and procedural macros are not expanded. Only `cargo metadata`
//! is invoked, which may download (but never builds) dependency sources.
//! With [`Trust::Trusted`] (for sandboxed environments), build scripts run
//! and proc macros are expanded, so rust-analyzer also sees generated code.

use crate::analyze::{Analysis, LineCol};
use crate::source::Trust;
use anyhow::{Context, Result};
use model::{Call, External, Kind, Ref, Use, UseCtx};
use ra_ap_hir::ChangeWithProcMacros;
use ra_ap_ide::{
    AnalysisHost, CallHierarchyConfig, Crate, FilePosition, FileRange, FindAllRefsConfig,
    GotoDefinitionConfig, HoverConfig, HoverDocFormat, NavigationTarget, SubstTyLen, SymbolKind,
    TextRange, TextSize,
};
use ra_ap_ide_db::ra_fixture::RaFixtureConfig;
use ra_ap_load_cargo::{
    LoadCargoConfig, ProcMacroServerChoice, ProjectFolders, SourceRootConfig, load_workspace,
};
use ra_ap_paths::{AbsPathBuf, Utf8PathBuf};
use ra_ap_project_model::{
    CargoConfig, CargoFeatures, ProjectManifest, ProjectWorkspace, RustLibSource, Sysroot,
    TargetDirectoryConfig,
};
use ra_ap_vfs::{Change as VfsChange, Vfs, VfsPath};
use std::collections::BTreeMap;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Debug, Default)]
pub struct Stats {
    /// Functions rust-analyzer answered for.
    pub functions: usize,
    /// Call sites whose target rust-analyzer determined.
    pub resolved_sites: usize,
    /// Call sites it could not resolve either.
    pub unresolved_sites: usize,
    /// Items outside the analyzed crates it described.
    pub externals: usize,
    /// Workspaces that failed to load, with the error: their items keep
    /// the syntactic results.
    pub failed: Vec<String>,
    /// Threads that resolved the calls.
    pub threads: usize,
    /// Workspaces that were already loaded for another tree and given
    /// this tree's files, instead of being loaded again.
    pub updated: usize,
    /// Functions whose calls were taken from the previous tree, as nothing
    /// that changed can change them.
    pub kept: usize,
    /// Seconds spent loading (or updating) the workspaces, resolving the calls, and
    /// determining the public API and describing external items.
    pub load_secs: f64,
    pub calls_secs: f64,
    pub rest_secs: f64,
}

/// What a call site refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// A function or method of the analyzed crates.
    Item(String),
    /// Something else: a function of another crate, a constructor, a
    /// closure, … Known, but not an edge of the call graph.
    Other,
}

/// Replaces each function's calls with what rust-analyzer's type inference
/// says. Every call site found by the syntactic pass is checked, including
/// method calls and calls inside macro invocations; sites it can't resolve
/// are counted as unresolved instead of guessed.
///
/// Also finds where the fields in `fields` (by struct) are accessed, see
/// [`field_accesses`].
///
/// `manifest_dirs` are the directories whose `Cargo.toml` should be
/// loaded; each is loaded as a cargo workspace. `cache` keeps them loaded
/// for the next tree of the same run (see [`Cache`]). `tree` is the
/// checkout that `root` is in (the repository's top when only a
/// subdirectory is analyzed), whose other crates can be described.
#[allow(clippy::too_many_arguments)]
pub fn refine(
    root: &Path,
    tree: &Path,
    manifest_dirs: &[PathBuf],
    trust: Trust,
    target_dir: Option<&Path>,
    cache: &mut Cache,
    fields: &BTreeMap<String, BTreeSet<String>>,
    analysis: &mut Analysis,
) -> Result<Stats> {
    let root = std::fs::canonicalize(root)?;
    // How deep `root` is in its checkout.
    let depth = root
        .strip_prefix(std::fs::canonicalize(tree)?)
        .map_or(0, |r| r.components().count());
    let threads = threads();
    let mut stats = Stats {
        threads,
        ..Stats::default()
    };
    let mut texts = Texts::default();
    // Where each analyzed item's name is, to map results back to items.
    let mut by_name_pos: HashMap<(String, LineCol), String> = HashMap::new();
    for (id, item) in &analysis.items {
        if let Some(pos) = item.name_pos {
            by_name_pos.insert((item.info.file.clone(), pos), id.clone());
        }
    }
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut fields_done: BTreeSet<String> = BTreeSet::new();
    // Crates whose public API rust-analyzer determined.
    let mut api_done: BTreeSet<String> = BTreeSet::new();
    for dir in manifest_dirs {
        let dir = std::fs::canonicalize(dir)?;
        let rel_dir = dir.strip_prefix(&root).unwrap_or(&dir).to_path_buf();
        let started = Instant::now();
        let updated = match cache.0.remove(&rel_dir) {
            Some(mut ws) => match ws.update(&root, trust) {
                Ok(true) => Some(ws),
                // Dropped before the next load, to not hold both at once.
                _ => None,
            },
            None => None,
        };
        stats.updated += usize::from(updated.is_some());
        let ws = match updated {
            Some(ws) => ws,
            None => match load(&dir, trust, target_dir, threads) {
                Ok((host, vfs, folders)) => Workspace {
                    host,
                    vfs,
                    folders,
                    vfs_root: root.clone(),
                    current: root.clone(),
                    affected: None,
                    resolved: HashMap::new(),
                },
                Err(e) => {
                    let rel = rel_dir.display().to_string();
                    let rel = if rel.is_empty() { ".".to_string() } else { rel };
                    stats.failed.push(format!("{rel}: {e:#}"));
                    continue;
                }
            },
        };
        let ws = cache.0.entry(rel_dir).insert_entry(ws).into_mut();
        let (host, vfs) = (&ws.host, &ws.vfs);
        let paths = Paths {
            vfs: &ws.vfs_root,
            disk: &root,
        };
        let loaded = Instant::now();
        let ids: Vec<String> = analysis
            .items
            .iter()
            .filter(|(id, item)| has_calls(item) && item.name_pos.is_some() && !done.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        let ctx = Resolver {
            vfs,
            paths,
            by_name_pos: &by_name_pos,
            analysis,
        };
        // A function of a crate that no changed file can affect calls what
        // it called in the previous tree.
        let ra = host.analysis();
        let mut crates_of: HashMap<&str, bool> = HashMap::new();
        let mut unaffected = |id: &String| -> bool {
            let Some(affected) = &ws.affected else {
                return false;
            };
            let file = analysis.items[id].info.file.as_str();
            *crates_of.entry(file).or_insert_with(|| {
                paths
                    .file_id(vfs, file)
                    .and_then(|f| ra.relevant_crates_for(f).ok())
                    .is_some_and(|c| !c.is_empty() && c.iter().all(|c| !affected.contains(c)))
            })
        };
        let (kept, to_resolve): (Vec<String>, Vec<String>) = ids
            .into_iter()
            .partition(|id| ws.resolved.contains_key(id) && unaffected(id));
        stats.kept += kept.len();
        let mut resolved = ctx.resolve_all(host, &to_resolve, threads);
        resolved.extend(kept.iter().map(|id| ws.resolved.get(id).cloned()));
        let mut now = HashMap::new();
        for (id, r) in to_resolve.into_iter().chain(kept).zip(resolved) {
            let Some(r) = r else {
                continue;
            };
            now.insert(id.clone(), r.clone());
            done.insert(id.clone());
            stats.functions += 1;
            stats.resolved_sites += r.resolved_sites;
            stats.unresolved_sites += r.unresolved as usize;
            let item = analysis.items.get_mut(&id).unwrap();
            item.info.calls = r.calls.into_iter().map(|to| Call { to }).collect();
            item.info.unresolved_calls = r.unresolved;
            item.info.source_refs.extend(r.site_refs);
            // A function called is no longer only "used".
            let calls = item.info.calls.clone();
            item.info
                .uses
                .retain(|u| !calls.iter().any(|c| c.to == u.to));
        }
        ws.resolved = now;
        field_accesses(
            &host.analysis(),
            vfs,
            paths,
            &mut texts,
            fields,
            &mut fields_done,
            analysis,
        );
        let called = Instant::now();
        crate::public_api::apply(
            &crate::public_api::Ctx {
                db: host.raw_database(),
                vfs,
                paths,
                by_name_pos: &by_name_pos,
            },
            analysis,
            &mut api_done,
        );
        let goto_config = GotoDefinitionConfig {
            ra_fixture: RaFixtureConfig::default(),
        };
        describe_externals(
            &host.analysis(),
            vfs,
            (paths, depth),
            &mut texts,
            analysis,
            &goto_config,
        );
        stats.load_secs += (loaded - started).as_secs_f64();
        stats.calls_secs += (called - loaded).as_secs_f64();
        stats.rest_secs += called.elapsed().as_secs_f64();
    }
    // rust-analyzer sees the code behind `#[cfg(test)]` too; it is never
    // part of the public API.
    for item in analysis.items.values_mut().filter(|i| i.info.test_only) {
        item.info.public = false;
        item.info.public_paths.clear();
    }
    // Re-exported items of other crates show their docs.
    for item in analysis.items.values_mut() {
        if let Some(ext) = item
            .info
            .reexport_of
            .as_ref()
            .and_then(|p| analysis.externals.get(p))
        {
            item.info.docs = ext.docs.clone();
        }
    }
    stats.externals = analysis.externals.len();
    Ok(stats)
}

/// How many threads resolve the calls: `RUST_SEMANTIC_REVIEW_THREADS`, or
/// one per CPU core (at most 8).
///
/// The threads share one rust-analyzer database, so more threads use
/// barely more memory: what rust-analyzer computes for one function it
/// keeps for all. The cap is a guess: it was only measured up to 4 cores,
/// and the threads wait for each other more often the more there are.
/// Whether `item` has calls to resolve: a function, or a constant or
/// static whose value calls something (`const HOOK: Hook = Hook::new(f)`).
fn has_calls(item: &crate::analyze::ItemData) -> bool {
    let kind = item.info.kind;
    kind.is_callable()
        || matches!(kind, Kind::Const | Kind::Static | Kind::AssocConst)
            && !item.call_sites.is_empty()
}

fn threads() -> usize {
    std::env::var("RUST_SEMANTIC_REVIEW_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)))
}

/// What rust-analyzer says about one function's calls.
#[derive(Clone)]
struct Resolved {
    /// The analyzed functions it calls.
    calls: BTreeSet<String>,
    /// Method call sites with their targets, by `line:column`.
    site_refs: BTreeMap<String, Ref>,
    resolved_sites: usize,
    unresolved: u32,
}

/// Resolves functions' calls in one loaded workspace.
struct Resolver<'a> {
    vfs: &'a Vfs,
    paths: Paths<'a>,
    by_name_pos: &'a HashMap<(String, LineCol), String>,
    analysis: &'a Analysis,
}

impl Resolver<'_> {
    /// The calls of each of `ids`, in that order (`None` where
    /// rust-analyzer had no answer). `threads` threads take the functions
    /// one at a time, each with its own snapshot of the database.
    fn resolve_all(
        &self,
        host: &AnalysisHost,
        ids: &[String],
        threads: usize,
    ) -> Vec<Option<Resolved>> {
        let next = AtomicUsize::new(0);
        // The database snapshots are made here: the host can't be shared
        // between threads.
        let work = |ra: ra_ap_ide::Analysis| {
            let mut texts = Texts::default();
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(id) = ids.get(i) else {
                    return out;
                };
                out.push((i, self.resolve(&ra, &mut texts, id)));
            }
        };
        let mut results: Vec<Option<Resolved>> = Vec::new();
        results.resize_with(ids.len(), || None);
        let parts = if threads <= 1 {
            vec![work(host.analysis())]
        } else {
            std::thread::scope(|s| {
                let handles: Vec<_> = (0..threads)
                    .map(|_| {
                        let ra = host.analysis();
                        s.spawn(|| work(ra))
                    })
                    .collect();
                // A panic outside `catch_unwind` (not one of
                // rust-analyzer's) is a bug of this tool: pass it on.
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        };
        for (i, r) in parts.into_iter().flatten() {
            results[i] = r;
        }
        results
    }

    /// Asks rust-analyzer what the function (or constant or static) `id`
    /// calls. Every call site found by the syntactic pass is checked,
    /// including method calls and calls inside macro invocations.
    fn resolve(&self, ra: &ra_ap_ide::Analysis, texts: &mut Texts, id: &str) -> Option<Resolved> {
        let (vfs, paths, by_name_pos) = (self.vfs, self.paths, self.by_name_pos);
        let item = &self.analysis.items[id];
        let call_config = CallHierarchyConfig {
            exclude_tests: true,
            ra_fixture: RaFixtureConfig::default(),
        };
        let goto_config = GotoDefinitionConfig {
            ra_fixture: RaFixtureConfig::default(),
        };
        let rel = &item.info.file;
        let file_id = paths.file_id(vfs, rel)?;
        let text = texts.get(paths.disk, rel)?.to_string();
        let position = |pos: LineCol| FilePosition {
            file_id,
            offset: TextSize::from(to_offset(&text, pos) as u32),
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            ra.outgoing_calls(&call_config, position(item.name_pos.unwrap()))
        }));
        let calls = match result {
            Ok(Ok(Some(calls))) => calls,
            // The call hierarchy may only know functions: the value of a
            // constant or static is checked site by site below.
            _ if !item.info.kind.is_callable() => Vec::new(),
            _ => return None,
        };

        // Where each call goes, by the range of its call site.
        let mut ranges: Vec<(LineCol, LineCol, Target)> = Vec::new();
        let mut targets: BTreeSet<String> = BTreeSet::new();
        for call in calls {
            let target = target_of(vfs, paths, texts, by_name_pos, &call.target);
            if let Target::Item(t) = &target {
                targets.insert(t.clone());
            }
            for range in call.ranges {
                if range.file_id == file_id {
                    let start = to_linecol(&text, range.range.start().into());
                    let end = to_linecol(&text, range.range.end().into());
                    ranges.push((start, end, target.clone()));
                }
            }
        }
        // Check every syntactic call site; ask "go to definition" for
        // those the call hierarchy doesn't list (e.g. inside macros).
        let mut site_refs: BTreeMap<String, Ref> = BTreeMap::new();
        let (mut resolved_sites, mut unresolved) = (0, 0);
        let goto = |texts: &mut Texts, pos: LineCol| {
            let result = catch_unwind(AssertUnwindSafe(|| {
                ra.goto_definition(position(pos), &goto_config)
            }));
            let Ok(Ok(Some(info))) = result else {
                return None;
            };
            let found: Vec<Target> = info
                .info
                .iter()
                .map(|nav| target_of(vfs, paths, texts, by_name_pos, nav))
                .collect();
            // Several definitions (e.g. ambiguous macro code): unknown.
            (found.len() == 1).then(|| found[0].clone())
        };
        for site in &item.call_sites {
            let listed = ranges
                .iter()
                .find(|(start, end, _)| *start <= site.pos && site.pos < *end)
                .map(|(.., t)| t.clone());
            let target = match listed {
                // A standard library method that only forwards to a trait
                // impl, such as `into()` to `From::from`: the impl, if it
                // is one of the analyzed crates'.
                Some(Target::Other) if site.method && forwards(&text, site.pos) => {
                    match goto(texts, site.pos) {
                        Some(Target::Item(t)) => Some(Target::Item(t)),
                        _ => Some(Target::Other),
                    }
                }
                Some(t) => Some(t),
                None => goto(texts, site.pos),
            };
            match target {
                Some(Target::Item(t)) => {
                    resolved_sites += 1;
                    let callable = self
                        .analysis
                        .items
                        .get(&t)
                        .is_some_and(|i| i.info.kind.is_callable());
                    if callable {
                        // A method name links to its method. So does a
                        // path that only rust-analyzer resolved, such as
                        // `other_crate::f` in a module with a glob import
                        // from outside the analyzed crates, which could
                        // bring any name: its call site in the viewer is
                        // where the link is.
                        let at = if site.method {
                            Some(site.pos)
                        } else if site.target.as_ref() != Some(&t) {
                            site.path_start
                        } else {
                            None
                        };
                        if let Some(at) = at {
                            site_refs.insert(
                                format!("{}:{}", at.line, at.column),
                                Ref {
                                    id: Some(t.clone()),
                                    path: t.clone(),
                                    member: None,
                                },
                            );
                        }
                        targets.insert(t);
                    }
                }
                Some(Target::Other) => resolved_sites += 1,
                None => unresolved += 1,
            }
        }
        targets.remove(id);
        Some(Resolved {
            calls: targets,
            site_refs,
            resolved_sites,
            unresolved,
        })
    }
}

/// Finds every access to the fields in `fields` (by struct id) that are
/// in this workspace: field expressions (`x.tasks`, whatever the type of
/// `x` is spelled as), struct expressions and patterns, also inside macro
/// calls whose arguments rust-analyzer can map back to the source. Each
/// access links the field's name in the item it is in (a function,
/// constant or static) to the struct, as `self.tasks` does in the
/// syntactic pass, and that item uses the struct.
///
/// Only the fields a PR adds or changes are searched, as a search per
/// field costs about as much as resolving the calls of the items whose
/// source has the field's name in it.
fn field_accesses(
    ra: &ra_ap_ide::Analysis,
    vfs: &Vfs,
    paths: Paths,
    texts: &mut Texts,
    fields: &BTreeMap<String, BTreeSet<String>>,
    done: &mut BTreeSet<String>,
    analysis: &mut Analysis,
) {
    let config = FindAllRefsConfig {
        search_scope: None,
        ra_fixture: RaFixtureConfig::default(),
        exclude_imports: true,
        exclude_tests: false,
    };
    // The items that can access a field, by file: (first line, last line,
    // id).
    let mut spans: HashMap<&str, Vec<(usize, usize, &str)>> = HashMap::new();
    for (id, item) in &analysis.items {
        let kind = item.info.kind;
        if kind.is_callable() || matches!(kind, Kind::Const | Kind::Static | Kind::AssocConst) {
            let last = item.info.line + item.source.lines().count().max(1) - 1;
            spans.entry(item.info.file.as_str()).or_default().push((
                item.info.line,
                last,
                id.as_str(),
            ));
        }
    }
    // What each item accesses: (item, position, struct, field).
    let mut found: Vec<(String, LineCol, String, String)> = Vec::new();
    let mut searched: Vec<(String, String)> = Vec::new();
    for (ty, names) in fields {
        let Some(item) = analysis.items.get(ty) else {
            continue;
        };
        if done.contains(ty) {
            continue;
        }
        let Some(file_id) = paths.file_id(vfs, &item.info.file) else {
            continue;
        };
        done.insert(ty.clone());
        let Some(text) = texts.get(paths.disk, &item.info.file).map(str::to_string) else {
            continue;
        };
        for field in item.fields.iter().filter(|f| names.contains(&f.name)) {
            let position = FilePosition {
                file_id,
                offset: TextSize::from(to_offset(&text, field.pos) as u32),
            };
            let result = catch_unwind(AssertUnwindSafe(|| ra.find_all_refs(position, &config)));
            let Ok(Ok(Some(results))) = result else {
                continue;
            };
            searched.push((ty.clone(), field.name.clone()));
            for (file, ranges) in results.iter().flat_map(|r| &r.references) {
                let Some(rel) = paths.rel(vfs, *file) else {
                    continue;
                };
                let Some(file_text) = texts.get(paths.disk, &rel) else {
                    continue;
                };
                let in_file = spans.get(rel.as_str()).map_or(&[][..], Vec::as_slice);
                for (range, _) in ranges {
                    let pos = to_linecol(file_text, range.start().into());
                    // The innermost item around it: a method, not its impl.
                    let user = in_file
                        .iter()
                        .filter(|(first, last, _)| *first <= pos.line && pos.line <= *last)
                        .min_by_key(|(first, last, _)| last - first);
                    if let Some((.., user)) = user {
                        found.push((user.to_string(), pos, ty.clone(), field.name.clone()));
                    }
                }
            }
        }
    }
    for (ty, field) in searched {
        analysis
            .items
            .get_mut(&ty)
            .unwrap()
            .info
            .searched_fields
            .push(field);
    }
    for (user, pos, ty, field) in found {
        let item = analysis.items.get_mut(&user).unwrap();
        item.info.source_refs.insert(
            format!("{}:{}", pos.line, pos.column),
            Ref {
                id: Some(ty.clone()),
                path: format!("{ty}::{field}"),
                member: Some(field),
            },
        );
        if user != ty && !item.info.uses.iter().any(|u| u.to == ty) {
            item.info.uses.insert(Use {
                to: ty,
                ctx: UseCtx::Body,
            });
        }
    }
}

/// Describes the items outside the analyzed crates that the code names
/// (the standard library and dependencies): rust-analyzer's hover at one
/// place that names each of them gives its declaration and docs. Only
/// what the analyzed code refers to is looked up, not whole crates.
fn describe_externals(
    ra: &ra_ap_ide::Analysis,
    vfs: &Vfs,
    (paths, depth): (Paths, usize),
    texts: &mut Texts,
    analysis: &mut Analysis,
    goto_config: &GotoDefinitionConfig,
) {
    let config = HoverConfig {
        links_in_hover: true,
        memory_layout: None,
        documentation: true,
        keywords: false,
        format: HoverDocFormat::Markdown,
        max_trait_assoc_items_count: Some(12),
        max_fields_count: Some(12),
        max_enum_variants_count: Some(12),
        max_subst_ty_len: SubstTyLen::Hide,
        show_drop_glue: false,
        ra_fixture: RaFixtureConfig::default(),
    };
    // One place in the code per external path.
    let mut sites: BTreeMap<String, (String, LineCol)> = BTreeMap::new();
    for item in analysis.items.values() {
        for (path, pos) in &item.ext_sites {
            sites
                .entry(path.clone())
                .or_insert_with(|| (item.info.file.clone(), *pos));
        }
    }
    // The whole checkout, as the VFS has it and on disk.
    let tree = |dir: &Path| dir.ancestors().nth(depth).unwrap_or(dir).to_path_buf();
    let (vfs_tree, disk_tree) = (tree(paths.vfs), tree(paths.disk));
    let allowed = allowed_sources(&vfs_tree);
    for (path, (rel, pos)) in sites {
        if analysis.externals.contains_key(&path) {
            continue;
        }
        let Some(file_id) = paths.file_id(vfs, &rel) else {
            continue;
        };
        let Some(text) = texts.get(paths.disk, &rel) else {
            continue;
        };
        let offset = TextSize::from(to_offset(text, pos) as u32);
        let position = FilePosition { file_id, offset };
        let result = catch_unwind(AssertUnwindSafe(|| {
            let nav = ra.goto_definition(position, goto_config).ok()??;
            let [nav] = nav.info.as_slice() else {
                return None;
            };
            let hover = ra
                .hover(
                    &config,
                    FileRange {
                        file_id,
                        range: TextRange::empty(offset),
                    },
                )
                .ok()??;
            let url = ra
                .external_docs(position, None, None)
                .ok()
                .and_then(|l| l.web_url);
            Some((nav.clone(), hover.info.markup.as_str().to_string(), url))
        }));
        let Ok(Some((nav, markup, url))) = result else {
            continue;
        };
        // Only describe items whose source is in the checkout, the
        // toolchain or Cargo's download directory: a path dependency
        // could point at any file on this machine.
        let source = vfs
            .file_path(nav.file_id)
            .as_path()
            .map(|p| PathBuf::from(p.as_str()));
        let Some(source) = source.filter(|p| allowed.iter().any(|a| p.starts_with(a))) else {
            continue;
        };
        // An item of the checkout (another crate of the repository) is
        // shown where it is defined. rust-analyzer's documentation link for
        // it is a guess at docs.rs, which has an unpublished crate, or this
        // version of it, rarely.
        let (url, location) = match source.strip_prefix(&vfs_tree) {
            Ok(rel) => {
                let line = std::fs::read_to_string(disk_tree.join(rel))
                    .ok()
                    .map(|text| {
                        let at = nav.focus_range.unwrap_or(nav.full_range).start();
                        to_linecol(&text, at.into()).line
                    });
                let rel = rel.to_string_lossy().replace('\\', "/");
                (
                    None,
                    Some(line.map_or(rel.clone(), |l| format!("{rel}:{l}"))),
                )
            }
            Err(_) => (url, None),
        };
        if let Some(mut ext) = external_from(&path, &nav, &markup, url) {
            ext.location = location;
            analysis.externals.insert(path, ext);
        }
    }
}

/// Directories whose files may be described: the checkout, the toolchain
/// (sysroot) and Cargo's registry and git checkouts.
fn allowed_sources(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    if let Some(home) = cargo_home {
        for sub in ["registry", "git"] {
            if let Ok(p) = std::fs::canonicalize(home.join(sub)) {
                out.push(p);
            }
        }
    }
    if let Ok(o) = std::process::Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        && let Ok(p) = std::fs::canonicalize(String::from_utf8_lossy(&o.stdout).trim())
    {
        out.push(p);
    }
    out
}

/// Builds the description of `path` from rust-analyzer's answers, if they
/// are about the item the analysis means by `path`.
fn external_from(
    path: &str,
    nav: &NavigationTarget,
    markup: &str,
    url: Option<String>,
) -> Option<External> {
    let kind = match nav.kind? {
        SymbolKind::Module | SymbolKind::CrateRoot => Kind::Mod,
        SymbolKind::Struct => Kind::Struct,
        SymbolKind::Enum => Kind::Enum,
        SymbolKind::Union => Kind::Union,
        SymbolKind::Trait => Kind::Trait,
        SymbolKind::TypeAlias => Kind::TypeAlias,
        SymbolKind::Function => Kind::Fn,
        SymbolKind::Method => Kind::Method,
        SymbolKind::Const => Kind::Const,
        SymbolKind::Static => Kind::Static,
        SymbolKind::Macro => Kind::Macro,
        SymbolKind::Variant => Kind::Variant,
        _ => return None,
    };
    let (module, sig, docs) = parse_hover(markup)?;
    let name = nav.name.to_string();
    // The same item: same name, and from the same crate (the standard
    // library re-exports `core` and `alloc` as `std`).
    let (path_crate, path_name) = (path.split("::").next()?, path.rsplit("::").next()?);
    let module_crate = module.split("::").next()?;
    let std = |c: &str| matches!(c, "std" | "core" | "alloc");
    let same_crate = path_crate == module_crate || (std(path_crate) && std(module_crate));
    if name != path_name || !same_crate {
        return None;
    }
    // Functions are laid out like the analyzed ones; an associated
    // function's hover starts with its impl header.
    let sig = match (kind, sig.split_once('\n')) {
        (Kind::Fn | Kind::Method, Some((header, f))) if header.starts_with("impl") => {
            format!("{header}\n{}", crate::analyze::wrap_fn_sig(f))
        }
        (Kind::Fn | Kind::Method, _) => crate::analyze::wrap_fn_sig(&sig),
        _ => sig,
    };
    Some(External {
        kind,
        module,
        name,
        sig,
        docs,
        url,
        location: None,
    })
}

/// Splits rust-analyzer's hover text: the module path, the declaration
/// and the docs.
fn parse_hover(markup: &str) -> Option<(String, String, String)> {
    const OPEN: &str = "```rust\n";
    const CLOSE: &str = "\n```";
    let block = |s: &str| -> Option<(String, usize)> {
        let rest = s.strip_prefix(OPEN)?;
        let end = rest.find(CLOSE)?;
        Some((rest[..end].to_string(), OPEN.len() + end + CLOSE.len()))
    };
    let markup = markup.trim_start();
    let (first, used) = block(markup)?;
    let rest = &markup[used..];
    let (module, sig, rest) = match rest.strip_prefix("\n\n").and_then(block) {
        Some((sig, used2)) => (first, sig, &rest[2 + used2..]),
        None => return None,
    };
    // A horizontal rule separates the docs.
    let docs = ["\n---\n", "\n___\n"]
        .iter()
        .filter_map(|rule| rest.find(rule).map(|i| i + rule.len()))
        .min()
        .map_or(String::new(), |i| rest[i..].trim().to_string());
    Some((module, sig, docs))
}

/// The analyzed item a navigation target points at, by its name position.
fn target_of(
    vfs: &Vfs,
    paths: Paths,
    texts: &mut Texts,
    by_name_pos: &HashMap<(String, LineCol), String>,
    nav: &NavigationTarget,
) -> Target {
    let Some(rel) = paths.rel(vfs, nav.file_id) else {
        return Target::Other;
    };
    let start = nav.focus_range.unwrap_or(nav.full_range).start();
    let Some(text) = texts.get(paths.disk, &rel) else {
        return Target::Other;
    };
    let pos = to_linecol(text, start.into());
    match by_name_pos.get(&(rel, pos)) {
        Some(id) => Target::Item(id.clone()),
        None => Target::Other,
    }
}

/// Loaded workspaces, by their directory relative to the analyzed tree,
/// for the next tree that a run analyzes.
///
/// The trees of a run (the base and the head, the index and the working
/// tree, …) mostly have the same files. Instead of loading the next tree
/// from scratch, its workspace gets the files that differ, as an editor's
/// changes: rust-analyzer then only recomputes what depends on them, and
/// reuses everything else, such as the standard library's and the
/// dependencies' name resolution and type inference.
#[derive(Default)]
pub struct Cache(HashMap<PathBuf, Workspace>);

/// A loaded workspace.
struct Workspace {
    host: AnalysisHost,
    vfs: Vfs,
    folders: SourceRootConfig,
    /// The tree it was loaded from, whose paths the VFS has.
    vfs_root: PathBuf,
    /// The tree whose files it has now.
    current: PathBuf,
    /// The crates that the last update could change the analysis of: those
    /// with a changed file and their dependents. `None` after a load.
    affected: Option<HashSet<Crate>>,
    /// The functions' calls in the previous tree, by item.
    resolved: HashMap<String, Resolved>,
}

impl Workspace {
    /// Gives the workspace the files of the tree `root`. False when that
    /// takes loading it again: when a file changed that the project model
    /// comes from (a manifest, the lock file, Cargo's or the toolchain's
    /// configuration), or with `Trust::Trusted`, any file but Rust source
    /// files other than build scripts, as build scripts may read them.
    fn update(&mut self, root: &Path, trust: Trust) -> Result<bool> {
        let changes = tree_changes(&self.current, root)?;
        let model_input = |rel: &str| {
            let path = Path::new(rel);
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let rust = name.ends_with(".rs") && name != "build.rs";
            match trust {
                Trust::Trusted => !rust,
                Trust::Untrusted => {
                    name.ends_with(".toml")
                        || matches!(name, "Cargo.lock" | "rust-toolchain" | "build.rs")
                        || path.components().any(|c| c.as_os_str() == ".cargo")
                }
            }
        };
        let model_changed = changes
            .iter()
            .any(|c| model_input(&c.rel) || (c.new.is_some() != c.existed && target_file(&c.rel)));
        if model_changed {
            return Ok(false);
        }
        for c in changes.into_iter().filter(|c| c.rel.ends_with(".rs")) {
            let path = vfs_path(&self.vfs_root.join(&c.rel)).context("a path is not UTF-8")?;
            self.vfs.set_file_contents(path, c.new);
        }
        let mut change = ChangeWithProcMacros::default();
        let mut created_or_deleted = false;
        let files = self.vfs.take_changes();
        // The crates of the changed files, before the change (except for
        // added files, which have none yet) and after it (except for removed
        // ones, which have none any more).
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for (&id, file) in &files {
            if !file.is_created() {
                before.push(id);
            }
            if file.exists() {
                after.push(id);
            }
        }
        let mut changed_crates = HashSet::new();
        let mut add_crates = |host: &AnalysisHost, ids: &[ra_ap_vfs::FileId]| -> Result<()> {
            let ra = host.analysis();
            for &file in ids {
                changed_crates.extend(ra.relevant_crates_for(file)?);
            }
            Ok(())
        };
        add_crates(&self.host, &before).map_err(|_| anyhow::anyhow!("cancelled"))?;
        for (_, file) in files {
            created_or_deleted |= file.is_created_or_deleted();
            let text = match file.change {
                VfsChange::Create(bytes, _) | VfsChange::Modify(bytes, _) => {
                    String::from_utf8(bytes).ok()
                }
                VfsChange::Delete => None,
            };
            change.change_file(file.file_id, text);
        }
        if created_or_deleted {
            change.set_roots(self.folders.partition(&self.vfs));
        }
        self.host.apply_change(change);
        add_crates(&self.host, &after).map_err(|_| anyhow::anyhow!("cancelled"))?;
        let ra = self.host.analysis();
        let mut affected = HashSet::new();
        for krate in changed_crates {
            affected.extend(
                ra.transitive_rev_deps(krate)
                    .map_err(|_| anyhow::anyhow!("cancelled"))?,
            );
        }
        self.affected = Some(affected);
        self.current = root.to_path_buf();
        Ok(true)
    }
}

/// Whether a file at `rel` may be a target that Cargo finds by its path:
/// adding or removing one adds or removes a crate. Also true for some
/// modules (a file in a `tests` module directory, say).
fn target_file(rel: &str) -> bool {
    let names: Vec<&str> = rel.rsplit('/').take(4).collect();
    let name = |i: usize| names.get(i).copied().unwrap_or("");
    let target_dir = |i: usize| {
        matches!(name(i), "tests" | "examples" | "benches")
            || (name(i) == "bin" && name(i + 1) == "src")
    };
    (matches!(name(0), "lib.rs" | "main.rs") && name(1) == "src")
        || target_dir(1)
        || (name(0) == "main.rs" && target_dir(2))
}

/// A file that differs between two trees.
struct FileChange {
    /// Its path, relative to the trees.
    rel: String,
    /// Its contents in the new tree, `None` if it doesn't have it.
    new: Option<Vec<u8>>,
    /// Whether the old tree has it.
    existed: bool,
}

/// The files that differ between two trees. `.git` and `target`
/// directories are left out.
fn tree_changes(old: &Path, new: &Path) -> Result<Vec<FileChange>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                if !matches!(entry.file_name().to_str(), Some(".git" | "target")) {
                    walk(root, &path, out)?;
                }
            } else {
                out.insert(path.strip_prefix(root)?.to_path_buf());
            }
        }
        Ok(())
    }
    let (mut a, mut b) = (BTreeSet::new(), BTreeSet::new());
    walk(old, old, &mut a)?;
    walk(new, new, &mut b)?;
    let mut changes = Vec::new();
    for rel in a.union(&b) {
        let read = |root: &Path| std::fs::read(root.join(rel)).ok();
        let (before, after) = (read(old), read(new));
        if before != after {
            let rel = rel.to_str().context("a path is not UTF-8")?.to_string();
            changes.push(FileChange {
                rel,
                new: after,
                existed: before.is_some(),
            });
        }
    }
    Ok(changes)
}

fn load(
    dir: &Path,
    trust: Trust,
    target_dir: Option<&Path>,
    threads: usize,
) -> Result<(AnalysisHost, Vfs, SourceRootConfig)> {
    let target_dir_config = match target_dir.map(|d| Utf8PathBuf::from_path_buf(d.to_path_buf())) {
        Some(Ok(d)) => TargetDirectoryConfig::Directory(d),
        Some(Err(d)) => anyhow::bail!("target directory is not UTF-8: {}", d.display()),
        None => TargetDirectoryConfig::None,
    };
    let cargo = CargoConfig {
        sysroot: Some(RustLibSource::Discover),
        // The syntactic analysis sees code behind every `cfg(feature)`;
        // enable all features so that rust-analyzer does too.
        features: CargoFeatures::All,
        // `cfg(test)` for the analyzed crates, as the rust-analyzer
        // language server sets it. rust-analyzer expands `#[test]` to
        // `#[cfg(test)]`: without it, test functions and `#[cfg(test)]`
        // modules have no body to infer types in. Code behind
        // `cfg(not(test))` is then inactive and keeps the syntactic results.
        set_test: true,
        // Where `cargo check` builds the build scripts and proc macros.
        target_dir_config,
        ..Default::default()
    };
    let trusted = trust == Trust::Trusted;
    let load = LoadCargoConfig {
        // Build scripts and proc macros are the project's own code: run
        // them only when the environment is trusted (sandboxed).
        load_out_dirs_from_check: trusted,
        with_proc_macro_server: if trusted {
            ProcMacroServerChoice::Sysroot
        } else {
            ProcMacroServerChoice::None
        },
        // Without this, the first functions' calls make one thread compute
        // each crate's name resolution while the other threads wait for it.
        // Prefilling computes it for independent crates in parallel (and
        // also builds symbol and import indexes, which the tool doesn't
        // use). With one thread there is nothing to gain.
        prefill_caches: threads > 1,
        num_worker_threads: threads,
        proc_macro_processes: usize::from(trusted),
    };
    discover_sysroot(dir, &cargo);
    // As `load_workspace_at` does, keeping the source root configuration
    // to add files later.
    let abs = AbsPathBuf::assert_utf8(dir.to_path_buf());
    let manifest = ProjectManifest::discover_single(&abs)?;
    let mut workspace = ProjectWorkspace::load(manifest, &cargo, &|_| {})?;
    if load.load_out_dirs_from_check {
        let build_scripts = workspace.run_build_scripts(&cargo, &|_| {})?;
        workspace.set_build_scripts(build_scripts);
    }
    let folders = ProjectFolders::new(std::slice::from_ref(&workspace), &[], None);
    let (db, vfs, _) = load_workspace(workspace, &cargo.extra_env, &load)?;
    Ok((
        AnalysisHost::with_database(db),
        vfs,
        folders.source_root_config,
    ))
}

/// Finds the toolchain's sysroot for `dir`, one load at a time.
///
/// When the toolchain has no `rust-src` component, rust-analyzer installs
/// it with `rustup component add rust-src` while it discovers the sysroot.
/// A second load in the same process at the same time (the tests run
/// several in parallel) would find the component missing or half-installed
/// and silently load without the standard library: then nothing from `std`
/// resolves, nor any method called on a value of a `std` type. Discovering
/// the sysroot here under a lock lets the install finish first; the load's
/// own discovery afterwards finds the component in place.
fn discover_sysroot(dir: &Path, cargo: &CargoConfig) {
    static LOCK: Mutex<()> = Mutex::new(());
    let Some(dir) = dir.to_str().and_then(|d| AbsPathBuf::try_from(d).ok()) else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    Sysroot::discover(&dir, &cargo.extra_env);
}

/// Where the analyzed tree is: on disk, and in the loaded workspace's
/// file system. They differ when the workspace was loaded from another
/// tree and then given this tree's files (see [`Cache`]).
#[derive(Clone, Copy)]
pub struct Paths<'a> {
    /// The tree whose paths the VFS has.
    pub vfs: &'a Path,
    /// The analyzed tree, whose files the analysis reads.
    pub disk: &'a Path,
}

impl Paths<'_> {
    /// The file at `rel`, a path relative to the tree.
    fn file_id(self, vfs: &Vfs, rel: &str) -> Option<ra_ap_vfs::FileId> {
        vfs.file_id(&vfs_path(&self.vfs.join(rel))?)
            .map(|(id, _)| id)
    }

    /// The tree-relative path of a file, if it is in the tree.
    pub fn rel(self, vfs: &Vfs, file: ra_ap_vfs::FileId) -> Option<String> {
        vfs.file_path(file)
            .as_path()
            .and_then(|p| Path::new(p.as_str()).strip_prefix(self.vfs).ok())
            .map(|p| p.display().to_string())
    }
}

fn vfs_path(path: &Path) -> Option<VfsPath> {
    Some(VfsPath::from(AbsPathBuf::try_from(path.to_str()?).ok()?))
}

/// File contents by path relative to the root, read on demand.
#[derive(Default)]
struct Texts(HashMap<String, Option<String>>);

impl Texts {
    fn get(&mut self, root: &Path, rel: &str) -> Option<&str> {
        self.0
            .entry(rel.to_string())
            .or_insert_with(|| std::fs::read_to_string(root.join(rel)).ok())
            .as_deref()
    }
}

/// Whether the method called at `pos` is one of the standard library's
/// that only forward to a trait impl, which rust-analyzer's "go to
/// definition" finds: `into` (`From::from`), `try_into` (`TryFrom`),
/// `to_string` (`Display::fmt`) and `parse` (`FromStr::from_str`).
fn forwards(text: &str, pos: LineCol) -> bool {
    let name: String = text[to_offset(text, pos)..]
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    matches!(name.as_str(), "into" | "try_into" | "to_string" | "parse")
}

fn to_offset(text: &str, pos: LineCol) -> usize {
    let line_start: usize = text
        .split_inclusive('\n')
        .take(pos.line.saturating_sub(1))
        .map(str::len)
        .sum();
    let line = &text[line_start..];
    line_start
        + line
            .char_indices()
            .nth(pos.column)
            .map_or(line.len(), |(i, _)| i)
}

pub(crate) fn to_linecol(text: &str, offset: u32) -> LineCol {
    let offset = (offset as usize).min(text.len());
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    LineCol {
        line: before.matches('\n').count() + 1,
        column: before[line_start..].chars().count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_text_is_split() {
        let markup = "\n```rust\ncore::result\n```\n\n```rust\npub enum Result<T, E> {\n    Ok(T),\n}\n```\n\n---\n\n`Result` is a type.";
        assert_eq!(
            parse_hover(markup),
            Some((
                "core::result".into(),
                "pub enum Result<T, E> {\n    Ok(T),\n}".into(),
                "`Result` is a type.".into()
            ))
        );
        // Without a module path it is not an item.
        assert_eq!(parse_hover("```rust\nlet x: u8\n```"), None);
    }

    #[test]
    fn cargo_targets_are_found_by_path() {
        for rel in [
            "src/lib.rs",
            "a/src/main.rs",
            "src/bin/tool.rs",
            "src/bin/tool/main.rs",
            "tests/it.rs",
            "a/tests/it/main.rs",
            "examples/demo.rs",
            "benches/b.rs",
        ] {
            assert!(target_file(rel), "{rel}");
        }
        for rel in [
            "src/env.rs",
            "src/parser/mod.rs",
            "tests/it/util.rs",
            "bin/x.rs",
        ] {
            assert!(!target_file(rel), "{rel}");
        }
    }

    #[test]
    fn offsets_round_trip() {
        let text = "fn a() {}\n// é\nfn bé() { x.y() }\n";
        for offset in [0, 3, 10, 18, 25, 28] {
            let lc = to_linecol(text, offset);
            assert_eq!(to_offset(text, lc), offset as usize, "{lc:?}");
        }
        assert_eq!(to_linecol(text, 18), LineCol { line: 3, column: 2 });
    }
}
