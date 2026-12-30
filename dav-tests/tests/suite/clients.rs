//! Whole client flows driven by `libdav` (the CalDAV/CardDAV client behind pimsync/vdirsyncer),
//! rather than hand-written requests: discovery from the bare server URL, then CRUD and sync,
//! exactly as a real client library performs them.

use http::Uri;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use libdav::caldav::{FindCalendarHomeSet, FindCalendars, GetCalendarResources};
use libdav::carddav::{FindAddressBookHomeSet, FindAddressBooks, GetAddressBookResources};
use libdav::dav::{Delete, ListResources, PutResource, SyncCollection, WebDavClient};
use libdav::{CalDavClient, CardDavClient};
use tower_http::auth::AddAuthorization;

use etesync_dav_tests::*;

use crate::common::*;

type HttpClient = AddAuthorization<Client<HttpConnector, String>>;

fn webdav(user: &TestUser) -> WebDavClient<HttpClient> {
    let http = Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let http = AddAuthorization::basic(http, &user.username, &user.dav_password);
    let base: Uri = format!("{}/", user.instance.url).parse().unwrap();
    WebDavClient::new(base, http)
}

/// RFC 6764 discovery from the bare server URL, then principal → home sets → collections.
#[tokio::test(flavor = "multi_thread")]
async fn discovery_from_server_url() {
    let env = env().await;
    let user = env.new_user().await;
    let caldav = CalDavClient::new(webdav(&user));
    let principal = caldav
        .find_current_user_principal()
        .await
        .expect("principal")
        .expect("has principal");
    assert_eq!(principal.path(), user.home());
    let homes = caldav
        .request(FindCalendarHomeSet::new(principal.path()))
        .await
        .expect("home set")
        .home_sets;
    assert_eq!(
        homes
            .iter()
            .map(|u| u.path().to_owned())
            .collect::<Vec<_>>(),
        [user.home()]
    );
    let cals = caldav
        .request(FindCalendars::new(homes[0].path()))
        .await
        .expect("calendars")
        .calendars;
    let mut hrefs: Vec<_> = cals.iter().map(|c| c.href.clone()).collect();
    hrefs.sort();
    let mut want = vec![
        user.col_path(&user.calendar()),
        user.col_path(&user.tasks()),
    ];
    want.sort();
    assert_eq!(hrefs, want);

    let carddav = CardDavClient::new(webdav(&user));
    let homes = carddav
        .request(FindAddressBookHomeSet::new(principal.path()))
        .await
        .expect("home set")
        .home_sets;
    let books = carddav
        .request(FindAddressBooks::new(homes[0].path()))
        .await
        .expect("books")
        .addressbooks;
    assert_eq!(
        books.iter().map(|c| c.href.clone()).collect::<Vec<_>>(),
        [user.col_path(&user.contacts())]
    );
}

/// Create, list, fetch, update (with ETag), delete, through libdav.
#[tokio::test(flavor = "multi_thread")]
async fn calendar_crud() {
    let env = env().await;
    let user = env.new_user().await;
    let caldav = CalDavClient::new(webdav(&user));
    let col = user.col_path(&user.calendar());
    let href = format!("{col}libdav-1.ics");

    let created = caldav
        .request(
            PutResource::new(&href).create(simple_event("libdav-1", "Created"), "text/calendar"),
        )
        .await
        .expect("create");
    let listed = caldav
        .request(ListResources::new(&col))
        .await
        .expect("list")
        .resources;
    assert_eq!(listed.len(), 1);
    let fetched = caldav
        .request(GetCalendarResources::new(&col).with_hrefs([href.as_str()]))
        .await
        .expect("get")
        .resources;
    assert_eq!(fetched.len(), 1);
    let content = fetched[0].content.as_ref().expect("content");
    assert!(content.data.contains("SUMMARY:Created"));
    if let Some(etag) = &created.etag {
        assert_eq!(etag, &content.etag);
    }

    caldav
        .request(PutResource::new(&href).update(
            simple_event("libdav-1", "Updated"),
            "text/calendar",
            content.etag.clone(),
        ))
        .await
        .expect("update with current etag");
    let stale = caldav
        .request(PutResource::new(&href).update(
            simple_event("libdav-1", "Stale"),
            "text/calendar",
            content.etag.clone(),
        ))
        .await;
    assert!(stale.is_err(), "update with a stale etag must fail");
    let fetched = caldav
        .request(GetCalendarResources::new(&col).with_hrefs([href.as_str()]))
        .await
        .unwrap()
        .resources;
    let content = fetched[0].content.as_ref().unwrap();
    assert!(content.data.contains("SUMMARY:Updated"));

    caldav
        .request(Delete::new(&href).with_etag(content.etag.clone()))
        .await
        .expect("delete");
    assert!(
        caldav
            .request(ListResources::new(&col))
            .await
            .unwrap()
            .resources
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_crud() {
    let env = env().await;
    let user = env.new_user().await;
    let carddav = CardDavClient::new(webdav(&user));
    let col = user.col_path(&user.contacts());
    let href = format!("{col}libdav-c.vcf");
    carddav
        .request(
            PutResource::new(&href).create(simple_vcard("libdav-c", "Card Person"), "text/vcard"),
        )
        .await
        .expect("create");
    let fetched = carddav
        .request(GetAddressBookResources::new(&col).with_hrefs([href.as_str()]))
        .await
        .expect("get")
        .resources;
    assert!(
        fetched[0]
            .content
            .as_ref()
            .unwrap()
            .data
            .contains("FN:Card Person")
    );
    carddav
        .request(Delete::new(&href).with_etag(fetched[0].content.as_ref().unwrap().etag.clone()))
        .await
        .expect("delete");
}

/// Incremental sync with sync-collection, as pimsync does.
#[tokio::test(flavor = "multi_thread")]
async fn sync_collection_flow() {
    let env = env().await;
    let user = env.new_user().await;
    let caldav = CalDavClient::new(webdav(&user));
    let col = user.col_path(&user.calendar());
    known_bug(
        "sync-collection has no incremental sync: any token but the current one forces a full resync",
        async {
            let initial = caldav
                .request(SyncCollection::new(&col))
                .await
                .expect("initial sync");
            assert!(initial.changed.is_empty());
            put_ok(&user, &format!("{col}s.ics"), &simple_event("s-1", "S")).await;
            let delta = caldav
                .request(SyncCollection::new(&col).with_sync_token(&initial.new_sync_token))
                .await
                .expect("delta");
            assert_eq!(delta.changed.len(), 1);
            assert!(delta.deleted.is_empty());
            user.dav
                .delete(&format!("{col}s.ics"))
                .await
                .expect_success();
            let delta2 = caldav
                .request(SyncCollection::new(&col).with_sync_token(&delta.new_sync_token))
                .await
                .expect("delta2");
            assert_eq!(delta2.deleted.len(), 1);
        },
    )
    .await;
}
