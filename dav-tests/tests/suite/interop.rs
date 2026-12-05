//! Interoperability with other EteSync clients: data created / changed / deleted directly on the
//! etebase server ("another device") must show up over DAV, with stable hrefs.

use etesync_dav_tests::*;

use crate::common::*;

async fn listing(user: &TestUser, col: &str) -> Vec<(String, String)> {
    let ms = user
        .dav
        .propfind_props(&user.col_path(col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    ms.responses
        .iter()
        .filter(|r| {
            !r.is_collection()
                && r.href.trim_end_matches('/') != user.col_path(col).trim_end_matches('/')
        })
        .map(|r| {
            (
                etesync_dav_tests::dav::normalize_href(&r.href),
                r.prop(NS_DAV, "getetag")
                    .map(|p| p.text.clone())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

/// Items created by other devices appear under `<etebase item uid>.<ext>`. The href scheme is
/// part of the contract: existing users' clients already know their items by these hrefs.
#[tokio::test(flavor = "multi_thread")]
async fn remote_items_appear_with_stable_hrefs() {
    let env = env().await;
    let user = env.new_user().await;
    let cases = [
        (
            user.calendar(),
            "remote-ev",
            simple_event("remote-ev", "Remote event"),
            "ics",
        ),
        (
            user.tasks(),
            "remote-todo",
            simple_todo("remote-todo", "Remote todo"),
            "ics",
        ),
        (
            user.contacts(),
            "remote-card",
            simple_vcard("remote-card", "Remote Person"),
            "vcf",
        ),
    ];
    for (col, uid, content, ext) in &cases {
        let etebase_uid = user.session.create_item(col, uid, content).await.unwrap();
        let expected = user.item_path(col, &format!("{etebase_uid}.{ext}"));
        let got = eventually("remote item listed", SYNC_TIMEOUT, || async {
            let l = listing(&user, col).await;
            (!l.is_empty()).then_some(l)
        })
        .await;
        assert_eq!(
            got.iter().map(|(h, _)| h.clone()).collect::<Vec<_>>(),
            vec![expected.clone()]
        );
        let (_, body) = fetch(&user, &expected).await;
        assert!(body.contains(&format!("UID:{uid}")), "{body}");
    }
}

/// Remote updates become visible at the same href, with a new ETag.
#[tokio::test(flavor = "multi_thread")]
async fn remote_update_visible() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let etebase_uid = user
        .session
        .create_item(&col, "upd", &simple_event("upd", "Before"))
        .await
        .unwrap();
    let path = user.item_path(&col, &format!("{etebase_uid}.ics"));
    let (etag1, _) = wait_and_fetch(&user, &path).await;
    user.session
        .update_item(&col, "upd", &simple_event("upd", "After"))
        .await
        .unwrap();
    let (etag2, body) = eventually("update visible", SYNC_TIMEOUT, || async {
        list_items(&user, &col).await;
        fetch_opt(&user, &path)
            .await
            .filter(|(_, b)| b.contains("SUMMARY:After"))
    })
    .await;
    assert!(body.contains("SUMMARY:After"));
    assert_ne!(etag1, etag2);
}

/// Remote deletes make the item disappear.
#[tokio::test(flavor = "multi_thread")]
async fn remote_delete_visible() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let etebase_uid = user
        .session
        .create_item(&col, "del", &simple_event("del", "Doomed"))
        .await
        .unwrap();
    let path = user.item_path(&col, &format!("{etebase_uid}.ics"));
    wait_and_fetch(&user, &path).await;
    user.session.delete_item(&col, "del").await.unwrap();
    eventually("item gone", SYNC_TIMEOUT, || async {
        listing(&user, &col).await.is_empty().then_some(())
    })
    .await;
    assert!(fetch_opt(&user, &path).await.is_none());
}

/// An item created over DAV and then changed by another device keeps its client href.
#[tokio::test(flavor = "multi_thread")]
async fn dav_item_changed_remotely_keeps_href() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "client-name.ics");
    put_ok(&user, &path, &simple_event("dav-then-remote", "From DAV")).await;
    eventually("pushed", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("dav-then-remote"))
    })
    .await;
    user.session
        .update_item(
            &col,
            "dav-then-remote",
            &simple_event("dav-then-remote", "Changed remotely"),
        )
        .await
        .unwrap();
    eventually(
        "remote change at the client's href",
        SYNC_TIMEOUT,
        || async {
            fetch_opt(&user, &path)
                .await
                .filter(|(_, b)| b.contains("SUMMARY:Changed remotely"))
        },
    )
    .await;
    assert_eq!(listing(&user, &col).await.len(), 1, "no duplicate resource");
}

/// Many items (more than one etebase page / push batch) all sync both ways.
#[tokio::test(flavor = "multi_thread")]
async fn many_items() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    for i in 0..60 {
        put_ok(
            &user,
            &user.item_path(&col, &format!("dav-{i}.ics")),
            &simple_event(&format!("dav-{i}"), &format!("DAV {i}")),
        )
        .await;
    }
    for i in 0..60 {
        user.session
            .create_item(
                &col,
                &format!("remote-{i}"),
                &simple_event(&format!("remote-{i}"), &format!("R {i}")),
            )
            .await
            .unwrap();
    }
    eventually(
        "all 120 items on the server",
        Duration::from_secs(60),
        || async { (user.session.live_items(&col).await.ok()?.len() == 120).then_some(()) },
    )
    .await;
    eventually(
        "all 120 items over DAV",
        Duration::from_secs(60),
        || async { (listing(&user, &col).await.len() == 120).then_some(()) },
    )
    .await;
    let ms = user
        .dav
        .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 120);
}

use std::time::Duration;

/// Items whose UID contains characters that are awkward in URLs.
#[tokio::test(flavor = "multi_thread")]
async fn remote_items_with_awkward_uids() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let uids = [
        "with/slash@example.com",
        "with space",
        "ümlaut",
        "a+b&c=d?e#f",
    ];
    for uid in uids {
        user.session
            .create_item(&col, uid, &simple_event(uid, "Awkward"))
            .await
            .unwrap();
    }
    let hrefs = eventually("all listed", SYNC_TIMEOUT, || async {
        let l = listing(&user, &col).await;
        (l.len() == uids.len()).then_some(l)
    })
    .await;
    for (href, _) in hrefs {
        let encoded = href
            .split('/')
            .map(|seg| {
                seg.replace('%', "%25")
                    .replace(' ', "%20")
                    .replace('#', "%23")
                    .replace('?', "%3F")
            })
            .collect::<Vec<_>>()
            .join("/");
        let (_, body) = fetch(&user, &encoded).await;
        assert!(body.contains("SUMMARY:Awkward"));
    }
}

/// Malformed entries written by other clients (no meta.name) don't break the collection.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_remote_items_are_skipped() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    user.session
        .create_item(&col, "good", &simple_event("good", "Good"))
        .await
        .unwrap();
    user.session
        .create_item_without_name(&col, &simple_event("nameless", "No name"))
        .await
        .unwrap();
    eventually("good item listed", SYNC_TIMEOUT, || async {
        (!listing(&user, &col).await.is_empty()).then_some(())
    })
    .await;
    let ms = user
        .dav
        .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
        .await
        .multistatus();
    assert!(ms.responses.len() <= 2);
    let mut found_good = false;
    for r in &ms.responses {
        if let Some((_, body)) = fetch_opt(&user, &r.href).await {
            found_good |= body.contains("UID:good");
        }
    }
    assert!(found_good);
}
