//! The review a page sends: which pull request, and the review in the form
//! GitHub's API for creating one takes.

use crate::Refusal;
use serde::{Deserialize, Serialize};

/// The longest review this accepts, in bytes of its JSON. GitHub takes at
/// most 65,536 characters per text, and a review has a text per comment.
pub const MAX_LEN: usize = 2_000_000;

/// A review, as the page sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    /// `owner/repo`
    pub repo: String,
    pub number: u64,
    pub review: Review,
}

/// The body of `POST /repos/{owner}/{repo}/pulls/{number}/reviews`, with
/// only the fields the page writes. Anything else the page sent is dropped,
/// not passed on to GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default)]
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_side: Option<String>,
    pub line: u64,
    pub side: String,
    pub body: String,
}

#[derive(Deserialize)]
struct Sent {
    v: u32,
    repo: String,
    number: u64,
    review: Review,
}

/// The review events GitHub takes, and how the confirmation page names them.
pub const EVENTS: [(&str, &str); 3] = [
    ("APPROVE", "Approve"),
    ("REQUEST_CHANGES", "Request changes"),
    ("COMMENT", "Comment"),
];

/// Parses and checks the review a page sent.
pub fn parse(raw: &str) -> Result<Draft, Refusal> {
    let bad = |why: &str| {
        Refusal::new(
            400,
            "Not a review",
            &format!("The page sent a review this server can't read: {why}."),
        )
    };
    if raw.is_empty() {
        return Err(bad("it's empty"));
    }
    if raw.len() > MAX_LEN {
        return Err(bad("it's too long"));
    }
    let sent: Sent = serde_json::from_str(raw).map_err(|_| bad("it isn't a review's JSON"))?;
    if sent.v != 1 {
        return Err(bad("unknown version"));
    }
    if !valid_repo(&sent.repo) {
        return Err(bad("the repository"));
    }
    if sent.number == 0 {
        return Err(bad("the pull request number"));
    }
    check(&sent.review).map_err(bad)?;
    Ok(Draft {
        repo: sent.repo,
        number: sent.number,
        review: sent.review,
    })
}

/// `owner/repo`, with the characters GitHub allows, so that it can't
/// change the path of an API request.
fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let ok = |s: &str, extra: &[char]| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || extra.contains(&c))
    };
    ok(owner, &[]) && ok(name, &['.', '_']) && name != "." && name != ".."
}

fn check(r: &Review) -> Result<(), &'static str> {
    if !EVENTS.iter().any(|(e, _)| *e == r.event) {
        return Err("the verdict");
    }
    let has_body = r.body.as_ref().is_some_and(|b| !b.is_empty());
    if r.event != "APPROVE" && !has_body {
        return Err("a review that doesn't approve needs a text");
    }
    if let Some(c) = &r.commit_id {
        let hex = c
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
        if !hex || !(c.len() == 40 || c.len() == 64) {
            return Err("the commit");
        }
    }
    if !r.comments.is_empty() && r.commit_id.is_none() {
        return Err("inline comments need the commit");
    }
    let side = |s: &str| s == "LEFT" || s == "RIGHT";
    for c in &r.comments {
        if c.path.is_empty() || c.body.is_empty() {
            return Err("a comment");
        }
        if c.line == 0 || !side(&c.side) {
            return Err("a comment's line");
        }
        if c.start_line == Some(0)
            || c.start_side.as_deref().is_some_and(|s| !side(s))
            || (c.start_side.is_some() && c.start_line.is_none())
        {
            return Err("a comment's first line");
        }
    }
    Ok(())
}

/// The start of the review marks that the page puts at the end of the
/// review's text (see the viewer's `carry::for_review`).
const MARKS: &str = "<details><summary>Review marks (Rust Semantic Review)</summary>";

/// The longest text GitHub takes for a review, less some room to spare.
const TEXT_LIMIT: usize = 65_000;

