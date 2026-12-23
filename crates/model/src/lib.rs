//! The analysis result that the command-line tool embeds in the review
//! page and the viewer reads back.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(
    Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Mod,
    Struct,
    Enum,
    Union,
    Trait,
    Fn,
    Method,
    TraitMethod,
    Const,
    Static,
    TypeAlias,
    Macro,
    Impl,
    AssocConst,
    AssocType,
    /// An enum variant (only used for items outside the analyzed crates).
    Variant,
}

impl Kind {
    pub fn is_type_like(self) -> bool {
        matches!(
            self,
            Kind::Struct | Kind::Enum | Kind::Union | Kind::Trait | Kind::TypeAlias
        )
    }

    pub fn is_callable(self) -> bool {
        matches!(self, Kind::Fn | Kind::Method | Kind::TraitMethod)
    }

    pub fn is_member(self) -> bool {
        matches!(
            self,
            Kind::Method | Kind::TraitMethod | Kind::AssocConst | Kind::AssocType
        )
    }

    /// The word rustdoc uses for this kind of item.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Mod => "mod",
            Kind::Struct => "struct",
            Kind::Enum => "enum",
            Kind::Union => "union",
            Kind::Trait => "trait",
            Kind::Fn => "fn",
            Kind::Method | Kind::TraitMethod => "method",
            Kind::Const | Kind::AssocConst => "const",
            Kind::Static => "static",
            Kind::TypeAlias | Kind::AssocType => "type",
            Kind::Macro => "macro",
            Kind::Impl => "impl",
            Kind::Variant => "variant",
        }
    }

    /// Stable lowercase name, used as a CSS class.
    pub fn css(self) -> &'static str {
        match self {
            Kind::Mod => "mod",
            Kind::Struct => "struct",
            Kind::Enum => "enum",
            Kind::Union => "union",
            Kind::Trait => "trait",
            Kind::Fn => "fn",
            Kind::Method => "method",
            Kind::TraitMethod => "trait_method",
            Kind::Const => "const",
            Kind::Static => "static",
            Kind::TypeAlias => "type_alias",
            Kind::Macro => "macro",
            Kind::Impl => "impl",
            Kind::AssocConst => "assoc_const",
            Kind::AssocType => "assoc_type",
            Kind::Variant => "variant",
        }
    }
}

/// What a name refers to.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ref {
    /// Item id if the name refers to an item of an analyzed crate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Fully qualified path.
    pub path: String,
    /// The field of the struct `id` that the name is, for a field access
    /// such as `self.tasks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
}

/// How many leading path segments two paths share, keeping at least the
/// last segment of each: `a::b::C::x` and `a::b::D::x` share `a::b`, 2.
pub fn shared_segments(a: &str, b: &str) -> usize {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split("::").collect(), b.split("::").collect());
    let max = a.len().min(b.len()).saturating_sub(1);
    a.iter()
        .zip(&b)
        .take(max)
        .take_while(|(x, y)| x == y)
        .count()
}

/// Two paths without the leading segments they share (see
/// [`shared_segments`]).
pub fn without_shared_segments<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    // The shared segments are the same text in both.
    let skip = a
        .split("::")
        .take(shared_segments(a, b))
        .map(|s| s.len() + 2)
        .sum();
    (&a[skip..], &b[skip..])
}

/// How an item uses another one.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UseCtx {
    Signature,
    Field,
    Impl,
    Body,
}

impl UseCtx {
    pub fn plural(self) -> &'static str {
        match self {
            UseCtx::Signature => "signatures",
            UseCtx::Field => "fields",
            UseCtx::Impl => "impls",
            UseCtx::Body => "bodies",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Call {
    pub to: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub to: String,
    pub ctx: UseCtx,
}

/// Everything known about an item on one side (base or head) of a PR.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ItemInfo {
    pub id: String,
    pub kind: Kind,
    /// Paths under which code outside the crate can name the item: its
    /// definition path if that is public, plus `pub use` re-exports.
    /// Shortest first; empty if it isn't reachable from outside.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub public_paths: Vec<String>,
    pub name: String,
    /// Id of the module the item is defined in (for a module: its parent;
    /// for a crate root: itself).
    pub module: String,
    /// `None` means `pub`; otherwise the module the item is visible in.
    pub vis_scope: Option<String>,
    pub vis_label: String,
    /// The item whose visibility additionally restricts this one (the
    /// module for free items, the type for methods).
    pub vis_parent: Option<String>,
    /// Reachable from outside the crate.
    pub public: bool,
    pub sig: String,
    /// Signature with private fields hidden, if different from `sig`.
    pub sig_public: Option<String>,
    pub docs: String,
    pub sig_refs: BTreeMap<String, Ref>,
    pub body_refs: BTreeMap<String, Ref>,
    pub doc_refs: BTreeMap<String, Ref>,
    /// Owning type, trait or impl for associated items.
    pub parent: Option<String>,
    /// `impl` header for associated items, e.g. `impl Display for Parser`.
    pub impl_header: Option<String>,
    pub trait_ref: Option<Ref>,
    pub self_ty: Option<String>,
    pub children: Vec<String>,
    pub file: String,
    pub line: usize,
    pub calls: BTreeSet<Call>,
    pub uses: BTreeSet<Use>,
    /// Call sites in the body whose target could not be determined (e.g.
    /// method calls without rust-analyzer). They are not in `calls`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unresolved_calls: u32,
    /// What names in the item's source refer to, by position: `line:column`
    /// (line as in the source file, column 0-based in chars) of a path's
    /// first segment or of a called method's name. Links in the source view
    /// are placed only at these positions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_refs: BTreeMap<String, Ref>,
    /// Char offsets in `sig` where a resolved path starts: the only places
    /// where the signature links names (so a field or variant that happens
    /// to share a name with an item is never linked).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sig_links: Vec<u32>,
    /// Like `sig_links`, for `sig_public`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sig_public_links: Vec<u32>,
    /// For an item of another crate that this crate re-exports: the path
    /// of its definition, e.g. `serde_core::ser::Serialize`. Such an item
    /// stands for the re-export; its `sig` is the `pub use`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reexport_of: Option<String>,
    /// Code that exists only in tests of a library or binary: marked
    /// `#[test]` or `#[cfg(test)]`, or inside a test-only module, impl or
    /// trait. Never part of the public API.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test_only: bool,
    /// A test function: marked `#[test]`, or by an attribute macro that
    /// wraps it, such as `#[tokio::test]`. Set in integration tests too,
    /// where `test_only` is not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test: bool,
    /// For a struct: the fields whose accesses rust-analyzer looked up
    /// (those the PR adds or changes). The accesses are in the
    /// `source_refs` of the items that have them, with the field as
    /// `member`, so a field listed here that no item refers to is not
    /// accessed anywhere in the analyzed crates' source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub searched_fields: Vec<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Added,
    Removed,
    Changed,
    #[default]
    Unchanged,
}

impl Status {
    pub fn css(self) -> &'static str {
        match self {
            Status::Added => "added",
            Status::Removed => "removed",
            Status::Changed => "changed",
            Status::Unchanged => "unchanged",
        }
    }
}

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
pub struct Changes {
    pub signature: bool,
    pub body: bool,
    pub docs: bool,
    /// Only formatting, comments or import style differ.
    pub cosmetic: bool,
    /// Public paths the item gained or lost, e.g. through a `pub use`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
}

