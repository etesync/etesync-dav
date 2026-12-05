//! Upgrading an existing install: the Rust implementation started on a data directory the legacy
//! implementation used. Everything clients rely on must carry over: the DAV password, every
//! href (client-chosen names included), every ETag (or clients re-download everything), the
//! content, and changes that weren't pushed to the server yet.
//!
//! These run with `DAV_TARGET=rust` and need the legacy implementation too (both are built by
//! `scripts/setup-test-env.sh`); with `DAV_TARGET=legacy` they're skipped.

use std::collections::BTreeMap;
use std::sync::Arc;

use etesync_dav_tests::snapshot::{Redactions, canonical_vobject};
use etesync_dav_tests::*;

use crate::common::*;

async fn legacy_instance() -> Option<Arc<DavInstance>> {
    let env = env().await;
    if target() != Target::Rust {
        eprintln!("[dav-tests] SKIP: upgrade tests run with DAV_TARGET=rust");
        return None;
    }
    assert!(
        env.has_target(Target::Legacy),
        "upgrade tests need the legacy implementation (run scripts/setup-test-env.sh)"
    );
    Some(env.instance_of(Target::Legacy).await)
}

/// href → (etag, normalised content) for every item of every collection.
async fn state_of(user: &TestUser) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    for c in &user.collections {
        for href in list_items(user, &c.uid).await {
            let (etag, body) = fetch(user, &href).await;
            out.insert(
                href,
                (etag, canonical_vobject(&body, &Redactions::default())),
            );
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn upgrade_keeps_password_hrefs_etags_and_content() {
    let Some(inst) = legacy_instance().await else {
        return;
    };
    let user = inst.new_user().await;
    assert_eq!(inst.target(), Target::Legacy);
    let (cal, tasks, book) = (user.calendar(), user.tasks(), user.contacts());
    put_ok(
        &user,
        &user.item_path(&cal, "3F2504E0-client-chosen.ics"),
        &simple_event("up-ev", "Upgrade event"),
    )
    .await;
    put_ok(
        &user,
        &user.item_path(&tasks, "my task.ics".replace(' ', "%20").as_str()),
        &simple_todo("up-todo", "Upgrade task"),
    )
    .await;
    put_ok(
        &user,
        &user.item_path(&book, "Jane Doe.vcf".replace(' ', "%20").as_str()),
        &simple_vcard("up-card", "Jane Doe"),
    )
    .await;
    let remote_uid = user
        .session
        .create_item(&cal, "up-remote", &simple_event("up-remote", "From phone"))
        .await
        .unwrap();
    wait_and_fetch(&user, &user.item_path(&cal, &format!("{remote_uid}.ics"))).await;
    for (col, n) in [(&cal, 2), (&tasks, 1), (&book, 1)] {
        eventually("legacy pushed everything", SYNC_TIMEOUT, || async {
            (user.session.live_items(col).await.ok()?.len() == n).then_some(())
        })
        .await;
    }
    let before = state_of(&user).await;
    assert_eq!(before.len(), 4, "{before:?}");

    inst.switch_to(Target::Rust).await;
    user.wait_synced().await;

    // Same DAV password.
    let got = inst.manage(&["get", &user.username]).await.unwrap();
    assert_eq!(
        etesync_dav_tests::env::parse_password(&got).as_deref(),
        Some(user.dav_password.as_str())
    );
    // Same hrefs, ETags and content.
    let after = state_of(&user).await;
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "hrefs changed"
    );
    for (href, (etag, content)) in &before {
        let (etag2, content2) = &after[href];
        assert_eq!(
            etag, etag2,
            "ETag of {href} changed: clients would re-download everything"
        );
        assert_eq!(content, content2, "content of {href} changed");
    }
    // And it keeps working both ways.
    put_ok(
        &user,
        &user.item_path(&cal, "after-upgrade.ics"),
        &simple_event("after-up", "After"),
    )
    .await;
    eventually("post-upgrade change pushed", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&cal)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("after-up"))
    })
    .await;
}

