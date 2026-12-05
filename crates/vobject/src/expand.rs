//! CalDAV `expand` (RFC 4791 §9.6.5) and free-busy (RFC 4791 §7.10).

use chrono::{DateTime, Duration, Utc};

use crate::contentline::{Component, Property};
use crate::ical::{self, CalendarObject, DateValue, format_date, format_utc};

fn utc_prop(name: &str, v: DateValue) -> Property {
    if v.is_date {
        let mut p = Property::new(name, &format_date(v.utc));
        p.set_param("VALUE", vec!["DATE".into()]);
        p
    } else {
        Property::new(name, &format_utc(v.utc))
    }
}

/// Rewrite a component's own date-time properties to UTC (dropping TZID), as expanded results
/// must not reference VTIMEZONEs.
fn to_utc_times(obj: &CalendarObject, comp: &mut Component) {
    for name in ["DTSTART", "DTEND", "DUE", "RECURRENCE-ID"] {
        if let Some(p) = comp.prop(name).cloned()
            && let Some(v) = obj.date_value(&p)
        {
            comp.set_prop(utc_prop(name, v));
        }
    }
}

/// Duration of an event occurrence (DTEND - DTSTART, else DURATION, else none).
fn event_length(obj: &CalendarObject, comp: &Component) -> Option<Duration> {
    let start = comp.prop("DTSTART").and_then(|p| obj.date_value(p))?;
    if let Some(end) = comp.prop("DTEND").and_then(|p| obj.date_value(p)) {
        return Some(end.utc - start.utc);
    }
    comp.prop("DURATION")
        .and_then(|p| ical::parse_duration(&p.value))
}

/// The time span an occurrence starting at `start` occupies, for overlap tests.
fn span(start: DateValue, length: Option<Duration>) -> (DateTime<Utc>, DateTime<Utc>) {
    let end = match length {
        Some(d) if d > Duration::zero() => start.plus(d),
        _ if start.is_date => start.plus(Duration::days(1)),
        _ => start.plus(Duration::seconds(1)),
    };
    (start.utc, end)
}

/// Overlap test for expand; like Radicale (dateutil's `between`), an instance starting exactly at
/// the end of the range is included.
fn overlaps(
    (s, e): (DateTime<Utc>, DateTime<Utc>),
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> bool {
    s <= end && start < e
}

/// Expand the recurring VEVENTs of `obj` into individual instances overlapping [start, end).
///
/// Each instance carries its own DTSTART/DTEND (in UTC, or as dates for all-day events) and a
/// RECURRENCE-ID; recurrence properties and VTIMEZONEs are removed. Overridden instances
/// (RECURRENCE-ID components) replace the generated ones; EXDATEs are honoured.
pub fn expand(obj: &CalendarObject, start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    let mut out = Component::new("VCALENDAR");
    out.props = obj.root.props.clone();
    let events: Vec<&Component> = obj.components("VEVENT").collect();
    let overrides: Vec<(&Component, DateValue)> = events
        .iter()
        .filter_map(|c| {
            c.prop("RECURRENCE-ID")
                .and_then(|p| obj.date_value(p))
                .map(|rid| (*c, rid))
        })
        .collect();
    let masters: Vec<&Component> = events
        .iter()
        .copied()
        .filter(|c| !c.has_prop("RECURRENCE-ID"))
        .collect();

    for master in &masters {
        if !ical::is_recurring(master) {
            let mut c = (*master).clone();
            to_utc_times(obj, &mut c);
            out.children.push(c);
            continue;
        }
        let length = event_length(obj, master);
        let Ok(occurrences) = ical::occurrences(obj, master, &[]) else {
            continue;
        };
        for occ in occurrences {
            if occ.start.utc > end {
                break;
            }
            let instance = match overrides.iter().find(|(_, rid)| rid.utc == occ.start.utc) {
                Some((ov, _)) => {
                    let ov_len = event_length(obj, ov);
                    let ov_start = ov
                        .prop("DTSTART")
                        .and_then(|p| obj.date_value(p))
                        .unwrap_or(occ.start);
                    if !overlaps(span(ov_start, ov_len), start, end) {
                        continue;
                    }
                    let mut c = (*ov).clone();
                    to_utc_times(obj, &mut c);
                    c
                }
                None => {
                    if !overlaps(span(occ.start, length), start, end) {
                        continue;
                    }
                    let mut c = (*master).clone();
                    for p in ["RRULE", "RDATE", "EXDATE", "EXRULE"] {
                        c.remove_props(p);
                    }
                    c.set_prop(utc_prop("DTSTART", occ.start));
                    if c.has_prop("DTEND")
                        && let Some(len) = length
                    {
                        c.set_prop(utc_prop(
                            "DTEND",
                            DateValue {
                                utc: occ.start.plus(len),
                                is_date: occ.start.is_date,
                            },
                        ));
                    }
                    c.remove_props("RECURRENCE-ID");
                    c.props.push(utc_prop("RECURRENCE-ID", occ.start));
                    c
                }
            };
            out.children.push(instance);
        }
        // Overrides moved into the range whose original slot is outside it.
        for (ov, rid) in &overrides {
            if overlaps(span(*rid, length), start, end) {
                // Original slot in range: handled (or excluded) above.
                continue;
            }
            let ov_start = ov
                .prop("DTSTART")
                .and_then(|p| obj.date_value(p))
                .unwrap_or(*rid);
            if overlaps(span(ov_start, event_length(obj, ov)), start, end)
                && !out
                    .children
                    .iter()
                    .any(|c| c.prop("RECURRENCE-ID").and_then(|p| obj.date_value(p)) == Some(*rid))
            {
                let mut c = (*ov).clone();
                to_utc_times(obj, &mut c);
                out.children.push(c);
            }
        }
    }
    // Orphan overrides (no master) are passed through.
    if masters.is_empty() {
        for (ov, _) in &overrides {
            let mut c = (*ov).clone();
            to_utc_times(obj, &mut c);
            out.children.push(c);
        }
    }
    // Keep non-VEVENT, non-VTIMEZONE components untouched.
    for c in &obj.root.children {
        if c.name != "VEVENT" && c.name != "VTIMEZONE" {
            out.children.push(c.clone());
        }
    }
    out.serialize()
}

/// One busy period for free-busy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyPeriod {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub fbtype: &'static str,
}

