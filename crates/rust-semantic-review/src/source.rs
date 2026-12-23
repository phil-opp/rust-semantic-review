//! Getting the two source trees of a pull request onto disk and finding the
//! crates inside them.

use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether the analyzed project's own code may be executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Never run project code; strip configuration that could make tools
    /// run a program chosen by the project.
    Untrusted,
    /// The environment is sandboxed: build scripts and procedural macros may
    /// run, and the project's cargo and toolchain configuration is kept.
    Trusted,
}

/// A crate found in a source tree.
#[derive(Debug, Clone)]
pub struct CrateSrc {
    /// Crate name as used in paths (`-` replaced by `_`).
    pub name: String,
    /// Root source file (`lib.rs` or `main.rs`).
    pub root_file: PathBuf,
    /// Directory containing the crate's `Cargo.toml`.
    #[cfg_attr(not(feature = "semantic"), allow(dead_code))]
    pub manifest_dir: PathBuf,
    /// Names under which dependencies can be used in paths (`-` replaced
    /// by `_`, renames applied).
    pub deps: Vec<String>,
    /// Rust edition, which decides the prelude; `None` if unknown.
    pub edition: Option<u16>,
    /// The levels of the lints that decide whether an `unsafe fn`'s body
    /// is unsafe code, from the edition and the manifest's `[lints]`.
    pub lints: crate::unsafety::Lints,
    /// The package's `version` (Cargo's default is 0.0.0); `None` if it
    /// can't be read.
    pub version: Option<String>,
    /// The version comes from the workspace (`version.workspace = true`).
    pub version_from_workspace: bool,
    /// Whether the package may be published (no `publish = false` or
    /// `publish = []`).
    pub publish: bool,
    /// The package allows breaking changes without a major version bump:
    /// `allow-breaking-changes = true` under
    /// `[package.metadata.rust-semantic-review]`, for crates that don't follow
    /// SemVer on purpose (internal crates).
    pub allow_breaking: bool,
    /// The Cargo package's name, as in its manifest.
    pub package: String,
    /// The Cargo target: its kind (`lib`, `bin`, `example`, `test`,
    /// `bench`, `build`) and its name as in the manifest (dashes kept).
    pub kind: &'static str,
    pub target: String,
}

/// Where the two trees of a checkout come from in a git repository.
pub struct GitRange {
    /// A repository (or clone) that has both commits.
    pub dir: PathBuf,
    pub base: String,
    pub head: String,
    /// The analyzed subdirectory, e.g. `crates/foo/`; empty for the whole
    /// repository.
    pub prefix: String,
}

/// Two checked out source trees plus a description of where they came from.
pub struct Checkout {
    pub base_dir: PathBuf,
    pub head_dir: PathBuf,
    pub title: String,
    pub base_label: String,
    pub head_label: String,
    pub url: Option<String>,
    pub pr: Option<model::PrMeta>,
    /// Identifies the compared project without a PR (see
    /// [`model::Meta::project`]).
    pub project: Option<String>,
    /// Every file that differs, taken before anything was removed from
    /// the copies (see [`sanitize`]).
    pub files: Vec<model::ChangedFile>,
    /// The git history between the two trees, if they come from one.
    pub git: Option<GitRange>,
    /// What changed since an earlier commit of the PR (`pr --since`).
    pub since: Option<Since>,
    /// How the PR's merge base moved since that earlier commit.
    pub base_change: Option<BaseChange>,
    /// The range diff of the PR's commits since that earlier commit, after
    /// a rebase.
    pub range_diff: Option<crate::range_diff::RangeDiff>,
    /// The git tree of the head, for PRs: an analysis of it can be reused
    /// for any commit with the same tree (see [`crate::reuse`]).
    pub head_tree: Option<String>,
    /// For `local`: what the page compares (see [`model::StageMeta`]).
    pub stage: Option<model::StageMeta>,
    /// For `local`: the staged changes, for a second page.
    pub staged: Option<Staged>,
    /// For a series of patches: what each one changes, in order. The
    /// first starts at `base_dir`, and the last ends at `head_dir`.
    pub steps: Vec<Step>,
    // Keeps temporary directories alive for as long as the checkout is used.
    pub(crate) _temp: Vec<tempfile::TempDir>,
}

impl Checkout {
    /// The analyzed subdirectory of the repository (`git` and `local`
    /// from a subdirectory), e.g. `crates/foo/`; empty for all of it.
    pub fn prefix(&self) -> &str {
        match (&self.git, &self.stage) {
            (Some(g), _) => &g.prefix,
            (None, Some(s)) => &s.prefix,
            _ => "",
        }
    }

