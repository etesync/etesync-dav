//! The management web UI (`/.web/`): add an account, log in, copy the DAV password, list
//! collections, set up TLS, shut down.
//!
//! Security: signed HttpOnly SameSite=Lax session cookies with a per-process key, CSRF tokens on
//! every form, an Origin check on POSTs, a Host check (DNS-rebinding protection for this local
//! admin UI), anti-framing headers, and every page that needs a login checks it. A logged-in user
//! can only act on their own account.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::extract::{Form, FromRef, Path, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::{Cookie, Key, SameSite, SignedCookieJar};
use base64::Engine;
use minijinja::{Environment, context};
use serde::{Deserialize, Serialize};

/// What the web UI needs from the rest of etesync-dav.
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Users added to this instance.
    async fn users(&self) -> Vec<String>;
    /// The DAV password of a user of this instance.
    async fn dav_password(&self, user: &str) -> Option<String>;
    /// Check etebase account credentials.
    async fn check_login(&self, user: &str, password: &str) -> Result<(), String>;
    /// Log in to etebase and add the account; returns the DAV password.
    async fn add_user(
        &self,
        user: &str,
        password: &str,
        server_url: Option<String>,
    ) -> Result<String, String>;
    async fn remove_user(&self, user: &str) -> Result<(), String>;
    /// The user's collections, freshly synced.
    async fn collections(&self, user: &str) -> Vec<CollectionEntry>;
    /// Where the user's sync stands.
    async fn sync_status(&self, user: &str) -> SyncStatus;
    fn has_ssl(&self) -> bool;
    /// macOS/Windows clients need TLS: show the "Setup SSL" button when it isn't set up.
    fn needs_ssl(&self) -> bool;
    /// Generate and trust a certificate, then switch to HTTPS.
    async fn certgen(&self) -> Result<(), String>;
    /// Exit the process (shortly, after the response went out).
    fn shutdown(&self);
}

/// A collection, as listed in the web UI.
#[derive(Clone, Debug)]
pub struct CollectionEntry {
    /// The type, as a heading ("Calendars", ...).
    pub label: String,
    pub name: String,
    /// The DAV id (last path segment).
    pub id: String,
    /// Still being fetched for the first time.
    pub syncing: bool,
}

/// Where a user's sync stands.
#[derive(Clone, Debug, Default)]
pub struct SyncStatus {
    /// A sync finished (successfully or not) since startup.
    pub synced_once: bool,
    /// Collections still being fetched for the first time.
    pub syncing_collections: usize,
    /// The error of the last sync, if it failed.
    pub error: Option<String>,
}

impl SyncStatus {
    /// The account's data isn't fully there yet.
    pub fn initial_sync(&self) -> bool {
        (!self.synced_once && self.error.is_none()) || self.syncing_collections > 0
    }
}

/// Web UI configuration.
#[derive(Clone, Debug)]
pub struct WebConfig {
    /// Host names the UI answers to (besides loopback names).
    pub allowed_hosts: Vec<String>,
    /// Base URL of the DAV server for the collection links (`ETESYNC_DAV_URL`, default `/`).
    pub dav_base_url: String,
    pub version: String,
}

#[derive(Clone)]
struct AppState {
    backend: Arc<dyn Backend>,
    config: Arc<WebConfig>,
    key: Key,
    templates: Arc<Environment<'static>>,
}