/// Busy periods of the VEVENTs in `obj` within [start, end). Transparent events are skipped;
/// STATUS maps to FBTYPE as Radicale does (CANCELLED → FREE, TENTATIVE → BUSY-TENTATIVE).
pub fn busy_periods(
    obj: &CalendarObject,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    limit: usize,
) -> Result<Vec<BusyPeriod>, String> {
    let mut out = Vec::new();
    let events: Vec<&Component> = obj.components("VEVENT").collect();
    let Some(first) = events.first() else {
        return Ok(out);
    };
    if first
        .prop("TRANSP")
        .is_some_and(|t| !t.value.trim().eq_ignore_ascii_case("OPAQUE"))
    {
        return Ok(out);
    }
    let fbtype = match first
        .prop("STATUS")
        .map(|s| s.value.trim().to_ascii_uppercase())
    {
        None => "BUSY",
        Some(s) if s == "CONFIRMED" => "BUSY",
        Some(s) if s == "CANCELLED" => "FREE",
        Some(s) if s == "TENTATIVE" => "BUSY-TENTATIVE",
        Some(_) => "BUSY",
    };
    let overrides: Vec<DateTime<Utc>> = events
        .iter()
        .filter_map(|c| c.prop("RECURRENCE-ID").and_then(|p| obj.date_value(p)))
        .map(|v| v.utc)
        .collect();
    for comp in &events {
        let length = event_length(obj, comp);
        let starts: Box<dyn Iterator<Item = DateValue>> =
            if ical::is_recurring(comp) && !comp.has_prop("RECURRENCE-ID") {
                match ical::occurrences(obj, comp, &overrides) {
                    Ok(it) => Box::new(it.map(|o| o.start)),
                    Err(e) => return Err(e.to_string()),
                }
            } else {
                match comp.prop("DTSTART").and_then(|p| obj.date_value(p)) {
                    Some(s) => Box::new(std::iter::once(s)),
                    None => Box::new(std::iter::empty()),
                }
            };
        for s in starts {
            if s.utc >= end {
                break;
            }
            let (ps, pe) = span(s, length);
            if overlaps((ps, pe), start, end) {
                out.push(BusyPeriod {
                    start: ps.max(start),
                    end: pe.min(end),
                    fbtype,
                });
                if out.len() > limit {
                    return Err(format!("free-busy occurrence limit of {limit} hit"));
                }
            }
        }
    }
    Ok(out)
}

