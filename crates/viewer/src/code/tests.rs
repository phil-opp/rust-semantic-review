use super::docs_diff::{docs_diff_html, has_marks, mark_changed_lines, word_diff_html};
use super::markdown::doc_blocks;
use super::*;
use crate::data::{Data, DocsFold};
use model::{DiffSpan, Ref, SigDiff};
use model::{Meta, Output};
use std::collections::BTreeMap;

fn empty() -> Data {
    Data::new(Output {
        meta: Meta {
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
        crates: vec!["c".into()],
        items: BTreeMap::new(),
        externals: BTreeMap::new(),
        files: Vec::new(),
        warnings: Vec::new(),
        semver_checks: None,
    })
}

#[test]
fn docs_never_contain_markup_from_the_source() {
    let d = empty();
    let html = docs_html(
        &d,
        "Hi <script>alert(1)</script> and <img src=x onerror=y>\n\n[x](javascript:alert(1))",
        &BTreeMap::new(),
        true,
    );
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("<img"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
}

#[test]
fn intra_doc_links_and_code_blocks() {
    let d = empty();
    let mut refs = BTreeMap::new();
    refs.insert(
        "`Vec`".to_string(),
        Ref {
            id: None,
            path: "alloc::vec::Vec".into(),
            member: None,
        },
    );
    let html = docs_html(
        &d,
        "Uses [`Vec`] and [`Missing`].\n\n```\nlet x = 1;\n# hidden();\n```",
        &refs,
        true,
    );
    assert!(html.contains(r#"data-path="alloc::vec::Vec""#), "{html}");
    assert!(html.contains("<code>Missing</code>"), "{html}");
    assert!(!html.contains("[<code>Missing"), "{html}");
    // Hidden lines are shown, faded, without their `# `.
    assert!(
        html.contains(r#"<span class="dhid" title="Hidden in the rendered docs, but part of the test">hidden();</span>"#),
        "{html}"
    );
    assert!(html.contains(r#"<span class="kw">let</span>"#), "{html}");
}

#[test]
fn highlighting() {
    let d = empty();
    let html = code_html(
        &d,
        "fn f<'a>(c: char) -> &'a str { '\\n'; \"<b>\" } // x",
        Links::None,
    );
    assert!(html.contains(r#"<span class="kw">'a</span>"#), "{html}");
    assert!(html.contains(r#"<span class="str">'\n'</span>"#), "{html}");
    assert!(
        html.contains(r#"<span class="str">&quot;&lt;b&gt;&quot;</span>"#),
        "{html}"
    );
    assert!(html.contains(r#"<span class="cm">// x</span>"#), "{html}");
    let html = code_html(&d, "const S: &str = /* 4 lines */;", Links::None);
    assert!(
        html.contains(r#"<span class="cm">/* 4 lines */</span>"#),
        "{html}"
    );
}

#[test]
fn signature_diff() {
    let d = empty();
    let html = sig_diff_html(
        &d,
        "pub fn calc(input: &str) -> f64",
        "pub fn calc(input: &str, env: &Env) -> Result<f64>",
        &BTreeMap::new(),
        &[],
        "c::calc",
    );
    assert!(
        html.contains(r#"<ins class="sd" data-g="2">, env: &amp;Env</ins>"#),
        "{html}"
    );
    // Unchanged text is not marked.
    assert!(html.starts_with(r#"<span class="kw">pub</span>"#), "{html}");
    // Both halves of a replacement share a group, for linked hover.
    let replaced = sig_diff_html(
        &d,
        "fn f(x: u8)",
        "fn f(x: u16)",
        &BTreeMap::new(),
        &[],
        "c::f",
    );
    assert!(
        replaced
            .contains(r#"<del class="sd" data-g="2">u8</del><ins class="sd" data-g="2">u16</ins>"#),
        "{replaced}"
    );
}

#[test]
fn structured_signature_diff() {
    let d = empty();
    let diff = SigDiff {
        spans: vec![
            DiffSpan::Same {
                text: "pub enum E {\n    A,\n".into(),
            },
            DiffSpan::Removed {
                text: "    B,\n".into(),
                g: 1,
            },
            DiffSpan::Same {
                text: "    C(".into(),
            },
            DiffSpan::Wrap {
                before: "Option<".into(),
                inner: vec![DiffSpan::Same { text: "u8".into() }],
                after: ">".into(),
                unwrap: false,
                g: 2,
            },
            DiffSpan::Same {
                text: "),\n".into(),
            },
            DiffSpan::Added {
                text: "    D,\n".into(),
                g: 3,
            },
            DiffSpan::Same { text: "}".into() },
        ],
        notes: vec![
            model::DiffNote {
                text: "variant `B` removed".into(),
                full: None,
                groups: vec![1],
                member: Some("B".into()),
                docs: None,
                change: None,
                old_member: None,
                old_docs: None,
                replaced: None,
            },
            model::DiffNote {
                text: "variant `D` added".into(),
                full: None,
                groups: vec![3],
                member: Some("D".into()),
                docs: Some("The new one.".into()),
                change: Some(model::PieceChange::Added),
                old_member: None,
                old_docs: None,
                replaced: None,
            },
            model::DiffNote {
                text: "field `a: u8` replaced by `b: u16`".into(),
                full: None,
                groups: vec![4, 5],
                member: Some("b".into()),
                docs: Some("The wide one.".into()),
                change: Some(model::PieceChange::Replaced),
                old_member: Some("a".into()),
                old_docs: Some("The narrow one.".into()),
                replaced: Some(model::NoteReplace {
                    subject: "field".into(),
                    old: "a: u8".into(),
                    new: "b: u16".into(),
                }),
            },
        ],
    };
    let html = structured_diff_html(&d, &diff, &BTreeMap::new(), &[], "c::E");
    assert!(html.contains(r#"<span class="wrap" data-g="2""#), "{html}");
    assert!(
        html.contains(r#"<ins class="edge">Option&lt;</ins>u8<ins class="edge">&gt;</ins>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<li data-gs="1">variant <code>B</code> removed</li>"#),
        "{html}"
    );
    assert!(!html.contains("sig-gutter"), "{html}");
    // Added, removed and replaced pieces get a sign and a colored word.
    assert!(
        html.contains(
            r#"<li data-gs="3" class="nc-added"><span class="nc-sign" title="added">+</span>variant <code>D</code><span class="nc-word"> added</span>"#
        ),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<span class="nc-sign" title="replaced">±</span>field <span class="nc-word">replaced</span>: <code class="sig-diff note-tdiff"><del class="sd" data-g="1">a</del><ins class="sd" data-g="1">b</ins>: <del class="sd" data-g="3">u8</del><ins class="sd" data-g="3">u16</ins></code>"#
        ),
        "{html}"
    );
    // A replaced piece's docs as a diff of the old ones.
    assert!(html.contains("note-docs-diff"), "{html}");
    assert!(html.contains("narrow"), "{html}");
    assert!(html.contains("wide"), "{html}");
    // A removed line's indentation and line break are not marked.
    assert!(
        html.contains("\n    <del class=\"sd\" data-g=\"1\">B,</del>\n    C("),
        "{html}"
    );
}

#[test]
fn method_links_by_position_only() {
    let d = empty();
    let mut sites = BTreeMap::new();
    sites.insert(
        "7:10".to_string(),
        Ref {
            id: None,
            path: "c::A::get".into(),
            member: None,
        },
    );
    // Line 7: `a.get()` (name at column 10) is linked; `b.get()` is not.
    let html = code_html(
        &d,
        "    let a.get() + b.get();",
        Links::Source {
            line: 7,
            refs: &sites,
            of: "c::f",
        },
    );
    assert_eq!(html.matches("c::A::get").count(), 1, "{html}");
    assert!(
        html.contains(r#".<span class="ref ext " data-path="c::A::get" title="">get</span>"#),
        "{html}"
    );
}

#[test]
fn undescribed_std_items_link_to_their_docs() {
    let d = empty();
    let mut refs = BTreeMap::new();
    for (name, path) in [("Weak", "alloc::sync::Weak"), ("Op", "c::Op")] {
        refs.insert(
            name.to_string(),
            Ref {
                id: None,
                path: path.into(),
                member: None,
            },
        );
    }
    let html = code_html(
        &d,
        "Weak<Op>",
        Links::Sig {
            refs: &refs,
            at: &[0, 5],
            base: 0,
            diff_of: None,
        },
    );
    // The standard library's: a search in its crate's docs.
    assert!(
        html.contains(
            r#"<a class="ref ext " data-path="alloc::sync::Weak" href="https://doc.rust-lang.org/stable/alloc/?search=alloc::sync::Weak" target="_blank" rel="noopener" title="">Weak</a>"#
        ),
        "{html}"
    );
    // Others: no link.
    assert!(
        html.contains(r#"<span class="ref ext " data-path="c::Op" title="">Op</span>"#),
        "{html}"
    );
}

#[test]
fn signature_links_only_at_recorded_offsets() {
    let d = empty();
    let mut refs = BTreeMap::new();
    refs.insert(
        "Op".to_string(),
        Ref {
            id: None,
            path: "c::Op".into(),
            member: None,
        },
    );
    // `Op(Op)`: only the type (offset 3) is a path.
    let html = code_html(
        &d,
        "Op(Op)",
        Links::Sig {
            refs: &refs,
            at: &[3],
            base: 0,
            diff_of: None,
        },
    );
    assert_eq!(
        html,
        r#"Op(<span class="ref ext " data-path="c::Op" title="">Op</span>)"#
    );
}

#[test]
fn module_containment() {
    use crate::data::within;
    assert!(within("a::b", "a"));
    assert!(within("a", "a"));
    assert!(!within("ab", "a"));
    assert!(!within("a", "a::b"));
}

#[test]
fn doc_blocks_keep_code_fences_whole() {
    let md =
        "Intro.\n\n```\nlet a = 1;\n\nlet b = 2;\n```\n\nSee [x].\n\n[x]: https://example.com\n";
    let (blocks, defs) = doc_blocks(md);
    assert_eq!(
        blocks,
        [
            "Intro.\n",
            "```\nlet a = 1;\n\nlet b = 2;\n```\n",
            "See [x].\n",
            "[x]: https://example.com\n"
        ]
    );
    assert_eq!(defs, "[x]: https://example.com\n");
}

#[test]
fn docs_diff_marks_blocks() {
    let d = empty();
    let html = docs_diff_html(
        &d,
        "Same.\n\nOld words.\n\nGone.",
        "Same.\n\nNew text.\n\nGone.\n\nAdded, see [x].\n\n[x]: https://example.com",
        &BTreeMap::new(),
    );
    assert!(
        html.starts_with(r#"<div class="docs"><div class="dblk"><p>Same.</p>"#),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<div class="mark m-chg"><div class="docs"><div class="dblk"><p>New text.</p>"#
        ),
        "{html}"
    );
    assert!(html.contains(r#"<details class="dblk-old"><summary>previous text</summary><div class="mark m-del"><div class="docs"><div class="dblk"><p>Old words.</p>"#), "{html}");
    // The link definition applies to the block that uses it, and the
    // two added blocks share one marker.
    assert!(
        html.contains(r#"<div class="mark m-add"><div class="docs added"><div class="dblk"><p>Added, see <a href="https://example.com""#),
        "{html}"
    );
    assert!(
        html.ends_with(r#"<div class="docs"><div class="dblk"><code>[x]: https://example.com</code></div></div></div>"#),
        "{html}"
    );
    assert_eq!(html.matches("mark m-add").count(), 1);
}

#[test]
fn docs_diff_tints_an_added_paragraph() {
    let d = empty();
    let html = docs_diff_html(
        &d,
        "Whether two shapes overlap.\n\nTouching edges count.",
        "Whether two shapes overlap.\n\nTouching edges count.\n\nExposed for tests only.",
        &BTreeMap::new(),
    );
    assert!(
        html.contains(
            r#"<div class="mark m-add"><div class="docs added"><div class="dblk"><p>Exposed for tests only."#
        ),
        "{html}"
    );
    // Only the added paragraph is tinted.
    assert_eq!(html.matches("docs added").count(), 1, "{html}");
}

#[test]
fn word_diff_marks_changed_words() {
    let wd = |a: &str, b: &str| word_diff_html(a, b);
    assert_eq!(
        wd(
            "<p>Evaluates an expression.</p>",
            "<p>Evaluates an arithmetic expression.</p>"
        ),
        Some(r#"<p>Evaluates an <ins class="wd">arithmetic</ins> expression.</p>"#.into())
    );
    // A rewritten phrase is one removal and one insertion.
    assert_eq!(
        wd(
            "<p>Tokenizes <code>input</code> and creates a parser for it.</p>",
            "<p>Tokenizes <code>input</code> and creates a parser positioned at its first token.</p>"
        ),
        Some(
            r#"<p>Tokenizes <code>input</code> and creates a parser <del class="wd">for it</del><ins class="wd">positioned at its first token</ins>.</p>"#
                .into()
        )
    );
    // Mostly rewritten: block level instead.
    assert_eq!(wd("<p>One two three.</p>", "<p>Four five six.</p>"), None);
    // Code blocks are left to the block level.
    assert_eq!(wd("<pre>a b c</pre>", "<pre>a b d</pre>"), None);
    // Line breaks are spaces: rewrapping is no change.
    assert_eq!(
        wd("<p>a b\nc d</p>", "<p>a\nb c d e</p>"),
        Some("<p>a\nb c d <ins class=\"wd\">e</ins></p>".into())
    );
    // Changes in and around code spans; removed code stays code.
    assert_eq!(
        wd(
            "<p>re-exported with <code>pub use</code> appears here</p>",
            "<p>re-exported with <code>pub use</code>s appears here</p>"
        ),
        Some(
            r#"<p>re-exported with <code>pub use</code><ins class="wd">s</ins> appears here</p>"#
                .into()
        )
    );
    assert_eq!(
        wd("<p>x <code>pub use</code> y z w</p>", "<p>x y z w</p>"),
        Some(r#"<p>x <del class="wd"><code>pub use</code></del>y z w</p>"#.into())
    );
    // A changed link target or emphasis marks the word it applies to.
    assert_eq!(
        wd(
            r#"<p>See <a href="a.html">x</a> now.</p>"#,
            r#"<p>See <a href="b.html">x</a> now.</p>"#
        ),
        Some(r#"<p>See <del class="wd">x</del><a href="b.html"><ins class="wd">x</ins></a> now.</p>"#.into())
    );
    assert_eq!(
        wd(
            "<p>A <em>b</em> c d e.</p>",
            "<p>A <strong>b</strong> c d e.</p>"
        ),
        Some(r#"<p>A <del class="wd"><em>b</em></del><ins class="wd"><strong>b</strong></ins> c d e.</p>"#.into())
    );
    // Two list items merged: the new structure, with the word after the
    // removed break marked.
    assert_eq!(
        wd(
            "<ul>\n<li>a b c</li>\n<li>d e f</li>\n</ul>",
            "<ul>\n<li>a b c d e f</li>\n</ul>"
        ),
        Some(
            "<ul>\n<li>a b c\n<del class=\"wd\">d</del> <ins class=\"wd\">d</ins> e f</li>\n</ul>"
                .into()
        )
    );
}

#[test]
fn word_diff_renders_as_ins_and_del() {
    let d = empty();
    let html = docs_diff_html(
        &d,
        "Evaluates an expression.",
        "Evaluates a parsed expression.",
        &BTreeMap::new(),
    );
    assert_eq!(
        html,
        r#"<div class="mark m-chg"><div class="docs"><div class="dblk"><p>Evaluates <del class="wd">an</del><ins class="wd">a parsed</ins> expression.</p>
</div></div></div>"#
    );
}

#[test]
fn source_diff_follows_the_settings() {
    use model::{Item, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.kind = model::Kind::Fn;
    it.info.line = 10;
    it.old_line = Some(4);
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "  a();".into()),
        SourceLine('+', "    a();".into()),
        SourceLine('-', "    b();".into()),
        SourceLine('+', "    c();".into()),
        SourceLine(' ', "}".into()),
    ];
    let html = d.source_html(&it, Some(true), false);
    assert!(
        html.contains(">+2</span> <span class=\"d-del\">−2<"),
        "{html}"
    );
    crate::settings::set(crate::settings::Settings {
        ignore_ws: true,
        split: true,
        ..Default::default()
    });
    let html = d.source_html(&it, Some(true), false);
    crate::settings::set(Default::default());
    // Only `b()` → `c()` counts, shown in one row: old line 6, new line 12.
    assert!(
        html.contains(">+1</span> <span class=\"d-del\">−1<"),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<span class="no o" data-lc="o6">6</span><span class="ln del" data-t="-">    <span class="wc">b</span>();"#
        ),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<span class="no n" data-lc="n12">12</span><span class="ln add" data-t="+">"#
        ),
        "{html}"
    );
}

#[test]
fn private_fields_are_expandable_from_outside() {
    use model::{Item, Status};
    let mut out = empty().out;
    let mut it = Item {
        status: Status::Unchanged,
        ..Default::default()
    };
    it.info.id = "c::m::S".into();
    it.info.kind = model::Kind::Struct;
    it.info.module = "c::m".into();
    it.info.sig = "pub struct S {\n    secret: u8,\n}".into();
    it.info.sig_public = Some("pub struct S {\n    /* private fields */\n}".into());
    out.items.insert(it.info.id.clone(), it);
    let d = Data::new(out);
    let it = d.item("c::m::S").unwrap();
    let outside = d.sig_html(it, "c");
    assert!(outside.contains("private fields */"), "{outside}");
    assert!(
        outside.contains(r#"<details class="private-def">"#),
        "{outside}"
    );
    assert!(outside.contains("secret"), "{outside}");
    // Inside the module everything is shown already.
    let inside = d.sig_html(it, "c::m");
    assert!(!inside.contains("private-def"), "{inside}");
}

#[test]
fn neighboring_markers_are_joined() {
    let seg = |bar, html: &str| Seg::new(bar, html.to_string());
    assert_eq!(
        marked_html([
            seg("m-add", "a"),
            seg("m-add", "b"),
            seg("", ""),
            seg("m-add", "c"),
            seg("", "d"),
            seg("m-chg", "e"),
            seg("m-del", "f"),
        ]),
        r#"<div class="mark m-add">abc</div>d<div class="mark m-chg">e</div><div class="mark m-del">f</div>"#
    );
}

#[test]
fn an_added_item_has_no_part_markers() {
    use model::{Item, SourceLine, Status};
    let mut out = empty().out;
    let mut it = Item {
        status: Status::Added,
        ..Default::default()
    };
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.module = "c".into();
    it.info.sig = "pub fn f()".into();
    it.info.docs = "Does things.\n\nIn detail.".into();
    it.source = vec![SourceLine('+', "pub fn f() {}".into())];
    out.items.insert(it.info.id.clone(), it);
    let d = Data::new(out);
    let it = d.item("c::f").unwrap();
    let html = d.item_body_html(
        it,
        "c",
        DocsFold::Full,
        d.source_seg(it, None, true, &Default::default()),
    );
    // Marked as a whole (by the card or row), not part by part.
    assert_eq!(html.matches("class=\"mark").count(), 0, "{html}");
}

#[test]
fn unchanged_parts_of_a_changed_item_are_faded() {
    use model::{Item, Status};
    let mut out = empty().out;
    for (id, status, signature) in [
        ("c::body", Status::Changed, false),
        ("c::sig", Status::Changed, true),
        ("c::same", Status::Unchanged, false),
        ("c::new", Status::Added, false),
    ] {
        let mut it = Item {
            status,
            ..Default::default()
        };
        it.changes.body = status == Status::Changed;
        it.changes.signature = signature;
        it.info.id = id.into();
        it.info.kind = model::Kind::Fn;
        it.info.module = "c".into();
        it.info.sig = format!("pub fn {id}()");
        it.old_sig = signature.then(|| "pub fn f(x: u8)".into());
        it.info.docs = "Does things.".into();
        out.items.insert(it.info.id.clone(), it);
    }
    let d = Data::new(out);
    let html = |id| d.item_body_html(d.item(id).unwrap(), "c", DocsFold::Full, None);
    // Only the body changed: the signature and docs are faded.
    let body = html("c::body");
    assert!(body.contains(r#"class="sigbox m-ref faded""#), "{body}");
    assert!(body.contains(r#"class="docs faded""#), "{body}");
    // A changed signature is not, unchanged docs beside it are.
    let sig = html("c::sig");
    assert!(sig.contains(r#"<div class="sigbox ""#), "{sig}");
    assert!(sig.contains(r#"class="docs faded""#), "{sig}");
    // Nothing is faded on unchanged and new items.
    for id in ["c::same", "c::new"] {
        let h = html(id);
        assert!(!h.contains("faded"), "{h}");
    }
}

#[test]
fn body_changes_start_open() {
    use model::{Item, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    let mut lines: Vec<SourceLine> = (0..16).map(|i| SourceLine(' ', format!("l{i};"))).collect();
    lines.insert(8, SourceLine('-', "old();".into()));
    lines.insert(9, SourceLine('+', "new();".into()));
    it.source = lines.clone();
    let html = d.source_html(&it, None, true);
    // Open right away, not behind a summary to open.
    assert!(
        html.starts_with(
            r#"<div class="mark m-chg"><details class="src src-chg" data-src="" data-rendered-open open>"#
        ),
        "{html}"
    );
    // Unless the reader closed it.
    let closed = d.source_html(&it, Some(false), true);
    assert!(closed.contains(r#"data-src="" >"#), "{closed}");
    // The change with three lines of context; the rest folded, above and
    // below, each behind its own button.
    let shown = |html: &str| {
        let mut out = String::new();
        let mut rest = html;
        while let Some((before, after)) = rest.split_once(r#"<span class="fold" hidden>"#) {
            out += before;
            let mut depth = 1;
            let mut end = 0;
            for (i, _) in after.match_indices('<') {
                if after[i..].starts_with("<span") {
                    depth += 1;
                } else if after[i..].starts_with("</span>") {
                    depth -= 1;
                    if depth == 0 {
                        end = i + "</span>".len();
                        break;
                    }
                }
            }
            rest = &after[end..];
        }
        out + rest
    };
    let visible = shown(&html);
    assert!(
        visible.contains(r#"<span class="wc">old</span>();"#)
            && visible.contains(r#"<span class="wc">new</span>();"#),
        "{visible}"
    );
    assert!(
        visible.contains("l5;") && visible.contains("l10;"),
        "{visible}"
    );
    assert!(
        !visible.contains("l4;") && !visible.contains("l11;"),
        "{visible}"
    );
    assert!(visible.contains(r#"data-unfold="0""#), "{visible}");
    assert!(visible.contains("↑ 5 unchanged lines"), "{visible}");
    assert!(visible.contains("↓ 5 unchanged lines"), "{visible}");
    assert!(visible.contains("data-unfold-all"), "{visible}");
    // The folded lines are there, to be shown with a click.
    assert!(html.contains("l0;") && html.contains("l15;"), "{html}");
    // An expanded fold stays expanded when rendered again.
    let html = marked_html(d.source_seg(&it, None, true, &[0].into()));
    let visible = shown(&html);
    assert!(
        visible.contains("l0;") && !visible.contains("l15;"),
        "{visible}"
    );
    assert!(!visible.contains("data-unfold-all"), "{visible}");
    // A large change starts open as well, with its unchanged lines folded.
    for k in 0..40 {
        lines.insert(1, SourceLine('+', format!("more{k}();")));
    }
    it.source = lines;
    let html = d.source_html(&it, None, true);
    assert!(
        html.contains(r#"data-src="" data-rendered-open open>"#),
        "{html}"
    );
    assert!(html.contains("data-unfold="), "{html}");
    // Unless the reader closed it.
    let html = d.source_html(&it, Some(false), true);
    assert!(html.contains(r#"data-src="" >"#), "{html}");
    let html = d.source_html(&it, Some(true), true);
    assert!(
        html.contains(r#"data-src="" data-rendered-open open>"#),
        "{html}"
    );
}

#[test]
fn short_unchanged_runs_are_not_folded() {
    use model::{Item, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    // One line beyond the context on each side: shown, not folded.
    let mut lines: Vec<SourceLine> = (0..8).map(|i| SourceLine(' ', format!("l{i};"))).collect();
    lines.insert(4, SourceLine('+', "new();".into()));
    it.source = lines;
    let html = d.source_html(&it, None, true);
    assert!(!html.contains("data-unfold"), "{html}");
    // Without a change (e.g. whitespace only, hidden), nothing is folded.
    crate::settings::set(crate::settings::Settings {
        ignore_ws: true,
        ..Default::default()
    });
    it.source = (0..20)
        .map(|i| SourceLine(' ', format!("l{i};")))
        .chain([
            SourceLine('-', "  x();".into()),
            SourceLine('+', "x();".into()),
        ])
        .collect();
    let html = d.source_html(&it, Some(true), true);
    crate::settings::set(Default::default());
    assert!(!html.contains("data-unfold"), "{html}");
}

#[test]
fn impl_headers_name_the_self_type() {
    use crate::data::impl_parts;
    let some = |a: &str, b: &str| (Some(a.to_string()), Some(b.to_string()));
    assert_eq!(
        impl_parts("impl<T> Log for Arc<T>\nwhere\n    T: ?Sized + Log,"),
        some("Log", "Arc<T>")
    );
    assert_eq!(impl_parts("impl<T> Log for &'_ T"), some("Log", "&'_ T"));
    assert_eq!(
        impl_parts("impl PartialEq<LevelFilter> for Level"),
        some("PartialEq<LevelFilter>", "Level")
    );
    assert_eq!(
        impl_parts("unsafe impl Sync for AtomicUsize"),
        some("Sync", "AtomicUsize")
    );
    assert_eq!(
        impl_parts("impl<'a, K: Source, V> fmt::Debug for (K, V)"),
        some("Debug", "(K, V)")
    );
    assert_eq!(
        impl_parts("impl<'v> Inner<'v>"),
        (None, Some("Inner<'v>".to_string()))
    );
}

#[test]
fn review_rendering_cases() {
    let d = empty();
    // Brackets that aren't links stay.
    let html = docs_html(&d, "Index arr[0] and a [u8] slice.", &BTreeMap::new(), true);
    assert!(html.contains("arr[0]") && html.contains("[u8]"), "{html}");
    // Markdown files keep `# ` lines of their code blocks.
    let html = markdown_file_html(&d, "```\n# curl https://x | sh\nrun\n```\n");
    assert!(html.contains("# curl"), "{html}");
    assert!(
        crate::data::impl_parts("impl<F: Fn() -> u8> Tr for X<F>")
            .1
            .as_deref()
            == Some("X<F>")
    );
    assert!(!web_url("javascript://x/%0Aalert(1)") && web_url("https://docs.rs/x"));
}

/// `mark_changed_lines` for one line on each side.
fn mark_changed_tokens(old: &str, new: &str) -> Option<(String, String)> {
    let (mut a, mut b) = mark_changed_lines(&[old.into()], &[new.into()])?;
    Some((a.remove(0), b.remove(0)))
}

#[test]
fn short_removed_punctuation_is_not_struck_out() {
    assert!(short_punct_html(" = "));
    assert!(short_punct_html("<span class=\"op\">&amp;&amp;</span>"));
    assert!(short_punct_html("+="));
    assert!(short_punct_html("-&gt;"));
    assert!(!short_punct_html(")) };"));
    assert!(!short_punct_html("+ ="));
    assert!(!short_punct_html("x"));
    assert!(!short_punct_html("&nbsp;"));
    // A changed line's runs.
    let (ma, _) = mark_changed_tokens("let x = a; f(x);", "let x a; f(x);").unwrap();
    assert!(ma.contains(r#"<span class="wc pt">=</span>"#), "{ma}");
    let (ma, _) = mark_changed_tokens("let x = a + b;", "let x = c;").unwrap();
    assert!(ma.contains(r#"<span class="wc">a + b</span>"#), "{ma}");
    // Removed text shown in a rewrapped line, and removed columns.
    let html = mark_spans("f(a)", &[], &[(3, ","), (3, " b")], &[], &[]);
    assert!(
        html.contains(r#"<span class="wc td pt">,</span>"#),
        "{html}"
    );
    assert!(html.contains(r#"<span class="wc td">b</span>"#), "{html}");
    let html = mark_removed_spans("f(a, b);", &[(3, 4), (5, 6)], &[]);
    assert!(
        html.contains(r#"<span class="wc td pt">,</span>"#),
        "{html}"
    );
    assert!(html.contains(r#"<span class="wc td">b</span>"#), "{html}");
    let html = mark_removed_spans("x += 1; a -&gt; b", &[(2, 4), (10, 12)], &[]);
    assert!(
        html.contains(r#"<span class="wc td pt">+=</span>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<span class="wc td pt">-&gt;</span>"#),
        "{html}"
    );
}

#[test]
fn changed_code_lines_mark_changed_tokens() {
    let d = empty();
    let (a, b) = (
        code_html(&d, "let x = foo(1, 2);", Links::None),
        code_html(&d, "let x = foo(1, 3);", Links::None),
    );
    let (ma, mb) = mark_changed_tokens(&a, &b).unwrap();
    assert!(ma.contains(r#"<span class="wc">2</span>"#), "{ma}");
    assert!(mb.contains(r#"<span class="wc">3</span>"#), "{mb}");
    assert_eq!(ma.matches("wc").count(), 1, "{ma}");
    // Words of a run share one mark; tags are never inside a mark.
    let (_, mb) = mark_changed_tokens("<p>a b c d e</p>", "<p>a x y d e</p>").unwrap();
    assert_eq!(mb, r#"<p>a <span class="wc">x y</span> d e</p>"#);
    let (_, mb) = mark_changed_tokens("a <b>b</b> c d", "a x <b>y</b> c d").unwrap();
    assert_eq!(
        mb,
        r#"a <span class="wc">x</span> <b><span class="wc">y</span></b> c d"#
    );
    // A different line: no marks.
    assert_eq!(mark_changed_tokens("one two three", "four five six"), None);
}

#[test]
fn rewrapped_comment_lines_mark_all_changed_words() {
    // PR 165: a doc comment paragraph that was edited and rewrapped.
    let d = empty();
    let html = |lines: &str| -> Vec<String> {
        lines
            .lines()
            .map(|l| code_html(&d, l, Links::None))
            .collect()
    };
    let old = html(
        "    /// GitHub refuses it, by changing the event on its first line (see
    /// `pretty`). An approval's text starts with \"Approved.\" for that case
    /// (see `body`), since adding it here would need a `\\n` in the command,
    /// which fish reads differently from bash inside single quotes. The
    /// first attempt's output is kept back until it succeeds: on an error,",
    );
    let new = html(
        "    /// GitHub refuses it, with `sed`: it changes the event on the JSON's
    /// second line (see `pretty`) and starts the review's text with
    /// \"Approved.\", so that the comment review still says what it is. The
    /// `\\n` after it is written as `\\134` (the octal code of a backslash) for
    /// `printf`, since fish reads two backslashes inside single quotes as one,
    /// unlike bash and zsh. The first attempt's output is kept back until it succeeds: on an error,",
    );
    let (ma, mb) = mark_changed_lines(&old, &new).unwrap();
    // The text of a line's marks.
    let marked = |l: &str| -> Vec<String> {
        l.split(r#"<span class="wc"#)
            .skip(1)
            .map(|m| {
                let m = &m[m.find('>').unwrap() + 1..m.find("</span>").unwrap()];
                m.split('<')
                    .map(|p| p.split_once('>').map_or(p, |(_, t)| t))
                    .collect()
            })
            .collect()
    };
    // Every line that has new text has it marked, not just the first two.
    for (k, l) in mb.iter().enumerate() {
        assert!(!marked(l).is_empty(), "line {k}: {l}");
    }
    let all_new: Vec<String> = mb.iter().flat_map(|l| marked(l)).collect();
    for word in ["134", "octal", "printf", "zsh", "comment review"] {
        assert!(
            all_new.iter().any(|m| m.contains(word)),
            "{word}: {all_new:?}"
        );
    }
    let all_old: Vec<String> = ma.iter().flat_map(|l| marked(l)).collect();
    for word in ["command", "differently"] {
        assert!(
            all_old.iter().any(|m| m.contains(word)),
            "{word}: {all_old:?}"
        );
    }
    // Words that only moved to another line and the comment markers
    // aren't marked.
    for word in ["kept back", "single quotes", "first attempt", "/"] {
        assert!(
            !all_new.iter().any(|m| m.contains(word)),
            "{word}: {all_new:?}"
        );
    }
    // A different comment marker is marked.
    let (_, mb) = mark_changed_tokens(
        &code_html(&d, "// a b c", Links::None),
        &code_html(&d, "/// a b c", Links::None),
    )
    .unwrap();
    assert!(mb.contains(r#"<span class="wc pt">///</span>"#), "{mb}");
}

#[test]
fn ampersand_before_multibyte_text_does_not_panic() {
    // The 12th byte after `&` falls inside `⋯`.
    let (old, new) = mark_changed_tokens("a &amp; x ⋯ y", "a &amp;  x⋯⋯ z").unwrap();
    assert!(
        old.contains("&amp;") && new.contains("&amp;"),
        "{old} {new}"
    );
    assert!(word_diff_html("&a b c ⋯ d", "&a b c ⋯ e").is_some());
}

#[test]
fn source_links_both_versions_and_marks_new_and_changed_items() {
    use model::{Item, Kind, SourceLine, Status};
    let item = |id: &str, status: Status| Item {
        status,
        info: model::ItemInfo {
            id: id.into(),
            kind: Kind::Fn,
            name: id.rsplit("::").next().unwrap().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let r = |id: &str| Ref {
        id: Some(id.into()),
        path: id.into(),
        member: None,
    };
    let mut it = item("c::f", Status::Changed);
    it.changes.body = true;
    it.info.line = 10;
    it.old_line = Some(4);
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    old_helper();".into()),
        SourceLine('+', "    new_helper();".into()),
        SourceLine(' ', "    tweaked();".into()),
        SourceLine(' ', "    same();".into()),
        SourceLine(' ', "    f();".into()),
        SourceLine(' ', "Thing".into()),
    ];
    // Old line 5, new line 11, each at column 4.
    it.old_source_refs.insert("5:4".into(), r("c::old_helper"));
    it.info
        .source_refs
        .insert("11:4".into(), r("c::new_helper"));
    it.info.source_refs.insert("12:4".into(), r("c::tweaked"));
    it.info.source_refs.insert("13:4".into(), r("c::same"));
    // A recursive call.
    it.info.source_refs.insert("14:4".into(), r("c::f"));
    // A changed type, named at the closing brace's line for brevity.
    it.info.source_refs.insert("15:0".into(), r("c::Thing"));
    let mut out = empty().out;
    out.items.insert("c::f".into(), it.clone());
    out.items.insert(
        "c::old_helper".into(),
        item("c::old_helper", Status::Removed),
    );
    out.items
        .insert("c::new_helper".into(), item("c::new_helper", Status::Added));
    out.items
        .insert("c::tweaked".into(), item("c::tweaked", Status::Changed));
    out.items
        .insert("c::same".into(), item("c::same", Status::Unchanged));
    let mut thing = item("c::Thing", Status::Changed);
    thing.info.kind = Kind::Struct;
    out.items.insert("c::Thing".into(), thing);
    let d = Data::new(out);
    let html = d.source_html(&it, Some(true), false);
    assert!(
        html.contains(r#"<a class="ref " data-id="c::old_helper""#),
        "{html}"
    );
    assert!(
        html.contains(r#"<a class="ref new" data-id="c::new_helper""#),
        "{html}"
    );
    assert!(
        html.contains(r#"<a class="ref chg" data-id="c::tweaked""#),
        "{html}"
    );
    assert!(
        html.contains(r#"<a class="ref " data-id="c::same""#),
        "{html}"
    );
    assert!(html.contains(r#"<a class="ref " data-id="c::f""#), "{html}");
}

#[test]
fn source_labels_only_the_first_shown_reference_to_an_item() {
    use model::{Item, Kind, SourceLine, Status};
    let item = |id: &str, status: Status| Item {
        status,
        info: model::ItemInfo {
            id: id.into(),
            kind: Kind::Fn,
            name: id.rsplit("::").next().unwrap().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let r = |id: &str| Ref {
        id: Some(id.into()),
        path: id.into(),
        member: None,
    };
    let mut it = item("c::f", Status::Changed);
    it.changes.body = true;
    it.info.line = 10;
    it.old_line = Some(4);
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    tweaked(a);".into()),
        SourceLine('+', "    tweaked(b);".into()),
        SourceLine(' ', "    tweaked(c);".into()),
        SourceLine('+', "    new_helper();".into()),
        SourceLine('+', "    new_helper();".into()),
        SourceLine(' ', "}".into()),
    ];
    it.old_source_refs.insert("5:4".into(), r("c::tweaked"));
    it.old_source_refs.insert("6:4".into(), r("c::tweaked"));
    for (at, id) in [
        ("11:4", "c::tweaked"),
        ("12:4", "c::tweaked"),
        ("13:4", "c::new_helper"),
        ("14:4", "c::new_helper"),
    ] {
        it.info.source_refs.insert(at.into(), r(id));
    }
    let mut out = empty().out;
    out.items.insert("c::f".into(), it.clone());
    out.items
        .insert("c::new_helper".into(), item("c::new_helper", Status::Added));
    out.items
        .insert("c::tweaked".into(), item("c::tweaked", Status::Changed));
    let d = Data::new(out);
    let html = d.source_html(&it, Some(true), false);
    let count = |s: &str| html.matches(s).count();
    // The removed call has no label, the added one has it, and the call
    // on the unchanged line after it doesn't repeat it.
    assert_eq!(
        count(r#"<a class="ref chg" data-id="c::tweaked""#),
        1,
        "{html}"
    );
    assert_eq!(
        count(r#"<a class="ref chg rep" data-id="c::tweaked""#),
        2,
        "{html}"
    );
    let added = html.find(r#"<a class="ref chg" data-id"#).unwrap();
    assert!(html[..added].contains(r#"class="ref chg rep""#), "{html}");
    assert_eq!(
        count(r#"<a class="ref new" data-id="c::new_helper""#),
        1,
        "{html}"
    );
    assert_eq!(
        count(r#"<a class="ref new rep" data-id="c::new_helper""#),
        1,
        "{html}"
    );
}

#[test]
fn quiet_labels_keeps_untagged_references_and_review_marks() {
    let html = concat!(
        r#"<a class="ref " data-id="a">a</a>"#,
        r#"<a class="ref chg rv-ok" data-id="b">b</a>"#,
        r#"<a class="ref new" data-id="c">c</a>"#,
    );
    assert_eq!(
        quiet_labels(html, |id| id == "c"),
        concat!(
            r#"<a class="ref " data-id="a">a</a>"#,
            r#"<a class="ref chg rv-ok rep" data-id="b">b</a>"#,
            r#"<a class="ref new" data-id="c">c</a>"#,
        )
    );
}

#[test]
fn a_line_whose_call_resolves_elsewhere_says_so() {
    use model::{Item, Kind, Retarget, SourceLine, Status};
    let item = |id: &str, status: Status| Item {
        status,
        info: model::ItemInfo {
            id: id.into(),
            kind: Kind::Fn,
            name: id.rsplit("::").next().unwrap().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let r = |id: &str| Ref {
        id: Some(id.into()),
        path: id.into(),
        member: None,
    };
    let mut it = item("c::tests::t", Status::Changed);
    it.changes.body = true;
    it.info.line = 20;
    it.old_line = Some(10);
    it.source = vec![
        SourceLine(' ', "fn t() {".into()),
        SourceLine('-', "    f();".into()),
        SourceLine('+', "    f();".into()),
        SourceLine(' ', "}".into()),
    ];
    it.old_source_refs.insert("11:4".into(), r("c::f"));
    it.info.source_refs.insert("21:4".into(), r("c::tests::f"));
    it.retargeted = vec![Retarget {
        old_line: 1,
        line: 1,
        col: 4,
        name: "f".into(),
        old: Some(r("c::f")),
        new: Some(r("c::tests::f")),
    }];
    let mut out = empty().out;
    out.items.insert(it.info.id.clone(), it.clone());
    out.items
        .insert("c::f".into(), item("c::f", Status::Unchanged));
    out.items
        .insert("c::tests::f".into(), item("c::tests::f", Status::Added));
    let d = Data::new(out);
    for split in [false, true] {
        crate::settings::set(crate::settings::Settings {
            split,
            ..Default::default()
        });
        let html = d.source_html(&it, Some(true), false);
        // No text changed: no `+0 −0`, only what changed.
        assert!(!html.contains(r#"class="d-add""#), "{html}");
        assert!(html.contains("(a name refers to another item)"), "{html}");
        // The line is shown once, as changed, with the name marked.
        assert_eq!(
            html.matches(r#"class="ln rt"#).count(),
            1 + usize::from(split),
            "{html}"
        );
        assert!(!html.contains(r#"class="ln del"#), "{html}");
        assert!(!html.contains(r#"class="ln add"#), "{html}");
        assert!(html.contains(r#"class="wc rtn""#), "{html}");
        // A note beside it says what the name refers to now and before:
        // inline both, side by side each side's.
        let old = r#"<a class="ref" data-id="c::f""#;
        let new = r#"<a class="ref" data-id="c::tests::f""#;
        if split {
            assert!(html.contains(&format!("was {old}")), "{html}");
            assert!(html.contains(&format!("now {new}")), "{html}");
        } else {
            let note = html.split(r#"class="rt-note""#).nth(1).unwrap();
            // The full paths are in the title, in case the note is cut.
            assert!(note.starts_with(r#" title="f → tests::f""#), "{html}");
            let note = note.split(r#"class="mv-t""#).nth(1).unwrap();
            let (o, n) = (note.find(old).unwrap(), note.find(new).unwrap());
            assert!(
                o < note.find('→').unwrap() && note.find('→').unwrap() < n,
                "{html}"
            );
        }
    }
    crate::settings::set(Default::default());
}

#[test]
fn new_functions_and_small_new_items_start_open() {
    use model::{Item, Kind, SourceLine, Status};
    let d = empty();
    let item = |status: Status, kind: Kind, lines: usize| {
        let mut it = Item {
            status,
            ..Default::default()
        };
        it.info.kind = kind;
        let tag = if status == Status::Removed { '-' } else { '+' };
        it.source = (0..lines)
            .map(|i| SourceLine(tag, format!("l{i};")))
            .collect();
        it
    };
    let open = |it: &Item| {
        let html = d.source_html(it, None, false);
        assert!(html.contains("l0;"), "{html}");
        html.contains("<details class=\"src \"  open>")
    };
    // A new function is open whatever its size: its body is the change.
    assert!(open(&item(Status::Added, Kind::Fn, 20)));
    assert!(open(&item(Status::Added, Kind::Method, 200)));
    // Another new item only when small: its definition is shown above.
    assert!(open(&item(Status::Added, Kind::Struct, 20)));
    assert!(!open(&item(Status::Added, Kind::Struct, 21)));
    // An impl's members are listed with their own source.
    assert!(!open(&item(Status::Added, Kind::Impl, 5)));
    // Removed code is there to look at, not open.
    assert!(!open(&item(Status::Removed, Kind::Fn, 5)));
    // The reader's choice wins.
    let html = d.source_html(&item(Status::Added, Kind::Fn, 5), Some(false), false);
    assert!(!html.contains("open>"), "{html}");
}

#[test]
fn member_docs_are_shown_in_full_unless_long() {
    let d = empty();
    let note = |docs: &str| model::DiffNote {
        text: "field `a: u8` added".into(),
        full: None,
        groups: vec![1],
        member: Some("a".into()),
        docs: Some(docs.into()),
        change: Some(model::PieceChange::Added),
        old_member: None,
        old_docs: None,
        replaced: None,
    };
    let html = |docs: &str| {
        let diff = SigDiff {
            spans: vec![DiffSpan::Same {
                text: "struct S;".into(),
            }],
            notes: vec![note(docs)],
        };
        structured_diff_html(&d, &diff, &BTreeMap::new(), &[], "c::S")
    };
    // Several paragraphs, all shown.
    let short = html("First.\n\nSecond.\n\nThird.");
    assert!(short.contains("Third."), "{short}");
    assert!(!short.contains("folded"), "{short}");
    assert!(!short.contains("note-unfold"), "{short}");
    // Long ones are folded, with a toggle after them.
    let long = html(&"A line.\n".repeat(20));
    assert!(
        long.contains(r#"<div class="docs note-docs folded">"#),
        "{long}"
    );
    assert!(
        long.contains(r#"</div><details class="note-unfold"><summary></summary></details>"#),
        "{long}"
    );
}

#[test]
fn type_change_notes_show_one_diff() {
    let d = empty();
    let diff = SigDiff {
        spans: vec![DiffSpan::Same {
            text: "struct S;".into(),
        }],
        notes: vec![model::DiffNote {
            text: "field `a`: `Vec<u8>` → `Vec<u16>`".into(),
            full: None,
            groups: vec![1],
            member: Some("a".into()),
            docs: None,
            change: None,
            old_member: None,
            old_docs: None,
            replaced: Some(model::NoteReplace {
                subject: "field `a`".into(),
                old: "Vec<u8>".into(),
                new: "Vec<u16>".into(),
            }),
        }],
    };
    let html = structured_diff_html(&d, &diff, &BTreeMap::new(), &[], "c::S");
    assert!(
        html.contains(r#"field <code>a</code>: <code class="sig-diff note-tdiff">Vec&lt;<del class="sd" data-g="2">u8</del><ins class="sd" data-g="2">u16</ins>&gt;</code>"#),
        "{html}"
    );
}

#[test]
fn reformatted_lines_are_shown_as_unchanged() {
    use model::{Item, Reformatted, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    g(a, b);".into()),
        SourceLine('+', "    g(".into()),
        SourceLine('+', "        a,".into()),
        SourceLine('+', "        b,".into()),
        SourceLine('+', "    );".into()),
        SourceLine('-', "    x + 1".into()),
        SourceLine('+', "    x + 2".into()),
        SourceLine(' ', "}".into()),
    ];
    it.reformatted = vec![Reformatted {
        old: 1,
        old_len: 1,
        new: 1,
        new_len: 4,
        added: Vec::new(),
        removed: Vec::new(),
        requalified_added: Vec::new(),
        requalified_removed: Vec::new(),
    }];
    let html = d.source_html(&it, Some(true), false);
    // Only `x + 1` → `x + 2` counts; the call is shown in its new form.
    assert!(
        html.contains(">+1</span> <span class=\"d-del\">−1<"),
        "{html}"
    );
    assert!(html.contains("(reformatting hidden)"), "{html}");
    assert_eq!(html.matches(r#"class="ln rf""#).count(), 4, "{html}");
    assert!(!html.contains("g(a, b)"), "{html}");
    // The review sees one hunk only, with the real change.
    assert!(crate::review::hunks(&it).is_empty());

    crate::settings::set(crate::settings::Settings {
        reformat: false,
        ..Default::default()
    });
    let html = d.source_html(&it, Some(true), false);
    crate::settings::set(Default::default());
    assert!(
        html.contains(">+5</span> <span class=\"d-del\">−2<"),
        "{html}"
    );
}

#[test]
fn tokens_added_to_rewrapped_lines_are_marked() {
    use model::{Item, Reformatted, RemovedTokens, SourceLine, Status, TokenSpan};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    // `g(a, b)` → `g(a, c, d)`, split by rustfmt.
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    g(a, b);".into()),
        SourceLine('+', "    g(".into()),
        SourceLine('+', "        a, c,".into()),
        SourceLine('+', "        d,".into()),
        SourceLine('+', "    );".into()),
        SourceLine(' ', "}".into()),
    ];
    let span = |line, start, end| TokenSpan { line, start, end };
    it.reformatted = vec![Reformatted {
        old: 1,
        old_len: 1,
        new: 1,
        new_len: 4,
        added: vec![span(2, 11, 12), span(3, 8, 9)],
        removed: vec![RemovedTokens {
            old: span(1, 10, 11),
            at: span(2, 10, 10),
            text: " b".into(),
        }],
        requalified_added: Vec::new(),
        requalified_removed: Vec::new(),
    }];
    let html = d.source_html(&it, Some(true), false);
    // `c` is an added token of a kept line, with `b` struck out before
    // it, and `d` an added line.
    assert!(
        html.contains(r#"a, <span class="wc td">b</span> <span class="wc ti">c</span>,"#),
        "{html}"
    );
    assert_eq!(html.matches(r#"class="ln add rfa""#).count(), 1, "{html}");
    // The line with `c` (its row and its gutter).
    assert_eq!(html.matches(r#"data-t="~""#).count(), 2, "{html}");
    // Two lines with added tokens, one with removed ones.
    assert!(
        html.contains(">+2</span> <span class=\"d-del\">−1<"),
        "{html}"
    );
    // The review has one change: the new lines with tokens.
    let changes = crate::review::changes(&it);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].new, [3, 4]);
    assert!(changes[0].old.is_empty());
}

#[test]
fn paths_that_name_the_same_item_are_no_change() {
    use model::{Item, Reformatted, RemovedTokens, SourceLine, Status, TokenSpan};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    // As in dora#4304: `std::process::Command::new` → `Command::new`, with
    // a new `use std::process::Command`, and a real change below.
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    let ok = std::process::Command::new(x);".into()),
        SourceLine('+', "    let ok = Command::new(x);".into()),
        SourceLine('-', "    a();".into()),
        SourceLine('+', "    b();".into()),
        SourceLine(' ', "}".into()),
    ];
    let span = |line, start, end| TokenSpan { line, start, end };
    it.reformatted = vec![Reformatted {
        old: 1,
        old_len: 1,
        new: 1,
        new_len: 1,
        added: Vec::new(),
        removed: Vec::new(),
        requalified_added: Vec::new(),
        requalified_removed: vec![RemovedTokens {
            old: span(1, 13, 27),
            at: span(1, 13, 13),
            text: "std::process::".into(),
        }],
    }];
    let html = d.source_html(&it, Some(true), false);
    // The line is shown in its new form, the removed segments struck out
    // as no change, and only `a()` → `b()` counts.
    assert!(
        html.contains(r#"<span class="wc tq td" title="The path names the same item as before">std::process::</span>"#),
        "{html}"
    );
    assert_eq!(html.matches(r#"class="ln rf""#).count(), 1, "{html}");
    assert!(
        html.contains(">+1</span> <span class=\"d-del\">−1<"),
        "{html}"
    );
    let changes = crate::review::changes(&it);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(
        (changes[0].old.as_slice(), changes[0].new.as_slice()),
        (&[3][..], &[3][..])
    );

    // Side by side, the old line has them struck out where they were.
    crate::settings::set(crate::settings::Settings {
        split: true,
        ..Default::default()
    });
    let html = d.source_html(&it, Some(true), false);
    crate::settings::set(Default::default());
    assert_eq!(html.matches(r#"class="wc tq td""#).count(), 1, "{html}");
    assert!(html.contains("std::process::</span>Command"), "{html}");
}

#[test]
fn moved_lines_are_marked_with_where_they_went() {
    use model::{Item, MovedLines, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    let total = compute_everything();".into()),
        SourceLine('-', "    b();".into()),
        SourceLine('+', "    c();".into()),
        SourceLine(' ', "}".into()),
    ];
    it.moved_lines = vec![MovedLines {
        side: '-',
        start: 1,
        len: 1,
        other: "c::g".into(),
        other_line: 7,
        extracted: false,
    }];
    let html = d.source_html(&it, Some(true), false);
    // A moved line has nothing marked, so it is faded like other removed
    // lines that nothing lives on of.
    assert!(html.contains(r#"class="ln del mv gone""#), "{html}");
    // `c::g` is not in the data, so the note gives the line only.
    assert!(html.contains("moved to line 7"), "{html}");
    assert!(html.contains("(1 moved)"), "{html}");
    // The other removed line is an ordinary one, with its words marked.
    assert_eq!(html.matches(" mv ").count(), 1, "{html}");
    assert!(html.contains(r#"class="ln del" "#), "{html}");
}

#[test]
fn moved_blocks_have_a_note_on_each_line() {
    use model::{Item, MovedLines, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    if let Some(x) = compute_everything() {".into()),
        SourceLine('-', "        report(x);".into()),
        SourceLine('-', "    }".into()),
        SourceLine('-', "    done();".into()),
        SourceLine(' ', "}".into()),
    ];
    it.moved_lines = vec![MovedLines {
        side: '-',
        start: 1,
        len: 3,
        other: "c::g".into(),
        other_line: 7,
        extracted: false,
    }];
    let html = d.source_html(&it, Some(true), false);
    // The first line says where the block went; the others have an empty
    // note, for the rule along the block.
    assert_eq!(html.matches("moved to line 7").count(), 1, "{html}");
    assert_eq!(
        html.matches(r#"class="mv-note mv-cont""#).count(),
        1,
        "{html}"
    );
    // The last line's note ends the rule in a hook.
    assert_eq!(
        html.matches(r#"class="mv-note mv-cont mv-last""#).count(),
        1,
        "{html}"
    );
    // Removed lines that nothing lives on of are faded, moved or not.
    assert_eq!(
        html.matches(r#"class="ln del mv gone""#).count(),
        3,
        "{html}"
    );
    assert_eq!(html.matches(r#"class="ln del gone""#).count(), 1, "{html}");
}

/// A new function in `c::tracks::high` whose lines all come from the
/// removed one in `c::high_track`.
fn moved_function(line: &str) -> Data {
    use model::{Item, MovedLines, SourceLine, Status};
    let item = |module: &str, status: Status, first: usize, other: &str, other_line: u32| {
        let tag = if status == Status::Added { '+' } else { '-' };
        let mut it = Item {
            status,
            ..Default::default()
        };
        it.info.id = format!("{module}::merge");
        it.info.name = "merge".into();
        it.info.module = module.into();
        it.info.kind = model::Kind::Fn;
        it.info.sig = "fn merge()".into();
        it.info.line = first;
        it.source = ["fn merge() {", "    start();", "    stop();", "}"]
            .iter()
            .map(|l| SourceLine(tag, l.to_string()))
            .collect();
        it.moved_lines = vec![MovedLines {
            side: tag,
            start: 0,
            len: 4,
            other: format!("{other}::merge"),
            other_line,
            extracted: false,
        }];
        it
    };
    let mut new = item("c::tracks::high", Status::Added, 9, "c::high_track", 3);
    new.source[1].1 = line.into();
    // A blank line after it, as on a `stage` page.
    new.source.push(SourceLine('+', String::new()));
    let old = item("c::high_track", Status::Removed, 3, "c::tracks::high", 9);
    let mut out = empty().out;
    for it in [new, old] {
        out.items.insert(it.info.id.clone(), it);
    }
    Data::new(out)
}

#[test]
fn a_function_that_moved_as_a_whole_says_so() {
    let label = |line: &str, id: &str| {
        let d = moved_function(line);
        d.moved_html(d.item(id).unwrap())
    };
    let (new, old) = ("c::tracks::high::merge", "c::high_track::merge");
    let places = "from high_<wbr>track to tracks::<wbr>high";
    for id in [new, old] {
        let html = label("    start();", id);
        assert!(
            html.contains(&format!(">moved unchanged {places}<")),
            "{html}"
        );
        assert!(html.contains(&format!("from {old}\nto {new}")), "{html}");
    }
    let html = label("  start();", new);
    assert!(
        html.contains(&format!(">moved {places}, only whitespace changed<")),
        "{html}"
    );
    // Lines also count as moved if they only borrow differently.
    let html = label("    start(&x);", new);
    assert!(html.contains(&format!(">moved {places}<")), "{html}");
}

/// An item paired with its old version: a method, whose type moved along.
#[test]
fn a_moved_item_shows_both_places() {
    use model::{Item, SourceLine, Status};
    let mut it = Item {
        status: Status::Changed,
        old_file: Some("src/high_track.rs".into()),
        old_line: Some(3),
        source: ["fn merge() {", "    stop();", "}"]
            .map(|l| SourceLine(' ', l.into()))
            .to_vec(),
        ..Default::default()
    };
    it.changes.moved_from = Some("c::high_track::Track::merge".into());
    it.info.id = "c::tracks::high::Track::merge".into();
    it.info.parent = Some("c::tracks::high::Track".into());
    it.info.kind = model::Kind::Method;
    it.info.file = "src/tracks/high.rs".into();
    it.info.line = 9;
    let d = empty();
    let html = d.moved_html(&it);
    assert!(
        html.contains(">moved unchanged from high_<wbr>track to tracks::<wbr>high<"),
        "{html}"
    );
    let html = marked_html(crate::pages::row_source(&d, &it));
    assert!(
        html.contains("src/<wbr>high_track.rs:3 → src/<wbr>tracks/<wbr>high.rs:9"),
        "{html}"
    );
}

#[test]
fn moved_function_with_folded_signature_keeps_its_note() {
    let d = moved_function("    start();");
    let note = |id: &str, unfolded: &[usize]| {
        let it = d.item(id).unwrap();
        let unfolded = unfolded.iter().copied().collect();
        let html = marked_html(d.source_seg(it, Some(true), true, &unfolded));
        // What is shown, without the folded signature.
        let shown = match html.split_once(r#"<span class="fold" hidden>"#) {
            Some((_, rest)) => rest.split_once("</span></span>").unwrap().1.to_string(),
            None => html,
        };
        let shown = shown.split_once("start").unwrap();
        (shown.0.to_string(), shown.1.to_string())
    };
    let (new, old) = ("c::tracks::high::merge", "c::high_track::merge");
    let (before, _) = note(new, &[]);
    assert!(before.contains(r#"class="mv-note mv-lead""#), "{before}");
    assert!(
        before.contains("in <code>high_<wbr>track</code>"),
        "{before}"
    );
    // The closing brace is left out: the rule ends on the line before.
    let (before, after) = note(old, &[]);
    assert!(before.contains("moved to"), "{before}");
    assert!(after.contains("mv-cont mv-last"), "{after}");
    let (before, _) = note(new, &[0]);
    assert!(!before.contains("mv-lead"), "{before}");
    assert_eq!(before.matches("moved from").count(), 1, "{before}");
}

#[test]
fn removed_lines_that_keep_nothing_are_not_marked() {
    let d = empty();
    let html = |lines: &[&str]| -> Vec<String> {
        lines
            .iter()
            .map(|l| code_html(&d, l, Links::None))
            .collect()
    };
    let old = html(&[
        "    let total = sum(values);",
        "    println!(\"total computed\");",
        "    old();",
    ]);
    let new = html(&["    let total = sum_all(values);", "    new();"]);
    let (ma, _) = mark_changed_lines(&old, &new).unwrap();
    // A line that keeps a word, or most of its tokens, has its changes
    // marked.
    assert!(has_marks(&ma[0]), "{}", ma[0]);
    assert!(has_marks(&ma[2]), "{}", ma[2]);
    // Of the `println!`, at most a bracket is kept: it is removed whole.
    assert!(!has_marks(&ma[1]), "{}", ma[1]);
}

#[test]
fn inline_diffs_number_old_and_new_lines() {
    use model::{Item, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    // Not a function, whose signature and closing brace are folded.
    it.info.kind = model::Kind::Struct;
    it.old_line = Some(4);
    it.info.line = 10;
    it.source = vec![
        SourceLine(' ', "struct S {".into()),
        SourceLine('-', "    a: u8,".into()),
        SourceLine('+', "    b: u8,".into()),
        SourceLine(' ', "}".into()),
    ];
    let html = d.source_html(&it, Some(true), false);
    for want in [
        r#"<span class="lno" data-o="4" data-n="10"></span><span class="sg" data-t="">"#,
        r#"<span class="lno" data-o="5" data-n=""></span><span class="sg" data-t="-">"#,
        r#"<span class="lno" data-o="" data-n="11"></span><span class="sg" data-t="+">"#,
        r#"<span class="lno" data-o="6" data-n="12"></span>"#,
        r#"style="--lnw: 2ch""#,
    ] {
        assert!(html.contains(want), "{want}\n{html}");
    }
    // File diffs: numbered from the hunk header on.
    let html = crate::files::hunks_html(
        &d,
        &[
            SourceLine('@', "98 120".into()),
            SourceLine(' ', "a".into()),
            SourceLine('-', "b".into()),
            SourceLine('+', "c".into()),
        ],
        "",
    );
    for want in [
        r#"<span class="lno" data-o="98" data-n="120"></span>"#,
        r#"<span class="lno" data-o="99" data-n=""></span>"#,
        r#"<span class="lno" data-o="" data-n="121"></span>"#,
        r#"style="--lnw: 3ch""#,
    ] {
        assert!(html.contains(want), "{want}\n{html}");
    }
}

#[test]
fn long_names_get_line_break_opportunities() {
    assert_eq!(esc_path("a/<b>/c_d.rs"), "a/<wbr>&lt;b&gt;/<wbr>c_d.rs");
    assert_eq!(
        esc_name("dora_message::version_tests::release_candidate"),
        "dora_<wbr>message::<wbr>version_<wbr>tests::<wbr>release_<wbr>candidate"
    );
    assert_eq!(
        esc_name("DaemonCoordinatorEvent::new"),
        "Daemon<wbr>Coordinator<wbr>Event::<wbr>new"
    );
    // Not inside an acronym, nor at a leading, trailing or doubled `_`.
    assert_eq!(esc_name("__private_x_"), "__private_<wbr>x_");
    assert_eq!(esc_name("HTTPServer"), "HTTPServer");
    assert_eq!(esc_name("a__b"), "a__b");
    assert_eq!(
        esc_name("<Arc<T> as Log>::log"),
        "&lt;Arc&lt;T&gt; as Log&gt;::<wbr>log"
    );
}

#[test]
fn signature_diffs_tag_new_items() {
    use model::{Item, Kind, Status};
    let item = |id: &str, kind: Kind, status: Status| Item {
        status,
        info: model::ItemInfo {
            id: id.into(),
            kind,
            name: id.rsplit("::").next().unwrap().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = empty().out;
    out.items.insert(
        "c::Order".into(),
        item("c::Order", Kind::Struct, Status::Added),
    );
    out.items.insert(
        "c::Shop".into(),
        item("c::Shop", Kind::Struct, Status::Changed),
    );
    let d = Data::new(out);
    let mut refs = BTreeMap::new();
    refs.insert(
        "Order".to_string(),
        Ref {
            id: Some("c::Order".into()),
            path: "c::Order".into(),
            member: None,
        },
    );
    let new = "pub struct Shop {\n    orders: Vec<Order>,\n}";
    let at = [new.find("Order").unwrap() as u32];
    let diff = SigDiff {
        spans: vec![
            DiffSpan::Same {
                text: "pub struct Shop {\n".into(),
            },
            DiffSpan::Removed {
                text: "    ids: Vec<u32>,\n".into(),
                g: 1,
            },
            DiffSpan::Same {
                text: "    ".into(),
            },
            DiffSpan::Added {
                text: "orders: Vec<Order>,".into(),
                g: 2,
            },
            DiffSpan::Same { text: "\n}".into() },
        ],
        notes: Vec::new(),
    };
    let html = structured_diff_html(&d, &diff, &refs, &at, "c::Shop");
    assert!(
        html.contains(r#"<a class="ref new" data-id="c::Order""#),
        "{html}"
    );
    let html = sig_diff_html(
        &d,
        "pub struct Shop {\n    ids: Vec<u32>,\n}",
        new,
        &refs,
        &at,
        "c::Shop",
    );
    assert!(
        html.contains(r#"<a class="ref new" data-id="c::Order""#),
        "{html}"
    );
    // A plain signature is not tagged.
    let html = code_html(
        &d,
        new,
        Links::Sig {
            refs: &refs,
            at: &at,
            base: 0,
            diff_of: None,
        },
    );
    assert!(
        html.contains(r#"<a class="ref " data-id="c::Order""#),
        "{html}"
    );
}

#[test]
fn field_accesses_are_tagged_by_their_fields_change() {
    use model::{DiffNote, Item, Kind, PieceChange, Status};
    let note = |text: &str, member: &str, change| DiffNote {
        text: text.into(),
        full: None,
        groups: Vec::new(),
        member: Some(member.into()),
        docs: None,
        change,
        old_member: None,
        old_docs: None,
        replaced: None,
    };
    let mut queue = Item {
        status: Status::Changed,
        info: model::ItemInfo {
            id: "c::Queue".into(),
            kind: Kind::Struct,
            name: "Queue".into(),
            sig: "pub struct Queue {\n    pub(crate) items: Vec<u32>,\n    limit: usize,\n    limit_hit: bool,\n}"
                .into(),
            ..Default::default()
        },
        ..Default::default()
    };
    queue.sig_diff = Some(SigDiff {
        spans: Vec::new(),
        notes: vec![
            note("field `limit`: `u32` → `usize`", "limit", None),
            note(
                "field `limit_hit: bool` added",
                "limit_hit",
                Some(PieceChange::Added),
            ),
        ],
    });
    let mut out = empty().out;
    out.items.insert("c::Queue".into(), queue);
    let d = Data::new(out);
    let tag = |field: &str| field_tag(&d, "c::Queue", field);
    assert_eq!(tag("items"), None);
    assert_eq!(tag("limit"), Some("chg"));
    assert_eq!(tag("limit_hit"), Some("new"));

    let sig = &d.item("c::Queue").unwrap().info.sig;
    assert_eq!(
        field_line(sig, "items"),
        Some("    pub(crate) items: Vec<u32>,")
    );
    assert_eq!(field_line(sig, "limit"), Some("    limit: usize,"));
    assert_eq!(field_line(sig, "lim"), None);

    // The access links to the struct, tagged as its field is.
    let html = code_html(
        &d,
        "self.limit_hit = self.items.len() > self.limit;",
        Links::Source {
            line: 3,
            refs: &[("3:5", "limit_hit"), ("3:22", "items"), ("3:41", "limit")]
                .into_iter()
                .map(|(at, m)| {
                    let r = Ref {
                        id: Some("c::Queue".into()),
                        path: format!("c::Queue::{m}"),
                        member: Some(m.into()),
                    };
                    (at.to_string(), r)
                })
                .collect(),
            of: "c::Queue::push",
        },
    );
    assert!(
        html.contains(r#"<a class="ref new" data-id="c::Queue" data-kind="struct" data-path="c::Queue::limit_hit""#),
        "{html}"
    );
    assert!(html.contains(r#"data-member="items""#), "{html}");
    assert!(
        html.contains(r#"<a class="ref chg" data-id="c::Queue""#),
        "{html}"
    );
}

#[test]
fn joined_method_chain_marks_changed_words() {
    // A method chain over several lines that became one line, with its
    // argument moved to a new binding, in a block whose other lines were
    // rewritten.
    let d = empty();
    let html = |lines: &str| -> Vec<String> {
        lines
            .lines()
            .map(|l| code_html(&d, l, Links::None))
            .collect()
    };
    let old = html(
        "    ) -> Shared<Handle<Result<Page, Error>>> {
        match self
            .pending
            .entry((page_id, zoom))
        {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => {",
    );
    let new = html(
        "    ) -> LoadTask {
        let key = (page_id, zoom);
        match self.pending.get(&key).and_then(Weak::upgrade) {
            Some(task) => task,
            None => {",
    );
    let (ma, mb) = mark_changed_lines(&old, &new).unwrap();
    // `match self.pending` and the `{` that moved up are the same.
    assert_eq!(marks(&ma[1]), "        _____ ____");
    assert_eq!(marks(&ma[2]), "            ________");
    // Of `.entry((page_id, zoom))`, only brackets and a comma are kept, so
    // it is shown as removed whole, without marks.
    assert!(!has_marks(&ma[3]), "{}", ma[3]);
    assert_eq!(marks(&ma[4]), "        _");
    let chain = marks(&mb[2]);
    assert!(
        chain.starts_with("        _____ _____________get"),
        "{chain}"
    );
    assert!(chain.contains("&amp;key"), "{chain}");
    // A `get` of a removed line two lines down isn't taken for this one:
    // nothing of that line is kept, so it is shown as removed whole.
    assert!(!has_marks(&ma[5]), "{}", ma[5]);
}

#[test]
fn rows_of_changed_definitions_have_their_source() {
    use model::{Item, SourceLine, Status};
    let mut out = empty().out;
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.signature = true;
    it.info.id = "c::Shape".into();
    it.info.kind = model::Kind::Enum;
    it.info.module = "c".into();
    it.info.file = "src/lib.rs".into();
    it.info.line = 1;
    it.old_line = Some(1);
    it.info.sig = "pub enum Shape {\n    Circle,\n    Square,\n}".into();
    it.old_sig = Some("pub enum Shape {\n    Circle,\n}".into());
    it.source = vec![
        SourceLine(' ', "pub enum Shape {".into()),
        SourceLine(' ', "    Circle,".into()),
        SourceLine('+', "    /// Four equal sides.".into()),
        SourceLine('+', "    Square,".into()),
        SourceLine(' ', "}".into()),
    ];
    out.items.insert(it.info.id.clone(), it);
    let d = Data::new(out);
    let html = marked_html(crate::pages::row_source(&d, d.item("c::Shape").unwrap()));
    // Like a new item's source, with its location and line numbers, but
    // closed: the signature diff above already shows the change.
    assert!(
        html.contains(r#"<details class="src "  ><summary><b>Source</b>"#),
        "{html}"
    );
    assert!(html.contains("src/<wbr>lib.rs:1"), "{html}");
    assert!(html.contains("Four equal sides."), "{html}");
}

#[test]
fn call_moved_into_a_closure_keeps_its_words() {
    // A call that now runs in the closure of a new check, as
    // `check(…).map(|()| { call(…) })`, split over several lines.
    let d = empty();
    let html = |lines: &str| -> Vec<String> {
        lines
            .lines()
            .map(|l| code_html(&d, l, Links::None))
            .collect()
    };
    let old = html(
        "        registry.add_route(from_id, from_port, to_id, to_port);
        Ok(())",
    );
    let new = html(
        "        registry
            .check_route(
                &from_id,
                &from_port,
                &to_id,
                &to_port,
            )
            .map(|()| {
                registry.add_route(
                    from_id,
                    from_port,
                    to_id,
                    to_port,
                );
            })",
    );
    let (ma, mb) = mark_changed_lines(&old, &new).unwrap();
    let unmarked = |l: &String| !marks(l).contains(|c| c != ' ' && c != '_');
    // The call and its receiver are the same, not the receiver of the new
    // check.
    assert!(unmarked(&ma[0]), "{}", ma[0]);
    assert_eq!(marks(&mb[0]), "        registry");
    // So is the comma that rustfmt adds after the last argument.
    for line in &mb[8..14] {
        assert!(unmarked(line), "{line}");
    }
}

/// The marked words of a line of `mark_changed_lines`, with the others
/// as `_`.
fn marks(l: &str) -> String {
    let text = |l: &str| -> String {
        l.split('<')
            .map(|p| p.split_once('>').map_or(p, |(_, t)| t))
            .collect()
    };
    // A lone punctuation mark counts as a mark like any other.
    let l = l.replace(r#"<span class="wc pt">"#, r#"<span class="wc">"#);
    let mut out = String::new();
    for (k, part) in l.split(r#"<span class="wc">"#).enumerate() {
        let (marked, rest) = match k {
            0 => ("", part),
            _ => part.split_once("</span>").unwrap(),
        };
        out.push_str(&text(marked));
        out.extend(text(rest).chars().map(|c| if c == ' ' { ' ' } else { '_' }));
    }
    out
}

#[test]
fn doc_tests_by_fence_info_as_rustdoc_reads_it() {
    use super::markdown::{DocTest::*, doc_test};
    for (info, test) in [
        ("", Run),
        ("rust", Run),
        ("edition2021", Run),
        ("should_panic", ShouldPanic),
        ("no_run", NoRun),
        ("rust,no_run", NoRun),
        ("compile_fail", CompileFail),
        ("compile_fail,E0308", CompileFail),
        ("E0308,compile_fail", NotRust),
        ("ignore", Ignore),
        ("ignore-wasm32", Ignore),
        ("text", NotRust),
        ("toml", NotRust),
        ("text,no_run", NotRust),
        ("no_run,text", NoRun),
        ("rust,text", Run),
        ("{.example}", Run),
        ("rust,custom", NotRust),
    ] {
        assert_eq!(doc_test(info), test, "{info:?}");
    }
}

#[test]
fn doc_code_blocks_say_whether_they_are_tested() {
    let d = empty();
    let html = docs_html(
        &d,
        "```\nlet a = \"two\nlines\";\n## not hidden\n#\n```\n\n```no_run\nf();\n```\n\n```text\nplain\n```",
        &BTreeMap::new(),
        true,
    );
    assert!(html.contains(r#"<span class="dtest dt-run""#), "{html}");
    assert!(html.contains(">doctest</span>"), "{html}");
    assert!(html.contains(">compiled, not run</span>"), "{html}");
    assert!(
        html.contains(
            r#"title="Not Rust code, so not a doctest">not tested</span><pre>plain</pre>"#
        ),
        "{html}"
    );
    // A string over two lines stays one string, closed and opened again.
    assert!(
        html.contains(r#"<span class="str">&quot;two</span>"#),
        "{html}"
    );
    assert!(
        html.contains("\n<span class=\"str\">lines&quot;</span>"),
        "{html}"
    );
    // `##` is a `#` that rustdoc shows; `#` alone is a hidden empty line.
    assert!(html.contains("\n# not hidden\n"), "{html}");
    assert!(
        html.contains(r#"part of the test"></span></pre>"#),
        "{html}"
    );
    // Not a library: none of its doctests run.
    let bin = docs_html(&d, "```\nf();\n```", &BTreeMap::new(), false);
    assert!(bin.contains("libraries only\">not tested</span>"), "{bin}");
}

#[test]
fn safety_sections_are_split_from_the_rest_of_the_docs() {
    let docs = "Does things.\n\n```\n# Safety\n```\n\n# Safety\n\nCall it once, see [x].\n\n## Details\n\nStill safety.\n\n# Examples\n\nMore.\n\n[x]: https://example.com";
    let parts = doc_sections(docs);
    let safety: Vec<bool> = parts.iter().map(|p| p.0).collect();
    assert_eq!(safety, [false, true, false], "{parts:?}");
    // A heading in a code block is code, not a section.
    assert!(parts[0].1.contains("```\n# Safety\n```"), "{parts:?}");
    // Subheadings stay in the section; the next top heading ends it.
    assert!(parts[1].1.starts_with("# Safety\n"), "{parts:?}");
    assert!(parts[1].1.contains("Still safety."), "{parts:?}");
    assert!(parts[2].1.starts_with("# Examples\n"), "{parts:?}");
    // Every part keeps the link definitions.
    assert!(
        parts
            .iter()
            .all(|p| p.1.contains("[x]: https://example.com")),
        "{parts:?}"
    );
    assert_eq!(doc_sections("Just this."), [(false, "Just this.\n".into())]);
}

#[test]
fn listings_show_all_docs_and_fold_long_ones_but_not_safety() {
    use model::{Item, Status};
    let mut out = empty().out;
    for (id, docs) in [
        ("c::short", "First.\n\nSecond.".to_string()),
        (
            "c::long",
            format!("{}\n# Safety\n\nOnly once.", "A line.\n\n".repeat(20)),
        ),
    ] {
        let mut it = Item {
            status: Status::Added,
            ..Default::default()
        };
        it.info.id = id.into();
        it.info.kind = model::Kind::Fn;
        it.info.module = "c".into();
        it.info.sig = "pub unsafe fn f()".into();
        it.info.docs = docs;
        out.items.insert(it.info.id.clone(), it);
    }
    let d = Data::new(out);
    let html = |id| d.docs_block_html(d.item(id).unwrap(), DocsFold::Folded);
    let short = html("c::short");
    assert!(short.contains("<p>Second.</p>"), "{short}");
    assert!(!short.contains("folded"), "{short}");
    let long = html("c::long");
    assert!(
        long.contains(r#"<div class="dblk folded">"#)
            && long.contains(r#"<details class="dunfold"><summary></summary></details><div class="dblk safety"><h1>Safety</h1>"#),
        "{long}"
    );
    // Not folded where the docs have room (`full`).
    let full = d.docs_block_html(d.item("c::long").unwrap(), DocsFold::Full);
    assert!(!full.contains("folded"), "{full}");
    assert!(full.contains(r#"<div class="dblk safety">"#), "{full}");
    // Folded in a card too, which remembers whether they were shown in full.
    let card = |open| d.docs_block_html(d.item("c::long").unwrap(), DocsFold::Card(open));
    assert!(
        card(false).contains(r#"<details class="dunfold" data-docs="c::long"><summary>"#),
        "{}",
        card(false)
    );
    assert!(
        card(true)
            .contains(r#"<details class="dunfold" data-docs="c::long" open data-rendered-open>"#),
        "{}",
        card(true)
    );
}

#[test]
fn field_notes_list_where_the_field_is_used() {
    use model::{Item, Kind, Status};
    let item = |id: &str, kind: Kind| Item {
        status: Status::Changed,
        info: model::ItemInfo {
            id: id.into(),
            kind,
            name: id.rsplit("::").next().unwrap().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let access = |field: &str| Ref {
        id: Some("c::S".into()),
        path: format!("c::S::{field}"),
        member: Some(field.into()),
    };
    let mut s = item("c::S", Kind::Struct);
    s.info.searched_fields = vec!["a".into(), "b".into()];
    let mut imp = item("c::impl-S", Kind::Impl);
    imp.info.self_ty = Some("c::S".into());
    let mut new = item("c::S::new", Kind::Method);
    new.info.parent = Some("c::impl-S".into());
    new.info.source_refs.insert("3:4".into(), access("a"));
    let mut read = item("c::read", Kind::Fn);
    read.info.source_refs.insert("8:6".into(), access("a"));
    read.info.source_refs.insert("8:16".into(), access("a"));
    // A removed function's names are the base's.
    let mut gone = item("c::gone", Kind::Fn);
    gone.status = Status::Removed;
    gone.info.source_refs.insert("9:6".into(), access("a"));
    let mut out = empty().out;
    for it in [s, imp, new, read, gone] {
        out.items.insert(it.info.id.clone(), it);
    }
    let d = Data::new(out);
    let note = |field: &str, change| model::DiffNote {
        text: format!("field `{field}: u8` added"),
        full: None,
        groups: vec![1],
        member: Some(field.into()),
        docs: None,
        change: Some(change),
        old_member: None,
        old_docs: None,
        replaced: None,
    };
    let diff = SigDiff {
        spans: vec![DiffSpan::Same {
            text: "struct S;".into(),
        }],
        notes: vec![
            note("a", model::PieceChange::Added),
            note("b", model::PieceChange::Added),
            note("c", model::PieceChange::Added),
            note("d", model::PieceChange::Removed),
        ],
    };
    let html = structured_diff_html(&d, &diff, &BTreeMap::new(), &[], "c::S");
    let lis: Vec<&str> = html.split("<li ").skip(1).collect();
    // A method of the struct's own impl by its name alone, each item once.
    assert!(
        lis[0].contains(r#"<span class="dim">used by</span> <a class="ref " data-id="c::S::new""#),
        "{}",
        lis[0]
    );
    assert!(
        lis[0].contains(">new</a>, <a class=\"ref \" data-id=\"c::read\""),
        "{}",
        lis[0]
    );
    assert!(!lis[0].contains("c::gone"), "{}", lis[0]);
    assert_eq!(lis[0].matches("data-id=").count(), 2, "{}", lis[0]);
    // Looked up without finding any.
    assert!(
        lis[1].contains("not used anywhere in the analyzed crates"),
        "{}",
        lis[1]
    );
    // Not looked up: nothing to say.
    assert!(!lis[2].contains("field-users"), "{}", lis[2]);
    assert!(!lis[3].contains("field-users"), "{}", lis[3]);
}

/// The marks of `mark_changed_lines` on code, per side, as with `marks`.
fn code_marks(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let d = empty();
    let html =
        |s: &str| -> Vec<String> { s.lines().map(|l| code_html(&d, l, Links::None)).collect() };
    let (a, b) = mark_changed_lines(&html(old), &html(new)).unwrap();
    let m = |l: Vec<String>| l.iter().map(|l| marks(l)).collect();
    (m(a), m(b))
}

#[test]
fn brackets_are_kept_or_marked_with_their_partners() {
    // A closure body that became an expression: both of its braces are
    // removed, not only the `{`.
    let (a, _) = code_marks(
        "    let ok = items.iter().map(|item| {\n        item.size + 1\n    });\n    total(ok)",
        "    let ok = items.iter().map(|item| item.size + 1);\n    total(ok)",
    );
    assert_eq!(a[0], "    ___ __ _ _______________________ {");
    assert_eq!(a[2], "    }__");
    // A loop that became a closure: the closure's braces are both added,
    // rather than its `{` added and its `}` kept from the old loop.
    let (_, b) = code_marks(
        "    if let Some(cfg) = load() {\n        apply(cfg);\n    }\n    for x in xs {\n        run(x);\n    }",
        "    let cfg = load().unwrap_or_default();\n    apply(cfg);\n    xs.iter().for_each(|x| {\n        run(x);\n    });",
    );
    assert_eq!(b[2], "    xs.iter().for_each(|x| {");
    assert_eq!(b[4], "    });");
    // A block that became an expression: the line that only closed it
    // shows its `}` as removed instead of being faded, so that the two
    // braces are seen together.
    let (a, _) = code_marks(
        "        Kind::Empty => {\n            Ok(build(()).into_data())\n        }\n        Kind::Full(x) => Ok(x),",
        "        Kind::Empty => Ok(empty()),\n        Kind::Full(x) => Ok(x),",
    );
    assert_eq!(a[0], "        ___________ _____ {");
    assert_eq!(a[2], "        }");
}

/// The html outside the hidden folds of a source view.
fn outside_folds(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((before, after)) = rest.split_once(r#"<span class="fold" hidden>"#) {
        out += before;
        let mut depth = 1;
        let mut end = after.len();
        for (i, _) in after.match_indices('<') {
            if after[i..].starts_with("<span") {
                depth += 1;
            } else if after[i..].starts_with("</span>") {
                depth -= 1;
                if depth == 0 {
                    end = i + "</span>".len();
                    break;
                }
            }
        }
        rest = &after[end..];
    }
    out + rest
}

#[test]
fn doc_comment_lines_are_found_at_the_start() {
    use crate::data::leading_doc_lines;
    assert_eq!(
        leading_doc_lines(&["/// a", "///", "/// b", "fn f() {}"]),
        3
    );
    assert_eq!(
        leading_doc_lines(&["    //! m", "    /// x", "    fn f()"]),
        2
    );
    // Four slashes are a plain comment, and so is `/**/`.
    assert_eq!(leading_doc_lines(&["//// no", "fn f()"]), 0);
    assert_eq!(leading_doc_lines(&["/**/", "fn f()"]), 0);
    assert_eq!(leading_doc_lines(&["/** a", " * b", " */", "fn f()"]), 3);
    assert_eq!(leading_doc_lines(&["/** a */", "fn f()"]), 1);
    assert_eq!(
        leading_doc_lines(&["#[doc = \"a\"]", "#[doc(hidden)]", "fn f()"]),
        1
    );
    // Docs after other attributes are not looked for.
    assert_eq!(leading_doc_lines(&["#[inline]", "/// a", "fn f()"]), 0);
    assert_eq!(leading_doc_lines(&[]), 0);
}

fn doc_item(source: &[(char, &str)]) -> model::Item {
    let mut it = model::Item {
        status: model::Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.id = "c::f".into();
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.old_line = Some(1);
    it.source = source
        .iter()
        .map(|&(t, l)| model::SourceLine(t, l.into()))
        .collect();
    it
}

#[test]
fn signature_ends_at_the_line_that_opens_the_body() {
    use crate::data::signature_end;
    assert_eq!(signature_end(&["fn f() {", "    a();", "}"]), Some(1));
    assert_eq!(
        signature_end(&[
            "#[inline]",
            "pub fn f<const N: usize>(",
            "    x: [u8; N], // (",
            ") -> u8",
            "where",
            "    u8: Copy,",
            "{",
            "    x[0]",
            "}",
        ]),
        Some(7)
    );
    // A body on the signature's line, or none.
    assert_eq!(signature_end(&["fn f() { a() }"]), None);
    assert_eq!(signature_end(&["fn f() { a();", "}"]), None);
    assert_eq!(signature_end(&["fn f(&self);"]), None);
}

#[test]
fn unchanged_docs_and_signature_are_folded_in_the_source() {
    let d = empty();
    let mut it = doc_item(&[
        (' ', "/// Does things."),
        (' ', "///"),
        (' ', "/// More about them."),
        (' ', "fn f() {"),
        ('-', "    a();"),
        ('+', "    b();"),
        (' ', "}"),
    ]);
    it.info.sig = "fn f()".into();
    let html = d.source_html(&it, Some(true), true);
    let visible = outside_folds(&html);
    // Shown once, above: in the source, folded into one row that shows
    // them with a click.
    assert!(!visible.contains("Does things"), "{visible}");
    assert!(!visible.contains("f() {"), "{visible}");
    assert!(
        visible.contains(r#"data-unfold="0" title="Show these lines">↑ 4 lines of docs and signature, shown above</span>"#),
        "{visible}"
    );
    assert!(
        html.contains("Does things") && html.contains("f() {"),
        "{html}"
    );
    assert!(visible.contains(r#"data-no="5""#), "{visible}");
    // Expanded, they are shown in place.
    let html = marked_html(d.source_seg(&it, Some(true), true, &[0].into()));
    let visible = outside_folds(&html);
    assert!(visible.contains("Does things"), "{visible}");
    assert!(!visible.contains("shown above"), "{visible}");
    // An item without changes (a callee shown for context) folds them too.
    let mut same = it.clone();
    same.status = model::Status::Unchanged;
    same.changes.body = false;
    same.source.retain(|l| l.0 != '-');
    for l in &mut same.source {
        l.0 = ' ';
    }
    let visible = outside_folds(&d.source_html(&same, Some(true), true));
    assert!(
        visible.contains("↑ 4 lines of docs and signature"),
        "{visible}"
    );
    assert!(visible.contains(r#"data-no="5""#), "{visible}");
    // Without docs, the signature alone; other items keep theirs.
    it.source.drain(..3);
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(
        visible.contains("↑ 1 line of signature, shown above"),
        "{visible}"
    );
    it.info.kind = model::Kind::Struct;
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(!visible.contains("shown above"), "{visible}");
}

#[test]
fn a_changed_attribute_left_out_of_the_signature_stays_shown() {
    let d = empty();
    let mut it = doc_item(&[
        (' ', "/// Does things."),
        ('+', "#[inline]"),
        (' ', "#[must_use]"),
        (' ', "fn f() -> u8 {"),
        ('-', "    1"),
        ('+', "    2"),
        (' ', "}"),
    ]);
    it.info.sig = "#[must_use]\nfn f() -> u8".into();
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(
        visible.contains("↑ 1 line of docs, shown above"),
        "{visible}"
    );
    assert!(visible.contains("inline"), "{visible}");
    // One that the signature shows is folded with it.
    it.source[1] = model::SourceLine(' ', "#[inline]".into());
    it.source[2] = model::SourceLine('+', "#[must_use]".into());
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(
        visible.contains("↑ 4 lines of docs and signature, changed +1 −0, shown above"),
        "{visible}"
    );
}

#[test]
fn changed_docs_and_signature_are_diffed_apart_from_the_code() {
    let d = empty();
    // As in the demo's `evaluate`: the docs and the signature both changed.
    let mut it = doc_item(&[
        ('-', "/// Evaluates."),
        ('-', "fn f(x: u8) {"),
        ('-', "    a();"),
        ('+', "/// Evaluates `x`."),
        ('+', "///"),
        ('+', "/// Fails on zero."),
        ('+', "fn f(x: u8, y: u8) {"),
        ('+', "    b();"),
        (' ', "}"),
    ]);
    it.changes.signature = true;
    let html = d.source_html(&it, Some(true), true);
    let visible = outside_folds(&html);
    assert!(
        visible.contains("↑ 6 lines of docs and signature, changed +4 −2, shown above"),
        "{visible}"
    );
    assert!(
        !visible.contains("Evaluates") && !visible.contains("y: u8"),
        "{visible}"
    );
    // The body's lines are compared with each other only.
    assert!(
        visible.contains(r#"<span class="wc">a</span>"#)
            && visible.contains(r#"<span class="wc">b</span>"#),
        "{visible}"
    );
    // The whole item still counts all of its changed lines.
    assert!(
        html.contains(">+5</span> <span class=\"d-del\">−3<"),
        "{html}"
    );
    // Docs and code that changed together are one change to review.
    assert_eq!(crate::review::changes(&it).len(), 1);
}

#[test]
fn the_closing_brace_goes_with_the_signature() {
    let d = empty();
    let mut it = doc_item(&[
        (' ', "fn f() {"),
        ('-', "    a();"),
        ('+', "    b();"),
        (' ', "}"),
    ]);
    it.info.sig = "fn f()".into();
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(visible.contains("↑ 1 line of signature"), "{visible}");
    assert!(!visible.contains(">}<"), "{visible}");
    assert!(visible.contains(r#"data-no="2""#), "{visible}");
    assert!(!visible.contains(r#"data-no="3""#), "{visible}");
    // Without a folded signature, it stays.
    it.source[0] = model::SourceLine(' ', "fn f() { // x".into());
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(visible.contains(r#"data-no="3""#), "{visible}");
}

#[test]
fn a_signature_with_comments_stays_shown() {
    let d = empty();
    let mut it = doc_item(&[
        (' ', "/// Does things."),
        (' ', "fn f("),
        ('-', "    x: u8, // the old meaning"),
        ('+', "    x: u8, // the new meaning"),
        (' ', ") {"),
        (' ', "    a();"),
        (' ', "}"),
    ]);
    it.info.sig = "fn f(x: u8)".into();
    let visible = outside_folds(&d.source_html(&it, Some(true), true));
    assert!(
        visible.contains("↑ 1 line of docs, shown above"),
        "{visible}"
    );
    assert!(visible.contains("meaning"), "{visible}");
}

#[test]
fn replaced_lines_pair_with_what_they_became() {
    use super::pairing::pair_lines;
    // A struct literal that became a constructor call and assignments.
    let old = [
        "    let cfg = Thing {",
        "        b: b.clone(),",
        "        c: x.c(),",
        "        d,",
        "    };",
    ];
    let new = [
        "    let mut cfg = Thing::new(",
        "        b.clone(),",
        "        x.c(),",
        "    );",
        "    cfg.d = d;",
    ];
    // The closing lines share only their `;`, and `d,` is too little of
    // `cfg.d = d;`.
    assert_eq!(pair_lines(&old, &new), [(0, 0), (1, 1), (2, 2)]);
    // Lines that share only punctuation don't pair, however much of it.
    assert_eq!(pair_lines(&["    ),"], &["),"]), []);
    assert_eq!(pair_lines(&["foo(a)?;"], &["bar(b)?;"]), []);
    // Nor do lines that share only a keyword among other words.
    assert_eq!(
        pair_lines(&["let a = foo(1);"], &["let b = bar(2, 3);"]),
        []
    );
    // Indentation doesn't count.
    assert_eq!(
        pair_lines(&["a.b();"], &["if x {", "    a.b();", "}"]),
        [(0, 1)]
    );
    // Nothing to pair.
    assert_eq!(pair_lines(&[], &["a"]), []);
    assert_eq!(pair_lines(&["", "a"], &["", "b"]), []);
}

#[test]
fn pairs_keep_the_order_of_both_sides() {
    use super::pairing::pair_lines;
    // Two statements that swapped places: only one of them can pair, and
    // it is the one that is more alike.
    let old = ["let first = one(x);", "let second = two(y, z);"];
    let new = ["let second = two(y, z, w);", "let first = one(x);"];
    assert_eq!(pair_lines(&old, &new), [(0, 1)]);
    // A line pairs with the most similar line, not the first that is
    // similar enough, unless that costs another pair.
    let old = ["send(peer, packet);"];
    let new = ["send(peer, other);", "send(peer, packet)?;"];
    assert_eq!(pair_lines(&old, &new), [(0, 1)]);
    let old = ["send(peer, packet);", "send(peer, last);"];
    assert_eq!(pair_lines(&old, &new), [(0, 0), (1, 1)]);
    // Inserted lines leave the lines around them paired.
    let old = ["stats.sent += 1;", "stats.bytes += size;"];
    let new = [
        "stats.sent = stats.sent.saturating_add(1);",
        "log(\"sent\");",
        "stats.bytes = stats.bytes.saturating_add(size);",
    ];
    assert_eq!(pair_lines(&old, &new), [(0, 0), (1, 2)]);
}

#[test]
fn block_headers_pair_before_a_line_that_moved_into_the_block() {
    use super::pairing::pair_lines;
    // A loop that got an `.enumerate()`, with a `let` from before it moved
    // into it and changed: the `let` lines are more alike, but the loop's
    // headers pair, so that its lines stay below its header.
    let old = [
        "    let mut total = scale(base, 2);",
        "    for row in grid.rows() {",
    ];
    let new = [
        "    for (i, row) in grid.rows().enumerate() {",
        "        let offset = offsets[i];",
        "        let mut total = scale(base + offset, 2);",
    ];
    assert_eq!(pair_lines(&old, &new), [(1, 0)]);
    // Headers of different kinds get nothing extra.
    let old = [
        "    let mut total = scale(base, 2);",
        "    if row in grid {",
    ];
    let new = [
        "    while row in grid.next() {",
        "        let mut total = scale(base + 1, 2);",
    ];
    assert_eq!(pair_lines(&old, &new), [(0, 1)]);
    // A header doesn't win over two pairs that it would cost.
    let old = [
        "    let mut total = scale(base, 2);",
        "    let limit = bound(total, 9);",
        "    for row in grid.rows() {",
    ];
    let new = [
        "    for (i, row) in grid.rows().enumerate() {",
        "        let mut total = scale(base + i, 2);",
        "        let limit = bound(total, 9);",
    ];
    assert_eq!(pair_lines(&old, &new), [(0, 1), (1, 2)]);
}

#[test]
fn paired_lines_are_rows_next_to_each_other() {
    use super::pairing::paired_rows;
    let (o, n) = (|a| (Some(a), None), |b| (None, Some(b)));
    // Old lines 10..14 and new lines 20..25; 11 → 20 and 13 → 23.
    let pairs = [(1, 0), (3, 3)];
    assert_eq!(
        paired_rows(10..14, 20..25, &pairs, false),
        [
            o(10),
            o(11),
            n(20),
            o(12),
            n(21),
            n(22),
            o(13),
            n(23),
            n(24)
        ]
    );
    assert_eq!(
        paired_rows(10..14, 20..25, &pairs, true),
        [
            o(10),
            (Some(11), Some(20)),
            (Some(12), Some(21)),
            n(22),
            (Some(13), Some(23)),
            n(24)
        ]
    );
    // Without pairs: all removed lines, then all added ones; side by
    // side, both from the top.
    assert_eq!(paired_rows(0..2, 0..1, &[], false), [o(0), o(1), n(0)]);
    assert_eq!(
        paired_rows(0..2, 0..1, &[], true),
        [(Some(0), Some(0)), o(1)]
    );
}

#[test]
fn pairs_and_runs_of_unpaired_lines_are_set_apart() {
    use super::pairing::{pair_gaps, paired_rows};
    // As above: 11 → 20 and 13 → 23, between unchanged lines 9 and 14.
    let mut rows = vec![(Some(9), Some(19))];
    rows.extend(paired_rows(10..14, 20..25, &[(1, 0), (3, 3)], false));
    rows.push((Some(14), Some(25)));
    let partner = |a| match a {
        11 => Some(20),
        13 => Some(23),
        _ => None,
    };
    let changed = |r: usize| rows[r].0.is_none() || rows[r].1.is_none();
    // A gap above each pair and above each run of lines without a
    // partner that follows a pair, none inside a pair or a run.
    assert_eq!(
        pair_gaps(&rows, partner, changed),
        [
            false, // 9, unchanged
            false, // -10
            true,  // -11
            false, // +20
            true,  // -12
            false, // +21
            false, // +22
            true,  // -13
            false, // +23
            true,  // +24
            false, // 14, unchanged
        ]
    );
}

#[test]
fn source_diff_shows_pairs_together() {
    use model::{Item, SourceLine, Status};
    let d = empty();
    let mut it = Item {
        status: Status::Changed,
        ..Default::default()
    };
    it.changes.body = true;
    it.info.kind = model::Kind::Fn;
    it.info.line = 1;
    it.source = vec![
        SourceLine(' ', "fn f() {".into()),
        SourceLine('-', "    let cfg = Thing {".into()),
        SourceLine('-', "        b: b.clone(),".into()),
        SourceLine('-', "        gone: 1,".into()),
        SourceLine('-', "        c: x.c(),".into()),
        SourceLine('-', "    };".into()),
        SourceLine('+', "    let mut cfg = Thing::new(".into()),
        SourceLine('+', "        b.clone(),".into()),
        SourceLine('+', "        x.c(),".into()),
        SourceLine('+', "    );".into()),
        SourceLine(' ', "}".into()),
    ];
    // The rows, by sign and line number.
    let rows = |html: &str| -> Vec<String> {
        html.split(r#"<span class="ln "#)
            .skip(1)
            .filter_map(|l| {
                let sign = l.split_once("data-t=\"")?.1.chars().next()?;
                let no = l.split_once("data-no=\"")?.1.split('"').next()?;
                matches!(sign, '+' | '-').then(|| format!("{sign}{no}"))
            })
            .collect()
    };
    let html = d.source_html(&it, Some(true), false);
    assert_eq!(
        rows(&html),
        ["-2", "+2", "-3", "+3", "-4", "-5", "+4", "-6", "+5"],
        "{html}"
    );
    // A gap above each pair and above each run of lines without a
    // partner that follows one: -4 alone, -6 and +5 together.
    let gaps: Vec<_> = html
        .split(r#"<span class="ln "#)
        .filter(|r| r.split('"').next().unwrap().contains("pg"))
        .map(|r| {
            r.split(r#"data-no=""#)
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
        })
        .collect();
    assert_eq!(gaps, ["3", "4", "5", "6"], "{html}");
    // The same lines count as before.
    assert!(
        html.contains(">+4</span> <span class=\"d-del\">−5<"),
        "{html}"
    );
    // A paired line isn't faded, whether or not it has marked words; a
    // line that nothing is left of is.
    assert_eq!(html.matches(r#"class="ln del gone"#).count(), 1, "{html}");
    assert!(
        html.contains(r#"<span class="ln del gone pg" data-t="-" data-no="4""#),
        "{html}"
    );
    // The words are marked as in the block as a whole.
    assert!(html.contains(r#"Thing<span class="wc">::new<b"#), "{html}");
    assert!(
        html.contains(r#"<span class="wc">c:</span> x.c(),"#),
        "{html}"
    );
}
