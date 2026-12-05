//! CalDAV (RFC 4791 §9.7) and CardDAV (RFC 6352 §10.5) query filters.
//!
//! A port of Radicale's `item/filter.py` semantics (the behaviour clients were tuned against),
//! with these deliberate differences, all towards the RFCs:
//! * a comp-filter's time-range is the `time-range` child itself (Radicale evaluates the first
//!   child of the comp-filter, whatever it is),
//! * "has a duration" uses the total duration (Radicale uses Python's `timedelta.seconds`, which
//!   ignores days, so `DURATION:P1D` was treated as an instant).

use chrono::{DateTime, Duration, Utc};

use crate::contentline::{Component, Property};
use crate::ical::{self, CalendarObject, DateValue};

/// `<C:text-match>` / `<CR:text-match>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextMatch {
    pub text: String,
    pub negate: bool,
    /// CardDAV `match-type` (equals / contains / starts-with / ends-with). CalDAV is always
    /// "contains".
    pub match_type: MatchType,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchType {
    Equals,
    #[default]
    Contains,
    StartsWith,
    EndsWith,
}

impl MatchType {
    pub fn parse(v: &str) -> Option<Self> {
        Some(match v {
            "equals" => MatchType::Equals,
            "contains" => MatchType::Contains,
            "starts-with" => MatchType::StartsWith,
            "ends-with" => MatchType::EndsWith,
            _ => return None,
        })
    }
}

/// `<C:time-range start=… end=…>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeRange {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

/// `<C:param-filter>` / `<CR:param-filter>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamFilter {
    pub name: String,
    pub is_not_defined: bool,
    pub text_match: Option<TextMatch>,
}

/// `<C:prop-filter>` / `<CR:prop-filter>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropFilter {
    pub name: String,
    /// `is-not-defined` as the only child.
    pub is_not_defined: bool,
    pub time_range: Option<TimeRange>,
    pub text_matches: Vec<TextMatch>,
    pub param_filters: Vec<ParamFilter>,
    /// True if the filter has no children at all (pure existence test).
    pub empty: bool,
}

/// `<C:comp-filter>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompFilter {
    pub name: String,
    pub is_not_defined: bool,
    pub time_range: Option<TimeRange>,
    pub prop_filters: Vec<PropFilter>,
    pub comp_filters: Vec<CompFilter>,
    pub empty: bool,
}

/// A whole `<C:filter>` (at most one top-level comp-filter; `None` = match everything).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarFilter(pub Option<CompFilter>);

/// A whole `<CR:filter>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressbookFilter {
    pub all_of: bool,
    pub prop_filters: Vec<PropFilter>,
}

#[derive(Debug, thiserror::Error)]
pub enum FilterError {
    #[error("{0}")]
    Invalid(String),
}

// ------------------------------------------------------------------------------------------------

impl CalendarFilter {
    pub fn matches(&self, obj: &CalendarObject) -> Result<bool, FilterError> {
        match &self.0 {
            None => Ok(true),
            Some(f) => comp_match(obj, f, 0),
        }
    }
}

impl AddressbookFilter {
    pub fn matches(&self, card: &Component) -> Result<bool, FilterError> {
        if self.prop_filters.is_empty() {
            return Ok(true);
        }
        let mut results = self.prop_filters.iter().map(|f| prop_match(None, card, f));
        if self.all_of {
            results.try_fold(true, |acc, r| r.map(|r| acc && r))
        } else {
            results.try_fold(false, |acc, r| r.map(|r| acc || r))
        }
    }
}

