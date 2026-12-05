//! Authentication and authorisation.

use etesync_dav_tests::*;

use crate::common::*;

/// Radicale test_authentication: unauthenticated requests get a Basic challenge.
#[tokio::test(flavor = "multi_thread")]
async fn unauthenticated_requests_are_challenged() {
    let env = env().await;
    let user = env.new_user().await;
    let anon = user.instance.anonymous();
    for (method, path) in [
        ("PROPFIND", user.home()),
        ("PROPFIND", user.col_path(&user.calendar())),
        ("GET", user.item_path(&user.calendar(), "x.ics")),
        ("PUT", user.item_path(&user.calendar(), "x.ics")),
        ("DELETE", user.item_path(&user.calendar(), "x.ics")),
        ("REPORT", user.col_path(&user.calendar())),
    ] {
        let mut req = anon.request(method, &path);
        if method == "PUT" {
            req = req
                .header("Content-Type", "text/calendar")
                .body(&simple_event("x", "x"));
        }
        let resp = req.send().await;
        assert_eq!(resp.status, 401, "{method} {path} without auth");
        let challenge = resp.header("www-authenticate").unwrap_or_default();
        assert!(
            challenge.to_ascii_lowercase().starts_with("basic"),
            "challenge: {challenge:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let bad = user.dav.with_auth(Some((&user.username, "wrong-password")));
    assert_eq!(
        bad.propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        401
    );
    // The etebase account password is not the DAV password.
    let etebase_pw = user.dav.with_auth(Some((&user.username, &user.password)));
    assert_eq!(
        etebase_pw
            .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_user_is_rejected() {
    let env = env().await;
    let nobody = env
        .instance()
        .await
        .anonymous()
        .with_auth(Some(("nobody_here", "whatever")));
    assert_eq!(
        nobody
            .propfind_props("/nobody_here/", "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        401
    );
}

/// A user can't see or touch another user's data, even knowing the paths.
#[tokio::test(flavor = "multi_thread")]
async fn cannot_access_other_users_data() {
    let env = env().await;
    let inst = env.instance().await;
    let alice = inst.new_user().await;
    let bob = inst.new_user().await;
    let col = alice.calendar();
    let item = alice.item_path(&col, "secret.ics");
    put_ok(&alice, &item, &simple_event("secret", "Secret")).await;
    legacy_flaky(LEGACY_MULTI_USER_RACE, async {
        for path in [alice.home(), alice.col_path(&col), item.clone()] {
            let resp = bob
                .dav
                .propfind_props(&path, "0", &[(NS_DAV, "resourcetype")])
                .await;
            assert!(
                resp.status == 403 || resp.status == 404,
                "PROPFIND {path} as bob: {}",
                resp.status
            );
        }
        let get = bob.dav.get(&item).await;
        assert!(
            get.status == 403 || get.status == 404 || get.status == 500,
            "GET as bob: {}",
            get.status
        );
        assert!(!get.body.contains("Secret"));
        let put = bob
            .dav
            .put(
                &alice.item_path(&col, "evil.ics"),
                &simple_event("evil", "Evil"),
            )
            .await;
        assert!(
            put.status == 403 || put.status == 404,
            "PUT as bob: {}",
            put.status
        );
        let del = bob.dav.delete(&item).await;
        assert!(
            del.status == 403 || del.status == 404,
            "DELETE as bob: {}",
            del.status
        );
        // Still there for alice.
        fetch(&alice, &item).await;
        let report = bob
            .dav
            .report(&alice.col_path(&col), "1", &calendar_query_etag(&[]))
            .await;
        assert!(
            report.status == 403 || report.status == 404,
            "REPORT as bob: {}",
            report.status
        );
    })
    .await;
}

/// Bob also can't address alice's collection under his own home.
#[tokio::test(flavor = "multi_thread")]
async fn cannot_access_other_users_collection_via_own_home() {
    let env = env().await;
    let inst = env.instance().await;
    let alice = inst.new_user().await;
    let bob = inst.new_user().await;
    let col = alice.calendar();
    put_ok(
        &alice,
        &alice.item_path(&col, "secret.ics"),
        &simple_event("secret", "Secret"),
    )
    .await;
    let path = bob.col_path(&col);
    legacy_bug(
        "missing collection under own home raises (500) instead of 404",
        async {
            let resp = bob
                .dav
                .propfind_props(&path, "1", &[(NS_DAV, "getetag")])
                .await;
            assert_eq!(resp.status, 404, "{}", resp.body);
        },
    )
    .await;
    let get = bob.dav.get(&bob.item_path(&col, "secret.ics")).await;
    assert!(!get.body.contains("Secret"));
}
