//! Rust Semantic Review: shows a pull request as changed Rust items.

mod advisories;
mod analyze;
mod browser;
mod commits;
mod css;
mod decl_macros;
mod default_features;
mod files;
mod hand_written;
mod imports;
mod javascript;
mod lockfile;
mod merge;
mod moved;
mod parts;
mod patch;
#[cfg(feature = "semantic")]
mod public_api;
mod python;
mod range_diff;
mod reformat;
mod reuse;
#[cfg(feature = "semantic")]
mod semantic;
mod semver;
mod semver_checks;
mod semver_lint_defaults;
mod sigdiff;
mod source;
mod stage;
#[cfg(test)]
mod tests;
mod unsafety;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "Explore a Rust pull request as changed items instead of changed lines",
    after_help = "Without a command, it reviews the uncommitted changes in the current directory, like `local`."
)]
struct Cli {
    /// `local` for the current directory if none is given.
    #[command(subcommand)]
    input: Option<Input>,
    /// Where to write the review page.
    #[arg(
        short,
        long,
        global = true,
        default_value = "rust-semantic-review.html"
    )]
    out: PathBuf,
    /// Open the page in the browser when it is written. This is the
    /// default when run in a terminal that can show a browser (not in CI
    /// or over SSH).
    #[arg(long, global = true, overrides_with = "no_open")]
    open: bool,
    /// Don't open the page in the browser.
    #[arg(long, global = true, overrides_with = "open")]
    no_open: bool,
    /// Also write the analysis as JSON.
    #[arg(long, global = true)]
    json: Option<PathBuf>,
    /// Skip rust-analyzer and resolve method calls by name only.
    #[arg(long, global = true)]
    syntax_only: bool,
    /// Allow running the analyzed project's build scripts and procedural
    /// macros, and keep its `.cargo/config.toml` and `rust-toolchain.toml`.
    /// Only use this in a sandboxed environment: the PR's code gets executed.
    #[arg(
        long,
        global = true,
        env = "RUST_SEMANTIC_REVIEW_TRUST_PROJECT_CODE",
        value_parser = clap::builder::FalseyValueParser::new()
    )]
    trust_project_code: bool,
    /// Also run cargo-semver-checks on the two versions and add what it
    /// finds to the SemVer labels. It builds both versions' rustdoc JSON,
    /// which runs build scripts and procedural macros: like
    /// `--trust-project-code`, only use this in a sandboxed environment.
    /// rust-analyzer stays in its mode (much faster without
    /// `--trust-project-code`).
    #[arg(long, global = true)]
    semver_checks: bool,
    /// With `--trust-project-code`: the cargo target directory for the
    /// build scripts and proc macros, shared by both versions (and the
    /// "since" one). Keep it between runs (e.g. in a CI cache) to only
    /// build the dependencies once. Defaults to a temporary directory.
    #[arg(
        long,
        global = true,
        env = "RUST_SEMANTIC_REVIEW_TARGET_DIR",
        requires = "trust_project_code"
    )]
    target_dir: Option<PathBuf>,
    /// The GitHub Actions run that builds the page, as
    /// `https://github.com/OWNER/REPO/actions/runs/N`, when the page is
    /// uploaded as one of its artifacts: the page's permalinks then point
    /// at the artifact (see the action's `post-comment.sh`).
    #[arg(long, global = true)]
    run_url: Option<String>,
    /// A clone of the RustSec advisory database
    /// (https://github.com/rustsec/advisory-db), to flag the changed
    /// `Cargo.lock` packages that advisories affect. Defaults to the one
    /// `cargo audit` keeps in `$CARGO_HOME/advisory-db`, if there is one.
    /// Nothing is fetched.
    #[arg(long, global = true, env = "RUST_SEMANTIC_REVIEW_ADVISORY_DB")]
    advisory_db: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Input {
    /// A GitHub pull request: `https://github.com/OWNER/REPO/pull/N` or `OWNER/REPO#N`.
    Pr {
        pr: String,
        /// Base revision (defaults to the merge base with the default branch).
        #[arg(long)]
        base: Option<String>,
        /// An earlier commit of the PR (in full): also write a page with
        /// only what changed since then, leaving out what the base branch
        /// changed in between. It goes next to `--out` (and `--json`), with
        /// `-since` added to the name, if the PR changed since then. Prints
        /// `since: changes`, `since: none` or `since: unavailable (reason)`
        /// on stdout, then `since-conflicted: N` if N files conflicted (see
        /// the docs). When the PR's merge base moved since then, it prints
        /// `base-change: rebase|merge OLD NEW N`, with N the commits from
        /// OLD to NEW. After a rebase, it also
        /// writes the range diff of the PR's commits since then (`git
        /// range-diff`), with `-range-diff` added to the name, and prints
        /// `range-diff: ` and its counts as JSON.
        #[arg(long, conflicts_with = "base")]
        since: Option<String>,
        /// Also save the analysis of the head here, so that a later run
        /// with `--since` this commit can reuse it with
        /// `--since-analysis`.
        #[arg(long)]
        save_head_analysis: Option<PathBuf>,
        /// The analysis of the `--since` commit that an earlier run saved
        /// with `--save-head-analysis`, used instead of analyzing that
        /// commit again if it fits exactly: the same tree, the same build
        /// of the tool and the same settings and toolchain. Otherwise it
        /// is analyzed. Prints `since-analysis: reused` or
        /// `since-analysis: analyzed (reason)` on stdout.
        #[arg(long, requires = "since")]
        since_analysis: Option<PathBuf>,
    },
    /// Two revisions of a local git repository.
    Git {
        repo: PathBuf,
        base: String,
        head: String,
    },
    /// Two directories with the old and new source tree.
    Dirs { base: PathBuf, head: PathBuf },
    /// A patch file, or a series of them, applied to a local repository.
    ///
    /// A file may hold emails from `git format-patch` (also GitHub's
    /// `.patch` URLs), applied with `git am`, or a plain diff, applied with
    /// `git apply`. It is applied in a temporary clone, so the repository
    /// and its working tree are not changed. The page compares the
    /// revision it was applied to with the result.
    ///
    /// Several files are applied on top of each other, in the given order.
    /// The page then has a menu to choose between the whole series and what
    /// each patch changes on top of the ones before it.
    Patch {
        /// The patch files in the order to apply them, or `-` to read one
        /// from stdin.
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
        /// The repository, or a subdirectory of it to analyze only that.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// The revision to apply the patches to.
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// The uncommitted changes of a local repository, to choose what to
    /// stage (and unstage). The default without a command.
    ///
    /// The page shows what `git add` would stage: the changes from the
    /// index to the working tree. Its verdicts choose what to stage, and
    /// its command stages them with `local --apply`. When something is
    /// staged, a second page (`-staged` added to the name) shows the
    /// changes from `HEAD` to the index, to choose what to unstage.
    // `stage` is its name from before, which the commands of existing pages
    // use.
    #[command(alias = "stage")]
    Local {
        /// The repository, or a subdirectory of it to analyze only that.
        #[arg(default_value = ".")]
        repo: PathBuf,
        /// Leave out untracked files. By default the page has them (not
        /// ignored ones), folded in a section of their own, as `git add -A`
        /// would stage them.
        #[arg(long)]
        tracked_only: bool,
        /// Stage (or unstage) what a page chose, from the JSON its command
        /// passes (`-` for stdin), instead of making a page. Changes nothing if the
        /// index or one of the files changed since the page was made.
        #[arg(long, value_name = "FILE")]
        apply: Option<PathBuf>,
    },
}

const TEMPLATE: &str = include_str!("../../viewer/assets/explorer.html");
const IOSEVKA_400: &[u8] = include_bytes!("../../viewer/assets/fonts/iosevka-400.woff2");
const IOSEVKA_700: &[u8] = include_bytes!("../../viewer/assets/fonts/iosevka-700.woff2");
const STYLE: &str = include_str!("../../viewer/assets/explorer.css");
// Built by build.rs from the `viewer` crate.
const GLUE: &str = include_str!(concat!(env!("OUT_DIR"), "/viewer.js"));
// Gzipped, like the data (see `render_page`).
const WASM_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/viewer_bg.wasm.gz"));

/// An environment variable from before the rename, still read when the
/// new one is unset.
fn old_env(old: &str, new: &str) -> Option<std::ffi::OsString> {
    let value = std::env::var_os(old)?;
    eprintln!("warning: `{old}` is deprecated, use `{new}`");
    std::env::var_os(new).is_none().then_some(value)
}

// rust-analyzer allocates a lot: mimalloc makes the analysis of a large
// workspace about 13% faster than the system allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> Result<()> {
    let mut cli = Cli::parse();
    if let Some(v) = old_env(
        "RUST_PR_EXPLORER_TRUST_PROJECT_CODE",
        "RUST_SEMANTIC_REVIEW_TRUST_PROJECT_CODE",
    ) {
        // As `FalseyValueParser` reads the new one.
        let off = ["", "0", "false", "no", "off", "n", "f"];
        cli.trust_project_code |= !off.contains(&v.to_string_lossy().to_lowercase().as_str());
    }
    if let Some(v) = old_env(
        "RUST_PR_EXPLORER_TARGET_DIR",
        "RUST_SEMANTIC_REVIEW_TARGET_DIR",
    ) {
        cli.target_dir.get_or_insert(v.into());
    }
    let trust = if cli.trust_project_code {
        eprintln!("trusting project code: build scripts and proc macros may run");
        source::Trust::Trusted
    } else {
        source::Trust::Untrusted
    };
    let input = match cli.input.take() {
        Some(input) => input,
        None if stage::in_repository(Path::new(".")) => Input::Local {
            repo: ".".into(),
            tracked_only: false,
            apply: None,
        },
        None => {
            // The reason goes last, where it is seen.
            Cli::command().print_help()?;
            eprintln!(
                "\nThe current directory is not in a git repository: run it in one to review its uncommitted changes, or give a command."
            );
            std::process::exit(2);
        }
    };
    let (mut save_head, mut since_analysis) = (None, None);
    let checkout = match &input {
        Input::Pr {
            pr,
            base,
            since,
            save_head_analysis,
            since_analysis: reuse,
        } => {
            save_head = save_head_analysis.as_deref();
            since_analysis = reuse.as_deref();
            source::Checkout::from_github_pr(pr, base.as_deref(), since.as_deref(), trust)?
        }
        Input::Git { repo, base, head } => source::Checkout::from_git(repo, base, head, trust)?,
        Input::Dirs { base, head } => source::Checkout::from_dirs(base, head, trust)?,
        Input::Patch { files, repo, base } => patch::checkout(files, repo, base, trust)?,
        Input::Local {
            repo,
            apply: Some(from),
            ..
        } => {
            let summary = stage::apply(repo, &stage::read_request(from)?)?;
            eprintln!("{summary}");
            return Ok(());
        }
        Input::Local {
            repo, tracked_only, ..
        } => {
            let outputs: Vec<PathBuf> = std::iter::once(&cli.out)
                .chain(&cli.json)
                .flat_map(|p| [p.clone(), with_suffix(p, "-staged")])
                .collect();
            stage::checkout(repo, !*tracked_only, &outputs, trust)?
        }
    };
    // Build scripts and proc macros are built once, for all versions: the
    // registry dependencies are the same in each (only the workspace's own
    // crates are rebuilt, because their paths differ).
    let temp_target;
    let given_target;
    let target_dir = match (trust, &cli.target_dir) {
        (source::Trust::Untrusted, _) => None,
        (source::Trust::Trusted, Some(dir)) => {
            // cargo runs in each checkout: a relative path would point into
            // it.
            given_target = std::path::absolute(dir)?;
            Some(given_target.as_path())
        }
        (source::Trust::Trusted, None) => {
            temp_target = tempfile::tempdir()?;
            Some(temp_target.path())
        }
    };
    let how = Settings {
        semantic: !cli.syntax_only,
        trust,
        target_dir,
        save_head,
        since_analysis,
        #[cfg(feature = "semantic")]
        loaded: Default::default(),
    };
    // `patch` with several files: what each one changes, for the same page.
    let (mut output, mut since, mut patches) = if checkout.steps.is_empty() {
        let (output, since) = analyze_all(&checkout, &how);
        (output, since, Vec::new())
    } else {
        let (output, patches) = analyze_series(&checkout, &how);
        (output, None, patches)
    };
    #[cfg(feature = "semantic")]
    how.loaded.borrow_mut().leak();
    match advisories::open(cli.advisory_db.as_deref()) {
        Ok(Some(db)) => {
            for o in std::iter::once(&mut output)
                .chain(since.as_mut())
                .chain(&mut patches)
            {
                advisories::apply(&db, o);
            }
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("warning: {e}; the lock file's packages are not checked for advisories")
        }
    }
    if cli.semver_checks {
        eprintln!("running cargo-semver-checks: build scripts and proc macros may run");
        // Base and head: the page of the changes since an earlier commit
        // keeps the definitions' labels.
        semver_checks::run(&checkout.base_dir, &checkout.head_dir, &mut output);
        let mut before = &checkout.base_dir;
        for (step, o) in checkout.steps.iter().zip(&mut patches) {
            semver_checks::run(before, &step.dir, o);
            before = &step.dir;
        }
        for r in std::iter::once(&output)
            .chain(&patches)
            .filter_map(|o| o.semver_checks.as_ref())
        {
            match &r.error {
                Some(e) => eprintln!("warning: {e}"),
                None => eprintln!(
                    "cargo-semver-checks {}: {} findings in {:.0} s",
                    r.version,
                    r.findings.len(),
                    r.seconds
                ),
            }
        }
    }
    output.meta.run_url = cli.run_url.clone();
    // `local`: the page of the staged changes goes next to the other one,
    // and each links the other.
    let staged_out = with_suffix(&cli.out, "-staged");
    if checkout.staged.is_some()
        && let (Some(stage), Some(staged)) = (output.meta.stage.as_mut(), since.as_mut())
    {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        stage.other = name(&staged_out);
        if let Some(s) = staged.meta.stage.as_mut() {
            s.other = name(&cli.out);
        }
    }
    if let Some(json) = cli.json.as_deref() {
        for (i, o) in patches.iter().enumerate() {
            write_json(o, &with_suffix(json, &format!("-patch-{}", i + 1)))?;
        }
    }
    write_page(&output, patches, &cli.out, cli.json.as_deref())?;
    if checkout.staged.is_some()
        && let Some(staged) = &since
    {
        write_outputs(
            staged,
            &staged_out,
            cli.json
                .as_deref()
                .map(|j| with_suffix(j, "-staged"))
                .as_deref(),
        )?;
    } else if matches!(input, Input::Local { .. }) {
        eprintln!("nothing is staged: no page of the staged changes");
    }
    match (&checkout.since, since) {
        (Some(source::Since::Changes(s)), Some(mut since)) => {
            since.meta.run_url = cli.run_url.clone();
            eprintln!("changes since {}:", s.commit);
            write_outputs(
                &since,
                &with_suffix(&cli.out, "-since"),
                cli.json
                    .as_deref()
                    .map(|j| with_suffix(j, "-since"))
                    .as_deref(),
            )?;
            println!("since: changes");
            if !s.conflicted.is_empty() {
                println!("since-conflicted: {}", s.conflicted.len());
            }
        }
        (Some(source::Since::Nothing), _) => {
            eprintln!("nothing changed since the given commit but the base branch");
            println!("since: none");
        }
        (Some(source::Since::Unavailable(why)), _) => {
            eprintln!("warning: no page of the changes since the given commit: {why}");
            // One line, for scripts.
            let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
            println!("since: unavailable ({why})");
        }
        _ => {}
    }
    // One line, for the PR comment: `rebase OLD NEW N` or `merge OLD NEW
    // N`, with N the commits that the base branch brought in.
    if let Some(c) = &checkout.base_change {
        let kind = if c.rebased { "rebase" } else { "merge" };
        let commits = c.commits.map(|n| format!(" {n}")).unwrap_or_default();
        println!("base-change: {kind} {} {}{commits}", c.old, c.new);
    }
    if let Some(rd) = &checkout.range_diff {
        let out = with_suffix(&cli.out, "-range-diff");
        std::fs::write(&out, range_diff::page(rd))
            .with_context(|| format!("could not write {}", out.display()))?;
        let counts = range_diff::counts(&rd.text);
        eprintln!(
            "range diff since {}: {} ({})",
            &rd.old_head[..rd.old_head.len().min(10)],
            range_diff::summary(&counts),
            out.display()
        );
        println!("range-diff: {}", serde_json::to_string(&counts)?);
    }
    // The first page: for `local`, it links the page of the staged changes.
    if cli.open || (!cli.no_open && browser::wanted_by_default()) {
        browser::open(&cli.out);
    }
    Ok(())
}