/// The review with every inline comment in its text instead, each after a
/// link to its lines, for when GitHub refuses a comment's line: GitHub takes
/// a review whole or not at all. Built here from the confirmed review, never
/// taken from the page, so that it can't post anything else: the same
/// verdict, the same texts. `None` without inline comments. The review
/// marks stay at the end of the text, unless the text would get too long
/// for GitHub with them.
pub fn fallback(repo: &str, r: &Review) -> Option<Review> {
    if r.comments.is_empty() {
        return None;
    }
    let body = r.body.as_deref().unwrap_or_default();
    let (text, marks) = match body.rfind(MARKS) {
        Some(i) => (body[..i].trim_end(), &body[i..]),
        None => (body, ""),
    };
    let mut parts: Vec<String> = Vec::new();
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    for c in &r.comments {
        parts.push(format!(
            "{}:\n\n{}",
            place(repo, r.commit_id.as_deref(), c),
            c.body
        ));
    }
    let mut text = parts.join("\n\n");
    if !marks.is_empty() && text.chars().count() + marks.chars().count() + 2 <= TEXT_LIMIT {
        text = format!("{text}\n\n{marks}");
    }
    Some(Review {
        event: r.event.clone(),
        commit_id: None,
        body: Some(text),
        comments: Vec::new(),
    })
}

/// Where a comment was, for the review's text: a link to its lines in the
/// reviewed commit, or for the base's lines (whose commit the page doesn't
/// send) just the path and lines.
fn place(repo: &str, commit: Option<&str>, c: &Comment) -> String {
    let lines = match c.start_line {
        Some(s) if s != c.line => format!("lines {s}–{}", c.line),
        _ => format!("line {}", c.line),
    };
    let label = format!("`{}` {lines}", c.path.replace('`', "'"));
    let right = c.side == "RIGHT" && c.start_side.as_deref().is_none_or(|s| s == "RIGHT");
    match commit {
        Some(commit) if right => {
            let mut url = url::Url::parse("https://github.com/").expect("a URL");
            if let Ok(mut path) = url.path_segments_mut() {
                path.extend(repo.split('/'));
                path.push("blob");
                path.push(commit);
                path.extend(c.path.split('/'));
            }
            let anchor = match c.start_line {
                Some(s) if s != c.line => format!("L{s}-L{}", c.line),
                _ => format!("L{}", c.line),
            };
            url.set_fragment(Some(&anchor));
            format!("[{label}]({url})")
        }
        _ => format!("{label} (base)"),
    }
}

