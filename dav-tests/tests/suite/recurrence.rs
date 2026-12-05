//! Recurring events and tasks, beyond the Radicale ports in `filters`: time zones and DST,
//! EXDATE/RDATE, moved instances (RECURRENCE-ID overrides), COUNT/UNTIL, infinite rules queried
//! far in the future, all-day series, custom VTIMEZONEs, expand, free-busy, and editing a series
//! (adding exceptions) over DAV and from other devices.

use etesync_dav_tests::fixtures::{prop_lines, prop_values};
use etesync_dav_tests::*;

use crate::common::*;

const VTIMEZONE_NEW_YORK: &str = "BEGIN:VTIMEZONE\r\nTZID:America/New_York\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nTZNAME:EDT\r\nDTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\r\nEND:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nTZNAME:EST\r\nDTSTART:19701101T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";

/// A custom (non-IANA) zone, UTC+05:30 without DST, as some clients (Outlook) define them.
const VTIMEZONE_CUSTOM: &str = "BEGIN:VTIMEZONE\r\nTZID:Custom India Zone\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0530\r\nTZOFFSETTO:+0530\r\nTZNAME:IST\r\nDTSTART:16010101T000000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";

/// Build a VCALENDAR with optional VTIMEZONE and the given component blocks.
fn cal(vtimezone: Option<&str>, components: &[String]) -> String {
    let mut s = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//etesync-dav-tests//recurrence//EN\r\n",
    );
    if let Some(tz) = vtimezone {
        s.push_str(tz);
    }
    for c in components {
        s.push_str(c);
    }
    s.push_str("END:VCALENDAR\r\n");
    s
}

/// A VEVENT block with the given extra lines (UID and DTSTAMP are added).
fn vevent(uid: &str, lines: &[&str]) -> String {
    let mut s = format!("BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20240101T000000Z\r\n");
    for l in lines {
        s.push_str(l);
        s.push_str("\r\n");
    }
    s.push_str("END:VEVENT\r\n");
    s
}

/// A user with the given events stored in their calendar (name → content).
async fn calendar_with(items: &[(&str, String)]) -> (TestUser, String) {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    for (name, body) in items {
        put_ok(&user, &user.item_path(&col, name), body).await;
    }
    (user, col)
}

/// Names of the events matching a VEVENT time-range query.
async fn in_range(user: &TestUser, col: &str, start: &str, end: Option<&str>) -> Vec<String> {
    let body = calendar_query_etag(&[&time_range_filter("VEVENT", Some(start), end)]);
    let ms = user
        .dav
        .report(&user.col_path(col), "1", &body)
        .await
        .multistatus();
    ms.responses.iter().map(|r| name_of(&r.href)).collect()
}

#[track_caller]
fn assert_matches(result: &[String], name: &str, expected: bool, what: &str) {
    assert_eq!(
        result.iter().any(|r| r == name),
        expected,
        "{what}: {name} expected match={expected}, got {result:?}"
    );
}

/// A weekly 09:00 New York meeting stays at 09:00 local across the DST change: 13:00Z in summer
/// time, 14:00Z in winter time.
#[tokio::test(flavor = "multi_thread")]
async fn timezone_rrule_across_dst() {
    let ev = cal(
        Some(VTIMEZONE_NEW_YORK),
        &[vevent(
            "dst",
            &[
                "DTSTART;TZID=America/New_York:20240301T090000",
                "DTEND;TZID=America/New_York:20240301T100000",
                "RRULE:FREQ=WEEKLY",
                "SUMMARY:Standup",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("dst.ics", ev)]).await;
    // Friday 2024-03-08: still EST (UTC-5) -> 14:00Z.
    assert_matches(
        &in_range(&user, &col, "20240308T140000Z", Some("20240308T143000Z")).await,
        "dst.ics",
        true,
        "EST instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240308T130000Z", Some("20240308T133000Z")).await,
        "dst.ics",
        false,
        "EST instance at the EDT time",
    );
    // Friday 2024-03-15: EDT (UTC-4) since 2024-03-10 -> 13:00Z.
    assert_matches(
        &in_range(&user, &col, "20240315T130000Z", Some("20240315T133000Z")).await,
        "dst.ics",
        true,
        "EDT instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240315T140000Z", Some("20240315T143000Z")).await,
        "dst.ics",
        false,
        "EDT instance at the EST time",
    );
    // Friday 2024-11-08: back to EST.
    assert_matches(
        &in_range(&user, &col, "20241108T140000Z", Some("20241108T143000Z")).await,
        "dst.ics",
        true,
        "EST again",
    );
}

