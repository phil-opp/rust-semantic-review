//! Rust syntax highlighting with cross links, and doc comment rendering.

pub mod brackets;
mod docs_diff;
mod highlight;
mod markdown;
mod pairing;
mod sig_diff;
#[cfg(test)]
mod tests;

pub use docs_diff::{
    Seg, docs_compare_html, docs_diff_segs, has_marks, mark_changed_lines, mark_removed_spans,
    mark_retargeted, mark_spans, markdown_diff_segs, marked_html,
};
pub use highlight::{Links, code_html, field_line, field_tag, quiet_labels, ref_tag, std_docs_url};
pub use markdown::{doc_sections, docs_html, first_paragraph, is_long_docs, markdown_file_html};
pub use pairing::{pair_gaps, pair_lines, paired_rows};
pub use sig_diff::{note_html, sig_diff_html, structured_diff_html};

/// The start of a line in an inline diff: its old and new line numbers
/// (GitHub style) and its `+`/`-` sign. The numbers are CSS-generated
/// text, so copying code leaves them out; the "Line numbers" setting
/// hides them and shows the line's own sign instead.
pub fn gutter(old: Option<usize>, new: Option<usize>, sign: char) -> String {
    let no = |n: Option<usize>| n.map(|n| n.to_string()).unwrap_or_default();
    format!(
        r#"<span class="lno" data-o="{}" data-n="{}"></span><span class="sg" data-t="{}"></span>"#,
        no(old),
        no(new),
        if sign == ' ' {
            String::new()
        } else {
            sign.to_string()
        }
    )
}

/// The `style` attribute that makes the line number columns of a diff as
/// wide as its largest number.
pub fn gutter_style(max: usize) -> String {
    format!(
        r#"style="--lnw: {}ch""#,
        max.max(1).to_string().len().max(2)
    )
}

/// Whether a URL may be used as a link: only `http(s)`.
pub fn web_url(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Whether removed text is a short run of punctuation alone, as a removed
/// `=`, `;`, `+=` or `->`. A strike through such text hides it or turns it
/// into other signs (`=` struck out looks like `≡`, `-` vanishes), so its
/// removed background alone marks it. Longer runs, as `)) };`, keep it.
pub fn short_punct(text: &str) -> bool {
    let text = text.trim();
    (1..=3).contains(&text.chars().count()) && text.chars().all(|c| c.is_ascii_punctuation())
}

/// [`short_punct`] for HTML.
pub fn short_punct_html(html: &str) -> bool {
    plain_text(html).is_some_and(|t| short_punct(&t))
}

/// The text of a line's HTML, without tags and with entities decoded, or
/// `None` if it has an entity that `esc` doesn't write.
pub fn plain_text(html: &str) -> Option<String> {
    let mut text = String::new();
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        let skip = match c {
            '<' => rest.find('>').map_or(rest.len(), |e| e + 1),
            '&' => {
                let e = rest.find(';').map_or(rest.len(), |e| e + 1);
                text.push(match &rest[..e] {
                    "&amp;" => '&',
                    "&lt;" => '<',
                    "&gt;" => '>',
                    "&quot;" => '"',
                    "&#39;" => '\'',
                    _ => return None,
                });
                e
            }
            _ => {
                text.push(c);
                c.len_utf8()
            }
        };
        rest = &rest[skip..];
    }
    Some(text)
}

/// Escapes a file path, which wraps after a `/` rather than inside a name.
pub fn esc_path(s: &str) -> String {
    esc(s).replace('/', "/<wbr>")
}

/// Escapes an item name or path, with line break opportunities (`<wbr>`)
/// where a long name reads best when it wraps on a narrow screen: after
/// `::`, after an `_` between words, and between the words of a CamelCase
/// name. Copying the name still gives it without breaks.
pub fn esc_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    let mut prev = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        if prev.is_some_and(|p: char| p.is_lowercase() || p.is_ascii_digit()) && c.is_uppercase() {
            out.push_str("<wbr>");
        }
        out.push_str(&esc(c.encode_utf8(&mut [0; 4])));
        let word = |x: Option<char>| x.is_some_and(|x| x.is_alphanumeric());
        if (c == ':' && prev == Some(':') && next.is_some_and(|n| n != ':'))
            || (c == '_' && word(prev) && word(next))
        {
            out.push_str("<wbr>");
        }
        prev = Some(c);
    }
    out
}
