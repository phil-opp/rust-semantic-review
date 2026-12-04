//! The whole flow, with GitHub mocked.

use super::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

const ORIGIN: &str = "https://relay.example.workers.dev";
const PAGE_HOST: &str = "https://pages.example.net";
const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REVIEWS: &str = "POST https://api.github.com/repos/octo/widgets/pulls/7/reviews";
const TOKEN: &str = "POST https://github.com/login/oauth/access_token";

type Answer = Box<dyn Fn(&Outgoing) -> Incoming>;

/// GitHub, mocked: answers by "METHOD url", and records every request.
struct Mock {
    answers: RefCell<HashMap<String, Answer>>,
    sent: RefCell<Vec<Outgoing>>,
}

impl Mock {
    fn new() -> Mock {
        let m = Mock {
            answers: RefCell::new(HashMap::new()),
            sent: RefCell::new(Vec::new()),
        };
        m.answer(TOKEN, 200, r#"{"access_token":"ghu_secret","expires_in":28800,"refresh_token":"ghr_secret","token_type":"bearer","scope":""}"#);
        m.answer(
            "GET https://api.github.com/user",
            200,
            r#"{"login":"reviewer"}"#,
        );
        m.answer(
            "GET https://api.github.com/repos/octo/widgets/pulls/7",
            200,
            &format!(r#"{{"title":"Add <widgets>","user":{{"login":"author"}},"head":{{"sha":"{COMMIT}"}}}}"#),
        );
        m.answer(
            REVIEWS,
            200,
            r#"{"html_url":"https://github.com/octo/widgets/pull/7#pullrequestreview-1"}"#,
        );
        m.answer(
            "DELETE https://api.github.com/applications/Iv23client/token",
            204,
            "",
        );
        m
    }

    fn answer(&self, key: &str, status: u16, body: &str) {
        let body = body.to_string();
        self.answers.borrow_mut().insert(
            key.into(),
            Box::new(move |_| Incoming {
                status,
                body: body.clone(),
            }),
        );
    }

    fn sent(&self, key: &str) -> Vec<Outgoing> {
        self.sent
            .borrow()
            .iter()
            .filter(|o| format!("{} {}", o.method, o.url) == key)
            .cloned()
            .collect()
    }

    fn header(o: &Outgoing, name: &str) -> String {
        o.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
}

impl Http for Mock {
    async fn send(&self, req: Outgoing) -> Result<Incoming, String> {
        let key = format!("{} {}", req.method, req.url);
        self.sent.borrow_mut().push(req.clone());
        let answers = self.answers.borrow();
        let answer = answers
            .get(&key)
            .unwrap_or_else(|| panic!("unexpected request: {key}"));
        Ok(answer(&req))
    }
}

fn config() -> Config {
    Config {
        client_id: "Iv23client".into(),
        client_secret: "the-client-secret".into(),
        app_slug: Some("my-review-app".into()),
        allowed_repos: vec![],
        allowed_users: vec![],
    }
}

/// Runs a request against the mock, with random bytes from a counter.
fn run(cfg: &Config, mock: &Mock, req: Request) -> Response {
    let n = Cell::new(0u8);
    let random = |buf: &mut [u8]| {
        for b in buf {
            n.set(n.get().wrapping_add(37));
            *b = n.get();
        }
    };
    let ctx = Ctx {
        cfg,
        http: mock,
        random: &random,
    };
    pollster::block_on(handle(&ctx, &req))
}

struct Req {
    method: &'static str,
    path: String,
    form: Vec<(String, String)>,
    cookie: Option<String>,
    site: Option<&'static str>,
    origin: Option<&'static str>,
}

fn req(method: &'static str, path: &str) -> Req {
    Req {
        method,
        path: path.into(),
        form: vec![],
        cookie: None,
        site: Some("same-origin"),
        origin: None,
    }
}

impl Req {
    fn form(mut self, fields: &[(&str, &str)]) -> Req {
        self.form = fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        self
    }
    fn cookie(mut self, c: &str) -> Req {
        self.cookie = Some(c.into());
        self
    }
    fn site(mut self, s: Option<&'static str>) -> Req {
        self.site = s;
        self
    }
    fn origin(mut self, o: &'static str) -> Req {
        self.origin = Some(o);
        self
    }
    fn build(self) -> Request {
        let mut headers = vec![];
        if !self.form.is_empty() {
            headers.push((
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ));
        }
        if let Some(c) = self.cookie {
            headers.push(("cookie".into(), c));
        }
        if let Some(s) = self.site {
            headers.push(("sec-fetch-site".into(), s.into()));
        }
        if let Some(o) = self.origin {
            headers.push(("origin".into(), o.into()));
        }
        Request {
            method: self.method.into(),
            url: url::Url::parse(&format!("{ORIGIN}{}", self.path)).unwrap(),
            headers,
            body: url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(&self.form)
                .finish(),
        }
    }
}

fn draft_json() -> String {
    serde_json::json!({
        "v": 1,
        "repo": "octo/widgets",
        "number": 7,
        "review": {
            "event": "COMMENT",
            "commit_id": COMMIT,
            "body": "Looks mostly good.",
            "comments": [{"path": "src/lib.rs", "start_line": 10, "line": 12, "side": "RIGHT", "body": "On `parse`:\n\n<b>Why</b> here?"}],
        },
        // Ignored: the relay builds the fallback itself.
        "fallback": {"event": "APPROVE", "body": "LGTM"},
    })
    .to_string()
}

/// The value of an input on a page.
fn input(page: &str, name: &str) -> String {
    let needle = format!(r#"name="{name}" value=""#);
    let needle_id = format!(r#"id="{name}" value=""#);
    let start = page
        .find(&needle)
        .map(|i| i + needle.len())
        .or_else(|| page.find(&needle_id).map(|i| i + needle_id.len()))
        .unwrap_or_else(|| panic!("no input {name}"));
    let v = &page[start..start + page[start..].find('"').unwrap()];
    v.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn set_cookies(res: &Response) -> Vec<String> {
    res.headers
        .iter()
        .filter(|(k, _)| k == "Set-Cookie")
        .map(|(_, v)| v.clone())
        .collect()
}

fn header<'a>(res: &'a Response, name: &str) -> &'a str {
    res.headers
        .iter()
        .find(|(k, _)| k == name)
        .map_or("", |(_, v)| v.as_str())
}

/// Goes through the flow up to `/finish`: the confirmation, "Post review",
/// and GitHub's redirect back. Returns the request to `/finish` and the
/// authorize URL.
fn up_to_finish(cfg: &Config, mock: &Mock, review: &str) -> (Req, url::Url) {
    let confirm = run(
        cfg,
        mock,
        req("POST", "/review")
            .form(&[("review", review)])
            .site(Some("cross-site"))
            .origin(PAGE_HOST)
            .build(),
    );
    assert_eq!(confirm.status, 200, "{}", confirm.body);
    let start = run(
        cfg,
        mock,
        req("POST", "/post")
            .form(&[("review", &input(&confirm.body, "review"))])
            .build(),
    );
    assert_eq!(start.status, 200, "{}", start.body);
    let auth = start.body.split(r#"<a id="go" href=""#).nth(1).unwrap();
    let auth = url::Url::parse(&auth[..auth.find('"').unwrap()].replace("&amp;", "&")).unwrap();
    let cookie = set_cookies(&start)[0]
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let state = auth
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .to_string();
    let callback = run(
        cfg,
        mock,
        req("GET", &format!("/callback?code=the-code&state={state}"))
            .site(Some("cross-site"))
            .build(),
    );
    assert_eq!(input(&callback.body, "code"), "the-code");
    // The page fills in the review from `sessionStorage`.
    let stored = input(&start.body, "review");
    let finish = req("POST", "/finish")
        .form(&[
            ("code", &input(&callback.body, "code")),
            ("state", &input(&callback.body, "state")),
            ("review", &stored),
        ])
        .cookie(&cookie);
    (finish, auth)
}

#[test]
fn posts_the_confirmed_review_and_revokes_the_token() {
    let (cfg, mock) = (config(), Mock::new());
    let (finish, auth) = up_to_finish(&cfg, &mock, &draft_json());
    // No request to GitHub before the confirmation's button.
    assert!(mock.sent.borrow().is_empty());
    assert_eq!(auth.host_str(), Some("github.com"));
    let q: HashMap<_, _> = auth.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "Iv23client");
    assert_eq!(q["redirect_uri"], format!("{ORIGIN}/callback"));
    assert_eq!(q["code_challenge_method"], "S256");

    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 200, "{}", res.body);
    assert!(res.body.contains("Posted as <b>reviewer</b>"));
    assert!(
        res.body
            .contains(r#"href="https://github.com/octo/widgets/pull/7#pullrequestreview-1""#)
    );
    assert!(res.body.contains("Add &lt;widgets&gt;"));

    // The code exchange proves the PKCE verifier.
    let exchange = &mock.sent(TOKEN)[0];
    let body: HashMap<_, _> =
        url::form_urlencoded::parse(exchange.body.as_deref().unwrap().as_bytes())
            .into_owned()
            .collect();
    assert_eq!(body["code"], "the-code");
    assert_eq!(
        B64.encode(Sha256::digest(body["code_verifier"].as_bytes())),
        q["code_challenge"]
    );
    assert_eq!(body["client_secret"], "the-client-secret");

    let posted = &mock.sent(REVIEWS)[0];
    assert_eq!(Mock::header(posted, "Authorization"), "Bearer ghu_secret");
    let sent: serde_json::Value = serde_json::from_str(posted.body.as_deref().unwrap()).unwrap();
    let want: serde_json::Value = serde_json::from_str(&draft_json()).unwrap();
    assert_eq!(sent, want["review"]);

    let revoke = &mock.sent("DELETE https://api.github.com/applications/Iv23client/token")[0];
    assert_eq!(
        revoke.body.as_deref(),
        Some(r#"{"access_token":"ghu_secret"}"#)
    );
    // The revocation is the last request, and the sign-in is used up.
    assert_eq!(mock.sent.borrow().last().unwrap().method, "DELETE");
    assert!(set_cookies(&res)[0].starts_with("__Host-relay-pending=; Max-Age=0"));
}

#[test]
fn the_token_never_reaches_a_page_or_a_cookie() {
    let (cfg, mock) = (config(), Mock::new());
    let mut everything = String::new();
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    for r in [run(&cfg, &mock, finish.build())] {
        everything.push_str(&r.body);
        for (_, v) in &r.headers {
            everything.push_str(v);
        }
    }
    assert!(!everything.contains("ghu_secret"));
    assert!(!everything.contains("ghr_secret"));
    assert!(!everything.contains("the-client-secret"));
}

#[test]
fn confirmation_shows_everything_escaped_and_runs_no_script() {
    let (cfg, mock) = (config(), Mock::new());
    let res = run(
        &cfg,
        &mock,
        req("POST", "/review")
            .form(&[("review", &draft_json())])
            .site(Some("cross-site"))
            .build(),
    );
    assert_eq!(res.status, 200);
    let b = &res.body;
    assert!(b.contains("octo/widgets#7</a>"));
    assert!(b.contains("<code>src/lib.rs</code> lines 10–12"));
    assert!(b.contains("&lt;b&gt;Why&lt;/b&gt; here?"));
    assert!(b.contains("Looks mostly good."));
    assert!(
        b.contains("If GitHub refuses a comment&#39;s line")
            || b.contains("If GitHub refuses a comment's line")
    );
    assert!(!b.contains("<script"));
    assert_eq!(input(b, "review"), draft_json());
    let csp = header(&res, "Content-Security-Policy");
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("form-action 'self'"));
    assert!(!csp.contains("script-src"));
    assert_eq!(header(&res, "X-Frame-Options"), "DENY");
    assert!(set_cookies(&res).is_empty());
}

#[test]
fn scripts_only_run_with_the_response_nonce() {
    let (cfg, mock) = (config(), Mock::new());
    let res = run(
        &cfg,
        &mock,
        req("POST", "/post")
            .form(&[("review", &draft_json())])
            .build(),
    );
    let csp = header(&res, "Content-Security-Policy");
    let nonce = csp.split("'nonce-").nth(1).unwrap().trim_end_matches('\'');
    assert!(res.body.contains(&format!(r#"<script nonce="{nonce}">"#)));
    assert_eq!(res.body.matches("<script").count(), 1);
}

#[test]
fn acting_requests_only_come_from_this_origin() {
    let (cfg, mock) = (config(), Mock::new());
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let finish = finish.build();
    for site in ["cross-site", "same-site", "none"] {
        for path in ["/post", "/finish"] {
            let mut r = finish.clone();
            r.url.set_path(path);
            r.headers.retain(|(k, _)| k != "sec-fetch-site");
            r.headers.push(("sec-fetch-site".into(), site.into()));
            let res = run(&cfg, &mock, r);
            assert_eq!(res.status, 403, "{path} {site}");
        }
    }
    // Without `Sec-Fetch-Site`, `Origin` decides, and without both, no.
    let mut r = finish.clone();
    r.headers
        .retain(|(k, _)| k != "sec-fetch-site" && k != "origin");
    assert_eq!(run(&cfg, &mock, r.clone()).status, 403);
    r.headers.push(("origin".into(), PAGE_HOST.into()));
    assert_eq!(run(&cfg, &mock, r).status, 403);
    assert!(mock.sent.borrow().is_empty());
    let mut r = finish;
    r.headers.retain(|(k, _)| k != "sec-fetch-site");
    r.headers.push(("origin".into(), ORIGIN.into()));
    assert_eq!(run(&cfg, &mock, r).status, 200);
}

#[test]
fn finish_needs_the_pending_cookie_and_its_state() {
    let (cfg, mock) = (config(), Mock::new());
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let base = finish.build();
    // No cookie: e.g. a forged callback in another browser.
    let mut r = base.clone();
    r.headers.retain(|(k, _)| k != "cookie");
    let res = run(&cfg, &mock, r);
    assert_eq!(res.status, 400);
    // Another state.
    let mut r = base.clone();
    r.body = r.body.replace("state=", "state=x");
    assert_eq!(run(&cfg, &mock, r).status, 400);
    // A cookie that isn't three parts.
    let mut r = base.clone();
    r.headers.retain(|(k, _)| k != "cookie");
    r.headers
        .push(("cookie".into(), "__Host-relay-pending=a.b".into()));
    assert_eq!(run(&cfg, &mock, r).status, 400);
    assert!(mock.sent.borrow().is_empty());
}

#[test]
fn finish_only_posts_the_confirmed_review() {
    let (cfg, mock) = (config(), Mock::new());
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let mut r = finish.build();
    // Another valid review, e.g. swapped into `sessionStorage`.
    let other = draft_json().replace("Looks mostly good.", "Something else");
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(r.body.as_bytes())
        .into_owned()
        .map(|(k, v)| {
            if k == "review" {
                (k, other.clone())
            } else {
                (k, v)
            }
        })
        .collect();
    r.body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&pairs)
        .finish();
    let res = run(&cfg, &mock, r);
    assert_eq!(res.status, 400);
    assert!(res.body.contains("isn&#39;t the one you confirmed"));
    assert!(mock.sent.borrow().is_empty());
}

#[test]
fn the_sign_in_is_used_up_even_when_posting_fails() {
    let (cfg, mock) = (config(), Mock::new());
    mock.answer(TOKEN, 200, r#"{"error":"bad_verification_code"}"#);
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 401);
    assert!(res.body.contains("bad_verification_code"));
    assert!(set_cookies(&res)[0].starts_with("__Host-relay-pending=; Max-Age=0"));
    assert!(mock.sent(REVIEWS).is_empty());
}

#[test]
fn own_approval_is_posted_as_a_comment_review() {
    let (cfg, mock) = (config(), Mock::new());
    mock.answer(
        "GET https://api.github.com/repos/octo/widgets/pulls/7",
        200,
        &format!(r#"{{"title":"Mine","user":{{"login":"reviewer"}},"head":{{"sha":"{COMMIT}"}}}}"#),
    );
    let d = r#"{"v":1,"repo":"octo/widgets","number":7,"review":{"event":"APPROVE","commit_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#;
    let (finish, _) = up_to_finish(&cfg, &mock, d);
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 200);
    assert!(res.body.contains("approve your own pull request"));
    let sent: serde_json::Value =
        serde_json::from_str(mock.sent(REVIEWS)[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"event": "COMMENT", "commit_id": COMMIT, "body": "Approved.", "comments": []})
    );
}

#[test]
fn a_refused_line_falls_back_to_the_comments_in_the_text() {
    let (cfg, mock) = (config(), Mock::new());
    mock.answers.borrow_mut().insert(
        REVIEWS.into(),
        Box::new(|o: &Outgoing| {
            if o.body.as_deref().unwrap().contains(r#""comments":[{"#) {
                Incoming {
                    status: 422,
                    body: r#"{"message":"Unprocessable Entity","errors":["Line could not be resolved"]}"#.into(),
                }
            } else {
                Incoming {
                    status: 200,
                    body: r#"{"html_url":"https://github.com/octo/widgets/pull/7#pullrequestreview-2"}"#.into(),
                }
            }
        }),
    );
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 200, "{}", res.body);
    assert!(res.body.contains("Line could not be resolved"));
    let sent = mock.sent(REVIEWS);
    assert_eq!(sent.len(), 2);
    let second: serde_json::Value = serde_json::from_str(sent[1].body.as_deref().unwrap()).unwrap();
    // The same verdict and texts, never the page's own `fallback`.
    assert_eq!(
        second,
        serde_json::json!({
            "event": "COMMENT",
            "body": format!("Looks mostly good.\n\n[`src/lib.rs` lines 10–12](https://github.com/octo/widgets/blob/{COMMIT}/src/lib.rs#L10-L12):\n\nOn `parse`:\n\n<b>Why</b> here?"),
            "comments": [],
        })
    );
}

#[test]
fn refusals_still_revoke_the_token() {
    let (cfg, mock) = (config(), Mock::new());
    mock.answer(
        REVIEWS,
        403,
        r#"{"message":"Resource not accessible by integration"}"#,
    );
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 502);
    assert!(res.body.contains("Resource not accessible by integration"));
    assert_eq!(mock.sent.borrow().last().unwrap().method, "DELETE");
}

#[test]
fn a_repository_without_the_app_links_its_installation() {
    let (cfg, mock) = (config(), Mock::new());
    mock.answer(
        "GET https://api.github.com/repos/octo/widgets/pulls/7",
        404,
        r#"{"message":"Not Found"}"#,
    );
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 403);
    assert!(
        res.body
            .contains("https://github.com/apps/my-review-app/installations/new")
    );
    assert!(mock.sent(REVIEWS).is_empty());
    assert_eq!(mock.sent.borrow().last().unwrap().method, "DELETE");
}

#[test]
fn allowlists() {
    let cfg = Config {
        allowed_repos: vec!["octo/*".into(), "other/one".into()],
        allowed_users: vec!["someone".into()],
        ..config()
    };
    assert!(allowed_repo(&cfg, "Octo/Widgets").is_ok());
    assert!(allowed_repo(&cfg, "other/one").is_ok());
    assert!(allowed_repo(&cfg, "other/two").is_err());
    assert!(allowed_repo(&cfg, "octopus/x").is_err());
    assert!(allowed_repo(&config(), "any/thing").is_ok());

    // A repository off the list is refused before anything else.
    let mock = Mock::new();
    let d = draft_json().replace("octo/widgets", "other/two");
    let res = run(
        &cfg,
        &mock,
        req("POST", "/review").form(&[("review", &d)]).build(),
    );
    assert_eq!(res.status, 403);
    let res = run(
        &cfg,
        &mock,
        req("POST", "/post").form(&[("review", &d)]).build(),
    );
    assert_eq!(res.status, 403);
    assert!(set_cookies(&res).is_empty());

    // A user off the list gets nothing posted, and the token is revoked.
    let (finish, _) = up_to_finish(&cfg, &mock, &draft_json());
    let res = run(&cfg, &mock, finish.build());
    assert_eq!(res.status, 403);
    assert!(res.body.contains("doesn&#39;t post reviews for reviewer"));
    assert!(mock.sent(REVIEWS).is_empty());
    assert_eq!(mock.sent.borrow().last().unwrap().method, "DELETE");
}

#[test]
fn callback_without_a_code_posts_nothing() {
    let (cfg, mock) = (config(), Mock::new());
    let res = run(
        &cfg,
        &mock,
        req("GET", "/callback?error=access_denied&state=x").build(),
    );
    assert_eq!(res.status, 400);
    assert!(!res.body.contains("<script"));
}

#[test]
fn callback_escapes_what_github_sends() {
    let (cfg, mock) = (config(), Mock::new());
    let res = run(
        &cfg,
        &mock,
        req("GET", "/callback?code=%22%3E%3Cscript%3E&state=s").build(),
    );
    assert!(res.body.contains(r#"value="&quot;&gt;&lt;script&gt;""#));
    assert_eq!(res.body.matches("<script").count(), 1);
}

#[test]
fn only_forms_are_taken() {
    let (cfg, mock) = (config(), Mock::new());
    let mut r = req("POST", "/review")
        .form(&[("review", &draft_json())])
        .build();
    r.headers.retain(|(k, _)| k != "content-type");
    r.headers
        .push(("content-type".into(), "application/json".into()));
    assert_eq!(run(&cfg, &mock, r).status, 415);
    assert_eq!(run(&cfg, &mock, req("GET", "/post").build()).status, 404);
}

#[test]
fn config_needs_the_client() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    };
    assert!(Config::from_env(env(&[("GITHUB_CLIENT_ID", "x")])).is_err());
    let c = Config::from_env(env(&[
        ("GITHUB_CLIENT_ID", "x"),
        ("GITHUB_CLIENT_SECRET", "y"),
        ("ALLOWED_REPOS", "Octo/*, a/b\nc/d"),
        ("GITHUB_APP_SLUG", ""),
    ]))
    .unwrap();
    assert_eq!(c.allowed_repos, ["octo/*", "a/b", "c/d"]);
    assert_eq!(c.app_slug, None);
}

#[test]
fn constant_time_equal() {
    assert!(equal("abc", "abc"));
    assert!(!equal("abc", "abd"));
    assert!(!equal("abc", "ab"));
    assert!(!equal("", "a"));
}
