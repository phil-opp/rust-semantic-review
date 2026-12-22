# Review Relay

A small server that lets a Rust Semantic Review page post a review to GitHub with the reviewer's own account: inline comments on their lines, the verdict, and the summary, as if they had written the review on GitHub. It runs as a [Cloudflare Worker](https://developers.cloudflare.com/workers/), written in Rust with [workers-rs](https://github.com/cloudflare/workers-rs), and signs the reviewer in through a GitHub App.

The page itself never gets a token. It's a static file on a host that also serves other pages, among them those of pull requests from forks, so anything the page could read, another page could read too. Instead, the page sends the review to this server, which shows all of it and posts it only after the reviewer presses "Post review" there.

## How a review is posted

1. In the page's "Finish your review" dialog, **Post review…** opens a new tab with the review, sent to `POST /review`. The server checks it and shows the confirmation page: the pull request, the verdict, the summary and every comment with its lines, as plain text. Nothing has gone to GitHub yet.
2. **Post review** on that page (`POST /post`) starts a GitHub sign-in for this review only. The server sets a cookie that lasts 10 minutes and holds a random `state`, a PKCE verifier and the SHA-256 digest of the review, then sends the browser to GitHub. The tab keeps the review in its `sessionStorage` meanwhile.
3. GitHub sends the browser back to `GET /callback` with a one-time code. If you've authorized the app before and are signed in to GitHub, this usually happens right away; otherwise GitHub asks you to authorize the app. The page sends the code and the review to `POST /finish`.
4. `/finish` checks the `state` and the review's digest against the cookie, and deletes the cookie. It exchanges the code for a user access token, reads your login and the pull request, posts the review, and **revokes the token**. If GitHub refuses a comment's line, it posts the review again with every comment in the review's text, as the page's command does. On your own pull request, an approval becomes a comment review that starts with "Approved.", since GitHub refuses those.

The review shows up on GitHub under your name, with the app's badge on your avatar.

## Setting it up

You need a GitHub account, a Cloudflare account (the free plan is enough), and on your computer Rust (with `rustup`) and Node.js (for `npx wrangler`). The steps take about 15 minutes.

### 1. Create the Cloudflare account

1. Sign up at <https://dash.cloudflare.com/sign-up>.
2. Choose your `workers.dev` subdomain, e.g. `alice`: the dashboard's **Workers & Pages** section asks for it the first time you open it, and `npx wrangler deploy` asks if it isn't set yet. Your server's address will be `https://review-relay.alice.workers.dev`, after the `name` in `wrangler.jsonc`.

### 2. Register the GitHub App

Open <https://github.com/settings/apps/new> (for an organization: its **Settings → Developer settings → GitHub Apps → New GitHub App**) and fill in:

- **GitHub App name**: `Review Relay`, or `PR Review Relay` if that's taken (app names are unique on GitHub). It shows as the badge on posted reviews.
- **Homepage URL**: e.g. `https://github.com/phil-opp/rust-semantic-review`.
- **Callback URL**: your server's address with `/callback`, e.g. `https://review-relay.alice.workers.dev/callback`.
- **Expire user authorization tokens**: leave it **checked**. The server revokes every token right after using it; expiring tokens make sure that a token whose revocation failed lasts 8 hours at most.
- **Request user authorization (OAuth) during installation**: leave it unchecked.
- **Enable Device Flow**: leave it unchecked.
- **Webhook**: uncheck **Active**. The server needs no webhooks.
- **Permissions → Repository permissions → Pull requests**: **Read and write**. Leave everything else at "No access". GitHub adds "Metadata: Read-only" by itself.
- **Where can this GitHub App be installed?**: **Only on this account** if you only review your own repositories. Choose **Any account** if the app should also be installed on repositories of an organization or another user, such as a project you contribute to.

Press **Create GitHub App**. On the app's page:

1. Note the **Client ID** (it starts with `Iv`; not the numeric App ID).
2. Under **Client secrets**, press **Generate a new client secret** and copy it. GitHub shows it only once. Don't generate a private key: the server doesn't need one.
3. Note the app's URL name, the last part of its public page `https://github.com/apps/<name>`.
4. Open **Install App** and install it on the repositories you review. For a repository you don't own, its owner installs it from `https://github.com/apps/<name>`.

### 3. Deploy

In a terminal, in this directory (`review-relay/` of a clone of this repository):

1. Fill in `wrangler.jsonc`: `GITHUB_CLIENT_ID`, `GITHUB_APP_SLUG` (the URL name), and preferably `ALLOWED_USERS` (your GitHub login) and `ALLOWED_REPOS` (e.g. `alice/*, some-org/project`). None of these are secret.
2. Sign in to Cloudflare and deploy. The first deploy installs `worker-build` and compiles the server, which takes a few minutes; later ones take about a minute.

   ```sh
   npx wrangler login
   npx wrangler deploy
   ```

3. Store the client secret. Wrangler asks for it, and deploys again with it:

   ```sh
   npx wrangler secret put GITHUB_CLIENT_SECRET
   ```

4. Open your server's address in a browser. It should say what it does; "Not set up" means a value from step 1 or 3 is missing.

### 4. Use it on the pages

Give the action your server's address:

```yaml
- uses: phil-opp/rust-semantic-review@main
  with:
    review-relay: https://review-relay.alice.workers.dev
```

On the command line, the option is `--review-relay`. The pages of the next run then have a **Post review…** button in the "Finish your review" dialog.

### Updating

