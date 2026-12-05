//! Concurrency: parallel requests (clients like DAVx5 and Thunderbird sync several collections at
//! once) while background sync runs. No request may fail with a server error.
//!
//! These guard against the legacy implementation's "database is locked" failures (its sync
//! thread holds SQLite transactions across network calls). On legacy they are tolerated as
//! flaky; on the Rust implementation they must always pass.

use std::sync::Arc;

use etesync_dav_tests::*;

use crate::common::*;

const LEGACY_DB_LOCKED: &str =
    "concurrent requests + background sync hit \"database is locked\" in the legacy SQLite cache";

/// Many parallel writes and reads across collections of one user, with remote changes arriving.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_requests_single_user() {
    let env = env().await;
    let user = Arc::new(
        env.user()
            .await
            .collection(NewCollection::calendar("C1"))
            .collection(NewCollection::calendar("C2"))
            .collection(NewCollection::tasks("T1"))
            .collection(NewCollection::contacts("A1"))
            .build()
            .await,
    );
    let cols = ["C1", "C2", "T1", "A1"].map(|n| user.collection_named(n));
    legacy_flaky(LEGACY_DB_LOCKED, async {
        let mut tasks = Vec::new();
        for i in 0..40 {
            let user = user.clone();
            let col = cols[i % cols.len()].clone();
            tasks.push(tokio::spawn(async move {
                let (name, body) = if i % 4 == 2 {
                    (format!("t{i}.ics"), simple_todo(&format!("par-{i}"), "T"))
                } else if i % 4 == 3 {
                    (
                        format!("c{i}.vcf"),
                        simple_vcard(&format!("par-{i}"), "Person"),
                    )
                } else {
                    (format!("e{i}.ics"), simple_event(&format!("par-{i}"), "E"))
                };
                let path = user.item_path(&col, &name);
                let resp = user.dav.put(&path, &body).await;
                assert!(
                    resp.status == 201 || resp.status == 204,
                    "PUT {path}: {} {}",
                    resp.status,
                    resp.body
                );
                let resp = user
                    .dav
                    .propfind_props(&user.col_path(&col), "1", &[(NS_DAV, "getetag")])
                    .await;
                assert_eq!(resp.status, 207, "PROPFIND during load: {}", resp.body);
                let resp = user
                    .dav
                    .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
                    .await;
                assert!(
                    resp.status < 500,
                    "REPORT during load: {} {}",
                    resp.status,
                    resp.body
                );
            }));
        }
        // Remote changes landing at the same time.
        for i in 0..10 {
            user.session
                .create_item(
                    &cols[0],
                    &format!("remote-par-{i}"),
                    &simple_event(&format!("remote-par-{i}"), "R"),
                )
                .await
                .unwrap();
        }
        for t in tasks {
            t.await.expect("request task panicked");
        }
        // Everything reaches the server.
        for (idx, col) in cols.iter().enumerate() {
            let expected = (0..40).filter(|i| i % 4 == idx).count() + if idx == 0 { 10 } else { 0 };
            eventually("all items on the server", SYNC_TIMEOUT, || async {
                (user.session.live_items(col).await.ok()?.len() == expected).then_some(())
            })
            .await;
        }
    })
    .await;
}

/// Several users on one instance, all busy at once.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_requests_multiple_users() {
    let env = env().await;
    let inst = env.instance().await;
    let mut users = Vec::new();
    for _ in 0..3 {
        users.push(Arc::new(inst.new_user().await));
    }
    legacy_flaky(LEGACY_MULTI_USER_RACE, async {
        let mut tasks = Vec::new();
        for (u, user) in users.iter().enumerate() {
            for i in 0..15 {
                let user = user.clone();
                tasks.push(tokio::spawn(async move {
                    let col = user.calendar();
                    let path = user.item_path(&col, &format!("u{u}-{i}.ics"));
                    let resp = user
                        .dav
                        .put(&path, &simple_event(&format!("u{u}-{i}"), "M"))
                        .await;
                    assert!(
                        resp.status == 201 || resp.status == 204,
                        "PUT: {} {}",
                        resp.status,
                        resp.body
                    );
                    let resp = user
                        .dav
                        .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
                        .await;
                    assert_eq!(resp.status, 207, "REPORT: {}", resp.body);
                }));
            }
        }
        for t in tasks {
            t.await.expect("request task panicked");
        }
        for user in &users {
            let col = user.calendar();
            eventually("user's items on server", SYNC_TIMEOUT, || async {
                (user.session.live_items(&col).await.ok()?.len() == 15).then_some(())
            })
            .await;
            // And nobody sees anybody else's items.
            let ms = user
                .dav
                .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
                .await
                .multistatus();
            assert_eq!(ms.responses.len(), 15);
        }
    })
    .await;
}

/// The same resource updated concurrently: every request gets a clean answer (success or 412 for
/// conditional ones), never a server error, and the result is one of the written versions.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_updates_same_item() {
    let env = env().await;
    let user = Arc::new(env.new_user().await);
    let col = user.calendar();
    let path = user.item_path(&col, "contended.ics");
    put_ok(&user, &path, &simple_event("contended", "v0")).await;
    legacy_flaky(LEGACY_DB_LOCKED, async {
        let mut tasks = Vec::new();
        for i in 1..=10 {
            let (user, path) = (user.clone(), path.clone());
            tasks.push(tokio::spawn(async move {
                let resp = user
                    .dav
                    .put(&path, &simple_event("contended", &format!("v{i}")))
                    .await;
                assert!(
                    resp.status == 204 || resp.status == 201,
                    "PUT: {} {}",
                    resp.status,
                    resp.body
                );
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        let (_, body) = fetch(&user, &path).await;
        let summary = fixtures::prop_values(&body, "SUMMARY");
        assert_eq!(summary.len(), 1);
        assert!(summary[0].starts_with('v'));
        assert_eq!(list_items(&user, &col).await.len(), 1, "no duplicates");
    })
    .await;
}