/// A piece of a signature diff. Rendering the spans in order gives the new
/// signature, with removed parts shown where they used to be. The text of
/// the spans other than `Removed` (and the removed side of an unwrap) is
/// exactly the new signature, so that the viewer can link names in it by
/// their offset; whitespace that only lays out removed text belongs to
/// its `Removed` span.
///
/// `g` groups the spans of one change (e.g. a replaced type's removed and
/// added text), so that the viewer can highlight them together.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum DiffSpan {
    Same {
        text: String,
    },
    Added {
        text: String,
        g: u32,
    },
    Removed {
        text: String,
        g: u32,
    },
    /// A type was wrapped in another one (`T` → `Result<T, E>`), or with
    /// `unwrap` the wrapper was removed. `before` and `after` are the
    /// wrapper's text around the inner type.
    Wrap {
        before: String,
        inner: Vec<DiffSpan>,
        after: String,
        unwrap: bool,
        g: u32,
    },
}

/// A text split into its leading whitespace, the rest up to its trailing
/// whitespace, and that trailing whitespace.
pub fn split_whitespace(text: &str) -> (&str, &str, &str) {
    let core = text.trim_start();
    let lead = &text[..text.len() - core.len()];
    let core_trimmed = core.trim_end();
    (lead, core_trimmed, &core[core_trimmed.len()..])
}

/// One line of a signature diff's summary, e.g. "parameter `env` added".
/// The text uses backticks for code.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DiffNote {
    pub text: String,
    /// For a note that a name refers to another item: both paths in full,
    /// if `text` leaves out the segments they share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<String>,
    /// Groups of the spans this note describes.
    pub groups: Vec<u32>,
    /// The field or variant the note is about, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// Its doc comment (Markdown): the new one, or for a removed member
    /// the old one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
    /// Whether the note is about a piece (parameter, field, variant…) that
    /// was added, removed, or replaced by another one in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<PieceChange>,
    /// For a replaced member: the member it replaced, and its doc comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_member: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_docs: Option<String>,
    /// For a note "subject: `old` → `new`": the subject and both texts
    /// (whitespace collapsed, not shortened), so that the viewer can show
    /// them as one diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<NoteReplace>,
}

/// See [`DiffNote::replaced`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NoteReplace {
    pub subject: String,
    pub old: String,
    pub new: String,
}

/// See [`DiffNote::change`]. A piece that was removed and another one
/// added in its place (same position, nothing else added or removed
/// there) is `Replaced`: whether it was renamed can't be told apart from
/// a new piece that took the old one's place.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PieceChange {
    Added,
    Removed,
    Replaced,
}

/// A signature diff aligned on syntax: parameters, generic parameters,
/// where-clauses, fields and variants are matched by name, and types are
/// compared as trees.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SigDiff {
    pub spans: Vec<DiffSpan>,
    pub notes: Vec<DiffNote>,
}

/// A change to a file's imports that changed items depend on: it imports
/// a name that an item starts to use, drops one that an item stops using,
/// or imports an item from where it moved to. Staging one of those items without it wouldn't compile.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportChange {
    /// The changed lines with a little context, starting with an `@` line
    /// ("old_line new_line").
    pub lines: Vec<SourceLine>,
    /// Its removed lines (in the base) and added lines (in the head).
    pub old: Vec<u32>,
    pub new: Vec<u32>,
    /// The items that depend on it, in reading order.
    pub items: Vec<String>,
}

/// What changed in the imports of a file, by the names they import.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportSummary {
    /// Names as written: `Foo`, `Foo as Bar` or `foo::*`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Names that are imported from another path now, and that path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repathed: Vec<(String, String)>,
    /// Names whose import has other attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<String>,
}

/// Changed lines outside every item that only make sense with items, on
/// a `stage` page: they are staged with any of those items rather than
/// shown as lines of their own (see [`HeldKind`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeldLines {
    pub kind: HeldKind,
    /// The module they are about: for [`HeldKind::ModuleDocs`] the
    /// file's module, for [`HeldKind::ModDecl`] the declared one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Its removed lines (in the base) and added lines (in the head).
    pub old: Vec<u32>,
    pub new: Vec<u32>,
    /// The items it is staged with.
    pub items: Vec<String>,
    /// Staged only once all of `items` are, instead of with any of them:
    /// code that those not staged yet still need where they are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

/// What [`HeldLines`] are.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeldKind {
    /// The header and closing brace of an inherent `impl` block (and the
    /// blank lines and comments in it), with the items in the block.
    #[default]
    ImplBlock,
    /// A file's module docs and inner attributes, with the module (if
    /// its docs changed), or with the items of a new or removed module.
    ModuleDocs,
    /// A `mod x;` declaration of a new or removed module, with its items.
    ModDecl,
    /// Blank lines that none of the others hold, with the changed item
    /// next to them.
    BlankLines,
    /// Private imports that go away because the items that used them moved
    /// to another file, or because their file is removed.
    Imports,
}

