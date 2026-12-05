//! The management web UI at `/.web/`: add an account, log in, see the DAV password and the
//! collection URLs. Tests drive it like a browser (cookies, CSRF tokens, redirects).

use etesync_dav_tests::*;

struct Browser {
    base: String,
    client: reqwest::Client,
}

struct Page {
    status: u16,
    url: String,
    body: String,
}

impl Browser {
    fn new(inst: &DavInstance) -> Self {
        let client = reqwest::Client::builder()
            .cookie_store(true)
            .build()
            .unwrap();
        Browser {
            base: inst.url.clone(),
            client,
        }
    }
    async fn get(&self, path: &str) -> Page {
        let resp = self
            .client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap();
        Page {
            status: resp.status().as_u16(),
            url: resp.url().path().to_owned(),
            body: resp.text().await.unwrap(),
        }
    }
    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Page {
        let body: String = form
            .iter()
            .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let resp = self
            .client
            .post(format!("{}{path}", self.base))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap();
        Page {
            status: resp.status().as_u16(),
            url: resp.url().path().to_owned(),
            body: resp.text().await.unwrap(),
        }
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The CSRF token of the first form on the page.
fn csrf(body: &str) -> String {
    let i = body.find("csrf_token").expect("page has a csrf token");
    let rest = &body[i..];
    let v = rest.find("value=\"").expect("csrf value") + 7;
    rest[v..rest[v..].find('"').unwrap() + v].to_owned()
}

/// A user created with `manage add` (CLI), made visible to the web UI. The legacy UI caches the
/// user list on first use, so it needs a restart to see CLI-added users (see
/// `cli_added_user_visible_without_restart`).
async fn ui_user() -> TestUser {
    let env = env().await;
    let user = env.new_user().await;
    user.instance.restart().await;
    user.wait_synced().await;
    user
}

async fn login(b: &Browser, username: &str, password: &str) -> Page {
    let page = b.get("/.web/login/").await;
    let token = csrf(&page.body);
    b.post(
        "/.web/login/",
        &[
            ("csrf_token", &token),
            ("username", username),
            ("login_password", password),
        ],
    )
    .await
}

/// A fresh instance with no accounts sends you to the "add account" page.
#[tokio::test(flavor = "multi_thread")]
async fn no_users_redirects_to_add() {
    let env = env().await;
    let inst = env.instance().await;
    let b = Browser::new(&inst);
    let page = b.get("/.web/").await;
    assert_eq!(page.status, 200);
    assert_eq!(page.url, "/.web/add/");
    assert!(page.body.contains("csrf_token"));
    // The root URL also leads to the web UI.
    let page = b.get("/").await;
    assert_eq!(page.url, "/.web/add/");
}

/// Adding an account through the UI works end to end and shows the DAV credentials.
#[tokio::test(flavor = "multi_thread")]
async fn add_account_via_ui() {
    let env = env().await;
    let inst = env.instance().await;
    let (username, password, _) = env.etebase_user().await;
    let b = Browser::new(&inst);
    let page = b.get("/.web/add/").await;
    let token = csrf(&page.body);
    let page = b
        .post(
            "/.web/add/",
            &[
                ("csrf_token", &token),
                ("username", &username),
                ("login_password", &password),
                ("server_url", ""),
            ],
        )
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    // Added to the instance (and usable over DAV).
    let got = inst.manage(&["get", &username]).await.unwrap();
    let dav_password = etesync_dav_tests::env::parse_password(&got).unwrap();
    let dav = Dav::new(&inst.url, Some((&username, &dav_password)));
    assert_eq!(
        dav.propfind_props(&format!("/{username}/"), "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        207
    );
    // Adding the account logs you in (its password was just checked against the server).
    legacy_bug("adding an account through the UI doesn't log in", async {
        assert_eq!(page.url, "/.web/");
        assert!(page.body.contains(&dav_password), "{}", page.body);
    })
    .await;
    // Log in and see the credentials.
    let page = login(&b, &username, &password).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains(&username));
    assert!(
        page.body.contains(&dav_password),
        "account page must offer the DAV password"
    );
}

/// Logging in with the etebase password shows the account and its collections.
#[tokio::test(flavor = "multi_thread")]
async fn login_and_collection_list() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    let page = login(&b, &user.username, &user.password).await;
    assert_eq!(page.status, 200);
    assert_eq!(page.url, "/.web/");
    assert!(page.body.contains(&user.dav_password));
    let page = b.get(&format!("/.web/user/{}", user.username)).await;
    assert_eq!(page.status, 200);
    legacy_bug(
        "the collection list has no link back to the account page",
        async {
            assert!(page.body.contains("href=\"/.web/\""), "{}", page.body);
        },
    )
    .await;
    for c in &user.collections {
        assert!(
            page.body.contains(c.name.as_deref().unwrap()),
            "collection name missing"
        );
        assert!(
            page.body.contains(&user.col_path(&c.uid)),
            "collection URL missing"
        );
    }
}

/// Wrong password: not logged in.
#[tokio::test(flavor = "multi_thread")]
async fn login_wrong_password() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    let page = login(&b, &user.username, "wrong").await;
    assert!(!page.body.contains(&user.dav_password));
    let page = b.get("/.web/").await;
    assert_eq!(page.url, "/.web/login/");
}

