//! Collection management: properties (PROPPATCH), creation (MKCALENDAR / extended MKCOL),
//! deletion, changes made on the server, and shared (read-only) collections.

use etebase::CollectionAccessLevel;
use etesync_dav_tests::etebase_ops::{COL_TYPE_CALENDAR, COL_TYPE_CONTACTS, COL_TYPE_TASKS};
use etesync_dav_tests::fixtures::radicale;
use etesync_dav_tests::*;

use crate::common::*;

/// Radicale requires string property values, but etebase collection meta has an integer
/// `mtime`, so every PROPPATCH on an app-created collection fails.
const LEGACY_PROPPATCH_BUG: &str =
    "PROPPATCH always fails (400): etebase meta has an int 'mtime', Radicale requires str values";

const PROPS: &[(&str, &str)] = &[
    (NS_DAV, "displayname"),
    (NS_ICAL, "calendar-color"),
    (NS_CALDAV, "calendar-description"),
    (NS_CARDDAV, "addressbook-description"),
];

async fn prop(user: &TestUser, col: &str, ns: &str, name: &str) -> (Option<String>, u16) {
    let path = user.col_path(col);
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(ns, name)])
        .await
        .multistatus();
    let r = ms.expect_response(&path);
    match r.prop_with_status(ns, name) {
        Some((p, 200)) => (Some(p.text.clone()), 200),
        Some((_, s)) => (None, s),
        None => (None, 0),
    }
}

/// Radicale test_proppatch: set / read back / remove calendar-color.
#[tokio::test(flavor = "multi_thread")]
async fn proppatch_calendar_color() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.col_path(&col);
    legacy_bug(LEGACY_PROPPATCH_BUG, async {
        let ms = user
            .dav
            .proppatch(&path, &radicale("proppatch_set_calendar_color.xml"))
            .await
            .multistatus();
        let r = ms.expect_response(&path);
        assert_eq!(r.prop_status(NS_ICAL, "calendar-color"), Some(200));
        assert_eq!(
            prop(&user, &col, NS_ICAL, "calendar-color")
                .await
                .0
                .as_deref(),
            Some("#BADA55")
        );

        let ms = user
            .dav
            .proppatch(&path, &radicale("proppatch_remove_calendar_color.xml"))
            .await
            .multistatus();
        assert_eq!(
            ms.expect_response(&path)
                .prop_status(NS_ICAL, "calendar-color"),
            Some(200)
        );
        assert_eq!(prop(&user, &col, NS_ICAL, "calendar-color").await.1, 404);
    })
    .await;
}

/// Radicale test_proppatch_multiple1 / multiple2: color + description together.
#[tokio::test(flavor = "multi_thread")]
async fn proppatch_multiple() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.col_path(&col);
    legacy_bug(LEGACY_PROPPATCH_BUG, async {
        for (set, remove) in [
            (
                "proppatch_set_multiple1.xml",
                "proppatch_remove_multiple1.xml",
            ),
            (
                "proppatch_set_multiple2.xml",
                "proppatch_remove_multiple2.xml",
            ),
        ] {
            let ms = user
                .dav
                .proppatch(&path, &radicale(set))
                .await
                .multistatus();
            let r = ms.expect_response(&path);
            assert_eq!(r.prop_status(NS_ICAL, "calendar-color"), Some(200));
            assert_eq!(r.prop_status(NS_CALDAV, "calendar-description"), Some(200));
            assert_eq!(
                prop(&user, &col, NS_ICAL, "calendar-color")
                    .await
                    .0
                    .as_deref(),
                Some("#BADA55")
            );
            assert_eq!(
                prop(&user, &col, NS_CALDAV, "calendar-description")
                    .await
                    .0
                    .as_deref(),
                Some("test")
            );
            let ms = user
                .dav
                .proppatch(&path, &radicale(remove))
                .await
                .multistatus();
            let r = ms.expect_response(&path);
            assert_eq!(r.prop_status(NS_ICAL, "calendar-color"), Some(200));
            assert_eq!(r.prop_status(NS_CALDAV, "calendar-description"), Some(200));
            assert_eq!(prop(&user, &col, NS_ICAL, "calendar-color").await.1, 404);
            assert_eq!(
                prop(&user, &col, NS_CALDAV, "calendar-description").await.1,
                404
            );
        }
    })
    .await;
}