/// EXDATE removes an instance; RDATE adds one.
#[tokio::test(flavor = "multi_thread")]
async fn exdate_and_rdate() {
    let ev = cal(
        None,
        &[vevent(
            "exrd",
            &[
                "DTSTART:20240101T100000Z",
                "DTEND:20240101T110000Z",
                "RRULE:FREQ=DAILY;COUNT=10",
                "EXDATE:20240103T100000Z",
                "RDATE:20240215T100000Z",
                "SUMMARY:Daily",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("exrd.ics", ev)]).await;
    assert_matches(
        &in_range(&user, &col, "20240102T100000Z", Some("20240102T103000Z")).await,
        "exrd.ics",
        true,
        "regular instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240103T100000Z", Some("20240103T103000Z")).await,
        "exrd.ics",
        false,
        "excluded instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240104T100000Z", Some("20240104T103000Z")).await,
        "exrd.ics",
        true,
        "instance after EXDATE",
    );
    assert_matches(
        &in_range(&user, &col, "20240215T100000Z", Some("20240215T103000Z")).await,
        "exrd.ics",
        true,
        "RDATE instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240216T100000Z", Some("20240216T103000Z")).await,
        "exrd.ics",
        false,
        "no instance after RDATE",
    );
}

/// Multi-valued EXDATE with a TZID (how most clients write it).
#[tokio::test(flavor = "multi_thread")]
async fn exdate_list_with_tzid() {
    let ev = cal(
        Some(VTIMEZONE_NEW_YORK),
        &[vevent(
            "exlist",
            &[
                "DTSTART;TZID=America/New_York:20240603T090000",
                "DURATION:PT30M",
                "RRULE:FREQ=DAILY;COUNT=5",
                "EXDATE;TZID=America/New_York:20240604T090000,20240606T090000",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("exlist.ics", ev)]).await;
    // 09:00 EDT = 13:00Z
    for (day, expected) in [
        ("03", true),
        ("04", false),
        ("05", true),
        ("06", false),
        ("07", true),
        ("08", false),
    ] {
        let res = in_range(
            &user,
            &col,
            &format!("202406{day}T130000Z"),
            Some(&format!("202406{day}T131500Z")),
        )
        .await;
        assert_matches(&res, "exlist.ics", expected, &format!("June {day}"));
    }
}

/// COUNT and UNTIL end the series.
#[tokio::test(flavor = "multi_thread")]
async fn count_and_until() {
    let count = cal(
        None,
        &[vevent(
            "count",
            &[
                "DTSTART:20240101T080000Z",
                "DURATION:PT1H",
                "RRULE:FREQ=DAILY;COUNT=3",
            ],
        )],
    );
    let until = cal(
        None,
        &[vevent(
            "until",
            &[
                "DTSTART:20240101T080000Z",
                "DURATION:PT1H",
                "RRULE:FREQ=WEEKLY;UNTIL=20240122T080000Z",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("count.ics", count), ("until.ics", until)]).await;
    assert_matches(
        &in_range(&user, &col, "20240103T080000Z", Some("20240103T083000Z")).await,
        "count.ics",
        true,
        "3rd instance",
    );
    assert_matches(
        &in_range(&user, &col, "20240104T080000Z", Some("20240104T083000Z")).await,
        "count.ics",
        false,
        "after COUNT",
    );
    assert_matches(
        &in_range(&user, &col, "20240122T080000Z", Some("20240122T083000Z")).await,
        "until.ics",
        true,
        "UNTIL is inclusive",
    );
    assert_matches(
        &in_range(&user, &col, "20240129T080000Z", Some("20240129T083000Z")).await,
        "until.ics",
        false,
        "after UNTIL",
    );
}

/// An infinite rule still matches decades later, and only on its days.
#[tokio::test(flavor = "multi_thread")]
async fn infinite_rule_far_future() {
    let ev = cal(
        None,
        &[vevent(
            "forever",
            &[
                "DTSTART:20000103T120000Z",
                "DURATION:PT1H",
                "RRULE:FREQ=WEEKLY;BYDAY=MO",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("forever.ics", ev)]).await;
    // 2045-01-02 is a Monday, 2045-01-03 a Tuesday.
    assert_matches(
        &in_range(&user, &col, "20450102T120000Z", Some("20450102T123000Z")).await,
        "forever.ics",
        true,
        "Monday in 2045",
    );
    assert_matches(
        &in_range(&user, &col, "20450103T120000Z", Some("20450103T123000Z")).await,
        "forever.ics",
        false,
        "Tuesday in 2045",
    );
    // Open-ended query (no end).
    assert_matches(
        &in_range(&user, &col, "20450103T130000Z", None).await,
        "forever.ics",
        true,
        "open-ended range",
    );
    // Before the series started.
    assert_matches(
        &in_range(&user, &col, "19990101T000000Z", Some("19991231T000000Z")).await,
        "forever.ics",
        false,
        "before DTSTART",
    );
}

/// Yearly all-day events (birthdays) match their day, years later.
#[tokio::test(flavor = "multi_thread")]
async fn all_day_yearly() {
    let ev = cal(
        None,
        &[vevent(
            "bday",
            &[
                "DTSTART;VALUE=DATE:19900415",
                "DTEND;VALUE=DATE:19900416",
                "RRULE:FREQ=YEARLY",
                "SUMMARY:Birthday",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("bday.ics", ev)]).await;
    assert_matches(
        &in_range(&user, &col, "20300415T120000Z", Some("20300415T130000Z")).await,
        "bday.ics",
        true,
        "on the day",
    );
    assert_matches(
        &in_range(&user, &col, "20300416T120000Z", Some("20300416T130000Z")).await,
        "bday.ics",
        false,
        "day after",
    );
    assert_matches(
        &in_range(&user, &col, "20300301T000000Z", Some("20300501T000000Z")).await,
        "bday.ics",
        true,
        "covering range",
    );
}

/// "Last Friday of the month" style rules.
#[tokio::test(flavor = "multi_thread")]
async fn monthly_by_day_rule() {
    let ev = cal(
        None,
        &[vevent(
            "lastfri",
            &[
                "DTSTART:20240126T160000Z",
                "DURATION:PT1H",
                "RRULE:FREQ=MONTHLY;BYDAY=-1FR",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("lastfri.ics", ev)]).await;
    // Last Friday of May 2024 is the 31st; the 24th is not.
    assert_matches(
        &in_range(&user, &col, "20240531T160000Z", Some("20240531T163000Z")).await,
        "lastfri.ics",
        true,
        "last Friday",
    );
    assert_matches(
        &in_range(&user, &col, "20240524T160000Z", Some("20240524T163000Z")).await,
        "lastfri.ics",
        false,
        "second-to-last Friday",
    );
}

fn moved_series() -> String {
    cal(
        None,
        &[
            vevent(
                "moved",
                &[
                    "DTSTART:20240101T100000Z",
                    "DTEND:20240101T110000Z",
                    "RRULE:FREQ=DAILY;COUNT=10",
                    "SUMMARY:Series",
                ],
            ),
            vevent(
                "moved",
                &[
                    "RECURRENCE-ID:20240105T100000Z",
                    "DTSTART:20240120T150000Z",
                    "DTEND:20240120T160000Z",
                    "SUMMARY:Moved instance",
                ],
            ),
        ],
    )
}

/// A moved instance (RECURRENCE-ID override) is found at its new time.
#[tokio::test(flavor = "multi_thread")]
async fn moved_instance_found_at_new_time() {
    let (user, col) = calendar_with(&[("moved.ics", moved_series())]).await;
    assert_matches(
        &in_range(&user, &col, "20240120T150000Z", Some("20240120T153000Z")).await,
        "moved.ics",
        true,
        "new time",
    );
    assert_matches(
        &in_range(&user, &col, "20240104T100000Z", Some("20240104T103000Z")).await,
        "moved.ics",
        true,
        "untouched instance",
    );
}

/// A moved instance no longer occupies its original slot (RFC 5545 §3.8.4.4).
#[tokio::test(flavor = "multi_thread")]
async fn moved_instance_not_at_old_time() {
    let (user, col) = calendar_with(&[("moved.ics", moved_series())]).await;
    let res = in_range(&user, &col, "20240105T100000Z", Some("20240105T103000Z")).await;
    assert_matches(
        &res,
        "moved.ics",
        false,
        "original slot of the moved instance",
    );
}

/// Recurring events in a custom (non-IANA) VTIMEZONE are placed correctly.
#[tokio::test(flavor = "multi_thread")]
async fn custom_vtimezone() {
    let ev = cal(
        Some(VTIMEZONE_CUSTOM),
        &[vevent(
            "custom",
            &[
                "DTSTART;TZID=Custom India Zone:20240101T090000",
                "DURATION:PT1H",
                "RRULE:FREQ=DAILY",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("custom.ics", ev)]).await;
    // 09:00 +05:30 = 03:30Z
    assert_matches(
        &in_range(&user, &col, "20240210T033000Z", Some("20240210T040000Z")).await,
        "custom.ics",
        true,
        "local 09:00",
    );
    assert_matches(
        &in_range(&user, &col, "20240210T090000Z", Some("20240210T093000Z")).await,
        "custom.ics",
        false,
        "09:00Z",
    );
}

/// Floating times (no zone) are treated as UTC for filtering, as Radicale does.
#[tokio::test(flavor = "multi_thread")]
async fn floating_time_series() {
    let ev = cal(
        None,
        &[vevent(
            "floating",
            &[
                "DTSTART:20240101T090000",
                "DURATION:PT1H",
                "RRULE:FREQ=DAILY;COUNT=5",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("floating.ics", ev)]).await;
    assert_matches(
        &in_range(&user, &col, "20240103T090000Z", Some("20240103T093000Z")).await,
        "floating.ics",
        true,
        "floating as UTC",
    );
}

/// Invalid recurrence rules are rejected at PUT time.
#[tokio::test(flavor = "multi_thread")]
async fn invalid_rrule_rejected() {
    let env = env().await;
    let user = env.new_user().await;
    let ev = cal(
        None,
        &[vevent(
            "bad",
            &["DTSTART:20240101T090000Z", "RRULE:FREQ=SOMETIMES;COUNT=x"],
        )],
    );
    let resp = user
        .dav
        .put(&user.item_path(&user.calendar(), "bad.ics"), &ev)
        .await;
    resp.expect_status(400);
}

fn expand_body(start: &str, end: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
    <D:prop><C:calendar-data><C:expand start="{start}" end="{end}"/></C:calendar-data></D:prop>
    <C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT">
        <C:time-range start="{start}" end="{end}"/>
    </C:comp-filter></C:comp-filter></C:filter>
</C:calendar-query>"#
    )
}

/// Expand honours EXDATE and overrides, and each instance carries its own times
/// (RFC 4791 §9.6.5).
#[tokio::test(flavor = "multi_thread")]
async fn expand_with_exceptions() {
    let ev = cal(
        Some(VTIMEZONE_NEW_YORK),
        &[
            vevent(
                "exp",
                &[
                    "DTSTART;TZID=America/New_York:20240603T090000",
                    "DTEND;TZID=America/New_York:20240603T093000",
                    "RRULE:FREQ=DAILY;COUNT=5",
                    "EXDATE;TZID=America/New_York:20240605T090000",
                    "SUMMARY:Daily",
                ],
            ),
            vevent(
                "exp",
                &[
                    "RECURRENCE-ID;TZID=America/New_York:20240606T090000",
                    "DTSTART;TZID=America/New_York:20240606T140000",
                    "DTEND;TZID=America/New_York:20240606T143000",
                    "SUMMARY:Moved",
                ],
            ),
        ],
    );
    let (user, col) = calendar_with(&[("exp.ics", ev)]).await;
    let ms = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            &expand_body("20240601T000000Z", "20240610T000000Z"),
        )
        .await
        .multistatus();
    let data = ms.responses[0]
        .expect_prop(NS_CALDAV, "calendar-data")
        .text
        .clone();
    assert!(
        !data.contains("RRULE") && !data.contains("EXDATE"),
        "{data}"
    );
    assert!(!data.contains("BEGIN:VTIMEZONE"), "{data}");
    legacy_bug(
        "expand ignores overrides/EXDATE timing and keeps the master DTSTART on every instance",
        async {
            // Instances: 3rd, 4th, (5th excluded), 6th moved to 14:00 EDT, 7th.
            let mut rids = prop_lines(&data, "RECURRENCE-ID");
            rids.sort();
            assert_eq!(
                rids,
                [
                    "RECURRENCE-ID:20240603T130000Z",
                    "RECURRENCE-ID:20240604T130000Z",
                    "RECURRENCE-ID:20240606T130000Z",
                    "RECURRENCE-ID:20240607T130000Z",
                ],
                "{data}"
            );
            let mut starts = prop_lines(&data, "DTSTART");
            starts.sort();
            assert_eq!(
                starts,
                [
                    "DTSTART:20240603T130000Z",
                    "DTSTART:20240604T130000Z",
                    "DTSTART:20240606T180000Z",
                    "DTSTART:20240607T130000Z"
                ],
                "{data}"
            );
            let summaries = prop_values(&data, "SUMMARY");
            assert_eq!(
                summaries.iter().filter(|s| *s == "Moved").count(),
                1,
                "{data}"
            );
            assert_eq!(
                summaries.iter().filter(|s| *s == "Daily").count(),
                3,
                "{data}"
            );
        },
    )
    .await;
}

/// Adding an exception to an existing series over DAV (what clients do when you change one
/// occurrence) updates the one resource, and reaches the server as one item.
#[tokio::test(flavor = "multi_thread")]
async fn add_exception_to_series_over_dav() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "series.ics");
    let series = vevent(
        "series-1",
        &[
            "DTSTART:20240101T100000Z",
            "DTEND:20240101T110000Z",
            "RRULE:FREQ=DAILY;COUNT=10",
            "SUMMARY:Series",
        ],
    );
    put_ok(&user, &path, &cal(None, std::slice::from_ref(&series))).await;
    let exception = vevent(
        "series-1",
        &[
            "RECURRENCE-ID:20240103T100000Z",
            "DTSTART:20240103T120000Z",
            "DTEND:20240103T130000Z",
            "SUMMARY:Changed occurrence",
        ],
    );
    put_ok(
        &user,
        &path,
        &cal(None, &[series.clone(), exception.clone()]),
    )
    .await;
    assert_eq!(
        list_items(&user, &col).await,
        std::slice::from_ref(&path),
        "still one resource"
    );
    let (_, body) = fetch(&user, &path).await;
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 2, "{body}");
    assert!(body.contains("SUMMARY:Changed occurrence"));
    assert_matches(
        &in_range(&user, &col, "20240103T120000Z", Some("20240103T123000Z")).await,
        "series.ics",
        true,
        "exception time",
    );
    let item = eventually("series with exception on server", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.content.contains("Changed occurrence"))
    })
    .await;
    assert_eq!(item.name.as_deref(), Some("series-1"));
    assert_eq!(user.session.live_items(&col).await.unwrap().len(), 1);
}

/// Deleting one occurrence (adding an EXDATE) over DAV.
#[tokio::test(flavor = "multi_thread")]
async fn delete_single_occurrence_over_dav() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "s.ics");
    let lines = [
        "DTSTART:20240101T100000Z",
        "DTEND:20240101T110000Z",
        "RRULE:FREQ=DAILY;COUNT=10",
    ];
    put_ok(&user, &path, &cal(None, &[vevent("s-1", &lines)])).await;
    assert_matches(
        &in_range(&user, &col, "20240104T100000Z", Some("20240104T103000Z")).await,
        "s.ics",
        true,
        "before EXDATE",
    );
    let mut with_exdate = lines.to_vec();
    with_exdate.push("EXDATE:20240104T100000Z");
    put_ok(&user, &path, &cal(None, &[vevent("s-1", &with_exdate)])).await;
    assert_matches(
        &in_range(&user, &col, "20240104T100000Z", Some("20240104T103000Z")).await,
        "s.ics",
        false,
        "after EXDATE",
    );
}

/// A series with an exception created on another device is served as one resource with both
/// components, and filters see the exception.
#[tokio::test(flavor = "multi_thread")]
async fn remote_series_with_exception() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let etebase_uid = user
        .session
        .create_item(&col, "moved", &moved_series())
        .await
        .unwrap();
    let path = user.item_path(&col, &format!("{etebase_uid}.ics"));
    let (_, body) = wait_and_fetch(&user, &path).await;
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 2, "{body}");
    let name = name_of(&path);
    assert_matches(
        &in_range(&user, &col, "20240120T150000Z", Some("20240120T153000Z")).await,
        &name,
        true,
        "moved instance",
    );
}

/// Free-busy over a recurring event lists each busy instance in the range, minus exceptions.
#[tokio::test(flavor = "multi_thread")]
async fn free_busy_recurring() {
    let ev = cal(
        None,
        &[vevent(
            "fb",
            &[
                "DTSTART:20240101T100000Z",
                "DTEND:20240101T110000Z",
                "RRULE:FREQ=DAILY;COUNT=5",
                "EXDATE:20240103T100000Z",
            ],
        )],
    );
    let (user, col) = calendar_with(&[("fb.ics", ev)]).await;
    let resp = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            r#"<?xml version="1.0" encoding="utf-8" ?>
<C:free-busy-query xmlns:C="urn:ietf:params:xml:ns:caldav">
    <C:time-range start="20240101T000000Z" end="20240110T000000Z"/>
</C:free-busy-query>"#,
        )
        .await;
    legacy_bug(
        "free-busy-query unsupported (Radicale 3.2.0 answers with a bare 207 listing)",
        async {
            resp.expect_status(200);
            let busy: Vec<String> = prop_lines(&resp.body, "FREEBUSY");
            let all = busy.join("\n");
            for day in ["01", "02", "04", "05"] {
                assert!(
                    all.contains(&format!("202401{day}T100000Z")),
                    "instance on Jan {day} missing:\n{all}"
                );
            }
            assert!(
                !all.contains("20240103T100000Z"),
                "excluded instance listed:\n{all}"
            );
        },
    )
    .await;
}

/// Recurring tasks: a weekly todo with DUE matches each week's due time.
#[tokio::test(flavor = "multi_thread")]
async fn recurring_todo() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.tasks();
    let todo = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//EN\r\nBEGIN:VTODO\r\nUID:weekly-todo\r\nDTSTAMP:20240101T000000Z\r\nDTSTART:20240101T090000Z\r\nDUE:20240101T170000Z\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\nSUMMARY:Weekly report\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    put_ok(&user, &user.item_path(&col, "todo.ics"), todo).await;
    let query =
        |s: &str, e: &str| calendar_query_etag(&[&time_range_filter("VTODO", Some(s), Some(e))]);
    let ms = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            &query("20240115T120000Z", "20240115T130000Z"),
        )
        .await
        .multistatus();
    assert_eq!(ms.responses.len(), 1, "third week");
    let ms = user
        .dav
        .report(
            &user.col_path(&col),
            "1",
            &query("20240205T120000Z", "20240205T130000Z"),
        )
        .await
        .multistatus();
    assert!(ms.responses.is_empty(), "after COUNT");
}
