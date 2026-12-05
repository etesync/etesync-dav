//! calendar-query / addressbook-query filters. Ported from Radicale's test_*_filter tests; each
//! Radicale `_test_filter` call becomes one `query` against a shared fixture collection.

use etesync_dav_tests::*;

use crate::common::{FilterFixture as F, Kind, time_range_filter as tr};

fn nickname(match_type: Option<&str>, text: &str) -> String {
    let mt = match_type
        .map(|m| format!(r#" match-type="{m}""#))
        .unwrap_or_default();
    format!(
        r#"<C:prop-filter name="NICKNAME"><C:text-match collation="i;unicode-casemap"{mt}>{text}</C:text-match></C:prop-filter>"#
    )
}

fn prop_text(prop: &str, text: &str) -> String {
    format!(
        r#"<C:prop-filter name="{prop}"><C:text-match collation="i;unicode-casemap">{text}</C:text-match></C:prop-filter>"#
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_empty_filter() {
    let f = F::new(Kind::Contact, [1]).await;
    F::check(&f.query(&[""]).await, &["contact1.vcf"], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_prop_filter() {
    let f = F::new(Kind::Contact, [1]).await;
    let c = "contact1.vcf";
    for (mt, text, matches) in [
        (Some("contains"), "es", true),
        (None, "es", true),
        (Some("contains"), "a", false),
        (Some("equals"), "test", true),
        (Some("equals"), "tes", false),
        (Some("equals"), "est", false),
        (Some("starts-with"), "tes", true),
        (Some("starts-with"), "est", false),
        (Some("ends-with"), "est", true),
        (Some("ends-with"), "tes", false),
    ] {
        let res = f.query(&[&nickname(mt, text)]).await;
        assert_eq!(
            res.iter().any(|r| r == c),
            matches,
            "NICKNAME {mt:?} {text:?}: {res:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_prop_filter_any() {
    let f = F::new(Kind::Contact, [1]).await;
    let both = format!(
        "{}{}",
        prop_text("NICKNAME", "test"),
        prop_text("EMAIL", "test")
    );
    F::check(
        &f.query_test(&[&both], Some("anyof")).await,
        &["contact1.vcf"],
        &[],
    );
    let one = format!(
        "{}{}",
        prop_text("NICKNAME", "a"),
        prop_text("EMAIL", "test")
    );
    F::check(
        &f.query_test(&[&one], Some("anyof")).await,
        &[],
        &["contact1.vcf"],
    );
    // Default test is anyof.
    F::check(&f.query_test(&[&both], None).await, &["contact1.vcf"], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn addressbook_prop_filter_all() {
    let f = F::new(Kind::Contact, [1]).await;
    let a = format!(
        "{}{}",
        prop_text("NICKNAME", "tes"),
        prop_text("NICKNAME", "est")
    );
    F::check(
        &f.query_test(&[&a], Some("allof")).await,
        &["contact1.vcf"],
        &[],
    );
    let b = format!(
        "{}{}",
        prop_text("NICKNAME", "test"),
        prop_text("EMAIL", "test")
    );
    F::check(
        &f.query_test(&[&b], Some("allof")).await,
        &[],
        &["contact1.vcf"],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn calendar_empty_filter() {
    let f = F::new(Kind::Event, [1]).await;
    F::check(&f.query(&[""]).await, &["event1.ics"], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn calendar_tag_filter() {
    let f = F::new(Kind::Event, [1]).await;
    F::check(
        &f.query(&[r#"<C:comp-filter name="VCALENDAR"></C:comp-filter>"#])
            .await,
        &["event1.ics"],
        &[],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn item_tag_filter() {
    let f = F::new(Kind::Event, [1]).await;
    let q = |c: &str| {
        format!(
            r#"<C:comp-filter name="VCALENDAR"><C:comp-filter name="{c}"></C:comp-filter></C:comp-filter>"#
        )
    };
    F::check(&f.query(&[&q("VEVENT")]).await, &["event1.ics"], &[]);
    F::check(&f.query(&[&q("VTODO")]).await, &[], &["event1.ics"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn item_not_tag_filter() {
    let f = F::new(Kind::Event, [1]).await;
    let q = |c: &str| {
        format!(
            r#"<C:comp-filter name="VCALENDAR"><C:comp-filter name="{c}"><C:is-not-defined /></C:comp-filter></C:comp-filter>"#
        )
    };
    F::check(&f.query(&[&q("VEVENT")]).await, &[], &["event1.ics"]);
    F::check(&f.query(&[&q("VTODO")]).await, &["event1.ics"], &[]);
}

fn vevent(inner: &str) -> String {
    format!(
        r#"<C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">{inner}</C:comp-filter></C:comp-filter>"#
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn item_prop_filter() {
    let f = F::new(Kind::Event, [1]).await;
    F::check(
        &f.query(&[&vevent(r#"<C:prop-filter name="SUMMARY"></C:prop-filter>"#)])
            .await,
        &["event1.ics"],
        &[],
    );
    F::check(
        &f.query(&[&vevent(r#"<C:prop-filter name="UNKNOWN"></C:prop-filter>"#)])
            .await,
        &[],
        &["event1.ics"],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn item_not_prop_filter() {
    let f = F::new(Kind::Event, [1]).await;
    let q = |p: &str| {
        vevent(&format!(
            r#"<C:prop-filter name="{p}"><C:is-not-defined /></C:prop-filter>"#
        ))
    };
    F::check(&f.query(&[&q("SUMMARY")]).await, &[], &["event1.ics"]);
    F::check(&f.query(&[&q("UNKNOWN")]).await, &["event1.ics"], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn multiple_filters() {
    let f = F::new(Kind::Event, [1]).await;
    let summary_undefined =
        vevent(r#"<C:prop-filter name="SUMMARY"><C:is-not-defined /></C:prop-filter>"#);
    let unknown_undefined =
        vevent(r#"<C:prop-filter name="UNKNOWN"><C:is-not-defined /></C:prop-filter>"#);
    let summary_defined = vevent(r#"<C:prop-filter name="SUMMARY"></C:prop-filter>"#);
    F::check(
        &f.query(&[&summary_undefined, &unknown_undefined]).await,
        &[],
        &["event1.ics"],
    );
    F::check(
        &f.query(&[&summary_defined, &unknown_undefined]).await,
        &["event1.ics"],
        &[],
    );
    let combined = vevent(
        r#"<C:prop-filter name="SUMMARY"></C:prop-filter><C:prop-filter name="UNKNOWN"><C:is-not-defined /></C:prop-filter>"#,
    );
    F::check(&f.query(&[&combined]).await, &["event1.ics"], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_match_filter() {
    let f = F::new(Kind::Event, [1]).await;
    let q = |prop: &str, attrs: &str, text: &str| {
        vevent(&format!(
            r#"<C:prop-filter name="{prop}"><C:text-match{attrs}>{text}</C:text-match></C:prop-filter>"#
        ))
    };
    F::check(
        &f.query(&[&q("SUMMARY", "", "event")]).await,
        &["event1.ics"],
        &[],
    );
    F::check(
        &f.query(&[&q("CATEGORIES", "", "some_category1")]).await,
        &["event1.ics"],
        &[],
    );
    F::check(
        &f.query(&[&q(
            "CATEGORIES",
            r#" collation="i;octet""#,
            "some_category1",
        )])
        .await,
        &["event1.ics"],
        &[],
    );
    F::check(
        &f.query(&[&q("UNKNOWN", "", "event")]).await,
        &[],
        &["event1.ics"],
    );
    F::check(
        &f.query(&[&q("SUMMARY", "", "unknown")]).await,
        &[],
        &["event1.ics"],
    );
    F::check(
        &f.query(&[&q("SUMMARY", r#" negate-condition="yes""#, "event")])
            .await,
        &[],
        &["event1.ics"],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn param_filter() {
    let f = F::new(Kind::Event, [1]).await;
    let q = |param: &str, inner: &str| {
        vevent(&format!(
            r#"<C:prop-filter name="ATTENDEE"><C:param-filter name="{param}">{inner}</C:param-filter></C:prop-filter>"#
        ))
    };
    let tm = |t: &str| format!(r#"<C:text-match collation="i;ascii-casemap">{t}</C:text-match>"#);
    F::check(
        &f.query(&[&q("PARTSTAT", &tm("ACCEPTED"))]).await,
        &["event1.ics"],
        &[],
    );
    F::check(
        &f.query(&[&q("PARTSTAT", &tm("UNKNOWN"))]).await,
        &[],
        &["event1.ics"],
    );
    F::check(
        &f.query(&[&q("PARTSTAT", "<C:is-not-defined />")]).await,
        &[],
        &["event1.ics"],
    );
    F::check(
        &f.query(&[&q("UNKNOWN", "<C:is-not-defined />")]).await,
        &["event1.ics"],
        &[],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_events() {
    let f = F::new(Kind::Event, 1..=9).await;
    let ev = |n: &[u32]| {
        n.iter()
            .map(|i| format!("event{i}.ics"))
            .collect::<Vec<_>>()
    };
    let check = |res: &[String], present: &[u32], absent: &[u32]| {
        let (p, a) = (ev(present), ev(absent));
        F::check(
            res,
            &p.iter().map(String::as_str).collect::<Vec<_>>(),
            &a.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    };
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20130801T000000Z"),
            Some("20131001T000000Z"),
        )])
        .await,
        &[1, 2, 3, 4, 5],
        &[],
    );
    check(
        &f.query(&[&tr(
            "VTODO",
            Some("20130801T000000Z"),
            Some("20131001T000000Z"),
        )])
        .await,
        &[],
        &[1],
    );
    let with_param = r#"<C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT"><C:prop-filter name="ATTENDEE"><C:param-filter name="PARTSTAT"><C:is-not-defined /></C:param-filter></C:prop-filter><C:time-range start="20130801T000000Z" end="20131001T000000Z"/></C:comp-filter></C:comp-filter>"#;
    check(&f.query(&[with_param]).await, &[], &[1, 2, 3, 4, 5]);
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20130902T000000Z"),
            Some("20131001T000000Z"),
        )])
        .await,
        &[2, 3, 4, 5],
        &[1],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20130903T000000Z"),
            Some("20130908T000000Z"),
        )])
        .await,
        &[3, 4, 5],
        &[1, 2],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20130903T000000Z"),
            Some("20130904T000000Z"),
        )])
        .await,
        &[3],
        &[1, 2, 4, 5],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20130805T000000Z"),
            Some("20130810T000000Z"),
        )])
        .await,
        &[],
        &[1, 2, 3, 4, 5],
    );
    // Radicale HACK note: VObject doesn't match RECURRENCE-ID to recurrences; the overwritten
    // recurrence is still used for filtering. Kept as Radicale asserts it.
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20170601T063000Z"),
            Some("20170601T070000Z"),
        )])
        .await,
        &[6, 7, 8, 9],
        &[],
    );
    check(
        &f.query(&[&tr("VEVENT", Some("20170701T060000Z"), None)])
            .await,
        &[6, 7, 8],
        &[9],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20170702T070000Z"),
            Some("20170704T060000Z"),
        )])
        .await,
        &[],
        &[6, 7, 8, 9],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20170602T075959Z"),
            Some("20170602T080000Z"),
        )])
        .await,
        &[9],
        &[],
    );
    check(
        &f.query(&[&tr(
            "VEVENT",
            Some("20170602T080000Z"),
            Some("20170603T083000Z"),
        )])
        .await,
        &[],
        &[9],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_events_rrule() {
    let f = F::new(Kind::Event, [1, 2]).await;
    let q = |s, e| f.query_owned(tr("VEVENT", Some(s), Some(e)));
    F::check(
        &q("20130801T000000Z", "20131001T000000Z").await,
        &["event1.ics", "event2.ics"],
        &[],
    );
    F::check(
        &q("20140801T000000Z", "20141001T000000Z").await,
        &["event2.ics"],
        &["event1.ics"],
    );
    F::check(
        &q("20120801T000000Z", "20121001T000000Z").await,
        &[],
        &["event1.ics", "event2.ics"],
    );
    F::check(
        &q("20130903T000000Z", "20130907T000000Z").await,
        &[],
        &["event1.ics", "event2.ics"],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_todos() {
    let f = F::new(Kind::Todo, 1..=9).await;
    let t = |n: &[u32]| n.iter().map(|i| format!("todo{i}.ics")).collect::<Vec<_>>();
    let check = |res: &[String], present: &[u32], absent: &[u32]| {
        let (p, a) = (t(present), t(absent));
        F::check(
            res,
            &p.iter().map(String::as_str).collect::<Vec<_>>(),
            &a.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    };
    let q = |s, e| f.query_owned(tr("VTODO", Some(s), Some(e)));
    check(
        &q("20130801T000000Z", "20131001T000000Z").await,
        &[1, 2, 3, 4, 5, 6, 7, 8],
        &[],
    );
    check(
        &q("20130901T160000Z", "20130901T183000Z").await,
        &[2, 3, 7, 8],
        &[1, 4, 5, 6],
    );
    check(&q("20130903T160000Z", "20130901T183000Z").await, &[], &[2]);
    check(&q("20130903T160000Z", "20130901T173000Z").await, &[], &[2]);
    check(&q("20130903T160000Z", "20130903T173000Z").await, &[], &[3]);
    check(&q("20130903T160000Z", "20130803T203000Z").await, &[7], &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_todos_rrule() {
    let f = F::new(Kind::Todo, [1, 2, 9]).await;
    let q = |s, e| f.query_owned(tr("VTODO", Some(s), Some(e)));
    F::check(
        &q("20130801T000000Z", "20131001T000000Z").await,
        &["todo1.ics", "todo2.ics", "todo9.ics"],
        &[],
    );
    F::check(
        &q("20140801T000000Z", "20141001T000000Z").await,
        &["todo2.ics", "todo9.ics"],
        &["todo1.ics"],
    );
    F::check(
        &q("20140902T000000Z", "20140903T000000Z").await,
        &["todo2.ics"],
        &["todo1.ics"],
    );
    F::check(
        &q("20140904T000000Z", "20140914T000000Z").await,
        &[],
        &["todo1.ics", "todo2.ics"],
    );
    F::check(
        &q("20130902T000000Z", "20130906T235959Z").await,
        &[],
        &["todo9.ics"],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_journals() {
    let f = F::new(Kind::Journal, [1, 2, 3]).await;
    let q = |s, e| f.query_owned(tr("VJOURNAL", Some(s), Some(e)));
    let (j1, j2, j3) = ("journal1.ics", "journal2.ics", "journal3.ics");
    F::check(
        &q("19991229T000000Z", "20000202T000000Z").await,
        &[j2, j3],
        &[j1],
    );
    F::check(
        &q("19981229T000000Z", "19991012T000000Z").await,
        &[],
        &[j1, j2, j3],
    );
    F::check(
        &q("20131229T000000Z", "21520202T000000Z").await,
        &[j2],
        &[j1, j3],
    );
    F::check(
        &q("20000101T000000Z", "20000202T000000Z").await,
        &[j2, j3],
        &[j1],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn time_range_filter_journals_rrule() {
    let f = F::new(Kind::Journal, [1, 2]).await;
    let q = |s, e| f.query_owned(tr("VJOURNAL", Some(s), Some(e)));
    let (j1, j2) = ("journal1.ics", "journal2.ics");
    F::check(
        &q("19991229T000000Z", "20000202T000000Z").await,
        &[j2],
        &[j1],
    );
    F::check(
        &q("20051229T000000Z", "20060202T000000Z").await,
        &[j2],
        &[j1],
    );
    F::check(
        &q("20060102T000000Z", "20060202T000000Z").await,
        &[],
        &[j1, j2],
    );
}

/// Thunderbird's standard sync query: all VEVENTs in a window, with calendar-data.
#[tokio::test(flavor = "multi_thread")]
async fn thunderbird_style_query_returns_data() {
    let f = F::new(Kind::Event, [1, 2, 3]).await;
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:prop><D:getetag/><C:calendar-data/></D:prop>
  <C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
    <C:time-range start="20130801T000000Z" end="20131001T000000Z"/>
  </C:comp-filter></C:comp-filter></C:filter>
</C:calendar-query>"#;
    let user = &f.user;
    let resp = user.dav.report(&user.col_path(&f.col), "1", body).await;
    let ms = resp.multistatus();
    assert_eq!(ms.responses.len(), 3);
    for r in &ms.responses {
        assert!(
            r.expect_prop(NS_CALDAV, "calendar-data")
                .text
                .contains("BEGIN:VEVENT")
        );
    }
    let mut snap = user.snap("filters/thunderbird_query").differs_on(
        Target::Rust,
        "objects are served as stored; legacy re-serialised them with vobject (e.g. DATE values with a TZID became VALUE=DATE;X-VOBJ-ORIGINAL-TZID)",
    );
    snap.record(&resp);
    snap.check();
}