/// Unchanged lines of a file that its diff leaves out, before one of its
/// hunks: lines `line` and after, in the head version.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub line: u32,
    pub lines: Vec<String>,
}

/// One line of an item's source: ` `, `+` or `-` and the text.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SourceLine(pub char, pub String);

/// Lines of an item's base version (`old`, `old_len`) that its head
/// version has, reformatted, at `new`, `new_len`. Lines are counted in
/// each version's lines: `source` without the lines of the other side.
///
/// Rewrapped lines can also have a few tokens added or removed, as when
/// a call gets an argument and rustfmt then splits it over several lines.
/// Those tokens are in `added` and `removed`; without them the lines were
/// only reformatted.
///
/// Paths that were shortened or spelled out but still name the same item,
/// as `std::process::Command::new` that became `Command::new` with a new
/// `use std::process::Command`, are no change either: their tokens are in
/// `requalified_added` and `requalified_removed`. Lines with only those
/// can have the same number of lines in both versions.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Reformatted {
    pub old: u32,
    pub old_len: u32,
    pub new: u32,
    pub new_len: u32,
    /// Tokens of the head version that the base version doesn't have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<TokenSpan>,
    /// Tokens of the base version that the head version doesn't have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<RemovedTokens>,
    /// Like `added`, for path segments added to a path that still names
    /// the same item (e.g. `Command` that became `process::Command`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requalified_added: Vec<TokenSpan>,
    /// Like `removed`, for path segments removed from a path that still
    /// names the same item (e.g. the `std::process::` of
    /// `std::process::Command::new` that became `Command::new`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requalified_removed: Vec<RemovedTokens>,
}

impl Reformatted {
    /// Lines that were only reformatted: no tokens were added or removed,
    /// apart from path segments of paths that name the same item.
    pub fn only_reformatted(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// Whether the head version's line `line` has tokens that were added,
    /// or is where removed ones were: a changed line of the group.
    pub fn changes_new_line(&self, line: u32) -> bool {
        self.added.iter().any(|t| t.line == line) || self.removed.iter().any(|t| t.at.line == line)
    }

    /// Whether all of the head version's line `line` (`text`) was added.
    pub fn adds_line(&self, line: u32, text: &str) -> bool {
        covers(self.added.iter().filter(|t| t.line == line), text)
    }

    /// Whether all of the base version's line `line` (`text`) was removed.
    pub fn removes_line(&self, line: u32, text: &str) -> bool {
        covers(
            self.removed
                .iter()
                .map(|r| &r.old)
                .filter(|t| t.line == line),
            text,
        )
    }
}

/// Whether `spans` cover all of `text` but whitespace and commas.
fn covers<'a>(spans: impl Iterator<Item = &'a TokenSpan>, text: &str) -> bool {
    let mut cover = vec![false; text.chars().count()];
    for t in spans {
        let end = (t.end as usize).min(cover.len());
        cover[(t.start as usize).min(end)..end].fill(true);
    }
    let mut any = false;
    for (c, covered) in text.chars().zip(cover) {
        if !c.is_whitespace() && c != ',' {
            if !covered {
                return false;
            }
            any = true;
        }
    }
    any
}

/// Characters `start..end` of line `line` of one version of an item's
/// source (counted as in [`Reformatted`]).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenSpan {
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

/// Removed tokens of one line of the base version: where they were, and
/// where they would be in the head version, to show them struck out in
/// the head version's lines.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct RemovedTokens {
    pub old: TokenSpan,
    /// A position in the head version (`start` and `end` are equal).
    pub at: TokenSpan,
    /// The removed text, as it is shown there: on one line, with what
    /// separated it from the token before it.
    pub text: String,
}

/// A block of removed or added lines of an item's source that was moved.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MovedLines {
    /// `-` for removed lines (moved away), `+` for added ones (moved here).
    pub side: char,
    /// The block's first line and its number of lines, counted in that
    /// side's version of the source: `source` without the lines of the
    /// other side.
    pub start: u32,
    pub len: u32,
    /// The item the lines were moved to (for removed lines) or from (for
    /// added ones). It can be this item itself.
    pub other: String,
    /// The block's first line there, as a line number in that version's
    /// file.
    pub other_line: u32,
    /// The lines are a new type alias for a type that `other`'s signature
    /// spelled out before and now names through the alias: they were
    /// extracted from there rather than moved as they are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extracted: bool,
}

/// A name on a line with the same text in both versions that refers to
/// something else in the PR's version: another item, or (`None` on one side)
/// nothing that could be resolved.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Retarget {
    /// The line, counted in each side's version of `source` (as in
    /// [`MovedLines::start`]).
    pub old_line: u32,
    pub line: u32,
    /// The name's column (0-based, in chars) and its text, e.g. `helper`
    /// or `super::helper`.
    pub col: u32,
    pub name: String,
    pub old: Option<Ref>,
    pub new: Option<Ref>,
}

/// An item as compared between base and head.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// Head data, or base data for removed items.
    #[serde(flatten)]
    pub info: ItemInfo,
    pub status: Status,
    pub changes: Changes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_sig: Option<String>,
    /// Base version of `sig_public`, when `old_sig` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_sig_public: Option<String>,
    /// Structured diff of `old_sig` and `sig`, if both could be parsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_diff: Option<SigDiff>,
    /// Like `sig_diff`, for the public forms (private fields hidden), when
    /// they differ from the full ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_diff_public: Option<SigDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_docs: Option<String>,
    /// The first line of the base version, for side-by-side diffs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<usize>,
    /// The base version's file, when it differs (a moved item).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_file: Option<String>,
    pub source: Vec<SourceLine>,
    /// Like `info.source_refs`, for the base version's lines (by their
    /// line in the base file), when the source changed. For a removed
    /// item, `info` is the base version and has them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub old_source_refs: BTreeMap<String, Ref>,
    /// Lines of `source` that were only reformatted (rewrapped, as rustfmt
    /// does): the same tokens apart from trailing commas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reformatted: Vec<Reformatted>,
    /// Blocks of `source`'s removed or added lines that were moved: they
    /// appear, the same apart from whitespace, among the added or removed
    /// lines of another item (e.g. an extracted helper) or elsewhere in
    /// this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_lines: Vec<MovedLines>,
    /// Names that refer to something else than before on lines whose text
    /// did not change, e.g. a call that now resolves to a new function of
    /// the same name. `source` shows these lines as removed and added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retargeted: Vec<Retarget>,
    /// How the item's public API changed, if it is public on either side
    /// and its API changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ApiChange>,
    /// The `unsafe` code the item adds, changes or removes (see
    /// [`UnsafeChange`]). Empty if its `unsafe` code, if any, is unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsafe_code: Vec<UnsafeChange>,
}

