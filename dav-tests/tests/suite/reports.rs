//! Other REPORTs: multiget, report on an item, free-busy, expand, getcontenttype.

use etesync_dav_tests::fixtures::radicale;
use etesync_dav_tests::*;

use crate::common::*;

/// calendar-multiget returns exactly the requested items, with a 404 response for missing ones.
#[tokio::test(flavor = "multi_thread")]
async fn calendar_multiget() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let (a, b, missing) = (
        user.item_path(&col, "a.ics"),
        user.item_path(&col, "b.ics"),
        user.item_path(&col, "missing.ics"),
    );
    let c = user.item_path(&col, "c.ics");
    put_ok(&user, &a, &simple_event("a", "A")).await;
    put_ok(&user, &b, &simple_event("b", "B")).await;
    put_ok(&user, &c, &simple_event("c", "C")).await;
    let resp = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            &multiget_body(&a, &[&a, &b, &missing]),
        )
        .await;
    let ms = resp.multistatus();
    assert_eq!(ms.responses.len(), 3, "{:?}", ms.hrefs());
    assert!(
        ms.expect_response(&a)
            .expect_prop(NS_CALDAV, "calendar-data")
            .text
            .contains("SUMMARY:A")
    );
    assert!(
        ms.expect_response(&b)
            .expect_prop(NS_CALDAV, "calendar-data")
            .text
            .contains("SUMMARY:B")
    );
    let m = ms.expect_response(&missing);
    assert_eq!(m.status, Some(404), "missing href must be 404: {m:?}");
    let mut snap = user.snap("reports/calendar_multiget");
    snap.record(&resp);
    snap.check();
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_multiget() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.contacts();
    let (a, missing) = (
        user.item_path(&col, "a.vcf"),
        user.item_path(&col, "missing.vcf"),
    );
    put_ok(&user, &a, &radicale("contact1.vcf")).await;
    let resp = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            &multiget_body(&a, &[&a, &missing]),
        )
        .await;
    let ms = resp.multistatus();
    assert!(
        ms.expect_response(&a)
            .expect_prop(NS_CARDDAV, "address-data")
            .text
            .contains("UID:contact1")
    );
    assert_eq!(ms.expect_response(&missing).status, Some(404));
    let mut snap = user.snap("reports/addressbook_multiget");
    snap.record(&resp);
    snap.check();
}

/// Multiget with percent-encoded and absolute-URL hrefs (clients send both).
#[tokio::test(flavor = "multi_thread")]
async fn multiget_href_forms() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "with%20space.ics");
    put_ok(&user, &path, &simple_event("sp", "Space")).await;
    let absolute = format!("{}{}", user.instance.url, path);
    for href in [path.clone(), absolute] {
        let ms = user
            .dav
            .report(&user.col_path(&col), "1", &multiget_body(&path, &[&href]))
            .await
            .multistatus();
        assert_eq!(ms.responses.len(), 1, "href form {href}");
        assert!(
            ms.responses[0]
                .expect_prop(NS_CALDAV, "calendar-data")
                .text
                .contains("SUMMARY:Space"),
            "href {href}"
        );
    }
}

/// Radicale test_report_item: a calendar-query on an item URL returns just that item.
#[tokio::test(flavor = "multi_thread")]
async fn report_on_item() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.calendar(), "event.ics");
    put_ok(&user, &path, &radicale("event1.ics")).await;
    let ms = user
        .dav
        .report(&path, "0", &calendar_query_etag(&[]))
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1);
    assert!(
        !ms.expect_response(&path)
            .expect_prop(NS_DAV, "getetag")
            .text
            .is_empty()
    );
}

