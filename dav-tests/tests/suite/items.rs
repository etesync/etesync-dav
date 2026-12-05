//! Item CRUD over DAV: PUT/GET/HEAD/DELETE, validation, ETags and conditional requests.
//! Ported from Radicale's test_add_* / test_update_* / test_delete plus etesync specifics.

use etesync_dav_tests::fixtures::{prop_values, radicale, uid_of};
use etesync_dav_tests::*;

use crate::common::*;

/// Radicale test_add_event.
#[tokio::test(flavor = "multi_thread")]
async fn add_event() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let (etag, body) = fetch(&user, &path).await;
    assert!(!etag.is_empty());
    assert!(body.contains("VEVENT"));
    assert!(body.contains("Event"));
    assert!(body.contains("UID:event"));
    let mut snap = user.snap("items/add_event");
    snap.record(
        &user
            .dav
            .report(
                &user.col_path(&user.calendar()),
                "1",
                &multiget_body(&path, &[&path]),
            )
            .await,
    );
    snap.check();
    legacy_bug(LEGACY_GET_BUG, async {
        let resp = get_ok(&user, &path).await;
        assert_eq!(resp.etag(), Some(etag.as_str()));
        assert_eq!(
            resp.header("content-type"),
            Some("text/calendar; charset=utf-8")
        );
        assert!(resp.body.contains("UID:event"));
    })
    .await;
}

/// Radicale test_add_todo (into the tasks collection, as clients do).
#[tokio::test(flavor = "multi_thread")]
async fn add_todo() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.tasks(), "todo1.ics");
    put_ok(&user, &path, &radicale("todo1.ics")).await;
    let (etag, body) = fetch(&user, &path).await;
    assert!(!etag.is_empty());
    assert!(body.contains("VTODO"));
    assert!(body.contains("Todo"));
    assert!(body.contains("UID:todo"));
    legacy_bug(LEGACY_GET_BUG, async {
        let resp = get_ok(&user, &path).await;
        assert_eq!(
            resp.header("content-type"),
            Some("text/calendar; charset=utf-8")
        );
        assert!(resp.body.contains("UID:todo"));
    })
    .await;
}

/// Radicale test_add_contact.
#[tokio::test(flavor = "multi_thread")]
async fn add_contact() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.contacts(), "contact.vcf");
    put_ok(&user, &path, &radicale("contact1.vcf")).await;
    let (etag, body) = fetch(&user, &path).await;
    assert!(!etag.is_empty());
    assert!(body.contains("VCARD"));
    assert!(body.contains("UID:contact1"));
    let mut snap = user.snap("items/add_contact");
    snap.record(
        &user
            .dav
            .report(
                &user.col_path(&user.contacts()),
                "1",
                &multiget_body(&path, &[&path]),
            )
            .await,
    );
    snap.check();
    legacy_bug(LEGACY_GET_BUG, async {
        let resp = get_ok(&user, &path).await;
        assert_eq!(resp.etag(), Some(etag.as_str()));
        assert_eq!(
            resp.header("content-type"),
            Some("text/vcard; charset=utf-8")
        );
        assert!(resp.body.contains("UID:contact1"));
    })
    .await;
}

/// Radicale test_add_event_without_uid: rejected.
#[tokio::test(flavor = "multi_thread")]
async fn add_event_without_uid_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let event = radicale("event1.ics").replace("UID:event1\n", "");
    assert!(!event.contains("\nUID:"));
    let resp = user
        .dav
        .put(&user.item_path(&user.calendar(), "event.ics"), &event)
        .await;
    resp.expect_status(400);
}

/// Radicale test_add_contact_without_uid: rejected.
#[tokio::test(flavor = "multi_thread")]
async fn add_contact_without_uid_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let contact = radicale("contact1.vcf").replace("UID:contact1\n", "");
    let resp = user
        .dav
        .put(&user.item_path(&user.contacts(), "contact.vcf"), &contact)
        .await;
    resp.expect_status(400);
}