/// Writes the page, and the analysis as JSON if asked to.
fn write_outputs(output: &model::Output, out: &Path, json: Option<&Path>) -> Result<()> {
    write_page(output, Vec::new(), out, json)
}

/// Like [`write_outputs`], for a page that also has the comparison of each
/// patch of a series.
fn write_page(
    output: &model::Output,
    patches: Vec<model::Output>,
    out: &Path,
    json: Option<&Path>,
) -> Result<()> {
    for w in &output.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(path) = json {
        write_json(output, path)?;
    }
    let data = serde_json::to_string(output)?;
    let patches = patches
        .into_iter()
        .map(|p| serde_json::to_string(&model::OutputDelta::new(output, p)))
        .collect::<serde_json::Result<Vec<_>>>()?;
    std::fs::write(out, render_page(&output.meta.title, &data, &patches))
        .with_context(|| format!("writing {}", out.display()))?;
    let changed = output
        .items
        .values()
        .filter(|i| i.status != model::Status::Unchanged && i.info.kind != model::Kind::Mod)
        .count();
    eprintln!(
        "{} items analyzed, {changed} added/changed/removed → {}",
        output.items.len(),
        out.display()
    );
    Ok(())
}

fn write_json(output: &model::Output, path: &Path) -> Result<()> {
    std::fs::write(path, serde_json::to_string_pretty(output)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// `dir/name.ext` → `dir/name{suffix}.ext`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}{suffix}.{}", ext.to_string_lossy()),
        None => format!("{stem}{suffix}"),
    };
    path.with_file_name(name)
}