fn comp_match(
    obj: &CalendarObject,
    filter: &CompFilter,
    level: usize,
) -> Result<bool, FilterError> {
    let tag = match level {
        0 => Some(obj.root.name.as_str()),
        1 => obj.component_name(),
        // Filters with three levels of comp-filter (e.g. VALARM) aren't supported: match.
        _ => return Ok(true),
    };
    let Some(tag) = tag else { return Ok(false) };
    let name = filter.name.to_ascii_uppercase();
    if filter.empty {
        return Ok(name == tag);
    }
    if filter.is_not_defined {
        return Ok(name != tag);
    }
    if name != tag {
        return Ok(false);
    }
    if (level == 0 && name != "VCALENDAR")
        || (level == 1 && !matches!(name.as_str(), "VTODO" | "VEVENT" | "VJOURNAL"))
    {
        // Filtering other components isn't supported: match (as Radicale).
        return Ok(true);
    }
    let components: Vec<&Component> = if level == 0 {
        vec![&obj.root]
    } else {
        obj.components(&name).collect()
    };
    for pf in &filter.prop_filters {
        let mut any = false;
        for comp in &components {
            if prop_match(Some(obj), comp, pf)? {
                any = true;
                break;
            }
        }
        if !any {
            return Ok(false);
        }
    }
    if let Some(tr) = &filter.time_range
        && !time_range_match(obj, tr, &name)?
    {
        return Ok(false);
    }
    for cf in &filter.comp_filters {
        if !comp_match(obj, cf, level + 1)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn prop_match(
    obj: Option<&CalendarObject>,
    comp: &Component,
    filter: &PropFilter,
) -> Result<bool, FilterError> {
    let has = comp.has_prop(&filter.name);
    if filter.empty {
        return Ok(has);
    }
    if filter.is_not_defined {
        return Ok(!has);
    }
    if !has {
        return Ok(false);
    }
    if let (Some(tr), Some(obj)) = (&filter.time_range, obj)
        && !prop_time_range_match(obj, comp, &filter.name, tr)
    {
        return Ok(false);
    }
    for tm in &filter.text_matches {
        if !text_match(comp, &filter.name, tm, None) {
            return Ok(false);
        }
    }
    for pf in &filter.param_filters {
        if !param_filter_match(comp, &filter.name, pf) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Properties whose value is a comma-separated list of texts (vobject's multi-text behaviour).
fn is_multi_text(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "CATEGORIES" | "RESOURCES"
    )
}

fn text_match(comp: &Component, prop_name: &str, filter: &TextMatch, param: Option<&str>) -> bool {
    let text = filter.text.to_lowercase();
    let matches = |value: &str| {
        let value = value.to_lowercase();
        match filter.match_type {
            MatchType::Equals => value == text,
            MatchType::Contains => value.contains(&text),
            MatchType::StartsWith => value.starts_with(&text),
            MatchType::EndsWith => value.ends_with(&text),
        }
    };
    let props: Vec<&Property> = comp.props_named(prop_name).collect();
    let condition = match param {
        Some(param) => props.iter().any(|p| {
            p.param(param)
                .is_some_and(|vals| vals.iter().any(|v| matches(v)))
        }),
        None => props.iter().any(|p| {
            if is_multi_text(prop_name) {
                p.text_values().iter().any(|v| matches(v))
            } else {
                matches(&p.text_value())
            }
        }),
    };
    if filter.negate { !condition } else { condition }
}

fn param_filter_match(comp: &Component, prop_name: &str, filter: &ParamFilter) -> bool {
    let condition = comp
        .props_named(prop_name)
        .any(|p| p.has_param(&filter.name));
    if filter.is_not_defined {
        return !condition;
    }
    match &filter.text_match {
        Some(tm) => condition && text_match(comp, prop_name, tm, Some(&filter.name)),
        None => condition,
    }
}

// ------------------------------------------------------------------------------------------------
// Time ranges (RFC 4791 §9.9), following Radicale's `visit_time_ranges`.

const SECOND: fn() -> Duration = || Duration::seconds(1);
const DAY: fn() -> Duration = || Duration::days(1);

fn bounds(tr: &TimeRange) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        tr.start.unwrap_or(DateTime::<Utc>::MIN_UTC),
        tr.end.unwrap_or(DateTime::<Utc>::MAX_UTC),
    )
}

/// Does the component type `child_name` of `obj` overlap the time range?
pub fn time_range_match(
    obj: &CalendarObject,
    tr: &TimeRange,
    child_name: &str,
) -> Result<bool, FilterError> {
    if tr.start.is_none() && tr.end.is_none() {
        return Ok(false);
    }
    let (start, end) = bounds(tr);
    let mut matched = false;
    visit_time_ranges(obj, child_name, &mut |rs, re, is_recurrence| {
        if start < re && rs < end {
            matched = true;
            return true;
        }
        end < rs && !is_recurrence
    })?;
    Ok(matched)
}

fn prop_time_range_match(
    obj: &CalendarObject,
    comp: &Component,
    name: &str,
    tr: &TimeRange,
) -> bool {
    let (start, end) = bounds(tr);
    let Some(prop) = comp.prop(name) else {
        return false;
    };
    let Some(v) = obj.date_value(prop) else {
        return false;
    };
    let re = if v.is_date {
        v.plus(DAY())
    } else {
        v.plus(SECOND())
    };
    start < re && v.utc < end
}

/// Visit every time range of the components named `child_name`. `range_fn(start, end,
/// is_recurrence)` returns true to stop.
pub fn visit_time_ranges(
    obj: &CalendarObject,
    child_name: &str,
    range_fn: &mut dyn FnMut(DateTime<Utc>, DateTime<Utc>, bool) -> bool,
) -> Result<(), FilterError> {
    let children = get_children(obj, child_name)?;
    for (child, is_recurrence, recurrence_ids) in children {
        let stop = match child_name {
            "VEVENT" => visit_event(obj, child, is_recurrence, &recurrence_ids, range_fn)?,
            "VTODO" => visit_todo(obj, child, is_recurrence, &recurrence_ids, range_fn)?,
            "VJOURNAL" => visit_journal(obj, child, is_recurrence, &recurrence_ids, range_fn)?,
            _ => true,
        };
        if stop {
            return Ok(());
        }
    }
    Ok(())
}

type Child<'a> = (&'a Component, bool, Vec<DateTime<Utc>>);

fn get_children<'a>(obj: &'a CalendarObject, name: &str) -> Result<Vec<Child<'a>>, FilterError> {
    let mut out = Vec::new();
    let mut main: Option<&Component> = None;
    let mut rec_main: Option<&Component> = None;
    let mut recurrences = Vec::new();
    for comp in obj.components(name) {
        if let Some(rid) = comp.prop("RECURRENCE-ID").and_then(|p| obj.date_value(p)) {
            recurrences.push(rid.utc);
            if ical::is_recurring(comp) {
                return Err(FilterError::Invalid(
                    "overwritten recurrence with RRULE".into(),
                ));
            }
            rec_main = Some(comp);
            out.push((comp, true, vec![]));
        } else {
            if main.is_some() {
                return Err(FilterError::Invalid("multiple main components".into()));
            }
            main = Some(comp);
        }
    }
    if main.is_none() && recurrences.len() == 1 {
        main = rec_main;
    }
    match main {
        Some(m) => out.push((m, false, recurrences)),
        None if out.is_empty() => {}
        None => return Err(FilterError::Invalid("main component missing".into())),
    }
    Ok(out)
}

