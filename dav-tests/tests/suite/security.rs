//! Security: authentication edge cases, cross-user isolation, path tricks, href smuggling, web UI
//! authorisation, and hostile XML. Every test here must pass on the Rust implementation with no
//! exceptions; legacy failures are documented with `legacy_bug`.

use base64::Engine;
use etesync_dav_tests::*;

use crate::common::*;

fn basic(user: &str, pass: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
    )
}

async fn propfind_with_auth(inst: &DavInstance, path: &str, authorization: Option<&str>) -> Resp {
    let dav = Dav::new(&inst.url, None);
    let mut req = dav
        .request("PROPFIND", path)
        .header("Depth", "1")
        .header("Content-Type", "application/xml")
        .body(&etesync_dav_tests::dav::propfind_body(&[(
            NS_DAV,
            "displayname",
        )]));
    if let Some(a) = authorization {
        req = req.header("Authorization", a);
    }
    req.send().await
}

/// Two users on one instance; alice has a secret event.
async fn two_users() -> (TestUser, TestUser, String) {
    let env = env().await;
    let inst = env.instance().await;
    let alice = inst.new_user().await;
    let bob = inst.new_user().await;
    let secret = alice.item_path(&alice.calendar(), "secret.ics");
    put_ok(
        &alice,
        &secret,
        &simple_event("alice-secret", "TOP SECRET alice"),
    )
    .await;
    (alice, bob, secret)
}

/// Bad, empty and malformed credentials never authenticate (and never crash).
#[tokio::test(flavor = "multi_thread")]
async fn bad_credentials_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let u = user.username.as_str();
    let p = user.dav_password.as_str();
    let home = user.home();
    let upper = u.to_uppercase();
    let cases: Vec<(String, String)> = vec![
        ("empty password".into(), basic(u, "")),
        ("empty user and password".into(), basic("", "")),
        ("empty user, right password".into(), basic("", p)),
        ("password prefix".into(), basic(u, &p[..p.len() - 1])),
        ("password with suffix".into(), basic(u, &format!("{p}x"))),
        (
            "password with trailing space".into(),
            basic(u, &format!("{p} ")),
        ),
        (
            "username with trailing space".into(),
            basic(&format!("{u} "), p),
        ),
        ("username with NUL".into(), basic(&format!("{u}\0"), p)),
        ("etebase password".into(), basic(u, &user.password)),
        ("uppercased username".into(), basic(&upper, p)),
        (
            "no colon".into(),
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(u)
            ),
        ),
        ("not base64".into(), "Basic !!!not-base64!!!".into()),
        ("empty basic".into(), "Basic ".into()),
        ("bearer".into(), format!("Bearer {p}")),
        (
            "password only".into(),
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!(":{p}"))
            ),
        ),
        ("lowercase scheme garbage".into(), "basic".into()),
    ];
    let mut server_errors = Vec::new();
    for (what, auth) in &cases {
        let resp = propfind_with_auth(&user.instance, &home, Some(auth)).await;
        // Never authenticated, never leaks.
        assert!(
            !(200..300).contains(&resp.status),
            "{what}: got {} (must not authenticate)\n{}",
            resp.status,
            resp.body
        );
        assert!(!resp.body.contains("My Calendar"), "{what}: leaked data");
        if resp.status >= 500 {
            server_errors.push(what.clone());
        } else {
            assert!(
                resp.status == 401 || resp.status == 403 || resp.status == 400,
                "{what}: got {}",
                resp.status
            );
        }
    }
    legacy_bug(
        "a Basic header without ':' crashes the request (500) instead of 401",
        async {
            assert!(
                server_errors.is_empty(),
                "server errors for: {server_errors:?}"
            );
        },
    )
    .await;
    // Sanity: the right credentials work.
    assert_eq!(
        propfind_with_auth(&user.instance, &home, Some(&basic(u, p)))
            .await
            .status,
        207
    );
}