    /// The whole checkout that an analyzed directory (`dir`) is in: the
    /// directory itself, unless a subdirectory is analyzed.
    pub fn tree_of<'a>(&self, dir: &'a Path) -> &'a Path {
        let depth = self.prefix().split('/').filter(|c| !c.is_empty()).count();
        dir.ancestors().nth(depth).unwrap_or(dir)
    }

    /// Copies two directories, so that tools run on them (`cargo metadata`
    /// writes a `Cargo.lock`) never touch the originals.
    pub fn from_dirs(base: &Path, head: &Path, trust: Trust) -> Result<Self> {
        for dir in [base, head] {
            if !dir.is_dir() {
                bail!("`{}` is not a directory", dir.display());
            }
        }
        let temp = tempfile::tempdir()?;
        let base_dir = temp.path().join("base");
        let head_dir = temp.path().join("head");
        copy_tree(base, &base_dir)?;
        copy_tree(head, &head_dir)?;
        // From the originals: the copies have no symlinks. Without what
        // `copy_tree` leaves out, too.
        let files = crate::files::changed_files(base, head, crate::files::BUILD_DIRS);
        sanitize(&base_dir, trust)?;
        sanitize(&head_dir, trust)?;
        Ok(Checkout {
            base_dir,
            head_dir,
            title: format!("{} → {}", base.display(), head.display()),
            base_label: base.display().to_string(),
            head_label: head.display().to_string(),
            url: None,
            pr: None,
            project: Some(project_key(&[
                "dirs",
                &std::fs::canonicalize(base)?.to_string_lossy(),
                &std::fs::canonicalize(head)?.to_string_lossy(),
            ])),
            files,
            git: None,
            since: None,
            base_change: None,
            range_diff: None,
            head_tree: None,
            stage: None,
            staged: None,
            steps: Vec::new(),
            _temp: vec![temp],
        })
    }

    /// Checks out two revisions of a local git repository. `repo` may be a
    /// subdirectory of the repository: then only that subdirectory is
    /// analyzed and listed.
    pub fn from_git(repo: &Path, base: &str, head: &str, trust: Trust) -> Result<Self> {
        Self::from_git_steps(repo, base, &[head], trust)
    }

    /// Like [`Checkout::from_git`], for several revisions that follow each
    /// other: the checkout compares `base` with the last of `revs`, and has
    /// a [`Step`] for each of them if there is more than one.
    pub fn from_git_steps(repo: &Path, base: &str, revs: &[&str], trust: Trust) -> Result<Self> {
        let (&head, between) = revs.split_last().context("no revision to compare with")?;
        let temp = tempfile::tempdir()?;
        let base_rev = rev_parse(repo, base)?;
        let head_rev = rev_parse(repo, head)?;
        // `git clone` needs the top-level directory of a work tree; a bare
        // repository (which has none) is cloned as it is.
        let bare = git_output(repo, &["rev-parse", "--is-bare-repository"])? == "true";
        let (top, prefix) = if bare {
            (
                repo.to_str()
                    .context("repository path is not UTF-8")?
                    .to_string(),
                String::new(),
            )
        } else {
            (
                git_output(repo, &["rev-parse", "--show-toplevel"])?,
                git_output(repo, &["rev-parse", "--show-prefix"])?,
            )
        };
        let base_tree = temp.path().join("base");
        let head_tree = temp.path().join("head");
        // A worktree of a shared clone: unlike `git archive`, it doesn't
        // apply the commit's `export-ignore` attributes, which a PR could
        // use to hide files; and the user's repository is not modified.
        let clone = temp.path().join("repo");
        run_git(
            None,
            &[
                "clone",
                "--quiet",
                "--shared",
                "--no-checkout",
                &top,
                clone.to_str().context("temporary path is not UTF-8")?,
            ],
        )?;
        without_filters(&clone)?;
        let mut trees = vec![(base_rev.clone(), base_tree.clone())];
        for (i, rev) in between.iter().enumerate() {
            let dir = temp.path().join(format!("step-{}", i + 1));
            trees.push((rev_parse(repo, rev)?, dir));
        }
        trees.push((head_rev.clone(), head_tree.clone()));
        for (rev, dir) in &trees {
            run_git(
                Some(&clone),
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "--detach",
                    dir.to_str().unwrap(),
                    rev,
                ],
            )?;
        }
        let (base_dir, head_dir) = (base_tree.join(&prefix), head_tree.join(&prefix));
        let dirs: Vec<PathBuf> = trees.iter().map(|(_, tree)| tree.join(&prefix)).collect();
        for dir in &dirs {
            // The subdirectory may not exist in one of the revisions.
            std::fs::create_dir_all(dir)?;
        }
        let files = crate::files::changed_files(&base_dir, &head_dir, &[]);
        let steps = if between.is_empty() {
            Vec::new()
        } else {
            dirs.windows(2)
                .map(|pair| Step {
                    dir: pair[1].clone(),
                    files: crate::files::changed_files(&pair[0], &pair[1], &[]),
                    patch: Default::default(),
                    project: None,
                })
                .collect()
        };
        // The whole trees: cargo and rustup also read configuration from
        // directories above the analyzed one.
        for (_, tree) in &trees {
            sanitize(tree, trust)?;
        }
        let within = match prefix.trim_end_matches('/') {
            "" => String::new(),
            p => format!(" in {p}"),
        };
        Ok(Checkout {
            base_dir,
            head_dir,
            title: format!("{base} → {head}{within}"),
            base_label: format!("{base} ({})", short(&base_rev)),
            head_label: format!("{head} ({})", short(&head_rev)),
            url: None,
            pr: None,
            project: Some(project_key(&[
                "git",
                &std::fs::canonicalize(&top)?.to_string_lossy(),
                &prefix,
            ])),
            files,
            git: Some(GitRange {
                dir: clone,
                base: base_rev,
                head: head_rev,
                prefix,
            }),
            since: None,
            base_change: None,
            range_diff: None,
            head_tree: None,
            stage: None,
            staged: None,
            steps,
            _temp: vec![temp],
        })
    }

    /// Fetches a GitHub pull request. The base is the merge base of the PR
    /// head and the repository's default branch, unless `base` is given.
    /// With `since`, an earlier commit of the PR, it also prepares the
    /// comparison of the head with that commit (see [`Since`]).
    pub fn from_github_pr(
        spec: &str,
        base: Option<&str>,
        since: Option<&str>,
        trust: Trust,
    ) -> Result<Self> {
        let (owner, repo, number) = parse_pr_spec(spec)?;
        let url = format!("https://github.com/{owner}/{repo}.git");
        let temp = tempfile::tempdir()?;
        let git_dir = temp.path().join("repo");
        eprintln!("cloning {url} (blobs on demand)…");
        run_git(
            None,
            &[
                "clone",
                "--quiet",
                "--filter=blob:none",
                "--no-checkout",
                &url,
                git_dir.to_str().unwrap(),
            ],
        )?;
        without_filters(&git_dir)?;
        eprintln!("fetching pull request #{number}…");
        run_git(
            Some(&git_dir),
            &[
                "fetch",
                "--quiet",
                "origin",
                &format!("pull/{number}/head:refs/pr/head"),
            ],
        )?;
        let head_rev = rev_parse(&git_dir, "refs/pr/head")?;
        // Title and branch names are only known to GitHub's API.
        let gh = gh_pr_view(&owner, &repo, number);
        let (threads, saved_marks) = if gh.is_some() {
            (
                gh_review_threads(&owner, &repo, number),
                gh_saved_marks(&owner, &repo, number),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let (base_rev, base_label, base_ref) = match base {
            Some(b) => {
                let rev = rev_parse(&git_dir, b)
                    .or_else(|_| rev_parse(&git_dir, &format!("origin/{b}")))?;
                (rev.clone(), format!("{b} ({})", short(&rev)), b.to_string())
            }
            None => {
                // The branch the PR targets, else the default branch.
                let default = match &gh {
                    Some(info) => format!("origin/{}", info.base_ref_name),
                    None => git_output(
                        &git_dir,
                        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
                    )?,
                };
                let mut mb = git_output(&git_dir, &["merge-base", &default, &head_rev])?;
                if mb == head_rev {
                    // Already merged with a merge commit: diff against the
                    // state of the default branch before that merge.
                    let range = format!("{head_rev}..{default}");
                    let merges = git_output(
                        &git_dir,
                        &[
                            "rev-list",
                            "--ancestry-path",
                            "--merges",
                            "--reverse",
                            &range,
                        ],
                    )?;
                    if let Some(merge) = merges.lines().next() {
                        mb = git_output(
                            &git_dir,
                            &["merge-base", &format!("{merge}^1"), &head_rev],
                        )?;
                    }
                }
                let base_ref = default.strip_prefix("origin/").unwrap_or(&default);
                (
                    mb.clone(),
                    format!("merge base with {default} ({})", short(&mb)),
                    base_ref.to_string(),
                )
            }
        };
        let base_dir = temp.path().join("base");
        let head_dir = temp.path().join("head");
        for (rev, dir) in [(&base_rev, &base_dir), (&head_rev, &head_dir)] {
            run_git(
                Some(&git_dir),
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "--detach",
                    dir.to_str().unwrap(),
                    rev,
                ],
            )?;
        }
        let files = crate::files::changed_files(&base_dir, &head_dir, &[]);
        let head_tree = git_output(&git_dir, &["rev-parse", &format!("{head_rev}^{{tree}}")])?;
        let since_changes = since.map(|rev| {
            let dir = temp.path().join("since");
            let branch = format!("origin/{base_ref}");
            match since_checkout(&git_dir, &dir, rev, &branch, &base_rev, &head_rev) {
                Ok(Some(c)) => Since::Changes(SinceChanges {
                    files: crate::files::changed_files(&dir, &head_dir, &[]),
                    dir,
                    commit: c.commit,
                    label: c.label,
                    tree: c.tree,
                    conflicted: c.conflicted,
                }),
                Ok(None) => Since::Nothing,
                Err(e) => Since::Unavailable(format!("{e:#}")),
            }
        });
        // After `since_checkout`, which fetches the earlier commit if a
        // force push took it off every branch.
        let base_change = since.and_then(|rev| {
            let branch = format!("origin/{base_ref}");
            let prev = rev_parse(&git_dir, rev).ok()?;
            let old = git_output(&git_dir, &["merge-base", &branch, &prev]).ok()?;
            if old == base_rev {
                return None;
            }
            let kept = git_output(&git_dir, &["merge-base", "--is-ancestor", &prev, &head_rev]);
            let commits = git_output(
                &git_dir,
                &["rev-list", "--count", &format!("{old}..{base_rev}")],
            )
            .ok()
            .and_then(|n| n.parse().ok());
            Some(BaseChange {
                old,
                new: base_rev.clone(),
                rebased: kept.is_err(),
                commits,
            })
        });
        let range_diff = since.and_then(|rev| {
            let branch = format!("origin/{base_ref}");
            let repo = format!("{owner}/{repo}");
            let prev = rev_parse(&git_dir, rev).ok()?;
            crate::range_diff::compute(
                &git_dir, &repo, number, &prev, &branch, &base_rev, &head_rev,
            )
            .unwrap_or_else(|e| {
                eprintln!("warning: no range diff since {}: {e:#}", short(rev));
                None
            })
        });
        let since = since_changes;
        sanitize(&base_dir, trust)?;
        sanitize(&head_dir, trust)?;
        if let Some(Since::Changes(s)) = &since {
            sanitize(&s.dir, trust)?;
        }
        Ok(Checkout {
            base_dir,
            head_dir,
            title: format!("{owner}/{repo}#{number}"),
            base_label,
            head_label: format!("PR head ({})", short(&head_rev)),
            url: Some(format!("https://github.com/{owner}/{repo}/pull/{number}")),
            pr: Some(model::PrMeta {
                repo: format!("{owner}/{repo}"),
                number,
                title: gh.as_ref().map(|i| i.title.clone()),
                body: gh
                    .as_ref()
                    .map(|i| i.body.trim())
                    .filter(|b| !b.is_empty())
                    .map(str::to_string),
                base_ref,
                base_rev: short(&base_rev).to_string(),
                base_commit: base_rev.clone(),
                head_ref: gh.as_ref().map(|i| i.head_ref_name.clone()),
                head_owner: gh
                    .as_ref()
                    .filter(|i| i.is_cross_repository)
                    .and_then(|i| i.head_repository_owner["login"].as_str())
                    .map(str::to_string),
                head_rev: short(&head_rev).to_string(),
                head_commit: head_rev.clone(),
                custom_base: base.is_some(),
                since: None,
                conflicted: Vec::new(),
                threads,
                saved_marks,
            }),
            // The PR identifies the project.
            project: None,
            files,
            git: Some(GitRange {
                dir: git_dir,
                base: base_rev,
                head: head_rev,
                prefix: String::new(),
            }),
            since,
            base_change,
            range_diff,
            head_tree: Some(head_tree),
            stage: None,
            staged: None,
            steps: Vec::new(),
            _temp: vec![temp],
        })
    }
}

/// One patch of a series: from the tree before it to the one with it.
pub struct Step {
    /// The files with the patch (and the ones before it) applied.
    pub dir: PathBuf,
    /// Every file the patch changes.
    pub files: Vec<model::ChangedFile>,
    pub patch: model::Patch,
    /// [`model::Meta::project`] of the patch: its marks are its own.
    pub project: Option<String>,
}

/// The staged changes of a `stage` checkout: from `HEAD` to the index,
/// which is the checkout's base.
pub struct Staged {
    /// `HEAD`'s files.
    pub dir: PathBuf,
    pub files: Vec<model::ChangedFile>,
    pub stage: model::StageMeta,
    pub title: String,
}

/// How a PR's merge base with its base branch moved since an earlier
/// commit of the PR.
pub struct BaseChange {
    /// The earlier commit's merge base, in full.
    pub old: String,
    /// The head's merge base, in full.
    pub new: String,
    /// Rebased: the earlier commit is no longer in the PR's history. Else
    /// the PR merged its base branch.
    pub rebased: bool,
    /// How many commits `new` has that `old` doesn't: what the base branch
    /// brought in.
    pub commits: Option<usize>,
}

/// What changed in a pull request since an earlier commit of it, such as
/// the one an earlier review page showed.
pub enum Since {
    /// The PR changed since then.
    Changes(SinceChanges),
    /// Nothing changed but the base branch: the PR only merged it or was
    /// rebased onto it.
    Nothing,
    /// The comparison could not be made, and why.
    Unavailable(String),
}

