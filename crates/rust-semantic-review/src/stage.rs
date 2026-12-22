//! `local`: a page of what `git add` would stage, the changes from the
//! index to the working tree, whose verdicts choose what to stage instead
//! of making a review. The page can't write to the repository, so it hands
//! its choices to `local --apply` (see [`apply`]).
//!
//! Both sides are snapshots taken with git itself, in a temporary object
//! directory, so that taking them writes nothing to the repository: the
//! index as it is, and the working tree as `git add -u` (or with
//! untracked files, `git add -A`) would stage it, into a copy of the index.
//! The files are written out as git stores them, without the smudge
//! filters and line ending conversions of a checkout, so that the line
//! numbers of the page are those of the blobs that get staged.

use crate::source::{Checkout, Trust, project_key, sanitize};
use anyhow::{Context, Result, bail};
use model::{StageBlobs, StageMeta, StageRequest};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Runs git in a repository's top-level directory, with extra
/// environment variables.
struct Git {
    top: PathBuf,
    env: Vec<(&'static str, OsString)>,
}

impl Git {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&self.top).args(args);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    /// The command's stdout, given `input` on stdin.
    fn run(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to run git")?;
        let mut stdin = child.stdin.take().context("git's stdin")?;
        let input = input.to_vec();
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let out = child.wait_with_output().context("failed to run git")?;
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("writing to git failed"))??;
        if !out.status.success() {
            bail!(
                "`git {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.run(args, &[])?)?.trim().to_string())
    }

    /// A path that `git rev-parse --git-path` gives, made absolute.
    fn git_path(&self, name: &str) -> Result<PathBuf> {
        Ok(self
            .top
            .join(self.text(&["rev-parse", "--git-path", name])?))
    }

    /// The entries of a tree, by path (blobs, symlinks and submodules).
    fn tree(&self, tree: &str) -> Result<BTreeMap<String, Entry>> {
        let out = self.run(&["ls-tree", "-r", "-z", "--full-tree", tree], &[])?;
        entries(&out, false)
    }

    /// The contents of blobs, with `git cat-file --batch`.
    fn blobs(&self, oids: &[&str]) -> Result<Vec<Vec<u8>>> {
        let mut child = self
            .command(&["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("failed to run git")?;
        let mut stdin = child.stdin.take().context("git's stdin")?;
        let list: String = oids.iter().map(|o| format!("{o}\n")).collect();
        let writer = std::thread::spawn(move || stdin.write_all(list.as_bytes()));
        let mut out = BufReader::new(child.stdout.take().context("git's stdout")?);
        let mut blobs = Vec::with_capacity(oids.len());
        for oid in oids {
            let mut header = String::new();
            out.read_line(&mut header)?;
            let size: usize = match header.trim_end().split(' ').collect::<Vec<_>>()[..] {
                [_, "blob", size] => size.parse()?,
                _ => bail!("git has no blob {oid}: {}", header.trim_end()),
            };
            let mut blob = vec![0; size + 1];
            out.read_exact(&mut blob)?;
            blob.pop();
            blobs.push(blob);
        }
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("writing to git failed"))??;
        child.wait()?;
        Ok(blobs)
    }
}

/// A file in a tree or the index.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    mode: String,
    oid: String,
}

/// Parses `git ls-tree -z` output (`mode type oid\tpath`), or with
/// `index`, `git ls-files -s -z` output (`mode oid stage\tpath`).
fn entries(out: &[u8], index: bool) -> Result<BTreeMap<String, Entry>> {
    let mut map = BTreeMap::new();
    for rec in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let rec = std::str::from_utf8(rec).context("a path is not UTF-8")?;
        let (info, path) = rec.split_once('\t').context("unexpected git output")?;
        let f: Vec<&str> = info.split(' ').collect();
        let (mode, oid) = match (index, &f[..]) {
            (false, [mode, _, oid]) => (mode, oid),
            (true, [mode, oid, "0"]) => (mode, oid),
            (true, [_, _, _]) => bail!("{path} has a merge conflict: resolve it first"),
            _ => bail!("unexpected git output: {rec}"),
        };
        map.insert(
            path.to_string(),
            Entry {
                mode: mode.to_string(),
                oid: oid.to_string(),
            },
        );
    }
    Ok(map)
}