/// Every method on another user's resources is refused and leaks nothing.
#[tokio::test(flavor = "multi_thread")]
async fn cross_user_all_methods() {
    let (alice, bob, secret) = two_users().await;
    let col = alice.col_path(&alice.calendar());
    let report = calendar_query_etag(&[]);
    let mkcal = r#"<?xml version="1.0"?><C:mkcalendar xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:set><D:prop><D:displayname>evil</D:displayname></D:prop></D:set></C:mkcalendar>"#;
    let proppatch = r#"<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:"><D:set><D:prop><D:displayname>pwned</D:displayname></D:prop></D:set></D:propertyupdate>"#;
    legacy_flaky(LEGACY_MULTI_USER_RACE, async {
        let attempts: Vec<(&str, String, Option<&str>)> = vec![
            ("GET", secret.clone(), None),
            ("HEAD", secret.clone(), None),
            ("PROPFIND", alice.home(), None),
            ("PROPFIND", col.clone(), None),
            ("PROPFIND", secret.clone(), None),
            ("REPORT", col.clone(), Some(report.as_str())),
            ("PUT", alice.item_path(&alice.calendar(), "evil.ics"), None),
            ("PUT", secret.clone(), None),
            ("DELETE", secret.clone(), None),
            ("DELETE", col.clone(), None),
            ("PROPPATCH", col.clone(), Some(proppatch)),
            ("MKCALENDAR", format!("{}evil/", alice.home()), Some(mkcal)),
            ("MKCOL", format!("{}evil2/", alice.home()), None),
            ("MOVE", secret.clone(), None),
            ("COPY", secret.clone(), None),
        ];
        for (method, path, body) in attempts {
            let mut req = bob.dav.request(method, &path).header("Depth", "1");
            if method == "PUT" {
                req = req
                    .header("Content-Type", "text/calendar")
                    .body(&simple_event("evil", "evil"));
            } else if let Some(b) = body {
                req = req.header("Content-Type", "application/xml").body(b);
            }
            if method == "MOVE" || method == "COPY" {
                req = req.header(
                    "Destination",
                    &format!(
                        "{}{}",
                        bob.instance.url,
                        bob.item_path(&bob.calendar(), "stolen.ics")
                    ),
                );
            }
            let resp = req.send().await;
            assert!(
                (400..500).contains(&resp.status) && resp.status != 400
                    || resp.status == 405
                    || resp.status == 501,
                "bob {method} {path}: {} (must be refused)\n{}",
                resp.status,
                resp.body
            );
            assert!(
                !resp.body.contains("TOP SECRET"),
                "bob {method} {path} leaked alice's data"
            );
        }
        // Alice's data is intact and unchanged.
        let (_, body) = fetch(&alice, &secret).await;
        assert!(body.contains("TOP SECRET alice"));
        assert_eq!(list_items(&alice, &alice.calendar()).await.len(), 1);
        let ms = alice
            .dav
            .propfind_props(
                &alice.col_path(&alice.calendar()),
                "0",
                &[(NS_DAV, "displayname")],
            )
            .await
            .multistatus();
        assert_eq!(
            ms.responses[0].expect_prop(NS_DAV, "displayname").text,
            "My Calendar"
        );
        // Nothing was smuggled into bob's account either.
        assert!(list_items(&bob, &bob.calendar()).await.is_empty());
    })
    .await;
}

/// Path tricks can't reach another user's data: dot segments, encoded dots and slashes, double
/// slashes.
#[tokio::test(flavor = "multi_thread")]
async fn path_traversal() {
    let (alice, bob, secret) = two_users().await;
    let a = &alice.username;
    let b = &bob.username;
    let col = alice.calendar();
    let paths = [
        format!("/{b}/../{a}/{col}/"),
        format!("/{b}/%2e%2e/{a}/{col}/"),
        format!("/{b}/%2E%2E/{a}/{col}/secret.ics"),
        format!("/{b}/..%2f{a}/{col}/"),
        format!("/{b}%2f..%2f{a}/{col}/"),
        format!("//{a}//{col}//"),
        format!("/{b}/{col}/../../{a}/{col}/secret.ics"),
        format!("/./{a}/{col}/secret.ics"),
    ];
    legacy_flaky(LEGACY_MULTI_USER_RACE, async {
        for path in &paths {
            for method in ["PROPFIND", "GET", "REPORT"] {
                let mut req = bob.dav.request(method, path).header("Depth", "1");
                if method != "GET" {
                    let body = if method == "REPORT" {
                        calendar_query_etag(&[])
                    } else {
                        etesync_dav_tests::dav::propfind_body(&[(NS_DAV, "getetag")])
                    };
                    req = req.header("Content-Type", "application/xml").body(&body);
                }
                let resp = req.send().await;
                assert!(
                    !resp.body.contains("TOP SECRET"),
                    "{method} {path} leaked alice's data: {}",
                    resp.status
                );
                assert!(
                    !resp.body.contains("secret.ics"),
                    "{method} {path} leaked alice's hrefs: {}",
                    resp.status
                );
            }
            let resp = bob
                .dav
                .request("PUT", path)
                .header("Content-Type", "text/calendar")
                .body(&simple_event("trav", "trav"))
                .send()
                .await;
            assert!(
                resp.status >= 300,
                "PUT via {path} succeeded ({})",
                resp.status
            );
        }
        let _ = secret;
        assert_eq!(list_items(&alice, &col).await.len(), 1);
    })
    .await;
}