/// The reference dates of a component: its occurrences if recurring, else `single`.
fn reference_dates<'a>(
    obj: &'a CalendarObject,
    comp: &'a Component,
    ignore: &'a [DateTime<Utc>],
    single: Option<DateValue>,
) -> Result<Box<dyn Iterator<Item = DateValue> + 'a>, FilterError> {
    if ical::is_recurring(comp) {
        let it = ical::occurrences(obj, comp, ignore)
            .map_err(|e| FilterError::Invalid(e.to_string()))?;
        Ok(Box::new(it.map(|o| o.start)))
    } else {
        Ok(Box::new(single.into_iter()))
    }
}

fn visit_event(
    obj: &CalendarObject,
    child: &Component,
    is_recurrence: bool,
    recurrences: &[DateTime<Utc>],
    range_fn: &mut dyn FnMut(DateTime<Utc>, DateTime<Utc>, bool) -> bool,
) -> Result<bool, FilterError> {
    let Some(dtstart) = child.prop("DTSTART").and_then(|p| obj.date_value(p)) else {
        return Ok(false);
    };
    let dtend = child.prop("DTEND").and_then(|p| obj.date_value(p));
    let duration = child
        .prop("DURATION")
        .and_then(|p| ical::parse_duration(&p.value));
    let original_duration = dtend.map(|e| e.utc - dtstart.utc);
    for start in reference_dates(obj, child, recurrences, Some(dtstart))? {
        let s = start.utc;
        let stop = if let Some(d) = original_duration {
            // Line 1
            range_fn(s, start.plus(d), is_recurrence)
        } else if let Some(d) = duration {
            if d > Duration::zero() {
                // Line 2
                range_fn(s, start.plus(d), is_recurrence)
            } else {
                // Line 3
                range_fn(s, start.plus(SECOND()), is_recurrence)
            }
        } else if !start.is_date {
            // Line 4
            range_fn(s, start.plus(SECOND()), is_recurrence)
        } else {
            // Line 5
            range_fn(s, start.plus(DAY()), is_recurrence)
        };
        if stop {
            return Ok(true);
        }
    }
    Ok(false)
}

