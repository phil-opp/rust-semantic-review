//! Posts reviews from Rust Semantic Review pages to GitHub, as the user who
//! confirms them, through a GitHub App's user access token. A Cloudflare
//! Worker; see README.md for the setup and the security model, and `app`
//! for the flow.

mod app;
mod draft;
mod html;

pub use app::{Ctx, Http, Incoming, Outgoing, handle};

/// The server's settings, from the Worker's variables and secrets.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// The GitHub App's client ID (not its app ID).
    pub client_id: String,
    /// One of the GitHub App's client secrets: the only secret this server
    /// has.
    pub client_secret: String,
    /// The app's name in `https://github.com/apps/<slug>`, to link its
    /// installation when it can't reach a repository.
    pub app_slug: Option<String>,
    /// `owner/repo` or `owner/*`, lowercase. Empty allows every repository.
    pub allowed_repos: Vec<String>,
    /// GitHub logins, lowercase. Empty allows everyone.
    pub allowed_users: Vec<String>,
}

impl Config {
    /// From the Worker's environment; `get` looks a name up.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, Refusal> {
        let list = |k: &str| -> Vec<String> {
            get(k)
                .unwrap_or_default()
                .split([',', ' ', '\n'])
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let nonempty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        let (Some(client_id), Some(client_secret)) = (
            nonempty("GITHUB_CLIENT_ID"),
            nonempty("GITHUB_CLIENT_SECRET"),
        ) else {
            return Err(Refusal::new(
                500,
                "Not set up",
                "This server is missing GITHUB_CLIENT_ID or GITHUB_CLIENT_SECRET.",
            ));
        };
        Ok(Config {
            client_id: client_id.trim().into(),
            client_secret,
            app_slug: nonempty("GITHUB_APP_SLUG").map(|s| s.trim().into()),
            allowed_repos: list("ALLOWED_REPOS"),
            allowed_users: list("ALLOWED_USERS"),
        })
    }
}

/// A request to this server.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: url::Url,
    /// With lowercase names.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// This server's answer.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Why nothing was posted, as a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub title: String,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, title: &str, message: &str) -> Refusal {
        Refusal {
            status,
            title: title.into(),
            message: message.into(),
        }
    }

    pub fn page(self) -> Response {
        html::page(
            self.status,
            &self.title,
            &format!("<p>{}</p>", html::esc(&self.message)),
            None,
        )
    }
}

/// The Worker: turns Cloudflare's request into a [`Request`], and sends
/// GitHub requests with `fetch`.
#[cfg(target_arch = "wasm32")]
mod worker_glue {
    use super::*;
    use worker::{Context, Env, Fetch, Headers, Method, RequestInit, event};

    #[event(fetch)]
    async fn fetch(
        mut req: worker::Request,
        env: Env,
        _ctx: Context,
    ) -> worker::Result<worker::Response> {
        let cfg = Config::from_env(|k| {
            env.secret(k)
                .ok()
                .map(|s| s.to_string())
                .or_else(|| env.var(k).ok().map(|v| v.to_string()))
        });
        let res = match cfg {
            Err(r) => r.page(),
            Ok(cfg) => {
                let request = Request {
                    method: req.method().to_string(),
                    url: req.url()?,
                    headers: req
                        .headers()
                        .entries()
                        .map(|(k, v)| (k.to_ascii_lowercase(), v))
                        .collect(),
                    body: if req.method() == Method::Post {
                        req.text().await.unwrap_or_default()
                    } else {
                        String::new()
                    },
                };
                let ctx = Ctx {
                    cfg: &cfg,
                    http: &Fetcher,
                    random: &random,
                };
                handle(&ctx, &request).await
            }
        };
        let headers = Headers::new();
        for (k, v) in &res.headers {
            headers.append(k, v)?;
        }
        Ok(worker::Response::from_html(res.body)?
            .with_status(res.status)
            .with_headers(headers))
    }

    struct Fetcher;

    impl Http for Fetcher {
        async fn send(&self, out: Outgoing) -> Result<Incoming, String> {
            let headers = Headers::new();
            for (k, v) in &out.headers {
                headers.set(k, v).map_err(|e| e.to_string())?;
            }
            let mut init = RequestInit::new();
            init.with_method(Method::from(out.method.to_string()))
                .with_headers(headers);
            if let Some(b) = out.body {
                init.with_body(Some(b.into()));
            }
            let req = worker::Request::new_with_init(&out.url, &init).map_err(|e| e.to_string())?;
            let mut res = Fetch::Request(req)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            Ok(Incoming {
                status: res.status_code(),
                body: res.text().await.map_err(|e| e.to_string())?,
            })
        }
    }

    /// `crypto.getRandomValues`, the runtime's cryptographically secure
    /// random numbers.
    fn random(buf: &mut [u8]) {
        use worker::js_sys::{Function, Reflect, Uint8Array, global};
        use worker::wasm_bindgen::JsCast;
        let crypto = Reflect::get(&global(), &"crypto".into()).expect("crypto");
        let get: Function = Reflect::get(&crypto, &"getRandomValues".into())
            .expect("getRandomValues")
            .unchecked_into();
        let array = Uint8Array::new_with_length(buf.len() as u32);
        get.call1(&crypto, &array).expect("random values");
        array.copy_to(buf);
    }
}