/// How to analyze each version.
struct Settings<'a> {
    /// Resolve calls with rust-analyzer.
    semantic: bool,
    #[cfg_attr(not(feature = "semantic"), allow(dead_code))]
    trust: source::Trust,
    /// The cargo target directory for build scripts and proc macros (only
    /// when trusted). `None` uses the project's own.
    #[cfg_attr(not(feature = "semantic"), allow(dead_code))]
    target_dir: Option<&'a Path>,
    /// Where to save the head's analysis (see [`reuse`]).
    save_head: Option<&'a Path>,
    /// A saved analysis to use for the "since" side if it fits.
    since_analysis: Option<&'a Path>,
    /// rust-analyzer's workspaces, loaded for one tree and reused for the
    /// next.
    #[cfg(feature = "semantic")]
    loaded: std::cell::RefCell<semantic::Cache>,
}

impl Settings<'_> {
    /// The key of an analysis of `dir`, a checkout of `tree`, with these
    /// settings.
    fn key(&self, tree: &str, dir: &Path) -> reuse::Key {
        reuse::Key::new(
            tree,
            dir,
            self.trust == source::Trust::Trusted,
            self.semantic,
        )
    }
}

#[cfg(test)]
fn analyze_checkout(
    checkout: &source::Checkout,
    semantic: bool,
    trust: source::Trust,
) -> model::Output {
    let how = Settings {
        semantic,
        trust,
        target_dir: None,
        save_head: None,
        since_analysis: None,
        #[cfg(feature = "semantic")]
        loaded: Default::default(),
    };
    analyze_all(checkout, &how).0
}

