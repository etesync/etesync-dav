//! Service discovery: well-known URLs, principals, home sets, collection listing, OPTIONS.
//! What every client does first; mostly ported from Radicale's tests plus etesync specifics.

use etesync_dav_tests::*;

/// Intended differences of the Rust implementation in collection properties: a real sync-token
/// (legacy: always empty) and no supported-calendar-component-set on address books (legacy: a
/// bogus `comp name="none"`).
const RUST_DISCOVERY_DIFF: &str =
    "sync-token is implemented; address books don't claim a supported-calendar-component-set";

const CALENDAR_DISCOVERY_PROPS: &[(&str, &str)] = &[
    (NS_DAV, "resourcetype"),
    (NS_DAV, "displayname"),
    (NS_DAV, "current-user-principal"),
    (NS_DAV, "principal-URL"),
    (NS_DAV, "owner"),
    (NS_DAV, "current-user-privilege-set"),
    (NS_DAV, "supported-report-set"),
    (NS_DAV, "sync-token"),
    (NS_CS, "getctag"),
    (NS_CALDAV, "calendar-home-set"),
    (NS_CALDAV, "calendar-user-address-set"),
    (NS_CALDAV, "supported-calendar-component-set"),
    (NS_CALDAV, "calendar-description"),
    (NS_ICAL, "calendar-color"),
    (NS_CARDDAV, "addressbook-home-set"),
    (NS_CARDDAV, "addressbook-description"),
];

/// Radicale test_well_known: `/.well-known/{caldav,carddav}` → 301 to `/` (a 302 breaks TbSync).
#[tokio::test(flavor = "multi_thread")]
async fn well_known_redirects_permanently_to_root() {
    let env = env().await;
    for path in ["/.well-known/caldav", "/.well-known/carddav"] {
        for path in [path.to_owned(), format!("/foo{path}")] {
            let resp = env.instance().await.anonymous().get(&path).await;
            resp.expect_status(301);
            assert_eq!(resp.header("location"), Some("/"), "Location for {path}");
        }
    }
}

/// Clients also PROPFIND the well-known URL directly.
#[tokio::test(flavor = "multi_thread")]
async fn well_known_propfind_redirects() {
    let env = env().await;
    let user = env.new_user().await;
    for path in ["/.well-known/caldav", "/.well-known/carddav"] {
        let resp = user
            .dav
            .propfind_props(path, "0", &[(NS_DAV, "current-user-principal")])
            .await;
        resp.expect_status(301);
        assert_eq!(resp.header("location"), Some("/"));
    }
}

/// Radicale test_well_known_not_found.
#[tokio::test(flavor = "multi_thread")]
async fn well_known_other_paths_not_found() {
    let env = env().await;
    let user = env.new_user().await;
    for path in ["/.well-known", "/.well-known/", "/.well-known/foo"] {
        for path in [path.to_owned(), format!("/foo{path}")] {
            user.dav.get(&path).await.expect_status(404);
        }
    }
}

/// Radicale test_options: OPTIONS advertises DAV compliance classes.
#[tokio::test(flavor = "multi_thread")]
async fn options_advertises_dav_capabilities() {
    let env = env().await;
    let user = env.new_user().await;
    for path in ["/".to_owned(), user.home(), user.col_path(&user.calendar())] {
        let resp = user.dav.options(&path).await;
        resp.expect_status(200);
        let dav = resp
            .header("dav")
            .unwrap_or_else(|| panic!("no DAV header on OPTIONS {path}"));
        let classes: Vec<_> = dav.split(',').map(str::trim).collect();
        for c in ["1", "2", "3", "calendar-access", "addressbook"] {
            assert!(
                classes.contains(&c),
                "DAV header {dav:?} lacks {c} for {path}"
            );
        }
        let allow = resp.header("allow").unwrap_or_default();
        for m in ["PROPFIND", "REPORT", "PUT", "DELETE", "GET", "OPTIONS"] {
            assert!(allow.contains(m), "Allow {allow:?} lacks {m}");
        }
    }
    let mut snap = user.snap("discovery/options");
    snap.record(&user.dav.options("/").await);
    snap.check();
}

/// Radicale test_authorization: current-user-principal on `/` points at the user's home.
#[tokio::test(flavor = "multi_thread")]
async fn current_user_principal() {
    let env = env().await;
    let user = env.new_user().await;
    let ms = user
        .dav
        .propfind_props("/", "0", &[(NS_DAV, "current-user-principal")])
        .await
        .multistatus();
    let prop = ms
        .expect_response("/")
        .expect_prop(NS_DAV, "current-user-principal");
    assert_eq!(prop.hrefs, vec![user.home()]);
}