/// A piece of `unsafe` code that a PR adds, changes or removes: an
/// `unsafe` block, function, impl, trait or `extern` block, or an
/// attribute that is unsafe to use (`#[unsafe(no_mangle)]`, `#[no_mangle]`,
/// `#[export_name]`, `#[link_section]`). Code inside a macro's arguments or
/// a `macro_rules!` body counts too, as far as its tokens show it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct UnsafeChange {
    pub kind: UnsafeKind,
    /// `Added`, `Changed` or `Removed`.
    pub status: Status,
    /// What it is, as code: `unsafe fn read`, `unsafe impl Send for Buf`,
    /// `#[no_mangle]`; for a block, `unsafe { … }`.
    pub what: String,
    /// Its first and last line in the head's file (not for a removed one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
    /// Its first and last line in the base's file (not for an added one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_lines: Option<(u32, u32)>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UnsafeKind {
    Block,
    Fn,
    Impl,
    Trait,
    Extern,
    Attr,
}

impl UnsafeKind {
    /// What the kind is called in a sentence: "`unsafe` block".
    pub fn label(self) -> &'static str {
        match self {
            UnsafeKind::Block => "unsafe block",
            UnsafeKind::Fn => "unsafe fn",
            UnsafeKind::Impl => "unsafe impl",
            UnsafeKind::Trait => "unsafe trait",
            UnsafeKind::Extern => "extern block",
            UnsafeKind::Attr => "unsafe attribute",
        }
    }
}

/// Whether a public API change is breaking, by Cargo's SemVer rules.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ApiChange {
    pub level: ApiLevel,
    /// Why, one entry per change, e.g. "variant `B` added: exhaustive
    /// `match`es outside the crate break". Code in backticks.
    pub reasons: Vec<String>,
    /// cargo-semver-checks lints that found what `reasons` already say,
    /// by id: they confirm the label without adding a reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed_by: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ApiLevel {
    /// Needs a major version bump.
    Breaking,
    /// What the definitions show isn't enough to tell.
    Unknown,
    /// Needs at most a minor version bump.
    Compatible,
}

impl ApiLevel {
    pub fn label(self) -> &'static str {
        match self {
            ApiLevel::Breaking => "breaking",
            ApiLevel::Unknown => "check by hand",
            ApiLevel::Compatible => "non-breaking",
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            ApiLevel::Breaking => "breaking",
            ApiLevel::Unknown => "unknown",
            ApiLevel::Compatible => "compatible",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Meta {
    pub title: String,
    pub base: String,
    pub head: String,
    pub url: Option<String>,
    /// How calls were resolved, e.g. "rust-analyzer" or "syntax only".
    pub resolution: String,
    /// The pull request, when one was analyzed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrMeta>,
    /// Without a pull request: which project was compared, as a hash of
    /// the repository's canonical path (`git`) or of both directories'
    /// (`dirs`). The viewer keeps review marks per project with it. Only a
    /// hash, so that the page doesn't contain the paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The commits between base and head, oldest first, with what each
    /// one touched. Empty without a git history (`dirs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<Commit>,
    /// The library crates' versions in `Cargo.toml`, by crate name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub versions: BTreeMap<String, CrateVersion>,
    /// The packages whose `version` the PR changes, of every kind
    /// (libraries and binaries), in manifest order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub version_changes: Vec<VersionChange>,
    /// cargo-semver-checks lints whose setting in a `Cargo.toml` the PR
    /// relaxes, so that the check lets breaking changes through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semver_lint_changes: Vec<SemverLintChange>,
    /// Each crate's Cargo target, by crate id (`core`, `bin:tool`,
    /// `example:demo`): which package and manifest it comes from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, CrateTarget>,
    /// The GitHub Actions run that built the page
    /// (`https://github.com/OWNER/REPO/actions/runs/N`), whose artifact
    /// holds it. The page's permalinks point at that artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_url: Option<String>,
    /// For `local`: the page compares the git index with the working tree,
    /// and its verdicts choose what to stage instead of a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageMeta>,
    /// The RustSec advisory database that the `Cargo.lock` packages were
    /// checked against, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisory_db: Option<AdvisoryDb>,
    /// For a series of patches (`patch` with several files): which of its
    /// comparisons this is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<Series>,
}

/// A page of a series of patches holds several comparisons: the whole
/// series, and each patch with the tree that the patches before it left.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Series {
    /// The patch that this comparison shows, as an index in `patches`;
    /// `None` for the whole series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<usize>,
    /// All of its patches, in the order they were applied.
    pub patches: Vec<Patch>,
}

/// One patch file of a [`Series`].
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Patch {
    /// The file's name.
    pub file: String,
    /// The subject of its commit; the file's name if it has none or holds
    /// several commits.
    pub title: String,
    /// The rest of the commit's message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
}

/// A copy of the RustSec advisory database.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct AdvisoryDb {
    /// When its last commit was made (`YYYY-MM-DD`), if it is a git
    /// clone: advisories published since then are missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

/// What a `stage` page was made from, so that applying its choices can
/// refuse when the index or a file changed since.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct StageMeta {
    /// The page shows the staged changes (from `HEAD` to the index), and
    /// its verdicts choose what to unstage. Otherwise it shows the
    /// unstaged ones (from the index to the working tree), and they choose
    /// what to stage.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub staged: bool,
    /// The analyzed subdirectory of the repository, e.g. `crates/foo/`;
    /// empty for the whole repository. File paths are relative to it.
    pub prefix: String,
    /// The git blob ids of each changed file, on the page's base side and
    /// head side (empty for a side without the file).
    pub files: BTreeMap<String, StageBlobs>,
    /// The file name of the other page (the staged changes' for the
    /// unstaged ones, and the other way round), written next to this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

/// A file's git blob ids on both sides of a `stage` page: the index and
/// the working tree, or for staged changes `HEAD` and the index.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct StageBlobs {
    pub base: String,
    pub head: String,
}