/// The analysis of the checkout, and of the changes since an earlier
/// commit if it has them (see [`source::Since`]). The head is analyzed
/// once for both.
fn analyze_all(
    checkout: &source::Checkout,
    how: &Settings,
) -> (model::Output, Option<model::Output>) {
    // `local`: the staged changes' tree, analyzed below unless there is a
    // "since" page instead.
    let staged_dir = checkout
        .staged
        .as_ref()
        .filter(|_| checkout.since.is_none())
        .map(|st| st.dir.as_path());
    let mut trees = syntax_all(&[
        Some(&checkout.base_dir),
        Some(&checkout.head_dir),
        staged_dir,
    ]);
    // The fields whose accesses the head's semantic pass finds.
    let fields = match (&trees[0], &trees[1]) {
        (Some((_, b)), Some((_, h))) => analyze::changed_fields(b, h),
        _ => Default::default(),
    };
    let none = Default::default();
    let mut tree = |i: usize| trees[i].take().expect("analyzed above");
    let base = analyze_side(&checkout.base_dir, tree(0), checkout, how, &none, "base");
    let head = analyze_side(&checkout.head_dir, tree(1), checkout, how, &fields, "head");
    if let (Some(path), Some(tree)) = (how.save_head, &checkout.head_tree) {
        let start = std::time::Instant::now();
        match reuse::save(path, &how.key(tree, &checkout.head_dir), &head) {
            Ok(()) => eprintln!(
                "head: analysis saved to {} in {:.1} s",
                path.display(),
                start.elapsed().as_secs_f64()
            ),
            Err(e) => eprintln!("warning: could not save the head's analysis: {e:#}"),
        }
    }
    let meta = |label: &str, pr| meta_of(checkout, label, pr);
    let since = match &checkout.since {
        Some(source::Since::Changes(s)) => {
            let pr = checkout.pr.clone().map(|pr| model::PrMeta {
                base_rev: s.commit[..s.commit.len().min(10)].to_string(),
                base_commit: s.commit.clone(),
                custom_base: true,
                since: Some(s.commit.clone()),
                conflicted: s.conflicted.clone(),
                ..pr
            });
            let since_compare = |since_base| {
                compare(
                    (&s.dir, since_base),
                    (&checkout.head_dir, head.clone()),
                    s.files.clone(),
                    meta(&s.label, pr.clone()),
                    // Commits are traced from the PR's base, which this page
                    // doesn't compare with.
                    None,
                )
            };
            let reused = how.since_analysis.and_then(|path| {
                let start = std::time::Instant::now();
                let loaded = reuse::load(path, &how.key(&s.tree, &s.dir));
                let reused = match loaded {
                    Ok(since_base) => {
                        eprintln!(
                            "since: reusing the saved analysis from {} (read in {:.1} s)",
                            path.display(),
                            start.elapsed().as_secs_f64()
                        );
                        // It comes from another run: if it makes the
                        // comparison fail, analyze after all.
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            since_compare(since_base)
                        }))
                        .map_err(|_| "comparing with it failed".to_string())
                    }
                    Err(e) => Err(format!("{e:#}")),
                };
                match reused {
                    Ok(output) => {
                        println!("since-analysis: reused");
                        Some(output)
                    }
                    Err(why) => {
                        eprintln!("since: not reusing the saved analysis: {why}");
                        let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
                        println!("since-analysis: analyzed ({why})");
                        None
                    }
                }
            });
            Some(reused.unwrap_or_else(|| {
                since_compare(analyze_side(
                    &s.dir,
                    syntax(&s.dir),
                    checkout,
                    how,
                    &none,
                    "since",
                ))
            }))
        }
        _ => None,
    };
    // `local`: the staged changes, compared with the same analysis of the
    // index.
    let since = since.or_else(|| {
        let st = checkout.staged.as_ref()?;
        let commit = analyze_side(&st.dir, tree(2), checkout, how, &none, "HEAD");
        Some(compare(
            (&st.dir, commit),
            (&checkout.base_dir, base.clone()),
            st.files.clone(),
            model::Meta {
                title: st.title.clone(),
                head: "index".into(),
                stage: Some(st.stage.clone()),
                ..meta("HEAD", None)
            },
            None,
        ))
    });
    let output = compare(
        (&checkout.base_dir, base),
        (&checkout.head_dir, head),
        // Taken by the checkout before anything was removed from the copies.
        checkout.files.clone(),
        meta(&checkout.base_label, checkout.pr.clone()),
        checkout.git.as_ref(),
    );
    (output, since)
}

