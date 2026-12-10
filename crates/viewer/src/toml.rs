//! TOML syntax highlighting: for line diffs of TOML files such as
//! `Cargo.toml`, and for the values of the parsed `Cargo.toml` view.
//!
//! Lines are highlighted one by one, as they come in a diff. The only state
//! carried from one line to the next is whether a multi-line string
//! (`"""` or `'''`) is open.

use crate::code::esc;

/// What the lines before this one leave open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// Inside a multi-line string that this delimiter closes.
    string: Option<&'static str>,
}

/// Highlights one line of TOML and updates `state` for the next line.
pub fn line_html(state: &mut State, line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    if let Some(close) = state.string {
        match find(&chars, 0, close) {
            Some(end) => {
                out.push_str(&span("str", &chars[..end + 3]));
                i = end + 3;
                state.string = None;
            }
            None => return span("str", &chars),
        }
    }
    let start = i + chars[i..].iter().take_while(|c| c.is_whitespace()).count();
    out.push_str(&esc(&chars[i..start].iter().collect::<String>()));
    i = start;
    if i == 0 || chars[..i].iter().all(|c| c.is_whitespace()) {
        if chars.get(i) == Some(&'[') {
            // A table header, `[a.b]` or `[[bin]]`.
            let end = header_end(&chars, i);
            out.push_str(&span("kw", &chars[i..end]));
            i = end;
        } else if let Some(end) = key_end(&chars, i) {
            let key: String = chars[i..end].iter().collect();
            let trimmed = key.trim_end();
            out.push_str(&format!(r#"<span class="yk">{}</span>"#, esc(trimmed)));
            out.push_str(&esc(&key[trimmed.len()..]));
            out.push('=');
            i = end + 1;
        }
    }
    values_at(&chars, i, &mut out, state);
    out
}

/// Highlights a value on its own, as the parsed view writes it: a string,
/// number, boolean, date, array or inline table.
pub fn value_html(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    values_at(&chars, 0, &mut out, &mut State::default());
    out
}

/// Highlights `chars[i..]`: values, with the keys of inline tables, and a
/// comment at the end.
fn values_at(chars: &[char], mut i: usize, out: &mut String, state: &mut State) {
    while i < chars.len() {
        let c = chars[i];
        let rest = &chars[i..];
        if c == '#' {
            out.push_str(&span("cm", rest));
            return;
        }
        if let Some(delim) = ["\"\"\"", "'''"].into_iter().find(|d| starts_with(rest, d)) {
            match find(chars, i + 3, delim) {
                Some(end) => {
                    out.push_str(&span("str", &chars[i..end + 3]));
                    i = end + 3;
                }
                None => {
                    out.push_str(&span("str", rest));
                    state.string = Some(delim);
                    return;
                }
            }
            continue;
        }
        if c == '"' || c == '\'' {
            let end = string_end(chars, i);
            out.push_str(&span("str", &chars[i..end]));
            i = end;
            continue;
        }
        let number_start = c.is_ascii_digit()
            || ((c == '+' || c == '-') && chars.get(i + 1).is_some_and(char::is_ascii_digit));
        if number_start {
            let end = token_end(chars, i + 1);
            out.push_str(&span("num", &chars[i..end]));
            i = end;
            continue;
        }
        if is_bare(c) {
            let end = i + rest.iter().take_while(|&&c| is_bare(c)).count();
            let word: String = chars[i..end].iter().collect();
            let next = chars[end..].iter().find(|c| !c.is_whitespace());
            let class = if matches!(next, Some('=' | '.')) {
                "yk"
            } else if matches!(word.as_str(), "true" | "false") {
                "kw"
            } else if matches!(word.as_str(), "inf" | "nan") {
                "num"
            } else {
                ""
            };
            out.push_str(&if class.is_empty() {
                esc(&word)
            } else {
                span(class, &chars[i..end])
            });
            i = end;
            continue;
        }
        out.push_str(&esc(&c.to_string()));
        i += 1;
    }
}

fn span(class: &str, chars: &[char]) -> String {
    format!(
        r#"<span class="{class}">{}</span>"#,
        esc(&chars.iter().collect::<String>())
    )
}

fn is_bare(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn starts_with(chars: &[char], s: &str) -> bool {
    s.chars().enumerate().all(|(k, c)| chars.get(k) == Some(&c))
}

/// Where `delim` next starts, from `from` on.
fn find(chars: &[char], from: usize, delim: &str) -> Option<usize> {
    (from..chars.len()).find(|&k| starts_with(&chars[k..], delim))
}

/// The end of the one-line string that starts at `start`: after its
/// closing quote, or the end of the line. Basic strings (`"…"`) have
/// escapes; literal strings (`'…'`) don't.
fn string_end(chars: &[char], start: usize) -> usize {
    let quote = chars[start];
    let mut k = start + 1;
    while k < chars.len() {
        match chars[k] {
            '\\' if quote == '"' => k += 2,
            c if c == quote => return k + 1,
            _ => k += 1,
        }
    }
    chars.len()
}

/// The end of a number or date: up to a separator, space or comment.
fn token_end(chars: &[char], from: usize) -> usize {
    from + chars[from..]
        .iter()
        .take_while(|&&c| !matches!(c, ',' | ']' | '}' | '#') && !c.is_whitespace())
        .count()
}

/// The end of a table header that starts at `start`: after its closing
/// bracket(s), with quoted keys skipped.
fn header_end(chars: &[char], start: usize) -> usize {
    let mut k = start;
    while k < chars.len() {
        match chars[k] {
            '"' | '\'' => k = string_end(chars, k),
            ']' => {
                k += 1;
                if chars.get(k) == Some(&']') {
                    k += 1;
                }
                return k;
            }
            _ => k += 1,
        }
    }
    chars.len()
}

/// Where the `=` after a key at `start` is, if the line starts with a key
/// (bare, quoted or dotted).
fn key_end(chars: &[char], start: usize) -> Option<usize> {
    let mut k = start;
    while k < chars.len() {
        match chars[k] {
            '=' if k > start => return Some(k),
            '"' | '\'' => k = string_end(chars, k),
            c if is_bare(c) || c == '.' || c == ' ' || c == '\t' => k += 1,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_values_headers_and_comments() {
        let mut st = State::default();
        assert_eq!(
            line_html(&mut st, "[workspace.dependencies]"),
            r#"<span class="kw">[workspace.dependencies]</span>"#
        );
        assert_eq!(
            line_html(
                &mut st,
                r#"core = { path = "core", version = "1.2" } # pinned"#
            ),
            r#"<span class="yk">core</span> = { <span class="yk">path</span> = <span class="str">&quot;core&quot;</span>, <span class="yk">version</span> = <span class="str">&quot;1.2&quot;</span> } <span class="cm"># pinned</span>"#
        );
        assert_eq!(
            line_html(&mut st, "  \"a/b\", # after"),
            r#"  <span class="str">&quot;a/b&quot;</span>, <span class="cm"># after</span>"#
        );
        assert_eq!(
            line_html(&mut st, "opt-level = 3"),
            r#"<span class="yk">opt-level</span> = <span class="num">3</span>"#
        );
        assert_eq!(
            line_html(&mut st, "lto = true"),
            r#"<span class="yk">lto</span> = <span class="kw">true</span>"#
        );
        assert_eq!(
            line_html(&mut st, "[[bin]]"),
            r#"<span class="kw">[[bin]]</span>"#
        );
        assert_eq!(st, State::default());
    }

    #[test]
    fn multi_line_strings_span_lines() {
        let mut st = State::default();
        assert_eq!(
            line_html(&mut st, r#"description = """"#),
            r#"<span class="yk">description</span> = <span class="str">&quot;&quot;&quot;</span>"#
        );
        // A `=` inside the string is no key.
        assert_eq!(
            line_html(&mut st, "a = b"),
            r#"<span class="str">a = b</span>"#
        );
        assert_eq!(
            line_html(&mut st, r#"end""" # done"#),
            r#"<span class="str">end&quot;&quot;&quot;</span> <span class="cm"># done</span>"#
        );
        assert_eq!(st, State::default());
    }

    #[test]
    fn values_as_the_parsed_view_writes_them() {
        assert_eq!(
            value_html(r#"["a", 'b\']"#),
            r#"[<span class="str">&quot;a&quot;</span>, <span class="str">'b\'</span>]"#
        );
        assert_eq!(
            value_html("{ default-features = false, x.y = -1 }"),
            r#"{ <span class="yk">default-features</span> = <span class="kw">false</span>, <span class="yk">x</span>.<span class="yk">y</span> = <span class="num">-1</span> }"#
        );
    }
}