/// Radicale test_authentication_current_user_principal_hack: asking for current-user-principal
/// without credentials must trigger authentication (DAVx5 doesn't handle RFC 5397's
/// unauthenticated pseudo-principal).
#[tokio::test(flavor = "multi_thread")]
async fn current_user_principal_unauthenticated_asks_for_auth() {
    let env = env().await;
    let resp = env
        .instance()
        .await
        .anonymous()
        .propfind_props("/", "0", &[(NS_DAV, "current-user-principal")])
        .await;
    assert!(
        resp.status == 401 || resp.status == 403,
        "got {}",
        resp.status
    );
    assert!(resp.header("www-authenticate").is_some());
}

/// The principal advertises the home sets; both point at the user's home.
#[tokio::test(flavor = "multi_thread")]
async fn principal_home_sets() {
    let env = env().await;
    let user = env.new_user().await;
    let ms = user
        .dav
        .propfind_props(&user.home(), "0", CALENDAR_DISCOVERY_PROPS)
        .await
        .multistatus();
    let r = ms.expect_response(&user.home());
    assert!(r.resourcetype_has(NS_DAV, "principal"));
    assert!(r.is_collection());
    assert_eq!(
        r.expect_prop(NS_CALDAV, "calendar-home-set").hrefs,
        vec![user.home()]
    );
    assert_eq!(
        r.expect_prop(NS_CARDDAV, "addressbook-home-set").hrefs,
        vec![user.home()]
    );
    assert_eq!(
        r.expect_prop(NS_DAV, "principal-URL").hrefs,
        vec![user.home()]
    );
    assert_eq!(
        r.expect_prop(NS_DAV, "current-user-principal").hrefs,
        vec![user.home()]
    );

    let mut snap = user.snap("discovery/principal_props");
    snap.record(
        &user
            .dav
            .propfind_props(&user.home(), "0", CALENDAR_DISCOVERY_PROPS)
            .await,
    );
    snap.check();
}

/// Radicale test_propfind: root with depth 1 lists itself and the user's principal only.
#[tokio::test(flavor = "multi_thread")]
async fn root_depth1_lists_only_own_principal() {
    let env = env().await;
    let inst = env.instance().await;
    let user = inst.new_user().await;
    let _other = inst.new_user().await;
    legacy_bug(
        "PROPFIND / Depth:1 raises (500): Collection has no `user` attribute",
        async {
            let ms = user
                .dav
                .propfind_props("/", "1", &[(NS_DAV, "resourcetype")])
                .await
                .multistatus();
            let mut hrefs = ms.hrefs();
            hrefs.sort();
            let mut expected = vec!["/".to_owned(), user.home().trim_end_matches('/').to_owned()];
            expected.sort();
            assert_eq!(hrefs, expected);
        },
    )
    .await;
}

/// Home with depth 1: the principal plus one collection per etebase collection, with the right
/// resource types, component sets and names.
#[tokio::test(flavor = "multi_thread")]
async fn home_lists_collections_with_types() {
    let env = env().await;
    let user = env.new_user().await;
    let ms = user
        .dav
        .propfind_props(&user.home(), "1", CALENDAR_DISCOVERY_PROPS)
        .await
        .multistatus();
    assert_eq!(
        ms.responses.len(),
        4,
        "principal + 3 collections: {:?}",
        ms.hrefs()
    );

    let cal = ms.expect_response(&user.col_path(&user.calendar()));
    assert!(cal.resourcetype_has(NS_CALDAV, "calendar") && cal.is_collection());
    assert_eq!(cal.expect_prop(NS_DAV, "displayname").text, "My Calendar");
    assert_eq!(
        cal.expect_prop(NS_CALDAV, "supported-calendar-component-set")
            .child_attr_values("name"),
        ["VEVENT"]
    );

    let tasks = ms.expect_response(&user.col_path(&user.tasks()));
    assert!(tasks.resourcetype_has(NS_CALDAV, "calendar"));
    assert_eq!(tasks.expect_prop(NS_DAV, "displayname").text, "My Tasks");
    assert_eq!(
        tasks
            .expect_prop(NS_CALDAV, "supported-calendar-component-set")
            .child_attr_values("name"),
        ["VTODO"]
    );

    let book = ms.expect_response(&user.col_path(&user.contacts()));
    assert!(book.resourcetype_has(NS_CARDDAV, "addressbook") && book.is_collection());
    assert_eq!(book.expect_prop(NS_DAV, "displayname").text, "My Contacts");

    // Collection hrefs end with "/" (Radicale: "Some clients expect collections to end with /").
    for r in &ms.responses {
        if r.is_collection() {
            assert!(
                r.href.ends_with('/'),
                "collection href without trailing slash: {}",
                r.href
            );
        }
    }

    let mut snap = user
        .snap("discovery/home_depth1")
        .differs_on(Target::Rust, RUST_DISCOVERY_DIFF);
    snap.record(
        &user
            .dav
            .propfind_props(&user.home(), "1", CALENDAR_DISCOVERY_PROPS)
            .await,
    );
    snap.check();
}