/// The analysis of a series of patches: the comparison of the base with all
/// of them applied, then what each patch changes on top of the ones before
/// it. Each tree is analyzed once and used for up to three comparisons.
fn analyze_series(
    checkout: &source::Checkout,
    how: &Settings,
) -> (model::Output, Vec<model::Output>) {
    let dirs: Vec<&Path> = std::iter::once(&checkout.base_dir)
        .chain(checkout.steps.iter().map(|s| &s.dir))
        .map(PathBuf::as_path)
        .collect();
    let last = dirs.len() - 1;
    let roots: Vec<Option<&Path>> = dirs.iter().copied().map(Some).collect();
    let trees: Vec<Syntax> = syntax_all(&roots)
        .into_iter()
        .map(|t| t.expect("every root is given"))
        .collect();
    // The fields whose accesses each tree's semantic pass finds: those its
    // own patch changes, and in the last tree those of the whole series.
    let mut fields: Vec<BTreeMap<String, BTreeSet<String>>> = vec![BTreeMap::new()];
    for pair in trees.windows(2) {
        fields.push(analyze::changed_fields(&pair[0].1, &pair[1].1));
    }
    for (id, names) in analyze::changed_fields(&trees[0].1, &trees[last].1) {
        fields[last].entry(id).or_default().extend(names);
    }
    let sides: Vec<(analyze::Analysis, String)> = trees
        .into_iter()
        .enumerate()
        .map(|(i, tree)| {
            let label = if i == 0 {
                "base".to_string()
            } else {
                format!("patch {i} of {last}")
            };
            analyze_side(dirs[i], tree, checkout, how, &fields[i], &label)
        })
        .collect();
    let patches: Vec<model::Patch> = checkout.steps.iter().map(|s| s.patch.clone()).collect();
    let series = |current| {
        Some(model::Series {
            current,
            patches: patches.clone(),
        })
    };
    // No commits: the menu of the patches takes the place of theirs.
    let output = compare(
        (dirs[0], sides[0].clone()),
        (dirs[last], sides[last].clone()),
        checkout.files.clone(),
        model::Meta {
            series: series(None),
            ..meta_of(checkout, &checkout.base_label, None)
        },
        None,
    );
    let outputs = checkout
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            compare(
                (dirs[i], sides[i].clone()),
                (dirs[i + 1], sides[i + 1].clone()),
                step.files.clone(),
                model::Meta {
                    title: step.patch.title.clone(),
                    base: match i {
                        0 => checkout.base_label.clone(),
                        1 => "patch 1".to_string(),
                        _ => format!("patches 1 to {i}"),
                    },
                    head: format!("patch {} ({})", i + 1, step.patch.file),
                    project: step.project.clone(),
                    series: series(Some(i)),
                    ..meta_of(checkout, "", None)
                },
                None,
            )
        })
        .collect();
    (output, outputs)
}