fn visit_todo(
    obj: &CalendarObject,
    child: &Component,
    is_recurrence: bool,
    recurrences: &[DateTime<Utc>],
    range_fn: &mut dyn FnMut(DateTime<Utc>, DateTime<Utc>, bool) -> bool,
) -> Result<bool, FilterError> {
    let date = |name: &str| child.prop(name).and_then(|p| obj.date_value(p));
    let dtstart = date("DTSTART");
    let due = date("DUE");
    let completed = date("COMPLETED");
    let created = date("CREATED");
    let duration = child
        .prop("DURATION")
        .and_then(|p| ical::parse_duration(&p.value));
    let mut original_duration: Option<Duration> = None;
    if let (Some(d), Some(s)) = (due, dtstart) {
        original_duration = Some(d.utc - s.utc);
    }
    if let (Some(c), Some(cr)) = (completed, created) {
        original_duration = Some(c.utc - cr.utc);
    }
    let single = dtstart.or(due).or(completed).or(created);
    if single.is_none() && !ical::is_recurring(child) {
        // Line 8
        return Ok(range_fn(
            DateTime::<Utc>::MIN_UTC,
            DateTime::<Utc>::MAX_UTC,
            is_recurrence,
        ));
    }
    let sec = SECOND();
    for reference in reference_dates(obj, child, recurrences, single)? {
        let r = reference.utc;
        let stop = if let (Some(_), Some(d)) = (dtstart, duration) {
            // Line 1
            range_fn(r, reference.plus(d + sec), is_recurrence)
                || range_fn(
                    reference.plus(d - sec),
                    reference.plus(d + sec),
                    is_recurrence,
                )
        } else if let (Some(_), Some(_)) = (dtstart, due) {
            // Line 2
            let due = reference.plus(original_duration.unwrap_or_default());
            range_fn(r, due, is_recurrence)
                || range_fn(r, reference.plus(sec), is_recurrence)
                || range_fn(due - sec, due, is_recurrence)
                || range_fn(due - sec, reference.plus(sec), is_recurrence)
        } else if dtstart.is_some() {
            range_fn(r, reference.plus(sec), is_recurrence)
        } else if due.is_some() {
            // Line 4
            range_fn(r - sec, r, is_recurrence)
        } else if let (Some(_), Some(_)) = (completed, created) {
            // Line 5
            let completed = reference.plus(original_duration.unwrap_or_default());
            range_fn(r - sec, reference.plus(sec), is_recurrence)
                || range_fn(completed - sec, completed + sec, is_recurrence)
        } else if completed.is_some() {
            // Line 6
            range_fn(r - sec, reference.plus(sec), is_recurrence)
        } else if created.is_some() {
            // Line 7
            range_fn(r, DateTime::<Utc>::MAX_UTC, is_recurrence)
        } else {
            false
        };
        if stop {
            return Ok(true);
        }
    }
    Ok(false)
}

