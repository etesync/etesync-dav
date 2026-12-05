//! Change detection: sync-collection (RFC 6578), sync-token, getctag.
//! Ported from Radicale's test_report_sync_collection_* / test_propfind_sync_token, plus changes
//! made on the etebase server by other devices.

use etesync_dav_tests::fixtures::radicale;
use etesync_dav_tests::*;

use crate::common::*;

const LEGACY_NO_SYNC: &str = "sync-collection is not implemented (sync token is always empty)";

/// Run a sync-collection report. Returns (new token, href → 200|404). `None` token = initial.
/// A rejected token (403/409 valid-sync-token) returns `None`.
async fn sync(
    user: &TestUser,
    col: &str,
    token: Option<&str>,
) -> Option<(String, Vec<(String, u16)>)> {
    let resp = user
        .dav
        .report(&user.col_path(col), "1", &sync_collection_body(token))
        .await;
    if resp.status == 403 || resp.status == 409 {
        assert!(resp.body.contains("valid-sync-token"), "{}", resp.body);
        return None;
    }
    let ms = resp.multistatus();
    let token = ms.sync_token.clone().unwrap_or_default();
    assert!(
        !token.is_empty(),
        "sync-collection response without sync-token:\n{}",
        resp.body
    );
    let entries = ms
        .responses
        .iter()
        .map(|r| {
            let status = match r.status {
                Some(s) => s,
                None => {
                    assert!(!r.expect_prop(NS_DAV, "getetag").text.is_empty());
                    200
                }
            };
            assert!(status == 200 || status == 404, "unexpected status {status}");
            (etesync_dav_tests::dav::normalize_href(&r.href), status)
        })
        .collect();
    Some((token, entries))
}

/// Radicale test_report_sync_collection_no_change.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_no_change() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, entries) = sync(&user, &col, None).await.unwrap();
        assert_eq!(entries, [(path.clone(), 200)]);
        let (token2, entries) = sync(&user, &col, Some(&token)).await.unwrap();
        assert_eq!(token, token2);
        assert!(entries.is_empty(), "{entries:?}");
    })
    .await;
}

/// Radicale test_report_sync_collection_add.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_add() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, entries) = sync(&user, &col, None).await.unwrap();
        assert!(entries.is_empty());
        let path = user.item_path(&col, "event.ics");
        put_ok(&user, &path, &radicale("event1.ics")).await;
        let (_, entries) = sync(&user, &col, Some(&token)).await.unwrap();
        assert_eq!(entries, [(path, 200)]);
    })
    .await;
}

/// Radicale test_report_sync_collection_delete.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_delete() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, _) = sync(&user, &col, None).await.unwrap();
        user.dav.delete(&path).await.expect_success();
        let (_, entries) = sync(&user, &col, Some(&token)).await.unwrap();
        assert_eq!(entries, [(path.clone(), 404)]);
    })
    .await;
}

/// Radicale test_report_sync_collection_create_delete.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_create_delete() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, _) = sync(&user, &col, None).await.unwrap();
        let path = user.item_path(&col, "event.ics");
        put_ok(&user, &path, &radicale("event1.ics")).await;
        user.dav.delete(&path).await.expect_success();
        let (_, entries) = sync(&user, &col, Some(&token)).await.unwrap();
        // RFC 6578 allows omitting items created and deleted between syncs; Radicale reports 404.
        assert!(
            entries.is_empty() || entries == [(path.clone(), 404)],
            "{entries:?}"
        );
    })
    .await;
}

/// Radicale test_report_sync_collection_modify_undo.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_modify_undo() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, _) = sync(&user, &col, None).await.unwrap();
        put_ok(&user, &path, &radicale("event1_modified.ics")).await;
        put_ok(&user, &path, &radicale("event1.ics")).await;
        let (_, entries) = sync(&user, &col, Some(&token)).await.unwrap();
        assert_eq!(entries, [(path.clone(), 200)]);
    })
    .await;
}

/// Radicale test_report_sync_collection_invalid_sync_token.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_invalid_token() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    legacy_bug(LEGACY_NO_SYNC, async {
        assert!(
            sync(&user, &col, Some("http://radicale.org/ns/sync/INVALID"))
                .await
                .is_none()
        );
    })
    .await;
}