/// What a comparison of the checkout says about itself, with the label of
/// its base.
fn meta_of(checkout: &source::Checkout, base: &str, pr: Option<model::PrMeta>) -> model::Meta {
    model::Meta {
        title: checkout.title.clone(),
        base: base.to_string(),
        head: checkout.head_label.clone(),
        url: checkout.url.clone(),
        pr,
        project: checkout.project.clone(),
        stage: checkout.stage.clone(),
        ..Default::default()
    }
}

/// Compares two analyzed trees: the base and the head, each with the note
/// of [`analyze_side`].
fn compare(
    (base_dir, (base, base_note)): (&Path, (analyze::Analysis, String)),
    (head_dir, (head, head_note)): (&Path, (analyze::Analysis, String)),
    mut files: Vec<model::ChangedFile>,
    meta: model::Meta,
    git: Option<&source::GitRange>,
) -> model::Output {
    let resolution = if base_note == head_note {
        head_note
    } else {
        format!("base: {base_note}; head: {head_note}")
    };
    let versions = source::crate_versions(base_dir, head_dir);
    let targets = source::crate_targets(base_dir, head_dir);
    let version_changes = source::version_changes(base_dir, head_dir);
    let semver_lint_changes = source::semver_lint_changes(base_dir, head_dir);
    let mut output = merge::merge(
        base,
        head,
        model::Meta {
            resolution,
            versions,
            version_changes,
            semver_lint_changes,
            targets,
            ..meta
        },
    );
    // Files the Rust analysis covers: one per module.
    let analyzed: std::collections::BTreeSet<String> = output
        .items
        .values()
        .filter(|i| i.info.kind == model::Kind::Mod)
        .map(|i| i.info.file.clone())
        .collect();
    // The analysis has had Cargo download the dependencies' sources.
    let registry = lockfile::registry_sources();
    let stage = output.meta.stage.is_some();
    if stage {
        let text =
            |dir: &Path, file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        attach_moved_blank_lines(
            &mut output.items,
            |file| text(base_dir, file),
            |file| text(head_dir, file),
        );
    }
    for f in &mut files {
        lockfile::add_info(&mut f.lock, &registry);
        f.analyzed = analyzed.contains(&f.path);
        if f.analyzed {
            let text = |dir: &Path| std::fs::read_to_string(dir.join(&f.path)).unwrap_or_default();
            let (old, new) = (text(base_dir), text(head_dir));
            if stage {
                attach_blank_lines(&mut output.items, &f.path, (&old, &new));
                let (o, n) = item_lines(output.items.values(), &f.path);
                f.hunks = files::hunks_apart(&old, &new, &o, &n);
            }
            (f.added_lines, f.removed_lines) = files::changed_lines(&f.hunks);
            // The items show the other changes: keep only these.
            let out = files::outside_items(f, output.items.values(), (&old, &new), stage);
            (f.outside_items, f.hunks, f.parts, f.imports, f.held) =
                (out.count, out.hunks, out.parts, out.imports, out.held);
            f.only_imports = out.only_imports;
        }
    }
    // Pages without a pull request have no GitHub to show the rest of a
    // file: they hold all of it that the diffs leave out.
    let all_gaps = stage || output.meta.pr.is_none();
    for f in &mut files {
        if !f.hunks.is_empty()
            && let Ok(new) = std::fs::read_to_string(head_dir.join(&f.path))
        {
            f.gaps = files::gaps(&f.hunks, &new, all_gaps);
        }
    }
    output.files = files;
    if let Some(git) = git {
        eprintln!("tracing which commit changed what…");
        let mut warnings = Vec::new();
        output.meta.commits = commits::commits(git, &output.items, &output.files, &mut warnings);
        output.warnings.extend(warnings);
    }
    output
}

/// For `stage` pages: the blank line after an item that moved to another
/// file moves with it, if there is one in both files.
fn attach_moved_blank_lines(
    items: &mut std::collections::BTreeMap<String, model::Item>,
    old: impl Fn(&str) -> String,
    new: impl Fn(&str) -> String,
) {
    for it in items.values_mut() {
        let Some(old_file) = it.old_file.as_ref().filter(|f| **f != it.info.file) else {
            continue;
        };
        if it.info.kind == model::Kind::Mod || it.source.last().is_none_or(|l| l.0 != ' ') {
            continue;
        }
        let blank_after = |text: String, start: usize, other: char| {
            let len = it.source.iter().filter(|l| l.0 != other).count();
            text.lines()
                .nth(start - 1 + len)
                .is_some_and(|l| l.trim().is_empty())
        };
        if blank_after(old(old_file), it.old_line.unwrap_or(it.info.line), '+')
            && blank_after(new(&it.info.file), it.info.line, '-')
        {
            it.source.push(model::SourceLine(' ', String::new()));
        }
    }
}