/// Radicale test_add_event_duplicate_uid: a second resource with an existing UID is a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn add_event_duplicate_uid_conflicts() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    put_ok(
        &user,
        &user.item_path(&col, "event1.ics"),
        &radicale("event1.ics"),
    )
    .await;
    let resp = user
        .dav
        .put(
            &user.item_path(&col, "event1-duplicate.ics"),
            &radicale("event1.ics"),
        )
        .await;
    assert!(
        resp.status == 403 || resp.status == 409,
        "status {}",
        resp.status
    );
    assert!(resp.body.contains("no-uid-conflict"), "body: {}", resp.body);
}

/// Radicale test_update_event_uid_event: changing the UID of an existing resource is a
/// conflict.
#[tokio::test(flavor = "multi_thread")]
async fn update_event_with_different_uid_conflicts() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let resp = user.dav.put(&path, &radicale("event2.ics")).await;
    assert!(
        resp.status == 403 || resp.status == 409,
        "status {}",
        resp.status
    );
    assert!(resp.body.contains("no-uid-conflict"), "body: {}", resp.body);
}

/// Radicale test_add_event_with_mixed_datetime_and_date (Evolution quirk: DATE EXDATE with
/// DATE-TIME DTSTART).
#[tokio::test(flavor = "multi_thread")]
async fn add_event_with_mixed_datetime_and_date() {
    let env = env().await;
    let user = env.new_user().await;
    put_ok(
        &user,
        &user.item_path(&user.calendar(), "event.ics"),
        &radicale("event_mixed_datetime_and_date.ics"),
    )
    .await;
}

/// Radicale test_add_contact_photo_with_data_uri (InfCloud quirk).
#[tokio::test(flavor = "multi_thread")]
async fn add_contact_photo_with_data_uri() {
    let env = env().await;
    let user = env.new_user().await;
    put_ok(
        &user,
        &user.item_path(&user.contacts(), "contact.vcf"),
        &radicale("contact_photo_with_data_uri.vcf"),
    )
    .await;
}

/// Radicale test_timezone_seconds.
#[tokio::test(flavor = "multi_thread")]
async fn timezone_with_seconds() {
    let env = env().await;
    let user = env.new_user().await;
    put_ok(
        &user,
        &user.item_path(&user.calendar(), "event.ics"),
        &radicale("event_timezone_seconds.ics"),
    )
    .await;
}

/// Broken data is rejected with 400, not stored and not a 500.
#[tokio::test(flavor = "multi_thread")]
async fn broken_items_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = user
        .dav
        .put(
            &user.item_path(&user.calendar(), "broken.ics"),
            &radicale("broken-vevent.ics"),
        )
        .await;
    resp.expect_status(400);
    let resp = user
        .dav
        .put(
            &user.item_path(&user.contacts(), "broken.vcf"),
            &radicale("broken-vcard.vcf"),
        )
        .await;
    resp.expect_status(400);
    let resp = user
        .dav
        .put(
            &user.item_path(&user.calendar(), "garbage.ics"),
            "this is not a calendar",
        )
        .await;
    resp.expect_status(400);
}

/// A vCard can't go into a calendar.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_item_type_for_collection_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = user
        .dav
        .put(
            &user.item_path(&user.calendar(), "contact.vcf"),
            &radicale("contact1.vcf"),
        )
        .await;
    assert!(
        resp.status == 400 || resp.status == 403 || resp.status == 409 || resp.status == 415,
        "status {}",
        resp.status
    );
    let resp = user
        .dav
        .put(
            &user.item_path(&user.contacts(), "event.ics"),
            &radicale("event1.ics"),
        )
        .await;
    assert!(
        resp.status == 400 || resp.status == 403 || resp.status == 409 || resp.status == 415,
        "status {}",
        resp.status
    );
}

/// Radicale test_update_event.
#[tokio::test(flavor = "multi_thread")]
async fn update_event() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event1.ics");
    let etag1 = put_ok(&user, &path, &radicale("event1.ics")).await;
    let etag2 = put_ok(&user, &path, &radicale("event1_modified.ics")).await;
    let (_, body) = fetch(&user, &path).await;
    assert!(body.contains("DTSTAMP:20130902T150159Z"), "{body}");
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 1);
    if let (Some(a), Some(b)) = (etag1, etag2) {
        assert_ne!(a, b, "ETag must change on update");
    }
    // Still exactly one resource in the collection.
    let ms = user
        .dav
        .propfind_props(&user.col_path(&col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 2, "{:?}", ms.hrefs());
}

