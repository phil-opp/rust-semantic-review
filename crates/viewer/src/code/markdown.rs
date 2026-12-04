//! Doc comment and Markdown rendering, with intra-doc links.

use super::{
    esc,
    highlight::{Links, code_html, ref_html},
};
use crate::data::Data;
use model::Ref;
use pulldown_cmark::{BrokenLink, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use std::collections::BTreeMap;

/// Renders doc comment markdown. Intra-doc links become cross links; raw
/// HTML from the docs is shown as text, never interpreted. Code blocks say
/// whether `cargo test` runs them; `runs_doctests`: whether it runs any of
/// this crate's (only a library's).
pub fn docs_html(d: &Data, md: &str, refs: &BTreeMap<String, Ref>, runs_doctests: bool) -> String {
    render_markdown(d, md, refs, Some(runs_doctests))
}

/// Renders a Markdown file (not a doc comment): code blocks without a
/// language are plain text, and no lines of them are hidden.
pub fn markdown_file_html(d: &Data, md: &str) -> String {
    render_markdown(d, md, &BTreeMap::new(), None)
}

/// `doctests`: for a doc comment, whether its crate's doctests run (see
/// [`docs_html`]); `None` for a Markdown file.
pub(super) fn render_markdown(
    d: &Data,
    md: &str,
    refs: &BTreeMap<String, Ref>,
    doctests: Option<bool>,
) -> String {
    let doc_comment = doctests.is_some();
    if md.trim().is_empty() {
        return String::new();
    }
    // `[text]` without a link definition: an intra-doc link if it resolves;
    // otherwise shown as written (`arr[0]`, `[u8]`).
    let callback = |link: BrokenLink<'_>| -> Option<(CowStr<'_>, CowStr<'_>)> {
        Some((format!("rpe-ref:{}", link.reference).into(), "".into()))
    };
    let parser = Parser::new_with_broken_link_callback(md, Options::ENABLE_TABLES, Some(callback));
    let mut events: Vec<Event> = Vec::new();
    // Closing tag for each open link, `None` for links shown as plain text.
    let mut link_stack: Vec<Option<&'static str>> = Vec::new();
    let mut code: Option<(DocTest, String)> = None;
    for event in parser {
        if let Some((test, buf)) = &mut code {
            match event {
                Event::Text(t) => buf.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let html = match doctests {
                        Some(runs) => doc_code_html(d, buf, *test, runs),
                        None if *test != DocTest::NotRust => {
                            format!("<pre>{}</pre>", code_html(d, buf.trim_end(), Links::None))
                        }
                        None => format!("<pre>{}</pre>", esc(buf.trim_end())),
                    };
                    events.push(Event::Html(html.into()));
                    code = None;
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let test = match kind {
                    CodeBlockKind::Indented if doc_comment => DocTest::Run,
                    CodeBlockKind::Fenced(lang) if doc_comment => doc_test(&lang),
                    // In a Markdown file, only blocks marked as Rust are.
                    CodeBlockKind::Fenced(lang)
                        if lang.split(',').any(|l| {
                            matches!(
                                l.trim(),
                                "rust" | "no_run" | "ignore" | "should_panic" | "compile_fail"
                            )
                        }) =>
                    {
                        DocTest::Run
                    }
                    _ => DocTest::NotRust,
                };
                code = Some((test, String::new()));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                let target = dest_url
                    .strip_prefix("rpe-ref:")
                    .unwrap_or(&dest_url)
                    .to_string();
                if let Some(r) = refs.get(&target) {
                    let open = ref_html(d, "", r, "");
                    // Keep the opening tag only; the link text follows as events.
                    let close_at = open.rfind("</").unwrap_or(open.len());
                    let close = if open.starts_with("<a") {
                        "</a>"
                    } else {
                        "</span>"
                    };
                    events.push(Event::Html(open[..close_at].to_string().into()));
                    link_stack.push(Some(close));
                } else if dest_url.starts_with("https://") || dest_url.starts_with("http://") {
                    events.push(Event::Html(
                        format!(
                            r#"<a href="{}" target="_blank" rel="noopener">"#,
                            esc(&dest_url)
                        )
                        .into(),
                    ));
                    link_stack.push(Some("</a>"));
                } else if let Some(reference) = dest_url.strip_prefix("rpe-ref:") {
                    if reference.starts_with('`') {
                        // An intra-doc link we can't resolve: its code.
                        link_stack.push(None);
                    } else {
                        // Not a link at all: the brackets as written.
                        events.push(Event::Text("[".into()));
                        link_stack.push(Some("]"));
                    }
                } else {
                    link_stack.push(None);
                }
            }
            Event::End(TagEnd::Link) => {
                if let Some(Some(close)) = link_stack.pop() {
                    events.push(Event::Html(close.into()));
                }
            }
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            Event::Html(h) | Event::InlineHtml(h) => events.push(Event::Text(h)),
            other => events.push(other),
        }
    }
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events.into_iter());
    out
}