/// Radicale test_report_free_busy, in the RFC 4791 §7.10 form: one VFREEBUSY with a FREEBUSY
/// period per busy instance (Radicale 3.2.3 emits one VFREEBUSY per instance instead).
#[tokio::test(flavor = "multi_thread")]
async fn free_busy_report() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    for i in [1, 2, 10] {
        let name = format!("event{i}.ics");
        put_ok(&user, &user.item_path(&col, &name), &radicale(&name)).await;
    }
    legacy_bug(
        "free-busy-query unsupported (Radicale 3.2.0 answers with a bare 207 listing)",
        async {
            let resp = user
                .dav
                .report(
                    &user.col_path(&col),
                    "1",
                    r#"<?xml version="1.0" encoding="utf-8" ?>
<C:free-busy-query xmlns:C="urn:ietf:params:xml:ns:caldav">
    <C:time-range start="20130901T140000Z" end="20130908T220000Z"/>
</C:free-busy-query>"#,
                )
                .await;
            resp.expect_status(200);
            assert!(
                resp.header("content-type")
                    .unwrap_or_default()
                    .starts_with("text/calendar")
            );
            assert_eq!(
                resp.body.matches("BEGIN:VFREEBUSY").count(),
                1,
                "{}",
                resp.body
            );
            let lines = fixtures::prop_lines(&resp.body, "FREEBUSY");
            assert_eq!(
                lines.iter().filter(|l| l.contains("FBTYPE=BUSY")).count(),
                2,
                "{lines:?}"
            );
            assert_eq!(
                lines.iter().filter(|l| l.contains("FBTYPE=FREE")).count(),
                1,
                "{lines:?}"
            );
        },
    )
    .await;
}

fn expand_query(expand: bool) -> String {
    let expand = if expand {
        r#"<C:expand start="20060103T000000Z" end="20060105T000000Z"/>"#
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
    <D:prop><C:calendar-data>{expand}</C:calendar-data></D:prop>
    <C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
        <C:time-range start="20060103T000000Z" end="20060105T000000Z"/>
    </C:comp-filter></C:comp-filter></C:filter>
</C:calendar-query>"#
    )
}

/// Radicale test_report_with_expand_property.
#[tokio::test(flavor = "multi_thread")]
async fn report_with_expand() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event_daily_rrule.ics");
    put_ok(&user, &path, &radicale("event_daily_rrule.ics")).await;

    let ms = user
        .dav
        .report(&user.col_path(&col), "1", &expand_query(false))
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1);
    let data = &ms
        .expect_response(&path)
        .expect_prop(NS_CALDAV, "calendar-data")
        .text;
    assert!(data.contains("RRULE"));
    assert!(data.contains("BEGIN:VTIMEZONE"));
    assert!(!data.contains("RECURRENCE-ID"));
    assert_eq!(fixtures::prop_values(data, "UID"), ["event_daily_rrule"]);

    let ms = user
        .dav
        .report(&user.col_path(&col), "1", &expand_query(true))
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1);
    let data = &ms
        .expect_response(&path)
        .expect_prop(NS_CALDAV, "calendar-data")
        .text;
    assert!(!data.contains("RRULE"), "{data}");
    assert!(!data.contains("BEGIN:VTIMEZONE"), "{data}");
    assert_eq!(
        fixtures::prop_values(data, "UID"),
        ["event_daily_rrule", "event_daily_rrule"]
    );
    let mut rids = fixtures::prop_lines(data, "RECURRENCE-ID");
    rids.sort();
    assert_eq!(
        rids,
        [
            "RECURRENCE-ID:20060103T170000Z",
            "RECURRENCE-ID:20060104T170000Z"
        ]
    );
    // RFC 4791 §9.6.5: each instance carries its own start. (Radicale's own test asserts the
    // master DTSTART on every instance, which is what it outputs.)
    let data = data.clone();
    legacy_bug(LEGACY_EXPAND_DTSTART, async {
        let mut starts = fixtures::prop_lines(&data, "DTSTART");
        starts.sort();
        assert_eq!(
            starts,
            ["DTSTART:20060103T170000Z", "DTSTART:20060104T170000Z"],
            "{data}"
        );
    })
    .await;
}