/// For `stage` pages: an added (or removed) blank line right after an
/// item whose last line is added (removed) too, or right before an added
/// item, becomes part of that item. It separates the item from the next
/// one, so it is staged with it, rather than shown as a change of its own
/// outside every item.
fn attach_blank_lines(
    items: &mut std::collections::BTreeMap<String, model::Item>,
    path: &str,
    (old, new): (&str, &str),
) {
    let (o, n) = item_lines(items.values(), path);
    let hunks = files::hunks_apart(old, new, &o, &n);
    let (added, removed) = files::changed_lines(&hunks);
    let blank = |text: &str, line: u32| {
        text.lines()
            .nth((line as usize).wrapping_sub(1))
            .is_some_and(|l| l.trim().is_empty())
    };
    for (side, lines, text, taken) in [('+', added, new, &n), ('-', removed, old, &o)] {
        for line in lines {
            let line = line as usize;
            if taken.contains(&line) || !blank(text, line as u32) {
                continue;
            }
            // The item's span on this side, and its first and last line's
            // tags there.
            let edges = |it: &model::Item| -> Option<(usize, usize, char, char)> {
                let file = match side {
                    '+' => &it.info.file,
                    _ => it.old_file.as_ref().unwrap_or(&it.info.file),
                };
                let gone = if side == '+' {
                    model::Status::Removed
                } else {
                    model::Status::Added
                };
                if it.info.kind == model::Kind::Mod || file != path || it.status == gone {
                    return None;
                }
                let other = if side == '+' { '-' } else { '+' };
                let own: Vec<char> = it
                    .source
                    .iter()
                    .map(|l| l.0)
                    .filter(|&t| t != other && t != '@')
                    .collect();
                let start = match side {
                    '+' => it.info.line,
                    _ => it.old_line.unwrap_or(it.info.line),
                };
                Some((
                    start,
                    start + own.len().checked_sub(1)?,
                    own[0],
                    *own.last()?,
                ))
            };
            // After an item that ends with a change on this side.
            let after = items.values_mut().find(|it| {
                edges(it).is_some_and(|(_, end, _, last)| end + 1 == line && last == side)
            });
            if let Some(it) = after {
                append_line(it, side);
                continue;
            }
            // Before an added (removed) item, whose lines nothing else counts.
            let before = items.values_mut().find(|it| {
                edges(it).is_some_and(|(start, ..)| start == line + 1)
                    && it.status
                        == if side == '+' {
                            model::Status::Added
                        } else {
                            model::Status::Removed
                        }
                    && it.moved_lines.is_empty()
                    && it.reformatted.is_empty()
                    && it.retargeted.is_empty()
                    && it.unsafe_code.is_empty()
            });
            if let Some(it) = before {
                it.source.insert(0, model::SourceLine(side, String::new()));
                it.info.line -= 1;
            }
        }
    }
}

/// Adds a blank line to the end of an item's source, on one side.
fn append_line(it: &mut model::Item, side: char) {
    // After the last line of that side, before any of the other side's
    // that follow it.
    let other = if side == '+' { '-' } else { '+' };
    let at = it
        .source
        .iter()
        .rposition(|l| l.0 != other)
        .map_or(0, |i| i + 1);
    it.source.insert(at, model::SourceLine(side, String::new()));
}

/// The lines of a file that the items' diffs show as removed (in the base
/// version) and as added (in the head version); all lines of a moved item,
/// as it moves from one file to the other.
fn item_lines<'a>(
    items: impl Iterator<Item = &'a model::Item>,
    path: &str,
) -> (
    std::collections::BTreeSet<usize>,
    std::collections::BTreeSet<usize>,
) {
    let (mut old, mut new) = (
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::new(),
    );
    for it in items.filter(|i| i.info.kind != model::Kind::Mod) {
        let old_file = it.old_file.as_deref().unwrap_or(&it.info.file);
        let moved = old_file != it.info.file;
        let (mut o, mut n) = (it.old_line.unwrap_or(it.info.line), it.info.line);
        for l in &it.source {
            let tag = if matches!(l.0, '+' | '-') { l.0 } else { ' ' };
            if old_file == path && (tag == '-' || (moved && tag == ' ')) {
                old.insert(o);
            }
            if it.info.file == path && (tag == '+' || (moved && tag == ' ')) {
                new.insert(n);
            }
            o += usize::from(tag != '+');
            n += usize::from(tag != '-');
        }
    }
    (old, new)
}

/// The syntactic analysis of a source tree, and its crates.
type Syntax = (Vec<source::CrateSrc>, analyze::Analysis);

fn syntax(root: &Path) -> Syntax {
    let crates = source::find_crates(root);
    let analysis = analyze::Analyzer::run(root, &crates);
    (crates, analysis)
}

/// The syntactic analyses of the trees (`None` for `None`), each on a
/// thread of its own.
fn syntax_all(roots: &[Option<&Path>]) -> Vec<Option<Syntax>> {
    std::thread::scope(|s| {
        let handles: Vec<_> = roots
            .iter()
            .map(|root| root.map(|root| s.spawn(move || syntax(root))))
            .collect();
        handles
            .into_iter()
            .map(|h| h.map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))))
            .collect()
    })
}