impl FromRef<AppState> for Key {
    fn from_ref(s: &AppState) -> Key {
        s.key.clone()
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Session {
    #[serde(default)]
    user: Option<String>,
    csrf: String,
}

const SESSION_COOKIE: &str = "etesync_dav_session";

fn random_token() -> String {
    use rand::RngExt;
    let bytes: [u8; 24] = rand::rng().random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn load_session(jar: &SignedCookieJar) -> Option<Session> {
    jar.get(SESSION_COOKIE)
        .and_then(|c| serde_json::from_str(c.value()).ok())
}

fn store_session(jar: SignedCookieJar, session: &Session) -> SignedCookieJar {
    let mut c = Cookie::new(
        SESSION_COOKIE,
        serde_json::to_string(session).unwrap_or_default(),
    );
    c.set_http_only(true);
    c.set_same_site(SameSite::Lax);
    c.set_path("/");
    jar.add(c)
}

/// The session, creating one (with a CSRF token) if needed.
fn session_of(jar: SignedCookieJar) -> (SignedCookieJar, Session) {
    match load_session(&jar) {
        Some(s) => (jar, s),
        None => {
            let s = Session {
                user: None,
                csrf: random_token(),
            };
            (store_session(jar, &s), s)
        }
    }
}

fn templates() -> Environment<'static> {
    let mut env = Environment::new();
    for (name, src) in [
        ("base.html", include_str!("../templates/base.html")),
        ("icons.html", include_str!("../templates/icons.html")),
        ("index.html", include_str!("../templates/index.html")),
        (
            "user_index.html",
            include_str!("../templates/user_index.html"),
        ),
        ("login.html", include_str!("../templates/login.html")),
        ("add_user.html", include_str!("../templates/add_user.html")),
        (
            "shutdown_success.html",
            include_str!("../templates/shutdown_success.html"),
        ),
    ] {
        env.add_template(name, src).expect("valid template");
    }
    env
}

/// The web UI router (serves `/.web` and everything below it).
pub fn router(backend: Arc<dyn Backend>, config: WebConfig) -> Router {
    let state = AppState {
        backend,
        config: Arc::new(config),
        key: Key::generate(),
        templates: Arc::new(templates()),
    };
    Router::new()
        .route("/.web/", get(account_list))
        .route("/.web", get(|| async { Redirect::permanent("/.web/") }))
        .route("/.web/user/{user}", get(user_index))
        .route("/.web/login/", get(login_page).post(login_submit))
        .route("/.web/logout/", post(logout))
        .route("/.web/shutdown/", post(shutdown))
        .route("/.web/shutdown/success/", get(shutdown_success))
        .route(
            "/.web/certgen/",
            get(|| async { Redirect::to("/.web/") }).post(certgen),
        )
        .route("/.web/add/", get(add_page).post(add_submit))
        .route("/.web/remove_user/", post(remove_user))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Host check, Origin check for POSTs, and security headers on every response.
async fn guard(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !host_allowed(&host, &state.config.allowed_hosts) {
        return with_security_headers((StatusCode::BAD_REQUEST, "Bad Request").into_response());
    }
    if req.method() == axum::http::Method::POST
        && let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|o| o.to_str().ok())
    {
        let origin_host = origin.split("://").nth(1).unwrap_or("");
        if origin != "null" && !origin_host.eq_ignore_ascii_case(&host) {
            return with_security_headers(
                (StatusCode::FORBIDDEN, "Cross-origin request refused").into_response(),
            );
        }
    }
    with_security_headers(next.run(req).await)
}

fn with_security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert("X-Frame-Options", HeaderValue::from_static("DENY"));
    h.insert(
        "Content-Security-Policy",
        HeaderValue::from_static("frame-ancestors 'none'"),
    );
    h.insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("Referrer-Policy", HeaderValue::from_static("same-origin"));
    resp
}

/// Host header (without port) must be one we listen as, or a loopback name.
fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':')
            .map(|(h, p)| {
                if p.chars().all(|c| c.is_ascii_digit()) {
                    h
                } else {
                    host
                }
            })
            .unwrap_or(host)
    };
    let name = name.to_ascii_lowercase();
    ["localhost", "127.0.0.1", "::1"].contains(&name.as_str())
        || allowed.iter().any(|a| a.eq_ignore_ascii_case(&name))
}

fn render(state: &AppState, name: &str, ctx: minijinja::Value) -> Response {
    match state
        .templates
        .get_template(name)
        .and_then(|t| t.render(ctx))
    {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("rendering {name}: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "template error").into_response()
        }
    }
}

fn urls(user: Option<&str>) -> minijinja::Value {
    // Our own paths: escaped by hand, keeping `/` (minijinja escapes it as `&#x2f;`).
    let safe = |p: &str| minijinja::Value::from_safe_string(escape_keep_slash(p));
    context! {
        shutdown => safe("/.web/shutdown/"),
        logout => safe("/.web/logout/"),
        certgen => safe("/.web/certgen/"),
        add_user => safe("/.web/add/"),
        user_index => safe(&user.map(|u| format!("/.web/user/{u}")).unwrap_or_default()),
        home => safe("/.web/"),
        remove_user => safe("/.web/remove_user/"),
    }
}

/// Redirect to login (or to "add account" when there are no accounts yet).
async fn need_login(state: &AppState) -> Response {
    if state.backend.users().await.is_empty() {
        Redirect::to("/.web/add/").into_response()
    } else {
        Redirect::to("/.web/login/").into_response()
    }
}

/// HTML-escape, leaving `/` alone (for URLs shown in pages).
fn escape_keep_slash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