/// What to stage (or unstage), as a `stage` page's command passes it to
/// `local --apply`.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct StageRequest {
    /// [`Meta::project`] of the page, to refuse another repository.
    pub project: String,
    pub prefix: String,
    /// Unstage these changes of the staged ones (see [`StageMeta::staged`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unstage: bool,
    pub files: Vec<StageFile>,
}

/// One file of a [`StageRequest`]. Line numbers are 1-based, on the
/// page's base side (`old`) and head side (`new`).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct StageFile {
    /// Relative to the request's `prefix`.
    pub path: String,
    /// The blob ids the page showed (see [`StageBlobs`]).
    pub base: String,
    pub head: String,
    /// Stage the file as it is in the working tree (also its removal), or
    /// unstage it whole, back to `HEAD`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// Otherwise: the removed and added lines to stage (or unstage).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new: Vec<u32>,
    /// For each of `new`: the line of the base side that it comes after
    /// where the page shows it (0: before the first). `None` (or a missing
    /// entry) leaves it to a line diff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<Option<u32>>,
    /// For each of `old`: the line of the head side that it comes after,
    /// for unstaging, which puts removed lines back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after_old: Vec<Option<u32>>,
}

/// The Cargo target that a crate is built from.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct CrateTarget {
    /// The package's name, as in its manifest, e.g. `dora-daemon`.
    pub package: String,
    /// `lib`, `bin`, `example`, `test`, `bench` or `build` (the build
    /// script).
    pub kind: String,
    /// The target's name as in the manifest (dashes kept), e.g.
    /// `node-lifecycle-e2e`.
    pub name: String,
    /// The package's manifest, relative to the analyzed directory, e.g.
    /// `binaries/daemon/Cargo.toml`.
    pub manifest: String,
}

/// A library crate's version on both sides.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct CrateVersion {
    /// `None`: the crate is new, or its version can't be read.
    pub base: Option<String>,
    pub head: Option<String>,
    /// Whether the head's manifest allows publishing it.
    pub publish: bool,
    /// The base's manifest allows breaking changes without a major version
    /// bump (`allow-breaking-changes` under
    /// `[package.metadata.rust-semantic-review]`). Taken from the base, so that
    /// a PR can't silence the warning about its own breaking change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_breaking: bool,
    /// The same setting in the head's manifest, to note when a PR changes
    /// it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_breaking_head: bool,
}

/// A cargo-semver-checks lint that a manifest relaxes in the head: under
/// `[package.metadata.cargo-semver-checks.lints]` or
/// `[workspace.metadata.cargo-semver-checks.lints]`, its level is lower
/// than in the base (`deny`, then `warn`, then `allow`; an unset lint has
/// its default), or its `required-update` is now `minor`. Only lints that
/// require a major update in the base count.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct SemverLintChange {
    /// The manifest, relative to the analyzed directory, e.g.
    /// `crates/core/Cargo.toml`.
    pub manifest: String,
    /// `package` or `workspace`.
    pub table: String,
    pub lint: String,
    /// The setting in the base, as written in TOML, if it had one.
    pub base: Option<String>,
    /// The setting in the head, as written in TOML.
    pub head: String,
}

/// A package whose `version` differs between the base and the head. On
/// some projects, a new version of a package triggers its release.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionChange {
    /// The package's name in the head, as in its manifest.
    pub package: String,
    /// The package's manifest in the head, relative to the analyzed
    /// directory, e.g. `crates/core/Cargo.toml`.
    pub manifest: String,
    pub base: String,
    pub head: String,
    /// Whether the head's manifest allows publishing it.
    pub publish: bool,
    /// The head takes the version from the workspace
    /// (`version.workspace = true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace: bool,
}

/// A commit of the compared range, and the changes of the page it made.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    /// The first line of its message.
    pub title: String,
    pub author: String,
    /// ISO 8601.
    pub date: String,
    /// More than one parent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge: bool,
    /// Changed items with a line that this commit added and that is still
    /// in the PR's version, or a line of the base that this commit
    /// removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    /// Changed files the commit modified (relative to the analyzed
    /// directory), whether or not their change survives.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// FNV-1a: the same value on every platform and with every Rust version
/// (unlike `std`'s hasher), for keys that are stored and compared later.
pub fn stable_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A GitHub pull request and the revisions compared.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct PrMeta {
    /// `owner/repo`
    pub repo: String,
    pub number: u64,
    /// From the GitHub CLI, if it was available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The PR's description (Markdown), from the GitHub CLI; `None` if it
    /// is empty or `gh` wasn't available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The branch the PR targets, e.g. `main`.
    pub base_ref: String,
    /// The compared base commit (abbreviated): the merge base of the PR
    /// with `base_ref`, unless another base was given.
    pub base_rev: String,
    /// The compared base commit in full, for links to its lines. Empty for
    /// pages from before it was recorded.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// The PR's branch, e.g. `fix-parser`, if known (only the GitHub CLI
    /// knows it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_ref: Option<String>,
    /// The owner of the PR's branch when it comes from a fork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_owner: Option<String>,
    /// The compared head commit (abbreviated).
    pub head_rev: String,
    /// The compared head commit in full, for a review posted to GitHub.
    /// Empty for pages from before it was recorded.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_commit: String,
    /// The base was given with `--base` instead of being the merge base,
    /// so the page's diff may not be the one GitHub shows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_base: bool,
    /// The page shows only what changed since this earlier commit of the
    /// PR (in full), e.g. the one an earlier review page showed, leaving
    /// out what the base branch changed in between. `base_rev` is then
    /// that commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// On a page of the changes since an earlier commit: the files where
    /// the base branch's changes in between conflicted with the PR's, after
    /// a rebase. The base branch's side of each conflicting hunk was taken,
    /// so their diff includes how the PR resolved the conflict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicted: Vec<String>,
    /// The PR's review threads on GitHub when the page was built, open and
    /// resolved, in the order GitHub lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ReviewThread>,
    /// Review marks that reviewers saved in their reviews of the PR (see
    /// [`REVIEW_MARKS_HEADER`]): the latest of each reviewer, so that a page
    /// built after new commits can offer them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_marks: Vec<SavedMarks>,
}