/// Radicale test_delete.
#[tokio::test(flavor = "multi_thread")]
async fn delete_item() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let resp = user.dav.delete(&path).await;
    assert!(
        resp.status == 200 || resp.status == 204,
        "DELETE returned {}",
        resp.status
    );
    user.dav.get(&path).await.expect_status(404);
    let ms = user
        .dav
        .propfind_props(&user.col_path(&col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1, "{:?}", ms.hrefs());
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_missing_item_is_404() {
    let env = env().await;
    let user = env.new_user().await;
    user.dav
        .delete(&user.item_path(&user.calendar(), "nope.ics"))
        .await
        .expect_status(404);
}

/// Re-creating an item after deleting it works (same href and UID).
#[tokio::test(flavor = "multi_thread")]
async fn recreate_after_delete() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    user.dav.delete(&path).await.expect_success();
    legacy_bug(
        "re-creating a deleted UID fails: the deleted cache row still holds the UID (500)",
        async {
            put_ok(&user, &path, &radicale("event1.ics")).await;
            fetch(&user, &path).await;
        },
    )
    .await;
}

/// HEAD returns the headers of GET without a body.
#[tokio::test(flavor = "multi_thread")]
async fn head_item() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    legacy_bug(LEGACY_GET_BUG, async {
        let get = get_ok(&user, &path).await;
        let head = user.dav.head(&path).await;
        head.expect_status(200);
        assert!(head.body.is_empty());
        assert_eq!(head.etag(), get.etag());
        assert_eq!(head.header("content-type"), get.header("content-type"));
    })
    .await;
}

/// The ETag from PUT, GET, PROPFIND and REPORT all agree, and are stable across reads.
#[tokio::test(flavor = "multi_thread")]
async fn etags_consistent() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event1.ics");
    let put_etag = put_ok(&user, &path, &radicale("event1.ics")).await;
    let (etag, _) = fetch(&user, &path).await;
    let (etag2, _) = fetch(&user, &path).await;
    assert_eq!(etag, etag2, "ETag must be stable");
    if let Some(put_etag) = put_etag {
        assert_eq!(put_etag, etag, "PUT ETag must match the stored one");
    }
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    assert_eq!(
        ms.expect_response(&path)
            .expect_prop(NS_DAV, "getetag")
            .text,
        etag
    );
    let ms = user
        .dav
        .report(&user.col_path(&col), "1", &calendar_query_etag(&[]))
        .await
        .multistatus();
    assert_eq!(
        ms.expect_response(&path)
            .expect_prop(NS_DAV, "getetag")
            .text,
        etag
    );
    legacy_bug(LEGACY_GET_BUG, async {
        assert_eq!(get_ok(&user, &path).await.etag(), Some(etag.as_str()));
    })
    .await;
}

/// ETags survive etesync-dav pushing the change to the server and pulling it back: a client that
/// just PUT an item must not see it "change" on its own.
#[tokio::test(flavor = "multi_thread")]
async fn etag_stable_after_sync_roundtrip() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let (before, _) = fetch(&user, &path).await;
    // Wait for the push to reach the server.
    eventually("item pushed", SYNC_TIMEOUT, || async {
        let items = user.session.live_items(&col).await.ok()?;
        items
            .iter()
            .any(|i| i.name.as_deref() == Some("event1"))
            .then_some(())
    })
    .await;
    // Trigger another sync cycle with an unrelated remote change.
    user.session
        .create_item(&user.tasks(), "unrelated", &simple_todo("unrelated", "x"))
        .await
        .unwrap();
    eventually("remote change pulled", SYNC_TIMEOUT, || async {
        let r = user
            .dav
            .get(&user.item_path(&user.tasks(), "unrelated.ics"))
            .await;
        let ms = user
            .dav
            .propfind_props(&user.col_path(&user.tasks()), "1", &[(NS_DAV, "getetag")])
            .await;
        (r.status == 200 || ms.body.contains(".ics")).then_some(())
    })
    .await;
    let (after, _) = fetch(&user, &path).await;
    assert_eq!(before, after);
}