pub struct SinceChanges {
    /// What the head is compared with, checked out: the earlier commit,
    /// with the base branch's changes since then applied to it.
    pub dir: PathBuf,
    /// The earlier commit, in full.
    pub commit: String,
    /// What `dir` holds, for the page's header.
    pub label: String,
    /// Every file that differs between `dir` and the head.
    pub files: Vec<model::ChangedFile>,
    /// The git tree that `dir` holds.
    pub tree: String,
    /// The files that conflicted when the base branch's changes were
    /// replayed on the earlier commit, and took the base branch's side
    /// (see [`favor_base`]): their diff includes the PR's resolution.
    pub conflicted: Vec<String>,
}

/// What [`since_checkout`] checked out, as in [`SinceChanges`].
struct SinceCheckout {
    commit: String,
    label: String,
    tree: String,
    conflicted: Vec<String>,
}

/// Checks out what the PR's `head` is compared with to show its changes
/// since `rev`, an earlier commit of the PR, at `dir`. Returns `None` when
/// nothing changed but the base branch.
///
/// A plain diff from `rev` would also show every change the base branch
/// got in between, once the PR merged it or was rebased onto it. So the
/// base branch's changes since `rev`'s merge base (up to `base`, the PR's
/// merge base now) are applied to `rev` first, with `git merge-tree`, and
/// the head is compared with the result.
///
/// Where those changes conflict with the PR's, a merge of the PR settles
/// them (see [`resolve_as_merged`]). Without one, as after a rebase, the
/// conflicting hunks take the base branch's side (see [`favor_base`]): the
/// comparison then shows how the PR resolved them, and the label names
/// those files.
fn since_checkout(
    git_dir: &Path,
    dir: &Path,
    rev: &str,
    branch: &str,
    base: &str,
    head: &str,
) -> Result<Option<SinceCheckout>> {
    // After a force push, the earlier commit is on no branch any more, but
    // GitHub still serves it by its full id.
    let prev = match rev_parse(git_dir, rev) {
        Ok(prev) => prev,
        Err(_) => {
            eprintln!("fetching {rev}…");
            git_output(git_dir, &["fetch", "--quiet", "origin", rev])
                .with_context(|| format!("could not fetch {rev}"))?;
            rev_parse(git_dir, rev)?
        }
    };
    let tree_of = |rev: &str| git_output(git_dir, &["rev-parse", &format!("{rev}^{{tree}}")]);
    let old_base = git_output(git_dir, &["merge-base", branch, &prev])?;
    // Files whose conflicts took the base branch's side.
    let mut favored: Vec<String> = Vec::new();
    let tree = if old_base == base {
        tree_of(&prev)?
    } else {
        let merge_base = format!("--merge-base={old_base}");
        let out = Command::new("git")
            .arg("-C")
            .arg(git_dir)
            .args(["merge-tree", "--write-tree", "--no-messages", "--name-only"])
            .arg(&merge_base)
            .args([base, &prev])
            .output()
            .context("failed to run git")?;
        match out.status.code() {
            // Conflicts: each conflicted file is taken from the PR's merge
            // that resolved it. The merge's other edits still show, also
            // when the PR has no commit of its own since `prev`. A Cargo
            // file that merged without conflict but is no longer valid TOML
            // counts as conflicted, since Cargo could not load the tree.
            Some(code @ (0 | 1)) => {
                // The tree, then the conflicted files.
                let text = String::from_utf8_lossy(&out.stdout);
                let mut lines = text.lines();
                let tree = lines.next().unwrap_or_default();
                let textual: BTreeSet<String> = if code == 1 {
                    lines
                        .take_while(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                } else {
                    BTreeSet::new()
                };
                let broken = broken_manifests(git_dir, tree, &prev, base)?;
                let conflicted: BTreeSet<String> = textual
                    .iter()
                    .cloned()
                    .chain(broken.iter().cloned())
                    .collect();
                if conflicted.is_empty() {
                    tree.to_string()
                } else {
                    match resolve_as_merged(git_dir, tree, &conflicted, &prev, head, branch) {
                        // The PR's merge can keep a manifest broken and
                        // fix it in a later commit. Cargo can't load the
                        // tree then, so the base branch's version is taken.
                        Ok(tree) => {
                            let broken = broken_manifests(git_dir, &tree, &prev, base)?;
                            if broken.is_empty() {
                                tree
                            } else {
                                favored = broken;
                                with_files_from(git_dir, &tree, &favored, base)?
                            }
                        }
                        // A manifest that merges into invalid TOML has no
                        // conflicting hunk to take from the base branch.
                        Err(e) if !broken.is_empty() => return Err(e),
                        Err(_) => {
                            let tree = favor_base(git_dir, &old_base, base, &prev)?;
                            if !broken_manifests(git_dir, &tree, &prev, base)?.is_empty() {
                                bail!(
                                    "the base branch's changes since {} conflict with the PR's changes up to it",
                                    short(&prev)
                                );
                            }
                            favored = textual.into_iter().collect();
                            tree
                        }
                    }
                }
            }
            _ => bail!(
                "`git merge-tree` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    };
    if tree == tree_of(head)? {
        return Ok(None);
    }
    let (commit, label) = if tree == tree_of(&prev)? {
        (prev.clone(), format!("since {}", short(&prev)))
    } else {
        // A commit for the tree, so that it can be checked out.
        let message = format!(
            "{} with the base branch's changes up to {}",
            short(&prev),
            short(base)
        );
        let commit = git_output(
            git_dir,
            &[
                "-c",
                "user.name=rust-semantic-review",
                "-c",
                "user.email=rust-semantic-review@localhost",
                "commit-tree",
                &tree,
                "-p",
                &prev,
                "-m",
                &message,
            ],
        )?;
        let mut label = format!(
            "since {}, with the base branch's changes since then",
            short(&prev)
        );
        if !favored.is_empty() {
            label += &format!(
                "; {} (its diff includes how the PR resolved the conflict)",
                conflicted_label(&favored)
            );
        }
        (commit, label)
    };
    run_git(
        Some(git_dir),
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            dir.to_str().unwrap(),
            &commit,
        ],
    )?;
    Ok(Some(SinceCheckout {
        commit: prev,
        label,
        tree,
        conflicted: favored,
    }))
}

/// The Cargo files of `tree`, the earlier commit `prev` with the base
/// branch's changes up to `base` replayed on it, that `git merge-tree`
/// merged from both sides and that are no longer valid TOML. Two tables
/// added at different places, such as a `[lints]` table on each side,
/// merge without a conflict into a duplicate key.
fn broken_manifests(git_dir: &Path, tree: &str, prev: &str, base: &str) -> Result<Vec<String>> {
    let changed = |from: &str| -> Result<BTreeSet<String>> {
        let names = git_output(git_dir, &["diff", "--name-only", from, tree])?;
        Ok(names.lines().map(String::from).collect())
    };
    let (from_prev, from_base) = (changed(prev)?, changed(base)?);
    let mut broken = Vec::new();
    for path in from_prev.intersection(&from_base) {
        let name = path.rsplit('/').next().unwrap_or(path);
        if !matches!(name, "Cargo.toml" | "Cargo.lock") {
            continue;
        }
        let text = git_output(git_dir, &["cat-file", "-p", &format!("{tree}:{path}")])?;
        if toml::from_str::<toml::Table>(&text).is_err() {
            broken.push(path.clone());
        }
    }
    Ok(broken)
}

/// The tree of `prev` with the base branch's changes from `old_base` up
/// to `base` replayed on it, where each conflicting hunk takes the base
/// branch's side. The PR's own changes up to `prev` in those hunks are
/// left out, so that the comparison with the head shows the PR's version
/// of them: how it resolved the conflict, and anything it changed there
/// since, which can't be told apart.
fn favor_base(git_dir: &Path, old_base: &str, base: &str, prev: &str) -> Result<String> {
    // `ours` is the first side: the base branch.
    let merge_base = format!("--merge-base={old_base}");
    let out = Command::new("git")
        .arg("-C")
        .arg(git_dir)
        .args(["merge-tree", "--write-tree", "--no-messages", "-X", "ours"])
        .arg(&merge_base)
        .args([base, prev])
        .output()
        .context("failed to run git")?;
    let text = String::from_utf8_lossy(&out.stdout);
    match (out.status.code(), text.lines().next()) {
        (Some(0), Some(tree)) => Ok(tree.to_string()),
        // Conflicts that `-X ours` doesn't settle: a file deleted on one
        // side and changed on the other, or renamed on both.
        _ => bail!(
            "the base branch's changes since {} conflict with the PR's changes up to it",
            short(prev)
        ),
    }
}

/// E.g. "a.rs conflicted" or "a.rs, b.rs and 2 more files conflicted".
fn conflicted_label(files: &[String]) -> String {
    let names: Vec<String> = files.iter().take(2).cloned().collect();
    let more = files.len().saturating_sub(2);
    let list = match (names.as_slice(), more) {
        ([one], _) => one.clone(),
        ([a, b], 0) => format!("{a} and {b}"),
        ([a, b], 1) => format!("{a}, {b} and 1 more file"),
        ([a, b], n) => format!("{a}, {b} and {n} more files"),
        _ => String::new(),
    };
    format!("{list} conflicted")
}

/// Settles the conflicts of `tree`, the earlier commit `prev` with the
/// base branch's changes replayed on it, as the PR did: each conflicted
/// file is taken from the PR's last merge since `prev`. That version holds
/// the PR's changes up to `prev`, the base branch's and the resolution, and
/// is only right if no commit of the PR's own changed the file in between.
/// Otherwise, or without such a merge, the comparison is given up.
fn resolve_as_merged(
    git_dir: &Path,
    tree: &str,
    conflicted: &BTreeSet<String>,
    prev: &str,
    head: &str,
    branch: &str,
) -> Result<String> {
    let range = format!("{prev}..{head}");
    let merge = git_output(
        git_dir,
        &["rev-list", "--merges", "--first-parent", "-n1", &range],
    )?;
    let conflict = || {
        anyhow::anyhow!(
            "the base branch's changes since {} conflict with the PR's changes up to it",
            short(prev)
        )
    };
    if merge.is_empty() {
        return Err(conflict());
    }
    let until_merge = format!("{prev}..{merge}");
    let not_base = format!("^{branch}");
    for path in conflicted {
        let own = git_output(
            git_dir,
            &[
                "rev-list",
                "--no-merges",
                &until_merge,
                &not_base,
                "--",
                path,
            ],
        )?;
        if !own.is_empty() {
            return Err(conflict());
        }
    }
    with_files_from(git_dir, tree, conflicted, &merge)
}

/// `tree` with each of `paths` as it is in `rev`, or without it where
/// `rev` has no such file.
fn with_files_from<'a>(
    git_dir: &Path,
    tree: &str,
    paths: impl IntoIterator<Item = &'a String>,
    rev: &str,
) -> Result<String> {
    let index_dir = tempfile::tempdir()?;
    let index = index_dir.path().join("index");
    let git = |args: &[&str]| -> Result<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(git_dir)
            .args(args)
            .env("GIT_INDEX_FILE", &index)
            .output()
            .context("failed to run git")?;
        if !out.status.success() {
            bail!(
                "`git {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    git(&["read-tree", tree])?;
    for path in paths {
        // `mode type id\tpath`, or nothing if `rev` has no such file.
        let entry = git(&["ls-tree", rev, "--", path])?;
        let meta = entry
            .split_once('\t')
            .map(|(meta, _)| meta.split(' ').collect::<Vec<_>>());
        match meta {
            Some(meta) if meta.len() == 3 => {
                let info = format!("{},{},{path}", meta[0], meta[2]);
                git(&["update-index", "--add", "--cacheinfo", &info])?;
            }
            _ => {
                git(&["update-index", "--force-remove", "--", path])?;
            }
        }
    }
    git(&["write-tree"])
}

/// What `gh pr view --json` says about a pull request.
#[derive(Debug, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct GhPr {
    title: String,
    /// The description, as Markdown; empty if there is none.
    #[serde(default)]
    body: String,
    base_ref_name: String,
    head_ref_name: String,
    /// `{"login": …}`; read loosely, since only the login is needed.
    #[serde(default)]
    head_repository_owner: serde_json::Value,
    #[serde(default)]
    is_cross_repository: bool,
}

/// Asks the GitHub CLI for the PR's title, description and branches. `None` (with a
/// note) if `gh` is missing, not logged in, or fails.
fn gh_pr_view(owner: &str, repo: &str, number: u64) -> Option<GhPr> {
    let out = std::process::Command::new("gh")
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            &format!("{owner}/{repo}"),
            "--json",
            "title,body,baseRefName,headRefName,headRepositoryOwner,isCrossRepository",
        ])
        .output();
    let parsed = match out {
        Ok(o) if o.status.success() => serde_json::from_slice::<GhPr>(&o.stdout).ok(),
        _ => None,
    };
    if parsed.is_none() {
        eprintln!(
            "note: `gh pr view` failed; the PR's title, description and branch names are left out \
             and the base is the repository's default branch"
        );
    }
    parsed
}

/// The review threads of a PR, as GitHub's GraphQL API lists them.
const THREADS_QUERY: &str =
    "query($owner: String!, $repo: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 50, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          path line startLine originalLine diffSide isResolved isOutdated
          comments(first: 100) { nodes { author { login } body createdAt url } }
        }
      }
    }
  }
}";