/// Completes the syntactic analysis of a source tree. Returns the analysis
/// and a note on how calls were resolved. The semantic pass also finds the
/// accesses to `fields` (see [`analyze::changed_fields`]).
fn analyze_side(
    root: &Path,
    (crates, analysis): Syntax,
    checkout: &source::Checkout,
    how: &Settings,
    #[cfg_attr(not(feature = "semantic"), allow(unused_variables))] fields: &BTreeMap<
        String,
        BTreeSet<String>,
    >,
    label: &str,
) -> (analyze::Analysis, String) {
    #[allow(unused_mut)]
    let mut analysis = analysis;
    if !how.semantic {
        return (analysis, "syntax only".into());
    }
    #[cfg(feature = "semantic")]
    {
        eprintln!("{label}: resolving calls with rust-analyzer…");
        let mut dirs: Vec<PathBuf> = if root.join("Cargo.toml").is_file() {
            vec![root.to_path_buf()]
        } else {
            crates.iter().map(|c| c.manifest_dir.clone()).collect()
        };
        dirs.dedup();
        let refined = semantic::refine(
            root,
            checkout.tree_of(root),
            &dirs,
            how.trust,
            how.target_dir,
            &mut how.loaded.borrow_mut(),
            fields,
            &mut analysis,
        );
        match refined {
            Ok(stats) => {
                eprintln!(
                    "{label}: {} functions, {} call sites resolved, {} unresolved, {} external items described",
                    stats.functions, stats.resolved_sites, stats.unresolved_sites, stats.externals
                );
                eprintln!(
                    "{label}: {} in {:.0} s, calls resolved in {:.0} s ({} thread{}{}), public API and external items in {:.0} s",
                    if stats.updated > 0 {
                        "updated the previous tree's workspace"
                    } else {
                        "loaded"
                    },
                    stats.load_secs,
                    stats.calls_secs,
                    stats.threads,
                    if stats.threads == 1 { "" } else { "s" },
                    match stats.kept {
                        0 => String::new(),
                        n => format!(", {n} kept from the previous tree"),
                    },
                    stats.rest_secs,
                );
                let mut note = match how.trust {
                    source::Trust::Untrusted => "rust-analyzer".to_string(),
                    source::Trust::Trusted => {
                        "rust-analyzer, with build scripts and proc macros".to_string()
                    }
                };
                if stats.functions == 0 && !stats.failed.is_empty() {
                    note = "syntax only (rust-analyzer could not load the workspace)".into();
                } else if !stats.failed.is_empty() {
                    // Items of the other workspaces keep the syntactic
                    // results.
                    note.push_str(&format!(
                        "; syntax only in {} workspace{} it could not load",
                        stats.failed.len(),
                        if stats.failed.len() == 1 { "" } else { "s" }
                    ));
                }
                for f in &stats.failed {
                    let w = format!("rust-analyzer could not load {f}");
                    eprintln!("{label}: {w}");
                    analysis.warnings.push(w);
                }
                (analysis, note)
            }
            Err(e) => {
                let note = format!("syntax only (rust-analyzer failed: {e:#})");
                eprintln!("{label}: {note}");
                analysis.warnings.push(note.clone());
                (analysis, note)
            }
        }
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (label, how, checkout);
        (analysis, "syntax only (built without rust-analyzer)".into())
    }
}

/// The page with the analysis `json`, and for a series of patches the
/// [`model::OutputDelta`] of each one.
fn render_page(title: &str, json: &str, patches: &[String]) -> String {
    use base64::Engine;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    // The wasm and the data are embedded gzipped and base64 encoded, and
    // unpacked by the browser: a large PR's page is about a fourth of its
    // plain size. Base64 also has no `<`, so the data can't end or change
    // the script element it is in.
    let data = b64(&gzip(json.as_bytes()));
    let patches: String = patches
        .iter()
        .map(|p| {
            format!(
                "<script class=\"patch-data\" type=\"application/gzip\">{}</script>\n",
                b64(&gzip(p.as_bytes()))
            )
        })
        .collect();
    let wasm = b64(WASM_GZ);
    // The default code font, embedded so that the page works offline.
    let fonts: String = [(400, IOSEVKA_400), (700, IOSEVKA_700)]
        .iter()
        .map(|(weight, bytes)| {
            format!(
                "@font-face {{ font-family: \"Iosevka\"; font-weight: {weight}; font-display: block; \
                 src: url(data:font/woff2;base64,{}) format(\"woff2\"); }}\n",
                b64(bytes)
            )
        })
        .collect();
    // Base64 has no braces, so the data can't be taken for a placeholder.
    TEMPLATE
        .replace("{{DATA}}", &data)
        .replace("<!--{{PATCHES}}-->\n", &patches)
        .replace("{{WASM}}", &wasm)
        .replace("/*{{FONTS}}*/", &fonts)
        .replace("/*{{STYLE}}*/", STYLE)
        .replace("/*{{GLUE}}*/", GLUE)
        // Last, so that nothing in the PR's title is taken for a placeholder.
        .replace("{{TITLE}}", &html_escape(title))
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(bytes).expect("gzip into memory");
    gz.finish().expect("gzip into memory")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