/// Radicale test_proppatch_set_and_remove.
#[tokio::test(flavor = "multi_thread")]
async fn proppatch_set_and_remove() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.col_path(&col);
    legacy_bug(LEGACY_PROPPATCH_BUG, async {
        user.dav
            .proppatch(&path, &radicale("proppatch_set_multiple1.xml"))
            .await
            .multistatus();
        let ms = user
            .dav
            .proppatch(&path, &radicale("proppatch_set_and_remove.xml"))
            .await
            .multistatus();
        let r = ms.expect_response(&path);
        assert_eq!(r.prop_status(NS_ICAL, "calendar-color"), Some(200));
        assert_eq!(r.prop_status(NS_CALDAV, "calendar-description"), Some(200));
        assert_eq!(prop(&user, &col, NS_ICAL, "calendar-color").await.1, 404);
        assert_eq!(
            prop(&user, &col, NS_CALDAV, "calendar-description")
                .await
                .0
                .as_deref(),
            Some("test2")
        );
    })
    .await;
}

fn proppatch_set(props: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<D:propertyupdate xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:CR="urn:ietf:params:xml:ns:carddav" xmlns:I="http://apple.com/ns/ical/">
  <D:set><D:prop>{props}</D:prop></D:set>
</D:propertyupdate>"#
    )
}

/// Renaming / recolouring a calendar from a client reaches the etebase server (so the EteSync
/// apps see it) and survives later syncs.
#[tokio::test(flavor = "multi_thread")]
async fn proppatch_reaches_server() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.col_path(&col);
    legacy_bug(LEGACY_PROPPATCH_BUG, async {
    let ms = user
        .dav
        .proppatch(
            &path,
            &proppatch_set("<D:displayname>Renamed</D:displayname><I:calendar-color>#FF0000FF</I:calendar-color><C:calendar-description>Desc</C:calendar-description>"),
        )
        .await
        .multistatus();
    assert_eq!(ms.expect_response(&path).prop_status(NS_DAV, "displayname"), Some(200));
    assert_eq!(prop(&user, &col, NS_DAV, "displayname").await.0.as_deref(), Some("Renamed"));
        let remote = eventually("rename on server", SYNC_TIMEOUT, || async {
            let c = user.session.collection(&col).await.ok()?;
            (c.name.as_deref() == Some("Renamed")).then_some(c)
        })
        .await;
        assert_eq!(remote.description.as_deref(), Some("Desc"));
        assert_eq!(remote.color.as_deref().map(str::to_ascii_lowercase).as_deref(), Some("#ff0000ff"));
        // No stray non-etebase keys (like Radicale's "tag") written into the collection meta.
        for key in ["tag", "D:displayname", "ICAL:calendar-color"] {
            assert!(remote.raw_meta_get(key).is_none(), "unexpected meta key {key}: {:?}", remote.raw_meta);
        }
    })
    .await;
}

/// Address book description maps to the etebase description.
#[tokio::test(flavor = "multi_thread")]
async fn addressbook_description_roundtrip() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(NewCollection::contacts("Book").description("Family and friends"))
        .build()
        .await;
    let col = user.collection_named("Book");
    assert_eq!(
        prop(&user, &col, NS_CARDDAV, "addressbook-description")
            .await
            .0
            .as_deref(),
        Some("Family and friends")
    );
    assert_eq!(
        prop(&user, &col, NS_DAV, "displayname").await.0.as_deref(),
        Some("Book")
    );
}