/// A change accepted by the legacy implementation but not yet pushed (e.g. offline) is pushed by
/// the Rust implementation after the upgrade.
#[tokio::test(flavor = "multi_thread")]
async fn upgrade_pushes_unsynced_changes() {
    let Some(inst) = legacy_instance().await else {
        return;
    };
    let user = inst.new_user().await;
    let cal = user.calendar();
    // Cut legacy off from the server (unreachable proxy), keeping its cache.
    for var in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
    ] {
        inst.set_env(var, Some("http://127.0.0.1:9"));
    }
    inst.set_env("NO_PROXY", Some(""));
    // Don't sync on every request while offline (each failed sync is re-raised into a request).
    inst.set_env("ETESYNC_TEST_SYNC_MINIMUM", Some("3600"));
    inst.restart().await;
    // Legacy re-raises the failed background sync on the first request after it (a 500); absorb
    // that one (see `configuration::requests_work_while_server_unreachable`).
    let _ = user
        .dav
        .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
        .await;
    let path = user.item_path(&cal, "written-offline.ics");
    put_ok(&user, &path, &simple_event("offline-1", "Written offline")).await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let pushed_by_legacy = user
        .session
        .live_items(&cal)
        .await
        .unwrap()
        .iter()
        .any(|i| i.name.as_deref() == Some("offline-1"));
    if pushed_by_legacy {
        eprintln!(
            "[dav-tests] note: legacy ignored the proxy and pushed anyway; checking the import only"
        );
    }
    for var in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "NO_PROXY",
        "ETESYNC_TEST_SYNC_MINIMUM",
    ] {
        inst.set_env(var, None);
    }
    inst.switch_to(Target::Rust).await;
    user.wait_synced().await;
    let item = eventually(
        "offline change pushed after the upgrade",
        SYNC_TIMEOUT,
        || async {
            user.session
                .live_items(&cal)
                .await
                .ok()?
                .into_iter()
                .find(|i| i.name.as_deref() == Some("offline-1"))
        },
    )
    .await;
    assert!(item.content.contains("Written offline"));
    assert!(
        list_items(&user, &cal).await.contains(&path),
        "the client's href survived"
    );
    assert_eq!(
        user.session
            .live_items(&cal)
            .await
            .unwrap()
            .iter()
            .filter(|i| i.name.as_deref() == Some("offline-1"))
            .count(),
        1,
        "pushed exactly once"
    );
}

/// Several users on one legacy instance are all carried over (whether or not legacy managed to
/// push their changes before the upgrade: several users on one legacy instance race on its
/// shared cache).
#[tokio::test(flavor = "multi_thread")]
async fn upgrade_multiple_users() {
    let Some(inst) = legacy_instance().await else {
        return;
    };
    let alice = inst.new_user().await;
    let bob = inst.new_user().await;
    put_ok(
        &alice,
        &alice.item_path(&alice.calendar(), "a.ics"),
        &simple_event("a-1", "Alice"),
    )
    .await;
    put_ok(
        &bob,
        &bob.item_path(&bob.calendar(), "b.ics"),
        &simple_event("b-1", "Bob"),
    )
    .await;
    inst.switch_to(Target::Rust).await;
    for (u, name, uid) in [(&alice, "a.ics", "a-1"), (&bob, "b.ics", "b-1")] {
        u.wait_synced().await;
        assert_eq!(
            list_items(u, &u.calendar()).await,
            [u.item_path(&u.calendar(), name)]
        );
        eventually("on the server after the upgrade", SYNC_TIMEOUT, || async {
            u.session
                .live_items(&u.calendar())
                .await
                .ok()?
                .into_iter()
                .find(|i| i.name.as_deref() == Some(uid))
        })
        .await;
    }
}

/// Removing an account after the upgrade also removes it from the Python version's cache
/// (`etebase_data.db`), as the Python version's own account removal did.
#[tokio::test(flavor = "multi_thread")]
async fn upgrade_then_remove_cleans_the_python_cache() {
    let Some(inst) = legacy_instance().await else {
        return;
    };
    let user = inst.new_user().await;
    put_ok(
        &user,
        &user.item_path(&user.calendar(), "py.ics"),
        &simple_event("py-1", "From Python"),
    )
    .await;
    inst.switch_to(Target::Rust).await;
    user.wait_synced().await;
    let data_dir = inst.data_dir.clone();
    // Whether any file of the Python cache (the database, its WAL) contains the username.
    let contains_user = || {
        std::fs::read_dir(&data_dir).unwrap().flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("etebase_data.db")
                && std::fs::read(e.path()).is_ok_and(|bytes| {
                    bytes
                        .windows(user.username.len())
                        .any(|w| w == user.username.as_bytes())
                })
        })
    };
    assert!(
        contains_user(),
        "the Python cache should have the user before"
    );
    inst.manage(&["del", &user.username]).await.unwrap();
    assert!(!contains_user(), "the Python cache still contains the user");
}