/// If-None-Match: * on create succeeds, on an existing resource fails with 412.
#[tokio::test(flavor = "multi_thread")]
async fn if_none_match_star() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    let body = radicale("event1.ics");
    let resp = user
        .dav
        .request("PUT", &path)
        .header("Content-Type", "text/calendar")
        .header("If-None-Match", "*")
        .body(&body)
        .send()
        .await;
    resp.expect_status(201);
    let resp = user
        .dav
        .request("PUT", &path)
        .header("Content-Type", "text/calendar")
        .header("If-None-Match", "*")
        .body(&body)
        .send()
        .await;
    resp.expect_status(412);
}

/// If-Match with the current ETag succeeds; with a stale/wrong one fails with 412 and changes
/// nothing.
#[tokio::test(flavor = "multi_thread")]
async fn if_match_put_and_delete() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event1.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let (etag, _) = fetch(&user, &path).await;

    let modified = radicale("event1_modified.ics");
    let resp = user
        .dav
        .request("PUT", &path)
        .header("Content-Type", "text/calendar")
        .header("If-Match", "\"wrong\"")
        .body(&modified)
        .send()
        .await;
    resp.expect_status(412);
    assert!(
        !fetch(&user, &path)
            .await
            .1
            .contains("DTSTAMP:20130902T150159Z"),
        "412 must not modify"
    );

    let resp = user
        .dav
        .request("PUT", &path)
        .header("Content-Type", "text/calendar")
        .header("If-Match", &etag)
        .body(&modified)
        .send()
        .await;
    resp.expect_success();
    let (new_etag, _) = fetch(&user, &path).await;
    assert_ne!(etag, new_etag);

    let resp = user
        .dav
        .request("DELETE", &path)
        .header("If-Match", &etag)
        .send()
        .await;
    resp.expect_status(412);
    fetch(&user, &path).await;
    let resp = user
        .dav
        .request("DELETE", &path)
        .header("If-Match", &new_etag)
        .send()
        .await;
    resp.expect_success();
    user.dav.get(&path).await.expect_status(404);
}

/// If-Match on a resource that doesn't exist fails.
#[tokio::test(flavor = "multi_thread")]
async fn if_match_on_missing_resource() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "nope.ics");
    let resp = user
        .dav
        .request("PUT", &path)
        .header("Content-Type", "text/calendar")
        .header("If-Match", "*")
        .body(&radicale("event1.ics"))
        .send()
        .await;
    resp.expect_status(412);
}

