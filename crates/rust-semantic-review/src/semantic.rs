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
use std::rc::Rc;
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
    /// Descriptions of external items taken from the previous tree, as
    /// nothing that changed can change them.
    pub kept_descriptions: usize,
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
        // What a workspace that has to be loaded again resolved.
        let mut stale = None;
        let updated = match cache.0.remove(&rel_dir) {
            Some(mut ws) => match ws.update(&root, trust) {
                Ok(true) => Some(ws),
                // Dropped before the next load, to not hold both at once.
                // Freeing a large workspace's database takes seconds: on
                // a thread of its own, it is done while `cargo metadata`
                // runs for the next load.
                result => {
                    if matches!(result, Ok(false)) {
                        stale = ws.take_stale();
                    }
                    std::thread::spawn(move || drop(ws));
                    None
                }
            },
            None => None,
        };
        stats.updated += usize::from(updated.is_some());
        let ws = match updated {
            Some(ws) => ws,
            None => match load(&dir, trust, target_dir, threads) {
                Ok((host, vfs, folders)) => {
                    let mut ws = Workspace {
                        host,
                        vfs,
                        folders,
                        vfs_root: root.clone(),
                        current: root.clone(),
                        affected: None,
                        resolved: HashMap::new(),
                        described: HashMap::new(),
                    };
                    if let Some(stale) = stale {
                        ws.carry_over(stale, |id| {
                            analysis.items.get(id).map(|i| i.info.file.as_str())
                        });
                    }
                    ws
                }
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
        let mut ext_methods: Vec<(String, BTreeMap<String, DefPos>)> = Vec::new();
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
            if !r.ext_methods.is_empty() {
                ext_methods.push((id.clone(), r.ext_methods));
            }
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
        let ra = host.analysis();
        let describer = Describer::new(&ra, host.raw_database(), vfs, (paths, depth), &goto_config);
        stats.kept_descriptions += ws.described.len();
        ws.described = describe_externals(&describer, &mut texts, &ws.described, analysis);
        describe_methods(&describer, ext_methods, analysis);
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
    /// Method call sites that call a method outside the analyzed crates
    /// (the standard library's, a dependency's), by `line:column`, with
    /// where that method is defined.
    ext_methods: BTreeMap<String, DefPos>,
    resolved_sites: usize,
    unresolved: u32,
}

/// Where a definition is: its file and the start of its name.
type DefPos = (ra_ap_vfs::FileId, TextSize);

fn def_pos(nav: &NavigationTarget) -> DefPos {
    (
        nav.file_id,
        nav.focus_range.unwrap_or(nav.full_range).start(),
    )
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
        let text = texts.get(paths.disk, rel)?;
        let position = |pos: LineCol| FilePosition {
            file_id,
            offset: TextSize::from(text.offset(pos) as u32),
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
        let mut ranges: Vec<(LineCol, LineCol, Target, DefPos)> = Vec::new();
        let mut targets: BTreeSet<String> = BTreeSet::new();
        for call in calls {
            let target = target_of(vfs, paths, texts, by_name_pos, &call.target);
            if let Target::Item(t) = &target {
                targets.insert(t.clone());
            }
            for range in call.ranges {
                if range.file_id == file_id {
                    let start = text.linecol(range.range.start().into());
                    let end = text.linecol(range.range.end().into());
                    ranges.push((start, end, target.clone(), def_pos(&call.target)));
                }
            }
        }
        // Check every syntactic call site; ask "go to definition" for
        // those the call hierarchy doesn't list (e.g. inside macros).
        let mut site_refs: BTreeMap<String, Ref> = BTreeMap::new();
        let mut ext_methods: BTreeMap<String, DefPos> = BTreeMap::new();
        let (mut resolved_sites, mut unresolved) = (0, 0);
        let goto = |texts: &mut Texts, pos: LineCol| {
            let result = catch_unwind(AssertUnwindSafe(|| {
                ra.goto_definition(position(pos), &goto_config)
            }));
            let Ok(Ok(Some(info))) = result else {
                return None;
            };
            // Several definitions (e.g. ambiguous macro code): unknown.
            let [nav] = info.info.as_slice() else {
                return None;
            };
            Some((target_of(vfs, paths, texts, by_name_pos, nav), def_pos(nav)))
        };
        for site in &item.call_sites {
            let listed = ranges
                .iter()
                .find(|(start, end, ..)| *start <= site.pos && site.pos < *end)
                .map(|(.., t, def)| (t.clone(), *def));
            let target = match listed {
                // A standard library method that only forwards to a trait
                // impl, such as `into()` to `From::from`: the impl, if it
                // is one of the analyzed crates'.
                Some((Target::Other, def)) if site.method && forwards(&text, site.pos) => {
                    match goto(texts, site.pos) {
                        Some((Target::Item(t), def)) => Some((Target::Item(t), def)),
                        _ => Some((Target::Other, def)),
                    }
                }
                Some(t) => Some(t),
                None => goto(texts, site.pos),
            };
            match target {
                Some((Target::Item(t), _)) => {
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
                Some((Target::Other, def)) => {
                    resolved_sites += 1;
                    // A method of the standard library or a dependency
                    // links to its description (see [`describe_methods`]).
                    if site.method {
                        let at = format!("{}:{}", site.pos.line, site.pos.column);
                        ext_methods.insert(at, def);
                    }
                }
                None => unresolved += 1,
            }
        }
        targets.remove(id);
        Some(Resolved {
            calls: targets,
            site_refs,
            ext_methods,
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
        let Some(text) = texts.get(paths.disk, &item.info.file) else {
            continue;
        };
        for field in item.fields.iter().filter(|f| names.contains(&f.name)) {
            let position = FilePosition {
                file_id,
                offset: TextSize::from(text.offset(field.pos) as u32),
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
                    let pos = file_text.linecol(range.start().into());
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

/// Describes items outside the analyzed crates with rust-analyzer's
/// answers about them, for one loaded workspace.
struct Describer<'a> {
    ra: &'a ra_ap_ide::Analysis,
    db: &'a ra_ap_ide_db::RootDatabase,
    vfs: &'a Vfs,
    paths: Paths<'a>,
    goto_config: &'a GotoDefinitionConfig<'a>,
    hover_config: HoverConfig<'a>,
    /// The whole checkout, as the VFS has it and on disk.
    vfs_tree: PathBuf,
    disk_tree: PathBuf,
    /// Where the items described may be defined, see [`allowed_sources`].
    allowed: Vec<PathBuf>,
    /// The paths [`public_path`] found, by item and calling crate.
    public_paths:
        std::cell::RefCell<HashMap<(ra_ap_hir::ModuleDef, ra_ap_hir::Crate), Option<String>>>,
}

impl<'a> Describer<'a> {
    fn new(
        ra: &'a ra_ap_ide::Analysis,
        db: &'a ra_ap_ide_db::RootDatabase,
        vfs: &'a Vfs,
        (paths, depth): (Paths<'a>, usize),
        goto_config: &'a GotoDefinitionConfig<'a>,
    ) -> Self {
        let hover_config = HoverConfig {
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
        let tree = |dir: &Path| dir.ancestors().nth(depth).unwrap_or(dir).to_path_buf();
        let (vfs_tree, disk_tree) = (tree(paths.vfs), tree(paths.disk));
        let allowed = allowed_sources(&vfs_tree);
        Describer {
            ra,
            db,
            vfs,
            paths,
            goto_config,
            hover_config,
            vfs_tree,
            disk_tree,
            allowed,
            public_paths: Default::default(),
        }
    }

    /// rust-analyzer's hover text and documentation link for the name at
    /// `position`.
    fn hover(&self, position: FilePosition) -> Option<(String, Option<String>)> {
        let hover = self
            .ra
            .hover(
                &self.hover_config,
                FileRange {
                    file_id: position.file_id,
                    range: TextRange::empty(position.offset),
                },
            )
            .ok()??;
        let url = self
            .ra
            .external_docs(position, None, None)
            .ok()
            .and_then(|l| l.web_url);
        Some((hover.info.markup.as_str().to_string(), url))
    }

    /// The description of the item defined at `nav`, from the hover text
    /// and documentation link of a name that refers to it.
    fn describe(
        &self,
        nav: &NavigationTarget,
        (markup, url): (String, Option<String>),
    ) -> Option<External> {
        // Only describe items whose source is in the checkout, the
        // toolchain or Cargo's download directory: a path dependency
        // could point at any file on this machine.
        let source = self
            .vfs
            .file_path(nav.file_id)
            .as_path()
            .map(|p| PathBuf::from(p.as_str()))
            .filter(|p| self.allowed.iter().any(|a| p.starts_with(a)))?;
        // An item of the checkout (another crate of the repository) is
        // shown where it is defined. rust-analyzer's documentation link for
        // it is a guess at docs.rs, which has an unpublished crate, or this
        // version of it, rarely.
        let (url, location) = match source.strip_prefix(&self.vfs_tree) {
            Ok(rel) => {
                let line = std::fs::read_to_string(self.disk_tree.join(rel))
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
        let mut ext = external_from(nav, &markup, url)?;
        ext.location = location;
        Some(ext)
    }
}

/// Describes the items outside the analyzed crates that the code names
/// (the standard library and dependencies): rust-analyzer's hover at one
/// place that names each of them gives its declaration and docs. Only
/// what the analyzed code refers to is looked up, not whole crates.
///
/// `kept` has the descriptions that still hold from the previous tree
/// (see [`Workspace::described`]); returns those of this tree.
fn describe_externals(
    d: &Describer,
    texts: &mut Texts,
    kept: &Described,
    analysis: &mut Analysis,
) -> Described {
    let mut described = Described::new();
    // One place in the code per external path.
    let mut sites: BTreeMap<String, (String, LineCol)> = BTreeMap::new();
    for item in analysis.items.values() {
        for (path, pos) in &item.ext_sites {
            sites
                .entry(path.clone())
                .or_insert_with(|| (item.info.file.clone(), *pos));
        }
    }
    for (path, (rel, pos)) in sites {
        if analysis.externals.contains_key(&path) {
            continue;
        }
        if let Some((_, _, ext)) = kept.get(&path).filter(|(r, p, _)| *r == rel && *p == pos) {
            if let Some(ext) = ext {
                analysis.externals.insert(path.clone(), ext.clone());
            }
            described.insert(path, (rel, pos, ext.clone()));
            continue;
        }
        let ext = describe_external(d, texts, &path, &rel, pos);
        if let Some(ext) = &ext {
            analysis.externals.insert(path.clone(), ext.clone());
        }
        described.insert(path, (rel, pos, ext));
    }
    described
}

/// The description of the item outside the analyzed crates that `path`
/// names at `pos` in the file `rel`.
fn describe_external(
    d: &Describer,
    texts: &mut Texts,
    path: &str,
    rel: &str,
    pos: LineCol,
) -> Option<External> {
    let file_id = d.paths.file_id(d.vfs, rel)?;
    let text = texts.get(d.paths.disk, rel)?;
    let offset = TextSize::from(text.offset(pos) as u32);
    let position = FilePosition { file_id, offset };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let nav = d.ra.goto_definition(position, d.goto_config).ok()??;
        let [nav] = nav.info.as_slice() else {
            return None;
        };
        d.describe(nav, d.hover(position)?)
            .filter(|ext| describes(ext, path) || reexports(d, path, file_id, ext))
    }));
    result.ok()?
}

/// Describes the methods outside the analyzed crates that method calls
/// call (`writer.flush()`, `names.push(…)`), and links each such call to
/// its method's description: `ext_methods` has the call sites of each
/// function by `line:column`, with where the method called is defined.
///
/// A method that implements a trait's (`BufWriter`'s `flush`) is the
/// trait's method (`Write::flush`), whose documentation is the one that
/// tells what it does. Each is described once, under the path that the
/// calling code would import its trait or type by, e.g.
/// `std::io::Write::flush` or `std::collections::HashMap::insert`.
fn describe_methods(
    d: &Describer,
    ext_methods: Vec<(String, BTreeMap<String, DefPos>)>,
    analysis: &mut Analysis,
) {
    let mut paths: HashMap<DefPos, Option<String>> = HashMap::new();
    for (id, sites) in ext_methods {
        let Some(caller) = d.paths.file_id(d.vfs, &analysis.items[&id].info.file) else {
            continue;
        };
        for (at, def) in sites {
            let path = paths
                .entry(def)
                .or_insert_with(|| {
                    let (path, ext) = describe_method(d, def, caller)?;
                    analysis.externals.entry(path.clone()).or_insert(ext);
                    Some(path)
                })
                .clone();
            if let Some(path) = path
                && let Some(item) = analysis.items.get_mut(&id)
            {
                item.info.source_refs.entry(at).or_insert(Ref {
                    id: None,
                    path,
                    member: None,
                });
            }
        }
    }
}

/// Describes the method defined at `def`, called from the file `caller`
/// (see [`describe_methods`]), with the path it is described under.
fn describe_method(
    d: &Describer,
    def: DefPos,
    caller: ra_ap_vfs::FileId,
) -> Option<(String, External)> {
    // A method of the analyzed crates that the analysis has no item for
    // (generated by a macro, say) is not outside them.
    if d.paths.rel(d.vfs, def.0).is_some() {
        return None;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let (file_id, offset) = def;
        let decl =
            d.ra.goto_declaration(FilePosition { file_id, offset }, d.goto_config)
                .ok()??;
        let [nav] = decl.info.as_slice() else {
            return None;
        };
        let (file_id, offset) = def_pos(nav);
        let (markup, url) = d.hover(FilePosition { file_id, offset })?;
        let mut ext = d.describe(nav, (markup, None))?;
        if !matches!(ext.kind, Kind::Fn | Kind::Method) {
            return None;
        }
        // rust-analyzer calls a trait's methods functions.
        ext.kind = Kind::Method;
        let owner = method_owner(d, (file_id, offset), caller)?;
        ext.url = match &owner {
            Owner::Path(path) => url.and_then(|u| public_docs_url(&u, &ext.module, path)),
            Owner::Primitive(name) => Some(format!(
                "https://doc.rust-lang.org/stable/std/primitive.{name}.html#method.{}",
                ext.name
            )),
        }
        .filter(|_| ext.location.is_none());
        ext.module = owner.path();
        Some((format!("{}::{}", ext.module, ext.name), ext))
    }));
    result.ok()?
}

/// The trait or type whose method a method is.
enum Owner {
    /// A trait or a type that has a path, as the calling code would import
    /// it: `std::io::Write`.
    Path(String),
    /// A primitive type: `str`, `slice`, `char`, `f64`, …
    Primitive(String),
}

impl Owner {
    /// The path the owner's methods are described under: a primitive type
    /// is under `std::primitive`.
    fn path(&self) -> String {
        match self {
            Owner::Path(p) => p.clone(),
            Owner::Primitive(p) => format!("std::primitive::{p}"),
        }
    }
}

/// The owner of the method whose name is at `def`, see [`Owner`].
fn method_owner(
    d: &Describer,
    (file_id, offset): DefPos,
    caller: ra_ap_vfs::FileId,
) -> Option<Owner> {
    use ra_ap_hir::{self as hir, AsAssocItem, AssocItemContainer};
    use ra_ap_syntax::{AstNode, SyntaxKind, ast};
    let db = d.db;
    let sema = hir::Semantics::new(db);
    let file = sema.parse_guess_edition(file_id);
    let token = file
        .syntax()
        .token_at_offset(offset)
        .find(|t| t.kind() == SyntaxKind::IDENT)?;
    let func = token.parent_ancestors().find_map(ast::Fn::cast)?;
    let assoc = sema.to_fn_def(&func)?.as_assoc_item(db)?;
    let owner = match assoc.container(db) {
        AssocItemContainer::Trait(t) => hir::ModuleDef::Trait(t),
        AssocItemContainer::Impl(i) => {
            let ty = i.self_ty(db);
            match ty.as_adt() {
                Some(adt) => hir::ModuleDef::Adt(adt),
                None if ty.is_slice() => return Some(Owner::Primitive("slice".into())),
                None => {
                    let name = ty.as_builtin()?.name();
                    return Some(Owner::Primitive(name.as_str().to_string()));
                }
            }
        }
    };
    let caller = sema.file_to_module_def(caller)?;
    d.public_paths
        .borrow_mut()
        .entry((owner, caller.krate(db)))
        .or_insert_with(|| public_path(db, owner, caller))
        .clone()
        .map(Owner::Path)
}

/// The shortest path by which `caller` can name `def`, an item of another
/// crate, from that crate's root: where rustdoc documents it, unless it is
/// re-exported closer to the root. The standard library's items are named
/// through `std` (or, in a `no_std` crate, `core` or `alloc`), which
/// re-exports `core` and `alloc`. rust-analyzer's own `find_path` gives
/// the name in scope, which for the prelude's traits and types is just
/// their name.
fn public_path(
    db: &ra_ap_ide_db::RootDatabase,
    def: ra_ap_hir::ModuleDef,
    caller: ra_ap_hir::Module,
) -> Option<String> {
    use ra_ap_hir::{ModuleDef, ScopeDef};
    /// Paths longer than this aren't searched.
    const MAX_DEPTH: usize = 5;
    let def_crate = def.module(db)?.krate(db);
    let deps = caller.krate(db).dependencies(db);
    let def_name = deps
        .iter()
        .find(|d| d.krate == def_crate)
        .map(|d| d.name.as_str().to_string())
        .or_else(|| {
            let name = def_crate.display_name(db)?;
            Some(name.to_string().replace('-', "_"))
        })?;
    let std = |n: &str| matches!(n, "std" | "core" | "alloc");
    let start: Vec<(ra_ap_hir::Crate, String)> = if std(&def_name) {
        ["std", "core", "alloc"]
            .iter()
            .filter_map(|n| {
                let d = deps.iter().find(|d| d.name.as_str() == *n)?;
                Some((d.krate, n.to_string()))
            })
            .collect()
    } else {
        vec![(def_crate, def_name)]
    };
    for (krate, name) in start {
        let mut queue = std::collections::VecDeque::from([(krate.root_module(db), vec![name])]);
        let mut seen = HashSet::new();
        while let Some((module, path)) = queue.pop_front() {
            for (name, item) in module.scope(db, Some(caller)) {
                let ScopeDef::ModuleDef(item) = item else {
                    continue;
                };
                let mut path = path.clone();
                path.push(name.as_str().to_string());
                if item == def {
                    return Some(path.join("::"));
                }
                if let ModuleDef::Module(child) = item
                    && path.len() < MAX_DEPTH
                    && seen.insert(child)
                {
                    queue.push_back((child, path));
                }
            }
        }
    }
    None
}

/// rust-analyzer's documentation link for a method of `defined` (the
/// trait or type as its definition path has it, e.g.
/// `core::iter::traits::iterator::Iterator`), moved to where rustdoc
/// documents it: `public`, the path the code would import it by, e.g.
/// `std::iter::Iterator`. rustdoc has no page under private modules
/// (`traits::iterator`). Only within the documentation of one crate, or
/// of the standard library's crates, which are all on one site.
fn public_docs_url(url: &str, defined: &str, public: &str) -> Option<String> {
    let (page, fragment) = url.split_once('#')?;
    let (dir, file) = page.rsplit_once('/')?;
    let (def_mod, _) = defined.rsplit_once("::")?;
    let (pub_mod, _) = public.rsplit_once("::")?;
    let base = dir.strip_suffix(&def_mod.replace("::", "/"))?;
    let std = |p: &str| matches!(p.split("::").next(), Some("std" | "core" | "alloc"));
    let same_crate = def_mod.split("::").next() == pub_mod.split("::").next();
    if !same_crate && !(std(def_mod) && std(pub_mod)) {
        return None;
    }
    Some(format!(
        "{base}{}/{file}#{fragment}",
        pub_mod.replace("::", "/")
    ))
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

/// Whether `ext`, rust-analyzer's description of the item a name refers
/// to, is about the item the analysis means by `path`: same name, and from
/// the same crate (the standard library re-exports `core` and `alloc` as
/// `std`).
fn describes(ext: &External, path: &str) -> bool {
    let (Some(path_crate), Some(path_name)) = (path.split("::").next(), path.rsplit("::").next())
    else {
        return false;
    };
    let module_crate = ext.module.split("::").next().unwrap_or_default();
    let std = |c: &str| matches!(c, "std" | "core" | "alloc");
    let same_crate = path_crate == module_crate || (std(path_crate) && std(module_crate));
    ext.name == path_name && same_crate
}

/// Whether `path`, as the code in `file_id` can write it, leads to the item
/// that `ext` describes although another crate defines it: `serde` re-exports
/// `serde_core`'s items, so `serde::de::IgnoredAny` is defined in
/// `serde_core::de::ignored_any`.
fn reexports(d: &Describer, path: &str, file_id: ra_ap_vfs::FileId, ext: &External) -> bool {
    use ra_ap_hir::{self as hir, ItemInNs};
    let Some(module) = hir::Semantics::new(d.db).file_to_module_def(file_id) else {
        return false;
    };
    let segments = path.split("::").map(hir::Name::new_root);
    let Some(mut items) = module.resolve_mod_path(d.db, segments) else {
        return false;
    };
    items.any(|item| {
        let (ItemInNs::Types(def) | ItemInNs::Values(def)) = item else {
            return false;
        };
        let Some(defined_in) = def.module(d.db) else {
            return false;
        };
        let krate = defined_in.krate(d.db);
        let (Some(krate_name), Some(in_crate)) = (
            krate.display_name(d.db),
            def.canonical_path(d.db, krate.edition(d.db)),
        ) else {
            return false;
        };
        format!("{}::{in_crate}", krate_name.crate_name())
            == format!("{}::{}", ext.module, ext.name)
    })
}

/// Builds the description of the item defined at `nav` from
/// rust-analyzer's answers.
fn external_from(nav: &NavigationTarget, markup: &str, url: Option<String>) -> Option<External> {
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
    let pos = text.linecol(start.into());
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

impl Cache {
    /// Forgets the workspaces without freeing them, at the end of a run:
    /// freeing a large workspace's database takes seconds, and the
    /// process is about to exit.
    pub fn leak(&mut self) {
        std::mem::forget(std::mem::take(&mut self.0));
    }
}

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
    /// After [`Workspace::carry_over`], what the previous tree's
    /// workspace found for the external paths whose site is in a crate
    /// that is the same in this tree; then what this tree's found.
    described: Described,
}

/// What [`describe_externals`] found for each external path: the site it
/// asked rust-analyzer at (a file and a position) and the description, if
/// any.
type Described = HashMap<String, (String, LineCol, Option<External>)>;

/// What a workspace resolved for a tree, kept when the next tree needs a
/// new load (its project model changed: a manifest, the lock file, …),
/// for [`Workspace::carry_over`].
struct Stale {
    /// The functions' calls, by item.
    resolved: HashMap<String, Resolved>,
    /// The files that the calls' `ext_methods` are defined in: their
    /// paths, relative to the tree (true) or absolute.
    files: HashMap<ra_ap_vfs::FileId, (bool, PathBuf)>,
    /// The fingerprints of the crates of each file of the tree (see
    /// [`file_prints`]).
    prints: HashMap<String, Vec<u64>>,
    described: Described,
}

impl Workspace {
    /// Takes what the workspace resolved out of it, to keep it without
    /// the database.
    fn take_stale(&mut self) -> Option<Stale> {
        let prints = file_prints(&self.host, &self.vfs, &self.vfs_root)?;
        let mut files = HashMap::new();
        for (file, _) in self.resolved.values().flat_map(|r| r.ext_methods.values()) {
            files.entry(*file).or_insert_with(|| {
                let path = self.vfs.file_path(*file).to_string();
                match Path::new(&path).strip_prefix(&self.vfs_root) {
                    Ok(rel) => (true, rel.to_path_buf()),
                    Err(_) => (false, PathBuf::from(path)),
                }
            });
        }
        Some(Stale {
            resolved: std::mem::take(&mut self.resolved),
            files,
            prints,
            described: std::mem::take(&mut self.described),
        })
    }

    /// After a new load: takes over what the previous tree's workspace
    /// resolved for the functions of the crates that are the same in
    /// both, down to their dependencies (see [`file_prints`]). They are
    /// then kept like those of an updated workspace's unaffected crates.
    /// `file_of` gives the file of an item in this tree.
    fn carry_over<'a>(&mut self, stale: Stale, file_of: impl Fn(&str) -> Option<&'a str>) {
        let Some(prints) = file_prints(&self.host, &self.vfs, &self.vfs_root) else {
            return;
        };
        // The stale files in this workspace's file system.
        let files: HashMap<ra_ap_vfs::FileId, Option<ra_ap_vfs::FileId>> = stale
            .files
            .iter()
            .map(|(old, (in_tree, path))| {
                let path = if *in_tree {
                    self.vfs_root.join(path)
                } else {
                    path.clone()
                };
                let new = vfs_path(&path).and_then(|p| self.vfs.file_id(&p));
                (*old, new.map(|(id, _)| id))
            })
            .collect();
        for (id, mut resolved) in stale.resolved {
            let same = file_of(&id).is_some_and(|file| {
                prints
                    .get(file)
                    .is_some_and(|p| stale.prints.get(file) == Some(p))
            });
            if !same {
                continue;
            }
            let mut found = true;
            for (file, _) in resolved.ext_methods.values_mut() {
                match files.get(file).copied().flatten() {
                    Some(new) => *file = new,
                    None => found = false,
                }
            }
            if found {
                self.resolved.insert(id, resolved);
            }
        }
        let same = |file: &str| {
            prints
                .get(file)
                .is_some_and(|p| stale.prints.get(file) == Some(p))
        };
        self.described = stale.described;
        self.described.retain(|_, (file, ..)| same(file));
        // No crate of a function taken over is affected by a change.
        self.affected = Some(HashSet::new());
    }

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
        // A description asked in a file of crates that no change can
        // affect still holds. The others are made again: after a new
        // load whose calls were all kept (see `carry_over`), nothing has
        // made rust-analyzer infer the bodies they are asked in, so
        // making all of them again takes nearly as long as resolving
        // the calls.
        let paths = Paths {
            vfs: &self.vfs_root,
            disk: root,
        };
        self.described.retain(|_, (file, ..)| {
            paths
                .file_id(&self.vfs, file)
                .and_then(|f| ra.relevant_crates_for(f).ok())
                .is_some_and(|c| !c.is_empty() && c.iter().all(|c| !affected.contains(c)))
        });
        self.affected = Some(affected);
        self.current = root.to_path_buf();
        Ok(true)
    }
}

/// For each Rust file of the tree `root` (by its path in it), the sorted
/// fingerprints of the crates it is part of. A crate's fingerprint is a
/// hash of everything that rust-analyzer's analysis of its code depends
/// on: its files' paths and contents, its edition, `cfg`s, environment
/// and toolchain, and its dependencies' names and fingerprints. Paths
/// inside the tree are relative to it, so two checkouts of the same code
/// give the same fingerprints. A crate outside the tree (of the registry
/// or the toolchain) is taken to have the contents its path says.
/// `None` if rust-analyzer fails.
fn file_prints(host: &AnalysisHost, vfs: &Vfs, root: &Path) -> Option<HashMap<String, Vec<u64>>> {
    use ra_ap_ide_db::base_db::{SourceDatabase, all_crates};
    use std::hash::{Hash, Hasher};
    let db = host.raw_database();
    let root_str = root.to_str()?.to_string();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let in_tree = |file| {
            let path = vfs.file_path(file).to_string();
            Path::new(&path)
                .strip_prefix(root)
                .ok()
                .map(|rel| rel.to_string_lossy().into_owned())
                .ok_or(path)
        };
        // Absolute paths of the tree in the crates' data (the manifest
        // directory in the environment, …).
        let norm = |s: String| s.replace(&root_str, "<tree>");
        let mut done: HashMap<Crate, u64> = HashMap::new();
        // Dependencies first: a crate's are in `done` when it is hashed.
        fn order(
            db: &ra_ap_ide_db::RootDatabase,
            krate: Crate,
            seen: &mut HashSet<Crate>,
            out: &mut Vec<Crate>,
        ) {
            if !seen.insert(krate) {
                return;
            }
            for dep in &krate.data(db).dependencies {
                order(db, dep.crate_id, seen, out);
            }
            out.push(krate);
        }
        let (mut seen, mut sorted) = (HashSet::new(), Vec::new());
        for &krate in all_crates(db).iter() {
            order(db, krate, &mut seen, &mut sorted);
        }
        for krate in sorted {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let data = krate.data(db);
            let source_root = db.file_source_root(data.root_file_id).source_root_id(db);
            let source_root = db.source_root(source_root).source_root(db);
            match in_tree(data.root_file_id) {
                Err(path) if source_root.is_library => path.hash(&mut h),
                root_file => {
                    root_file.hash(&mut h);
                    let mut files: Vec<_> = source_root.iter().map(|f| (in_tree(f), f)).collect();
                    files.sort();
                    for (path, file) in files {
                        path.hash(&mut h);
                        db.file_text(file).text(db).hash(&mut h);
                    }
                }
            }
            norm(format!(
                "{:?} {:?} {:?} {} {:?} {:?} {:?} {:?}",
                data.edition,
                data.origin,
                data.crate_attrs,
                data.is_proc_macro,
                data.proc_macro_cwd,
                krate.cfg_options(db),
                krate.env(db),
                krate.workspace_data(db),
            ))
            .hash(&mut h);
            let mut deps: Vec<_> = data
                .dependencies
                .iter()
                .map(|d| {
                    (
                        d.name.to_string(),
                        done.get(&d.crate_id).copied(),
                        d.is_prelude(),
                        d.is_sysroot(),
                    )
                })
                .collect();
            deps.sort();
            deps.hash(&mut h);
            done.insert(krate, h.finish());
        }
        let ra = host.analysis();
        let mut out = HashMap::new();
        for (file, path) in vfs.iter() {
            let Some(rel) = path
                .as_path()
                .and_then(|p| Path::new(p.as_str()).strip_prefix(root).ok())
            else {
                continue;
            };
            if rel.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let mut prints: Vec<u64> = ra
                .relevant_crates_for(file)
                .ok()?
                .iter()
                .filter_map(|c| done.get(c).copied())
                .collect();
            prints.sort();
            prints.dedup();
            if !prints.is_empty() {
                out.insert(rel.to_string_lossy().into_owned(), prints);
            }
        }
        Some(out)
    }));
    result.ok()?
}

/// Whether a file at `rel` may be a target that Cargo finds by its path:
/// adding or removing one adds or removes a crate. Also true for some
/// modules (a file in a `tests` module directory, say). Cargo only
/// finds Rust files, so a Python test or a README there is none.
fn target_file(rel: &str) -> bool {
    if !rel.ends_with(".rs") {
        return false;
    }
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
struct Texts(HashMap<String, Option<Rc<Text>>>);

impl Texts {
    fn get(&mut self, root: &Path, rel: &str) -> Option<Rc<Text>> {
        if let Some(text) = self.0.get(rel) {
            return text.clone();
        }
        let text = std::fs::read_to_string(root.join(rel))
            .ok()
            .map(|t| Rc::new(Text::new(t)));
        self.0.insert(rel.to_string(), text.clone());
        text
    }
}

/// A file's contents with the offsets of its lines, to convert between
/// offsets and lines and columns without reading the file from its start
/// each time: a function's call sites take a conversion each.
struct Text {
    text: String,
    /// Where each line starts.
    lines: Vec<usize>,
}

impl Text {
    fn new(text: String) -> Self {
        let lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Text { text, lines }
    }

    /// As [`to_offset`].
    fn offset(&self, pos: LineCol) -> usize {
        let text = self.text.as_str();
        let line_start = match pos.line.saturating_sub(1) {
            0 => 0,
            n => self.lines.get(n).copied().unwrap_or(text.len()),
        };
        let line = &text[line_start..];
        line_start
            + line
                .char_indices()
                .nth(pos.column)
                .map_or(line.len(), |(i, _)| i)
    }

    /// As [`to_linecol`].
    fn linecol(&self, offset: u32) -> LineCol {
        let offset = (offset as usize).min(self.text.len());
        // The lines that start at or before the offset; the first does.
        let line = self.lines.partition_point(|&start| start <= offset);
        LineCol {
            line,
            column: self.text[self.lines[line - 1]..offset].chars().count(),
        }
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

/// Whether the method called at `pos` is one of the standard library's
/// that only forward to a trait impl, which rust-analyzer's "go to
/// definition" finds: `into` (`From::from`), `try_into` (`TryFrom`),
/// `to_string` (`Display::fmt`) and `parse` (`FromStr::from_str`).
fn forwards(text: &Text, pos: LineCol) -> bool {
    let name: String = text[text.offset(pos)..]
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    matches!(name.as_str(), "into" | "try_into" | "to_string" | "parse")
}

#[cfg(test)]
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
            "tests/test_cancel.py",
            "examples/README.md",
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
        // The indexed conversions agree, also past the end.
        for text in [text, "", "a", "a\n", "\n\né"] {
            let indexed = Text::new(text.to_string());
            for offset in (0..=text.len() as u32 + 1)
                .filter(|&o| text.is_char_boundary((o as usize).min(text.len())))
            {
                let lc = to_linecol(text, offset);
                assert_eq!(indexed.linecol(offset), lc, "{text:?} {offset}");
                assert_eq!(indexed.offset(lc), to_offset(text, lc), "{text:?} {lc:?}");
            }
            for (line, column) in [(0, 0), (1, 9), (2, 0), (7, 3)] {
                let lc = LineCol { line, column };
                assert_eq!(indexed.offset(lc), to_offset(text, lc), "{text:?} {lc:?}");
            }
        }
    }
}