/// Whether `dir` is in a git repository. Only git's own "not a git
/// repository" counts as no: other errors (no git, a repository of another
/// user) are for the command that then runs git to report.
pub fn in_repository(dir: &Path) -> bool {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--git-dir"])
        // The message is matched below: not translated.
        .env("LC_ALL", "C")
        .output();
    !out.is_ok_and(|o| {
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("not a git repository")
    })
}

/// `HEAD`, the index and the working tree as git trees.
struct Snapshot {
    /// Runs git with the temporary object directory.
    git: Git,
    prefix: String,
    index_tree: String,
    /// Empty without a commit yet.
    head: BTreeMap<String, Entry>,
    index: BTreeMap<String, Entry>,
    work: BTreeMap<String, Entry>,
}

fn snapshot(repo: &Path, untracked: bool, outputs: &[PathBuf], temp: &Path) -> Result<Snapshot> {
    let plain = Git {
        top: repo.to_path_buf(),
        env: Vec::new(),
    };
    if plain.text(&["rev-parse", "--is-bare-repository"])? == "true" {
        bail!("a bare repository has no working tree to stage from");
    }
    let top = PathBuf::from(plain.text(&["rev-parse", "--show-toplevel"])?);
    let prefix = plain.text(&["rev-parse", "--show-prefix"])?;
    let plain = Git {
        top,
        env: Vec::new(),
    };
    let objects = temp.join("objects");
    std::fs::create_dir_all(&objects)?;
    let mut git = Git {
        top: plain.top.clone(),
        env: vec![
            ("GIT_OBJECT_DIRECTORY", objects.into_os_string()),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                plain.git_path("objects")?.into_os_string(),
            ),
        ],
    };
    // Copies, so that the repository's index is only read.
    let index = temp.join("index");
    let real = plain.git_path("index")?;
    if real.exists() {
        std::fs::copy(&real, &index).context("copying the index")?;
    }
    git.env
        .push(("GIT_INDEX_FILE", index.clone().into_os_string()));
    // Fails on a merge conflict, which has no one version to stage onto.
    let tracked = entries(&git.run(&["ls-files", "-s", "-z"], &[])?, true)?;
    let index_tree = git.text(&["write-tree"])?;
    let work_index = temp.join("work-index");
    if index.exists() {
        std::fs::copy(&index, &work_index)?;
    }
    git.env.pop();
    git.env
        .push(("GIT_INDEX_FILE", work_index.clone().into_os_string()));
    let exclude: Vec<String> = outputs
        .iter()
        .filter_map(|p| path_in(&git.top, p))
        .filter(|p| !tracked.contains_key(p))
        .map(|p| format!(":(top,exclude,literal){p}"))
        .collect();
    let mut add = vec!["add", if untracked { "-A" } else { "-u" }, "--", ":/"];
    add.extend(exclude.iter().map(String::as_str));
    git.run(&add, &[])?;
    let work_tree = git.text(&["write-tree"])?;
    git.env.pop();
    let index_entries = git.tree(&index_tree)?;
    let work = git.tree(&work_tree)?;
    Ok(Snapshot {
        head: head_tree(&git)?,
        git,
        prefix,
        index_tree,
        index: index_entries,
        work,
    })
}

/// The path of a file in the repository at `top`, as git writes it. `None`
/// if the file is elsewhere, or if its directory doesn't exist.
fn path_in(top: &Path, file: &Path) -> Option<String> {
    let file = std::path::absolute(file).ok()?;
    let dir = file.parent()?.canonicalize().ok()?;
    let dir = dir.strip_prefix(top.canonicalize().ok()?).ok()?;
    let parts: Option<Vec<&str>> = dir
        .iter()
        .chain(file.file_name())
        .map(|c| c.to_str())
        .collect();
    Some(parts?.join("/"))
}

/// The files of `HEAD`'s tree, none without a commit yet.
fn head_tree(git: &Git) -> Result<BTreeMap<String, Entry>> {
    match git.text(&["rev-parse", "-q", "--verify", "HEAD^{tree}"]) {
        Ok(tree) => git.tree(&tree),
        Err(_) => Ok(BTreeMap::new()),
    }
}