fn csrf_ok(session: &Session, form: &HashMap<String, String>) -> bool {
    let sent = form.get("csrf_token").map(String::as_str).unwrap_or("");
    !session.csrf.is_empty()
        && sent.len() == session.csrf.len()
        && sent
            .bytes()
            .zip(session.csrf.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// The logged-in user, if still an account on this instance.
async fn current_user(state: &AppState, session: &Session) -> Option<String> {
    let user = session.user.clone()?;
    state.backend.dav_password(&user).await.map(|_| user)
}

async fn account_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: SignedCookieJar,
) -> Response {
    let (jar, session) = session_of(jar);
    let Some(user) = current_user(&state, &session).await else {
        return (jar, need_login(&state).await).into_response();
    };
    let password = state.backend.dav_password(&user).await.unwrap_or_default();
    let scheme = if state.backend.has_ssl() {
        "https"
    } else {
        "http"
    };
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost:37358");
    let status = state.backend.sync_status(&user).await;
    let page = render(
        &state,
        "index.html",
        context! {
            version => &state.config.version, csrf => &session.csrf, logged_in_user => &user, urls => urls(Some(&user)),
            username => &user, password => password, osx_ssl_warning => state.backend.needs_ssl(),
            server_url => format!("{scheme}://{host}/{user}/"),
            initial_sync => status.initial_sync(), sync_error => status.error,
        },
    );
    (jar, page).into_response()
}

async fn user_index(
    State(state): State<AppState>,
    Path(user): Path<String>,
    jar: SignedCookieJar,
) -> Response {
    let (jar, session) = session_of(jar);
    let Some(me) = current_user(&state, &session).await else {
        return (jar, need_login(&state).await).into_response();
    };
    if me != user {
        return (jar, Redirect::to(&format!("/.web/user/{me}"))).into_response();
    }
    let mut grouped: Vec<(String, Vec<minijinja::Value>)> = Vec::new();
    let collections = state.backend.collections(&me).await;
    let status = state.backend.sync_status(&me).await;
    for c in collections {
        let href = minijinja::Value::from_safe_string(escape_keep_slash(&format!(
            "{}{}/{}/",
            state.config.dav_base_url, me, c.id
        )));
        let entry = context! { name => c.name, uid => c.id, href => href, syncing => c.syncing };
        match grouped.iter_mut().find(|(l, _)| *l == c.label) {
            Some((_, v)) => v.push(entry),
            None => grouped.push((c.label, vec![entry])),
        }
    }
    let base = format!("{}{}/", state.config.dav_base_url, me);
    let page = render(
        &state,
        "user_index.html",
        context! { version => &state.config.version, csrf => &session.csrf, logged_in_user => &me, urls => urls(Some(&me)), collections => grouped, BASE_URL => base, initial_sync => status.initial_sync(), sync_error => status.error },
    );
    (jar, page).into_response()
}

async fn login_page(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let (jar, session) = session_of(jar);
    if current_user(&state, &session).await.is_some() {
        return (jar, Redirect::to("/.web/")).into_response();
    }
    let page = render(
        &state,
        "login.html",
        context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None), form_username => "" },
    );
    (jar, page).into_response()
}

async fn login_submit(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (jar, session) = session_of(jar);
    let username = form
        .get("username")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let password = form.get("login_password").cloned().unwrap_or_default();
    let error = if !csrf_ok(&session, &form) {
        Some(
            "The CSRF token is missing or invalid. Please reload the page and try again."
                .to_owned(),
        )
    } else if username.is_empty() || password.is_empty() {
        Some("Username and password are required.".to_owned())
    } else if state.backend.dav_password(&username).await.is_none() {
        Some("This account hasn't been added to etesync-dav yet: add it first.".to_owned())
    } else {
        state.backend.check_login(&username, &password).await.err()
    };
    match error {
        None => {
            // New session (and CSRF token) on login.
            let new = Session {
                user: Some(username),
                csrf: random_token(),
            };
            (store_session(jar, &new), Redirect::to("/.web/")).into_response()
        }
        Some(e) => {
            let page = render(
                &state,
                "login.html",
                context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None), form_username => username, errors => e },
            );
            (jar, page).into_response()
        }
    }
}

async fn logout(jar: SignedCookieJar, Form(form): Form<HashMap<String, String>>) -> Response {
    let (jar, session) = session_of(jar);
    if !csrf_ok(&session, &form) {
        return (jar, Redirect::to("/.web/login/")).into_response();
    }
    let new = Session {
        user: None,
        csrf: random_token(),
    };
    (store_session(jar, &new), Redirect::to("/.web/login/")).into_response()
}

async fn shutdown(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (jar, session) = session_of(jar);
    if current_user(&state, &session).await.is_none() {
        return (jar, need_login(&state).await).into_response();
    }
    if !csrf_ok(&session, &form) {
        return (jar, Redirect::to("/.web/")).into_response();
    }
    state.backend.shutdown();
    let page = render(
        &state,
        "shutdown_success.html",
        context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None) },
    );
    (jar, page).into_response()
}