/// Forms without a valid CSRF token are refused.
#[tokio::test(flavor = "multi_thread")]
async fn csrf_required() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    let page = b
        .post(
            "/.web/login/",
            &[
                ("username", &user.username),
                ("login_password", &user.password),
            ],
        )
        .await;
    assert!(!page.body.contains(&user.dav_password));
    let page = b.get("/.web/").await;
    assert_eq!(
        page.url, "/.web/login/",
        "must not be logged in without a CSRF token"
    );
}

/// Requests for another Host are refused (DNS-rebinding protection for the local admin UI).
#[tokio::test(flavor = "multi_thread")]
async fn foreign_host_header_refused() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = reqwest::Client::new()
        .get(format!("{}/.web/login/", user.instance.url))
        .header("Host", "evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
}

/// Logout ends the session.
#[tokio::test(flavor = "multi_thread")]
async fn logout() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    let page = login(&b, &user.username, &user.password).await;
    let token = csrf(&page.body);
    b.post("/.web/logout/", &[("csrf_token", &token)]).await;
    let page = b.get("/.web/").await;
    assert_eq!(page.url, "/.web/login/");
}

/// Accounts added with `manage add` while the server runs are usable in the web UI at once.
#[tokio::test(flavor = "multi_thread")]
async fn cli_added_user_visible_without_restart() {
    let env = env().await;
    let inst = env.instance().await;
    // Touch the UI first (as a user who has it open would).
    let b = Browser::new(&inst);
    b.get("/.web/").await;
    let user = inst.new_user().await;
    legacy_bug(
        "web UI caches the user list on first use; CLI-added users need a restart",
        async {
            let page = login(&b, &user.username, &user.password).await;
            assert_eq!(page.url, "/.web/");
            assert!(page.body.contains(&user.dav_password));
        },
    )
    .await;
}