Pull the new version and run `npx wrangler deploy` again. To replace the client secret, generate a new one on the app's page, store it with `npx wrangler secret put GITHUB_CLIENT_SECRET`, and delete the old one on GitHub.

## Cost

Nothing, within the free plans. GitHub Apps are free. The [Workers Free plan](https://developers.cloudflare.com/workers/platform/pricing/) allows 100,000 requests a day, with 10 ms of CPU time each. One review takes four requests to the server (the requests it makes to GitHub don't count), and each needs much less than 10 ms. The server stores nothing, so it needs no KV or other storage. If the daily limit were ever reached, the server would answer with an error until midnight UTC; nothing is charged on the free plan.

## Security

The aim is that the server holds as little as possible, and that nothing it does can post a review that the signed-in reviewer didn't confirm on its own page.

**What is stored.** One secret: the GitHub App's client secret, as a Worker secret. No user tokens are stored anywhere: each review gets a fresh user access token, which exists only in the memory of the one request that posts the review, and is revoked at its end. GitHub also hands out a refresh token with it, which is dropped. The only cookie, `__Host-relay-pending`, holds the sign-in's `state`, its PKCE verifier and the review's digest for at most 10 minutes; it's deleted when the sign-in is used, whatever the outcome. The server has no database, no KV namespace and no logs of its own; `wrangler.jsonc` turns Cloudflare's request logs off.

**What a token can do.** A GitHub App's user access token only has the permissions that both the app and the user have, and only on repositories where the app is installed. With this app, that's reading and writing pull requests (reviews and comments, but also a PR's title, or closing it). It can't push or change code, and can't reach repositories where the app isn't installed. If the client secret leaked, someone could exchange codes for tokens only together with a code from your browser and its PKCE verifier; replace the secret then (see "Updating").

**Threats, and what stops them:**

- **A malicious page, e.g. a fork's pull request page on the same host, sends a review.** It can open the confirmation page with any review, including a review of another repository. The server never posts from that request: posting needs the press on "Post review" on the server's own page, which shows the repository, the pull request and the whole text. Check them before you press it. A repository allowlist (`ALLOWED_REPOS`) limits where anything can be posted at all.
- **Cross-site request forgery.** `/post` and `/finish` take only requests from the server's own pages: the browser's `Sec-Fetch-Site` header must say `same-origin` (or, in browsers without it, `Origin` must be the server's), else they're refused. `/finish` also needs the cookie, which `SameSite=Lax` keeps out of other sites' requests, with the matching `state`.
- **A different review than the confirmed one.** `/finish` posts only a review whose SHA-256 digest matches the one recorded when "Post review" was pressed, so a script that changed the tab's `sessionStorage` couldn't swap it.
- **A fallback that says something else.** When GitHub refuses a comment's line, the server posts the review again with the comments in its text. It builds that version itself from the confirmed review, with the same verdict and texts, rather than taking one from the page, which could otherwise hide a different verdict there.
- **Clickjacking.** No page of the server can be shown in a frame (`frame-ancestors 'none'`, `X-Frame-Options: DENY`), so another page can't trick you into pressing "Post review".
- **Forged sign-in callbacks.** The `state` is 24 random bytes, compared in constant time with the cookie's; PKCE (`S256`) binds the code to the verifier that only the cookie holds. A code that someone else obtained is useless without both.
- **Script injection.** Everything from the review, from GitHub and from the address is HTML-escaped. The pages allow no scripts except their own inline one, by a nonce that changes with every response, and send forms only to the server itself (`form-action 'self'`). Only GitHub's `https://github.com/` links are shown as links.
- **Open redirects.** The server redirects only to GitHub's authorize page, with its own fixed callback address. No address from a request is ever used as a redirect target.
- **Leaking tokens or codes.** Tokens never go into a page, a cookie, a URL or a log message; error pages show only GitHub's error messages. The code is in the callback's address once and is useless after one exchange. Pages send no referrer and aren't cached.
- **Requests that change the API path.** The repository must be `owner/name` with only the characters GitHub allows, the number a positive integer, and the review only has the fields the page writes; anything else is dropped before it reaches GitHub.
- **Other people using your server.** `ALLOWED_USERS` limits who can post through it; others get refused after the sign-in, and their token is revoked. Without it, anyone who can see a repository the app is installed on could post their own reviews through your server (as themselves, within your free plan's limits).

**What wasn't verified.** GitHub's documentation doesn't say whether signing in to an app you've authorized before returns without a prompt; it says so only for OAuth apps. If GitHub asks you to authorize the app on every review, that's one extra tap, without a password. The required "Pull requests: write" permission for creating a review is taken from GitHub's [permissions table for GitHub Apps](https://docs.github.com/en/rest/authentication/permissions-required-for-github-apps). The whole flow is tested with GitHub mocked (`cargo test`) and was run in Cloudflare's local runtime (`npx wrangler dev`), but not yet against a real GitHub App.

## Development

```sh
cargo test                                                # the flow, with GitHub mocked
cargo clippy --all-targets -- -D warnings
cargo clippy --target wasm32-unknown-unknown -- -D warnings
npx wrangler dev --var GITHUB_CLIENT_ID:Iv23... --var GITHUB_CLIENT_SECRET:...
```

`src/app.rs` has the requests and the flow, independent of Cloudflare's runtime; `src/lib.rs` connects it to the Worker. For a local test against GitHub, add `http://localhost:8787/callback` as a second callback URL of the app.