/// Client-chosen hrefs are kept exactly (clients identify resources by href).
#[tokio::test(flavor = "multi_thread")]
async fn client_chosen_hrefs_are_kept() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let names = [
        "3F2504E0-4F89-11D3-9A0C-0305E82C3301.ics",
        "with space.ics",
        "ümlaut-ünïcode.ics",
        "event.with.dots.ics",
    ];
    for (i, name) in names.iter().enumerate() {
        let path = user.item_path(&col, &name.replace(' ', "%20"));
        put_ok(&user, &path, &simple_event(&format!("uid-{i}"), name)).await;
    }
    let ms = user
        .dav
        .propfind_props(&user.col_path(&col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    let mut got: Vec<String> = ms
        .responses
        .iter()
        .filter(|r| !r.is_collection() && r.href.contains('.'))
        .map(|r| name_of(&r.href))
        .collect();
    got.sort();
    let mut want: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
    for name in names {
        fetch(&user, &user.item_path(&col, &name.replace(' ', "%20"))).await;
    }
}

/// Item content survives the trip through etesync (unknown properties included).
#[tokio::test(flavor = "multi_thread")]
async fn content_roundtrip_preserves_properties() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let event = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:roundtrip-1\r\nDTSTAMP:20240101T000000Z\r\nDTSTART:20240102T100000Z\r\nDTEND:20240102T110000Z\r\nSUMMARY:Ünïcödé summary — with dash\r\nDESCRIPTION:Line one\\nLine two\\, with comma\r\nLOCATION:Somewhere\r\nX-CUSTOM-PROP;X-PARAM=yes:custom value\r\nCATEGORIES:a,b,c\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let path = user.item_path(&col, "roundtrip.ics");
    put_ok(&user, &path, event).await;
    let (_, body) = fetch(&user, &path).await;
    for (prop, value) in [
        ("SUMMARY", "Ünïcödé summary — with dash"),
        ("DESCRIPTION", "Line one\\nLine two\\, with comma"),
        ("LOCATION", "Somewhere"),
        ("X-CUSTOM-PROP", "custom value"),
        ("TRIGGER", "-PT15M"),
    ] {
        assert!(
            prop_values(&body, prop).iter().any(|v| v == value),
            "{prop}:{value} missing from:\n{body}"
        );
    }
    // And on the server, as other EteSync clients will see it.
    let remote = eventually("pushed", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("roundtrip-1"))
    })
    .await;
    assert!(
        prop_values(&remote.content, "X-CUSTOM-PROP")
            .iter()
            .any(|v| v == "custom value")
    );
    assert_eq!(uid_of(&remote.content).as_deref(), Some("roundtrip-1"));
    let mut snap = user.snap("items/content_roundtrip");
    snap.record_text("dav", &body);
    snap.record_text("server", &remote.content);
    snap.check();
}

/// Large items (e.g. contacts with photos) work.
#[tokio::test(flavor = "multi_thread")]
async fn large_item() {
    let env = env().await;
    let user = env.new_user().await;
    let photo: String =
        std::iter::repeat_n("QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo", 30_000).collect();
    let mut folded = String::new();
    let line = format!("PHOTO;ENCODING=b;TYPE=JPEG:{photo}");
    for (i, chunk) in line.as_bytes().chunks(74).enumerate() {
        if i > 0 {
            folded.push_str("\r\n ");
        }
        folded.push_str(std::str::from_utf8(chunk).unwrap());
    }
    let card = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:big-1\r\nFN:Big Photo\r\nN:Photo;Big;;;\r\n{folded}\r\nEND:VCARD\r\n"
    );
    assert!(card.len() > 1_000_000);
    let path = user.item_path(&user.contacts(), "big.vcf");
    put_ok(&user, &path, &card).await;
    let (_, body) = fetch(&user, &path).await;
    let got = fixtures::unfold(&body.replace("\r\n", "\n"));
    assert!(got.contains(&photo), "photo data must survive");
}

/// Items PUT over DAV reach the etebase server the way EteSync apps expect them:
/// meta.name is the UID and the content is the item.
#[tokio::test(flavor = "multi_thread")]
async fn put_reaches_server() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    put_ok(
        &user,
        &user.item_path(&col, "some-client-name.ics"),
        &simple_event("reach-1", "Reach server"),
    )
    .await;
    let item = eventually("item pushed", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("reach-1"))
    })
    .await;
    assert!(item.content.contains("SUMMARY:Reach server"));
    // Contacts and tasks too.
    put_ok(
        &user,
        &user.item_path(&user.contacts(), "c.vcf"),
        &simple_vcard("reach-c", "Contact Person"),
    )
    .await;
    put_ok(
        &user,
        &user.item_path(&user.tasks(), "t.ics"),
        &simple_todo("reach-t", "Task"),
    )
    .await;
    for (col, uid) in [(user.contacts(), "reach-c"), (user.tasks(), "reach-t")] {
        eventually("item pushed", SYNC_TIMEOUT, || async {
            user.session
                .live_items(&col)
                .await
                .ok()?
                .into_iter()
                .find(|i| i.name.as_deref() == Some(uid))
        })
        .await;
    }
}