/// A multiget on your own collection that lists another user's hrefs returns nothing of theirs.
#[tokio::test(flavor = "multi_thread")]
async fn multiget_href_smuggling() {
    let (alice, bob, secret) = two_users().await;
    let bob_col = bob.col_path(&bob.calendar());
    let absolute = format!("{}{}", alice.instance.url, secret);
    legacy_flaky(LEGACY_MULTI_USER_RACE, async {
        for href in [secret.clone(), absolute.clone()] {
            let resp = bob
                .dav
                .report(&bob_col, "1", &multiget_body(&href, &[&href]))
                .await;
            assert!(
                !resp.body.contains("TOP SECRET"),
                "multiget with {href} leaked alice's data:\n{}",
                resp.body
            );
        }
        // Same for sync-collection and calendar-query on a path pointing elsewhere.
        let resp = bob
            .dav
            .report(
                &alice.col_path(&alice.calendar()),
                "1",
                &sync_collection_body(None),
            )
            .await;
        assert!(
            !resp.body.contains("secret.ics"),
            "sync-collection leaked: {}",
            resp.body
        );
    })
    .await;
}

/// Unauthenticated requests reveal nothing (no user names, collections or data).
#[tokio::test(flavor = "multi_thread")]
async fn anonymous_learns_nothing() {
    let (alice, _bob, secret) = two_users().await;
    let anon = alice.instance.anonymous();
    for (method, path) in [
        ("PROPFIND", "/".to_owned()),
        ("PROPFIND", alice.home()),
        ("GET", secret.clone()),
        ("REPORT", alice.col_path(&alice.calendar())),
    ] {
        let mut req = anon.request(method, &path).header("Depth", "1");
        if method == "REPORT" {
            req = req
                .header("Content-Type", "application/xml")
                .body(&calendar_query_etag(&[]));
        }
        let resp = req.send().await;
        assert_eq!(resp.status, 401, "anonymous {method} {path}");
        assert!(
            !resp.body.contains(&alice.username) || method == "PROPFIND" && path == "/",
            "anonymous {method} {path} leaked the username"
        );
        assert!(!resp.body.contains("TOP SECRET"));
    }
}