/// Collection metadata set by the EteSync apps maps to DAV properties.
#[tokio::test(flavor = "multi_thread")]
async fn server_metadata_maps_to_dav_properties() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(
            NewCollection::calendar("Work")
                .description("Work stuff")
                .color("#3a429cff"),
        )
        .collection(NewCollection::tasks("Chores").color("#00ff00"))
        .build()
        .await;
    let work = user.collection_named("Work");
    assert_eq!(
        prop(&user, &work, NS_DAV, "displayname").await.0.as_deref(),
        Some("Work")
    );
    assert_eq!(
        prop(&user, &work, NS_CALDAV, "calendar-description")
            .await
            .0
            .as_deref(),
        Some("Work stuff")
    );
    assert_eq!(
        prop(&user, &work, NS_ICAL, "calendar-color")
            .await
            .0
            .as_deref(),
        Some("#3a429cff")
    );
    let chores = user.collection_named("Chores");
    assert_eq!(
        prop(&user, &chores, NS_ICAL, "calendar-color")
            .await
            .0
            .as_deref(),
        Some("#00ff00")
    );
    let mut snap = user.snap("collections/server_metadata");
    for col in [&work, &chores] {
        snap.record(
            &user
                .dav
                .propfind_props(&user.col_path(col), "0", PROPS)
                .await,
        );
    }
    snap.check();
}

/// A collection created by another device appears; renamed and deleted ones follow.
#[tokio::test(flavor = "multi_thread")]
async fn server_side_collection_changes_are_reflected() {
    let env = env().await;
    let user = env.new_user().await;
    let new_uid = user
        .session
        .create_collection(NewCollection::calendar("From phone"))
        .await
        .unwrap();
    let path = user.col_path(&new_uid);
    eventually("new collection listed", SYNC_TIMEOUT, || async {
        let ms = user
            .dav
            .propfind_props(&user.home(), "1", &[(NS_DAV, "displayname")])
            .await
            .multistatus();
        ms.response(&path)
            .and_then(|r| r.prop(NS_DAV, "displayname"))
            .filter(|p| p.text == "From phone")
            .map(|_| ())
    })
    .await;

    user.session
        .update_collection_meta(&new_uid, |m| {
            m.set_name(Some("Renamed on phone"));
        })
        .await
        .unwrap();
    eventually("rename reflected", SYNC_TIMEOUT, || async {
        (prop(&user, &new_uid, NS_DAV, "displayname")
            .await
            .0
            .as_deref()
            == Some("Renamed on phone"))
        .then_some(())
    })
    .await;

    user.session.delete_collection(&new_uid).await.unwrap();
    eventually("deleted collection gone", SYNC_TIMEOUT, || async {
        let ms = user
            .dav
            .propfind_props(&user.home(), "1", &[(NS_DAV, "displayname")])
            .await
            .multistatus();
        ms.response(&path).is_none().then_some(())
    })
    .await;
}