/// Writes the files of a tree to `dir`, as git stores them. Submodules
/// stay empty directories.
fn write_tree(git: &Git, tree: &BTreeMap<String, Entry>, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let files: Vec<(&String, &Entry)> = tree.iter().filter(|(_, e)| e.mode != "160000").collect();
    let oids: Vec<&str> = files.iter().map(|(_, e)| e.oid.as_str()).collect();
    for ((path, e), blob) in files.iter().zip(git.blobs(&oids)?) {
        let to = dir.join(path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if e.mode == "120000" {
            #[cfg(unix)]
            std::os::unix::fs::symlink(String::from_utf8_lossy(&blob).as_ref(), &to)?;
        } else {
            std::fs::write(&to, blob)?;
        }
    }
    Ok(())
}

/// The checkout of a `stage` page: the index as the base, the working
/// tree as the head. With the staged changes as a second page (from
/// `HEAD` to the index) if there are any.
///
/// The files in `outputs`, which the tool writes, are left out unless they
/// are tracked: else a page made in the repository would show up as an
/// untracked file on the next one.
pub fn checkout(
    repo: &Path,
    untracked: bool,
    outputs: &[PathBuf],
    trust: Trust,
) -> Result<Checkout> {
    let temp = tempfile::tempdir()?;
    let snap = snapshot(repo, untracked, outputs, temp.path())?;
    let tree = |name: &str| temp.path().join(name);
    let (commit_tree, base_tree, head_tree) = (tree("commit"), tree("base"), tree("head"));
    write_tree(&snap.git, &snap.index, &base_tree)?;
    write_tree(&snap.git, &snap.work, &head_tree)?;
    let has_staged = snap.head != snap.index;
    if has_staged {
        write_tree(&snap.git, &snap.head, &commit_tree)?;
    }
    let dir = |tree: &Path| -> Result<PathBuf> {
        let d = tree.join(&snap.prefix);
        std::fs::create_dir_all(&d)?;
        Ok(d)
    };
    let (commit_dir, base_dir, head_dir) = (dir(&commit_tree)?, dir(&base_tree)?, dir(&head_tree)?);
    // Before `sanitize` removes anything from the copies.
    let files = crate::files::changed_files(&base_dir, &head_dir, &[]);
    let staged_files = has_staged.then(|| crate::files::changed_files(&commit_dir, &base_dir, &[]));
    for t in [&commit_tree, &base_tree, &head_tree] {
        sanitize(t, trust)?;
    }
    let meta = |staged: bool, files: &[model::ChangedFile]| {
        let (base, head) = if staged {
            (&snap.head, &snap.index)
        } else {
            (&snap.index, &snap.work)
        };
        let blob = |tree: &BTreeMap<String, Entry>, path: &str| {
            tree.get(&format!("{}{path}", snap.prefix))
                .map(|e| e.oid.clone())
                .unwrap_or_default()
        };
        StageMeta {
            staged,
            prefix: snap.prefix.clone(),
            index_tree: snap.index_tree.clone(),
            files: files
                .iter()
                .map(|f| {
                    let blobs = StageBlobs {
                        base: blob(base, &f.path),
                        head: blob(head, &f.path),
                    };
                    (f.path.clone(), blobs)
                })
                .collect(),
            other: None,
        }
    };
    let within = match snap.prefix.trim_end_matches('/') {
        "" => String::new(),
        p => format!(" in {p}"),
    };
    let staged = staged_files.map(|files| crate::source::Staged {
        dir: commit_dir,
        stage: meta(true, &files),
        files,
        title: format!("Staged changes{within}: HEAD → index"),
    });
    Ok(Checkout {
        base_dir,
        head_dir,
        title: format!("Unstaged changes{within}: index → working tree"),
        base_label: "index".into(),
        head_label: if untracked {
            "working tree".into()
        } else {
            "working tree, tracked files only".into()
        },
        url: None,
        pr: None,
        project: Some(project(&snap.git.top, &snap.prefix)?),
        stage: Some(meta(false, &files)),
        files,
        git: None,
        since: None,
        base_change: None,
        range_diff: None,
        head_tree: None,
        staged,
        steps: Vec::new(),
        _temp: vec![temp],
    })
}

/// The project key of a `stage` page. It differs from the `git` command's,
/// so that the choices of what to stage are kept apart from review marks.
fn project(top: &Path, prefix: &str) -> Result<String> {
    Ok(project_key(&[
        "stage",
        &std::fs::canonicalize(top)?.to_string_lossy(),
        prefix,
    ]))
}

/// The content to stage for a file of which only some changes are chosen:
/// the index's version with the chosen removed lines left out and the
/// chosen added lines put in, each after the line of the index's version
/// that `after` names (as the page showed it).
///
/// For added lines without one, a line diff of the two versions decides.
/// The page's lines come from the diffs of its items, which can pair lines
/// differently than a diff of the whole file (a closing `}` that the
/// file's diff keeps as it is, while an item's diff removes it and adds
/// another one). So the chosen lines are made to differ from every other
/// line before diffing: the diff then never keeps a line that was chosen
/// to be removed, or pairs an added one with an old line.
pub fn partial(
    base: &str,
    head: &str,
    old: &BTreeSet<u32>,
    new: &BTreeSet<u32>,
    after: &BTreeMap<u32, u32>,
) -> String {
    let lines = |text: &str| {
        text.split_inclusive('\n')
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let (a, b) = (lines(base), lines(head));
    // NUL ends no line of a text file that the page shows line by line.
    let key = |list: &[String], chosen: &BTreeSet<u32>, side: char| -> Vec<String> {
        list.iter()
            .enumerate()
            .map(|(i, l)| match chosen.contains(&(i as u32 + 1)) {
                true => format!("\0{side}{i}"),
                false => l.clone(),
            })
            .collect()
    };
    let (ka, kb) = (key(&a, old, '-'), key(&b, new, '+'));
    // Each chosen added line by the old line it comes after: the page's,
    // else the last old line of the change the diff has it in, as the
    // page has added lines after the removed ones they replace.
    let mut at: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &ka, &kb) {
        let (_, old_range, new_range) = op.as_tag_tuple();
        for j in new_range {
            let line = j as u32 + 1;
            if new.contains(&line) && op.tag() != similar::DiffTag::Equal {
                let k = after
                    .get(&line)
                    .copied()
                    .unwrap_or(old_range.end as u32)
                    .min(a.len() as u32);
                at.entry(k).or_default().push(j);
            }
        }
    }
    let mut out = String::with_capacity(base.len().max(head.len()));
    let mut put = |k: u32, out: &mut String| {
        let mut list = at.remove(&k).unwrap_or_default();
        list.sort();
        for j in list {
            out.push_str(&b[j]);
        }
    };
    put(0, &mut out);
    for (i, l) in a.iter().enumerate() {
        let line = i as u32 + 1;
        if !old.contains(&line) {
            out.push_str(l);
        }
        put(line, &mut out);
    }
    out
}

/// Removes a file when dropped.
struct Remove(PathBuf);

impl Drop for Remove {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Stages (or for the staged changes' page, unstages) what a `stage`
/// page chose, as its command passes it.
///
/// Refuses, changing nothing, if the request is for another repository
/// (or subdirectory), or if one of its files differs on either side from
/// the version the page showed. It holds git's lock of the index while it
/// works on a copy, and replaces the index with the copy in one step at
/// the end, as git does.
pub fn apply(repo: &Path, req: &StageRequest) -> Result<String> {
    let plain = Git {
        top: repo.to_path_buf(),
        env: Vec::new(),
    };
    let top = PathBuf::from(plain.text(&["rev-parse", "--show-toplevel"])?);
    if req.prefix.split('/').any(|c| c == "..") || project(&top, &req.prefix)? != req.project {
        bail!("the page was made for another repository: run the command in the one it shows");
    }
    let mut git = Git {
        top,
        env: Vec::new(),
    };
    let index = git.git_path("index")?;
    let lock_path = PathBuf::from(format!("{}.lock", index.display()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .with_context(|| {
            format!(
                "{} exists: another git process may be running",
                lock_path.display()
            )
        })?;
    let _lock = Remove(lock_path);
    let copy = PathBuf::from(format!("{}.rust-semantic-review", index.display()));
    let _copy = Remove(copy.clone());
    if index.exists() {
        std::fs::copy(&index, &copy).context("copying the index")?;
    }
    git.env
        .push(("GIT_INDEX_FILE", copy.clone().into_os_string()));

    // What each file is now, by its path from the top.
    let full = |p: &str| format!("{}{p}", req.prefix);
    let paths: Vec<String> = req.files.iter().map(|f| full(&f.path)).collect();
    let mut args = vec!["ls-files", "-s", "-z", "--"];
    let specs: Vec<String> = paths.iter().map(|p| format!(":(top,literal){p}")).collect();
    args.extend(specs.iter().map(String::as_str));
    let now_index = if paths.is_empty() {
        BTreeMap::new()
    } else {
        entries(&git.run(&args, &[])?, true)?
    };
    let now_other = if req.unstage {
        head_tree(&git)?
    } else {
        work_entries(&git, &paths)?
    };
    // The page's base and head sides.
    let (base, head) = if req.unstage {
        (&now_other, &now_index)
    } else {
        (&now_index, &now_other)
    };
    let changed: Vec<&str> = req
        .files
        .iter()
        .zip(&paths)
        .filter(|(f, p)| {
            let oid = |m: &BTreeMap<String, Entry>| m.get(*p).map(|e| e.oid.clone());
            oid(base).unwrap_or_default() != f.base || oid(head).unwrap_or_default() != f.head
        })
        .map(|(f, _)| f.path.as_str())
        .collect();
    if !changed.is_empty() {
        bail!(
            "nothing was changed: these files changed since the page was made, make it again: {}",
            changed.join(", ")
        );
    }

    let mut whole = Vec::new();
    let mut info = Vec::new();
    let (mut n_whole, mut partly) = (0, 0);
    for (f, p) in req.files.iter().zip(&paths) {
        let (old, new): (BTreeSet<u32>, BTreeSet<u32>) = (
            f.old.iter().copied().collect(),
            f.new.iter().copied().collect(),
        );
        if f.whole {
            n_whole += 1;
            match (req.unstage, base.get(p)) {
                // Back to `HEAD`'s version, or out of the index.
                (true, Some(e)) => info.extend(format!("{} {}\t{p}\0", e.mode, e.oid).bytes()),
                (true, None) => info.extend(format!("0 {}\t{p}\0", "0".repeat(40)).bytes()),
                (false, _) => whole.push(p.as_str()),
            }
            continue;
        }
        if old.is_empty() && new.is_empty() {
            continue;
        }
        let entry = now_index
            .get(p)
            .or(now_other.get(p))
            .context("no such file")?;
        if entry.mode == "120000" || entry.mode == "160000" {
            bail!("{} can only be staged whole", f.path);
        }
        let text = |oid: &str| -> Result<String> {
            if oid.is_empty() {
                return Ok(String::new());
            }
            let blob = git.blobs(&[oid])?.pop().unwrap_or_default();
            String::from_utf8(blob).with_context(|| format!("{} is not UTF-8 text", f.path))
        };
        let anchors = |lines: &[u32], after: &[Option<u32>]| -> BTreeMap<u32, u32> {
            lines
                .iter()
                .zip(after)
                .filter_map(|(&n, a)| Some((n, (*a)?)))
                .collect()
        };
        let content = if req.unstage {
            // Undoes the chosen changes: from the index's version, the
            // added lines go and the removed ones come back.
            let after = anchors(&f.old, &f.after_old);
            partial(&text(&f.head)?, &text(&f.base)?, &new, &old, &after)
        } else {
            let after = anchors(&f.new, &f.after);
            partial(&text(&f.base)?, &text(&f.head)?, &old, &new, &after)
        };
        let oid = git.run(
            &["hash-object", "-w", "--stdin", "--no-filters"],
            content.as_bytes(),
        )?;
        let oid = String::from_utf8(oid)?.trim().to_string();
        info.extend(format!("{} {oid}\t{p}\0", entry.mode).bytes());
        partly += 1;
    }
    if !info.is_empty() {
        git.run(&["update-index", "-z", "--index-info"], &info)?;
    }
    if !whole.is_empty() {
        let mut args = vec!["update-index", "--add", "--remove", "--"];
        args.extend(whole.iter().copied());
        git.run(&args, &[])?;
    }
    // Replaces the index in one step, while holding its lock.
    std::fs::rename(&copy, &index).context("replacing the index")?;
    let n = |k: usize| format!("{k} file{}", if k == 1 { "" } else { "s" });
    let did = if req.unstage { "unstaged" } else { "staged" };
    Ok(match (n_whole, partly) {
        (0, 0) => format!("nothing {did}"),
        (w, 0) => format!("{did} {}", n(w)),
        (0, p) => format!("{did} parts of {}", n(p)),
        (w, p) => format!("{did} {} and parts of {}", n(w), n(p)),
    })
}

/// The working tree's versions of some files, as `git add` would store
/// them (and does store them, so that they can be staged whole).
fn work_entries(git: &Git, paths: &[String]) -> Result<BTreeMap<String, Entry>> {
    let mut out = BTreeMap::new();
    for p in paths {
        let on_disk = git.top.join(p);
        let Ok(meta) = std::fs::symlink_metadata(&on_disk) else {
            continue;
        };
        let (mode, oid) = if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&on_disk)?;
            let target = target.to_string_lossy();
            let oid = git.run(
                &["hash-object", "-w", "--stdin", "--no-filters"],
                target.as_bytes(),
            )?;
            ("120000", oid)
        } else if meta.is_file() {
            let oid = git.run(&["hash-object", "-w", "--path", p, "--", p], &[])?;
            #[cfg(unix)]
            let exec = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let exec = false;
            (if exec { "100755" } else { "100644" }, oid)
        } else {
            continue;
        };
        out.insert(
            p.clone(),
            Entry {
                mode: mode.into(),
                oid: String::from_utf8(oid)?.trim().to_string(),
            },
        );
    }
    Ok(out)
}

/// Reads a request from a file, or from stdin for `-`.
pub fn read_request(from: &Path) -> Result<StageRequest> {
    let text = if from == Path::new("-") {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        std::fs::read_to_string(from).with_context(|| format!("reading {}", from.display()))?
    };
    serde_json::from_str(&text).context("the request is not what a stage page writes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[u32]) -> BTreeSet<u32> {
        v.iter().copied().collect()
    }

    fn none() -> BTreeMap<u32, u32> {
        BTreeMap::new()
    }

    #[test]
    fn partial_keeps_only_the_chosen_lines() {
        let base = "a\nb\nc\nd\n";
        let head = "a\nB\nc\nd\ne\n";
        // Only the new last line.
        assert_eq!(
            partial(base, head, &set(&[]), &set(&[5]), &none()),
            "a\nb\nc\nd\ne\n"
        );
        // Only the change of `b`.
        assert_eq!(
            partial(base, head, &set(&[2]), &set(&[2]), &none()),
            "a\nB\nc\nd\n"
        );
        // The removal of `b` without its replacement.
        assert_eq!(
            partial(base, head, &set(&[2]), &set(&[]), &none()),
            "a\nc\nd\n"
        );
        assert_eq!(
            partial(base, head, &set(&[2]), &set(&[2, 5]), &none()),
            head
        );
    }

    #[test]
    fn partial_follows_the_chosen_lines_where_a_file_diff_would_pair_others() {
        // A diff of the whole file keeps `f`'s `}` and adds `g` after it;
        // the page's diff of `f` removes that `}` and adds `})`.
        let base = "fn f() {\n    x\n}\n";
        let head = "fn f() {\n    Ok(x\n})\n\nfn g() {\n}\n";
        // `f` only.
        assert_eq!(
            partial(base, head, &set(&[2, 3]), &set(&[2, 3]), &none()),
            "fn f() {\n    Ok(x\n})\n"
        );
    }

    #[test]
    fn partial_puts_added_lines_where_the_page_shows_them() {
        // `apply`'s `}` became `})`, and the moved `g` after it is left
        // as it is. A diff pairs the old `}` of `g` with the new `}` of
        // `apply`, which would put `})` after `g`.
        let base = "fn apply() {\n    m {\n    }\n}\n\nfn g() {\n}\n";
        let head = "fn apply() {\n    Ok(m {\n    })\n}\n";
        let after = [(2, 1), (3, 2)].into_iter().collect();
        assert_eq!(
            partial(base, head, &set(&[2, 3]), &set(&[2, 3]), &after),
            "fn apply() {\n    Ok(m {\n    })\n}\n\nfn g() {\n}\n"
        );
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn request(c: &Checkout, files: Vec<model::StageFile>) -> StageRequest {
        request_for(c, &c.stage.clone().unwrap(), files)
    }

    fn request_for(c: &Checkout, stage: &StageMeta, files: Vec<model::StageFile>) -> StageRequest {
        let stage = stage.clone();
        StageRequest {
            project: c.project.clone().unwrap(),
            prefix: stage.prefix,
            unstage: stage.staged,
            files: files
                .into_iter()
                .map(|mut f| {
                    let b = &stage.files[&f.path];
                    f.base = b.base.clone();
                    f.head = b.head.clone();
                    f
                })
                .collect(),
        }
    }

    #[test]
    fn stages_chosen_lines_and_whole_files_and_refuses_stale_pages() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
        std::fs::write(dir.join("gone.txt"), "x\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.txt"), "one\n2\n3\n4\n5\n6\n7\n8\n9\nten\n").unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let before = git(dir, &["rev-parse", "HEAD"]);

        let c = checkout(dir, false, &[], Trust::Untrusted).unwrap();
        let paths: Vec<&str> = c.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "gone.txt"], "untracked files are left out");
        // Taking the snapshot wrote nothing to the repository.
        assert_eq!(
            git(dir, &["status", "--porcelain"]),
            " M a.txt\n D gone.txt\n?? new.txt\n"
        );
        let c_all = checkout(dir, true, &[], Trust::Untrusted).unwrap();
        assert!(c_all.files.iter().any(|f| f.path == "new.txt"));

        let req = request(
            &c,
            vec![
                model::StageFile {
                    path: "a.txt".into(),
                    old: vec![10],
                    new: vec![10],
                    ..Default::default()
                },
                model::StageFile {
                    path: "gone.txt".into(),
                    whole: true,
                    ..Default::default()
                },
            ],
        );
        assert_eq!(
            apply(dir, &req).unwrap(),
            "staged 1 file and parts of 1 file"
        );
        assert_eq!(
            git(dir, &["show", ":a.txt"]),
            "1\n2\n3\n4\n5\n6\n7\n8\n9\nten\n"
        );
        assert_eq!(
            git(dir, &["status", "--porcelain"]),
            "MM a.txt\nD  gone.txt\n?? new.txt\n"
        );
        assert_eq!(git(dir, &["rev-parse", "HEAD"]), before);

        // The same page again: the index changed since.
        let err = apply(dir, &req).unwrap_err().to_string();
        assert!(err.contains("changed since the page was made"), "{err}");
        assert!(err.contains("a.txt"), "{err}");

        // An untracked file, staged in part.
        std::fs::write(dir.join("new.txt"), "keep\nlater\n").unwrap();
        let c = checkout(dir, true, &[], Trust::Untrusted).unwrap();
        let req = request(
            &c,
            vec![model::StageFile {
                path: "new.txt".into(),
                new: vec![1],
                ..Default::default()
            }],
        );
        apply(dir, &req).unwrap();
        assert_eq!(git(dir, &["show", ":new.txt"]), "keep\n");

        // The staged changes' page: unstage all of them, in part or whole.
        let c = checkout(dir, true, &[], Trust::Untrusted).unwrap();
        let staged = c.staged.as_ref().expect("staged changes");
        let paths: Vec<&str> = staged.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "gone.txt", "new.txt"]);
        let req = request_for(
            &c,
            &staged.stage,
            vec![
                model::StageFile {
                    path: "a.txt".into(),
                    old: vec![10],
                    new: vec![10],
                    after_old: vec![Some(9)],
                    ..Default::default()
                },
                model::StageFile {
                    path: "gone.txt".into(),
                    whole: true,
                    ..Default::default()
                },
                model::StageFile {
                    path: "new.txt".into(),
                    whole: true,
                    ..Default::default()
                },
            ],
        );
        assert_eq!(
            apply(dir, &req).unwrap(),
            "unstaged 2 files and parts of 1 file"
        );
        assert_eq!(
            git(dir, &["status", "--porcelain"]),
            " M a.txt\n D gone.txt\n?? new.txt\n"
        );
        assert!(
            checkout(dir, true, &[], Trust::Untrusted)
                .unwrap()
                .staged
                .is_none()
        );

        // Another repository's page.
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["init", "-q"]);
        let err = apply(other.path(), &req).unwrap_err().to_string();
        assert!(err.contains("another repository"), "{err}");
    }

    #[test]
    fn leaves_out_the_untracked_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let git = Git {
            top: dir.to_path_buf(),
            env: Vec::new(),
        };
        git.run(&["init", "-q"], &[]).unwrap();
        std::fs::create_dir(dir.join("out")).unwrap();
        for f in ["tracked.html", "out/page.html", "page.html"] {
            std::fs::write(dir.join(f), "1").unwrap();
        }
        git.run(&["add", "tracked.html"], &[]).unwrap();
        std::fs::write(dir.join("tracked.html"), "2").unwrap();
        let outputs = [
            dir.join("tracked.html"),
            dir.join("out/page.html"),
            // Not written yet, not in the repository, not in a directory.
            dir.join("page-staged.html"),
            std::env::temp_dir().join("page.html"),
            dir.join("missing/page.html"),
        ];
        let c = checkout(dir, true, &outputs, Trust::Untrusted).unwrap();
        let files: Vec<&str> = c.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["page.html", "tracked.html"]);
    }
}