/// Collections advertise the reports clients rely on.
#[tokio::test(flavor = "multi_thread")]
async fn supported_report_set() {
    let env = env().await;
    let user = env.new_user().await;
    let cal_path = user.col_path(&user.calendar());
    let resp = user
        .dav
        .propfind_props(&cal_path, "0", &[(NS_DAV, "supported-report-set")])
        .await;
    for r in ["calendar-multiget", "calendar-query", "sync-collection"] {
        assert!(
            resp.body.contains(r),
            "calendar supported-report-set lacks {r}:\n{}",
            resp.body
        );
    }
    let book_path = user.col_path(&user.contacts());
    let resp = user
        .dav
        .propfind_props(&book_path, "0", &[(NS_DAV, "supported-report-set")])
        .await;
    for r in [
        "addressbook-multiget",
        "addressbook-query",
        "sync-collection",
    ] {
        assert!(
            resp.body.contains(r),
            "addressbook supported-report-set lacks {r}:\n{}",
            resp.body
        );
    }
}

/// The address book must not claim calendar properties.
#[tokio::test(flavor = "multi_thread")]
async fn addressbook_has_no_calendar_component_set() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.col_path(&user.contacts());
    let ms = user
        .dav
        .propfind_props(
            &path,
            "0",
            &[(NS_CALDAV, "supported-calendar-component-set")],
        )
        .await
        .multistatus();
    legacy_bug(
        "address books report supported-calendar-component-set = [none]",
        async {
            assert_ne!(
                ms.expect_response(&path)
                    .prop_status(NS_CALDAV, "supported-calendar-component-set"),
                Some(200)
            );
        },
    )
    .await;
}

/// Radicale test_propfind_nonexistent: unknown properties come back 404 in a propstat.
#[tokio::test(flavor = "multi_thread")]
async fn propfind_nonexistent_property_is_404() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.col_path(&user.calendar());
    let ms = user
        .dav
        .propfind_props(&path, "0", &[("http://example.com/ns/", "nope")])
        .await
        .multistatus();
    assert_eq!(
        ms.expect_response(&path)
            .prop_status("http://example.com/ns/", "nope"),
        Some(404)
    );
}

/// PROPFIND with an empty body means allprop (RFC 4918 §9.1). Clients such as macOS send it.
#[tokio::test(flavor = "multi_thread")]
async fn propfind_allprop_empty_body() {
    let env = env().await;
    let user = env.new_user().await;
    legacy_bug(
        "allprop crashes (500): etebase meta keys like 'mtime' aren't DAV property names",
        async {
            let ms = user.dav.propfind(&user.home(), "1", "").await.multistatus();
            let cal = ms.expect_response(&user.col_path(&user.calendar()));
            assert!(cal.resourcetype_has(NS_CALDAV, "calendar"));
            assert_eq!(cal.expect_prop(NS_DAV, "displayname").text, "My Calendar");
        },
    )
    .await;
}

/// Radicale test_propfind_allprop (explicit <allprop/> body): collection has a sync-token and
/// items have an ETag.
#[tokio::test(flavor = "multi_thread")]
async fn propfind_allprop_explicit() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    crate::common::put_ok(
        &user,
        &user.item_path(&col, "event.ics"),
        &fixtures::radicale("event1.ics"),
    )
    .await;
    let allprop = fixtures::radicale("allprop.xml");
    legacy_bug("allprop crashes (500) on etebase collections", async {
        let ms = user
            .dav
            .propfind(&user.col_path(&col), "0", &allprop)
            .await
            .multistatus();
        assert!(
            !ms.expect_response(&user.col_path(&col))
                .expect_prop(NS_DAV, "sync-token")
                .text
                .is_empty()
        );
    })
    .await;
    let item = user.item_path(&col, "event.ics");
    let ms = user.dav.propfind(&item, "0", &allprop).await.multistatus();
    assert!(
        !ms.expect_response(&item)
            .expect_prop(NS_DAV, "getetag")
            .text
            .is_empty()
    );
}

