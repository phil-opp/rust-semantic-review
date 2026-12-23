//! End-to-end tests of the analysis on the demo fixture and small inline crates.

use crate::analyze::Analyzer;
use crate::merge;
use crate::source::Trust;
use model::{Kind, Meta, Output, Status};
use std::path::Path;

fn analyze_dirs(base: &Path, head: &Path) -> Output {
    let base_an = Analyzer::run(base, &crate::source::find_crates(base));
    let head_an = Analyzer::run(head, &crate::source::find_crates(head));
    merge::merge(
        base_an,
        head_an,
        Meta {
            title: String::new(),
            base: String::new(),
            head: String::new(),
            url: None,
            resolution: String::new(),
            pr: None,
            project: None,
            commits: Vec::new(),
            versions: Default::default(),
            version_changes: Vec::new(),
            semver_lint_changes: Vec::new(),
            targets: Default::default(),
            run_url: None,
            stage: None,
            advisory_db: None,
            series: None,
        },
    )
}

fn fixture(side: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/demo")
        .join(side)
}

fn demo() -> Output {
    // Syntax only; see `semantic_calls` for the rust-analyzer step.
    analyze_dirs(&fixture("base"), &fixture("head"))
}

/// Writes a one-crate tree with the given files into a temp dir.
fn write_crate(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"t\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    for (path, text) in files {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

#[test]
fn statuses_in_demo() {
    let out = demo();
    let status = |id: &str| out.items[id].status;
    assert_eq!(status("tinycalc::env::Env"), Status::Added);
    assert_eq!(status("tinycalc::eval::lookup"), Status::Added);
    assert_eq!(status("tinycalc::ast::Op::precedence"), Status::Unchanged);
    let evaluate = &out.items["tinycalc::eval::evaluate"];
    assert_eq!(evaluate.status, Status::Changed);
    assert!(evaluate.changes.signature && evaluate.changes.body && evaluate.changes.docs);
    let factor = &out.items["tinycalc::parser::Parser::parse_factor"];
    assert!(!factor.changes.signature && factor.changes.body);
}

#[test]
fn import_style_and_formatting_are_not_changes() {
    let out = demo();
    // `use crate::Error` → `crate::Error` in the signature, and reformatting.
    let new = &out.items["tinycalc::parser::Parser::new"];
    assert_eq!(new.status, Status::Unchanged);
    assert!(new.changes.cosmetic);
    let lex = &out.items["tinycalc::parser::lexer::lex_number"];
    assert_eq!(lex.status, Status::Unchanged);
    assert!(lex.changes.cosmetic);
}

#[test]
fn moved_items_are_detected() {
    let out = demo();
    let moved = &out.items["tinycalc::ast::format_number"];
    assert_eq!(moved.status, Status::Changed);
    assert_eq!(
        moved.changes.moved_from.as_deref(),
        Some("tinycalc::eval::format_number")
    );
    assert!(!out.items.contains_key("tinycalc::eval::format_number"));
}

#[test]
fn different_code_with_the_same_name_is_not_a_move() {
    let base = write_crate(&[("src/lib.rs", "mod a { pub fn f() -> u8 { 1 } }\nmod b {}\n")]);
    let head = write_crate(&[("src/lib.rs", "mod a {}\nmod b { pub fn f() -> u8 { 2 } }\n")]);
    let out = analyze_dirs(base.path(), head.path());
    assert_eq!(out.items["t::a::f"].status, Status::Removed);
    assert_eq!(out.items["t::b::f"].status, Status::Added);
}

#[test]
fn moved_and_edited_items_are_detected() {
    let f = |extra: &str| {
        format!(
            "pub fn total(xs: &[u32], scale: u32) -> u32 {{\n\
             let mut sum = 0;\n\
             for x in xs {{ sum += x * scale; }}\n\
             {extra}sum\n\
             }}\n"
        )
    };
    let base = write_crate(&[(
        "src/lib.rs",
        &format!(
            "mod a {{ {} pub struct S {{ pub x: u8, pub y: u8, pub z: u8 }} }}\nmod b {{}}\n",
            f("")
        ),
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        &format!(
            "mod a {{}}\nmod b {{ {} pub struct S {{ pub x: u8, pub y: u8, pub z: u8, pub w: u8 }} }}\n",
            f("if sum > 100 { return 100; }\n")
        ),
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let total = &out.items["t::b::total"];
    assert_eq!(total.status, Status::Changed);
    assert_eq!(total.changes.moved_from.as_deref(), Some("t::a::total"));
    assert!(total.changes.body && !total.changes.signature);
    let s = &out.items["t::b::S"];
    assert_eq!(s.changes.moved_from.as_deref(), Some("t::a::S"));
    assert!(s.changes.signature);
    assert!(!out.items.contains_key("t::a::total"));
    assert!(!out.items.contains_key("t::a::S"));
}

#[test]
fn moved_items_of_the_same_name_are_told_apart_by_their_code() {
    // Two modules with a `merge` and a `Track` each are split into others.
    let module = |op: &str| {
        format!(
            "pub struct Track {{ pub level: u32 }}
impl Track {{
    pub fn new() -> Self {{ Self {{ level: 0 }} }}
}}
pub fn merge(target: &mut [u32], chunk: &[u32]) {{
    for (t, c) in target.iter_mut().zip(chunk) {{
        if c {op} t {{ *t = *c; }}
    }}
}}
pub fn clamp(target: &mut [u32], most: u32) {{
    for t in target.iter_mut() {{ if *t > most {{ *t = most; }} }}
}}
"
        )
    };
    let (high, low) = (module(">"), module("<"));
    let low = low.replace("level: u32", "level: u32, pub floor: u32, pub at: [u8; 4]");
    let low = low.replace("level: 0", "level: 0, floor: 0, at: [0; 4]");
    let high = high.replace("level: u32", "level: u32, pub peak: u32, pub at: [u8; 4]");
    let high = high.replace("level: 0", "level: 0, peak: 0, at: [0; 4]");
    let base = write_crate(&[
        ("src/lib.rs", "pub mod high_track;\npub mod low_track;\n"),
        ("src/high_track.rs", &high),
        ("src/low_track.rs", &low),
    ]);
    let head = write_crate(&[
        ("src/lib.rs", "pub mod tracks;\n"),
        ("src/tracks.rs", "pub mod high;\npub mod low;\n"),
        ("src/tracks/high.rs", &high),
        ("src/tracks/low.rs", &low),
    ]);
    let out = analyze_dirs(base.path(), head.path());
    for name in ["high", "low"] {
        // `clamp` is the same in both modules: its neighbors tell which is
        // which.
        for item in ["merge", "Track", "Track::new", "clamp"] {
            let it = &out.items[&format!("t::tracks::{name}::{item}")];
            assert_eq!(
                it.changes.moved_from,
                Some(format!("t::{name}_track::{item}"))
            );
            assert!(!it.changes.body && !it.changes.signature);
            assert_eq!(it.retargeted, []);
            assert!(it.source.iter().all(|l| l.0 == ' '));
        }
    }
}

#[test]
fn modules_that_move_together_change_none_of_their_callers() {
    let folds = |edit: &str| {
        let module = |name: &str, op: &str| {
            format!(
                "pub mod {name} {{
    pub fn fold_into(target: &mut [f32], row: &[f32]) {{
        for (t, r) in target.iter_mut().zip(row) {{
            {op}{edit}
        }}
    }}
}}
"
            )
        };
        module("peak", "*t = t.max(*r);") + &module("total", "*t = *t + *r;")
    };
    let report = |from: &str| {
        format!(
            "pub mod day {{
    use crate::{from}peak::fold_into;
    pub fn report(target: &mut [f32], row: &[f32]) {{
        fold_into(target, row);
    }}
}}
pub mod week {{
    use crate::{from}total::fold_into;
    pub fn report(target: &mut [f32], row: &[f32]) {{
        fold_into(target, row);
    }}
}}
"
        )
    };
    let base = write_crate(&[("src/lib.rs", &(folds("") + &report("")))]);
    // Moved as they are, and with an edit.
    for edit in ["", " *t += 1.0;"] {
        let head = format!("pub mod folds {{\n{}}}\n{}", folds(edit), report("folds::"));
        let head = write_crate(&[("src/lib.rs", &head)]);
        let out = analyze_dirs(base.path(), head.path());
        for name in ["peak", "total"] {
            let it = &out.items[&format!("t::folds::{name}::fold_into")];
            assert_eq!(it.changes.moved_from, Some(format!("t::{name}::fold_into")));
            assert_eq!(it.changes.body, !edit.is_empty());
        }
        for name in ["day", "week"] {
            let it = &out.items[&format!("t::{name}::report")];
            assert_eq!(it.status, Status::Unchanged);
            assert_eq!(it.retargeted, []);
        }
    }
}

#[test]
fn a_copied_function_is_not_paired_with_one_of_its_copies() {
    let f = "pub fn total(xs: &[u32], scale: u32) -> u32 { xs.iter().map(|x| x * scale).sum() }";
    let base = write_crate(&[(
        "src/lib.rs",
        &format!("pub mod a {{ {f} }}\npub mod b {{}}\npub mod c {{}}\n"),
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        &format!("pub mod a {{}}\npub mod b {{ {f} }}\npub mod c {{ {f} }}\n"),
    )]);
    let out = analyze_dirs(base.path(), head.path());
    assert_eq!(out.items["t::a::total"].status, Status::Removed);
    assert_eq!(out.items["t::b::total"].status, Status::Added);
    assert_eq!(out.items["t::c::total"].status, Status::Added);
}