async fn shutdown_success(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let (jar, session) = session_of(jar);
    if current_user(&state, &session).await.is_none() {
        return (jar, need_login(&state).await).into_response();
    }
    let page = render(
        &state,
        "shutdown_success.html",
        context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None) },
    );
    (jar, page).into_response()
}

async fn certgen(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (jar, session) = session_of(jar);
    if current_user(&state, &session).await.is_none() {
        return (jar, need_login(&state).await).into_response();
    }
    if !csrf_ok(&session, &form) {
        return (jar, Redirect::to("/.web/")).into_response();
    }
    match state.backend.certgen().await {
        Ok(()) => (
            jar,
            Html("<p>HTTPS is now enabled. Reload this page using <code>https://</code>.</p>"),
        )
            .into_response(),
        Err(e) => (
            jar,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Setting up SSL failed: {e}"),
            ),
        )
            .into_response(),
    }
}

async fn add_page(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let (jar, session) = session_of(jar);
    let page = render(
        &state,
        "add_user.html",
        context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None), form_username => "", form_server_url => "" },
    );
    (jar, page).into_response()
}

async fn add_submit(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (jar, session) = session_of(jar);
    let username = form
        .get("username")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let password = form.get("login_password").cloned().unwrap_or_default();
    let server_url = form
        .get("server_url")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let error = if !csrf_ok(&session, &form) {
        Some(
            "The CSRF token is missing or invalid. Please reload the page and try again."
                .to_owned(),
        )
    } else if username.is_empty() || password.is_empty() {
        Some("Username and password are required.".to_owned())
    } else if server_url
        .as_deref()
        .is_some_and(|u| !(u.starts_with("http://") || u.starts_with("https://")))
    {
        Some("Invalid server URL.".to_owned())
    } else {
        state
            .backend
            .add_user(&username, &password, server_url.clone())
            .await
            .err()
    };
    match error {
        // The etebase password was just verified by logging in: log in to the UI too.
        None => {
            let new = Session {
                user: Some(username),
                csrf: random_token(),
            };
            (store_session(jar, &new), Redirect::to("/.web/")).into_response()
        }
        Some(e) => {
            let page = render(
                &state,
                "add_user.html",
                context! { version => &state.config.version, csrf => &session.csrf, urls => urls(None), form_username => username, form_server_url => server_url.unwrap_or_default(), errors => e },
            );
            (jar, page).into_response()
        }
    }
}

async fn remove_user(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (jar, session) = session_of(jar);
    let Some(me) = current_user(&state, &session).await else {
        return (jar, need_login(&state).await).into_response();
    };
    if !csrf_ok(&session, &form) {
        return (jar, Redirect::to("/.web/")).into_response();
    }
    // Only the logged-in account can be removed.
    if form.get("username").map(String::as_str) != Some(me.as_str()) {
        return (
            jar,
            (
                StatusCode::FORBIDDEN,
                "You can only remove your own account.",
            ),
        )
            .into_response();
    }
    if let Err(e) = state.backend.remove_user(&me).await {
        tracing::warn!("removing {me} failed: {e}");
    }
    let new = Session {
        user: None,
        csrf: random_token(),
    };
    (store_session(jar, &new), need_login(&state).await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let allowed = vec!["dav.example.com".to_owned()];
        assert!(host_allowed("localhost:37358", &allowed));
        assert!(host_allowed("127.0.0.1:1234", &allowed));
        assert!(host_allowed("[::1]:37358", &allowed));
        assert!(host_allowed("dav.example.com", &allowed));
        assert!(!host_allowed("evil.example.com", &allowed));
        assert!(!host_allowed("localhost.evil.com:80", &allowed));
    }

    #[test]
    fn templates_render() {
        let env = templates();
        for name in [
            "index.html",
            "user_index.html",
            "login.html",
            "add_user.html",
            "shutdown_success.html",
        ] {
            let out = env
                .get_template(name)
                .unwrap()
                .render(context! { version => "x", csrf => "tok", urls => urls(Some("u")), collections => Vec::<(String, Vec<minijinja::Value>)>::new(), username => "u", password => "p" })
                .unwrap();
            assert!(out.contains("EteSync"), "{name}");
        }
    }

    #[test]
    fn csrf_comparison() {
        let s = Session {
            user: None,
            csrf: "abc".into(),
        };
        let mut f = HashMap::new();
        assert!(!csrf_ok(&s, &f));
        f.insert("csrf_token".into(), "abd".into());
        assert!(!csrf_ok(&s, &f));
        f.insert("csrf_token".into(), "abc".into());
        assert!(csrf_ok(&s, &f));
    }
}