fn visit_journal(
    obj: &CalendarObject,
    child: &Component,
    is_recurrence: bool,
    recurrences: &[DateTime<Utc>],
    range_fn: &mut dyn FnMut(DateTime<Utc>, DateTime<Utc>, bool) -> bool,
) -> Result<bool, FilterError> {
    let Some(dtstart) = child.prop("DTSTART").and_then(|p| obj.date_value(p)) else {
        return Ok(false);
    };
    for start in reference_dates(obj, child, recurrences, Some(dtstart))? {
        let stop = if !start.is_date {
            // Line 1
            range_fn(start.utc, start.plus(SECOND()), is_recurrence)
        } else {
            // Line 2
            range_fn(start.utc, start.plus(DAY()), is_recurrence)
        };
        if stop {
            return Ok(true);
        }
    }
    Ok(false)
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
    fn tr(s: &str, e: &str) -> TimeRange {
        TimeRange {
            start: ical::parse_utc(s),
            end: ical::parse_utc(e),
        }
    }

    #[test]
    fn event_time_ranges() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20240101T100000Z\r\nDTEND:20240101T110000Z\r\nEND:VEVENT\r\n",
        );
        assert!(
            time_range_match(&o, &tr("20240101T103000Z", "20240101T120000Z"), "VEVENT").unwrap()
        );
        assert!(
            !time_range_match(&o, &tr("20240101T110000Z", "20240101T120000Z"), "VEVENT").unwrap()
        );
        assert!(
            !time_range_match(&o, &tr("20240101T100000Z", "20240101T110000Z"), "VTODO").unwrap()
        );
    }

    #[test]
    fn overridden_instance_moves() {
        let o = obj(concat!(
            "BEGIN:VEVENT\r\nUID:m\r\nDTSTART:20240101T100000Z\r\nDTEND:20240101T110000Z\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:20240105T100000Z\r\nDTSTART:20240120T150000Z\r\nDTEND:20240120T160000Z\r\nEND:VEVENT\r\n"
        ));
        assert!(
            time_range_match(&o, &tr("20240120T150000Z", "20240120T153000Z"), "VEVENT").unwrap()
        );
        assert!(
            !time_range_match(&o, &tr("20240105T100000Z", "20240105T103000Z"), "VEVENT").unwrap()
        );
        assert!(
            time_range_match(&o, &tr("20240104T100000Z", "20240104T103000Z"), "VEVENT").unwrap()
        );
    }

    #[test]
    fn infinite_rule_terminates() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:i\r\nDTSTART:20000103T120000Z\r\nDURATION:PT1H\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\nEND:VEVENT\r\n",
        );
        assert!(
            time_range_match(&o, &tr("20450102T120000Z", "20450102T123000Z"), "VEVENT").unwrap()
        );
        assert!(
            !time_range_match(&o, &tr("20450103T120000Z", "20450103T123000Z"), "VEVENT").unwrap()
        );
    }

    #[test]
    fn text_and_param_filters() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20240101T100000Z\r\nSUMMARY:Team Event\r\nCATEGORIES:work,some_category1\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:x@example.com\r\nEND:VEVENT\r\n",
        );
        let pf = |name: &str, tm: Option<(&str, bool)>, param: Option<ParamFilter>| PropFilter {
            name: name.into(),
            is_not_defined: false,
            time_range: None,
            text_matches: tm
                .map(|(t, n)| TextMatch {
                    text: t.into(),
                    negate: n,
                    match_type: MatchType::Contains,
                })
                .into_iter()
                .collect(),
            param_filters: param.into_iter().collect(),
            empty: false,
        };
        let f = |p: PropFilter| {
            CalendarFilter(Some(CompFilter {
                name: "VCALENDAR".into(),
                is_not_defined: false,
                time_range: None,
                prop_filters: vec![],
                comp_filters: vec![CompFilter {
                    name: "VEVENT".into(),
                    is_not_defined: false,
                    time_range: None,
                    prop_filters: vec![p],
                    comp_filters: vec![],
                    empty: false,
                }],
                empty: false,
            }))
        };
        assert!(
            f(pf("SUMMARY", Some(("event", false)), None))
                .matches(&o)
                .unwrap()
        );
        assert!(
            !f(pf("SUMMARY", Some(("event", true)), None))
                .matches(&o)
                .unwrap()
        );
        assert!(
            f(pf("CATEGORIES", Some(("some_category1", false)), None))
                .matches(&o)
                .unwrap()
        );
        let accepted = ParamFilter {
            name: "PARTSTAT".into(),
            is_not_defined: false,
            text_match: Some(TextMatch {
                text: "accepted".into(),
                negate: false,
                match_type: MatchType::Contains,
            }),
        };
        assert!(f(pf("ATTENDEE", None, Some(accepted))).matches(&o).unwrap());
        let undefined = ParamFilter {
            name: "PARTSTAT".into(),
            is_not_defined: true,
            text_match: None,
        };
        assert!(
            !f(pf("ATTENDEE", None, Some(undefined)))
                .matches(&o)
                .unwrap()
        );
    }
}