/// A line that defines a link reference (`[name]: target`).
pub(super) fn is_link_def(line: &str) -> bool {
    let t = line.trim_start();
    line.len() - t.len() <= 3
        && t.starts_with('[')
        && t.find("]:").is_some_and(|i| !t[1..i].contains(['[', ']']))
}

/// Splits Markdown into blocks separated by blank lines (not inside code
/// fences), plus its link reference definitions, which every block needs.
pub(super) fn doc_blocks(md: &str) -> (Vec<String>, String) {
    let mut blocks = Vec::new();
    let mut cur = String::new();
    let mut fence: Option<&str> = None;
    for line in md.lines() {
        let t = line.trim_start();
        match fence {
            Some(f) if t.starts_with(f) => fence = None,
            Some(_) => {}
            None if t.starts_with("```") => fence = Some("```"),
            None if t.starts_with("~~~") => fence = Some("~~~"),
            None if t.is_empty() => {
                if !cur.is_empty() {
                    blocks.push(std::mem::take(&mut cur));
                }
                continue;
            }
            None => {}
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }
    let defs: String = md
        .lines()
        .filter(|l| is_link_def(l))
        .map(|l| format!("{l}\n"))
        .collect();
    (blocks, defs)
}

/// The first paragraph of some docs.
pub fn first_paragraph(md: &str) -> &str {
    let md = md.trim();
    let mut end = md.len();
    let mut offset = 0;
    for line in md.split_inclusive('\n') {
        if line.trim().is_empty() {
            end = offset;
            break;
        }
        offset += line.len();
    }
    &md[..end]
}

/// What `cargo test` does with a code block in a doc comment, from its
/// fence's info string, as rustdoc reads it (`LangString::parse`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DocTest {
    /// Compiled and run.
    Run,
    /// `no_run`: compiled, not run.
    NoRun,
    /// `should_panic`: run, and must panic.
    ShouldPanic,
    /// `compile_fail`: must fail to compile.
    CompileFail,
    /// `ignore` (or `ignore-<target>`, on those targets): not tested.
    Ignore,
    /// Another language (`text`, `toml`, …): not Rust, not tested.
    NotRust,
}

pub(super) fn doc_test(info: &str) -> DocTest {
    let (mut seen_rust, mut seen_other, mut custom) = (false, false, false);
    let (mut no_run, mut should_panic, mut compile_fail, mut ignore) = (false, false, false, false);
    for token in info.split([' ', ',', '\t']) {
        // `{.class}` and `{key=value}` attributes don't say the language.
        let token = token.trim_matches(['{', '}']);
        if token.is_empty() || token.starts_with('.') || token.contains('=') {
            continue;
        }
        match token {
            "rust" => seen_rust = true,
            "custom" => custom = true,
            "should_panic" | "no_run" | "ignore" => {
                match token {
                    "should_panic" => should_panic = true,
                    "no_run" => no_run = true,
                    _ => ignore = true,
                }
                seen_rust = !seen_other;
            }
            _ if token.starts_with("ignore-") => {
                ignore = true;
                seen_rust = !seen_other;
            }
            "compile_fail" | "test_harness" | "standalone_crate" => {
                compile_fail |= token == "compile_fail";
                seen_rust |= !seen_other;
            }
            _ if token.starts_with("edition") => {}
            _ => seen_other = true,
        }
    }
    if custom || (seen_other && !seen_rust) {
        DocTest::NotRust
    } else if ignore {
        DocTest::Ignore
    } else if compile_fail {
        DocTest::CompileFail
    } else if no_run {
        DocTest::NoRun
    } else if should_panic {
        DocTest::ShouldPanic
    } else {
        DocTest::Run
    }
}