/// GitHub refuses an approval of one's own pull request: a comment review
/// that says it is one instead, as the page's command posts.
pub fn approval_as_comment(r: &Review) -> Review {
    Review {
        event: "COMMENT".into(),
        body: Some(match r.body.as_deref() {
            Some(b) if !b.is_empty() => format!("Approved.\n\n{b}"),
            _ => "Approved.".into(),
        }),
        ..r.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn sent(patch: Value) -> String {
        let mut d = json!({
            "v": 1,
            "repo": "octo/widgets",
            "number": 7,
            "review": {"event": "COMMENT", "body": "x", "commit_id": COMMIT, "comments": [
                {"path": "a.rs", "line": 3, "side": "RIGHT", "body": "c"}
            ]},
        });
        for (k, v) in patch.as_object().unwrap() {
            d[k] = v.clone();
        }
        d.to_string()
    }

    #[test]
    fn accepts_what_the_page_writes() {
        let d = parse(&sent(json!({}))).unwrap();
        assert_eq!(d.repo, "octo/widgets");
        assert_eq!(d.review.comments[0].line, 3);
        assert!(parse(&sent(json!({"repo": "a-b/c.d_e"}))).is_ok());
    }

    #[test]
    fn refuses_repositories_that_change_the_path() {
        for repo in [
            "../x", "a/..", "a/b/c", "a", "a/b?x", "a/b#", "a%2fb/c", "/b", "a/", "a b/c",
        ] {
            assert!(parse(&sent(json!({"repo": repo}))).is_err(), "{repo}");
        }
    }

    #[test]
    fn refuses_bad_reviews() {
        let bad = |review: Value| parse(&sent(json!({ "review": review }))).is_err();
        assert!(bad(json!({"event": "DISMISS", "body": "x"})));
        assert!(bad(json!({"event": "COMMENT"})));
        assert!(bad(json!({"event": "COMMENT", "body": ""})));
        assert!(bad(
            json!({"event": "COMMENT", "body": "x", "comments": [{"path": "a", "line": 1, "side": "RIGHT", "body": "c"}]})
        ));
        assert!(bad(
            json!({"event": "COMMENT", "body": "x", "commit_id": "abc"})
        ));
        assert!(bad(
            json!({"event": "COMMENT", "body": "x", "commit_id": COMMIT.to_uppercase()})
        ));
        let comment = |c: Value| {
            bad(json!({"event": "COMMENT", "body": "x", "commit_id": COMMIT, "comments": [c]}))
        };
        assert!(comment(
            json!({"path": "a", "line": 0, "side": "RIGHT", "body": "c"})
        ));
        assert!(comment(
            json!({"path": "a", "line": 1, "side": "UP", "body": "c"})
        ));
        assert!(comment(
            json!({"path": "a", "line": 1, "side": "RIGHT", "body": ""})
        ));
        assert!(comment(
            json!({"path": "a", "line": 1, "side": "RIGHT", "start_side": "LEFT", "body": "c"})
        ));
        assert!(parse(&sent(json!({"v": 2}))).is_err());
        assert!(parse(&sent(json!({"number": 0}))).is_err());
        assert!(parse(&sent(json!({"number": "7"}))).is_err());
        assert!(parse("").is_err());
        assert!(parse(&"x".repeat(MAX_LEN + 1)).is_err());
    }

    #[test]
    fn drops_unknown_fields() {
        let d = parse(&sent(json!({"review": {"event": "APPROVE", "extra": 1}}))).unwrap();
        assert_eq!(
            serde_json::to_value(&d.review).unwrap(),
            json!({"event": "APPROVE", "comments": []})
        );
    }

    #[test]
    fn fallback_has_the_same_verdict_and_texts() {
        let c = |path: &str, start_line, line, side: &str, body: &str| Comment {
            path: path.into(),
            start_line,
            start_side: None,
            line,
            side: side.into(),
            body: body.into(),
        };
        let marks = format!("{MARKS}\n\nmarks\n\n</details>");
        let r = Review {
            event: "REQUEST_CHANGES".into(),
            commit_id: Some(COMMIT.into()),
            body: Some(format!("Summary\n\n{marks}")),
            comments: vec![
                c("src/a b.rs", Some(10), 12, "RIGHT", "On `f`:\n\nWhy?"),
                c("old.rs", None, 3, "LEFT", "Gone?"),
            ],
        };
        let f = fallback("octo/widgets", &r).unwrap();
        assert_eq!(f.event, "REQUEST_CHANGES");
        assert_eq!(f.commit_id, None);
        assert!(f.comments.is_empty());
        assert_eq!(
            f.body.unwrap(),
            format!(
                "Summary\n\n[`src/a b.rs` lines 10–12](https://github.com/octo/widgets/blob/{COMMIT}/src/a%20b.rs#L10-L12):\n\nOn `f`:\n\nWhy?\n\n`old.rs` line 3 (base):\n\nGone?\n\n{marks}"
            )
        );
        let no_comments = Review {
            comments: vec![],
            ..r.clone()
        };
        assert_eq!(fallback("octo/widgets", &no_comments), None);
        // Marks that would make the text too long are left out.
        let long = Review {
            body: Some(format!("{}\n\n{marks}", "x".repeat(TEXT_LIMIT))),
            ..r
        };
        assert!(
            !fallback("o/r", &long)
                .unwrap()
                .body
                .unwrap()
                .contains(MARKS)
        );
    }

    #[test]
    fn own_approval() {
        let r = |body: Option<&str>| Review {
            event: "APPROVE".into(),
            commit_id: None,
            body: body.map(Into::into),
            comments: vec![],
        };
        assert_eq!(
            approval_as_comment(&r(Some("Nice"))).body.as_deref(),
            Some("Approved.\n\nNice")
        );
        let c = approval_as_comment(&r(None));
        assert_eq!(c.event, "COMMENT");
        assert_eq!(c.body.as_deref(), Some("Approved."));
    }
}
