//! The pages this server shows.

use crate::Response;
use crate::draft::{Comment, EVENTS, Review};

/// Text for HTML, also inside attribute values.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = "
:root { color-scheme: light dark; --fg: #1f2328; --bg: #ffffff; --dim: #59636e; --line: #d1d9e0; --box: #f6f8fa; --accent: #1f6f3f; --note: #fff8c5; }
@media (prefers-color-scheme: dark) { :root { --fg: #e6edf3; --bg: #0d1117; --dim: #9198a1; --line: #3d444d; --box: #151b23; --accent: #238636; --note: #3b2e00; } }
* { box-sizing: border-box; }
body { margin: 0; padding: 16px; background: var(--bg); color: var(--fg); font: 16px/1.5 system-ui, sans-serif; }
main { max-width: 760px; margin: 0 auto; }
h1 { font-size: 1.4em; margin: 0.4em 0; }
h2 { font-size: 1.05em; margin: 1.2em 0 0.4em; }
a { color: inherit; }
.dim { color: var(--dim); }
.pr { font-weight: 600; overflow-wrap: anywhere; }
.note { background: var(--note); padding: 8px 12px; border-radius: 6px; }
.text { white-space: pre-wrap; overflow-wrap: anywhere; background: var(--box); border: 1px solid var(--line); border-radius: 6px; padding: 8px 12px; }
ol.comments { padding-left: 1.4em; }
ol.comments li { margin-bottom: 12px; }
.at { margin-bottom: 4px; overflow-wrap: anywhere; }
code { font-size: 0.9em; }
button { font: inherit; padding: 10px 18px; border-radius: 6px; border: 1px solid var(--accent); background: var(--accent); color: #fff; font-weight: 600; cursor: pointer; }
.actions { margin: 20px 0 8px; }
details { margin-top: 16px; }
";

/// A page with a strict Content Security Policy: no framing (so that the
/// "Post review" button can't be clickjacked), forms only to this origin,
/// no resources from anywhere, and scripts only with the response's
/// `nonce`. Never cached, and no referrer, so that the `code` in the
/// callback's address goes nowhere else.
pub fn page(status: u16, title: &str, body: &str, nonce: Option<&str>) -> Response {
    let script = nonce.map_or(String::new(), |n| format!("; script-src 'nonce-{n}'"));
    Response {
        status,
        headers: vec![
            ("Content-Type".into(), "text/html; charset=utf-8".into()),
            (
                "Content-Security-Policy".into(),
                format!(
                    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'{script}"
                ),
            ),
            ("X-Frame-Options".into(), "DENY".into()),
            ("Referrer-Policy".into(), "no-referrer".into()),
            ("Cache-Control".into(), "no-store".into()),
            ("X-Content-Type-Options".into(), "nosniff".into()),
        ],
        body: format!(
            r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{t}</title><style>{STYLE}</style></head>
<body><main><h1>{t}</h1>
{body}
</main></body></html>"#,
            t = esc(title)
        ),
    }
}

/// The pull request, as a link.
pub fn pr_heading(repo: &str, number: u64, title: Option<&str>) -> String {
    format!(
        r#"<p class="pr"><a href="https://github.com/{r}/pull/{number}" target="_blank" rel="noopener">{r}#{number}</a>{t}</p>"#,
        r = esc(repo),
        t = title.map_or(String::new(), |t| format!(" {}", esc(t)))
    )
}

/// Everything a review posts, as plain text (GitHub renders it as
/// Markdown).
pub fn review(r: &Review) -> String {
    let event = EVENTS
        .iter()
        .find(|(e, _)| *e == r.event)
        .map_or("", |(_, name)| name);
    let body = match r.body.as_deref() {
        Some(b) if !b.is_empty() => {
            format!(r#"<h2>Review text</h2><div class="text">{}</div>"#, esc(b))
        }
        _ => String::new(),
    };
    let comments = if r.comments.is_empty() {
        String::new()
    } else {
        let n = r.comments.len();
        let items: String = r
            .comments
            .iter()
            .map(|c| {
                format!(
                    r#"<li><div class="at"><code>{}</code> {}</div><div class="text">{}</div></li>"#,
                    esc(&c.path),
                    esc(&lines(c)),
                    esc(&c.body)
                )
            })
            .collect();
        format!(
            r#"<h2>{n} inline comment{}</h2><ol class="comments">{items}</ol>"#,
            if n == 1 { "" } else { "s" }
        )
    };
    format!("<p>Verdict: <b>{}</b></p>{body}{comments}", esc(event))
}

/// "line 10", "lines 10–14", with "(base)" for the base's lines.
fn lines(c: &Comment) -> String {
    let side = |s: &str| if s == "LEFT" { " (base)" } else { "" };
    match c.start_line {
        None => format!("line {}{}", c.line, side(&c.side)),
        Some(start) => {
            let start_side = c.start_side.as_deref().unwrap_or(&c.side);
            if start_side == c.side {
                format!("lines {start}–{}{}", c.line, side(&c.side))
            } else {
                format!(
                    "line {start}{} to line {}{}",
                    side(start_side),
                    c.line,
                    side(&c.side)
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        assert_eq!(
            esc(r#"<a href="x">'&"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;"
        );
    }

    #[test]
    fn names_lines() {
        let c = |start_line, start_side: Option<&str>, side: &str| Comment {
            path: "a".into(),
            start_line,
            start_side: start_side.map(Into::into),
            line: 12,
            side: side.into(),
            body: "b".into(),
        };
        assert_eq!(lines(&c(None, None, "RIGHT")), "line 12");
        assert_eq!(lines(&c(None, None, "LEFT")), "line 12 (base)");
        assert_eq!(lines(&c(Some(10), None, "RIGHT")), "lines 10–12");
        assert_eq!(
            lines(&c(Some(10), Some("LEFT"), "RIGHT")),
            "line 10 (base) to line 12"
        );
    }
}