/// Asks the GitHub CLI for the PR's review threads, open and resolved.
/// Empty (with a note) if that fails.
fn gh_review_threads(owner: &str, repo: &str, number: u64) -> Vec<model::ReviewThread> {
    let out = std::process::Command::new("gh")
        .args([
            "api",
            "graphql",
            "--paginate",
            "-f",
            &format!("query={THREADS_QUERY}"),
            // `-f` keeps them strings; `-F` makes the number an integer.
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-F",
            &format!("number={number}"),
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => match parse_threads(&o.stdout) {
            Ok(list) => return list,
            Err(e) => eprintln!("note: could not read the PR's review threads: {e}"),
        },
        Ok(o) => eprintln!(
            "note: could not fetch the PR's review threads: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => eprintln!("note: could not fetch the PR's review threads: {e}"),
    }
    Vec::new()
}

/// Asks the GitHub CLI for the review marks that reviewers saved in their
/// reviews of the PR. Empty (with a note) if that fails.
fn gh_saved_marks(owner: &str, repo: &str, number: u64) -> Vec<model::SavedMarks> {
    let out = std::process::Command::new("gh")
        .args([
            "api",
            "--paginate",
            &format!("repos/{owner}/{repo}/pulls/{number}/reviews?per_page=100"),
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => match parse_saved_marks(&o.stdout) {
            Ok(list) => return list,
            Err(e) => eprintln!("note: could not read the PR's reviews: {e}"),
        },
        Ok(o) => eprintln!(
            "note: could not fetch the PR's reviews: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => eprintln!("note: could not fetch the PR's reviews: {e}"),
    }
    Vec::new()
}

/// The latest saved marks of each reviewer in `gh api --paginate` output
/// of a PR's reviews: one JSON array per page, oldest review first.
fn parse_saved_marks(json: &[u8]) -> Result<Vec<model::SavedMarks>> {
    #[derive(serde::Deserialize)]
    struct Review {
        /// `null` for a deleted account.
        user: Option<User>,
        #[serde(default)]
        body: Option<String>,
        /// `null` for a pending review.
        #[serde(default)]
        submitted_at: Option<String>,
        #[serde(default)]
        html_url: String,
    }
    #[derive(serde::Deserialize)]
    struct User {
        login: String,
    }
    let mut latest: BTreeMap<String, model::SavedMarks> = BTreeMap::new();
    for page in serde_json::Deserializer::from_slice(json).into_iter::<Vec<Review>>() {
        for r in page.context("unexpected reply")? {
            let (Some(user), Some(at)) = (r.user, r.submitted_at) else {
                continue;
            };
            let Some(data) = r.body.as_deref().and_then(model::review_marks_in) else {
                continue;
            };
            let newer = latest.get(&user.login).is_none_or(|m| m.at <= at);
            if newer {
                latest.insert(
                    user.login.clone(),
                    model::SavedMarks {
                        login: user.login,
                        at,
                        url: r.html_url,
                        data,
                    },
                );
            }
        }
    }
    let mut out: Vec<model::SavedMarks> = latest.into_values().collect();
    // The latest first.
    out.sort_by(|a, b| b.at.cmp(&a.at));
    Ok(out)
}

/// The threads in `gh api graphql --paginate` output: one JSON document
/// per page.
fn parse_threads(json: &[u8]) -> Result<Vec<model::ReviewThread>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Thread {
        path: String,
        line: Option<usize>,
        start_line: Option<usize>,
        original_line: Option<usize>,
        diff_side: String,
        is_resolved: bool,
        is_outdated: bool,
        comments: Nodes<Comment>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Comment {
        /// `null` for a deleted account.
        author: Option<Author>,
        body: String,
        created_at: String,
        url: String,
    }
    #[derive(serde::Deserialize)]
    struct Author {
        login: String,
    }
    #[derive(serde::Deserialize)]
    struct Nodes<T> {
        nodes: Vec<T>,
    }
    let mut out = Vec::new();
    for page in serde_json::Deserializer::from_slice(json).into_iter::<serde_json::Value>() {
        let page = page?;
        let threads = &page["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"];
        let threads: Vec<Thread> =
            serde_json::from_value(threads.clone()).context("unexpected reply")?;
        for t in threads {
            out.push(model::ReviewThread {
                path: t.path,
                line: t.line,
                start_line: t.start_line,
                original_line: t.original_line,
                left: t.diff_side == "LEFT",
                resolved: t.is_resolved,
                outdated: t.is_outdated,
                url: t
                    .comments
                    .nodes
                    .first()
                    .map(|c| c.url.clone())
                    .unwrap_or_default(),
                comments: t
                    .comments
                    .nodes
                    .into_iter()
                    .map(|c| model::ThreadComment {
                        author: c.author.map(|a| a.login).unwrap_or_default(),
                        body: c.body,
                        created_at: c.created_at,
                    })
                    .collect(),
            });
        }
    }
    Ok(out)
}

/// Accepts `https://github.com/owner/repo/pull/123` or `owner/repo#123`.
pub fn parse_pr_spec(spec: &str) -> Result<(String, String, u64)> {
    let spec = spec.trim().trim_end_matches('/');
    if let Some(rest) = spec
        .strip_prefix("https://github.com/")
        .or_else(|| spec.strip_prefix("http://github.com/"))
        .or_else(|| spec.strip_prefix("github.com/"))
    {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 4 && parts[2] == "pull" {
            let number = parts[3].parse().context("invalid PR number")?;
            return Ok((parts[0].to_string(), parts[1].to_string(), number));
        }
    } else if let Some((repo, number)) = spec.split_once('#')
        && let Some((owner, repo)) = repo.split_once('/')
    {
        let number = number.parse().context("invalid PR number")?;
        return Ok((owner.to_string(), repo.to_string(), number));
    }
    bail!("expected `https://github.com/OWNER/REPO/pull/N` or `OWNER/REPO#N`, got `{spec}`")
}

pub(crate) fn short(rev: &str) -> &str {
    &rev[..rev.len().min(10)]
}

fn run_git(dir: Option<&Path>, args: &[&str]) -> Result<()> {
    let mut cmd = Command::new("git");
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    let status = cmd.args(args).status().context("failed to run git")?;
    if !status.success() {
        bail!("`git {}` failed", args.join(" "));
    }
    Ok(())
}

pub fn git_output(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("failed to run git")?;
    if !out.status.success() {
        bail!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

/// Turns off the filter drivers of `.gitattributes`, such as Git LFS's,
/// in a temporary clone, so that its checkouts hold the blobs as git stores
/// them (an LFS file's pointer, not its content), as the staged and
/// unstaged sides of `stage` do. A filter needs what the clone doesn't
/// have: LFS downloads files that the repository never fetched from its
/// remote (a temporary clone's remote is the local repository, which
/// doesn't have them either), and fails if it can't. And the analysis has
/// no use for those files' content.
pub(crate) fn without_filters(git_dir: &Path) -> Result<()> {
    // `info/attributes` comes before every `.gitattributes`.
    let path = git_dir.join(git_output(
        git_dir,
        &["rev-parse", "--git-path", "info/attributes"],
    )?);
    std::fs::create_dir_all(path.parent().context("no info directory")?)?;
    std::fs::write(&path, "* -filter\n")
        .with_context(|| format!("could not write {}", path.display()))
}

/// A project key from its parts (see [`model::Meta::project`]).
pub(crate) fn project_key(parts: &[&str]) -> String {
    format!("{:016x}", model::stable_hash(&parts.join("\n")))
}

pub(crate) fn rev_parse(repo: &Path, rev: &str) -> Result<String> {
    git_output(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
}

/// Removes what could make tools run code chosen by the analyzed project.
///
/// Without trust, analysis never builds the code, but `cargo metadata` and
/// rustup read configuration from the source tree: `.cargo/config.toml` can
/// name a `rustc` (wrapper) to run and `rust-toolchain.toml` a toolchain
/// directory. Those files are removed unless the project is trusted.
/// Symlinks are always removed, so that no file outside the tree is read
/// and embedded in the page. Only ever called on temporary copies.
pub(crate) fn sanitize(dir: &Path, trust: Trust) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            std::fs::remove_file(&path)?;
        } else if file_type.is_dir() {
            if name == ".cargo" && trust == Trust::Untrusted {
                for config in ["config", "config.toml"] {
                    let config = path.join(config);
                    if config.exists() {
                        std::fs::remove_file(&config)?;
                    }
                }
            }
            sanitize(&path, trust)?;
        } else if trust == Trust::Untrusted
            && matches!(
                name.to_str(),
                Some("rust-toolchain" | "rust-toolchain.toml")
            )
        {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// A key of the `[workspace.package]` table of the nearest workspace
/// manifest above (or at) `dir`.
fn workspace_package<'a>(
    manifests: &'a [(PathBuf, toml::Table)],
    dir: &Path,
    key: &str,
) -> Option<&'a toml::Value> {
    workspace_table(manifests, dir, "package")?.get(key)
}

/// A table of the `[workspace]` that the package in `dir` belongs to:
/// `package` or `lints`.
fn workspace_table<'a>(
    manifests: &'a [(PathBuf, toml::Table)],
    dir: &Path,
    key: &str,
) -> Option<&'a toml::Table> {
    manifests
        .iter()
        .filter(|(path, t)| {
            t.contains_key("workspace") && path.parent().is_some_and(|p| dir.starts_with(p))
        })
        .max_by_key(|(path, _)| path.components().count())
        .and_then(|(_, t)| t.get("workspace")?.get(key)?.as_table())
}

/// A `package` key, or the workspace's for `key.workspace = true`.
fn package_value<'a>(
    package: &'a toml::Table,
    manifests: &'a [(PathBuf, toml::Table)],
    dir: &Path,
    key: &str,
) -> Option<&'a toml::Value> {
    match package.get(key)? {
        toml::Value::Table(t) if t.get("workspace").and_then(|w| w.as_bool()) == Some(true) => {
            workspace_package(manifests, dir, key)
        }
        v => Some(v),
    }
}

/// Copies a source tree, skipping build output and version control data.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            if name
                .to_str()
                .is_some_and(|n| n == ".git" || crate::files::BUILD_DIRS.contains(&n))
            {
                continue;
            }
            copy_tree(&path, &to.join(&name))?;
        } else if file_type.is_file() {
            std::fs::copy(&path, to.join(&name))
                .with_context(|| format!("copying {}", path.display()))?;
        }
    }
    Ok(())
}