/// Changes made by other devices (directly on etebase) show up in sync-collection.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_sees_remote_changes() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    legacy_bug(LEGACY_NO_SYNC, async {
        let (token, _) = sync(&user, &col, None).await.unwrap();
        user.session
            .create_item(&col, "remote-1", &simple_event("remote-1", "Remote"))
            .await
            .unwrap();
        let entries = eventually("remote item in sync-collection", SYNC_TIMEOUT, || async {
            let (_, entries) = sync(&user, &col, Some(&token)).await?;
            (!entries.is_empty()).then_some(entries)
        })
        .await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, 200);
        let (token2, _) = sync(&user, &col, Some(&token)).await.unwrap();
        user.session.delete_item(&col, "remote-1").await.unwrap();
        let entries = eventually("remote delete in sync-collection", SYNC_TIMEOUT, || async {
            let (_, entries) = sync(&user, &col, Some(&token2)).await?;
            (!entries.is_empty()).then_some(entries)
        })
        .await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, 404);
    })
    .await;
}

async fn sync_token_prop(user: &TestUser, col: &str) -> Option<String> {
    let path = user.col_path(col);
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_DAV, "sync-token")])
        .await
        .multistatus();
    ms.expect_response(&path)
        .prop(NS_DAV, "sync-token")
        .map(|p| p.text.clone())
        .filter(|t| !t.is_empty())
}

/// Radicale test_propfind_sync_token / test_propfind_same_as_sync_collection_sync_token.
#[tokio::test(flavor = "multi_thread")]
async fn propfind_sync_token_changes_and_matches_report() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    legacy_bug(LEGACY_NO_SYNC, async {
        let t1 = sync_token_prop(&user, &col).await.expect("sync-token");
        let (report_token, _) = sync(&user, &col, None).await.unwrap();
        assert_eq!(t1, report_token);
        put_ok(
            &user,
            &user.item_path(&col, "event.ics"),
            &radicale("event1.ics"),
        )
        .await;
        let t2 = sync_token_prop(&user, &col).await.expect("sync-token");
        assert_ne!(t1, t2);
    })
    .await;
}

async fn ctag(user: &TestUser, col: &str) -> String {
    let path = user.col_path(col);
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_CS, "getctag")])
        .await
        .multistatus();
    ms.expect_response(&path)
        .expect_prop(NS_CS, "getctag")
        .text
        .clone()
}

/// getctag changes immediately when the collection changes through DAV (clients that poll ctag
/// - e.g. older Apple clients and Thunderbird - otherwise miss their own and others' changes).
#[tokio::test(flavor = "multi_thread")]
async fn ctag_changes_on_local_changes() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let c0 = ctag(&user, &col).await;
    let path = user.item_path(&col, "event.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    {
        let c1 = ctag(&user, &col).await;
        assert_ne!(c0, c1, "ctag must change after PUT");
        put_ok(&user, &path, &radicale("event1_modified.ics")).await;
        let c2 = ctag(&user, &col).await;
        assert_ne!(c1, c2, "ctag must change after update");
        user.dav.delete(&path).await.expect_success();
        let c3 = ctag(&user, &col).await;
        assert_ne!(c2, c3, "ctag must change after DELETE");
    }
}

/// getctag changes (eventually) when another device changes the collection.
#[tokio::test(flavor = "multi_thread")]
async fn ctag_changes_on_remote_changes() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let c0 = ctag(&user, &col).await;
    user.session
        .create_item(&col, "remote-ctag", &simple_event("remote-ctag", "R"))
        .await
        .unwrap();
    eventually("ctag change after remote create", SYNC_TIMEOUT, || async {
        (ctag(&user, &col).await != c0).then_some(())
    })
    .await;
}

/// getctag is stable while nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn ctag_stable_without_changes() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    put_ok(
        &user,
        &user.item_path(&col, "event.ics"),
        &radicale("event1.ics"),
    )
    .await;
    // Let the push settle.
    eventually("pushed", SYNC_TIMEOUT, || async {
        (!user.session.live_items(&col).await.ok()?.is_empty()).then_some(())
    })
    .await;
    let c1 = eventually("ctag settles", SYNC_TIMEOUT, || async {
        let a = ctag(&user, &col).await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let b = ctag(&user, &col).await;
        (a == b).then_some(a)
    })
    .await;
    for _ in 0..3 {
        assert_eq!(ctag(&user, &col).await, c1);
    }
}