/// A code block of a doc comment, with a label that says whether
/// `cargo test` runs it. Rust lines that rustdoc hides (`# line`) are
/// shown, faded, since they are part of the test. `runs`: whether the
/// crate's doctests run at all.
fn doc_code_html(d: &Data, text: &str, test: DocTest, runs: bool) -> String {
    let (class, label, title) = match test {
        DocTest::NotRust => ("dt-no", "not tested", "Not Rust code, so not a doctest"),
        _ if !runs => (
            "dt-no",
            "not tested",
            "Not a library crate: cargo test runs the doctests of libraries only",
        ),
        DocTest::Run => ("dt-run", "doctest", "cargo test compiles and runs it"),
        DocTest::ShouldPanic => (
            "dt-run",
            "doctest · should panic",
            "cargo test runs it, and it passes if it panics",
        ),
        DocTest::NoRun => (
            "dt-part",
            "compiled, not run",
            "no_run: cargo test only checks that it compiles",
        ),
        DocTest::CompileFail => (
            "dt-part",
            "compile fail",
            "compile_fail: cargo test checks that it fails to compile",
        ),
        DocTest::Ignore => ("dt-no", "ignored", "ignore: cargo test skips it"),
    };
    let code = if test == DocTest::NotRust {
        esc(text.trim_end())
    } else {
        // rustdoc hides `# text` and `#` lines, and shows `##` as `#`.
        let mut hidden = Vec::new();
        let lines: Vec<String> = text
            .trim_end()
            .lines()
            .map(|l| {
                let t = l.trim();
                if t.starts_with("##") {
                    hidden.push(false);
                    l.replacen("##", "#", 1)
                } else if let Some(rest) = t.strip_prefix("# ") {
                    hidden.push(true);
                    rest.to_string()
                } else {
                    hidden.push(t == "#");
                    if t == "#" {
                        String::new()
                    } else {
                        l.to_string()
                    }
                }
            })
            .collect();
        let html = code_html(d, &lines.join("\n"), Links::None);
        html_lines(&html)
            .into_iter()
            .zip(hidden)
            .map(|(line, hidden)| {
                if hidden {
                    format!(
                        r#"<span class="dhid" title="Hidden in the rendered docs, but part of the test">{line}</span>"#
                    )
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        r#"<div class="dcode"><span class="dtest {class}" title="{title}">{label}</span><pre>{code}</pre></div>"#
    )
}

/// Splits highlighted code into its lines, closing the spans that are open
/// at the end of a line and opening them again on the next.
fn html_lines(html: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    let mut cur = String::new();
    let mut rest = html;
    while !rest.is_empty() {
        if rest.starts_with("</") {
            let end = rest.find('>').map_or(rest.len(), |i| i + 1);
            open.pop();
            cur.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if rest.starts_with('<') {
            let end = rest.find('>').map_or(rest.len(), |i| i + 1);
            open.push(&rest[..end]);
            cur.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if let Some(r) = rest.strip_prefix('\n') {
            cur.push_str(&"</span>".repeat(open.len()));
            lines.push(std::mem::take(&mut cur));
            cur.extend(open.iter().copied());
            rest = r;
        } else {
            let end = rest.find(['<', '\n']).unwrap_or(rest.len());
            cur.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    lines.push(cur);
    lines
}

/// Docs with more lines than this (or longer than [`LONG_DOCS_CHARS`])
/// are shown folded where space is short: their start, fading out, and a
/// toggle that shows the rest.
const LONG_DOCS_LINES: usize = 15;
const LONG_DOCS_CHARS: usize = 1000;

pub fn is_long_docs(md: &str) -> bool {
    md.lines().count() > LONG_DOCS_LINES || md.chars().count() > LONG_DOCS_CHARS
}

/// The level of a Markdown heading line (`# Safety`), if it is one.
fn heading_level(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let level = t.bytes().take_while(|&b| b == b'#').count();
    let rest = &t[level..];
    ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with([' ', '\t'])))
        .then(|| (level, rest.trim().trim_end_matches('#').trim()))
}

/// Splits docs into their `# Safety` sections (`true`) and the parts
/// around them (`false`), in order. A section ends at the next heading of
/// its level or above. Each part keeps the docs' link reference
/// definitions; parts with nothing else are left out.
pub fn doc_sections(md: &str) -> Vec<(bool, String)> {
    let mut parts: Vec<(bool, String)> = vec![(false, String::new())];
    // The level of the open safety section.
    let mut safety: Option<usize> = None;
    let mut fence: Option<&str> = None;
    for line in md.lines() {
        let t = line.trim_start();
        match fence {
            Some(f) if t.starts_with(f) => fence = None,
            Some(_) => {}
            None if t.starts_with("```") => fence = Some("```"),
            None if t.starts_with("~~~") => fence = Some("~~~"),
            None => {
                if let Some((level, title)) = heading_level(line) {
                    let is_safety = title.eq_ignore_ascii_case("safety");
                    if safety.is_some_and(|s| level <= s) && !is_safety {
                        safety = None;
                        parts.push((false, String::new()));
                    } else if safety.is_none() && is_safety {
                        safety = Some(level);
                        parts.push((true, String::new()));
                    }
                }
            }
        }
        let part = &mut parts.last_mut().expect("starts with a part").1;
        part.push_str(line);
        part.push('\n');
    }
    let defs: String = md
        .lines()
        .filter(|l| is_link_def(l))
        .map(|l| format!("{l}\n"))
        .collect();
    parts
        .into_iter()
        .filter(|(_, p)| p.lines().any(|l| !l.trim().is_empty() && !is_link_def(l)))
        .map(|(s, p)| {
            if defs.is_empty() {
                (s, p)
            } else {
                (s, format!("{p}\n{defs}"))
            }
        })
        .collect()
}