/// Finds all library (or, if there is no library, binary) crates in a tree.
pub fn find_crates(root: &Path) -> Vec<CrateSrc> {
    // Manifest paths (`[lib] path`, `[[bin]] path`, `package.build`) may
    // point anywhere: the analyzer refuses files outside the checkout, with
    // a warning on the page.
    let mut manifests = Vec::new();
    walk_manifests(root, &mut manifests, 0);
    // Outermost manifests first: the root crate is the main subject.
    manifests.sort_by_key(|m| (m.components().count(), m.clone()));
    let manifests_text: Vec<(PathBuf, toml::Table)> = manifests
        .iter()
        .filter_map(|m| {
            let table = std::fs::read_to_string(m)
                .ok()?
                .parse::<toml::Table>()
                .ok()?;
            Some((m.clone(), table))
        })
        .collect();
    let mut crates = Vec::new();
    // The libraries, by their index in `crates`, with their package's name.
    let mut libs: Vec<(usize, String)> = Vec::new();
    for manifest in manifests {
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        let Ok(value) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(package) = value.get("package").and_then(|p| p.as_table()) else {
            continue;
        };
        let Some(name) = package.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let dir = manifest.parent().unwrap();
        let lib = value.get("lib").and_then(|l| l.as_table());
        let lib_path = lib
            .and_then(|l| l.get("path"))
            .and_then(|p| p.as_str())
            .map(|p| dir.join(p))
            .unwrap_or_else(|| dir.join("src/lib.rs"));
        let lib_name = lib
            .and_then(|l| l.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or(name);
        let has_lib = lib_path.is_file();
        let mut deps = Vec::new();
        for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(table) = value.get(section).and_then(|d| d.as_table()) {
                deps.extend(table.keys().map(|k| k.replace('-', "_")));
            }
        }
        if let Some(targets) = value.get("target").and_then(|t| t.as_table()) {
            for target in targets.values().filter_map(|t| t.as_table()) {
                for section in ["dependencies", "dev-dependencies"] {
                    if let Some(table) = target.get(section).and_then(|d| d.as_table()) {
                        deps.extend(table.keys().map(|k| k.replace('-', "_")));
                    }
                }
            }
        }
        let edition = match package_value(package, &manifests_text, dir, "edition") {
            Some(toml::Value::String(e)) => e.parse().ok(),
            // Cargo's default.
            None if !package.contains_key("edition") => Some(2015),
            _ => None,
        };
        let lints = crate::unsafety::Lints::of_edition(edition);
        let lints = match value.get("lints").and_then(|l| l.as_table()) {
            Some(t) if t.get("workspace").and_then(|w| w.as_bool()) == Some(true) => {
                match workspace_table(&manifests_text, dir, "lints") {
                    Some(ws) => lints.with_cargo_lints(ws),
                    None => lints,
                }
            }
            Some(t) => lints.with_cargo_lints(t),
            None => lints,
        };
        let version = match package_value(package, &manifests_text, dir, "version") {
            Some(toml::Value::String(v)) => Some(v.clone()),
            None if !package.contains_key("version") => Some("0.0.0".to_string()),
            _ => None,
        };
        let version_from_workspace = package
            .get("version")
            .and_then(|v| v.get("workspace"))
            .and_then(|w| w.as_bool())
            == Some(true);
        let publish = match package_value(package, &manifests_text, dir, "publish") {
            Some(toml::Value::Boolean(b)) => *b,
            Some(toml::Value::Array(registries)) => !registries.is_empty(),
            _ => true,
        };
        let allow_breaking = package
            .get("metadata")
            .and_then(|m| m.get("rust-semantic-review"))
            .and_then(|m| m.get("allow-breaking-changes"))
            .and_then(|v| v.as_bool())
            == Some(true);
        let lib_name = lib_name.replace('-', "_");
        if has_lib {
            libs.push((crates.len(), name.replace('-', "_")));
            crates.push(CrateSrc {
                name: lib_name.clone(),
                root_file: lib_path,
                manifest_dir: dir.to_path_buf(),
                deps: deps.clone(),
                edition,
                lints,
                version: version.clone(),
                version_from_workspace,
                publish,
                allow_breaking,
                package: name.to_string(),
                kind: "lib",
                target: lib
                    .and_then(|l| l.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or(name)
                    .to_string(),
            });
            // The other targets use the library by its name.
            deps.push(lib_name.clone());
        }
        // Binaries, the build script, examples, tests and benches: each is
        // a crate of its own, named `kind:name` (a name no path can use).
        let mut seen: BTreeSet<PathBuf> = crates.iter().map(|c| c.root_file.clone()).collect();
        let package_name = name;
        for (kind, name, file) in targets(&value, dir, package, name) {
            if !file.is_file() || !seen.insert(file.clone()) {
                continue;
            }
            let mut id = format!("{kind}:{}", name.replace('-', "_"));
            if crates.iter().any(|c| c.name == id) {
                id = format!("{kind}:{}:{}", lib_name, name.replace('-', "_"));
            }
            crates.push(CrateSrc {
                name: id,
                root_file: file,
                manifest_dir: dir.to_path_buf(),
                deps: deps.clone(),
                edition,
                lints,
                version: version.clone(),
                version_from_workspace,
                publish,
                allow_breaking,
                package: package_name.to_string(),
                kind,
                target: name.clone(),
            });
        }
    }
    rename_duplicate_libs(&mut crates, &libs);
    crates
}

/// Two packages may give their libraries the same name: dora's `dora-cli`
/// and its PyO3 twin `dora-cli-api-python` both build `dora_cli`. Items and
/// crate versions are kept by crate name, so only one of them can have it:
/// the one whose package has that name, since that is the one other
/// packages' dependencies name. The others are named after their package
/// (if that name is free), instead of being left out.
fn rename_duplicate_libs(crates: &mut [CrateSrc], libs: &[(usize, String)]) {
    let mut by_name: BTreeMap<String, Vec<&(usize, String)>> = BTreeMap::new();
    for lib in libs {
        by_name
            .entry(crates[lib.0].name.clone())
            .or_default()
            .push(lib);
    }
    for (name, group) in by_name.into_iter().filter(|(_, g)| g.len() > 1) {
        let keeper = group
            .iter()
            .position(|(_, package)| *package == name)
            .unwrap_or(0);
        for (k, (index, package)) in group.into_iter().enumerate() {
            if k != keeper && !crates.iter().any(|c| c.name == *package) {
                crates[*index].name = package.clone();
            }
        }
    }
}

/// Each crate's Cargo target, by crate id: the head's, and the base's for
/// a crate the head no longer has.
pub fn crate_targets(base: &Path, head: &Path) -> BTreeMap<String, model::CrateTarget> {
    let mut targets = BTreeMap::new();
    for root in [head, base] {
        for c in find_crates(root) {
            let manifest = manifest_path(root, &c);
            targets.entry(c.name).or_insert(model::CrateTarget {
                package: c.package,
                kind: c.kind.to_string(),
                name: c.target,
                manifest,
            });
        }
    }
    targets
}

/// A crate's manifest, relative to the tree's root.
fn manifest_path(root: &Path, c: &CrateSrc) -> String {
    c.manifest_dir
        .join("Cargo.toml")
        .strip_prefix(root)
        .map_or_else(
            |_| "Cargo.toml".into(),
            |p| p.to_string_lossy().replace('\\', "/"),
        )
}

/// The packages whose version differs between the two trees, matched by
/// their manifest's path, in the order [`find_crates`] finds them (the
/// outermost first). Packages that only one tree has are left out: a new
/// package's first version is no version change.
pub fn version_changes(base: &Path, head: &Path) -> Vec<model::VersionChange> {
    let base_versions: BTreeMap<String, Option<String>> = find_crates(base)
        .into_iter()
        .map(|c| (manifest_path(base, &c), c.version))
        .collect();
    let mut seen = BTreeSet::new();
    find_crates(head)
        .into_iter()
        .filter_map(|c| {
            let manifest = manifest_path(head, &c);
            if !seen.insert(manifest.clone()) {
                return None;
            }
            let base = base_versions.get(&manifest)?.clone()?;
            let head = c.version?;
            (base != head).then_some(model::VersionChange {
                package: c.package,
                manifest,
                base,
                head,
                publish: c.publish,
                workspace: c.version_from_workspace,
            })
        })
        .collect()
}

/// The library crates' versions in both trees, by crate name.
pub fn crate_versions(base: &Path, head: &Path) -> BTreeMap<String, model::CrateVersion> {
    let libs = |root: &Path| -> Vec<CrateSrc> {
        find_crates(root)
            .into_iter()
            .filter(|c| !c.name.contains(':'))
            .collect()
    };
    let mut versions: BTreeMap<String, model::CrateVersion> = BTreeMap::new();
    for c in libs(base) {
        let v = versions.entry(c.name).or_default();
        v.base = c.version;
        v.allow_breaking = c.allow_breaking;
    }
    for c in libs(head) {
        let v = versions.entry(c.name).or_default();
        v.head = c.version;
        v.publish = c.publish;
        v.allow_breaking_head = c.allow_breaking;
    }
    versions
}

/// The cargo-semver-checks lints that the head's manifests relax compared
/// with the base's (see [`model::SemverLintChange`]), by manifest path,
/// table and lint name.
pub fn semver_lint_changes(base: &Path, head: &Path) -> Vec<model::SemverLintChange> {
    type Key = (String, &'static str, String);
    let settings = |root: &Path| -> BTreeMap<Key, toml::Value> {
        let mut manifests = Vec::new();
        walk_manifests(root, &mut manifests, 0);
        let mut out = BTreeMap::new();
        for m in manifests {
            let Some(table) = std::fs::read_to_string(&m)
                .ok()
                .and_then(|t| t.parse::<toml::Table>().ok())
            else {
                continue;
            };
            let rel = m.strip_prefix(root).map_or_else(
                |_| "Cargo.toml".into(),
                |p| p.to_string_lossy().replace('\\', "/"),
            );
            for scope in ["package", "workspace"] {
                let Some(lints) = table
                    .get(scope)
                    .and_then(|t| t.get("metadata"))
                    .and_then(|t| t.get("cargo-semver-checks"))
                    .and_then(|t| t.get("lints"))
                    .and_then(|t| t.as_table())
                else {
                    continue;
                };
                for (lint, value) in lints {
                    // `workspace = true` takes the workspace's lints.
                    if lint == "workspace" && value.is_bool() {
                        continue;
                    }
                    out.insert((rel.clone(), scope, lint.clone()), value.clone());
                }
            }
        }
        out
    };
    // `deny` 2, `warn` 1, `allow` 0; unset: the lint's default.
    let level = |lint: &str, v: Option<&toml::Value>| -> u8 {
        let level = match v {
            Some(toml::Value::String(s)) => Some(s.as_str()),
            Some(toml::Value::Table(t)) => t.get("level").and_then(|l| l.as_str()),
            _ => None,
        };
        match level {
            Some("allow") => 0,
            Some("warn") => 1,
            Some(_) => 2,
            None if crate::semver_lint_defaults::WARN.contains(&lint) => 1,
            None => 2,
        }
    };
    // Whether the lint requires a major update (unset: its default).
    let major = |lint: &str, v: Option<&toml::Value>| match v
        .and_then(|v| v.get("required-update"))
        .and_then(|u| u.as_str())
    {
        Some(u) => u == "major",
        None => !crate::semver_lint_defaults::MINOR.contains(&lint),
    };
    let old = settings(base);
    settings(head)
        .into_iter()
        .filter_map(|(key, new)| {
            let was = old.get(&key);
            let lint = key.2.as_str();
            // Only a lint that finds breaking changes can let them through:
            // by now requiring a minor update, or by a lower level.
            let relaxed = major(lint, was)
                && (!major(lint, Some(&new)) || level(lint, Some(&new)) < level(lint, was));
            let (manifest, table, lint) = key;
            relaxed.then(|| model::SemverLintChange {
                manifest,
                table: table.to_string(),
                lint,
                base: was.map(toml::Value::to_string),
                head: new.to_string(),
            })
        })
        .collect()
}

/// A package's targets other than the library: those declared in the
/// manifest (`[[bin]]`, `[[test]]`, …, `package.build`) and those Cargo
/// finds by convention (`src/main.rs`, `src/bin/`, `build.rs`,
/// `examples/`, `tests/`, `benches/`).
fn targets(
    manifest: &toml::Table,
    dir: &Path,
    package: &toml::Table,
    package_name: &str,
) -> Vec<(&'static str, String, PathBuf)> {
    let mut out = Vec::new();
    for (key, kind) in [
        ("bin", "bin"),
        ("example", "example"),
        ("test", "test"),
        ("bench", "bench"),
    ] {
        for t in manifest
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_table())
        {
            let Some(name) = t.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            let path = match t.get("path").and_then(|p| p.as_str()) {
                Some(p) => dir.join(p),
                None => match kind {
                    "bin" => dir.join(format!("src/bin/{name}.rs")),
                    "example" => dir.join(format!("examples/{name}.rs")),
                    "test" => dir.join(format!("tests/{name}.rs")),
                    _ => dir.join(format!("benches/{name}.rs")),
                },
            };
            out.push((kind, name.to_string(), path));
        }
    }
    match package.get("build") {
        Some(toml::Value::String(p)) => out.push(("build", package_name.to_string(), dir.join(p))),
        Some(toml::Value::Boolean(false)) => {}
        _ => out.push(("build", package_name.to_string(), dir.join("build.rs"))),
    }
    out.push(("bin", package_name.to_string(), dir.join("src/main.rs")));
    for (sub, kind) in [
        ("src/bin", "bin"),
        ("examples", "example"),
        ("tests", "test"),
        ("benches", "bench"),
    ] {
        let Ok(entries) = std::fs::read_dir(dir.join(sub)) else {
            continue;
        };
        let mut found: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let stem = path.file_stem()?.to_string_lossy().to_string();
                if path.is_file() && path.extension().is_some_and(|x| x == "rs") {
                    Some((stem, path))
                } else if path.join("main.rs").is_file() {
                    Some((
                        e.file_name().to_string_lossy().to_string(),
                        path.join("main.rs"),
                    ))
                } else {
                    None
                }
            })
            .collect();
        found.sort();
        out.extend(found.into_iter().map(|(n, p)| (kind, n, p)));
    }
    out
}

