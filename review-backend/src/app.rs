//! The requests this server answers, independent of Cloudflare's runtime
//! (see `lib.rs`), so that the tests can run them with GitHub mocked.
//!
//! 1. `POST /review`: the review page sends the review, as a top-level form
//!    submission in a new tab. The answer is the confirmation page, which
//!    shows the whole review.
//! 2. `POST /post`: "Post review" on that page. Only from this origin. It
//!    starts GitHub's web application flow (with `state` and PKCE), and
//!    keeps the review in this tab's `sessionStorage` while GitHub signs the
//!    user in, and a cookie with the flow's `state`, the PKCE verifier and
//!    the review's SHA-256 digest.
//! 3. `GET /callback`: GitHub sends the user back with a code. The page
//!    sends that code, with the review from `sessionStorage`, to `/finish`.
//! 4. `POST /finish`: Only from this origin, with the `state` and the review
//!    the cookie expects. It exchanges the code for a user access token,
//!    posts the review with it, and revokes the token. The token is never
//!    written anywhere: not into a cookie, a page, storage or a log.

use crate::draft::{self, Draft, Review};
use crate::html::{self, esc};
use crate::{Config, Refusal, Request, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The cookie of a sign-in in progress: `state.verifier.digest`.
const PENDING: &str = "__Host-rsr-pending";
/// How long a sign-in may take, in seconds.
const PENDING_AGE: u32 = 600;
const API: &str = "https://api.github.com";
const USER_AGENT: &str = "rust-semantic-review-backend";

/// A request to GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<String>,
}

/// GitHub's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub status: u16,
    pub body: String,
}

/// Sends requests to GitHub: `fetch` in the Worker, a mock in the tests.
#[allow(async_fn_in_trait)]
pub trait Http {
    async fn send(&self, req: Outgoing) -> Result<Incoming, String>;
}

pub struct Ctx<'a, H> {
    pub cfg: &'a Config,
    pub http: &'a H,
    /// Fills a buffer with cryptographically secure random bytes.
    pub random: &'a dyn Fn(&mut [u8]),
}

pub async fn handle<H: Http>(ctx: &Ctx<'_, H>, req: &Request) -> Response {
    let res = match (req.method.as_str(), req.url.path()) {
        ("GET", "/") => Ok(home()),
        ("POST", "/review") => receive(ctx, req),
        ("POST", "/post") => start(ctx, req),
        ("GET", "/callback") => Ok(callback(ctx, req)),
        ("POST", "/finish") => {
            // The sign-in is used up, however it ends.
            let mut res = finish(ctx, req).await.unwrap_or_else(Refusal::page);
            res.headers
                .push(("Set-Cookie".into(), cookie(PENDING, "", 0)));
            return res;
        }
        _ => Err(Refusal::new(404, "Not found", "There is nothing here.")),
    };
    res.unwrap_or_else(Refusal::page)
}

fn home() -> Response {
    html::page(
        200,
        "Rust Semantic Review",
        "<p>This server posts reviews from Rust Semantic Review pages to GitHub, with the account that confirms them. It keeps no tokens: each review gets a token of its own, which is revoked once the review is posted.</p>",
        None,
    )
}