/// Updates and deletes over DAV reach the server.
#[tokio::test(flavor = "multi_thread")]
async fn update_and_delete_reach_server() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "e.ics");
    put_ok(&user, &path, &simple_event("upd-1", "Original")).await;
    eventually("created on server", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("upd-1"))
    })
    .await;
    put_ok(&user, &path, &simple_event("upd-1", "Updated")).await;
    eventually("update on server", SYNC_TIMEOUT, || async {
        let items = user.session.live_items(&col).await.ok()?;
        items
            .into_iter()
            .find(|i| i.name.as_deref() == Some("upd-1") && i.content.contains("SUMMARY:Updated"))
    })
    .await;
    user.dav.delete(&path).await.expect_success();
    eventually("delete on server", SYNC_TIMEOUT, || async {
        let items = user.session.live_items(&col).await.ok()?;
        (!items.iter().any(|i| i.name.as_deref() == Some("upd-1"))).then_some(())
    })
    .await;
}

/// Plain GET of each item type: content type, ETag and body.
#[tokio::test(flavor = "multi_thread")]
async fn get_items() {
    let env = env().await;
    let user = env.new_user().await;
    let cases = [
        (
            user.item_path(&user.calendar(), "e.ics"),
            radicale("event1.ics"),
            "text/calendar; charset=utf-8",
            "UID:event1",
        ),
        (
            user.item_path(&user.tasks(), "t.ics"),
            radicale("todo1.ics"),
            "text/calendar; charset=utf-8",
            "UID:todo",
        ),
        (
            user.item_path(&user.contacts(), "c.vcf"),
            radicale("contact1.vcf"),
            "text/vcard; charset=utf-8",
            "UID:contact1",
        ),
    ];
    for (path, body, _, _) in &cases {
        put_ok(&user, path, body).await;
    }
    legacy_bug(LEGACY_GET_BUG, async {
        for (path, _, ct, needle) in &cases {
            let resp = get_ok(&user, path).await;
            assert_eq!(resp.header("content-type"), Some(*ct));
            assert!(resp.body.contains(needle));
            let (etag, _) = fetch(&user, path).await;
            assert_eq!(resp.etag(), Some(etag.as_str()));
        }
    })
    .await;
}

/// Two collections of one user may contain resources with the same name (e.g. the same event
/// copied into two calendars, by clients that name resources after the UID).
#[tokio::test(flavor = "multi_thread")]
async fn same_href_in_two_collections() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(NewCollection::calendar("Work"))
        .collection(NewCollection::calendar("Home"))
        .build()
        .await;
    let (work, home) = (user.collection_named("Work"), user.collection_named("Home"));
    put_ok(
        &user,
        &user.item_path(&work, "meeting.ics"),
        &simple_event("work-uid", "Work meeting"),
    )
    .await;
    legacy_bug("href→item mapping is global, not per collection: the second PUT resolves to the first item (500)", async {
        put_ok(&user, &user.item_path(&home, "meeting.ics"), &simple_event("home-uid", "Home meeting")).await;
        assert!(fetch(&user, &user.item_path(&work, "meeting.ics")).await.1.contains("Work meeting"));
        assert!(fetch(&user, &user.item_path(&home, "meeting.ics")).await.1.contains("Home meeting"));
    })
    .await;
}

/// The same event (same UID) can live in two different calendars.
#[tokio::test(flavor = "multi_thread")]
async fn same_uid_in_two_collections() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(NewCollection::calendar("Work"))
        .collection(NewCollection::calendar("Home"))
        .build()
        .await;
    let (work, home) = (user.collection_named("Work"), user.collection_named("Home"));
    put_ok(
        &user,
        &user.item_path(&work, "a.ics"),
        &simple_event("shared-uid", "In work"),
    )
    .await;
    put_ok(
        &user,
        &user.item_path(&home, "b.ics"),
        &simple_event("shared-uid", "In home"),
    )
    .await;
    assert!(
        fetch(&user, &user.item_path(&work, "a.ics"))
            .await
            .1
            .contains("In work")
    );
    assert!(
        fetch(&user, &user.item_path(&home, "b.ics"))
            .await
            .1
            .contains("In home")
    );
}