fn walk_manifests(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name.starts_with('.')
                || matches!(&*name, "target" | "node_modules" | "vendor" | "fixtures")
            {
                continue;
            }
            walk_manifests(&path, out, depth + 1);
        } else if name == "Cargo.toml" {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filter that fails, as Git LFS does for a file the repository
    /// never fetched, doesn't stop the checkouts of a temporary clone.
    #[test]
    fn checkouts_skip_filters() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
        };
        git(&["init", "-q", "-b", "main"]).unwrap();
        std::fs::write(r.join(".gitattributes"), "*.bin filter=broken\n").unwrap();
        std::fs::write(r.join("a.bin"), "pointer\n").unwrap();
        git(&["add", "."]).unwrap();
        git(&["commit", "-q", "-m", "base"]).unwrap();
        git(&["rm", "-q", "--cached", "a.bin"]).unwrap();
        git(&["config", "filter.broken.smudge", "false"]).unwrap();
        git(&["config", "filter.broken.required", "true"]).unwrap();
        assert!(git(&["checkout", "-q", "HEAD", "--", "a.bin"]).is_err());
        without_filters(r).unwrap();
        git(&["checkout", "-q", "HEAD", "--", "a.bin"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(r.join("a.bin")).unwrap(),
            "pointer\n"
        );
    }

    /// `since_checkout` after merges, rebases and new commits of a PR.
    #[test]
    fn changes_since_an_earlier_commit_leave_out_the_base_branch() {
        let repo = tempfile::tempdir().unwrap();
        let dirs = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        let commit = |msg: &str| {
            git(&["add", "."]);
            git(&["commit", "-q", "-m", msg]);
            git(&["rev-parse", "HEAD"])
        };
        let n = std::cell::Cell::new(0);
        // Compares the PR's current head with `prev`, as `pr --since` does.
        let since = |prev: &str| {
            let head = git(&["rev-parse", "HEAD"]);
            let base = git(&["merge-base", "main", &head]);
            n.set(n.get() + 1);
            let dir = dirs.path().join(n.get().to_string());
            since_checkout(r, &dir, prev, "main", &base, &head)
                .unwrap()
                .map(
                    |SinceCheckout {
                         commit,
                         label,
                         tree,
                         ..
                     }| {
                        assert_eq!(commit, prev);
                        // The tree that is checked out at `dir`.
                        assert_eq!(
                            tree,
                            git_output(&dir, &["rev-parse", "HEAD^{tree}"]).unwrap()
                        );
                        let files = crate::files::changed_files(&dir, &r.join("."), &[".git"]);
                        let paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
                        (paths, label)
                    },
                )
        };
        git(&["init", "-q", "-b", "main"]);
        write("a.txt", "a\n");
        write("b.txt", "b\n");
        commit("base");
        git(&["checkout", "-q", "-b", "pr"]);
        write("a.txt", "a, changed by the PR\n");
        let first = commit("pr 1");

        // Only the base branch changed, merged into the PR.
        git(&["checkout", "-q", "main"]);
        write("b.txt", "b, changed on main\n");
        commit("main 1");
        git(&["checkout", "-q", "pr"]);
        git(&["merge", "-q", "--no-edit", "main"]);
        assert_eq!(since(&first), None);

        // A new commit after the merge: only its file differs, not main's.
        write("c.txt", "c\n");
        let second = commit("pr 2");
        let (paths, label) = since(&first).unwrap();
        assert_eq!(paths, ["c.txt"]);
        assert!(label.contains("with the base branch's changes"), "{label}");
        // From the merged commit no change needs replaying.
        write("c.txt", "c, again\n");
        commit("pr 3");
        let (paths, label) = since(&second).unwrap();
        assert_eq!(paths, ["c.txt"]);
        assert_eq!(label, format!("since {}", short(&second)));

        // Rebased onto a newer main without other changes.
        let before = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        write("d.txt", "d\n");
        commit("main 2");
        git(&["checkout", "-q", "pr"]);
        git(&["rebase", "-q", "main"]);
        assert_eq!(since(&before), None);

        // Main changes the PR's line; the PR merges it and resolves the
        // conflict. Replaying main conflicts, and the PR has no commit of
        // its own since: nothing changed.
        let before = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        write("a.txt", "a, changed on main\n");
        commit("main 3");
        git(&["checkout", "-q", "pr"]);
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "merge",
                    "-q",
                    "main"
                ])
                .output()
                .unwrap()
                .status
                .code()
                == Some(1)
        );
        write("a.txt", "a, changed by both\n");
        commit("merge main");
        assert_eq!(since(&before), None);
        // The merge also changes a file without a conflict: that edit is
        // the PR's own, so it shows, although the PR has no other commit.
        write("b.txt", "b, changed in the merge\n");
        git(&["add", "."]);
        git(&["commit", "-q", "--amend", "--no-edit"]);
        let (paths, _) = since(&before).unwrap();
        assert_eq!(paths, ["b.txt"]);
        git(&["checkout", "-q", "HEAD~", "--", "b.txt"]);
        git(&["commit", "-q", "--amend", "--no-edit"]);
        assert_eq!(since(&before), None);
        // With a commit of its own after that, the conflicted file is
        // compared from the merge, so only the new commit's file differs.
        write("e.txt", "e\n");
        commit("pr 4");
        let (paths, _) = since(&before).unwrap();
        assert_eq!(paths, ["e.txt"]);
        // A commit of the PR's own changed the conflicted file before the
        // merge: the comparison is given up.
        let before = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        write("a.txt", "a, changed on main again\n");
        commit("main 4");
        git(&["checkout", "-q", "pr"]);
        write("a.txt", "a, changed by both, then by the PR\n");
        commit("pr 5");
        Command::new("git")
            .arg("-C")
            .arg(r)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "merge",
                "-q",
                "main",
            ])
            .output()
            .unwrap();
        write("a.txt", "a, changed by all\n");
        commit("merge main again");
        write("f.txt", "f\n");
        commit("pr 6");
        // The merge doesn't settle the conflict: the base branch's side
        // of it is taken, so the PR's version of the file shows, with its
        // own changes since and the resolution.
        let (paths, label) = since(&before).unwrap();
        assert_eq!(paths, ["a.txt", "f.txt"]);
        assert!(
            label.ends_with(
                "; a.txt conflicted (its diff includes how the PR resolved the conflict)"
            ),
            "{label}"
        );
    }

    /// A rebase onto a base branch that changed the PR's lines: there is no
    /// merge that settled the conflict, so the base branch's side of each
    /// conflicting hunk is taken, and the PR's resolution shows.
    #[test]
    fn a_rebase_with_conflicts_shows_the_resolution() {
        let repo = tempfile::tempdir().unwrap();
        let dirs = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        let commit = |msg: &str| {
            git(&["add", "."]);
            git(&["commit", "-q", "-m", msg]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q", "-b", "main"]);
        write("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
        write("b.txt", "b\n");
        commit("base");
        git(&["checkout", "-q", "-b", "pr"]);
        write("a.txt", "1\n2 by the PR\n3\n4\n5\n6\n7\n8 by the PR\n");
        write("b.txt", "b by the PR\n");
        let before = commit("pr");
        git(&["checkout", "-q", "main"]);
        write("a.txt", "1\n2 on main\n3\n4\n5\n6\n7\n8\n");
        commit("main");
        // The PR, rebased: the conflict resolved by keeping both.
        git(&["checkout", "-q", "-B", "pr", "main"]);
        write(
            "a.txt",
            "1\n2 on main, by the PR\n3\n4\n5\n6\n7\n8 by the PR\n",
        );
        write("b.txt", "b by the PR\n");
        let head = commit("pr, rebased");
        let base = git(&["merge-base", "main", &head]);
        let dir = dirs.path().join("since");
        let SinceCheckout {
            commit,
            label,
            conflicted,
            ..
        } = since_checkout(r, &dir, &before, "main", &base, &head)
            .unwrap()
            .unwrap();
        assert_eq!((commit, conflicted), (before, vec!["a.txt".to_string()]));
        assert!(
            label.ends_with(
                "; a.txt conflicted (its diff includes how the PR resolved the conflict)"
            ),
            "{label}"
        );
        // The conflicting hunk is main's; the PR's other changes are kept.
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "1\n2 on main\n3\n4\n5\n6\n7\n8 by the PR\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("b.txt")).unwrap(),
            "b by the PR\n"
        );
    }

    #[test]
    fn conflicted_labels() {
        let files = |n: usize| (1..=n).map(|i| format!("f{i}.rs")).collect::<Vec<_>>();
        assert_eq!(conflicted_label(&files(1)), "f1.rs conflicted");
        assert_eq!(conflicted_label(&files(2)), "f1.rs and f2.rs conflicted");
        assert_eq!(
            conflicted_label(&files(3)),
            "f1.rs, f2.rs and 1 more file conflicted"
        );
        assert_eq!(
            conflicted_label(&files(5)),
            "f1.rs, f2.rs and 3 more files conflicted"
        );
    }

    /// Both sides add a `[lints]` table to a manifest at different places.
    /// `git merge-tree` merges that without a conflict into a duplicate
    /// table, so the manifest is taken from the PR's merge, which fixed it.
    #[test]
    fn a_manifest_that_merges_into_invalid_toml_is_taken_from_the_merge() {
        let repo = tempfile::tempdir().unwrap();
        let dirs = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        let commit = |msg: &str| {
            git(&["add", "."]);
            git(&["commit", "-q", "-m", msg]);
            git(&["rev-parse", "HEAD"])
        };
        let manifest = |top: &str, bottom: &str| {
            format!(
                "[package]\nname = \"a\"\n{top}\n[dependencies]\nb = \"1\"\nc = \"1\"\nd = \"1\"\ne = \"1\"\n{bottom}"
            )
        };
        git(&["init", "-q", "-b", "main"]);
        write("Cargo.toml", &manifest("", ""));
        commit("base");
        git(&["checkout", "-q", "-b", "pr"]);
        write(
            "Cargo.toml",
            &manifest("", "\n[lints]\nrust.unsafe_code = \"deny\"\n"),
        );
        let before = commit("pr 1");
        git(&["checkout", "-q", "main"]);
        write(
            "Cargo.toml",
            &manifest("\n[lints]\nrust.missing_docs = \"warn\"\n", ""),
        );
        commit("main 1");
        git(&["checkout", "-q", "pr"]);
        git(&["merge", "-q", "--no-edit", "main"]);
        // The merge leaves two `[lints]` tables; the PR fixes that in it.
        let merged = std::fs::read_to_string(r.join("Cargo.toml")).unwrap();
        assert!(toml::from_str::<toml::Table>(&merged).is_err());
        write(
            "Cargo.toml",
            &manifest(
                "\n[lints]\nrust.missing_docs = \"warn\"\nrust.unsafe_code = \"deny\"\n",
                "",
            ),
        );
        git(&["add", "."]);
        git(&["commit", "-q", "--amend", "--no-edit"]);
        write("f.txt", "f\n");
        commit("pr 2");
        let head = git(&["rev-parse", "HEAD"]);
        let base = git(&["merge-base", "main", &head]);
        let dir = dirs.path().join("since");
        since_checkout(r, &dir, &before, "main", &base, &head)
            .unwrap()
            .unwrap();
        let files = crate::files::changed_files(&dir, &r.join("."), &[".git"]);
        let paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
        assert_eq!(paths, ["f.txt"]);
    }

    /// Both sides add the same dependency at different places, and the
    /// PR's merge keeps the duplicate key that `git merge-tree` makes too.
    /// A later commit fixes it, so the merge's manifest is no better: the
    /// base branch's is taken, which Cargo can load.
    #[test]
    fn a_manifest_the_merge_left_broken_is_taken_from_the_base_branch() {
        let repo = tempfile::tempdir().unwrap();
        let dirs = tempfile::tempdir().unwrap();
        let r = repo.path();
        let git = |args: &[&str]| {
            git_output(
                r,
                &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(),
            )
            .unwrap()
        };
        let write = |name: &str, text: &str| std::fs::write(r.join(name), text).unwrap();
        let commit = |msg: &str| {
            git(&["add", "."]);
            git(&["commit", "-q", "-m", msg]);
            git(&["rev-parse", "HEAD"])
        };
        let manifest = |top: &str, bottom: &str| {
            format!(
                "[package]\nname = \"a\"\n\n[dependencies]\nb = \"1\"\n{top}c = \"1\"\nd = \"1\"\ne = \"1\"\nf = \"1\"\n{bottom}g = \"1\"\n"
            )
        };
        git(&["init", "-q", "-b", "main"]);
        write("Cargo.toml", &manifest("", ""));
        commit("base");
        git(&["checkout", "-q", "-b", "pr"]);
        write("Cargo.toml", &manifest("", "serde = \"1\"\n"));
        let before = commit("pr 1");
        git(&["checkout", "-q", "main"]);
        let on_main = manifest("serde = \"1\"\n", "");
        write("Cargo.toml", &on_main);
        commit("main 1");
        git(&["checkout", "-q", "pr"]);
        git(&["merge", "-q", "--no-edit", "main"]);
        let merged = std::fs::read_to_string(r.join("Cargo.toml")).unwrap();
        assert!(toml::from_str::<toml::Table>(&merged).is_err());
        write("Cargo.toml", &on_main);
        write("f.txt", "f\n");
        let head = commit("pr 2: drop the duplicate");
        let base = git(&["merge-base", "main", &head]);
        let dir = dirs.path().join("since");
        let SinceCheckout {
            label, conflicted, ..
        } = since_checkout(r, &dir, &before, "main", &base, &head)
            .unwrap()
            .unwrap();
        assert_eq!(conflicted, ["Cargo.toml"]);
        assert!(
            label.ends_with(
                "; Cargo.toml conflicted (its diff includes how the PR resolved the conflict)"
            ),
            "{label}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("Cargo.toml")).unwrap(),
            on_main
        );
    }

    #[test]
    fn gh_json_is_parsed() {
        // As printed by `gh pr view --json title,body,baseRefName,headRefName,headRepositoryOwner,isCrossRepository`.
        let json = r#"{"baseRefName":"master","body":"Fixes #12.\r\n\r\n- one","headRefName":"value-bag","headRepositoryOwner":{"id":"MDQ6VXNlcjE=","login":"someone","name":"Some One"},"isCrossRepository":true,"title":"Use value-bag"}"#;
        let pr: GhPr = serde_json::from_str(json).unwrap();
        assert_eq!(pr.body, "Fixes #12.\r\n\r\n- one");
        assert_eq!(pr.base_ref_name, "master");
        assert_eq!(pr.head_ref_name, "value-bag");
        assert!(pr.is_cross_repository);
        assert_eq!(pr.head_repository_owner["login"], "someone");
    }

    #[test]
    fn saved_marks_are_the_latest_of_each_reviewer() {
        let review = |login: &str, at: &str, body: &str| {
            format!(
                r#"{{"user":{{"login":"{login}"}},"body":"{body}","submitted_at":"{at}","html_url":"https://github.com/o/r/pull/1#r-{at}"}}"#
            )
        };
        let block = |marks: &str| {
            format!(
                r"<details><summary>Review marks</summary>\n\n```text\nrust-semantic-review review marks v1\n{marks}\n```\n\n</details>"
            )
        };
        let deleted = format!(
            r#"{{"user":null,"body":"{}","submitted_at":"2026-01-05T00:00:00Z","html_url":""}}"#,
            block("mark 5 x")
        );
        let json = format!(
            "[{},{},{}][{},{}]",
            review("a", "2026-01-01T00:00:00Z", &block("mark 1 a::f")),
            review("b", "2026-01-02T00:00:00Z", "Looks good"),
            review(
                "b",
                "2026-01-03T00:00:00Z",
                &format!(r"x\r\n\r\n{}", block(r"mark 2 b::g\r\nmark 3 b::h"))
            ),
            review("a", "2026-01-04T00:00:00Z", &block("mark 4 a::f")),
            deleted,
        );
        let marks = parse_saved_marks(json.as_bytes()).unwrap();
        let got: Vec<(&str, &str)> = marks
            .iter()
            .map(|m| (m.login.as_str(), m.data.as_str()))
            .collect();
        assert_eq!(
            got,
            [("a", "mark 4 a::f"), ("b", "mark 2 b::g\nmark 3 b::h")]
        );
    }

    #[test]
    fn review_threads_are_read_from_every_page() {
        let page = |thread: &str| {
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"reviewThreads":{{"pageInfo":{{"hasNextPage":false,"endCursor":null}},"nodes":[{thread}]}}}}}}}}}}"#
            )
        };
        let json = page(
            r#"{"path":"src/lib.rs","line":12,"startLine":null,"originalLine":10,"diffSide":"RIGHT","isResolved":false,"isOutdated":false,"comments":{"nodes":[{"author":{"login":"a"},"body":"Why?","createdAt":"2026-11-23T10:00:00Z","url":"https://github.com/o/r/pull/1#discussion_r1"},{"author":null,"body":"Because.","createdAt":"2026-11-23T11:00:00Z","url":"https://github.com/o/r/pull/1#discussion_r2"}]}}"#,
        ) + &page(
            r#"{"path":"README.md","line":null,"startLine":null,"originalLine":3,"diffSide":"LEFT","isResolved":true,"isOutdated":true,"comments":{"nodes":[]}}"#,
        );
        let threads = parse_threads(json.as_bytes()).unwrap();
        assert_eq!(threads.len(), 2);
        let t = &threads[0];
        assert_eq!(
            (t.path.as_str(), t.line, t.left),
            ("src/lib.rs", Some(12), false)
        );
        assert_eq!(t.url, "https://github.com/o/r/pull/1#discussion_r1");
        assert_eq!(t.comments[1].author, "");
        assert_eq!(t.comments[1].body, "Because.");
        let t = &threads[1];
        assert!(t.left && t.resolved && t.outdated);
        assert_eq!((t.line, t.original_line), (None, Some(3)));
    }

    #[test]
    fn reads_marks_from_before_the_rename() {
        let review = "x\n\n<details><summary>Review marks</summary>\n\n```text\nrust-pr-explorer review marks v1\nmark 1 a::f\n```\n\n</details>";
        assert_eq!(
            model::review_marks_in(review).as_deref(),
            Some("mark 1 a::f")
        );
        let copied = "<!-- rust-pr-explorer-marks v1 TW\nFu -->";
        assert_eq!(model::marks_in(copied).as_deref(), Some("TWFu"));
    }
}