/// Session cookies are HttpOnly and SameSite, and a tampered cookie is not a session.
#[tokio::test(flavor = "multi_thread")]
async fn session_cookie_hardening() {
    let user = ui_user().await;
    let base = &user.instance.url;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let page = client
        .get(format!("{base}/.web/login/"))
        .send()
        .await
        .unwrap();
    let pre_cookie = page
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let body = page.text().await.unwrap();
    let token = csrf(&body);
    let cookie_hdr = pre_cookie
        .iter()
        .map(|c| c.split(';').next().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("; ");
    let resp = client
        .post(format!("{base}/.web/login/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Cookie", &cookie_hdr)
        .body(format!(
            "csrf_token={}&username={}&login_password={}",
            urlencode(&token),
            user.username,
            urlencode(&user.password)
        ))
        .send()
        .await
        .unwrap();
    let cookies: Vec<String> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    assert!(!cookies.is_empty(), "login must set a session cookie");
    for c in &cookies {
        let lower = c.to_ascii_lowercase();
        assert!(
            lower.contains("httponly"),
            "session cookie not HttpOnly: {c}"
        );
    }
    {
        for c in &cookies {
            let lower = c.to_ascii_lowercase();
            assert!(
                lower.contains("samesite=lax") || lower.contains("samesite=strict"),
                "cookie without SameSite: {c}"
            );
        }
    }
    // Tampering with the cookie value invalidates the session.
    let session = cookies[0].split(';').next().unwrap().to_owned();
    let (name, value) = session.split_once('=').unwrap();
    let mut tampered: Vec<char> = value.chars().collect();
    let mid = tampered.len() / 2;
    tampered[mid] = if tampered[mid] == 'A' { 'B' } else { 'A' };
    let tampered: String = tampered.into_iter().collect();
    let resp = client
        .get(format!("{base}/.web/"))
        .header("Cookie", format!("{name}={tampered}"))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().is_redirection(),
        "tampered session accepted: {}",
        resp.status()
    );
    let text = resp.text().await.unwrap();
    assert!(!text.contains(&user.dav_password));
    // And the genuine one works (sanity).
    let resp = client
        .get(format!("{base}/.web/"))
        .header("Cookie", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
}

/// Pages can't be framed by other sites (clickjacking the "remove account" / "copy password"
/// buttons).
#[tokio::test(flavor = "multi_thread")]
async fn anti_framing_headers() {
    let user = ui_user().await;
    let resp = reqwest::Client::new()
        .get(format!("{}/.web/login/", user.instance.url))
        .send()
        .await
        .unwrap();
    let xfo = resp
        .headers()
        .get("x-frame-options")
        .map(|v| v.to_str().unwrap().to_ascii_lowercase());
    let csp = resp
        .headers()
        .get("content-security-policy")
        .map(|v| v.to_str().unwrap().to_ascii_lowercase());
    {
        assert!(
            matches!(xfo.as_deref(), Some("deny") | Some("sameorigin"))
                || csp
                    .as_deref()
                    .is_some_and(|c| c.contains("frame-ancestors 'none'")
                        || c.contains("frame-ancestors 'self'")),
            "x-frame-options={xfo:?} csp={csp:?}"
        );
    }
}

/// User input is escaped in pages (no reflected XSS via the username field).
#[tokio::test(flavor = "multi_thread")]
async fn no_reflected_xss() {
    let env = env().await;
    let inst = env.instance().await;
    let b = Browser::new(&inst);
    let payload = "<script>alert(1)</script>";
    for path in ["/.web/add/", "/.web/login/"] {
        let page = b.get(path).await;
        let token = csrf(&page.body);
        let page = b
            .post(
                path,
                &[
                    ("csrf_token", &token),
                    ("username", payload),
                    ("login_password", "x"),
                    ("server_url", ""),
                ],
            )
            .await;
        assert!(
            !page.body.contains(payload),
            "{path} reflects unescaped input"
        );
    }
}

/// Login doesn't redirect to arbitrary external URLs.
#[tokio::test(flavor = "multi_thread")]
async fn no_open_redirect() {
    let user = ui_user().await;
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let base = &user.instance.url;
    let page = client
        .get(format!("{base}/.web/login/?next=https://evil.example.com/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let token = csrf(&page);
    let resp = client
        .post(format!("{base}/.web/login/?next=https://evil.example.com/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!(
            "csrf_token={}&username={}&login_password={}",
            urlencode(&token),
            user.username,
            urlencode(&user.password)
        ))
        .send()
        .await
        .unwrap();
    if let Some(loc) = resp.headers().get("location") {
        let loc = loc.to_str().unwrap();
        assert!(!loc.contains("evil.example.com"), "open redirect to {loc}");
    }
}

/// Destructive actions need the CSRF token even with a valid session: shutdown, remove account
/// and certgen do nothing without it.
#[tokio::test(flavor = "multi_thread")]
async fn destructive_actions_need_csrf() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    login(&b, &user.username, &user.password).await;
    for path in ["/.web/shutdown/", "/.web/remove_user/", "/.web/certgen/"] {
        b.post(path, &[("username", &user.username)]).await;
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        // Server still up, user still there.
        let resp = user
            .dav
            .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
            .await;
        assert_eq!(resp.status, 207, "after POST {path} without CSRF token");
    }
    let got = user
        .instance
        .manage(&["get", &user.username])
        .await
        .unwrap();
    assert!(got.contains(&user.dav_password));
}

/// Cross-site form posts (foreign Origin) to the web UI are refused even with a token from a
/// stolen page (defence in depth: Origin check on top of CSRF tokens).
#[tokio::test(flavor = "multi_thread")]
async fn rejects_cross_origin_posts() {
    let user = ui_user().await;
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();
    let base = &user.instance.url;
    let page = client
        .get(format!("{base}/.web/login/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let token = csrf(&page);
    let resp = client
        .post(format!("{base}/.web/login/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Origin", "https://evil.example.com")
        .body(format!(
            "csrf_token={}&username={}&login_password={}",
            urlencode(&token),
            user.username,
            urlencode(&user.password)
        ))
        .send()
        .await
        .unwrap();
    let text = resp.text().await.unwrap();
    legacy_bug(
        "no Origin check on web UI form posts (CSRF token only)",
        async {
            assert!(
                !text.contains(&user.dav_password),
                "cross-origin login accepted"
            );
        },
    )
    .await;
}

/// The account page can remove the logged-in account: its credentials go, its DAV password stops
/// working, and you are logged out.
#[tokio::test(flavor = "multi_thread")]
async fn remove_own_account() {
    let user = ui_user().await;
    let b = Browser::new(&user.instance);
    let page = login(&b, &user.username, &user.password).await;
    assert_eq!(page.url, "/.web/");
    legacy_bug("the account page has no remove-account button", async {
        assert!(
            page.body.contains("action=\"/.web/remove_user/\""),
            "{}",
            page.body
        );
    })
    .await;
    let token = csrf(&page.body);
    {
        let page = b
            .post(
                "/.web/remove_user/",
                &[("csrf_token", &token), ("username", &user.username)],
            )
            .await;
        assert_eq!(page.status, 200, "{}", page.body);
        // Logged out.
        let page = b.get("/.web/").await;
        assert_ne!(page.url, "/.web/", "still logged in");
        assert!(!page.body.contains(&user.dav_password));
    }
    // Gone from the instance, and its DAV password no longer works.
    let (ok, out, _) = user.instance.manage_raw(&["list"]).await;
    assert!(ok);
    assert!(!out.contains(&user.username), "{out}");
    let resp = user
        .dav
        .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
        .await;
    assert_eq!(resp.status, 401);
}