/// Render a free-busy VCALENDAR (one VFREEBUSY with one FREEBUSY line per period).
pub fn freebusy_calendar(
    periods: &[BusyPeriod],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    now: DateTime<Utc>,
) -> String {
    let mut cal = Component::new("VCALENDAR");
    cal.props.push(Property::new("VERSION", "2.0"));
    cal.props
        .push(Property::new("PRODID", "-//EteSync//etesync-dav//EN"));
    let mut fb = Component::new("VFREEBUSY");
    fb.props.push(Property::new("DTSTAMP", &format_utc(now)));
    fb.props.push(Property::new("DTSTART", &format_utc(start)));
    fb.props.push(Property::new("DTEND", &format_utc(end)));
    let mut sorted = periods.to_vec();
    sorted.sort_by_key(|p| (p.start, p.end));
    for p in sorted {
        let mut prop = Property::new(
            "FREEBUSY",
            &format!("{}/{}", format_utc(p.start), format_utc(p.end)),
        );
        prop.set_param("FBTYPE", vec![p.fbtype.to_owned()]);
        fb.props.push(prop);
    }
    cal.children.push(fb);
    cal.serialize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(body: &str) -> CalendarObject {
        CalendarObject::parse(&format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}END:VCALENDAR\r\n"
        ))
        .unwrap()
    }
    fn t(s: &str) -> DateTime<Utc> {
        ical::parse_utc(s).unwrap()
    }

    #[test]
    fn expand_with_override_and_exdate() {
        let o = obj(concat!(
            "BEGIN:VEVENT\r\nUID:e\r\nDTSTART;TZID=America/New_York:20240603T090000\r\nDTEND;TZID=America/New_York:20240603T093000\r\n",
            "RRULE:FREQ=DAILY;COUNT=5\r\nEXDATE;TZID=America/New_York:20240605T090000\r\nSUMMARY:Daily\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:e\r\nRECURRENCE-ID;TZID=America/New_York:20240606T090000\r\n",
            "DTSTART;TZID=America/New_York:20240606T140000\r\nDTEND;TZID=America/New_York:20240606T143000\r\nSUMMARY:Moved\r\nEND:VEVENT\r\n",
        ));
        let out = expand(&o, t("20240601T000000Z"), t("20240610T000000Z"));
        assert!(
            !out.contains("RRULE") && !out.contains("EXDATE") && !out.contains("TZID"),
            "{out}"
        );
        let starts: Vec<&str> = out.lines().filter(|l| l.starts_with("DTSTART")).collect();
        assert_eq!(
            starts,
            [
                "DTSTART:20240603T130000Z",
                "DTSTART:20240604T130000Z",
                "DTSTART:20240606T180000Z",
                "DTSTART:20240607T130000Z"
            ]
        );
        assert_eq!(out.matches("SUMMARY:Moved").count(), 1);
    }

    #[test]
    fn expand_all_day() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20060102\r\nDTEND;VALUE=DATE:20060103\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEND:VEVENT\r\n",
        );
        let out = expand(&o, t("20060103T000000Z"), t("20060105T000000Z"));
        let starts: Vec<&str> = out.lines().filter(|l| l.starts_with("DTSTART")).collect();
        // An instance starting exactly at the end of the range is included (as Radicale does).
        assert_eq!(
            starts,
            [
                "DTSTART;VALUE=DATE:20060103",
                "DTSTART;VALUE=DATE:20060104",
                "DTSTART;VALUE=DATE:20060105"
            ]
        );
    }

    #[test]
    fn freebusy() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:f\r\nDTSTART:20240101T100000Z\r\nDTEND:20240101T110000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20240103T100000Z\r\nEND:VEVENT\r\n",
        );
        let p = busy_periods(&o, t("20240101T000000Z"), t("20240110T000000Z"), 1000).unwrap();
        assert_eq!(p.len(), 4);
        let cal = freebusy_calendar(
            &p,
            t("20240101T000000Z"),
            t("20240110T000000Z"),
            t("20240101T000000Z"),
        );
        assert!(
            cal.contains("FREEBUSY;FBTYPE=BUSY:20240101T100000Z/20240101T110000Z"),
            "{cal}"
        );
        assert!(!cal.contains("20240103T100000Z"));
    }
}