/// Review marks saved in a review of the PR.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedMarks {
    /// Who posted the review.
    pub login: String,
    /// When, as GitHub gives it (ISO 8601).
    pub at: String,
    pub url: String,
    /// The marks: the lines after [`REVIEW_MARKS_HEADER`].
    pub data: String,
}

/// The first line of the review marks that the viewer adds to a review it
/// posts, in a code block in a collapsed `<details>` at the end of the
/// review's text. One line per mark follows (see the viewer's `carry`).
pub const REVIEW_MARKS_HEADER: &str = "rust-semantic-review review marks v1";
/// [`REVIEW_MARKS_HEADER`] in reviews posted before the rename.
const OLD_REVIEW_MARKS_HEADER: &str = "rust-pr-explorer review marks v1";

/// The lines of review marks in a review's text: those after
/// [`REVIEW_MARKS_HEADER`], up to the end of its code block.
pub fn review_marks_in(text: &str) -> Option<String> {
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    lines.find(|l| [REVIEW_MARKS_HEADER, OLD_REVIEW_MARKS_HEADER].contains(&l.trim()))?;
    let marks: Vec<&str> = lines
        .take_while(|l| !l.trim_start().starts_with("```"))
        .filter(|l| !l.trim().is_empty())
        .collect();
    (!marks.is_empty()).then(|| marks.join("\n"))
}

/// What starts review marks copied to paste on another page, followed by
/// the marks as base64 JSON (with the reviewed versions and comments,
/// which a review leaves out).
pub const MARKS_MARKER: &str = "rust-semantic-review-marks v1 ";
/// [`MARKS_MARKER`] in texts copied before the rename.
const OLD_MARKS_MARKER: &str = "rust-pr-explorer-marks v1 ";

/// The base64 after [`MARKS_MARKER`] in a text, with any line breaks taken
/// out.
pub fn marks_in(text: &str) -> Option<String> {
    let start = [MARKS_MARKER, OLD_MARKS_MARKER]
        .iter()
        .find_map(|m| Some(text.find(m)? + m.len()))?;
    let data: String = text[start..]
        .chars()
        .filter(|c| !c.is_whitespace())
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        .collect();
    (!data.is_empty()).then_some(data)
}

/// A review thread of a pull request: comments on a line of a file.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewThread {
    /// The file, relative to the repository root.
    pub path: String,
    /// The line it is on in the PR's current diff: in the PR's version of
    /// the file, or in the base's with `left`. `None` when the thread is
    /// outdated (its line is gone) or on the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// The first line, for a comment on several lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<usize>,
    /// The line in the diff the thread was started on, for an outdated one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_line: Option<usize>,
    /// On the base's version of the line (GitHub's `LEFT` side).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    /// The first comment on GitHub.
    #[serde(default)]
    pub url: String,
    pub comments: Vec<ThreadComment>,
}

/// One comment of a review thread.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadComment {
    /// GitHub login; empty for a deleted account.
    pub author: String,
    /// Markdown.
    pub body: String,
    /// ISO 8601, e.g. `2026-11-23T15:33:01Z`.
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Output {
    pub meta: Meta,
    /// Crate root ids, the main crate first.
    pub crates: Vec<String>,
    pub items: BTreeMap<String, Item>,
    /// Every file the PR changes, including those the Rust analysis
    /// doesn't cover.
    #[serde(default)]
    pub files: Vec<ChangedFile>,
    /// Items outside the analyzed crates (the standard library and
    /// dependencies) that the analyzed code names, by the path it uses.
    #[serde(default)]
    pub externals: BTreeMap<String, External>,
    pub warnings: Vec<String>,
    /// What cargo-semver-checks found, if it was run (`--semver-checks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semver_checks: Option<SemverChecks>,
}

/// One patch's comparison in the page of a [`Series`], without what it has
/// in common with the whole series' one: most items of a large workspace
/// are the same in every comparison, and repeating them would make the
/// page several times as large.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct OutputDelta {
    /// The comparison, with only those items and externals that the whole
    /// series' one doesn't have or has differently.
    pub output: Output,
    /// The items that only the whole series' comparison has.
    pub without_items: Vec<String>,
    pub without_externals: Vec<String>,
}

impl OutputDelta {
    /// Leaves out what `output` has in common with `whole`.
    pub fn new(whole: &Output, mut output: Output) -> Self {
        fn split<T: PartialEq>(
            whole: &BTreeMap<String, T>,
            own: &mut BTreeMap<String, T>,
        ) -> Vec<String> {
            let without = whole
                .keys()
                .filter(|id| !own.contains_key(*id))
                .cloned()
                .collect();
            own.retain(|id, it| whole.get(id) != Some(it));
            without
        }
        let without_items = split(&whole.items, &mut output.items);
        let without_externals = split(&whole.externals, &mut output.externals);
        OutputDelta {
            output,
            without_items,
            without_externals,
        }
    }

    /// The patch's whole comparison again, from the one it was made with.
    pub fn apply(self, whole: Output) -> Output {
        fn join<T>(
            mut whole: BTreeMap<String, T>,
            own: BTreeMap<String, T>,
            without: &[String],
        ) -> BTreeMap<String, T> {
            for id in without {
                whole.remove(id);
            }
            whole.extend(own);
            whole
        }
        Output {
            items: join(whole.items, self.output.items, &self.without_items),
            externals: join(
                whole.externals,
                self.output.externals,
                &self.without_externals,
            ),
            ..self.output
        }
    }
}