/// 1. The review from the page: show all of it.
fn receive<H: Http>(ctx: &Ctx<'_, H>, req: &Request) -> Result<Response, Refusal> {
    let form = read_form(req)?;
    let raw = field(&form, "review");
    let d = draft::parse(raw)?;
    allowed_repo(ctx.cfg, &d.repo)?;
    let mut notes = Vec::new();
    if d.review.event == "APPROVE" {
        notes.push("GitHub doesn't let anyone approve their own pull request. If this is yours, it posts a comment review that starts with “Approved.” instead.");
    }
    let fallback = match draft::fallback(&d.repo, &d.review) {
        Some(f) => format!(
            "<details><summary>If GitHub refuses a comment's line</summary><p>That can happen where GitHub's diff differs from the page's, for example after a force-push. Then the same review is posted with every comment in its text instead, after a link to its lines:</p>{}</details>",
            html::review(&f)
        ),
        _ => String::new(),
    };
    Ok(html::page(
        200,
        "Post this review?",
        &format!(
            r#"{pr}
{notes}
{review}
{fallback}
<form method="post" action="/post" class="actions">
<input type="hidden" name="review" value="{raw}">
<button>Post review</button>
</form>
<p class="dim">It's posted with the account you're signed in to on GitHub, which may ask you to confirm. Nothing is posted unless you press the button. To cancel, close this tab.</p>"#,
            pr = html::pr_heading(&d.repo, d.number, None),
            notes = notes
                .iter()
                .map(|n| format!(r#"<p class="note">{}</p>"#, esc(n)))
                .collect::<String>(),
            review = html::review(&d.review),
            raw = esc(raw),
        ),
        None,
    ))
}

/// 2. "Post review": sign in with GitHub, for this review only.
fn start<H: Http>(ctx: &Ctx<'_, H>, req: &Request) -> Result<Response, Refusal> {
    same_origin(req)?;
    let form = read_form(req)?;
    let raw = field(&form, "review");
    let d = draft::parse(raw)?;
    allowed_repo(ctx.cfg, &d.repo)?;
    let state = random_id(ctx, 24);
    let verifier = random_id(ctx, 48);
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let mut auth = url::Url::parse("https://github.com/login/oauth/authorize").expect("a URL");
    auth.query_pairs_mut()
        .append_pair("client_id", &ctx.cfg.client_id)
        .append_pair("redirect_uri", &callback_url(req))
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("allow_signup", "false");
    let pending = format!("{state}.{verifier}.{}", digest(raw));
    let nonce = random_id(ctx, 16);
    let mut res = html::page(
        200,
        "Signing in with GitHub",
        &format!(
            r#"<input type="hidden" id="review" value="{raw}">
<p><a id="go" href="{auth}">Continue to GitHub</a></p>
<script nonce="{nonce}">
try {{ sessionStorage.setItem("rsr-review", document.getElementById("review").value); }} catch (e) {{}}
location.replace(document.getElementById("go").href);
</script>"#,
            raw = esc(raw),
            auth = esc(auth.as_str()),
        ),
        Some(&nonce),
    );
    res.headers
        .push(("Set-Cookie".into(), cookie(PENDING, &pending, PENDING_AGE)));
    Ok(res)
}

/// 3. Back from GitHub: send the code on, with the review this tab kept.
fn callback<H: Http>(ctx: &Ctx<'_, H>, req: &Request) -> Response {
    let query: Vec<(String, String)> = req.url.query_pairs().into_owned().collect();
    let param = |k: &str| {
        query
            .iter()
            .find(|(n, _)| n == k)
            .map_or("", |(_, v)| v.as_str())
    };
    if param("code").is_empty() {
        return html::page(
            400,
            "Not posted",
            "<p>GitHub didn't sign you in, so nothing was posted. Send the review again from its page.</p>",
            None,
        );
    }
    let nonce = random_id(ctx, 16);
    html::page(
        200,
        "Posting the review",
        &format!(
            r#"<form id="go" method="post" action="/finish">
<input type="hidden" name="code" value="{code}">
<input type="hidden" name="state" value="{state}">
<input type="hidden" name="review" value="">
</form>
<p id="lost" hidden>This tab no longer has the review, so nothing was posted. Send it again from its page.</p>
<script nonce="{nonce}">
let r = null;
try {{ r = sessionStorage.getItem("rsr-review"); }} catch (e) {{}}
const f = document.getElementById("go");
if (r) {{ f.elements.review.value = r; f.submit(); }} else {{ document.getElementById("lost").hidden = false; }}
</script>"#,
            code = esc(param("code")),
            state = esc(param("state")),
        ),
        Some(&nonce),
    )
}

/// 4. Post the review with a token for this request only.
async fn finish<H: Http>(ctx: &Ctx<'_, H>, req: &Request) -> Result<Response, Refusal> {
    same_origin(req)?;
    let expired = || {
        Refusal::new(
            400,
            "Not posted",
            "The sign-in expired or didn't start in this tab, so nothing was posted. Send the review again from its page.",
        )
    };
    let pending = get_cookie(req, PENDING).ok_or_else(expired)?;
    let mut parts = pending.split('.');
    let (Some(state), Some(verifier), Some(want), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(expired());
    };
    let form = read_form(req)?;
    let raw = field(&form, "review");
    if !equal(state, field(&form, "state")) {
        return Err(expired());
    }
    // Only the review that was confirmed.
    if !equal(want, &digest(raw)) {
        return Err(Refusal::new(
            400,
            "Not posted",
            "The review isn't the one you confirmed, so nothing was posted.",
        ));
    }
    let d = draft::parse(raw)?;
    allowed_repo(ctx.cfg, &d.repo)?;
    let token = exchange(ctx, req, field(&form, "code"), verifier).await?;
    let result = post_review(ctx, &token, &d).await;
    revoke(ctx, &token).await;
    result
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    error: Option<String>,
}

/// Exchanges the code for a user access token. GitHub also sends a refresh
/// token, which is dropped.
async fn exchange<H: Http>(
    ctx: &Ctx<'_, H>,
    req: &Request,
    code: &str,
    verifier: &str,
) -> Result<String, Refusal> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &ctx.cfg.client_id)
        .append_pair("client_secret", &ctx.cfg.client_secret)
        .append_pair("code", code)
        .append_pair("redirect_uri", &callback_url(req))
        .append_pair("code_verifier", verifier)
        .finish();
    let res = ctx
        .http
        .send(Outgoing {
            method: "POST",
            url: "https://github.com/login/oauth/access_token".into(),
            headers: vec![
                ("Accept", "application/json".into()),
                ("Content-Type", "application/x-www-form-urlencoded".into()),
                ("User-Agent", USER_AGENT.into()),
            ],
            body: Some(body),
        })
        .await
        .map_err(unreachable)?;
    let answer: Option<TokenAnswer> = serde_json::from_str(&res.body).ok();
    match answer {
        Some(TokenAnswer {
            access_token: Some(t),
            ..
        }) if res.status == 200 && !t.is_empty() => Ok(t),
        a => Err(Refusal::new(
            401,
            "Not posted",
            &format!(
                "GitHub didn't give out a token ({}), so nothing was posted. Send the review again from its page.",
                a.and_then(|a| a.error)
                    .unwrap_or_else(|| format!("HTTP {}", res.status))
            ),
        )),
    }
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Pull {
    title: String,
    user: Option<User>,
    head: Head,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
}

#[derive(Deserialize)]
struct Posted {
    html_url: String,
}

async fn post_review<H: Http>(
    ctx: &Ctx<'_, H>,
    token: &str,
    d: &Draft,
) -> Result<Response, Refusal> {
    let user: User = api_json(ctx, token, "GET", "/user", None).await?;
    if !allowed(&ctx.cfg.allowed_users, &user.login) {
        return Err(Refusal::new(
            403,
            "Not allowed",
            &format!(
                "This server doesn't post reviews for {}, so nothing was posted.",
                user.login
            ),
        ));
    }
    let pr_path = format!("/repos/{}/pulls/{}", d.repo, d.number);
    let pr: Pull = api_json(ctx, token, "GET", &pr_path, None).await?;
    let own = pr.user.as_ref().is_some_and(|u| u.login == user.login);
    let prepare = |r: &Review| {
        if own && r.event == "APPROVE" {
            draft::approval_as_comment(r)
        } else {
            r.clone()
        }
    };
    let mut notes = Vec::new();
    if own && d.review.event == "APPROVE" {
        notes.push("GitHub doesn't let you approve your own pull request, so it's posted as a comment review that starts with “Approved.”".to_string());
    }
    if let Some(c) = &d.review.commit_id
        && *c != pr.head.sha
    {
        notes.push(format!(
            "The review is of commit {}, but the pull request is now at {}. GitHub shows the comments where those lines are now, or as outdated.",
            short(c),
            short(&pr.head.sha)
        ));
    }
    let path = format!("{pr_path}/reviews");
    let review = serde_json::to_string(&prepare(&d.review)).expect("JSON");
    let mut res = api(ctx, token, "POST", &path, Some(review)).await?;
    if res.status == 422
        && let Some(f) = draft::fallback(&d.repo, &d.review)
    {
        notes.push(format!(
            "GitHub refused a comment's line ({}), so every comment went into the review's text instead.",
            error_message(&res)
        ));
        let review = serde_json::to_string(&prepare(&f)).expect("JSON");
        res = api(ctx, token, "POST", &path, Some(review)).await?;
    }
    if !(200..300).contains(&res.status) {
        return Err(Refusal::new(
            502,
            "GitHub refused the review",
            &format!("Nothing was posted. GitHub said: {}", error_message(&res)),
        ));
    }
    let link = serde_json::from_str::<Posted>(&res.body)
        .ok()
        .map(|p| p.html_url)
        .filter(|u| u.starts_with("https://github.com/"));
    Ok(html::page(
        200,
        "Review posted",
        &format!(
            r#"{pr}
<p>Posted as <b>{login}</b>.{link}</p>
{notes}
<p>You can close this tab. Back on the review page, press “Mark as posted”, so that a later review from it leaves these comments out.</p>"#,
            pr = html::pr_heading(&d.repo, d.number, Some(&pr.title)),
            login = esc(&user.login),
            link = link.map_or(String::new(), |l| format!(
                r#" <a href="{}" target="_blank" rel="noopener">Open it on GitHub</a>."#,
                esc(&l)
            )),
            notes = notes
                .iter()
                .map(|n| format!(r#"<p class="note">{}</p>"#, esc(n)))
                .collect::<String>(),
        ),
        None,
    ))
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Revokes the token, so that it is good for this one request. Best effort:
/// it expires on its own after 8 hours (with the app's default of expiring
/// tokens).
async fn revoke<H: Http>(ctx: &Ctx<'_, H>, token: &str) {
    let basic = B64_STD.encode(format!("{}:{}", ctx.cfg.client_id, ctx.cfg.client_secret));
    let _ = ctx
        .http
        .send(Outgoing {
            method: "DELETE",
            url: format!("{API}/applications/{}/token", ctx.cfg.client_id),
            headers: vec![
                ("Authorization", format!("Basic {basic}")),
                ("Accept", "application/vnd.github+json".into()),
                ("Content-Type", "application/json".into()),
                ("User-Agent", USER_AGENT.into()),
            ],
            body: Some(serde_json::json!({ "access_token": token }).to_string()),
        })
        .await;
}

use base64::engine::general_purpose::STANDARD as B64_STD;

async fn api<H: Http>(
    ctx: &Ctx<'_, H>,
    token: &str,
    method: &'static str,
    path: &str,
    body: Option<String>,
) -> Result<Incoming, Refusal> {
    let mut headers = vec![
        ("Authorization", format!("Bearer {token}")),
        ("Accept", "application/vnd.github+json".into()),
        ("User-Agent", USER_AGENT.into()),
    ];
    if body.is_some() {
        headers.push(("Content-Type", "application/json".into()));
    }
    ctx.http
        .send(Outgoing {
            method,
            url: format!("{API}{path}"),
            headers,
            body,
        })
        .await
        .map_err(unreachable)
}

async fn api_json<H: Http, T: for<'de> Deserialize<'de>>(
    ctx: &Ctx<'_, H>,
    token: &str,
    method: &'static str,
    path: &str,
    body: Option<String>,
) -> Result<T, Refusal> {
    let res = api(ctx, token, method, path, body).await?;
    if res.status == 404 || res.status == 403 {
        let install = ctx.cfg.app_slug.as_ref().map_or(String::new(), |s| {
            format!(" The app can be installed at https://github.com/apps/{s}/installations/new.")
        });
        return Err(Refusal::new(
            403,
            "Not posted",
            &format!(
                "GitHub refused access ({}). Either the pull request doesn't exist, you can't see it, or this server's GitHub App isn't installed on its repository.{install}",
                error_message(&res)
            ),
        ));
    }
    if res.status != 200 {
        return Err(Refusal::new(
            502,
            "Not posted",
            &format!("GitHub answered: {}", error_message(&res)),
        ));
    }
    serde_json::from_str(&res.body)
        .map_err(|_| Refusal::new(502, "Not posted", "GitHub's answer couldn't be read."))
}

fn unreachable(e: String) -> Refusal {
    Refusal::new(
        502,
        "Not posted",
        &format!("GitHub couldn't be reached ({e}), so nothing was posted."),
    )
}

#[derive(Deserialize)]
struct ApiError {
    message: Option<String>,
    #[serde(default)]
    errors: Vec<serde_json::Value>,
}

/// GitHub's error message, with its details.
fn error_message(res: &Incoming) -> String {
    let Ok(e) = serde_json::from_str::<ApiError>(&res.body) else {
        return format!("HTTP {}", res.status);
    };
    let details = e.errors.iter().filter_map(|x| match x {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(o) => o
            .get("message")
            .or_else(|| o.get("code"))
            .and_then(|m| m.as_str())
            .map(Into::into),
        _ => None,
    });
    let all: Vec<String> = e.message.into_iter().chain(details).collect();
    if all.is_empty() {
        format!("HTTP {}", res.status)
    } else {
        all.join(": ")
    }
}

// ---------------------------------------------------------------------------
// Checks

/// `owner/repo` is on the allowlist, if there is one: `owner/repo` or
/// `owner/*`, ignoring case.
pub fn allowed_repo(cfg: &Config, repo: &str) -> Result<(), Refusal> {
    let r = repo.to_ascii_lowercase();
    let owner = r.split('/').next().unwrap_or_default();
    let ok = cfg.allowed_repos.is_empty()
        || cfg
            .allowed_repos
            .iter()
            .any(|a| *a == r || *a == format!("{owner}/*"));
    if ok {
        Ok(())
    } else {
        Err(Refusal::new(
            403,
            "Not allowed",
            &format!("This server doesn't post reviews to {repo}."),
        ))
    }
}

fn allowed(list: &[String], login: &str) -> bool {
    list.is_empty() || list.iter().any(|a| a.eq_ignore_ascii_case(login))
}

/// Requests that act come only from this origin's own forms. Browsers send
/// `Sec-Fetch-Site` with every request; older ones at least `Origin` with
/// a POST. Without either, the request is refused.
fn same_origin(req: &Request) -> Result<(), Refusal> {
    let own = req.url.origin().ascii_serialization();
    let ok = match (req.header("sec-fetch-site"), req.header("origin")) {
        (Some(site), _) => site == "same-origin",
        (None, Some(origin)) => origin == own,
        (None, None) => false,
    };
    if ok {
        Ok(())
    } else {
        Err(Refusal::new(
            403,
            "Not allowed",
            "This request has to come from this server's own pages. Nothing was posted.",
        ))
    }
}

fn read_form(req: &Request) -> Result<Vec<(String, String)>, Refusal> {
    let form_type = req
        .header("content-type")
        .is_some_and(|t| t.starts_with("application/x-www-form-urlencoded"));
    if !form_type {
        return Err(Refusal::new(
            415,
            "Not a form",
            "This server only takes form submissions.",
        ));
    }
    // Percent-encoding makes the text up to three times longer.
    if req.body.len() > draft::MAX_LEN * 3 + 1000 {
        return Err(Refusal::new(413, "Too long", "The review is too long."));
    }
    Ok(url::form_urlencoded::parse(req.body.as_bytes())
        .into_owned()
        .collect())
}

fn field<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter()
        .find(|(k, _)| k == name)
        .map_or("", |(_, v)| v.as_str())
}

fn callback_url(req: &Request) -> String {
    format!("{}/callback", req.url.origin().ascii_serialization())
}

/// A cookie only this server's own origin can set and read (`__Host-`, no
/// `Domain`), never visible to scripts, and sent with top-level navigations
/// and same-site requests only.
fn cookie(name: &str, value: &str, max_age: u32) -> String {
    format!("{name}={value}; Max-Age={max_age}; Path=/; Secure; HttpOnly; SameSite=Lax")
}

fn get_cookie<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .filter(|(k, _)| k == "cookie")
        .flat_map(|(_, v)| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
        .filter(|v| !v.is_empty())
}

fn digest(text: &str) -> String {
    B64.encode(Sha256::digest(text.as_bytes()))
}

fn random_id<H>(ctx: &Ctx<'_, H>, bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    (ctx.random)(&mut buf);
    B64.encode(buf)
}

/// Compares in time that doesn't depend on where they differ.
fn equal(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests;
