# Rust Semantic Review (prototype)

> [!WARNING]
> This is a vibe-coded toy project, written mostly by an AI coding assistant. Expect bugs and rough edges, and use it with care. In particular, don't rely on its output as the only basis for a review.
>
> If you run into a bug, or the page shows something confusing or wrong, please [open an issue](https://github.com/phil-opp/rust-semantic-review/issues). Reports of confusing output help as much as crash reports.

Review a Rust pull request as **changed items** (types, traits, functions, impls, modules) instead of changed lines. The tool compares the base and head versions and writes one self-contained HTML page with:

- an overview that sums up the PR as the call graphs it adds or changes, each with a sketch of its layout, followed by every changed item's diff, in call order;
- the public API changes, each labeled breaking, non-breaking or "check by hand" by Cargo's SemVer rules, with the version bump each crate needs;
- source diffs that leave out reformatting, mark code moved between items, fade wholly removed lines, keep braces paired with a rail beside changed blocks, and list where new struct fields are used;
- a canvas of cards to follow calls, with a connector per call, Back to return from a jump, and an isolate mode that shows one card with its neighbours;
- `Cargo.toml` changes as entries, and the lock file's updated, new and removed packages, with links to their diffs on diff.rs and their RustSec advisories;
- a review mode that posts to GitHub and can step through the PR one commit at a time.

Run in a local repository without a command, it reviews the uncommitted changes on the same page, to choose what to stage, like `git add -p`.

![The overview of the demo PR](docs/screenshot.png)

By default the analyzed code is never built or run. See [docs/features.md](docs/features.md) for what the page shows, [docs/usage.md](docs/usage.md) for details on the options, [docs/how-it-works.md](docs/how-it-works.md) for the analysis, its safety model and its limits, and [docs/design.md](docs/design.md) for the design.

## GitHub Action

Builds the page for every pull request and links it in a comment. If the PR breaks the public API, the comment also lists its breaking changes (up to 100), grouped by reason and each linked to its place on the page, with long groups folded. If it changes the version of a package that may be published (or of the root package), which triggers a release on some projects, the comment says so too:

```yaml
# .github/workflows/rust-semantic-review.yml
name: Rust Semantic Review
on:
  pull_request:
  push:
    branches: [main] # optional: caches the built tool for all PRs
permissions:
  contents: read
  pull-requests: write
  actions: read # optional: reuses the previous run's analysis, see `reuse-analysis`
jobs:
  explore:
    runs-on: ubuntu-latest
    steps:
      - uses: phil-opp/rust-semantic-review@main
```

| Input | Default | |
|---|---|---|
| `comment` | `true` | Post a comment that links the page (and a page of the changes since the previous comment, plus a range diff of the commits after a rebase) and lists the PR's new package versions and breaking changes. Where the token can't (PRs from forks), a second workflow can post it, see below. |
| `update-comment` | `false` | Keep one comment per PR and update it on every push, instead of a new comment per push. Nobody is notified of an update. Earlier pushes' pages are listed in a folded section. |
| `syntax-only` | `false` | Skip rust-analyzer: faster, but method calls stay unresolved. |
| `trust-project-code` | `auto` | Run the PR's build scripts and proc macros, so calls into generated code resolve. `auto`: on under `pull_request`, off when another event analyzes a PR. Refused under `pull_request_target`. |
| `advisories` | `true` | Flag `Cargo.lock` packages with RustSec advisories. Clones the advisory database (about 13 MB) on each run. |
| `semver-checks` | `false` | Also run cargo-semver-checks. Builds the PR's code; refused under `pull_request_target`. |
| `cache` | `true` | Cache the built tool (about 10 MB), so it is built once per version. |
| `cache-dependencies` | `false` | Also cache the tool's build dependencies (about 200 MB), for faster builds of new versions. |
| `save-cache` | on the default branch | Where the dependencies' and target directory's caches are saved. |
| `cache-target` | `false` | In trusted mode, also cache the analysis' target directory: much faster, but can take several GB. |
| `retention-days` | repository setting | How long the page is kept. |
| `reuse-analysis` | `true` | For the page of the changes since the previous comment, reuse the previous run's analysis of that commit instead of analyzing it again (needs `actions: read`). |
| `pr`, `repository` | the triggering PR | Analyze another pull request. |

### Pull requests from forks

On a PR from a fork (and one by Dependabot), GitHub gives the workflow a read-only token, so the action can't post the comment. It then uploads the data for the comment instead, and a second workflow, triggered by `workflow_run` and with a token that can write, can post it. PRs from branches of the repository keep getting their comment from `rust-semantic-review.yml`.

```yaml
# .github/workflows/rust-semantic-review-comment.yml
name: Rust Semantic Review comment
on:
  workflow_run:
    workflows: [Rust Semantic Review] # the `name` of rust-semantic-review.yml
    types: [completed]
permissions:
  actions: read
  pull-requests: write
jobs:
  comment:
    if: github.event.workflow_run.event == 'pull_request' && github.event.workflow_run.conclusion == 'success'
    runs-on: ubuntu-latest
    steps:
      - uses: phil-opp/rust-semantic-review/comment@main
```

With `update-comment: true`, set it on both actions: the one that posts the comment decides.

With `comment: workflow-run` in `rust-semantic-review.yml`, the action there never comments itself and only needs `pull-requests: read`; `rust-semantic-review-comment.yml` then posts every comment.

The second workflow runs as it is on the default branch and never checks out or runs the PR's code. It treats the data from the first run as untrusted, since a fork's PR can change that workflow; see [docs/usage.md](docs/usage.md#pull-requests-from-forks).

The pages are stored as artifacts of the workflow run: opening one needs a GitHub login with access to the repository, and they expire with the run's artifacts (90 days unless the repository or `retention-days` sets otherwise).

## Command line

Install the tool with `cargo install`, from a clone of this repository:

```sh
cargo install --locked --path crates/rust-semantic-review   # rustup installs the toolchain from rust-toolchain.toml
```

Or directly from GitHub. The repository's `rust-toolchain.toml` doesn't apply there, so the default toolchain needs the WebAssembly target that the viewer is compiled to:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked --git https://github.com/phil-opp/rust-semantic-review
```

Then run it by name:

```sh
rust-semantic-review                      # the uncommitted changes in the current directory, to choose what to stage, like `git add -p`
rust-semantic-review local path/to/repo   # the same for another repository, or to pass options
rust-semantic-review pr rust-lang/log#613   # needs git; gh adds the title and review threads
rust-semantic-review git path/to/repo main my-branch
rust-semantic-review dirs fixtures/demo/base fixtures/demo/head   # the demo, from a clone
rust-semantic-review patch fix.patch --repo path/to/repo   # a patch file applied to HEAD, in a temporary clone
rust-semantic-review patch series/*.patch                  # a series of patches, to review one by one
```

To try it without installing, `cargo run --release -- <args>` in the clone builds and runs it in one step.

| Option | |
|---|---|
| `-o FILE` | Output page (default `rust-semantic-review.html`). |
| `--open`, `--no-open` | Open the page in the browser, or don't (default: open when run in a terminal, not in CI or over SSH). |
| `--json FILE` | Also write the analysis as JSON. |
| `--syntax-only` | Skip rust-analyzer. |
| `--trust-project-code` | Run build scripts and proc macros. Only in a sandbox. |
| `--target-dir DIR` | With trust: keep the build between runs. |
| `--advisory-db DIR` | A clone of the RustSec advisory database, to flag `Cargo.lock` packages with advisories (default: `cargo audit`'s copy, if any). |
| `--semver-checks` | Also run cargo-semver-checks (`cargo install cargo-semver-checks`). Only in a sandbox. |
| `--base REV` | `pr`: compare against this revision instead of the merge base. |
| `--since COMMIT` | `pr`: also write a page of what changed since an earlier commit of the PR. |
| `--tracked-only` | `local`: leave out untracked files. |
| `--apply FILE` | `local`: stage (or unstage) what a page chose (the page's command passes it; `-` for stdin). |

Installing with `--features wasm-opt` makes the page smaller, at the cost of about 5 more minutes of build time.

Crates that don't follow SemVer on purpose can mark their breaking changes as allowed:

```toml
[package.metadata.rust-semantic-review]
allow-breaking-changes = true
```

## Development

CI runs `cargo fmt`, clippy, the tests, and a headless browser smoke test of the demo page (`ci/smoke.mjs`); see [docs/how-it-works.md](docs/how-it-works.md#development) to run it locally.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