/// A run of cargo-semver-checks on the two versions. Its findings are
/// folded into the items' SemVer labels; `findings` keeps all of them,
/// with the item each one was matched to.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct SemverChecks {
    /// Its version, e.g. `0.51.0`.
    pub version: String,
    /// Why it couldn't check the crates (e.g. the code doesn't build).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Which features it built with: "most features" (its default) or,
    /// if the crates don't build that way, "default features".
    #[serde(default)]
    pub features: String,
    /// Lints run, and how long the run took (both sides' rustdoc builds
    /// included).
    pub checks: u32,
    pub seconds: f32,
    pub findings: Vec<SemverFinding>,
}

/// One result of one cargo-semver-checks lint.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SemverFinding {
    /// The lint's id, e.g. `enum_variant_added`.
    pub lint: String,
    /// The lint's name, e.g. "enum variant added on exhaustive enum".
    pub title: String,
    /// Major lints are breaking, minor ones non-breaking.
    pub level: ApiLevel,
    /// What it found, without the file location, e.g. "variant
    /// Error:DivisionByZero".
    pub message: String,
    /// The Cargo reference section the lint is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The item it was matched to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Where it points, relative to the checkout, e.g. `src/lib.rs:21`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// An item outside the analyzed crates, as rust-analyzer describes it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct External {
    pub kind: Kind,
    /// Where it is defined, e.g. `core::result` for `std::result::Result`.
    pub module: String,
    pub name: String,
    /// Its declaration as rust-analyzer shows it (rustdoc style).
    pub sig: String,
    /// Doc comment (Markdown); intra-doc links point to the web.
    pub docs: String,
    /// Its documentation on docs.rs or doc.rust-lang.org.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// For an item of the checkout outside the analyzed directory (another
    /// crate of the repository): its file, relative to the repository's
    /// top, and line, e.g. `crates/util/src/lib.rs:12`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// A file the PR adds, removes or changes.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangedFile {
    /// Path relative to the repository root.
    pub path: String,
    pub status: Status,
    /// `rust`, `python`, `markdown`, `toml`, `yaml`, `css`, `binary`,
    /// `symlink` or `text`.
    pub lang: String,
    /// Part of the Rust analysis (shown as items, not as a file).
    #[serde(default)]
    pub analyzed: bool,
    /// For an analyzed file: changed lines outside every item (unnamed
    /// macro invocations, `extern` blocks, test code, …), which the items
    /// don't show.
    #[serde(default)]
    pub outside_items: u32,
    /// Why the file counts as generated or vendored, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<String>,
    pub added: u32,
    pub removed: u32,
    /// The changed lines with 3 lines of context. `@` lines start a hunk
    /// and hold "old_line new_line". Empty for binary or very large files.
    /// For an analyzed file, only the changes outside every item (the
    /// items show the others).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<SourceLine>,
    /// For an analyzed file: the line numbers of all its added lines (in
    /// the PR's version) and removed lines (in the base), including those
    /// inside items, which `hunks` leaves out. A review comment on an item
    /// is posted to GitHub on one of them, since GitHub only takes
    /// comments on lines its diff shows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_lines: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_lines: Vec<u32>,
    /// For an analyzed file on a `stage` page: changed imports that
    /// changed items depend on. They are staged with those items, and
    /// `hunks` leaves them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<ImportChange>,
    /// For an analyzed file on a `stage` page: other changed lines that
    /// are staged with items (see [`HeldLines`]), which `hunks` leaves
    /// out too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldLines>,
    /// For an analyzed file on a `stage` page: what `hunks` changes, if it
    /// changes nothing but private imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_imports: Option<ImportSummary>,
    /// Unchanged lines between `hunks` that the page can show in place
    /// (see [`Gap`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
    /// The file was too large to diff line by line.
    #[serde(default)]
    pub too_large: bool,
    /// Structured changes of a `Cargo.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifest: Vec<ManifestChange>,
    /// The packages whose locked versions changed, for `Cargo.lock`,
    /// `uv.lock` and `poetry.lock`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lock: Vec<LockChange>,
    /// The file's changed parts, each shown as a box: functions and
    /// classes of a Python file, keys of a YAML file, and for an analyzed
    /// Rust file the code that belongs to no item (tests, macro calls,
    /// `extern` blocks).
    #[serde(default, skip_serializing_if = "Vec::is_empty", alias = "python")]
    pub parts: Vec<PartChange>,
    /// What changed in a CSS file, selector by selector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<StyleChange>,
    /// Both versions of a Markdown file, compared section by section in
    /// the viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    /// Hashes of the file's whole content in the base and in the head
    /// (see [`content_hash`]), empty for a side without the file. They
    /// identify a version of the file across pages that compare it with
    /// different revisions, for sharing review marks between them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub new_hash: String,
}

/// Hash of a file's content, as hex: FNV-1a like [`stable_hash`], over the
/// raw bytes.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// One entry of a `Cargo.toml` that changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestChange {
    /// e.g. `dependencies`, `dev-dependencies`,
    /// `target.'cfg(windows)'.dependencies`, `features`, `package`.
    pub section: String,
    pub name: String,
    /// The entry as written before and after, `None` if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
    /// For an entry that is a table on both sides, such as
    /// `{ path = "core", version = "1.0" }`: the keys whose values
    /// changed, in key order, with the keys of nested tables dotted
    /// (`docs.rs.features`). For an array on both sides, such as
    /// `[workspace] members`: one key, empty, with the array's
    /// [`ManifestKeyChange::items`]. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<ManifestKeyChange>,
    /// For a dependency whose `default-features` was turned off or on:
    /// what that does to the features it builds with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<DefaultFeatures>,
}

/// The default features of a dependency that a change of its
/// `default-features` turns off or on.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefaultFeatures {
    /// Whether they were turned off (`default-features = false`), else on.
    pub off: bool,
    /// The dependency as found: `serde 1.0.219`, or its path.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub found: String,
    /// The default features, with the features they enable in turn, that
    /// the entry doesn't list itself: those it builds without now (or
    /// with, if turned on). `None` if the dependency's manifest wasn't
    /// found, in the analyzed tree or in Cargo's cache of downloaded
    /// crates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
}