#[test]
fn rewritten_items_with_the_same_name_are_not_a_move() {
    let base = write_crate(&[(
        "src/lib.rs",
        "mod a { pub fn parse(s: &str) -> Option<u32> { s.trim().parse().ok() } }\nmod b {}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "mod a {}\nmod b { pub fn parse(s: &str) -> Option<u32> { \
         let mut n = 0; for c in s.chars() { n = n * 10 + c.to_digit(10)?; } Some(n) } }\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    assert_eq!(out.items["t::a::parse"].status, Status::Removed);
    assert_eq!(out.items["t::b::parse"].status, Status::Added);
}

#[test]
fn rewrapped_lines_are_found_in_the_demo() {
    let out = demo();
    // `Error` became `crate::Error` (the base imports it), and
    // `Ok(Parser { tokens: …, pos: 0 })` was rewrapped onto four lines.
    let new = &out.items["tinycalc::parser::Parser::new"];
    assert_eq!(
        new.reformatted,
        [
            model::Reformatted {
                old: 1,
                old_len: 1,
                new: 1,
                new_len: 1,
                added: Vec::new(),
                removed: Vec::new(),
                requalified_added: vec![model::TokenSpan {
                    line: 1,
                    start: 44,
                    end: 51,
                }],
                requalified_removed: Vec::new(),
            },
            model::Reformatted {
                old: 2,
                old_len: 1,
                new: 2,
                new_len: 4,
                added: Vec::new(),
                removed: Vec::new(),
                requalified_added: Vec::new(),
                requalified_removed: Vec::new(),
            },
        ]
    );
    // Items without a rewrap have none.
    assert!(out.items["tinycalc::calc"].reformatted.is_empty());
}

#[test]
fn extracted_code_is_marked_as_moved() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub fn run(xs: &[u32]) -> u32 {
    let mut total = 0;
    for x in xs {
        let scaled = x.saturating_mul(3);
        total += scaled.min(1000);
    }
    total
}
",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub fn run(xs: &[u32]) -> u32 {
    let mut total = 0;
    for x in xs {
        total += weight(*x);
    }
    total
}

fn weight(x: u32) -> u32 {
    let scaled = x.saturating_mul(3);
    scaled.min(1000)
}
",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let run = &out.items["t::run"];
    let weight = &out.items["t::weight"];
    assert_eq!(weight.status, Status::Added);
    // Only the line that is the same apart from indentation was moved.
    assert_eq!(
        run.moved_lines,
        [model::MovedLines {
            side: '-',
            start: 3,
            len: 1,
            other: "t::weight".into(),
            other_line: 10,
            extracted: false,
        }]
    );
    assert_eq!(
        weight.moved_lines,
        [model::MovedLines {
            side: '+',
            start: 1,
            len: 1,
            other: "t::run".into(),
            other_line: 4,
            extracted: false,
        }]
    );
}

#[test]
fn call_moved_to_the_caller_is_marked_as_moved() {
    // A short call moved from a function into its caller, where it now
    // names the function through its module and borrows its argument.
    let base = write_crate(&[
        (
            "src/lib.rs",
            "pub mod screen;
pub struct App;
pub fn run() {
    let mut app = App;
    screen::open(&mut app);
}
",
        ),
        (
            "src/screen.rs",
            "use crate::App;
/// Opens the screen.
pub fn open(app: &mut App) {
    load_theme(app);
    draw(app);
}
fn load_theme(_app: &App) {}
fn draw(_app: &App) {}
",
        ),
    ]);
    let head = write_crate(&[
        (
            "src/lib.rs",
            "pub mod screen;
pub struct App;
pub fn run() {
    let mut app = App;
    screen::load_theme(&app);
    screen::open(&mut app);
}
",
        ),
        (
            "src/screen.rs",
            "use crate::App;
/// Opens the screen.
pub fn open(app: &mut App) {
    draw(app);
}
pub fn load_theme(_app: &App) {}
fn draw(_app: &App) {}
",
        ),
    ]);
    let out = analyze_dirs(base.path(), head.path());
    let open = &out.items["t::screen::open"];
    let run = &out.items["t::run"];
    assert_eq!(
        open.moved_lines,
        [model::MovedLines {
            side: '-',
            start: 2,
            len: 1,
            other: "t::run".into(),
            other_line: 5,
            extracted: false,
        }]
    );
    assert_eq!(
        run.moved_lines,
        [model::MovedLines {
            side: '+',
            start: 2,
            len: 1,
            other: "t::screen::open".into(),
            other_line: 4,
            extracted: false,
        }]
    );
}

#[test]
fn short_lines_without_a_unique_call_are_not_moved() {
    // `draw(app)` is removed twice and added once: which one moved is
    // unclear. `x + 1` calls nothing.
    let base = write_crate(&[(
        "src/lib.rs",
        "pub fn a(x: u32) -> u32 {
    draw(x);
    x + 1
}
pub fn b(x: u32) {
    draw(x);
}
pub fn c(x: u32) -> u32 {
    x
}
fn draw(_x: u32) {}
",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub fn a(x: u32) -> u32 {
    x
}
pub fn b(_x: u32) {}
pub fn c(x: u32) -> u32 {
    draw(x);
    x + 1
}
fn draw(_x: u32) {}
",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    assert!(out.items.values().all(|it| it.moved_lines.is_empty()));
}

#[test]
fn replaced_or_requalified_lines_are_not_moved() {
    // `draw(x)` in `a` was replaced by another call, and the `draw(x)` that
    // `b` adds is a new one. The line in `c` only names `Command` through
    // an import now.
    let base = write_crate(&[(
        "src/lib.rs",
        "pub fn a(x: u32) {
    draw(x);
}
pub fn b(x: u32) -> u32 {
    x
}
pub fn c() -> bool {
    std::process::Command::new(\"cargo\").status().is_ok()
}
fn draw(_x: u32) {}
fn paint(_x: u32) {}
",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::process::Command;
pub fn a(x: u32) {
    paint(x);
}
pub fn b(x: u32) -> u32 {
    draw(x);
    x
}
pub fn c() -> bool {
    Command::new(\"cargo\").status().is_ok()
}
fn draw(_x: u32) {}
fn paint(_x: u32) {}
",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let moved: Vec<_> = out
        .items
        .values()
        .filter(|it| !it.moved_lines.is_empty())
        .map(|it| (&it.info.id, &it.moved_lines))
        .collect();
    assert!(moved.is_empty(), "{moved:?}");
}

#[test]
fn short_or_reindented_lines_are_not_moved() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub fn a(x: u32) -> u32 {
    let y = x + 1;
    y
}
pub fn b(v: Vec<u32>) -> usize {
    v.iter().filter(|n| **n > 10).count()
}
",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub fn a(x: u32) -> u32 {
    x * 2
}
pub fn b(v: Vec<u32>) -> usize {
    if v.is_empty() {
        return 0;
    }
    {
        v.iter().filter(|n| **n > 10).count()
    }
}
pub fn c(x: u32) -> u32 {
    let y = x + 1;
    y * y
}
",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    // `let y = x + 1;` has too few letters and digits, and the line in `b`
    // was only indented.
    assert!(out.items.values().all(|it| it.moved_lines.is_empty()));
}

#[test]
fn calls_and_uses() {
    let out = demo();
    let calc = &out.items["tinycalc::calc"].info;
    let callees: Vec<_> = calc.calls.iter().map(|c| c.to.as_str()).collect();
    assert_eq!(
        callees,
        ["tinycalc::eval::evaluate", "tinycalc::parser::parse"]
    );
    assert_eq!(calc.unresolved_calls, 0);
    // Without type information, method calls are not resolved (never
    // guessed), but counted.
    let lookup = &out.items["tinycalc::eval::lookup"].info;
    assert!(lookup.calls.is_empty());
    assert_eq!(lookup.unresolved_calls, 2); // env.get(..), name.to_string()
    let uses: Vec<_> = calc.uses.iter().map(|u| u.to.as_str()).collect();
    assert!(uses.contains(&"tinycalc::env::Env"));
}

/// Items named inside macro calls are uses, also when a format string
/// captures them (`{API}`), but not a call's named arguments.
#[test]
fn uses_inside_macro_calls() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "const API: &str = \"https://example.com\";\n\
         const STYLE: &str = \"\nbody { margin: 0; }\nmain { max-width: 40em; }\n\";\n\
         const LIMIT: usize = 3;\n\
         const t: &str = \"\";\n\
         pub struct Page;\n\
         impl Page { pub const N: u8 = 1; }\n\
         pub const TABLE: [u32; 6] = [100000, 200000, 300000, 400000, 500000, 600000];\n\
         fn helper() -> u8 { 1 }\n\
         pub fn url(path: &str) -> String { format!(\"{API}{path}\") }\n\
         pub fn page(title: &str) -> String {\n\
             format!(\"<style>{STYLE}</style>{t:>w$}\", t = title, w = 2)\n\
         }\n\
         pub fn pages() -> Vec<Page> { vec![Page; LIMIT] }\n\
         pub fn show() -> String { format!(\"{}\", helper()) }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let uses = |id: &str| -> Vec<String> {
        out.items[id]
            .info
            .uses
            .iter()
            .map(|u| u.to.clone())
            .collect()
    };
    assert_eq!(uses("t::url"), ["t::API"]);
    // `t` is the named argument, not the constant.
    assert_eq!(uses("t::page"), ["t::STYLE"]);
    // `Page` is used in the signature and in the body.
    assert_eq!(uses("t::pages"), ["t::LIMIT", "t::Page", "t::Page"]);
    // A call inside a macro is left to type information: not a use.
    assert!(uses("t::show").is_empty());
    assert_eq!(out.items["t::show"].info.unresolved_calls, 1);
    // Long values are elided as a comment that no value can look like,
    // with the number of lines if there are several.
    assert_eq!(
        out.items["t::STYLE"].info.sig,
        "const STYLE: &str = /* 4 lines */;"
    );
    assert_eq!(
        out.items["t::TABLE"].info.sig,
        "pub const TABLE: [u32; 6] = /* … */;"
    );
    assert_eq!(
        out.items["t::Page::N"].info.sig,
        "pub const N: u8 = /* … */;"
    );
}

#[test]
fn shadowing_and_name_spaces() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub mod helper {}\n\
         pub fn helper() {}\n\
         pub struct T;\n\
         pub fn x() {}\n\
         pub fn f<T>(t: T) -> T { helper(); let x = 1; let _ = x; t }\n\
         pub fn g() { fn x() {} x(); }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let f = &out.items["t::f"].info;
    // `helper()` is the function, not the module of the same name.
    // Both are kept; the function, defined second, is tagged with its
    // kind.
    assert!(
        f.calls.iter().any(|c| c.to == "t::helper [fn]"),
        "{:?}",
        f.calls
    );
    assert!(out.items.contains_key("t::helper"));
    // `T` is the generic parameter, not the struct; `x` is the local.
    assert!(!f.sig_refs.contains_key("T"));
    assert!(!f.uses.iter().any(|u| u.to == "t::T"));
    assert!(!f.body_refs.contains_key("x"));
    // `x()` calls the function declared inside `g`, not `t::x`.
    let g = &out.items["t::g"].info;
    assert!(g.calls.is_empty());
}

/// A `use` inside a function body (common in tests: `use super::f;`) brings
/// the name into scope; it does not hide it like a local binding would.
#[test]
fn imports_inside_a_body_resolve() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub fn redact(s: &str) -> &str { s }\n\
         pub mod util { pub fn trim(s: &str) -> &str { s } pub fn pad() {} }\n\
         mod tests {\n\
             fn redact() {}\n\
             #[test]\n\
             fn t() {\n\
                 use super::redact;\n\
                 use crate::util::{trim as cut, *};\n\
                 let _ = redact(\"a\");\n\
                 let _ = cut(\"b\");\n\
                 pad();\n\
                 assert_eq!(redact(\"c\"), \"c\");\n\
             }\n\
         }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let t = &out.items["t::tests::t"].info;
    let callees: Vec<_> = t.calls.iter().map(|c| c.to.as_str()).collect();
    assert_eq!(callees, ["t::redact", "t::util::pad", "t::util::trim"]);
    // The call inside `assert_eq!` is a call site, left to rust-analyzer.
    assert_eq!(t.unresolved_calls, 1);
}

#[test]
fn a_local_does_not_hide_a_module_path() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub mod files { pub fn lines() {} }\n\
         pub fn f() { let files = 1; let _ = files; files::lines(); }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let f = &out.items["t::f"].info;
    assert!(
        f.calls.iter().any(|c| c.to == "t::files::lines"),
        "{:?}",
        f.calls
    );
    // The call site links to the function.
    assert!(
        f.source_refs
            .values()
            .any(|r| r.id.as_deref() == Some("t::files::lines"))
    );
}

#[test]
fn unknown_globs_hide_the_prelude() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "use somewhere::*;\npub fn f() -> Result<u8, u8> { Ok(1) }\npub fn g() -> Vec<u8> { Vec::new() }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    // `somewhere::*` might bring its own `Result`, so no claim is made.
    let f = &out.items["t::f"].info;
    assert!(!f.sig_refs.contains_key("Result"));
}

#[test]
fn glob_reexports_are_public() {
    let dir = write_crate(&[
        ("src/lib.rs", "mod inner;\npub use inner::*;\n"),
        ("src/inner.rs", "pub struct Thing;\nstruct Hidden;\n"),
    ]);
    let out = analyze_dirs(dir.path(), dir.path());
    assert!(out.items["t::inner::Thing"].info.public);
    assert!(!out.items["t::inner::Hidden"].info.public);
}

#[test]
fn public_paths_follow_reexports() {
    let dir = write_crate(&[
        (
            "src/lib.rs",
            "mod inner;\npub mod api;\npub use inner::*;\npub use inner::Thing as Alias;\n",
        ),
        ("src/inner.rs", "pub struct Thing;\nstruct Hidden;\n"),
        (
            "src/api.rs",
            "pub use crate::inner::Thing;\npub fn f() {}\n",
        ),
    ]);
    let out = analyze_dirs(dir.path(), dir.path());
    assert_eq!(
        out.items["t::inner::Thing"].info.public_paths,
        ["t::Alias", "t::Thing", "t::api::Thing"]
    );
    assert_eq!(out.items["t::api::f"].info.public_paths, ["t::api::f"]);
    assert!(out.items["t::inner::Hidden"].info.public_paths.is_empty());
    // The private definition path is not a public path.
    assert!(out.items["t::inner"].info.public_paths.is_empty());
}

#[test]
fn reexport_changes_are_changes() {
    let base = write_crate(&[
        ("src/lib.rs", "mod inner;\npub use inner::Old;\n"),
        ("src/inner.rs", "pub struct Old;\npub struct New;\n"),
    ]);
    let head = write_crate(&[
        ("src/lib.rs", "mod inner;\npub use inner::New;\n"),
        ("src/inner.rs", "pub struct Old;\npub struct New;\n"),
    ]);
    let out = analyze_dirs(base.path(), head.path());
    let new = &out.items["t::inner::New"];
    assert_eq!(new.status, Status::Changed);
    assert_eq!(new.changes.exports_added, ["t::New"]);
    assert!(new.info.public);
    let old = &out.items["t::inner::Old"];
    assert_eq!(old.status, Status::Changed);
    assert_eq!(old.changes.exports_removed, ["t::Old"]);
    assert!(!old.info.public);
}

#[test]
fn visibility_and_public_api() {
    let out = demo();
    let item = |id: &str| &out.items[id].info;
    let tokenize = item("tinycalc::parser::lexer::tokenize");
    assert_eq!(tokenize.vis_label, "pub(super)");
    assert_eq!(tokenize.vis_scope.as_deref(), Some("tinycalc::parser"));
    assert!(!tokenize.public);
    // Public through `pub use eval::evaluate` even though `eval` is private.
    assert!(item("tinycalc::eval::evaluate").public);
    assert!(!item("tinycalc::eval::apply").public);
    assert!(item("tinycalc::parser::Parser::parse_expr").public);
    assert!(!item("tinycalc::parser::Parser::next").public);
    let env = item("tinycalc::env::Env");
    assert!(env.sig.contains("vars: HashMap<String, f64>"));
    assert!(
        env.sig_public
            .as_deref()
            .unwrap()
            .contains("/* private fields */")
    );
}

#[test]
fn only_real_paths_are_linked() {
    let out = demo();
    // `Op(Op)`: the variant name is not a path; only the type is linked.
    let token = &out.items["tinycalc::parser::lexer::Token"].info;
    let sig: Vec<char> = token.sig.chars().collect();
    let linked: Vec<String> = token
        .sig_links
        .iter()
        .map(|&o| {
            sig[o as usize..]
                .iter()
                .take_while(|c| c.is_alphanumeric())
                .collect()
        })
        .collect();
    assert_eq!(linked, ["String", "Op"]);
    let variant = token.sig[..token.sig.find("Op(Op)").unwrap()]
        .chars()
        .count() as u32;
    assert!(!token.sig_links.contains(&variant));
    assert!(token.sig_links.contains(&(variant + 3)));
    // In the source, links are placed by position: `Parser` in `Parser {`
    // of `Parser::new`, but not the field name `pos`.
    let new = &out.items["tinycalc::parser::Parser::new"].info;
    assert!(
        new.source_refs
            .values()
            .any(|r| r.path == "tinycalc::parser::Parser")
    );
}

#[test]
fn removed_lines_keep_what_their_names_referred_to() {
    let out = demo();
    // `evaluate`'s old body called `apply` on base line 8, column 41.
    let evaluate = &out.items["tinycalc::eval::evaluate"];
    assert_eq!(
        evaluate
            .old_source_refs
            .get("8:41")
            .map(|r| r.path.as_str()),
        Some("tinycalc::eval::apply")
    );
    // Unchanged source needs no second set.
    assert!(
        out.items
            .values()
            .filter(|it| it.source.iter().all(|l| l.0 == ' '))
            .all(|it| it.old_source_refs.is_empty())
    );
}

#[test]
fn signatures_use_short_names_with_full_paths_on_hover() {
    let out = demo();
    let evaluate = &out.items["tinycalc::eval::evaluate"].info;
    assert_eq!(
        evaluate.sig,
        "pub fn evaluate(expr: &Expr, env: &Env) -> Result<f64, Error>"
    );
    assert_eq!(
        evaluate.sig_refs["Env"].id.as_deref(),
        Some("tinycalc::env::Env")
    );
    assert_eq!(evaluate.sig_refs["Result"].path, "core::result::Result");
}

#[test]
fn trait_impls_and_intra_doc_links() {
    let out = demo();
    let fmt = &out.items["tinycalc::ast::Expr::<impl Display>::fmt"].info;
    assert_eq!(fmt.kind, Kind::Method);
    assert_eq!(fmt.impl_header.as_deref(), Some("impl Display for Expr"));
    let expr = &out.items["tinycalc::ast::Expr"].info;
    assert!(
        expr.children
            .contains(&"tinycalc::ast::Expr::<impl Display>".to_string())
    );
    let env = &out.items["tinycalc::env::Env"].info;
    assert_eq!(
        env.doc_refs["crate::evaluate"].id.as_deref(),
        Some("tinycalc::eval::evaluate")
    );
}

#[test]
fn renamed_import_resolves_and_changing_target_is_a_change() {
    let base = write_crate(&[(
        "src/lib.rs",
        "mod a { pub struct X; }\nmod b { pub struct X; }\nuse a::X as Y;\npub fn f(_: Y) {}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "mod a { pub struct X; }\nmod b { pub struct X; }\nuse b::X as Y;\npub fn f(_: Y) {}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::f"];
    // Same text, but `Y` now names a different type.
    assert_eq!(f.status, Status::Changed);
    assert!(f.changes.signature);
    assert_eq!(f.info.sig_refs["Y"].id.as_deref(), Some("t::b::X"));
}

/// A name whose item only moved to another module still refers to the same
/// item: what uses it is unchanged, or shows only its other changes.
#[test]
fn names_of_moved_items_are_not_retargeted() {
    let lib = |module: &str, param: &str| {
        format!(
            "pub mod {module} {{\n    pub struct Peak {{ pub x: u32, pub y: u32, pub height: f32 }}\n    impl Peak {{\n        pub fn new({param}) -> Self {{ Peak {{ x: 0, y: 0, height: 0.0 }} }}\n    }}\n    pub enum Mode {{ Fast, Exact, Balanced {{ level: u8, retries: u32 }} }}\n}}\npub mod user {{\n    use crate::{module}::{{Mode, Peak}};\n    pub fn find() -> Peak {{ Peak::new() }}\n    pub fn mode({param}) -> Mode {{\n        Mode::Fast\n    }}\n}}\n"
        )
    };
    let base = write_crate(&[("src/lib.rs", &lib("old", ""))]);
    let head = write_crate(&[("src/lib.rs", &lib("new", "n: u8"))]);
    let out = analyze_dirs(base.path(), head.path());
    let find = &out.items["t::user::find"];
    assert_eq!(find.status, Status::Unchanged, "{:?}", find.changes);
    assert!(find.retargeted.is_empty(), "{:?}", find.retargeted);
    assert_eq!(find.api, None);
    // `Self`, and the return type and a variant of a moved enum.
    for id in ["t::new::Peak::new", "t::user::mode"] {
        let it = &out.items[id];
        assert!(it.changes.signature && !it.changes.body, "{id}");
        assert!(it.retargeted.is_empty(), "{id}: {:?}", it.retargeted);
        let notes: Vec<&str> = it
            .sig_diff
            .iter()
            .flat_map(|d| &d.notes)
            .map(|n| n.text.as_str())
            .collect();
        assert_eq!(notes, ["parameter `n: u8` added"], "{id}");
    }
}

/// A name that now refers to another item breaks the API only where code
/// outside the crate can see it: not in a private field.
#[test]
fn retargeted_private_field_is_not_breaking() {
    let lib = |target: &str, field: &str| {
        format!(
            "mod a {{ pub struct X; }}\nmod b {{ pub struct X; }}\nuse {target}::X as Y;\npub struct S {{\n    {field}: Y,\n    pub n: u8,\n}}\n"
        )
    };
    let api = |field: &str| {
        let base = write_crate(&[("src/lib.rs", &lib("a", field))]);
        let head = write_crate(&[("src/lib.rs", &lib("b", field))]);
        let out = analyze_dirs(base.path(), head.path());
        let s = &out.items["t::S"];
        assert_eq!(s.status, Status::Changed);
        assert!(s.changes.signature);
        s.api.as_ref().map(|a| a.level)
    };
    assert_eq!(api("y"), None);
    assert_eq!(api("pub y"), Some(model::ApiLevel::Breaking));
}

/// `use eyre::eyre;` imports the `eyre!` macro, not a module: `eyre::Result`
/// still names the crate's `Result`. Dropping the import changes nothing a
/// name in the signature refers to.
#[test]
fn a_same_named_import_does_not_hide_its_crate() {
    let lib = |import: &str| {
        format!(
            "use eyre::{{Result, {import}}};\n\npub fn f() -> Result<(), eyre::Report> {{\n    Ok(())\n}}\n"
        )
    };
    let manifest = "[package]\nname = \"t\"\nversion = \"0.1.0\"\n\n[dependencies]\neyre = \"1\"\n";
    let base = write_crate(&[
        ("Cargo.toml", manifest),
        ("src/lib.rs", &lib("WrapErr, eyre")),
    ]);
    let head = write_crate(&[("Cargo.toml", manifest), ("src/lib.rs", &lib("WrapErr"))]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::f"];
    let paths: Vec<&str> = f.info.sig_refs.values().map(|r| r.path.as_str()).collect();
    assert!(paths.contains(&"eyre::Result"), "{paths:?}");
    assert!(paths.contains(&"eyre::Report"), "{paths:?}");
    assert!(f.retargeted.is_empty(), "{:?}", f.retargeted);
    assert_eq!(f.api, None);
}

/// A test whose text is unchanged but whose call now resolves to a new
/// helper of the same name (shadowing the glob-imported function) shows
/// that line as changed, with what the name referred to before and now.
#[test]
fn a_call_that_resolves_elsewhere_shows_as_a_changed_line() {
    let lib = |helper: &str| {
        format!(
            "fn f() {{}}\n\nmod tests {{\n    use super::*;\n{helper}\n    fn t() {{\n        f();\n    }}\n}}\n"
        )
    };
    let base = write_crate(&[("src/lib.rs", &lib(""))]);
    let head = write_crate(&[("src/lib.rs", &lib("    fn f() {}\n"))]);
    let out = analyze_dirs(base.path(), head.path());
    let t = &out.items["t::tests::t"];
    assert_eq!(t.status, Status::Changed);
    assert!(t.changes.body);
    let tags: String = t.source.iter().map(|l| l.0).collect();
    assert_eq!(tags, " -+ ");
    assert_eq!(t.source[1].1, t.source[2].1);
    let [r] = &t.retargeted[..] else {
        panic!("one retargeted name: {:?}", t.retargeted);
    };
    assert_eq!((r.old_line, r.line, r.name.as_str()), (1, 1, "f"));
    assert_eq!(r.old.as_ref().map(|r| r.path.as_str()), Some("t::f"));
    assert_eq!(r.new.as_ref().map(|r| r.path.as_str()), Some("t::tests::f"));
    // The base line keeps its link to the old target.
    assert!(t.old_source_refs.values().any(|r| r.path == "t::f"));
}

/// A bare name in a pattern that names a unit variant (`None => ..`)
/// doesn't bind a variable: `None` elsewhere in the body still resolves,
/// so a removed `match` arm doesn't make the unchanged `return None;`
/// look retargeted.
#[test]
fn a_unit_variant_in_a_pattern_is_not_a_binding() {
    let lib = |tail: &str| {
        format!(
            "pub fn first(v: &[Option<u8>]) -> Option<u8> {{\n    v.iter().find_map(|x| {{\n        if x.is_none() {{\n            return None;\n        }}\n{tail}    }})\n}}\n"
        )
    };
    let base = write_crate(&[(
        "src/lib.rs",
        &lib(
            "        match x {\n            None => None,\n            Some(n) => Some(*n),\n        }\n",
        ),
    )]);
    let head = write_crate(&[("src/lib.rs", &lib("        *x\n"))]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::first"];
    assert_eq!(f.status, Status::Changed);
    assert!(f.retargeted.is_empty(), "{:?}", f.retargeted);
    let line = f
        .source
        .iter()
        .find(|l| l.1.trim() == "return None;")
        .unwrap();
    assert_eq!(line.0, ' ');
    assert!(
        f.old_source_refs
            .values()
            .any(|r| r.path == "core::option::Option::None"),
        "{:?}",
        f.old_source_refs
    );
}

/// A name that resolves in only one version (here hidden in the base by a
/// local of the same name in another block) is not reported as referring
/// to another item: its line stays unchanged.
#[test]
fn a_name_resolved_on_one_side_only_is_not_retargeted() {
    let lib = |block: &str| {
        format!("pub fn helper() {{}}\n\npub fn run() {{\n{block}    helper();\n}}\n")
    };
    let base = write_crate(&[(
        "src/lib.rs",
        &lib("    {\n        let helper = 1;\n        let _ = helper;\n    }\n"),
    )]);
    let head = write_crate(&[("src/lib.rs", &lib(""))]);
    let out = analyze_dirs(base.path(), head.path());
    let run = &out.items["t::run"];
    assert_eq!(run.status, Status::Changed);
    assert!(run.retargeted.is_empty(), "{:?}", run.retargeted);
    let tags: String = run.source.iter().map(|l| l.0).collect();
    assert_eq!(tags, " ----  ");
}

/// An item whose text is the same in both versions, where a name resolves
/// in only one of them (here the base lacks the import, as in a base tree
/// rebuilt from a conflicting rebase), has nothing to show: it is
/// unchanged, not changed with an empty diff.
#[test]
fn same_text_with_a_one_sided_resolution_is_unchanged() {
    let lib = |import: &str| {
        format!(
            "mod health {{\n    pub struct Health;\n}}\n{import}\npub fn report() -> usize {{\n    std::mem::size_of::<Health>()\n}}\n"
        )
    };
    let base = write_crate(&[("src/lib.rs", &lib(""))]);
    let head = write_crate(&[("src/lib.rs", &lib("use health::Health;\n"))]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::report"];
    assert!(f.retargeted.is_empty(), "{:?}", f.retargeted);
    assert!(f.source.iter().all(|l| l.0 == ' '), "{:?}", f.source);
    assert_eq!(f.status, Status::Unchanged, "{:?}", f.changes);
}

/// A derive replaced by an `impl` of the same trait keeps the trait
/// implemented: not a breaking change. Dropping it without one still is.
#[test]
fn a_derive_replaced_by_a_manual_impl_is_not_breaking() {
    let base = write_crate(&[(
        "src/lib.rs",
        "#[derive(Debug, Clone)]\npub struct S(u8);\n\n#[derive(Debug, Clone)]\npub struct T(u8);\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::fmt;\n\n#[derive(Clone)]\npub struct S(u8);\n\nimpl fmt::Debug for S {\n    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {\n        f.write_str(\"S\")\n    }\n}\n\n#[derive(Clone)]\npub struct T(u8);\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let api = |id: &str| {
        out.items[id]
            .api
            .as_ref()
            .map(|a| (a.level, a.reasons.clone()))
    };
    assert_eq!(
        api("t::S").map(|a| a.0),
        Some(model::ApiLevel::Compatible),
        "{:?}",
        api("t::S")
    );
    assert_eq!(
        api("t::T").map(|a| a.0),
        Some(model::ApiLevel::Breaking),
        "{:?}",
        api("t::T")
    );
}

/// The SemVer label of `S` when the head drops `derive` from its
/// definition `def` and adds `code`. Both versions have the module `my` with
/// a trait `Debug`.
fn dropped_derive(derive: &str, def: &str, code: &str) -> (model::ApiLevel, String) {
    let manifest = "[package]\nname = \"t\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = \"1\"\n";
    let my = "pub mod my {\n    pub trait Debug {}\n}\n";
    let base = write_crate(&[
        ("Cargo.toml", manifest),
        ("src/lib.rs", &format!("{my}#[derive({derive})]\n{def}\n")),
    ]);
    let head = write_crate(&[
        ("Cargo.toml", manifest),
        ("src/lib.rs", &format!("{my}{def}\n{code}\n")),
    ]);
    let out = analyze_dirs(base.path(), head.path());
    let api = out.items["t::S"].api.as_ref().unwrap();
    (api.level, api.reasons.join("; "))
}

#[test]
fn a_manual_impl_has_to_cover_what_the_derive_did() {
    use model::ApiLevel::*;
    let plain = "pub struct S(u8);";
    let one = "pub struct S<T>(T);";
    let two = "pub struct S<'a, T: Copy, U>(&'a T, U);";
    for (derive, def, code, level) in [
        // The same trait, however it is named.
        ("Debug", plain, "impl std::fmt::Debug for S {}", Compatible),
        ("Debug", plain, "impl core::fmt::Debug for S {}", Compatible),
        (
            "Debug",
            plain,
            "use std::fmt;\nimpl fmt::Debug for S {}",
            Compatible,
        ),
        (
            "std::fmt::Debug",
            plain,
            "impl core::fmt::Debug for S {}",
            Compatible,
        ),
        ("Clone", plain, "impl Clone for S {}", Compatible),
        // Another trait of that name.
        ("Debug", plain, "impl my::Debug for S {}", Breaking),
        (
            "Debug",
            plain,
            "use my::Debug;\nimpl Debug for S {}",
            Breaking,
        ),
        ("Debug", plain, "impl other::Debug for S {}", Unknown),
        // Only a derived `PartialEq` allows constants as patterns.
        ("PartialEq", plain, "impl PartialEq for S {}", Unknown),
        ("Eq", plain, "impl Eq for S {}", Compatible),
        // Comparing with another type is another trait.
        ("PartialEq", plain, "impl PartialEq<u8> for S {}", Breaking),
        (
            "PartialOrd",
            plain,
            "impl PartialOrd<u8> for S {}",
            Breaking,
        ),
        (
            "PartialOrd",
            plain,
            "impl PartialOrd<S> for S {}",
            Compatible,
        ),
        (
            "PartialOrd",
            one,
            "impl<T: PartialOrd> PartialOrd<Self> for S<T> {}",
            Compatible,
        ),
        (
            "PartialOrd",
            one,
            "impl<T: PartialOrd> PartialOrd<S<u8>> for S<T> {}",
            Unknown,
        ),
        (
            "PartialOrd",
            plain,
            "impl<T> PartialOrd<T> for S {}",
            Unknown,
        ),
        // The bounds of the derive, or fewer.
        (
            "Debug",
            one,
            "impl<T: std::fmt::Debug> std::fmt::Debug for S<T> {}",
            Compatible,
        ),
        (
            "Debug",
            one,
            "use std::fmt::{self, Debug};\nimpl<X> fmt::Debug for S<X> where X: Debug {}",
            Compatible,
        ),
        (
            "Debug",
            one,
            "impl<T> std::fmt::Debug for S<T> {}",
            Compatible,
        ),
        (
            "Copy",
            one,
            "impl<T: Clone + Copy> Copy for S<T> {}",
            Compatible,
        ),
        (
            "Debug",
            two,
            "impl<B, A: Copy> std::fmt::Debug for S<'_, A, B> {}",
            Compatible,
        ),
        (
            "Debug",
            two,
            "impl<'x, A: Copy, B> std::fmt::Debug for S<'x, A, B> {}",
            Compatible,
        ),
        // Stricter ones.
        (
            "Debug",
            one,
            "impl<T: std::fmt::Display> std::fmt::Debug for S<T> {}",
            Unknown,
        ),
        (
            "Debug",
            one,
            "impl<T: my::Debug> std::fmt::Debug for S<T> {}",
            Unknown,
        ),
        (
            "Debug",
            one,
            "impl<T> std::fmt::Debug for S<T> where T: Send {}",
            Unknown,
        ),
        ("Debug", one, "impl std::fmt::Debug for S<u8> {}", Unknown),
        (
            "Debug",
            two,
            "impl<T: Copy, U> std::fmt::Debug for S<'static, T, U> {}",
            Unknown,
        ),
        (
            "Debug",
            two,
            "impl<T: Copy> std::fmt::Debug for S<'_, T, T> {}",
            Unknown,
        ),
        (
            "Debug",
            "pub struct S<T: ?Sized>(Box<T>);",
            "impl<T> std::fmt::Debug for S<T> {}",
            Unknown,
        ),
        // Not there in every build.
        (
            "Debug",
            plain,
            "#[cfg(feature = \"x\")] impl std::fmt::Debug for S {}",
            Unknown,
        ),
        (
            "Debug",
            plain,
            "#[cfg(test)] impl std::fmt::Debug for S {}",
            Breaking,
        ),
        // Derives from other crates.
        (
            "dep::Encode",
            plain,
            "use dep::Encode;\nimpl Encode for S {}",
            Compatible,
        ),
        (
            "dep::Encode",
            plain,
            "impl dep::other::Encode for S {}",
            Unknown,
        ),
        (
            "dep::Decode",
            one,
            "impl<'de, T: dep::Decode<'de>> dep::Decode<'de> for S<T> {}",
            Compatible,
        ),
        (
            "dep::Decode",
            plain,
            "impl dep::Decode<'static> for S {}",
            Unknown,
        ),
    ] {
        let (got, reasons) = dropped_derive(derive, def, code);
        assert_eq!(got, level, "{derive}, {def} {code}: {reasons}");
    }
}

#[test]
fn glob_imports_super_and_nested_files() {
    let dir = write_crate(&[
        ("src/lib.rs", "pub mod outer;\npub struct Root;\n"),
        (
            "src/outer.rs",
            "pub mod inner;\nuse inner::*;\npub fn g() -> Thing { make() }\n",
        ),
        (
            "src/outer/inner.rs",
            "pub struct Thing;\npub fn make() -> Thing { let _ = super::super::Root; Thing }\n",
        ),
    ]);
    let out = analyze_dirs(dir.path(), dir.path());
    let g = &out.items["t::outer::g"].info;
    assert_eq!(
        g.sig_refs["Thing"].id.as_deref(),
        Some("t::outer::inner::Thing")
    );
    assert!(g.calls.iter().any(|c| c.to == "t::outer::inner::make"));
    let make = &out.items["t::outer::inner::make"].info;
    assert!(make.uses.iter().any(|u| u.to == "t::Root"));
    assert!(out.items.values().all(|i| i.status == Status::Unchanged));
}

/// rust-analyzer resolves calls whose receiver type the syntactic pass
/// cannot know, and replaces guesses.
#[cfg(feature = "semantic")]
#[test]
fn semantic_calls() {
    let checkout =
        crate::source::Checkout::from_dirs(&fixture("base"), &fixture("head"), Trust::Untrusted)
            .unwrap();
    let root = &checkout.head_dir;
    let mut analysis = Analyzer::run(root, &crate::source::find_crates(root));
    let calls = |a: &crate::analyze::Analysis, id: &str| -> Vec<String> {
        a.items[id]
            .info
            .calls
            .iter()
            .map(|c| c.to.clone())
            .collect()
    };
    // `Parser::new(input)?.parse_expr()`: the method call needs types.
    assert_eq!(
        calls(&analysis, "tinycalc::parser::parse"),
        ["tinycalc::parser::Parser::new"]
    );
    assert_eq!(
        analysis.items["tinycalc::parser::parse"]
            .info
            .unresolved_calls,
        1
    );
    let stats = crate::semantic::refine(
        root,
        root,
        std::slice::from_ref(root),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    assert!(stats.functions > 10, "{stats:?}");
    assert_eq!(stats.unresolved_sites, 0, "{stats:?}");
    // Names from the standard library are described by rust-analyzer,
    // under the path the code uses for them.
    let string = &analysis.externals["alloc::string::String"];
    assert_eq!(string.kind, model::Kind::Struct);
    assert_eq!(string.module, "alloc::string");
    assert!(
        string.sig.starts_with("pub struct String"),
        "{}",
        string.sig
    );
    assert!(string.docs.starts_with("A UTF-8"), "{}", string.docs);
    let display = &analysis.externals["std::fmt::Display"];
    assert_eq!(
        (display.kind, display.module.as_str()),
        (model::Kind::Trait, "core::fmt")
    );
    assert_eq!(
        calls(&analysis, "tinycalc::parser::parse"),
        [
            "tinycalc::parser::Parser::new",
            "tinycalc::parser::Parser::parse_expr"
        ]
    );
    // `op.precedence()` on a local whose type comes from a pattern.
    assert!(
        calls(&analysis, "tinycalc::parser::Parser::parse_binary")
            .contains(&"tinycalc::ast::Op::precedence".to_string())
    );
    // `op.symbol()` inside `write!(…)`: checked with "go to definition".
    assert!(
        calls(&analysis, "tinycalc::ast::Expr::<impl Display>::fmt")
            .contains(&"tinycalc::ast::Op::symbol".to_string())
    );
    // Method calls are linked by position in the source.
    let parse = &analysis.items["tinycalc::parser::parse"].info;
    assert!(
        parse
            .source_refs
            .values()
            .any(|r| r.id.as_deref() == Some("tinycalc::parser::Parser::parse_expr"))
    );
}

/// A path call that only rust-analyzer resolves links to its function
/// where the path starts: that is where the viewer looks up links, and
/// where the canvas starts the call's connector. Here, a glob import from
/// a crate outside the analyzed ones could bring any name, also one that
/// would shadow the analyzed crate `other` (dora-rs/dora#4384 calls
/// `dora_node_api::blocking_hook::with_hook` next to `use pyo3::prelude::*`).
#[cfg(feature = "semantic")]
#[test]
fn semantic_path_calls_link_where_the_path_starts() {
    let ext = write_crate(&[
        (
            "Cargo.toml",
            "[package]\nname = \"ext\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub mod prelude {}\n"),
    ]);
    let dir = write_crate(&[
        (
            "Cargo.toml",
            &format!(
                "[package]\nname = \"t\"\nversion = \"0.1.0\"\n\
                 [dependencies]\next = {{ path = {:?} }}\n\
                 other = {{ path = \"other\" }}\n\
                 [workspace]\nmembers = [\"other\"]\n",
                ext.path()
            ),
        ),
        (
            "other/Cargo.toml",
            "[package]\nname = \"other\"\nversion = \"0.1.0\"\n",
        ),
        ("other/src/lib.rs", "pub fn f() {}\n"),
        (
            "src/lib.rs",
            "use ext::prelude::*;\n\
             \n\
             pub fn g() {\n\
             \x20   other::f();\n\
             }\n",
        ),
    ]);
    let root = dir.path();
    let mut analysis = Analyzer::run(root, &crate::source::find_crates(root));
    let link = |a: &crate::analyze::Analysis| {
        a.items["t::g"]
            .info
            .source_refs
            .get("4:4")
            .and_then(|r| r.id.clone())
    };
    // The syntax alone doesn't know what `other` names here.
    assert_eq!(link(&analysis), None);
    crate::semantic::refine(
        root,
        root,
        std::slice::from_ref(&root.to_path_buf()),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    let calls: Vec<_> = analysis.items["t::g"]
        .info
        .calls
        .iter()
        .map(|c| c.to.as_str())
        .collect();
    assert_eq!(calls, ["other::f"]);
    assert_eq!(link(&analysis).as_deref(), Some("other::f"));
}

/// Calls in the value of a constant or static are resolved like those of
/// a function: `const HOOK: Hook = other::Hook::new(…)` next to a glob
/// import that the syntax alone can't see through (dora-rs/dora#4384).
#[cfg(feature = "semantic")]
#[test]
fn semantic_calls_in_constant_values() {
    let ext = write_crate(&[
        (
            "Cargo.toml",
            "[package]\nname = \"ext\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub mod prelude {}\n"),
    ]);
    let dir = write_crate(&[
        (
            "Cargo.toml",
            &format!(
                "[package]\nname = \"t\"\nversion = \"0.1.0\"\n\
                 [dependencies]\next = {{ path = {:?} }}\n\
                 other = {{ path = \"other\" }}\n\
                 [workspace]\nmembers = [\"other\"]\n",
                ext.path()
            ),
        ),
        (
            "other/Cargo.toml",
            "[package]\nname = \"other\"\nversion = \"0.1.0\"\n",
        ),
        (
            "other/src/lib.rs",
            "pub struct Hook(fn());\n\
             impl Hook {\n\
             \x20   pub const fn new(f: fn()) -> Self {\n\
             \x20       Self(f)\n\
             \x20   }\n\
             }\n",
        ),
        (
            "src/lib.rs",
            "use ext::prelude::*;\n\
             \n\
             fn g() {}\n\
             \n\
             const HOOK: other::Hook = other::Hook::new(g);\n\
             static ALSO: other::Hook = other::Hook::new(g);\n",
        ),
    ]);
    let root = dir.path();
    let mut analysis = Analyzer::run(root, &crate::source::find_crates(root));
    crate::semantic::refine(
        root,
        root,
        std::slice::from_ref(&root.to_path_buf()),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    for id in ["t::HOOK", "t::ALSO"] {
        let info = &analysis.items[id].info;
        let calls: Vec<_> = info.calls.iter().map(|c| c.to.as_str()).collect();
        assert_eq!(calls, ["other::Hook::new"], "{id}");
        assert_eq!(info.unresolved_calls, 0, "{id}");
        // A function named but not called stays a use.
        assert!(info.uses.iter().any(|u| u.to == "t::g"), "{id}");
    }
}

/// A test that imports the function it tests inside its body and calls it
/// only inside `assert_eq!`: rust-analyzer resolves those call sites.
#[cfg(feature = "semantic")]
#[test]
fn semantic_calls_through_a_body_import_in_macros() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub fn redact(s: &str) -> &str { s }\n\
         \n\
         #[cfg(test)]\n\
         mod tests {\n\
             #[test]\n\
             fn t() {\n\
                 use super::redact;\n\
                 assert_eq!(redact(\"a\"), \"a\");\n\
             }\n\
         }\n",
    )]);
    let root = dir.path();
    let mut analysis = Analyzer::run(root, &crate::source::find_crates(root));
    crate::semantic::refine(
        root,
        root,
        std::slice::from_ref(&root.to_path_buf()),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    let t = &analysis.items["t::tests::t"].info;
    let callees: Vec<_> = t.calls.iter().map(|c| c.to.as_str()).collect();
    assert_eq!(callees, ["t::redact"]);
    assert_eq!(t.unresolved_calls, 0);
}

#[test]
fn checkouts_drop_tool_configuration_and_symlinks() {
    let dir = write_crate(&[
        ("src/lib.rs", "pub fn f() {}\n"),
        (".cargo/config.toml", "[build]\nrustc = \"./not-rustc\"\n"),
        ("sub/.cargo/config", "[build]\nrustc-wrapper = \"./wrap\"\n"),
        (
            "rust-toolchain.toml",
            "[toolchain]\npath = \"./toolchain\"\n",
        ),
    ]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hostname", dir.path().join("src/leak.rs")).unwrap();
    let checkout =
        crate::source::Checkout::from_dirs(dir.path(), dir.path(), Trust::Untrusted).unwrap();
    for side in [&checkout.base_dir, &checkout.head_dir] {
        assert!(side.join("src/lib.rs").is_file());
        assert!(!side.join(".cargo/config.toml").exists());
        assert!(!side.join("sub/.cargo/config").exists());
        assert!(!side.join("rust-toolchain.toml").exists());
        // `exists()` would follow the link.
        assert!(std::fs::symlink_metadata(side.join("src/leak.rs")).is_err());
    }
    // In a trusted (sandboxed) environment the configuration is kept, but
    // symlinks are still dropped.
    let trusted =
        crate::source::Checkout::from_dirs(dir.path(), dir.path(), Trust::Trusted).unwrap();
    assert!(trusted.head_dir.join(".cargo/config.toml").is_file());
    assert!(trusted.head_dir.join("rust-toolchain.toml").is_file());
    assert!(std::fs::symlink_metadata(trusted.head_dir.join("src/leak.rs")).is_err());
    // The originals are untouched.
    assert!(dir.path().join(".cargo/config.toml").is_file());
    assert!(dir.path().join("rust-toolchain.toml").is_file());
}

#[test]
fn long_signatures_wrap_like_rustfmt() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct Expr; pub struct Env; pub struct Error;\n\
         pub fn evaluate_expression(expression: &Expr, environment: &Env) -> Result<f64, Error> { todo!() }\n\
         pub fn short(a: u8) -> u8 { a }\n\
         pub fn bounded<T>(t: T) -> T where T: Clone + Send { t }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    assert_eq!(
        out.items["t::evaluate_expression"].info.sig,
        "pub fn evaluate_expression(\n    expression: &Expr,\n    environment: &Env,\n) -> Result<f64, Error>"
    );
    assert_eq!(out.items["t::short"].info.sig, "pub fn short(a: u8) -> u8");
    assert_eq!(
        out.items["t::bounded"].info.sig,
        "pub fn bounded<T>(t: T) -> T\nwhere\n    T: Clone + Send,"
    );
}

#[test]
fn long_trait_methods_wrap_like_rustfmt() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct Key; pub struct Value; pub struct Error;\n\
         pub trait Visitor { fn visit_pair(&mut self, key: Key, value: Value) -> Result<(), Error>; fn short(&self); }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    assert_eq!(
        out.items["t::Visitor"].info.sig,
        "pub trait Visitor {\n    fn visit_pair(\n        &mut self,\n        key: Key,\n        value: Value,\n    ) -> Result<(), Error>;\n    fn short(&self);\n}"
    );
}

#[test]
fn binaries_tests_and_build_scripts_are_analyzed() {
    let dir = write_crate(&[
        ("src/lib.rs", "pub fn api() {}\n"),
        ("src/main.rs", "fn main() { t::api(); }\n"),
        (
            "src/bin/tool.rs",
            "pub fn helper() {}\nfn main() { helper(); }\n",
        ),
        ("build.rs", "fn main() {}\n"),
        (
            "tests/it.rs",
            "use t::api;\nfn setup() {}\n#[test]\nfn works() { setup(); api(); }\n",
        ),
        ("examples/demo/main.rs", "fn main() {}\n"),
    ]);
    let out = analyze_dirs(dir.path(), dir.path());
    let mut crates = out.crates.clone();
    crates.sort();
    assert_eq!(
        crates,
        [
            "bin:t",
            "bin:tool",
            "build:t",
            "example:demo",
            "t",
            "test:it"
        ]
    );
    // A binary's `pub` items are not public API.
    assert!(!out.items["bin:tool::helper"].info.public);
    assert!(out.items["t::api"].info.public);
    // The other targets use the library by its name.
    let main = &out.items["bin:t::main"].info;
    let main_calls: Vec<&str> = main.calls.iter().map(|c| c.to.as_str()).collect();
    assert_eq!(main_calls, ["t::api"]);
    // In tests, `#[test]` functions are what the target is about.
    let works = &out.items["test:it::works"].info;
    let calls: Vec<&str> = works.calls.iter().map(|c| c.to.as_str()).collect();
    assert_eq!(calls, ["t::api", "test:it::setup"]);
}

#[test]
fn traits_with_associated_types() {
    let base = write_crate(&[("src/lib.rs", "pub trait Shape { type Unit; }\n")]);
    let head = write_crate(&[("src/lib.rs", "pub trait Shape { type Unit: Copy; }\n")]);
    let out = analyze_dirs(base.path(), head.path());
    let unit = &out.items["t::Shape::Unit"];
    assert_eq!(unit.info.sig, "type Unit: Copy;");
    assert_eq!(unit.status, Status::Changed);
}

#[test]
fn files_outside_the_checkout_are_not_read() {
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.rs");
    std::fs::write(&secret, "pub fn leaked() {}\n").unwrap();
    let dir = write_crate(&[
        (
            "src/lib.rs",
            &format!(
                "#[path = \"{}\"]\npub mod m;\n#[path = \"lib.rs\"]\npub mod again;\npub fn ok() {{}}\n",
                secret.display()
            ),
        ),
        ("src/bin/b.rs", "fn main() {}\n"),
    ]);
    // A manifest target pointing outside, too.
    let manifest = dir.path().join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!(
            "{text}[[bin]]\nname = \"x\"\npath = \"{}\"\n",
            secret.display()
        ),
    )
    .unwrap();
    let crates = crate::source::find_crates(dir.path());
    let analysis = Analyzer::run(dir.path(), &crates);
    assert!(analysis.items.contains_key("t::ok"));
    assert!(
        analysis.items.keys().all(|id| !id.contains("leaked")),
        "{:?}",
        analysis.items.keys()
    );
    let warnings = analysis.warnings.join("\n");
    assert!(warnings.contains("outside the checkout"), "{warnings}");
    // `#[path = "lib.rs"]` inside lib.rs: refused, no endless recursion.
    assert!(warnings.contains("included inside itself"), "{warnings}");
}

#[test]
fn one_file_as_two_modules() {
    // rustc accepts this: two unrelated modules from one file.
    let dir = write_crate(&[
        (
            "src/lib.rs",
            "#[path = \"common.rs\"]\npub mod a;\n#[path = \"common.rs\"]\npub mod b;\n",
        ),
        ("src/common.rs", "pub fn shared() {}\n"),
    ]);
    let crates = crate::source::find_crates(dir.path());
    let analysis = Analyzer::run(dir.path(), &crates);
    assert!(analysis.items.contains_key("t::a::shared"));
    assert!(analysis.items.contains_key("t::b::shared"));
    assert!(analysis.warnings.is_empty(), "{:?}", analysis.warnings);
}

/// Files that each include the next file twice double the number of
/// modules with every file; the analysis stops at a limit.
#[test]
fn repeated_includes_are_limited() {
    let mut files = vec![(
        "src/lib.rs".to_string(),
        "#[path = \"f1.rs\"]\npub mod a;\n#[path = \"f1.rs\"]\npub mod b;\n".to_string(),
    )];
    let levels = 18;
    for n in 1..levels {
        files.push((
            format!("src/f{n}.rs"),
            format!(
                "#[path = \"f{0}.rs\"]\npub mod a;\n#[path = \"f{0}.rs\"]\npub mod b;\npub fn f() {{}}\n",
                n + 1
            ),
        ));
    }
    files.push((format!("src/f{levels}.rs"), "pub fn f() {}\n".to_string()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let dir = write_crate(&refs);
    let start = std::time::Instant::now();
    let crates = crate::source::find_crates(dir.path());
    let analysis = Analyzer::run(dir.path(), &crates);
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    let modules = analysis
        .items
        .values()
        .filter(|i| i.info.kind == model::Kind::Mod)
        .count();
    // Every file once, plus the limited repeats.
    assert!(modules <= levels + 1 + 1000, "{modules}");
    let limit: Vec<&String> = analysis
        .warnings
        .iter()
        .filter(|w| w.contains("further modules"))
        .collect();
    assert_eq!(limit.len(), 1, "{:?}", analysis.warnings);
}

#[test]
fn embedded_data_cannot_end_its_script_element() {
    use base64::Engine;
    use std::io::Read;
    let json =
        serde_json::to_string("Strips `<!--<script>` prefixes. </script> {{TITLE}}").unwrap();
    let page = crate::render_page("t", &json, &[]);
    let start = page
        .find(r#"<script id="data" type="application/gzip">"#)
        .unwrap();
    let end = start + page[start..].find("</script>").unwrap();
    let data = &page[start..end];
    assert!(!data[1..].contains('<'), "{data}");
    // Still the same JSON, once unpacked.
    let inner = &data[data.find('>').unwrap() + 1..];
    let gz = base64::engine::general_purpose::STANDARD
        .decode(inner)
        .unwrap();
    let mut unpacked = String::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_string(&mut unpacked)
        .unwrap();
    assert_eq!(unpacked, json);
}

/// In `git` mode, files come from a worktree: symlinks committed to the
/// repository are removed from the copies (not just never copied), and
/// `export-ignore` can't hide files. Everything removed is still listed.
#[cfg(unix)]
#[test]
fn git_checkouts_list_and_remove_what_they_must() {
    let dir = write_crate(&[("src/lib.rs", "pub fn f() {}\n")]);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "mod hidden;\npub fn f() {}\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/hidden.rs"), "pub fn h() {}\n").unwrap();
    std::fs::write(
        dir.path().join(".gitattributes"),
        "src/hidden.rs export-ignore\n.gitattributes export-ignore\n",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join(".cargo")).unwrap();
    std::fs::write(
        dir.path().join(".cargo/config.toml"),
        "[build]\nrustc-wrapper = \"x\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("rust-toolchain.toml"), "[toolchain]\n").unwrap();
    std::os::unix::fs::symlink("/etc/hostname", dir.path().join("src/leak.rs")).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "head"]);
    let checkout =
        crate::source::Checkout::from_git(dir.path(), "HEAD~1", "HEAD", Trust::Untrusted).unwrap();
    let head = &checkout.head_dir;
    assert!(head.join("src/hidden.rs").is_file());
    assert!(std::fs::symlink_metadata(head.join("src/leak.rs")).is_err());
    assert!(!head.join(".cargo/config.toml").exists());
    assert!(!head.join("rust-toolchain.toml").exists());
    let listed: Vec<(&str, &str)> = checkout
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.lang.as_str()))
        .collect();
    for expected in [
        (".cargo/config.toml", "toml"),
        ("rust-toolchain.toml", "toml"),
        ("src/hidden.rs", "rust"),
        ("src/leak.rs", "symlink"),
    ] {
        assert!(listed.contains(&expected), "{expected:?} in {listed:?}");
    }
    // The symlink is listed by its target, never followed.
    let leak = checkout
        .files
        .iter()
        .find(|f| f.path == "src/leak.rs")
        .unwrap();
    assert_eq!(leak.hunks[1].1, "symbolic link to /etc/hostname");

    // A subdirectory of the repository: only it is analyzed and listed,
    // and configuration above it is still removed.
    let sub = crate::source::Checkout::from_git(
        &dir.path().join("src"),
        "HEAD~1",
        "HEAD",
        Trust::Untrusted,
    )
    .unwrap();
    assert!(sub.head_dir.join("hidden.rs").is_file());
    assert!(
        !sub.head_dir
            .parent()
            .unwrap()
            .join(".cargo/config.toml")
            .exists()
    );
    let listed: Vec<&str> = sub.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(listed, ["hidden.rs", "leak.rs", "lib.rs"]);
    assert!(sub.title.ends_with(" in src"), "{}", sub.title);
    // Review marks are kept per project: the repository and the
    // subdirectory are different projects, and the key is not a path.
    let key = checkout.project.as_deref().unwrap();
    assert_eq!(key.len(), 16);
    assert_ne!(sub.project.as_deref(), Some(key));

    // A bare repository has no top-level directory: it is cloned as it is.
    let bare = tempfile::tempdir().unwrap();
    let bare_path = bare.path().join("repo.git");
    let out = std::process::Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(dir.path())
        .arg(&bare_path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let from_bare =
        crate::source::Checkout::from_git(&bare_path, "HEAD~1", "HEAD", Trust::Untrusted).unwrap();
    assert!(from_bare.head_dir.join("src/hidden.rs").is_file());
    assert_eq!(from_bare.files.len(), checkout.files.len());
}

/// In `dirs` mode, build output and downloaded packages are neither copied
/// nor listed.
#[test]
fn dirs_checkouts_skip_build_output() {
    let base = write_crate(&[("src/lib.rs", "pub fn f() {}\n")]);
    let head = write_crate(&[
        ("src/lib.rs", "pub fn f() {}\npub fn g() {}\n"),
        ("target/debug/demo.d", "x\n"),
        ("node_modules/x/i.js", "x\n"),
        ("sub/target/out.txt", "x\n"),
    ]);
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let listed: Vec<&str> = checkout.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(listed, ["src/lib.rs"]);
    // Another pair of directories is another project.
    let other =
        crate::source::Checkout::from_dirs(head.path(), base.path(), Trust::Untrusted).unwrap();
    assert!(checkout.project.is_some());
    assert_ne!(other.project, checkout.project);
}

#[test]
fn variants_of_one_path_are_all_kept() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct W<T>(T);\npub trait Show { fn show(&self) -> u8; }\n\
         #[cfg(unix)]\npub fn sep() -> char { '/' }\n#[cfg(windows)]\npub fn sep() -> char { '\\\\' }\n\
         impl Show for W<u8> { fn show(&self) -> u8 { 1 } }\nimpl Show for W<u16> { fn show(&self) -> u8 { 2 } }\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct W<T>(T);\npub trait Show { fn show(&self) -> u8; }\n\
         #[cfg(unix)]\npub fn sep() -> char { '/' }\n#[cfg(windows)]\npub fn sep() -> char { '|' }\n\
         impl Show for W<u8> { fn show(&self) -> u8 { 1 } }\nimpl Show for W<u16> { fn show(&self) -> u8 { 3 } }\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let changed: Vec<&str> = out
        .items
        .values()
        .filter(|i| i.status == Status::Changed && i.info.kind != Kind::Mod)
        .map(|i| i.info.id.as_str())
        .collect();
    assert_eq!(
        changed,
        [
            "t::W::<impl Show for W<u16>>::show",
            "t::sep [cfg(windows)]"
        ]
    );
}

/// A trait impl for a type with the impl's own parameters keeps its id when
/// the type gains a lifetime, so it shows as changed, not as removed and
/// added again ("trait no longer implemented").
#[test]
fn impl_keeps_its_id_when_the_type_gains_a_parameter() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct R<T>(Vec<T>);\npub trait F { fn f(&self) -> u8; }\n\
         impl<T> F for R<T> { fn f(&self) -> u8 { 1 } }\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct R<'a, T>(&'a [T]);\npub trait F { fn f(&self) -> u8; }\n\
         impl<'a, T> F for R<'a, T> { fn f(&self) -> u8 { 1 } }\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let imp = &out.items["t::R::<impl F>"];
    assert_eq!(imp.status, Status::Changed);
    assert_eq!(imp.info.name, "impl F for R<'a, T>");
    assert_eq!(out.items["t::R::<impl F>::f"].status, Status::Unchanged);
    let removed: Vec<&str> = out
        .items
        .values()
        .filter(|i| i.status == Status::Removed)
        .map(|i| i.info.id.as_str())
        .collect();
    assert!(removed.is_empty(), "{removed:?}");
}

#[test]
fn ambiguous_associated_functions_are_not_resolved() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct S;\nimpl From<u8> for S { fn from(_: u8) -> S { S } }\n\
         impl From<String> for S { fn from(_: String) -> S { S } }\n\
         pub fn make(s: String) -> S { S::from(s) }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let make = &out.items["t::make"].info;
    assert!(make.calls.is_empty(), "{:?}", make.calls);
    assert_eq!(make.unresolved_calls, 1);
}

#[test]
fn glob_reexports_forward_reexports() {
    let dir = write_crate(&[
        ("src/lib.rs", "mod imp;\npub use imp::*;\n"),
        ("src/imp/mod.rs", "mod a;\npub use a::Foo;\n"),
        ("src/imp/a.rs", "pub struct Foo { pub x: u8 }\n"),
    ]);
    let out = analyze_dirs(dir.path(), dir.path());
    let foo = &out.items["t::imp::a::Foo"].info;
    assert!(foo.public);
    assert!(
        foo.public_paths.contains(&"t::Foo".to_string()),
        "{:?}",
        foo.public_paths
    );
}

#[test]
fn swapping_targets_with_the_same_name_is_a_change() {
    let base = write_crate(&[(
        "src/lib.rs",
        "use std::{fmt, io};\npub mod a { pub fn run() {} }\npub mod b { pub fn run() {} }\n\
         pub fn f(_a: io::Error, _b: fmt::Error) {}\npub fn g() { a::run(); a::run(); b::run(); }\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::{fmt, io};\npub mod a { pub fn run() {} }\npub mod b { pub fn run() {} }\n\
         pub fn f(_a: fmt::Error, _b: io::Error) {}\npub fn g() { a::run(); b::run(); b::run(); }\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::f"];
    assert_eq!(f.status, Status::Changed);
    assert!(f.changes.signature && !f.changes.cosmetic);
    let g = &out.items["t::g"];
    assert!(g.changes.body && !g.changes.cosmetic);
}

#[test]
fn renamed_modules_keep_their_items() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub mod old {\n    pub struct S { pub t: T }\n    pub struct T;\n    impl S { pub fn new() -> Self { make() } }\n    fn make() -> S { S { t: T } }\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub mod new {\n    pub struct S { pub t: T }\n    pub struct T;\n    impl S { pub fn new() -> Self { make() } }\n    fn make() -> S { S { t: T } }\n}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    for id in ["t::new::S", "t::new::T", "t::new::S::new", "t::new::make"] {
        let it = &out.items[id];
        assert_eq!(
            it.changes.moved_from.as_deref(),
            Some(id.replacen("::new::", "::old::", 1).as_str()),
            "{id}"
        );
        // Only moved: references to items that moved along are no change.
        let c = &it.changes;
        assert!(!c.signature && !c.body && !c.docs, "{id}: {c:?}");
        assert!(it.sig_diff.is_none(), "{id}");
    }
    assert!(
        !out.items
            .values()
            .any(|i| i.status == Status::Removed && i.info.kind != Kind::Mod)
    );
}

#[test]
fn test_only_code_is_items() {
    let lib = "pub struct S;\n\nimpl S {\n    pub fn real(&self) {}\n\n    #[cfg(test)]\n    pub fn helper(&self) {}\n}\n\n#[cfg(test)]\npub fn only() {}\n\n#[cfg(test)]\nimpl S {\n    pub fn fixture() -> S {\n        S\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    pub fn util() {}\n\n    #[test]\n    fn works() {\n        super::S.real();\n    }\n}\n\n#[tokio::test]\nasync fn loose() {}\n";
    let dir = write_crate(&[
        ("src/lib.rs", lib),
        (
            "tests/it.rs",
            "#[test]\nfn outside() {\n    t::S.real();\n}\n\nfn setup() {}\n\n#[tokio::test]\nasync fn waits() {\n    setup();\n}\n",
        ),
    ]);
    let an = Analyzer::run(dir.path(), &crate::source::find_crates(dir.path()));
    let item = |id: &str| {
        an.items
            .get(id)
            .unwrap_or_else(|| panic!("{id} in {:?}", an.items.keys()))
    };
    for id in ["t::S", "t::S::real"] {
        assert!(!item(id).info.test_only, "{id}");
        assert!(item(id).info.public, "{id}");
    }
    let test_only: Vec<&str> = an
        .items
        .values()
        .filter(|i| i.info.test_only)
        .map(|i| i.info.id.as_str())
        .collect();
    for name in [
        "helper", "only", "fixture", "tests", "util", "works", "loose",
    ] {
        assert!(
            test_only
                .iter()
                .any(|id| id.ends_with(&format!("::{name}"))),
            "{name} in {test_only:?}"
        );
    }
    // Test-only code is never public, even if it is `pub`.
    assert!(
        an.items
            .values()
            .filter(|i| i.info.test_only)
            .all(|i| !i.info.public)
    );
    // In an integration test, tests are the subject, not test-only code.
    let outside = an
        .items
        .values()
        .find(|i| i.info.name == "outside")
        .unwrap();
    assert!(!outside.info.test_only);

    // Test functions are marked as tests, in libraries and integration
    // tests alike, also with an attribute macro such as `#[tokio::test]`.
    // Helpers are not.
    let is_test = |name: &str| {
        an.items
            .values()
            .find(|i| i.info.name == name)
            .unwrap_or_else(|| panic!("{name}"))
            .info
            .test
    };
    for name in ["works", "loose", "outside", "waits"] {
        assert!(is_test(name), "{name}");
    }
    for name in ["helper", "only", "fixture", "util", "setup", "real"] {
        assert!(!is_test(name), "{name}");
    }
}

#[test]
fn changes_outside_items_are_counted() {
    let base = write_crate(&[(
        "src/lib.rs",
        "use std::cell::Cell;\n\nregister! { Cell<u8> }\n\nextern \"C\" {\n    fn abs(x: i32) -> i32;\n}\n\npub fn f() -> u8 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::f(), 1); }\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::cell::Cell;\n\nregister! { Cell<u16> }\n\nextern \"C\" {\n    fn abs(x: i64) -> i64;\n}\n\npub fn f() -> u8 {\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::f(), 2); }\n}\n",
    )]);
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let lib = out.files.iter().find(|f| f.path == "src/lib.rs").unwrap();
    assert!(lib.analyzed);
    // The macro call and the extern block are parts of their own; no
    // other line changed. The changes in `f` and in the test are inside
    // items.
    assert_eq!(lib.outside_items, 0, "{:#?}", lib.hunks);
    let parts: Vec<(&str, &str)> = lib
        .parts
        .iter()
        .map(|p| (p.name.as_str(), p.kind.as_str()))
        .collect();
    assert_eq!(
        parts,
        [("register!", "macro call"), ("extern \"C\"", "extern"),]
    );
    assert!(out.items["t::tests::t"].info.test_only);
    // Imports spread over several lines and attributes of module
    // declarations are not code outside items.
    let base = write_crate(&[(
        "src/lib.rs",
        "use std::{\n    cell::Cell,\n};\npub fn f() {}\n",
    )]);
    let head = write_crate(&[
        (
            "src/lib.rs",
            "use std::{\n    cell::{Cell, RefCell},\n    rc::Rc,\n};\n#[cfg(feature = \"x\")]\n#[path = \"other.rs\"]\nmod m;\npub fn f() {}\n",
        ),
        ("src/other.rs", "pub fn g() {}\n"),
    ]);
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let lib = out.files.iter().find(|f| f.path == "src/lib.rs").unwrap();
    assert_eq!(lib.outside_items, 0, "{:#?}", lib.hunks);
    // The demo's changes are all inside items or imports.
    let demo =
        crate::source::Checkout::from_dirs(&fixture("base"), &fixture("head"), Trust::Untrusted)
            .unwrap();
    let out = crate::analyze_checkout(&demo, false, Trust::Untrusted);
    for f in out.files.iter().filter(|f| f.analyzed) {
        assert_eq!(f.outside_items, 0, "{}: {:#?}", f.path, f.hunks);
    }
}

#[test]
fn statics_of_thread_local_and_lazy_static_are_items() {
    let base = write_crate(&[(
        "src/lib.rs",
        "use std::cell::Cell;\n\nthread_local! {\n    static N: Cell<u8> = const { Cell::new(0) };\n}\n\npub fn get() -> u8 {\n    N.get()\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::cell::Cell;\n\nthread_local! {\n    /// The count.\n    static N: Cell<u16> = const { Cell::new(0) };\n    pub static M: u8 = 1\n}\n\nlazy_static::lazy_static! {\n    static ref NAMES: Vec<&'static str> = vec![\"a\"];\n}\n\npub fn get() -> u16 {\n    N.get() + NAMES.len() as u16\n}\n",
    )]);
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let n = &out.items["t::N"];
    assert_eq!(n.status, Status::Changed);
    assert_eq!(n.info.kind, Kind::Static);
    assert_eq!(
        n.info.sig,
        "thread_local! { static N: Cell<u16> = /* … */; }"
    );
    assert_eq!(n.info.docs, "The count.");
    assert_eq!(out.items["t::M"].status, Status::Added);
    assert!(out.items["t::M"].info.public);
    let names = &out.items["t::NAMES"];
    assert_eq!(names.status, Status::Added);
    assert_eq!(
        names.info.sig,
        "lazy_static! { static ref NAMES: Vec<&'static str> = vec![\"a\"]; }"
    );
    // Reading them is a use, which links them into `get`'s call graph.
    let uses: Vec<&str> = out.items["t::get"]
        .info
        .uses
        .iter()
        .map(|u| u.to.as_str())
        .collect();
    assert!(
        uses.contains(&"t::N") && uses.contains(&"t::NAMES"),
        "{uses:?}"
    );
    // Nothing is left outside the items: no macro call box, no lines.
    let lib = out.files.iter().find(|f| f.path == "src/lib.rs").unwrap();
    assert_eq!(lib.outside_items, 0, "{:#?}", lib.hunks);
    assert!(lib.parts.is_empty(), "{:#?}", lib.parts);
}

#[test]
fn lines_outside_items_leave_out_the_lines_of_items() {
    // A new struct whose last lines repeat those of the struct before it,
    // and a comment after it, which a `stage` page counts as outside every
    // item, with the blank line next to it.
    let old = "pub struct A {\n    pub id: u32,\n    /// Named layers.\n    pub layers: Vec<String>,\n}\n\npub fn f() {}\n";
    let new = "pub struct A {\n    pub id: u32,\n    /// Named layers.\n    pub layers: Vec<String>,\n}\n\npub struct B {\n    pub name: String,\n    /// Named layers.\n    pub layers: Vec<String>,\n}\n// More follow.\n\npub fn f() {}\n";
    let (base, head) = (
        write_crate(&[("src/lib.rs", old)]),
        write_crate(&[("src/lib.rs", new)]),
    );
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let mut lib = out
        .files
        .iter()
        .find(|f| f.path == "src/lib.rs")
        .unwrap()
        .clone();
    // As `stage` makes them.
    let (o, n) = crate::item_lines(out.items.values(), &lib.path);
    lib.hunks = crate::files::hunks_apart(old, new, &o, &n);
    let crate::files::Outside { count, hunks, .. } =
        crate::files::outside_items(&lib, out.items.values(), (old, new), true);
    // Only lines 12 and 13 are outside; `B` (lines 7 to 11) shows its own
    // lines, so they are not context here.
    assert_eq!(count, 2, "{hunks:#?}");
    assert_eq!(
        crate::files::changed_lines(&hunks),
        (vec![12, 13], vec![]),
        "{hunks:#?}"
    );
}

/// On a `stage` page, the lines of a new module that are no item's (its
/// docs, imports, `impl` headers and closing braces, and its `mod`
/// declaration) are staged with its items rather than shown as lines
/// outside items. A changed inner attribute of a module whose docs did
/// not change has no item to go with, and stays outside items.
#[test]
fn stage_lines_that_go_with_items() {
    let old_lib = "//! Shapes.\nmod fill;\n";
    let new_lib = "//! Shapes.\n#![allow(dead_code)]\nmod fill;\nmod outline;\n";
    let outline = "//! Outlines of shapes.\n\nuse std::collections::BTreeMap;\nuse std::fmt;\n\npub struct Outline {\n    points: BTreeMap<u32, f32>,\n}\n\nimpl Outline {\n    pub fn new() -> Self {\n        Outline { points: BTreeMap::new() }\n    }\n\n    // Others follow.\n}\n\nimpl fmt::Debug for Outline {\n    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {\n        write!(f, \"Outline\")\n    }\n}\n";
    let fill = "pub fn fill() {}\n";
    let (base, head) = (
        write_crate(&[("src/lib.rs", old_lib), ("src/fill.rs", fill)]),
        write_crate(&[
            ("src/lib.rs", new_lib),
            ("src/fill.rs", fill),
            ("src/outline.rs", outline),
        ]),
    );
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let mut out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let mut outside = |path: &str, old: &str, new: &str| {
        let mut f = out.files.iter().find(|f| f.path == path).unwrap().clone();
        // As `stage` makes them.
        crate::attach_blank_lines(&mut out.items, path, (old, new));
        let (o, n) = crate::item_lines(out.items.values(), path);
        f.hunks = crate::files::hunks_apart(old, new, &o, &n);
        crate::files::outside_items(&f, out.items.values(), (old, new), true)
    };
    // The new file: nothing is left outside items.
    let new_file = outside("src/outline.rs", "", outline);
    assert_eq!(new_file.count, 0, "{:#?}", new_file.hunks);
    let held: Vec<(model::HeldKind, Vec<u32>, Vec<String>)> = new_file
        .held
        .iter()
        .map(|h| (h.kind, h.new.clone(), h.items.clone()))
        .collect();
    let all: Vec<String> = [
        "t::outline::Outline",
        "t::outline::Outline::new",
        "t::outline::Outline::<impl Debug>",
        "t::outline::Outline::<impl Debug>::fmt",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        held,
        [
            // The docs and the blank line after them, with every item.
            (model::HeldKind::ModuleDocs, vec![1, 2], all.clone()),
            // The header, the comment in the block and its closing brace,
            // with the method in it (the blank line after the method is
            // the method's).
            (
                model::HeldKind::ImplBlock,
                vec![10, 15, 16],
                vec!["t::outline::Outline::new".to_string()]
            ),
        ]
    );
    // Both imports, with the items that use them: `fmt` is used through
    // its path.
    let imports: Vec<(Vec<u32>, Vec<String>)> = new_file
        .imports
        .iter()
        .map(|i| (i.new.clone(), i.items.clone()))
        .collect();
    assert_eq!(
        imports,
        [(
            vec![3, 4],
            [
                "t::outline::Outline",
                "t::outline::Outline::new",
                "t::outline::Outline::<impl Debug>",
                "t::outline::Outline::<impl Debug>::fmt",
            ]
            .map(String::from)
            .to_vec()
        )]
    );
    // The parent: `mod outline;` goes with the new module's items. The new
    // inner attribute has nothing to go with: the crate's docs are
    // unchanged.
    let lib = outside("src/lib.rs", old_lib, new_lib);
    let held: Vec<(model::HeldKind, Option<&str>, Vec<u32>)> = lib
        .held
        .iter()
        .map(|h| (h.kind, h.module.as_deref(), h.new.clone()))
        .collect();
    assert_eq!(
        held,
        [(model::HeldKind::ModDecl, Some("t::outline"), vec![4])]
    );
    assert_eq!(lib.held[0].items, all);
    assert_eq!(lib.count, 1, "{:#?}", lib.hunks);
    assert!(
        lib.hunks.iter().any(|l| l.1 == "#![allow(dead_code)]"),
        "{:#?}",
        lib.hunks
    );
}

/// On a `stage` page, the blank line after an item that moved to another
/// file is staged with it, if both files have one.
#[test]
fn blank_lines_after_moved_items_go_with_them() {
    let f =
        "fn total(xs: &[u32], scale: u32) -> u32 {\n    xs.iter().map(|x| x * scale).sum()\n}\n";
    let g = "fn count(xs: &[u32], least: u32) -> usize {\n    xs.iter().filter(|x| **x > least).count()\n}\n";
    let old = format!("{f}\n{g}\nfn a() {{}}\n");
    let new = format!("fn b() {{}}\n\n{f}\n{g}");
    let base = write_crate(&[
        ("src/lib.rs", "mod a;\nmod b;\n"),
        ("src/a.rs", &old),
        ("src/b.rs", "fn b() {}\n"),
    ]);
    let head = write_crate(&[
        ("src/lib.rs", "mod a;\nmod b;\n"),
        ("src/a.rs", "fn a() {}\n"),
        ("src/b.rs", &new),
    ]);
    let mut out = analyze_dirs(base.path(), head.path());
    let read = |dir: &tempfile::TempDir, file: &str| {
        std::fs::read_to_string(dir.path().join(file)).unwrap()
    };
    crate::attach_moved_blank_lines(&mut out.items, |f| read(&base, f), |f| read(&head, f));
    let last = |id: &str| out.items[id].source.last().unwrap().clone();
    assert_eq!(last("t::b::total"), model::SourceLine(' ', String::new()));
    // The file ends after it now.
    assert_eq!(last("t::b::count"), model::SourceLine(' ', "}".into()));
}

/// On a `stage` page, a blank line that separates a new or removed item
/// from the next one is that item's, not a change outside every item.
#[test]
fn blank_lines_between_items_go_with_them() {
    let outside = |old: &str, new: &str| {
        let (base, head) = (
            write_crate(&[("src/lib.rs", old)]),
            write_crate(&[("src/lib.rs", new)]),
        );
        let checkout =
            crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
        let mut out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
        let mut lib = out
            .files
            .iter()
            .find(|f| f.path == "src/lib.rs")
            .unwrap()
            .clone();
        // As `stage` makes them.
        crate::attach_blank_lines(&mut out.items, &lib.path, (old, new));
        let (o, n) = crate::item_lines(out.items.values(), &lib.path);
        lib.hunks = crate::files::hunks_apart(old, new, &o, &n);
        let crate::files::Outside { count, hunks, .. } =
            crate::files::outside_items(&lib, out.items.values(), (old, new), true);
        (count, hunks, out.items)
    };
    // After a new struct (the diff puts the blank line after it).
    let (count, hunks, items) = outside(
        "pub struct A;\n\npub fn f() {}\n",
        "pub struct A;\n\npub struct B {\n    x: u8,\n}\n\npub fn f() {}\n",
    );
    assert_eq!(count, 0, "{hunks:#?}");
    let b = &items["t::B"];
    assert_eq!(
        b.source.last(),
        Some(&model::SourceLine('+', String::new()))
    );
    assert_eq!(b.info.line, 3);
    // Before a new function at the end of the file: its first line.
    let (count, hunks, items) = outside("pub fn f() {}\n", "pub fn f() {}\n\npub fn g() {}\n");
    assert_eq!(count, 0, "{hunks:#?}");
    let g = &items["t::g"];
    assert_eq!(g.source[0], model::SourceLine('+', String::new()));
    assert_eq!(g.info.line, 2);
    // A removed function and the blank line after it.
    let (count, hunks, _) = outside(
        "pub fn f() {}\n\npub fn g() {}\n\npub fn h() {}\n",
        "pub fn f() {}\n\npub fn h() {}\n",
    );
    assert_eq!(count, 0, "{hunks:#?}");
}

/// On a `stage` page, the blank lines around the `impl` blocks of a
/// removed file are staged with its items: the file has nothing of its
/// own to show. A blank line that is a file's only change stays.
#[test]
fn leftover_blank_lines_go_with_the_items_next_to_them() {
    let lib = "mod gauge;\npub mod dial;\n";
    let gauge = "pub struct Gauge {\n    level: u32,\n}\n\nimpl Gauge {\n    pub fn new() -> Self {\n        Gauge { level: 0 }\n    }\n}\n\nimpl Gauge {\n    pub fn level(&self) -> u32 {\n        self.level\n    }\n}\n\npub fn reset() {}\n";
    let dial = "pub fn a() {}\npub fn b() {}\n";
    let new_dial = "pub fn a() {}\n\npub fn b() {}\n";
    let (base, head) = (
        write_crate(&[
            ("src/lib.rs", lib),
            ("src/gauge.rs", gauge),
            ("src/dial.rs", dial),
        ]),
        write_crate(&[("src/lib.rs", "pub mod dial;\n"), ("src/dial.rs", new_dial)]),
    );
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let mut out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let mut outside = |path: &str, old: &str, new: &str| {
        let mut f = out.files.iter().find(|f| f.path == path).unwrap().clone();
        // As `stage` makes them.
        crate::attach_blank_lines(&mut out.items, path, (old, new));
        let (o, n) = crate::item_lines(out.items.values(), path);
        f.hunks = crate::files::hunks_apart(old, new, &o, &n);
        crate::files::outside_items(&f, out.items.values(), (old, new), true)
    };
    let gone = outside("src/gauge.rs", gauge, "");
    assert_eq!(gone.count, 0, "{:#?}", gone.hunks);
    assert!(gone.hunks.is_empty(), "{:#?}", gone.hunks);
    let blank: Vec<(Vec<u32>, Vec<&str>)> = gone
        .held
        .iter()
        .filter(|h| h.kind == model::HeldKind::BlankLines)
        .map(|h| (h.old.clone(), h.items.iter().map(String::as_str).collect()))
        .collect();
    // After the closing brace of each block, with the block's method.
    assert_eq!(
        blank,
        [
            (vec![10], vec!["t::gauge::Gauge::new"]),
            (vec![16], vec!["t::gauge::Gauge::level"]),
        ]
    );
    let only_blank = outside("src/dial.rs", dial, new_dial);
    assert_eq!(only_blank.count, 1, "{:#?}", only_blank.held);
}

/// On a `stage` page, a private import that only follows items to where
/// they moved is staged with them; other changes of imports that no item
/// needs are summed up.
#[test]
fn imports_of_moved_items() {
    let gauge = |name: &str, op: &str| {
        format!(
            "pub struct {name} {{\n    pub level: f32,\n    pub count: u32,\n}}\n\nimpl {name} {{\n    pub fn add(&mut self, reading: f32) {{\n        self.count += 1;\n        self.level = self.level.{op}(reading);\n    }}\n}}\n"
        )
    };
    let (peak, low) = (gauge("PeakGauge", "max"), gauge("LowGauge", "min"));
    let store = "pub struct Store;\npub struct Backup;\n";
    let outside = |old: &str, new: &str| {
        let base = write_crate(&[
            (
                "src/lib.rs",
                "pub mod store;\npub mod peak;\npub mod low;\npub mod panel;\n",
            ),
            ("src/store.rs", store),
            ("src/peak.rs", &peak),
            ("src/low.rs", &low),
            ("src/panel.rs", old),
        ]);
        let head = write_crate(&[
            (
                "src/lib.rs",
                "pub mod store;\npub mod gauges;\npub mod panel;\n",
            ),
            ("src/store.rs", store),
            ("src/gauges.rs", &format!("{peak}\n{low}")),
            ("src/panel.rs", new),
        ]);
        let checkout =
            crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
        let mut out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
        let path = "src/panel.rs";
        let mut f = out.files.iter().find(|f| f.path == path).unwrap().clone();
        // As `stage` makes them.
        crate::attach_blank_lines(&mut out.items, path, (old, new));
        let (o, n) = crate::item_lines(out.items.values(), path);
        f.hunks = crate::files::hunks_apart(old, new, &o, &n);
        crate::files::outside_items(&f, out.items.values(), (old, new), true)
    };
    let user = "\npub fn show(p: &PeakGauge, l: &LowGauge, _: &Store) -> f32 {\n    p.level + l.level\n}\n";
    let old = format!(
        "use super::{{\n    store::Store, peak::PeakGauge,\n    low::LowGauge,\n}};\n{user}"
    );
    // Only the paths of the moved items changed, and how the lines wrap.
    let new = format!(
        "use super::{{\n    store::Store,\n    gauges::{{LowGauge, PeakGauge}},\n}};\n{user}"
    );
    let moved = outside(&old, &new);
    assert_eq!(moved.count, 0, "{:#?}", moved.hunks);
    assert!(moved.hunks.is_empty() && moved.only_imports.is_none());
    let [import] = &moved.imports[..] else {
        panic!("{:#?}", moved.imports);
    };
    assert_eq!(
        import.items,
        ["t::gauges::PeakGauge", "t::gauges::LowGauge"]
    );
    assert_eq!(
        (&import.old[..], &import.new[..]),
        (&[2, 3][..], &[2, 3][..])
    );

    // The outer line of the declaration changed, not those of the names.
    let two = |module: &str| {
        format!("use crate::{module}::{{\n    PeakGauge,\n}};\nfn f(_: &PeakGauge) {{}}\n")
    };
    let moved = outside(&two("peak"), &two("gauges"));
    assert_eq!(moved.count, 0, "{:#?}", moved.hunks);

    // Another name that no item uses: shown, in one line.
    let more = new.replace("    store::Store,", "    store::{Backup, Store},");
    let more = outside(&old, &more);
    assert_eq!(more.count, 4, "{:#?}", more.hunks);
    let imports = more.only_imports.unwrap();
    assert_eq!(imports.added, ["Backup"]);
    assert!(imports.removed.is_empty() && imports.edited.is_empty());
    let gauges = "gauges".to_string();
    assert_eq!(
        imports.repathed,
        [
            ("LowGauge".to_string(), format!("super::{gauges}")),
            ("PeakGauge".to_string(), format!("super::{gauges}")),
        ]
    );
    // Attributes, and the same import written differently.
    let edited = outside(
        "use super::store::Store;\nuse crate::store::Backup;\n",
        "#[cfg(test)]\nuse super::store::Store;\nuse super::store::Backup;\n",
    );
    let imports = edited.only_imports.unwrap();
    assert_eq!(imports.edited, ["Store"]);
    assert!(imports.added.is_empty() && imports.repathed.is_empty());

    // A re-export can change the public API: always shown as it is.
    let public = outside(
        "pub use super::peak::PeakGauge;\n",
        "pub use super::gauges::PeakGauge;\n",
    );
    assert_eq!(public.count, 2, "{:#?}", public.hunks);
    assert!(public.only_imports.is_none());
    // Code next to the import: no summary of the imports alone.
    let code = outside(
        "use super::store::Store;\n",
        "use super::store::Backup;\n// Panels.\n",
    );
    assert!(code.count > 0 && code.only_imports.is_none());
}

/// On a `stage` page, a module whose items all moved leaves nothing behind:
/// its `use` lines and its declaration go with all of its items together.
#[test]
fn a_moved_module_leaves_no_lines_outside_items() {
    let code = "use std::collections::BTreeMap;\nuse std::io::Write;\n\npub struct Log {\n    pub lines: BTreeMap<u32, String>,\n    pub level: u8,\n}\n\npub fn save(log: &Log, out: &mut Vec<u8>) {\n    for (at, line) in &log.lines {\n        writeln!(out, \"{at}: {line}\").unwrap();\n    }\n}\n";
    let (old_lib, new_lib) = ("mod log;\n", "mod journal;\n");
    let (base, head) = (
        write_crate(&[("src/lib.rs", old_lib), ("src/log.rs", code)]),
        write_crate(&[("src/lib.rs", new_lib), ("src/journal.rs", code)]),
    );
    let checkout =
        crate::source::Checkout::from_dirs(base.path(), head.path(), Trust::Untrusted).unwrap();
    let mut out = crate::analyze_checkout(&checkout, false, Trust::Untrusted);
    let mut outside = |path: &str, old: &str, new: &str| {
        let mut f = out.files.iter().find(|f| f.path == path).unwrap().clone();
        // As `stage` makes them.
        crate::attach_blank_lines(&mut out.items, path, (old, new));
        let (o, n) = crate::item_lines(out.items.values(), path);
        f.hunks = crate::files::hunks_apart(old, new, &o, &n);
        crate::files::outside_items(&f, out.items.values(), (old, new), true)
    };
    let items = ["t::journal::Log", "t::journal::save"];
    let old = outside("src/log.rs", code, "");
    assert_eq!(old.count, 0, "{:#?}", old.hunks);
    let imports = &old.held[0];
    assert_eq!(imports.kind, model::HeldKind::Imports);
    assert_eq!((&imports.old[..], imports.all), (&[1, 2][..], true));
    assert_eq!(imports.items, items);
    let lib = outside("src/lib.rs", old_lib, new_lib);
    assert_eq!(lib.count, 0, "{:#?}", lib.hunks);
    let decls: Vec<(&str, bool)> = (lib.held.iter())
        .map(|h| (h.module.as_deref().unwrap(), h.all))
        .collect();
    assert_eq!(decls, [("t::journal", false), ("t::log", true)]);
    assert!(lib.held.iter().all(|h| h.items == items));
}

#[test]
fn mutual_glob_imports_stay_fast() {
    let n = 10;
    let mut files: Vec<(String, String)> = vec![(
        "src/lib.rs".into(),
        (0..n)
            .map(|i| format!("mod m{i};\npub use m{i}::*;\n"))
            .collect(),
    )];
    for i in 0..n {
        files.push((
            format!("src/m{i}.rs"),
            format!("use super::*;\npub fn a{i}() {{ b{i}(); x(); }}\npub fn b{i}() {{ Vec::<u8>::new(); }}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let dir = write_crate(&refs);
    let start = std::time::Instant::now();
    let out = analyze_dirs(dir.path(), dir.path());
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    let a = &out.items["t::m3::a3"].info;
    assert!(a.calls.iter().any(|c| c.to == "t::m3::b3"));
}

/// Analyzes one tree with rust-analyzer's public API.
#[cfg(feature = "semantic")]
fn analyze_semantic(dir: &Path) -> crate::analyze::Analysis {
    let mut analysis = Analyzer::run(dir, &crate::source::find_crates(dir));
    crate::semantic::refine(
        dir,
        dir,
        &[dir.to_path_buf()],
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    analysis
}

/// Analyzing one crate of a workspace from its directory, the types of the
/// workspace's other crates are described too, with where they are defined
/// instead of a guessed docs.rs link.
#[cfg(feature = "semantic")]
#[test]
fn semantic_externals_of_other_workspace_crates() {
    let ws = tempfile::tempdir().unwrap();
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/app\", \"crates/shared\"]\nresolver = \"2\"\n",
        ),
        (
            "crates/shared/Cargo.toml",
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "crates/shared/src/lib.rs",
            "/// A handle.\npub struct Handle;\n",
        ),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nshared = { path = \"../shared\" }\n",
        ),
        (
            "crates/app/src/lib.rs",
            "pub fn get() -> shared::Handle {\n    shared::Handle\n}\n",
        ),
    ];
    for (path, text) in files {
        let p = ws.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let app = ws.path().join("crates/app");
    let mut analysis = Analyzer::run(&app, &crate::source::find_crates(&app));
    crate::semantic::refine(
        &app,
        ws.path(),
        std::slice::from_ref(&app),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    let ext = &analysis.externals["shared::Handle"];
    assert_eq!(ext.docs, "A handle.");
    assert_eq!(ext.location.as_deref(), Some("crates/shared/src/lib.rs:2"));
    assert_eq!(ext.url, None);
    // Only the analyzed directory: outside it, nothing is described.
    let mut analysis = Analyzer::run(&app, &crate::source::find_crates(&app));
    crate::semantic::refine(
        &app,
        &app,
        std::slice::from_ref(&app),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    assert!(!analysis.externals.contains_key("shared::Handle"));
}

/// A type that a dependency re-exports from another crate, as `serde` does
/// with `serde_core`'s, is described under the path the code names it by,
/// also as a generic argument of a call.
#[cfg(feature = "semantic")]
#[test]
fn semantic_externals_reexported_from_another_crate() {
    let ws = tempfile::tempdir().unwrap();
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n",
        ),
        (
            "crates/facade_core/Cargo.toml",
            "[package]\nname = \"facade_core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "crates/facade_core/src/lib.rs",
            "pub mod de {\n    mod any;\n    pub use any::Any;\n}\n",
        ),
        (
            "crates/facade_core/src/de/any.rs",
            "/// Anything.\npub struct Any;\n",
        ),
        (
            "crates/facade/Cargo.toml",
            "[package]\nname = \"facade\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nfacade_core = { path = \"../facade_core\" }\n",
        ),
        ("crates/facade/src/lib.rs", "pub use facade_core::de;\n"),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nfacade = { path = \"../facade\" }\n",
        ),
        (
            "crates/app/src/lib.rs",
            "pub fn size() -> usize {\n    std::mem::size_of::<facade::de::Any>()\n}\n",
        ),
    ];
    for (path, text) in files {
        let p = ws.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let app = ws.path().join("crates/app");
    let mut analysis = Analyzer::run(&app, &crate::source::find_crates(&app));
    crate::semantic::refine(
        &app,
        ws.path(),
        std::slice::from_ref(&app),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    let refs = &analysis.items["app::size"].info.source_refs;
    assert_eq!(refs["2:24"].path, "facade::de::Any");
    let ext = &analysis.externals["facade::de::Any"];
    assert_eq!(ext.module, "facade_core::de::any");
    assert_eq!(ext.docs, "Anything.");
}

/// A method call to a method outside the analyzed crates links to its
/// description: a trait impl's method (`BufWriter`'s `flush`) as the
/// trait's method, under the path the code would import it by and with
/// the page rustdoc documents it on, not the private module that defines
/// it.
#[cfg(feature = "semantic")]
#[test]
fn semantic_external_method_calls() {
    let ws = tempfile::tempdir().unwrap();
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/app\", \"crates/shared\"]\nresolver = \"2\"\n",
        ),
        (
            "crates/shared/Cargo.toml",
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "crates/shared/src/lib.rs",
            "pub struct Counter(pub u32);\nimpl Counter {\n    /// Counts one.\n    pub fn bump(&mut self) {\n        self.0 += 1;\n    }\n}\n",
        ),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nshared = { path = \"../shared\" }\n",
        ),
        (
            "crates/app/src/lib.rs",
            concat!(
                "use std::io::{BufWriter, Write};\n",
                "\n",
                "pub fn save(out: std::fs::File, names: &[&str], c: &mut shared::Counter) -> std::io::Result<usize> {\n",
                "    let mut writer = BufWriter::new(out);\n",
                "    writer.flush()?;\n",
                "    let mut all = Vec::new();\n",
                "    all.push(names.len());\n",
                "    c.bump();\n",
                "    Ok(names.iter().map(|n| n.trim().len()).sum())\n",
                "}\n",
            ),
        ),
    ];
    for (path, text) in files {
        let p = ws.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let app = ws.path().join("crates/app");
    let mut analysis = Analyzer::run(&app, &crate::source::find_crates(&app));
    crate::semantic::refine(
        &app,
        ws.path(),
        std::slice::from_ref(&app),
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &Default::default(),
        &mut analysis,
    )
    .unwrap();
    let refs = &analysis.items["app::save"].info.source_refs;
    let at = |key: &str| refs.get(key).map(|r| (r.id.as_deref(), r.path.as_str()));
    // `writer.flush()`: `Write::flush`, not `BufWriter`'s impl of it.
    assert_eq!(at("5:11"), Some((None, "std::io::Write::flush")));
    let flush = &analysis.externals["std::io::Write::flush"];
    assert_eq!(flush.kind, model::Kind::Method);
    assert_eq!(
        (flush.module.as_str(), flush.name.as_str()),
        ("std::io::Write", "flush")
    );
    assert_eq!(
        flush.url.as_deref(),
        Some("https://doc.rust-lang.org/stable/std/io/trait.Write.html#tymethod.flush")
    );
    assert!(flush.docs.starts_with("Flushes"), "{}", flush.docs);
    // An inherent method of a prelude type, under its public path.
    assert_eq!(at("7:8"), Some((None, "std::vec::Vec::push")));
    assert_eq!(
        analysis.externals["std::vec::Vec::push"].url.as_deref(),
        Some("https://doc.rust-lang.org/stable/std/vec/struct.Vec.html#method.push")
    );
    // A provided method of a trait defined in a private module of `core`.
    assert_eq!(at("9:20"), Some((None, "std::iter::Iterator::map")));
    assert_eq!(
        analysis.externals["std::iter::Iterator::map"]
            .url
            .as_deref(),
        Some("https://doc.rust-lang.org/stable/std/iter/trait.Iterator.html#method.map")
    );
    // A method of a primitive type.
    assert_eq!(at("9:30"), Some((None, "std::primitive::str::trim")));
    assert_eq!(
        analysis.externals["std::primitive::str::trim"]
            .url
            .as_deref(),
        Some("https://doc.rust-lang.org/stable/std/primitive.str.html#method.trim")
    );
    // A method of another crate of the checkout: where it is defined.
    assert_eq!(at("8:6"), Some((None, "shared::Counter::bump")));
    let bump = &analysis.externals["shared::Counter::bump"];
    assert_eq!(bump.location.as_deref(), Some("crates/shared/src/lib.rs:4"));
    assert_eq!(bump.url, None);
}

/// Calls inside `#[test]` functions resolve like any others, in unit tests
/// and in integration tests. rust-analyzer expands `#[test]` to
/// `#[cfg(test)]`, so without `cfg(test)` set the function's body is gone
/// and only paths still resolved, not methods or associated functions.
#[cfg(feature = "semantic")]
#[test]
fn semantic_calls_in_tests() {
    let body = "let s = S::new();\n    s.go();\n    free();";
    let dir = write_crate(&[
        (
            "src/lib.rs",
            &format!(
                "pub struct S;\n\
                 impl S {{\n    pub fn new() -> S {{ S }}\n    pub fn go(&self) {{}}\n}}\n\
                 pub fn free() {{}}\n\
                 pub fn plain() {{\n    {body}\n}}\n\
                 #[cfg(test)]\nmod tests {{\n    use super::*;\n    #[test]\n    fn unit() {{\n    {body}\n    }}\n}}\n"
            ),
        ),
        (
            "tests/it.rs",
            &format!(
                "use t::*;\n\
                 #[test]\nfn in_test() {{\n    {body}\n}}\n\
                 fn helper() {{\n    {body}\n}}\n"
            ),
        ),
    ]);
    let an = analyze_semantic(dir.path());
    let calls = |id: &str| -> Vec<String> {
        let info = &an.items[id].info;
        assert_eq!(info.unresolved_calls, 0, "{id}");
        info.calls.iter().map(|c| c.to.clone()).collect()
    };
    let all = ["t::S::go", "t::S::new", "t::free"];
    for id in [
        "t::plain",
        "t::tests::unit",
        "test:it::in_test",
        "test:it::helper",
    ] {
        assert_eq!(calls(id), all, "{id}");
    }
    // Code behind `cfg(test)` is still not public API.
    assert!(!an.items["t::tests::unit"].info.public);
}

/// rust-analyzer's resolved scopes decide the public API, with
/// `#[doc(hidden)]` and `#[doc(inline)]` taken into account like rustdoc.
#[cfg(feature = "semantic")]
#[test]
fn exact_public_api() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub mod a { pub struct InA; pub(crate) struct Crate; }\n\
         mod private { pub struct Thing; pub struct Twice; pub struct Gen; }\n\
         macro_rules! reexport { () => { pub use crate::private::Gen; } }\nreexport!();\n\
         #[doc(hidden)]\npub mod hidden { pub struct Inside; pub struct Shown; }\n\
         pub use private::Thing;\n\
         pub use a::InA;\n\
         #[doc(inline)]\npub use a::InA as Inlined;\n\
         pub use hidden::Shown;\n\
         #[doc(hidden)]\npub use private::Twice as HiddenTwice;\n\
         pub use private::Twice;\n\
         #[doc(hidden)]\npub fn secret() {}\n\
         pub struct S;\n\
         impl S { pub fn m(&self) {} #[doc(hidden)] pub fn h(&self) {} }\n\
         #[macro_export]\nmacro_rules! mac { () => {} }\n\
         pub use std::collections::HashMap;\n\
         pub use std::fmt::Display as Show;\n",
    )]);
    let an = analyze_semantic(dir.path());
    let paths = |id: &str| an.items[id].info.public_paths.clone();
    let public = |id: &str| an.items[id].info.public;
    // Definition path first, then `#[doc(inline)]`, then other re-exports.
    assert_eq!(paths("t::a::InA"), ["t::a::InA", "t::Inlined", "t::InA"]);
    assert!(!public("t::a::Crate"));
    assert_eq!(paths("t::private::Thing"), ["t::Thing"]);
    // Re-exports generated by macros count too.
    assert_eq!(paths("t::private::Gen"), ["t::Gen"]);
    // A hidden module hides the paths through it, not the re-exports.
    assert!(!public("t::hidden"));
    assert!(!public("t::hidden::Inside"));
    assert_eq!(paths("t::hidden::Shown"), ["t::Shown"]);
    // A hidden `pub use` hides only its own name.
    assert_eq!(paths("t::private::Twice"), ["t::Twice"]);
    assert!(!public("t::secret"));
    assert!(public("t::S::m"));
    assert!(!public("t::S::h"));
    assert_eq!(paths("t::mac"), ["t::mac"]);
    // Other crates' items that the crate re-exports are items of their own.
    let map = &an.items["t::<re-export std::collections::hash::map::HashMap>"].info;
    assert_eq!(map.kind, Kind::Struct);
    assert_eq!(map.public_paths, ["t::HashMap"]);
    assert_eq!(map.module, "t");
    assert_eq!(map.sig, "pub use std::collections::hash::map::HashMap;");
    assert!(map.docs.contains("hash map"), "{}", map.docs);
    let show = &an.items["t::<re-export core::fmt::Display>"].info;
    assert_eq!(show.kind, Kind::Trait);
    assert_eq!(show.sig, "pub use core::fmt::Display as Show;");
    assert_eq!(show.name, "Show");
}

#[test]
fn doc_hidden_is_not_public_api() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "#[doc(hidden)]\npub mod hidden { pub struct Inside; pub struct Shown; }\n\
         mod private { pub struct Twice; }\n\
         pub use hidden::Shown;\n\
         #[doc(hidden)]\npub use private::Twice as HiddenTwice;\n\
         pub use private::Twice;\n\
         #[doc(hidden)]\npub fn secret() {}\n\
         pub struct S;\n\
         impl S { pub fn m(&self) {} #[doc(hidden)] pub fn h(&self) {} }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let info = |id: &str| &out.items[id].info;
    assert!(!info("t::hidden").public);
    assert!(!info("t::hidden::Inside").public);
    assert_eq!(info("t::hidden::Shown").public_paths, ["t::Shown"]);
    assert_eq!(info("t::private::Twice").public_paths, ["t::Twice"]);
    assert!(!info("t::secret").public);
    assert!(info("t::S::m").public);
    assert!(!info("t::S::h").public);
}

#[test]
fn semver_labels_in_demo() {
    use model::ApiLevel;
    let out = demo();
    let level = |id: &str| out.items[id].api.as_ref().map(|a| a.level);
    // New variants of an exhaustive enum, a new parameter, a lost path.
    assert_eq!(level("tinycalc::Error"), Some(ApiLevel::Breaking));
    assert_eq!(level("tinycalc::eval::evaluate"), Some(ApiLevel::Breaking));
    assert_eq!(level("tinycalc::parser::Parser"), Some(ApiLevel::Breaking));
    assert_eq!(level("tinycalc::ast::Op"), Some(ApiLevel::Compatible));
    assert_eq!(level("tinycalc::env::Env"), Some(ApiLevel::Compatible));
    // Not public: no label.
    assert_eq!(level("tinycalc::eval::apply"), None);
}

#[test]
fn notes_on_fields_and_variants_carry_their_docs() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct Group {\n    /// The tabs.\n    pub tabs: Vec<String>,\n    /// Gone soon.\n    pub old: u8,\n}\n\npub enum Mode {\n    A,\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct Group {\n    /// The tabs.\n    pub tabs: Vec<u8>,\n    /// Expanded sections.\n    ///\n    /// More detail.\n    pub expanded: Vec<String>,\n    pub plain: u8,\n}\n\npub enum Mode {\n    A,\n    /// The new mode.\n    B,\n}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let docs = |id: &str| -> Vec<(String, Option<String>)> {
        out.items[id]
            .sig_diff
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .map(|n| (n.text.clone(), n.docs.clone()))
            .collect()
    };
    let group = docs("t::Group");
    let find = |list: &[(String, Option<String>)], what: &str| {
        list.iter()
            .find(|(t, _)| t.contains(what))
            .unwrap_or_else(|| panic!("{what} in {list:?}"))
            .1
            .clone()
    };
    assert_eq!(
        find(&group, "expanded"),
        Some("Expanded sections.\n\nMore detail.".to_string())
    );
    assert_eq!(find(&group, "tabs"), Some("The tabs.".to_string()));
    // A removed field shows its old docs; one without docs shows none.
    assert_eq!(find(&group, "old"), Some("Gone soon.".to_string()));
    assert_eq!(find(&group, "plain"), None);
    assert_eq!(
        find(&docs("t::Mode"), "`B`"),
        Some("The new mode.".to_string())
    );
}

#[test]
fn a_replaced_field_carries_both_docs() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct Shop {\n    /// The order ids.\n    pub ids: Vec<u32>,\n    pub open: bool,\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct Shop {\n    /// The orders.\n    pub orders: Vec<String>,\n    pub open: bool,\n}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let notes = &out.items["t::Shop"].sig_diff.as_ref().unwrap().notes;
    assert_eq!(notes.len(), 1, "{notes:?}");
    let n = &notes[0];
    assert_eq!(
        n.text,
        "field `pub ids: Vec<u32>` replaced by `pub orders: Vec<String>`"
    );
    assert_eq!(n.docs.as_deref(), Some("The orders."));
    assert_eq!(n.old_docs.as_deref(), Some("The order ids."));
}

#[test]
fn derives_count_and_their_order_does_not() {
    let base = write_crate(&[(
        "src/lib.rs",
        "#[derive(Clone, Debug, Hash)]\npub struct Key(pub u8);\n#[derive(Debug, Clone)]\npub struct Same;\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "#[derive(Clone, Debug)]\npub struct Key(pub u8);\n#[derive(Clone, Debug)]\npub struct Same;\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let key = &out.items["t::Key"];
    assert_eq!(key.status, Status::Changed);
    assert!(key.changes.signature);
    let api = key.api.as_ref().unwrap();
    assert_eq!(api.level, model::ApiLevel::Breaking);
    assert!(api.reasons[0].contains("`Hash`"), "{:?}", api.reasons);
    // Reordered, not changed.
    assert_eq!(out.items["t::Same"].status, Status::Unchanged);
}

#[test]
fn crate_versions_follow_the_workspace_and_publish() {
    let tree = |version: &str| {
        let dir = write_crate(&[
            ("src/lib.rs", ""),
            ("member/src/lib.rs", ""),
            (
                "member/Cargo.toml",
                "[package]\nname = \"member-crate\"\nversion.workspace = true\npublish = false\n",
            ),
            ("tool/src/main.rs", "fn main() {}"),
            ("tool/Cargo.toml", "[package]\nname = \"tool\"\n"),
        ]);
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!(
                "[workspace]\nmembers = [\"member\", \"tool\"]\n[workspace.package]\nversion = \"{version}\"\n[package]\nname = \"t\"\nversion = \"0.1.0\"\n"
            ),
        )
        .unwrap();
        dir
    };
    let (base, head) = (tree("1.4.2"), tree("2.0.0"));
    let versions = crate::source::crate_versions(base.path(), head.path());
    let v = |base: &str, head: &str, publish: bool| model::CrateVersion {
        base: Some(base.into()),
        head: Some(head.into()),
        publish,
        ..Default::default()
    };
    assert_eq!(versions["t"], v("0.1.0", "0.1.0", true));
    assert_eq!(versions["member_crate"], v("1.4.2", "2.0.0", false));
    // Binaries have no API.
    assert_eq!(versions.len(), 2, "{versions:?}");
}

#[test]
fn version_changes_cover_every_package_kind() {
    let tree = |workspace: &str, tool: &str, with_new: bool| {
        let mut files = vec![
            ("src/lib.rs", ""),
            ("member/src/lib.rs", ""),
            (
                "member/Cargo.toml",
                "[package]\nname = \"member-crate\"\nversion.workspace = true\n",
            ),
            ("tool/src/main.rs", "fn main() {}"),
            ("same/src/lib.rs", ""),
            (
                "same/Cargo.toml",
                "[package]\nname = \"same\"\nversion = \"3.0.0\"\n",
            ),
        ];
        if with_new {
            files.push(("new/src/lib.rs", ""));
            files.push(("new/Cargo.toml", "[package]\nname = \"new\"\n"));
        }
        let dir = write_crate(&files);
        std::fs::write(
            dir.path().join("tool/Cargo.toml"),
            format!("[package]\nname = \"tool\"\nversion = \"{tool}\"\npublish = false\n"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!(
                "[workspace]\nmembers = [\"member\", \"tool\", \"same\"]\n[workspace.package]\nversion = \"{workspace}\"\n[package]\nname = \"t\"\nversion.workspace = true\n"
            ),
        )
        .unwrap();
        dir
    };
    let (base, head) = (tree("1.4.2", "0.1.0", false), tree("2.0.0", "0.2.0", true));
    let changes = crate::source::version_changes(base.path(), head.path());
    let change = |package: &str, manifest: &str, versions: (&str, &str), publish, workspace| {
        model::VersionChange {
            package: package.into(),
            manifest: manifest.into(),
            base: versions.0.into(),
            head: versions.1.into(),
            publish,
            workspace,
        }
    };
    assert_eq!(
        changes,
        [
            // The root package first, then the others by path. A binary
            // counts too; unchanged and new packages don't.
            change("t", "Cargo.toml", ("1.4.2", "2.0.0"), true, true),
            change(
                "member-crate",
                "member/Cargo.toml",
                ("1.4.2", "2.0.0"),
                true,
                true
            ),
            change("tool", "tool/Cargo.toml", ("0.1.0", "0.2.0"), false, false),
        ]
    );
}

/// Two packages whose libraries have the same name (as dora's `dora-cli`
/// and its PyO3 twin `dora-cli-api-python`): the one whose package has the
/// name keeps it, even if it is found second, and the other is named after
/// its package instead of being left out.
#[test]
fn libraries_with_the_same_name_are_both_analyzed() {
    let dir = write_crate(&[
        ("src/lib.rs", ""),
        ("bin/cli/src/lib.rs", "pub fn run() {}\n"),
        (
            "bin/cli/Cargo.toml",
            "[package]\nname = \"dora-cli\"\nversion = \"1.0.0\"\n",
        ),
        ("py/src/lib.rs", "pub fn start() { dora_cli::run() }\n"),
        (
            "py/Cargo.toml",
            "[package]\nname = \"dora-cli-api-python\"\nversion = \"1.0.0\"\npublish = false\n[lib]\nname = \"dora_cli\"\n[dependencies]\ndora-cli = { path = \"../bin/cli\" }\n",
        ),
    ]);
    let versions = crate::source::crate_versions(dir.path(), dir.path());
    assert!(versions["dora_cli"].publish);
    assert!(!versions["dora_cli_api_python"].publish);
    let out = analyze_dirs(dir.path(), dir.path());
    assert!(out.items.contains_key("dora_cli::run"));
    let start = &out.items["dora_cli_api_python::start"].info;
    assert!(start.calls.iter().any(|c| c.to == "dora_cli::run"));
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn relaxed_semver_checks_lints_are_found() {
    let tree = |lints: &str| {
        let dir = write_crate(&[("src/lib.rs", "")]);
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"t\"\nversion = \"0.1.0\"\n\
                 [package.metadata.cargo-semver-checks.lints]\nworkspace = true\n{lints}"
            ),
        )
        .unwrap();
        dir
    };
    let base = tree("kept = \"warn\"\nraised = \"warn\"\nlowered = \"warn\"\n");
    let head = tree(
        "kept = \"warn\"\nraised = \"deny\"\nlowered = \"allow\"\n\
         new = { level = \"warn\" }\nnew_deny = \"deny\"\n\
         minor = { level = \"deny\", required-update = \"minor\" }\n\
         partial_ord_struct_fields_reordered = \"warn\"\n\
         function_now_const = \"warn\"\n\
         enum_must_use_added = { required-update = \"minor\" }\n\
         partial_ord_enum_variants_reordered = \"allow\"\n",
    );
    let changes = crate::source::semver_lint_changes(base.path(), head.path());
    let found: Vec<(&str, Option<&str>, &str)> = changes
        .iter()
        .map(|c| (c.lint.as_str(), c.base.as_deref(), c.head.as_str()))
        .collect();
    // Lints with other defaults (`partial_ord_struct_fields_reordered`
    // warns, `function_now_const` and `enum_must_use_added` require a
    // minor update) relax nothing, but a default-warn lint set to `allow`
    // does.
    assert_eq!(
        found,
        [
            ("lowered", Some("\"warn\""), "\"allow\""),
            (
                "minor",
                None,
                "{ level = \"deny\", required-update = \"minor\" }"
            ),
            ("new", None, "{ level = \"warn\" }"),
            ("partial_ord_enum_variants_reordered", None, "\"allow\""),
        ]
    );
    assert!(
        changes
            .iter()
            .all(|c| c.manifest == "Cargo.toml" && c.table == "package")
    );
}

#[test]
fn breaking_changes_can_be_allowed_per_crate() {
    let tree = |allowed: bool| {
        let dir = write_crate(&[("src/lib.rs", "")]);
        let meta = if allowed {
            "[package.metadata.rust-semantic-review]\nallow-breaking-changes = true\n"
        } else {
            ""
        };
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!("[package]\nname = \"t\"\nversion = \"0.1.0\"\n{meta}"),
        )
        .unwrap();
        dir
    };
    let (yes, no) = (tree(true), tree(false));
    let v = crate::source::crate_versions(yes.path(), yes.path());
    assert!(v["t"].allow_breaking && v["t"].allow_breaking_head);
    // Only the base's setting counts: a PR that adds it is noted, not
    // trusted.
    let v = crate::source::crate_versions(no.path(), yes.path());
    assert!(!v["t"].allow_breaking && v["t"].allow_breaking_head);
}

#[test]
fn unsafe_code_is_tracked_per_item() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct Buf(*mut u8);\n\
         unsafe impl Send for Buf {}\n\
         pub unsafe fn read(p: *const u8) -> u8 {\n    *p\n}\n\
         impl Buf {\n    pub fn first(&self) -> u8 {\n        self.peek()\n    }\n    \
         fn peek(&self) -> u8 {\n        0\n    }\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct Buf(*mut u8);\n\
         pub unsafe fn read(p: *const u8) -> u8 {\n    p.read()\n}\n\
         impl Buf {\n    pub fn first(&self) -> u8 {\n        self.peek()\n    }\n    \
         fn peek(&self) -> u8 {\n        unsafe { *self.0 }\n    }\n}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let changes = |id: &str| {
        out.items[id]
            .unsafe_code
            .iter()
            .map(|c| (c.status, c.kind, c.what.clone()))
            .collect::<Vec<_>>()
    };
    use model::UnsafeKind;
    assert_eq!(
        changes("t::read"),
        [(Status::Changed, UnsafeKind::Fn, "unsafe fn read".into())]
    );
    assert_eq!(
        changes("t::Buf::peek"),
        [(Status::Added, UnsafeKind::Block, "unsafe { … }".into())]
    );
    assert_eq!(
        out.items["t::Buf::peek"].unsafe_code[0].lines,
        Some((10, 10))
    );
    let removed: Vec<_> = out
        .items
        .values()
        .filter(|it| it.status == Status::Removed)
        .flat_map(|it| it.unsafe_code.iter().map(|c| (c.status, c.kind)))
        .collect();
    assert_eq!(removed, [(Status::Removed, UnsafeKind::Impl)]);
    // The impl and the method that only calls `peek` touch no unsafe code.
    assert!(changes("t::Buf::first").is_empty());
}

/// Where `unsafe_op_in_unsafe_fn` is denied, only the signature and the
/// `unsafe` blocks of an `unsafe fn` are unsafe code, not its whole body.
/// The level comes from the workspace's `[lints]` here, and attributes on
/// a module, an impl or the function change it.
#[test]
fn denied_unsafe_op_in_unsafe_fn_splits_fn_bodies() {
    let tree = |body: &str| {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"t\"]\n\n\
                 [workspace.lints.rust]\nunsafe_op_in_unsafe_fn = \"deny\"\n"
                    .to_string(),
            ),
            (
                "t/Cargo.toml",
                "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [lints]\nworkspace = true\n"
                    .to_string(),
            ),
            (
                "t/src/lib.rs",
                format!(
                    "pub unsafe fn split(p: *mut u8) {{\n    {body}\n    unsafe {{ *p = 1 }}\n}}\n\
                     #[allow(unsafe_op_in_unsafe_fn)]\n\
                     pub unsafe fn whole(p: *mut u8) {{\n    {body}\n    *p = 1;\n}}\n\
                     pub struct S;\n\
                     #[allow(unsafe_op_in_unsafe_fn)]\n\
                     impl S {{\n    pub unsafe fn whole_in_impl(p: *mut u8) {{\n        {body}\n        *p = 1;\n    }}\n}}\n\
                     #[allow(unsafe_op_in_unsafe_fn)]\n\
                     pub mod old {{\n    #[deny(unsafe_op_in_unsafe_fn)]\n    \
                     pub unsafe fn split_again(p: *mut u8) {{\n        {body}\n        unsafe {{ *p = 1 }}\n    }}\n}}\n"
                ),
            ),
        ];
        for (path, text) in files {
            let p = dir.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        dir
    };
    let base = tree("let a = 1;");
    let head = tree("let a = 2;");
    let out = analyze_dirs(base.path(), head.path());
    let changed = |id: &str| !out.items[id].unsafe_code.is_empty();
    assert!(!changed("t::split"));
    assert!(!changed("t::old::split_again"));
    assert!(changed("t::whole"));
    assert!(changed("t::S::whole_in_impl"));
}

/// A saved analysis, read back, gives the same comparison as analyzing
/// the tree again, also from another directory (a later run checks the
/// same tree out elsewhere).
#[cfg(feature = "semantic")]
#[test]
fn a_reused_analysis_compares_like_a_fresh_one() {
    let copy = |side: &str| {
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("cp")
            .arg("-r")
            .arg(fixture(side))
            .arg(dir.path().join("tree"))
            .status()
            .unwrap();
        assert!(status.success());
        dir
    };
    let (first, second) = (copy("head"), copy("head"));
    let (first, second) = (first.path().join("tree"), second.path().join("tree"));
    let key = crate::reuse::Key::new("tree", &first, false, true);
    let file = tempfile::tempdir().unwrap();
    let path = file.path().join("head-analysis.json.gz");
    crate::reuse::save(&path, &key, &(analyze_semantic(&first), "note".into())).unwrap();
    let (loaded, note) = crate::reuse::load(&path, &key).unwrap();
    assert_eq!(note, "note");

    let base = analyze_semantic(&fixture("base"));
    let compare = |head| {
        let out = merge::merge(base.clone(), head, demo().meta);
        serde_json::to_string(&out).unwrap()
    };
    assert_eq!(compare(loaded), compare(analyze_semantic(&second)));
}

#[test]
fn a_path_shortened_by_an_import_is_no_change() {
    // As in dora#4304: `std::process::Command::new` became `Command::new`
    // with a new `use std::process::Command`, in a function that changed.
    let base = write_crate(&[(
        "src/lib.rs",
        "mod m {\n    pub fn helper() {}\n}\n\
         pub fn f() -> u32 {\n    \
         let _ = std::process::Command::new(\"cargo\");\n    \
         crate::m::helper();\n    \
         1\n}\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::process::Command;\nuse m::helper;\n\
         mod m {\n    pub fn helper() {}\n}\n\
         pub fn f() -> u32 {\n    \
         let _ = Command::new(\"cargo\");\n    \
         helper();\n    \
         2\n}\n",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let f = &out.items["t::f"];
    assert_eq!(f.status, Status::Changed);
    let lines: Vec<(u32, u32)> = f.reformatted.iter().map(|g| (g.old, g.new)).collect();
    assert_eq!(lines, [(1, 1), (2, 2)], "{:#?}", f.reformatted);
    assert!(f.reformatted.iter().all(|g| g.only_reformatted()));
    assert_eq!(
        f.reformatted[0].requalified_removed[0].text,
        "std::process::"
    );
    assert_eq!(f.reformatted[1].requalified_removed[0].text, "crate::m::");
    // The changed line stays a change.
    assert_eq!(crate_lines_changed(f), ["    1", "    2"]);
}

#[test]
fn a_path_to_another_item_of_the_same_name_is_a_change() {
    // Shadowed by a new import of another `Command`, or unknown because
    // a glob import of another crate might bring one: shown as changed.
    let base = write_crate(&[(
        "src/lib.rs",
        "mod m {\n    pub struct Command;\n    impl Command {\n        pub fn new(_: &str) {}\n    }\n}\n\
         pub fn f() {\n    let _ = std::process::Command::new(\"cargo\");\n}\n",
    )]);
    for import in [
        "use m::Command;",
        "use std::process::*;\nuse std::os::unix::process::*;",
    ] {
        let head = write_crate(&[(
            "src/lib.rs",
            format!(
                "{import}\nmod m {{\n    pub struct Command;\n    impl Command {{\n        pub fn new(_: &str) {{}}\n    }}\n}}\n\
                 pub fn f() {{\n    let _ = Command::new(\"cargo\");\n}}\n"
            )
            .as_str(),
        )]);
        let out = analyze_dirs(base.path(), head.path());
        let f = &out.items["t::f"];
        assert!(f.reformatted.is_empty(), "{import}: {:#?}", f.reformatted);
    }
}

/// The source lines of an item that were removed or added and are not
/// part of a reformatted group.
fn crate_lines_changed(it: &model::Item) -> Vec<String> {
    let (mut o, mut n) = (0u32, 0u32);
    let mut out = Vec::new();
    for l in &it.source {
        let (side_old, i) = match l.0 {
            '-' => (true, o),
            '+' => (false, n),
            _ => {
                o += 1;
                n += 1;
                continue;
            }
        };
        let rf = it.reformatted.iter().any(|g| {
            let (start, len) = if side_old {
                (g.old, g.old_len)
            } else {
                (g.new, g.new_len)
            };
            (start..start + len).contains(&i)
        });
        if !rf {
            out.push(l.1.clone());
        }
        if side_old {
            o += 1;
        } else {
            n += 1;
        }
    }
    out
}

/// The analysis of `to` with the workspace loaded for `from` and then
/// given `to`'s files, and the statistics of that analysis.
#[cfg(feature = "semantic")]
fn analyze_semantic_after(
    from: &Path,
    to: &Path,
) -> (crate::analyze::Analysis, crate::semantic::Stats) {
    let mut cache = Default::default();
    let mut refine = |dir: &Path| {
        let mut analysis = Analyzer::run(dir, &crate::source::find_crates(dir));
        let stats = crate::semantic::refine(
            dir,
            dir,
            &[dir.to_path_buf()],
            Trust::Untrusted,
            None,
            &mut cache,
            &Default::default(),
            &mut analysis,
        )
        .unwrap();
        (analysis, stats)
    };
    refine(from);
    refine(to)
}

/// A workspace loaded for one tree and given the files of the next one
/// analyzes it as a fresh load does, with files added (the demo's
/// `env.rs`) and removed.
#[cfg(feature = "semantic")]
#[test]
fn updated_workspace_matches_a_fresh_load() {
    let json = |a: &crate::analyze::Analysis| serde_json::to_value(a).unwrap();
    for (from, to) in [("base", "head"), ("head", "base")] {
        let (from, to) = (fixture(from), fixture(to));
        let (updated, stats) = analyze_semantic_after(&from, &to);
        assert_eq!(
            stats.updated, 1,
            "the workspace is updated, not loaded again"
        );
        assert_eq!(json(&updated), json(&analyze_semantic(&to)));
    }
}

/// An added integration test is a crate of its own: the workspace is
/// loaded again, as only a load finds the new crate.
#[cfg(feature = "semantic")]
#[test]
fn added_target_loads_the_workspace_again() {
    let lib = ("src/lib.rs", "pub fn f() {}\n");
    let base = write_crate(&[lib]);
    let head = write_crate(&[lib, ("tests/it.rs", "#[test]\nfn t() {\n    t::f();\n}\n")]);
    let (updated, stats) = analyze_semantic_after(base.path(), head.path());
    assert_eq!(stats.updated, 0);
    assert!(
        updated.items["test:it::t"]
            .info
            .calls
            .iter()
            .any(|c| c.to == "t::f")
    );
}

/// An updated workspace keeps the descriptions of external items named
/// in crates that no change can affect, and describes the others again:
/// here `b` changed, so the description asked in `b` is made again and
/// the one asked in `c` is kept. Either way they are those of a fresh
/// load.
#[cfg(feature = "semantic")]
#[test]
fn updated_workspace_keeps_the_descriptions_of_unaffected_crates() {
    let c = (
        "c/src/lib.rs",
        "pub fn larger(x: u32, y: u32) -> u32 { std::cmp::max(x, y) }\n",
    );
    let b = |extra: &str| {
        format!(
            "pub fn total() -> u32 {{ std::cmp::min(a::length().get(), local()) }}\n\
             fn local() -> u32 {{ 2 }}\n{extra}"
        )
    };
    let base = write_workspace(&[c, ("b/src/lib.rs", &b(""))]);
    let head = write_workspace(&[c, ("b/src/lib.rs", &b("fn more() {}\n"))]);
    let (analysis, stats) = analyze_semantic_after(base.path(), head.path());
    assert_eq!(
        stats.updated, 1,
        "the workspace is updated, not loaded again"
    );
    assert_eq!(stats.kept_descriptions, 1);
    let json = |a: &crate::analyze::Analysis| serde_json::to_value(a).unwrap();
    assert_eq!(json(&analysis), json(&analyze_semantic(head.path())));
    for path in ["std::cmp::max", "std::cmp::min"] {
        assert!(analysis.externals.contains_key(path), "{path} is described");
    }
}

/// Writes a workspace of three crates: `b` depends on `a`, `c` on
/// neither. `files` replaces or adds files.
#[cfg(feature = "semantic")]
fn write_workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let manifest = |name: &str, deps: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}")
    };
    let mut all = std::collections::BTreeMap::from([
        (
            "Cargo.toml".to_string(),
            "[workspace]\nresolver = \"2\"\nmembers = [\"a\", \"b\", \"c\"]\n".to_string(),
        ),
        ("a/Cargo.toml".to_string(), manifest("a", "")),
        (
            "a/src/lib.rs".to_string(),
            "pub struct Meters(pub u32);\n\
             impl Meters {\n\
             \x20   pub fn get(&self) -> u32 { self.0 }\n\
             }\n\
             pub fn length() -> Meters { Meters(helper()) }\n\
             fn helper() -> u32 { 1 }\n"
                .to_string(),
        ),
        (
            "b/Cargo.toml".to_string(),
            manifest("b", "a = { path = \"../a\" }\n"),
        ),
        (
            "b/src/lib.rs".to_string(),
            "pub fn total() -> u32 { a::length().get() + local() }\n\
             fn local() -> u32 { 2 }\n"
                .to_string(),
        ),
        ("c/Cargo.toml".to_string(), manifest("c", "")),
        (
            "c/src/lib.rs".to_string(),
            "pub fn twice(x: u32) -> u32 { add(x, x) }\n\
             fn add(x: u32, y: u32) -> u32 { x.wrapping_add(y) }\n"
                .to_string(),
        ),
    ]);
    for (path, text) in files {
        all.insert(path.to_string(), text.to_string());
    }
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in all {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

/// Analyzes `from` and then `to` with one cache, and checks that `to`
/// took a new load whose result is that of a load without the cache.
/// Returns the analysis of `to` and how many functions kept their calls.
#[cfg(feature = "semantic")]
fn analyze_after_reload(from: &Path, to: &Path) -> (crate::analyze::Analysis, usize) {
    let mut cache = Default::default();
    let mut refine = |dir: &Path| {
        let mut analysis = Analyzer::run(dir, &crate::source::find_crates(dir));
        let stats = crate::semantic::refine(
            dir,
            dir,
            &[dir.to_path_buf()],
            Trust::Untrusted,
            None,
            &mut cache,
            &Default::default(),
            &mut analysis,
        )
        .unwrap();
        (analysis, stats)
    };
    refine(from);
    let (analysis, stats) = refine(to);
    assert_eq!(stats.updated, 0, "the workspace is loaded again");
    let json = |a: &crate::analyze::Analysis| serde_json::to_value(a).unwrap();
    assert_eq!(json(&analysis), json(&analyze_semantic(to)));
    (analysis, stats.kept)
}

/// The targets of an item's calls.
#[cfg(feature = "semantic")]
fn calls_of<'a>(analysis: &'a crate::analyze::Analysis, id: &str) -> Vec<&'a str> {
    let calls = &analysis.items[id].info.calls;
    calls.iter().map(|c| c.to.as_str()).collect()
}

/// When a changed manifest makes the next tree load its workspace again,
/// the functions of the crates that are the same in both trees keep
/// their calls: here those of `a` and `c`, but not of `b`, whose manifest
/// changed.
#[cfg(feature = "semantic")]
#[test]
fn reloaded_workspace_keeps_the_calls_of_unchanged_crates() {
    let base = write_workspace(&[]);
    let head = write_workspace(&[(
        "b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.2.0\"\n\n[dependencies]\na = { path = \"../a\" }\n",
    )]);
    let (analysis, kept) = analyze_after_reload(base.path(), head.path());
    // The three functions of `a` and the two of `c`.
    assert_eq!(kept, 5);
    assert_eq!(calls_of(&analysis, "a::length"), ["a::Meters", "a::helper"]);
    assert_eq!(calls_of(&analysis, "c::twice"), ["c::add"]);
    assert_eq!(
        calls_of(&analysis, "b::total"),
        ["a::Meters::get", "a::length", "b::local"]
    );
}

/// A crate whose own files are the same does not keep its calls when a
/// crate it depends on changed: `b::total`, unchanged, calls another
/// `get` once `a::length` returns another type.
#[cfg(feature = "semantic")]
#[test]
fn reloaded_workspace_resolves_dependents_of_changed_crates_again() {
    let base = write_workspace(&[]);
    let head = write_workspace(&[
        (
            "a/src/lib.rs",
            "pub struct Meters(pub u32);\n\
             impl Meters {\n\
             \x20   pub fn get(&self) -> u32 { self.0 }\n\
             }\n\
             pub struct Feet(pub u32);\n\
             impl Feet {\n\
             \x20   pub fn get(&self) -> u32 { self.0 }\n\
             }\n\
             pub fn length() -> Feet { Feet(helper()) }\n\
             fn helper() -> u32 { 1 }\n",
        ),
        // What makes the workspace load again.
        (
            "c/Cargo.toml",
            "[package]\nname = \"c\"\nversion = \"0.1.0\"\ndescription = \"c\"\n\n[dependencies]\n",
        ),
    ]);
    let (analysis, kept) = analyze_after_reload(base.path(), head.path());
    assert_eq!(kept, 0);
    assert_eq!(
        calls_of(&analysis, "b::total"),
        ["a::Feet::get", "a::length", "b::local"]
    );
}

/// A crate keeps its calls only if its configuration is the same too: a
/// feature that its manifest now turns on changes what its code is.
#[cfg(feature = "semantic")]
#[test]
fn reloaded_workspace_resolves_crates_with_new_cfgs_again() {
    let lib = "pub fn pick() -> u32 { imp() }\n\
               #[cfg(feature = \"big\")]\n\
               fn imp() -> u32 { large() }\n\
               #[cfg(not(feature = \"big\"))]\n\
               fn imp() -> u32 { small() }\n\
               fn large() -> u32 { 2 }\n\
               fn small() -> u32 { 1 }\n";
    let manifest = |default: &str| {
        format!(
            "[package]\nname = \"c\"\nversion = \"0.1.0\"\n\n[dependencies]\n\n\
             [features]\ndefault = [{default}]\nbig = []\n"
        )
    };
    let base = write_workspace(&[("c/src/lib.rs", lib), ("c/Cargo.toml", &manifest(""))]);
    let head = write_workspace(&[
        ("c/src/lib.rs", lib),
        ("c/Cargo.toml", &manifest("\"big\"")),
    ]);
    let (analysis, kept) = analyze_after_reload(base.path(), head.path());
    assert_eq!(calls_of(&analysis, "c::imp"), ["c::large"]);
    // The three functions of `a` and the two of `b`, which doesn't
    // depend on `c`.
    assert_eq!(kept, 5);
}

#[test]
fn fields_of_self_link_to_their_struct() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct Queue { items: Vec<u32>, limit: usize }\n\
         impl Queue {\n\
         \x20   pub fn push(&mut self, x: u32) {\n\
         \x20       if self.items.len() < self.limit { self.items.push(x); }\n\
         \x20       let other = Queue { items: Vec::new(), limit: 0 };\n\
         \x20       let _ = other.limit;\n\
         \x20   }\n\
         }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let refs = &out.items["t::Queue::push"].info.source_refs;
    let fields: Vec<(&str, Option<&str>)> = refs
        .iter()
        .filter(|(_, r)| r.member.is_some())
        .map(|(at, r)| (at.as_str(), r.member.as_deref()))
        .collect();
    // `self.items` (twice) and `self.limit`, by the position of the field's
    // name, and the fields of the struct expression; not `other.limit`,
    // whose type the syntax doesn't tell.
    assert_eq!(
        fields,
        [
            ("4:16", Some("items")),
            ("4:35", Some("limit")),
            ("4:48", Some("items")),
            ("5:28", Some("items")),
            ("5:47", Some("limit")),
        ]
    );
    assert!(
        refs.values()
            .filter(|r| r.member.is_some())
            .all(|r| r.id.as_deref() == Some("t::Queue"))
    );
}

/// Struct expressions and patterns through `Self` and through the type's
/// path name its fields too, also in shorthand form.
#[test]
fn struct_expressions_and_patterns_name_fields() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct Span { start: u32, end: u32 }\n\
         impl Span {\n\
         \x20   pub fn new(start: u32) -> Self { Self { start, end: start } }\n\
         }\n\
         pub fn len(s: &Span) -> u32 { let Span { start, end: e } = s; e - start }\n",
    )]);
    let out = analyze_dirs(dir.path(), dir.path());
    let members = |id: &str| -> Vec<String> {
        out.items[id]
            .info
            .source_refs
            .values()
            .filter(|r| r.id.as_deref() == Some("t::Span"))
            .filter_map(|r| r.member.clone())
            .collect()
    };
    assert_eq!(members("t::Span::new"), ["start", "end"]);
    assert_eq!(members("t::len"), ["start", "end"]);
}

/// The fields whose accesses the semantic pass looks up: those the head
/// adds or whose declaration changes, in structs of both trees.
#[test]
fn changed_fields_are_the_new_and_changed_ones() {
    let base = write_crate(&[(
        "src/lib.rs",
        "pub struct A { x: u32, y: u32 }\npub struct B { z: u32 }\n",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "pub struct A { x: u32, y: u64, w: bool }\npub struct B { z: u32 }\n\
         pub struct C { v: u8 }\n",
    )]);
    let b = Analyzer::run(base.path(), &crate::source::find_crates(base.path()));
    let h = Analyzer::run(head.path(), &crate::source::find_crates(head.path()));
    let fields = crate::analyze::changed_fields(&b, &h);
    let fields: Vec<(&str, Vec<&str>)> = fields
        .iter()
        .map(|(t, f)| (t.as_str(), f.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(fields, [("t::A", vec!["w", "y"])]);
}

/// rust-analyzer finds the accesses to a field wherever the type of the
/// expression before the `.` comes from, including inside macro calls,
/// and the items with them use the struct.
#[cfg(feature = "semantic")]
#[test]
fn semantic_field_accesses() {
    let dir = write_crate(&[(
        "src/lib.rs",
        "pub struct Queue { items: Vec<u32>, limit: usize }\n\
         pub fn make() -> Queue { Queue { items: Vec::new(), limit: 4 } }\n\
         pub fn full(q: &Queue) -> bool { q.items.len() >= q.limit }\n\
         pub fn show() -> String { let q = make(); format!(\"{}\", q.limit) }\n\
         pub fn other() -> usize { 0 }\n",
    )]);
    let mut analysis = Analyzer::run(dir.path(), &crate::source::find_crates(dir.path()));
    let fields = [("t::Queue".to_string(), ["limit".to_string()].into())].into();
    crate::semantic::refine(
        dir.path(),
        dir.path(),
        &[dir.path().to_path_buf()],
        Trust::Untrusted,
        None,
        &mut Default::default(),
        &fields,
        &mut analysis,
    )
    .unwrap();
    let accesses = |id: &str| -> Vec<String> {
        analysis.items[id]
            .info
            .source_refs
            .iter()
            .filter(|(_, r)| r.member.as_deref() == Some("limit"))
            .map(|(at, _)| at.clone())
            .collect()
    };
    assert_eq!(accesses("t::make"), ["2:52"]);
    assert_eq!(accesses("t::full"), ["3:52"]);
    assert_eq!(accesses("t::show"), ["4:58"]);
    assert!(accesses("t::other").is_empty());
    // `full` and `show` don't name `Queue` in their bodies.
    assert!(
        analysis.items["t::show"]
            .info
            .uses
            .iter()
            .any(|u| u.to == "t::Queue")
    );
    assert_eq!(analysis.items["t::Queue"].info.searched_fields, ["limit"]);
}

#[test]
fn signatures_that_only_start_using_an_alias_keep_their_type() {
    let base = write_crate(&[(
        "src/lib.rs",
        "use std::sync::Arc;

pub type Batch = Vec<Arc<Option<String>>>;

pub fn shelf() -> Vec<Arc<Option<String>>> {
    Vec::new()
}

pub fn count() -> u32 {
    0
}

pub fn first() -> Result<u8, std::fmt::Error> {
    Ok(0)
}

pub struct Crate {
    pub items: Vec<u8>,
}

impl Crate {
    pub fn empty() -> Crate {
        Crate { items: Vec::new() }
    }
}
",
    )]);
    let head = write_crate(&[(
        "src/lib.rs",
        "use std::sync::Arc;

pub type Batch = Vec<Entry>;

/// One entry.
pub type Entry = Arc<Option<String>>;

pub fn shelf() -> Batch {
    Vec::new()
}

pub type Num = u64;

pub fn count() -> Num {
    0
}

pub type Res<T> = Result<T, std::fmt::Error>;

pub fn first() -> Res<u8> {
    Ok(0)
}

type Bytes = Vec<u8>;

pub struct Crate {
    pub items: Bytes,
}

impl Crate {
    pub fn empty() -> Self {
        Crate { items: Vec::new() }
    }
}
",
    )]);
    let out = analyze_dirs(base.path(), head.path());
    let api = |id: &str| {
        let a = out.items[id].api.as_ref().unwrap();
        (a.level, a.reasons.join("; "))
    };
    let same = (
        model::ApiLevel::Compatible,
        "same type, written via a type alias".to_string(),
    );
    assert_eq!(api("t::Batch"), same);
    assert_eq!(api("t::shelf"), same);
    assert_eq!(api("t::Crate"), same);
    assert_eq!(
        api("t::Crate::empty"),
        (
            model::ApiLevel::Compatible,
            "same types, only written differently".to_string()
        )
    );
    // A different type stays a change, and so (for now) does a generic
    // alias.
    assert_eq!(api("t::count").0, model::ApiLevel::Breaking);
    assert_eq!(api("t::first").0, model::ApiLevel::Breaking);

    // `Entry` names what `Batch` spelled out; `Num` names a new type.
    let entry = &out.items["t::Entry"];
    assert_eq!(entry.status, Status::Added);
    assert_eq!(
        entry.moved_lines,
        [model::MovedLines {
            side: '+',
            start: 1,
            len: 1,
            other: "t::Batch".into(),
            other_line: 3,
            extracted: true,
        }]
    );
    assert!(out.items["t::Num"].moved_lines.is_empty());
}

#[test]
fn crate_targets_name_the_package_and_target() {
    let dir = write_crate(&[
        (
            "Cargo.toml",
            "[package]\nname = \"my-tool\"\nversion = \"1.0.0\"\n[workspace]\nmembers = [\"examples/pipe/filter\"]\n",
        ),
        ("src/lib.rs", ""),
        ("src/main.rs", "fn main() {}\n"),
        ("tests/end-to-end.rs", "fn run() {}\n"),
        ("examples/pipe/filter/src/main.rs", "fn main() {}\n"),
        (
            "examples/pipe/filter/Cargo.toml",
            "[package]\nname = \"pipe-filter\"\nversion = \"0.1.0\"\n",
        ),
    ]);
    let targets = crate::source::crate_targets(dir.path(), dir.path());
    let t = |k: &str| {
        let t = &targets[k];
        (
            t.package.as_str(),
            t.kind.as_str(),
            t.name.as_str(),
            t.manifest.as_str(),
        )
    };
    assert_eq!(t("my_tool"), ("my-tool", "lib", "my-tool", "Cargo.toml"));
    assert_eq!(
        t("bin:my_tool"),
        ("my-tool", "bin", "my-tool", "Cargo.toml")
    );
    assert_eq!(
        t("test:end_to_end"),
        ("my-tool", "test", "end-to-end", "Cargo.toml")
    );
    assert_eq!(
        t("bin:pipe_filter"),
        (
            "pipe-filter",
            "bin",
            "pipe-filter",
            "examples/pipe/filter/Cargo.toml"
        )
    );
}

/// The command is optional, and `stage`, the old name of `local`, still
/// works: the commands of existing pages use it.
#[test]
fn local_is_the_default_command() {
    use crate::{Cli, Input};
    use clap::Parser;
    let parse = |args: &[&str]| {
        Cli::try_parse_from(std::iter::once(&"rust-semantic-review").chain(args))
            .map(|cli| cli.input)
    };
    assert!(matches!(parse(&[]), Ok(None)));
    assert!(matches!(parse(&["-o", "x.html"]), Ok(None)));
    for name in ["local", "stage"] {
        let Ok(Some(Input::Local { repo, apply, .. })) = parse(&[name, "--apply", "-"]) else {
            panic!("`{name} --apply -` does not parse");
        };
        assert_eq!(repo, Path::new("."));
        assert_eq!(apply.as_deref(), Some(Path::new("-")));
    }
    // Not taken for a path.
    assert!(parse(&["../other"]).is_err());
}

#[test]
fn finds_whether_a_directory_is_in_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    assert!(!crate::stage::in_repository(&sub));
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(dir.path())
        .status()
        .unwrap();
    assert!(git.success());
    assert!(crate::stage::in_repository(&sub));
}