fn mkcalendar_body(name: &str, comps: &[&str], color: Option<&str>) -> String {
    let comps: String = comps
        .iter()
        .map(|c| format!(r#"<C:comp name="{c}"/>"#))
        .collect();
    let comp_set = if comps.is_empty() {
        String::new()
    } else {
        format!("<C:supported-calendar-component-set>{comps}</C:supported-calendar-component-set>")
    };
    let color = color
        .map(|c| format!("<I:calendar-color>{c}</I:calendar-color>"))
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:mkcalendar xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:I="http://apple.com/ns/ical/">
  <D:set><D:prop><D:displayname>{name}</D:displayname>{comp_set}{color}</D:prop></D:set>
</C:mkcalendar>"#
    )
}

/// MKCALENDAR creates an etebase calendar (VEVENT) or task list (VTODO), usable at once.
#[tokio::test(flavor = "multi_thread")]
async fn mkcalendar_creates_collections() {
    let env = env().await;
    let user = env.new_user().await;
    let cases = [
        (
            "new-calendar",
            "New Calendar",
            vec!["VEVENT"],
            COL_TYPE_CALENDAR,
        ),
        ("new-tasks", "New Tasks", vec!["VTODO"], COL_TYPE_TASKS),
        ("new-default", "Default Comp", vec![], COL_TYPE_CALENDAR),
    ];
    legacy_bug(
        "MKCALENDAR is not supported (create_collection raises NotImplementedError)",
        async {
            for (seg, name, comps, col_type) in &cases {
                let path = format!("{}{seg}/", user.home());
                let resp = user
                    .dav
                    .mkcalendar(&path, &mkcalendar_body(name, comps, Some("#BADA55")))
                    .await;
                resp.expect_status(201);
                let ms = user
                    .dav
                    .propfind_props(&path, "0", PROPS)
                    .await
                    .multistatus();
                let r = ms.expect_response(&path);
                assert_eq!(r.expect_prop(NS_DAV, "displayname").text, *name);
                assert_eq!(r.expect_prop(NS_ICAL, "calendar-color").text, "#BADA55");
                // Usable immediately.
                let item = format!("{path}x.ics");
                let body = if comps.contains(&"VTODO") {
                    simple_todo("mk-1", "T")
                } else {
                    simple_event("mk-1", "E")
                };
                put_ok(&user, &item, &body).await;
                // And it's a real etebase collection of the right type.
                let remote = eventually("collection on server", SYNC_TIMEOUT, || async {
                    let cols = user.session.list_collections().await.ok()?;
                    cols.into_iter()
                        .find(|c| c.name.as_deref() == Some(*name) && !c.deleted)
                })
                .await;
                assert_eq!(&remote.col_type, col_type);
            }
        },
    )
    .await;
}

/// Radicale test_mkcalendar_overwrite: MKCALENDAR on an existing collection fails.
#[tokio::test(flavor = "multi_thread")]
async fn mkcalendar_existing_fails() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = user
        .dav
        .mkcalendar(
            &user.col_path(&user.calendar()),
            &mkcalendar_body("X", &["VEVENT"], None),
        )
        .await;
    assert!(
        resp.status == 403 || resp.status == 405 || resp.status == 409,
        "status {}",
        resp.status
    );
}

/// Extended MKCOL (RFC 5689) with an addressbook resourcetype creates an address book.
#[tokio::test(flavor = "multi_thread")]
async fn extended_mkcol_creates_addressbook() {
    let env = env().await;
    let user = env.new_user().await;
    let path = format!("{}new-book/", user.home());
    let body = r#"<?xml version="1.0" encoding="utf-8" ?>
<D:mkcol xmlns:D="DAV:" xmlns:CR="urn:ietf:params:xml:ns:carddav">
  <D:set><D:prop>
    <D:resourcetype><D:collection/><CR:addressbook/></D:resourcetype>
    <D:displayname>New Book</D:displayname>
    <CR:addressbook-description>Created over DAV</CR:addressbook-description>
  </D:prop></D:set>
</D:mkcol>"#;
    legacy_bug(
        "MKCOL is not supported (create_collection raises NotImplementedError)",
        async {
            user.dav.mkcol(&path, body).await.expect_status(201);
            let ms = user
                .dav
                .propfind_props(
                    &path,
                    "0",
                    &[(NS_DAV, "resourcetype"), (NS_DAV, "displayname")],
                )
                .await
                .multistatus();
            let r = ms.expect_response(&path);
            assert!(r.resourcetype_has(NS_CARDDAV, "addressbook"));
            assert_eq!(r.expect_prop(NS_DAV, "displayname").text, "New Book");
            put_ok(
                &user,
                &format!("{path}c.vcf"),
                &simple_vcard("mk-c", "Someone"),
            )
            .await;
            let remote = eventually("address book on server", SYNC_TIMEOUT, || async {
                user.session
                    .list_collections()
                    .await
                    .ok()?
                    .into_iter()
                    .find(|c| c.name.as_deref() == Some("New Book") && !c.deleted)
            })
            .await;
            assert_eq!(remote.col_type, COL_TYPE_CONTACTS);
            assert_eq!(remote.description.as_deref(), Some("Created over DAV"));
        },
    )
    .await;
}