/// One key of a table entry in a `Cargo.toml` whose value changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestKeyChange {
    pub key: String,
    /// The value as written before and after, `None` if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
    /// For an array on both sides: its items in order, the unchanged
    /// ones only counted, so that an item added to a long list stands
    /// out. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ArrayItem>,
    /// For an array whose order Cargo ignores, such as `members` or a
    /// list of features: what its items are called ("members"), so that
    /// the unchanged ones are counted as one run at the end. Empty for
    /// an array in order.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unordered: String,
}

/// A run of an array's items in [`ManifestKeyChange::items`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ArrayItem {
    /// This many items in both versions.
    Same(u32),
    /// An item as written, only before.
    Removed(String),
    /// An item as written, only after.
    Added(String),
}

/// A package of a lock file whose locked versions, source or checksum
/// changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockChange {
    pub name: String,
    /// The locked versions before and after: usually one, several when
    /// the package is locked in more than one version, none when absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new: Vec<String>,
    /// Where it comes from, when that changed (or for an added package),
    /// unless that is the default registry (crates.io, PyPI): a git
    /// repository, another registry, a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_source: Option<String>,
    /// A version that is locked on both sides, from the same source, has
    /// another checksum: the published package itself differs.
    #[serde(default)]
    pub checksum_changed: bool,
    /// For `Cargo.lock`: how the package is used, in the head (in the
    /// base for a removed package).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dep: Option<DepKind>,
    /// For `Cargo.lock`: the packages that depend on it, in the head (in
    /// the base for a removed package).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependents: Vec<String>,
    /// The package comes from crates.io (in the head, or in the base for a
    /// removed package), so diff.rs, docs.rs and crates.io have it.
    #[serde(default)]
    pub crates_io: bool,
    /// What its manifest says, from the package's sources that Cargo
    /// downloaded for the analysis. Absent when they aren't there (e.g.
    /// with `--syntax-only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<CrateInfo>,
    /// The RustSec advisories for its locked versions, from the database
    /// that [`Meta::advisory_db`] describes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisories: Vec<Advisory>,
}

/// A RustSec advisory for a locked package.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Advisory {
    /// E.g. `RUSTSEC-2026-0594`.
    pub id: String,
    pub title: String,
    /// For an informational advisory: `unmaintained`, `unsound` or
    /// `notice`. `None` for a vulnerability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub informational: Option<String>,
    /// It affects one of the base's locked versions.
    #[serde(default)]
    pub old: bool,
    /// It affects one of the head's locked versions.
    #[serde(default)]
    pub new: bool,
}

/// How a locked package is used.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DepKind {
    /// A package of the workspace, or a path dependency.
    Local,
    /// A dependency of a local package.
    Direct,
    /// Only a dependency of other dependencies.
    Transitive,
}

/// A crate's metadata, from the manifest of its newest locked version.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrateInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The `repository` URL of its manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The changelog file in the published package, e.g. `CHANGELOG.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    /// It has a build script, which runs at build time.
    #[serde(default)]
    pub build_script: bool,
    /// It is a procedural macro, which runs at build time.
    #[serde(default)]
    pub proc_macro: bool,
}

/// A selector of a stylesheet whose properties changed. Its properties
/// are those of every rule for it in the file (in the same context),
/// merged by the cascade: what applies to an element it matches, as far as
/// this file decides.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StyleChange {
    /// The selector, normalized (`.a > .b`). Several when they changed in
    /// the same way, as the selectors of one rule `h1, h2 { … }` do.
    /// Nested rules are resolved (`.a { &:hover { … } }` is `.a:hover`).
    /// For a statement (`@import …;`), the statement.
    pub selectors: Vec<String>,
    /// The at-rules around it, outermost first: `@media (width < 600px)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
    pub status: Status,
    /// A statement at-rule (`@import`, `@charset`, `@layer a, b;`), which
    /// has no properties.
    #[serde(default)]
    pub statement: bool,
    /// First line of each rule for the selector, in the head version (base
    /// for a removed one).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<usize>,
    /// Properties added, removed or changed, and those whose declarations
    /// changed while the value that applies didn't (with a `note`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<PropChange>,
    /// The selector's other properties, as they apply in the head version
    /// (`new` only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<PropChange>,
}

/// One property of a selector, before and after.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PropChange {
    /// `color`, `--accent`.
    pub name: String,
    /// The value that applies, `None` if the property isn't set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<PropValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<PropValue>,
    /// Why the declarations changed without effect, e.g. "Line 12 sets
    /// `red`, but line 20 overrides it: no effect."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A property's value (whitespace normalized, `!important` included) and
/// the line of the declaration it comes from.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PropValue {
    pub value: String,
    pub line: usize,
}

/// A part of a file that changed: a Python function or class, a YAML
/// key, or a piece of Rust code outside the analyzed items.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartChange {
    /// Qualified name: for Python as `__qualname__` (`Class.method`,
    /// `outer.<locals>.inner`) or `<module>` for top-level code, for YAML
    /// the key path (`jobs.test`), for Rust the path in the file
    /// (`tests::adds`).
    pub name: String,
    /// Python: `def`, `async def`, `class` or `module`. YAML: `key`. Rust:
    /// `test`, `bench`, `fn`, `struct`, `impl`, `macro call`, `extern`, ….
    pub kind: String,
    pub status: Status,
    /// The header (`def f(a, b) -> int`, `#[test] fn adds()`), decorators
    /// and attributes included.
    pub sig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_sig: Option<String>,
    #[serde(default)]
    pub doc_changed: bool,
    #[serde(default)]
    pub body_changed: bool,
    /// Only whitespace or comments differ.
    #[serde(default)]
    pub cosmetic: bool,
    /// First line in the head version (base for removed ones).
    pub line: usize,
    /// Diff of the definition's own lines (nested definitions are
    /// entries of their own).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<SourceLine>,
    /// For Rust code: the `unsafe` code it adds, changes or removes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsafe_code: Vec<UnsafeChange>,
}