/// Radicale test_report_with_expand_property_all_day_event.
#[tokio::test(flavor = "multi_thread")]
async fn report_with_expand_all_day() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "event_full_day_rrule.ics");
    legacy_bug(
        "all-day RRULE fixture fails to parse with the pinned vobject (PUT 500)",
        async {
            put_ok(&user, &path, &radicale("event_full_day_rrule.ics")).await;

            let ms = user
                .dav
                .report(&user.col_path(&col), "1", &expand_query(false))
                .await
                .multistatus();
            let data = &ms
                .expect_response(&path)
                .expect_prop(NS_CALDAV, "calendar-data")
                .text;
            assert!(data.contains("RRULE"));
            assert!(!data.contains("RECURRENCE-ID"));

            let ms = user
                .dav
                .report(&user.col_path(&col), "1", &expand_query(true))
                .await
                .multistatus();
            let data = &ms
                .expect_response(&path)
                .expect_prop(NS_CALDAV, "calendar-data")
                .text;
            assert!(!data.contains("RRULE"));
            assert!(!data.contains("BEGIN:VTIMEZONE"));
            assert_eq!(fixtures::prop_values(data, "UID").len(), 3);
            // Dates only: RECURRENCE-ID may carry VALUE=DATE (RFC 5545 requires it for dates).
            let date_of = |l: &String| l.rsplit(':').next().unwrap().to_owned();
            let sorted_dates = |name: &str| {
                let mut v: Vec<String> = fixtures::prop_lines(data, name)
                    .iter()
                    .map(date_of)
                    .collect();
                v.sort();
                v
            };
            assert_eq!(
                sorted_dates("RECURRENCE-ID"),
                ["20060103", "20060104", "20060105"],
                "{data}"
            );
            // Each all-day instance keeps its own date (RFC 4791 §9.6.5).
            assert_eq!(
                sorted_dates("DTSTART"),
                ["20060103", "20060104", "20060105"],
                "{data}"
            );
            assert_eq!(
                sorted_dates("DTEND"),
                ["20060104", "20060105", "20060106"],
                "{data}"
            );
        },
    )
    .await;
}

/// Radicale test_calendar_getcontenttype: includes the component.
#[tokio::test(flavor = "multi_thread")]
async fn calendar_getcontenttype() {
    let env = env().await;
    let user = env.new_user().await;
    for (col, name, comp) in [
        (user.calendar(), "event1.ics", "VEVENT"),
        (user.tasks(), "todo1.ics", "VTODO"),
        (user.calendar(), "journal1.ics", "VJOURNAL"),
    ] {
        let path = user.item_path(&col, &format!("ct-{name}"));
        put_ok(&user, &path, &radicale(name)).await;
        let body = r#"<?xml version="1.0" encoding="utf-8" ?>
<C:calendar-query xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop xmlns:D="DAV:"><D:getcontenttype /></D:prop></C:calendar-query>"#;
        let ms = user.dav.report(&path, "0", body).await.multistatus();
        let ct = &ms
            .expect_response(&path)
            .expect_prop(NS_DAV, "getcontenttype")
            .text;
        assert_eq!(ct, &format!("text/calendar;charset=utf-8;component={comp}"));
    }
}

/// Radicale test_addressbook_getcontenttype.
#[tokio::test(flavor = "multi_thread")]
async fn addressbook_getcontenttype() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.item_path(&user.contacts(), "test.vcf");
    put_ok(&user, &path, &radicale("contact1.vcf")).await;
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_DAV, "getcontenttype")])
        .await
        .multistatus();
    assert_eq!(
        ms.expect_response(&path)
            .expect_prop(NS_DAV, "getcontenttype")
            .text,
        "text/vcard;charset=utf-8"
    );
}

/// An unknown REPORT doesn't crash the server. (Radicale answers leniently with a 207; we only
/// require that it isn't a server error.)
#[tokio::test(flavor = "multi_thread")]
async fn unsupported_report_refused() {
    let env = env().await;
    let user = env.new_user().await;
    let resp = user
        .dav
        .report(
            &user.col_path(&user.calendar()),
            "1",
            r#"<?xml version="1.0"?><X:unknown-report xmlns:X="http://example.com/"/>"#,
        )
        .await;
    assert!(
        resp.status < 500 || resp.status == 501,
        "status {}",
        resp.status
    );
}

/// Malformed XML bodies are 400, not 500.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_xml_is_400() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.col_path(&user.calendar());
    assert_eq!(user.dav.report(&col, "1", "<not-closed>").await.status, 400);
    assert_eq!(
        user.dav.propfind(&col, "0", "<not-closed>").await.status,
        400
    );
    assert_eq!(user.dav.proppatch(&col, "<not-closed>").await.status, 400);
}