/// Extended MKCOL with a calendar resourcetype (Radicale test_mkcol_make_calendar).
#[tokio::test(flavor = "multi_thread")]
async fn extended_mkcol_creates_calendar() {
    let env = env().await;
    let user = env.new_user().await;
    let path = format!("{}mkcol-cal/", user.home());
    legacy_bug(
        "MKCOL is not supported (create_collection raises NotImplementedError)",
        async {
            user.dav
                .mkcol(&path, &radicale("mkcol_make_calendar.xml"))
                .await
                .expect_status(201);
            let ms = user
                .dav
                .propfind(&path, "0", &radicale("propfind_calendar_color.xml"))
                .await
                .multistatus();
            assert_eq!(
                ms.expect_response(&path)
                    .expect_prop(NS_ICAL, "calendar-color")
                    .text,
                "#BADA55"
            );
        },
    )
    .await;
}

/// Plain MKCOL (no resourcetype) and collections outside the user's home are refused.
#[tokio::test(flavor = "multi_thread")]
async fn mkcol_refusals() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = user.dav.mkcol(&format!("{}plain/", user.home()), "").await;
    legacy_bug("plain MKCOL raises NotImplementedError (500)", async {
        assert!(
            (400..500).contains(&resp.status),
            "plain MKCOL: {}",
            resp.status
        );
    })
    .await;
    let resp = user
        .dav
        .mkcalendar(
            "/someone-else/cal/",
            &mkcalendar_body("X", &["VEVENT"], None),
        )
        .await;
    assert!(
        (400..500).contains(&resp.status),
        "MKCALENDAR outside home: {}",
        resp.status
    );
    let resp = user
        .dav
        .mkcalendar(
            &format!("{}a/b/", user.home()),
            &mkcalendar_body("X", &["VEVENT"], None),
        )
        .await;
    assert!(
        (400..500).contains(&resp.status),
        "nested MKCALENDAR: {}",
        resp.status
    );
}

/// Radicale test_delete_collection: DELETE on a collection deletes it (on the server too).
#[tokio::test(flavor = "multi_thread")]
async fn delete_collection() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(NewCollection::calendar("Keep"))
        .collection(NewCollection::calendar("Doomed"))
        .build()
        .await;
    let doomed = user.collection_named("Doomed");
    let path = user.col_path(&doomed);
    put_ok(
        &user,
        &user.item_path(&doomed, "e.ics"),
        &radicale("event1.ics"),
    )
    .await;
    legacy_bug(
        "DELETE of a collection crashes (local Collection has no delete())",
        async {
            let resp = user.dav.delete(&path).await;
            assert!(
                resp.status == 200 || resp.status == 204,
                "DELETE collection: {}",
                resp.status
            );
            let resp = user
                .dav
                .propfind_props(&path, "0", &[(NS_DAV, "resourcetype")])
                .await;
            assert_eq!(resp.status, 404);
            eventually("collection deleted on server", SYNC_TIMEOUT, || async {
                user.session
                    .collection(&doomed)
                    .await
                    .ok()?
                    .deleted
                    .then_some(())
            })
            .await;
        },
    )
    .await;
    // The other collection is untouched.
    let keep = user.collection_named("Keep");
    user.dav
        .propfind_props(&user.col_path(&keep), "0", &[(NS_DAV, "resourcetype")])
        .await
        .multistatus();
}

/// Deleting the home or root is refused (never delete a whole account by accident).
#[tokio::test(flavor = "multi_thread")]
async fn delete_home_or_root_refused() {
    let env = env().await;
    let user = env.new_user().await;
    for path in [user.home(), "/".to_owned()] {
        let resp = user.dav.delete(&path).await;
        legacy_flaky("DELETE on home/root", async {
            assert!(
                (400..500).contains(&resp.status),
                "DELETE {path}: {}",
                resp.status
            );
        })
        .await;
    }
    // Everything still there.
    user.wait_synced().await;
    for c in &user.collections {
        assert!(
            !user.session.collection(&c.uid).await.unwrap().deleted,
            "{} was deleted",
            c.uid
        );
    }
}