/// Web UI pages that need a login don't work without one (and have no side effects).
#[tokio::test(flavor = "multi_thread")]
async fn webui_requires_login() {
    let env = env().await;
    let user = env.new_user().await;
    user.instance.restart().await;
    user.wait_synced().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let base = &user.instance.url;
    for path in [
        "/.web/",
        &format!("/.web/user/{}", user.username),
        "/.web/shutdown/success/",
    ] {
        let resp = client.get(format!("{base}{path}")).send().await.unwrap();
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap();
        assert!(
            status == 302 || status == 303 || status == 401,
            "GET {path}: {status}"
        );
        assert!(
            !body.contains(&user.dav_password),
            "GET {path} leaked the DAV password"
        );
    }
    for path in [
        "/.web/remove_user/",
        "/.web/shutdown/",
        "/.web/certgen/",
        "/.web/logout/",
    ] {
        let resp = client
            .post(format!("{base}{path}"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(format!("username={}", user.username))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        assert!(
            status == 302 || status == 303 || status == 400 || status == 401 || status == 403,
            "POST {path}: {status}"
        );
    }
    // Still alive, user still there.
    let got = user
        .instance
        .manage(&["get", &user.username])
        .await
        .unwrap();
    assert!(got.contains(&user.dav_password));
    assert_eq!(
        user.dav
            .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        207
    );
}

/// The web UI login needs the etebase account password; the DAV password doesn't work there,
/// and neither do empty passwords.
#[tokio::test(flavor = "multi_thread")]
async fn webui_login_needs_account_password() {
    let env = env().await;
    let user = env.new_user().await;
    user.instance.restart().await;
    user.wait_synced().await;
    for password in [user.dav_password.as_str(), "", " "] {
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
        let i = page.find("csrf_token").unwrap();
        let v = page[i..].find("value=\"").unwrap() + i + 7;
        let token = &page[v..page[v..].find('"').unwrap() + v];
        let body = format!(
            "csrf_token={token}&username={}&login_password={}",
            user.username,
            password.replace(' ', "+")
        );
        let resp = client
            .post(format!("{base}/.web/login/"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap();
        let text = resp.text().await.unwrap();
        assert!(
            !text.contains(&user.dav_password)
                || password == user.dav_password && !text.contains("Copy Password"),
            "login with {password:?} must fail"
        );
        let home = client.get(format!("{base}/.web/")).send().await.unwrap();
        assert_eq!(
            home.url().path(),
            "/.web/login/",
            "login with {password:?} must not create a session"
        );
    }
}

/// A logged-in web UI user can't see or remove another account on the same instance.
#[tokio::test(flavor = "multi_thread")]
async fn webui_cross_user() {
    let env = env().await;
    let inst = env.instance().await;
    let alice = inst.new_user().await;
    let bob = inst.new_user().await;
    inst.restart().await;
    alice.wait_synced().await;
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();
    let base = &inst.url;
    let csrf_of = |page: &str| {
        let i = page.find("csrf_token").unwrap();
        let v = page[i..].find("value=\"").unwrap() + i + 7;
        page[v..page[v..].find('"').unwrap() + v].to_owned()
    };
    let page = client
        .get(format!("{base}/.web/login/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let token = csrf_of(&page);
    let page = client
        .post(format!("{base}/.web/login/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!(
            "csrf_token={token}&username={}&login_password={}",
            bob.username, bob.password
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains(&bob.dav_password));
    assert!(
        !page.contains(&alice.dav_password),
        "bob sees alice's DAV password"
    );
    // Viewing alice's collection page.
    let resp = client
        .get(format!("{base}/.web/user/{}", alice.username))
        .send()
        .await
        .unwrap();
    let text = resp.text().await.unwrap();
    for c in &alice.collections {
        assert!(!text.contains(&c.uid), "bob sees alice's collections");
    }
    // Removing alice.
    let token = csrf_of(&page);
    client
        .post(format!("{base}/.web/remove_user/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!("csrf_token={token}&username={}", alice.username))
        .send()
        .await
        .unwrap();
    {
        let list = inst.manage(&["list"]).await.unwrap();
        assert!(
            list.lines().any(|l| l.trim() == alice.username),
            "bob removed alice!"
        );
    }
}

/// Hostile XML: external entities are not resolved and entity expansion bombs don't hang or
/// crash the server.
#[tokio::test(flavor = "multi_thread")]
async fn hostile_xml() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.col_path(&user.calendar());
    let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<D:propfind xmlns:D="DAV:"><D:prop><D:displayname>&xxe;</D:displayname></D:prop></D:propfind>"#;
    let resp = user.dav.propfind(&col, "0", xxe).await;
    assert!(
        !resp.body.contains("root:"),
        "XXE resolved a local file:\n{}",
        resp.body
    );
    let bomb = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [
 <!ENTITY lol "lol">
 <!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
 <!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">
 <!ENTITY lol4 "&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;">
 <!ENTITY lol5 "&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;">
 <!ENTITY lol6 "&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;">
 <!ENTITY lol7 "&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;">
 <!ENTITY lol8 "&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;">
 <!ENTITY lol9 "&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;">
]>
<D:propfind xmlns:D="DAV:"><D:prop><D:displayname>&lol9;</D:displayname></D:prop></D:propfind>"#;
    let started = std::time::Instant::now();
    let resp = user.dav.propfind(&col, "0", bomb).await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "entity bomb took {:?}",
        started.elapsed()
    );
    assert!(
        !(200..300).contains(&resp.status) || !resp.body.contains("lollollol"),
        "entity bomb was expanded"
    );
    legacy_bug("an entity bomb is refused with 500 instead of 400", async {
        assert!(resp.status < 500, "entity bomb: {}", resp.status);
    })
    .await;
    // Server still healthy.
    assert_eq!(
        user.dav
            .propfind_props(&col, "0", &[(NS_DAV, "displayname")])
            .await
            .status,
        207
    );
}

/// Usernames that could corrupt the credential files are rejected by `manage add`.
#[tokio::test(flavor = "multi_thread")]
async fn manage_rejects_dangerous_usernames() {
    let env = env().await;
    let inst = env.instance().await;
    let victim = inst.new_user().await;
    for bad in ["evil\nroot", "a:b", "", "../x"] {
        let (ok, _, _) = inst.manage_raw(&["add", bad, "--password", "x"]).await;
        assert!(!ok, "manage add accepted {bad:?}");
    }
    // Existing user unaffected.
    let got = inst.manage(&["get", &victim.username]).await.unwrap();
    assert!(got.contains(&victim.dav_password));
}

/// The data directory's credential files aren't world-readable.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn credential_files_not_world_readable() {
    use std::os::unix::fs::PermissionsExt;
    let env = env().await;
    let user = env.new_user().await;
    let dir = &user.instance.data_dir;
    let meta = std::fs::metadata(dir).unwrap();
    assert_eq!(
        meta.permissions().mode() & 0o077,
        0,
        "data dir {} is accessible by others",
        dir.display()
    );
    {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let mode = entry.metadata().unwrap().permissions().mode();
            assert_eq!(
                mode & 0o077,
                0,
                "{} has mode {:o}",
                entry.path().display(),
                mode & 0o777
            );
        }
    }
}

/// Removing an account leaves nothing of it behind: no file in the data directory still contains
/// its username, DAV password or stored session (cache rows are overwritten, not just unlinked),
/// and the stored session is logged out on the server (its auth token no longer works).
#[tokio::test(flavor = "multi_thread")]
async fn account_removal_leaves_no_trace() {
    let env = env().await;
    let user = env.new_user().await;
    let cal = user.calendar();
    put_ok(
        &user,
        &user.item_path(&cal, "secret.ics"),
        &simple_event("secret-1", "Secret"),
    )
    .await;
    user.wait_synced().await;
    let data_dir = user.instance.data_dir.clone();
    let creds = std::fs::read_to_string(data_dir.join("etesync_creds")).unwrap();
    let session = creds
        .split('"')
        .skip_while(|s| *s != "storedSession")
        .nth(2)
        .expect("stored session in etesync_creds")
        .to_owned();
    user.instance
        .manage(&["del", &user.username])
        .await
        .unwrap();

    let mut leftovers = Vec::new();
    let mut stack = vec![data_dir.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let contains =
                |needle: &str| bytes.windows(needle.len()).any(|w| w == needle.as_bytes());
            for (what, needle) in [
                ("username", user.username.as_str()),
                ("DAV password", user.dav_password.as_str()),
                ("stored session", session.as_str()),
            ] {
                if contains(needle) {
                    leftovers.push(format!("{} contains the {what}", path.display()));
                }
            }
        }
    }
    legacy_bug(
        "removed accounts' cache rows stay readable in the SQLite file (no secure_delete)",
        async {
            assert!(leftovers.is_empty(), "{leftovers:#?}");
        },
    )
    .await;

    let server = env.etebase_url.clone();
    let still_valid = tokio::task::spawn_blocking(move || {
        let client = etebase::Client::new("etesync-dav-tests", &server).unwrap();
        let account = etebase::Account::restore(client, &session, None).unwrap();
        account
            .collection_manager()
            .unwrap()
            .list("etebase.vevent", None)
            .is_ok()
    })
    .await
    .unwrap();
    legacy_bug(
        "removing an account doesn't log its session out on the server",
        async {
            assert!(!still_valid, "the removed account's auth token still works");
        },
    )
    .await;
}