/// Radicale test_propfind_propname.
#[tokio::test(flavor = "multi_thread")]
async fn propfind_propname() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let item = user.item_path(&col, "event.ics");
    crate::common::put_ok(&user, &item, &fixtures::radicale("event1.ics")).await;
    let propname = fixtures::radicale("propname.xml");
    legacy_bug("propname crashes (500) on etebase collections", async {
        let ms = user
            .dav
            .propfind(&user.col_path(&col), "0", &propname)
            .await
            .multistatus();
        let r = ms.expect_response(&user.col_path(&col));
        let (prop, status) = r
            .prop_with_status(NS_DAV, "sync-token")
            .expect("sync-token listed");
        assert_eq!(status, 200);
        assert!(prop.text.is_empty(), "propname must not include values");
    })
    .await;
    let ms = user.dav.propfind(&item, "0", &propname).await.multistatus();
    let (prop, status) = ms
        .expect_response(&item)
        .prop_with_status(NS_DAV, "getetag")
        .expect("getetag listed");
    assert_eq!(status, 200);
    assert!(prop.text.is_empty());
}

/// Radicale test_propfind: collection depth 1 lists the collection and its items.
#[tokio::test(flavor = "multi_thread")]
async fn collection_depth1_lists_items() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let item = user.item_path(&col, "event.ics");
    crate::common::put_ok(&user, &item, &fixtures::radicale("event1.ics")).await;
    let ms = user
        .dav
        .propfind_props(&user.col_path(&col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    let mut hrefs = ms.hrefs();
    hrefs.sort();
    assert_eq!(
        hrefs,
        vec![user.col_path(&col).trim_end_matches('/').to_owned(), item]
    );
}

/// The calendar-user-address-set / owner / privilege set are reported for collections; this
/// snapshot pins the whole property surface a typical client (Thunderbird/Apple) asks for.
#[tokio::test(flavor = "multi_thread")]
async fn collection_property_surface() {
    let env = env().await;
    let user = env.new_user().await;
    let mut snap = user
        .snap("discovery/collection_props")
        .differs_on(Target::Rust, RUST_DISCOVERY_DIFF);
    for col in [user.calendar(), user.tasks(), user.contacts()] {
        snap.record(
            &user
                .dav
                .propfind_props(&user.col_path(&col), "0", CALENDAR_DISCOVERY_PROPS)
                .await,
        );
    }
    snap.check();
}

/// Read-write collections grant write privileges to their owner.
#[tokio::test(flavor = "multi_thread")]
async fn privileges_on_own_collection() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.col_path(&user.calendar());
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_DAV, "current-user-privilege-set")])
        .await
        .multistatus();
    let prop = ms
        .expect_response(&path)
        .expect_prop(NS_DAV, "current-user-privilege-set");
    for p in ["read", "write"] {
        assert!(
            prop.has_descendant(NS_DAV, p),
            "privilege {p} missing: {prop:?}"
        );
    }
}

/// Non-existent collections and items are 404, not 500.
#[tokio::test(flavor = "multi_thread")]
async fn missing_collection_and_item_are_404() {
    let env = env().await;
    let user = env.new_user().await;
    let missing_col = user.col_path("doesnotexistdoesnotexistdoesnotexist");
    legacy_bug(
        "PROPFIND on a missing collection: rights check raises (500)",
        async {
            let resp = user
                .dav
                .propfind_props(&missing_col, "0", &[(NS_DAV, "resourcetype")])
                .await;
            assert_eq!(resp.status, 404, "body: {}", resp.body);
        },
    )
    .await;
    let missing_item = user.item_path(&user.calendar(), "nope.ics");
    user.dav.get(&missing_item).await.expect_status(404);
    let resp = user
        .dav
        .propfind_props(&missing_item, "0", &[(NS_DAV, "getetag")])
        .await;
    assert_eq!(resp.status, 404);
}