async fn shared_setup(access: CollectionAccessLevel) -> (TestUser, String) {
    let env = env().await;
    let (_, _, owner) = env.etebase_user().await;
    let col = owner
        .create_collection(NewCollection::calendar("Shared"))
        .await
        .unwrap();
    owner
        .create_item(&col, "shared-1", &simple_event("shared-1", "Shared event"))
        .await
        .unwrap();
    let (username, password, session) = env.etebase_user().await;
    owner
        .share_collection(&col, &session, access)
        .await
        .unwrap();
    // Add the invitee to a DAV instance now that it has a collection.
    let inst = env.instance().await;
    let out = inst
        .manage(&["add", &username, "--password", &password])
        .await
        .unwrap();
    let dav_password = etesync_dav_tests::env::parse_password(&out).unwrap();
    let collections = session.list_collections().await.unwrap();
    let dav = etesync_dav_tests::Dav::new(&inst.url, Some((&username, &dav_password)));
    let user = TestUser {
        env,
        instance: inst,
        username,
        password,
        dav_password,
        session,
        dav,
        collections,
    };
    user.wait_synced().await;
    (user, col)
}

/// A collection shared read-only: readable, writes refused, privileges say so.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_shared_collection() {
    let (user, col) = shared_setup(CollectionAccessLevel::ReadOnly).await;
    let path = user.col_path(&col);
    let ms = user
        .dav
        .report(&path, "1", &calendar_query_etag(&[]))
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1);
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_DAV, "current-user-privilege-set")])
        .await
        .multistatus();
    let privs = ms
        .expect_response(&path)
        .expect_prop(NS_DAV, "current-user-privilege-set");
    assert!(privs.has_descendant(NS_DAV, "read"));
    assert!(
        !privs.has_descendant(NS_DAV, "write") && !privs.has_descendant(NS_DAV, "all"),
        "{privs:?}"
    );
    let resp = user
        .dav
        .put(
            &user.item_path(&col, "new.ics"),
            &simple_event("new", "New"),
        )
        .await;
    assert_eq!(resp.status, 403, "PUT into read-only collection");
    let existing = user
        .dav
        .report(&path, "1", &calendar_query_etag(&[]))
        .await
        .multistatus()
        .responses[0]
        .href
        .clone();
    assert_eq!(
        user.dav.delete(&existing).await.status,
        403,
        "DELETE in read-only collection"
    );
    let resp = user
        .dav
        .proppatch(&path, &proppatch_set("<D:displayname>Nope</D:displayname>"))
        .await;
    assert!(
        resp.status == 403 || resp.body.contains("403"),
        "PROPPATCH read-only: {} {}",
        resp.status,
        resp.body
    );
}

/// A collection shared read-write: writes reach the owner.
#[tokio::test(flavor = "multi_thread")]
async fn read_write_shared_collection() {
    let (user, col) = shared_setup(CollectionAccessLevel::ReadWrite).await;
    put_ok(
        &user,
        &user.item_path(&col, "mine.ics"),
        &simple_event("from-invitee", "From invitee"),
    )
    .await;
    eventually("invitee's item on server", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("from-invitee"))
    })
    .await;
}

/// Collections of other types (e.g. etebase.md notes) are not exposed over DAV.
#[tokio::test(flavor = "multi_thread")]
async fn non_dav_collection_types_hidden() {
    let env = env().await;
    let user = env
        .user()
        .await
        .collection(NewCollection::calendar("Cal"))
        .collection(NewCollection::new("etebase.md.note", "Notes"))
        .build()
        .await;
    let ms = user
        .dav
        .propfind_props(&user.home(), "1", &[(NS_DAV, "displayname")])
        .await
        .multistatus();
    let names: Vec<_> = ms
        .responses
        .iter()
        .filter_map(|r| r.prop(NS_DAV, "displayname"))
        .map(|p| p.text.clone())
        .collect();
    assert!(names.contains(&"Cal".to_owned()));
    assert!(!names.contains(&"Notes".to_owned()), "{names:?}");
}
