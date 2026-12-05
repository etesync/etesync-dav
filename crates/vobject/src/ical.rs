//! iCalendar objects: validation of uploaded objects, dates, time zones and recurrence.
//!
//! Time zones are resolved with `calcard` (IANA names, Windows names and custom `VTIMEZONE`
//! definitions). Recurrence rules are expanded with the `rrule` crate in local wall-clock time and
//! each occurrence is then mapped to UTC through the event's zone, which is how RFC 5545 defines
//! recurrence ("09:00 local every Monday", across DST changes).

use std::str::FromStr;

use calcard::common::timezone::Tz as CalTz;
use calcard::icalendar::timezone::TzResolver;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

use crate::contentline::{self, Component, Property};

/// Errors for objects that must be rejected (HTTP 400 on PUT).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("not a valid iCalendar/vCard object: {0}")]
    Syntax(String),
    #[error("{0}")]
    Invalid(String),
}

impl From<contentline::ParseError> for ValidationError {
    fn from(e: contentline::ParseError) -> Self {
        ValidationError::Syntax(e.to_string())
    }
}

/// A date or date-time value, resolved to UTC (dates and floating times are taken as UTC, as
/// Radicale does).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateValue {
    pub utc: DateTime<Utc>,
    /// Whether the value was a DATE (no time).
    pub is_date: bool,
}

impl DateValue {
    /// End of the "instant" this value designates for time-range purposes.
    pub fn plus(self, d: Duration) -> DateTime<Utc> {
        self.utc
            .checked_add_signed(d)
            .unwrap_or(DateTime::<Utc>::MAX_UTC)
    }
}

/// A time zone: one calcard resolves (IANA/Windows names, recognised VTIMEZONEs), or a custom
/// VTIMEZONE definition we evaluate ourselves.
#[derive(Clone, Debug)]
pub enum Zone {
    Cal(CalTz),
    Custom(std::sync::Arc<CustomZone>),
}

impl Zone {
    /// Local wall-clock time → UTC.
    pub fn to_utc(&self, naive: NaiveDateTime) -> DateTime<Utc> {
        match self {
            Zone::Cal(tz) => tz
                .from_local_datetime(&naive)
                .earliest()
                .or_else(|| {
                    tz.from_local_datetime(&(naive + Duration::hours(1)))
                        .earliest()
                })
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive)),
            Zone::Custom(z) => {
                Utc.from_utc_datetime(&(naive - Duration::seconds(z.offset_at_local(naive) as i64)))
            }
        }
    }
    /// UTC → local wall-clock time.
    pub fn from_utc(&self, utc: DateTime<Utc>) -> NaiveDateTime {
        match self {
            Zone::Cal(tz) => utc.with_timezone(tz).naive_local(),
            Zone::Custom(z) => {
                let guess =
                    utc.naive_utc() + Duration::seconds(z.offset_at_local(utc.naive_utc()) as i64);
                utc.naive_utc() + Duration::seconds(z.offset_at_local(guess) as i64)
            }
        }
    }
}

/// A VTIMEZONE definition: STANDARD/DAYLIGHT observances with their onsets.
#[derive(Debug)]
pub struct CustomZone {
    observances: Vec<Observance>,
}

#[derive(Debug)]
struct Observance {
    dtstart: NaiveDateTime,
    rrule: Option<String>,
    rdates: Vec<NaiveDateTime>,
    offset_from: i32,
    offset_to: i32,
}

fn parse_utc_offset(v: &str) -> Option<i32> {
    let v = v.trim();
    let (sign, rest) = match v.as_bytes().first()? {
        b'-' => (-1, &v[1..]),
        b'+' => (1, &v[1..]),
        _ => (1, v),
    };
    if rest.len() < 4 {
        return None;
    }
    let h: i32 = rest[0..2].parse().ok()?;
    let m: i32 = rest[2..4].parse().ok()?;
    let sec: i32 = if rest.len() >= 6 {
        rest[4..6].parse().ok()?
    } else {
        0
    };
    Some(sign * (h * 3600 + m * 60 + sec))
}

impl CustomZone {
    fn from_vtimezone(c: &Component) -> Option<Self> {
        let mut observances = Vec::new();
        for o in c
            .children
            .iter()
            .filter(|o| o.name == "STANDARD" || o.name == "DAYLIGHT")
        {
            let dtstart = o
                .prop("DTSTART")
                .and_then(|p| parse_date_time(&p.value, false))
                .map(|(n, _, _)| n)?;
            observances.push(Observance {
                dtstart,
                rrule: o.prop("RRULE").map(|p| p.value.clone()),
                rdates: o
                    .props_named("RDATE")
                    .flat_map(|p| {
                        p.value
                            .split(',')
                            .filter_map(|v| parse_date_time(v, false).map(|(n, _, _)| n))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
                offset_from: o
                    .prop("TZOFFSETFROM")
                    .and_then(|p| parse_utc_offset(&p.value))
                    .unwrap_or(0),
                offset_to: o
                    .prop("TZOFFSETTO")
                    .and_then(|p| parse_utc_offset(&p.value))?,
            });
        }
        (!observances.is_empty()).then_some(CustomZone { observances })
    }

    /// The UTC offset (seconds) in effect at a local time: that of the observance with the latest
    /// onset at or before it.
    fn offset_at_local(&self, local: NaiveDateTime) -> i32 {
        let mut best: Option<(NaiveDateTime, i32)> = None;
        for o in &self.observances {
            let mut latest: Option<NaiveDateTime> = (o.dtstart <= local).then_some(o.dtstart);
            for r in &o.rdates {
                if *r <= local && latest.is_none_or(|l| *r > l) {
                    latest = Some(*r);
                }
            }
            if let Some(rule) = &o.rrule {
                let start = Utc
                    .from_utc_datetime(&o.dtstart)
                    .with_timezone(&rrule::Tz::UTC);
                let normalized: String = rule
                    .split(';')
                    .map(|p| match p.split_once('=') {
                        Some((k, v)) if k.eq_ignore_ascii_case("UNTIL") => {
                            match parse_date_time(v, false) {
                                Some((n, _, _)) => format!("UNTIL={}", n.format("%Y%m%dT%H%M%SZ")),
                                None => p.to_owned(),
                            }
                        }
                        _ => p.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(";");
                if let Ok(set) = rrule::RRule::<rrule::Unvalidated>::from_str(&normalized)
                    .and_then(|r| r.build(start))
                {
                    for onset in set.into_iter().take(2000) {
                        let n = onset.naive_utc();
                        if n > local {
                            break;
                        }
                        if latest.is_none_or(|l| n > l) {
                            latest = Some(n);
                        }
                    }
                }
            }
            if let Some(l) = latest
                && best.is_none_or(|(b, _)| l > b)
            {
                best = Some((l, o.offset_to));
            }
        }
        match best {
            Some((_, off)) => off,
            None => self
                .observances
                .iter()
                .min_by_key(|o| o.dtstart)
                .map(|o| o.offset_from)
                .unwrap_or(0),
        }
    }
}

/// A local (wall-clock) date-time with the zone it is in.
#[derive(Clone, Debug)]
pub struct LocalValue {
    pub naive: NaiveDateTime,
    pub is_date: bool,
    /// `None` for floating times and dates (taken as UTC), `Some(UTC)` for values written with `Z`.
    pub tz: Option<Zone>,
}

impl LocalValue {
    pub fn to_utc(&self) -> DateTime<Utc> {
        match &self.tz {
            None => Utc.from_utc_datetime(&self.naive),
            Some(z) => z.to_utc(self.naive),
        }
    }
    pub fn value(&self) -> DateValue {
        DateValue {
            utc: self.to_utc(),
            is_date: self.is_date,
        }
    }
}

/// A parsed VCALENDAR with its time zone resolver.
pub struct CalendarObject {
    pub root: Component,
    tz: TzResolver<String>,
    custom: std::collections::HashMap<String, std::sync::Arc<CustomZone>>,
}

fn custom_zones(
    root: &Component,
    tz: &TzResolver<String>,
) -> std::collections::HashMap<String, std::sync::Arc<CustomZone>> {
    let mut out = std::collections::HashMap::new();
    for c in root.children.iter().filter(|c| c.name == "VTIMEZONE") {
        let Some(id) = c.prop("TZID").map(|p| p.value.trim().to_owned()) else {
            continue;
        };
        if tz.resolve(&id).is_some() {
            continue;
        }
        if let Some(z) = CustomZone::from_vtimezone(c) {
            out.insert(id, std::sync::Arc::new(z));
        }
    }
    out
}

impl std::fmt::Debug for CalendarObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CalendarObject")
            .field("root", &self.root)
            .finish()
    }
}

/// Build a time zone resolver from the object's VTIMEZONEs (via calcard).
fn tz_resolver(text: &str) -> TzResolver<String> {
    let mut parser = calcard::Parser::new(text);
    match parser.entry() {
        calcard::Entry::ICalendar(ical) => ical.build_owned_tz_resolver().with_default(CalTz::UTC),
        _ => calcard::icalendar::ICalendar::default()
            .build_owned_tz_resolver()
            .with_default(CalTz::UTC),
    }
}

impl CalendarObject {
    /// Parse without validation (stored objects).
    pub fn parse(text: &str) -> Result<Self, ValidationError> {
        let root = contentline::parse_one(text)?;
        if root.name != "VCALENDAR" {
            return Err(ValidationError::Invalid(format!(
                "{} is not a VCALENDAR",
                root.name
            )));
        }
        let tz = tz_resolver(text);
        let custom = custom_zones(&root, &tz);
        Ok(CalendarObject { tz, custom, root })
    }

    pub fn from_component(root: Component) -> Self {
        let tz = tz_resolver(&root.serialize());
        let custom = custom_zones(&root, &tz);
        CalendarObject { root, tz, custom }
    }

    /// The name of the first non-VTIMEZONE component (VEVENT, VTODO, VJOURNAL…), Radicale's
    /// `find_tag`.
    pub fn component_name(&self) -> Option<&str> {
        self.root
            .children
            .iter()
            .find(|c| c.name != "VTIMEZONE")
            .map(|c| c.name.as_str())
    }

    /// The UID of the object (first VEVENT/VJOURNAL/VTODO with a UID).
    pub fn uid(&self) -> Option<String> {
        for name in ["VEVENT", "VJOURNAL", "VTODO"] {
            if let Some(c) = self.root.children_named(name).next() {
                return c.prop("UID").map(|p| p.value.trim().to_owned());
            }
        }
        None
    }

    pub fn components<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Component> + 'a {
        let name = name.to_ascii_uppercase();
        self.root.children.iter().filter(move |c| c.name == name)
    }

    pub fn resolve_tz(&self, tzid: &str) -> Option<Zone> {
        let id = tzid.trim();
        self.tz
            .resolve(tzid)
            .or_else(|| self.tz.resolve(id))
            .map(Zone::Cal)
            .or_else(|| self.custom.get(id).cloned().map(Zone::Custom))
    }

    /// Parse a DATE / DATE-TIME property value (first value of a list).
    pub fn local_value(&self, prop: &Property) -> Option<LocalValue> {
        self.local_values(prop).into_iter().next()
    }

    /// Parse all comma-separated DATE / DATE-TIME / PERIOD values (start of periods).
    pub fn local_values(&self, prop: &Property) -> Vec<LocalValue> {
        let tz = prop.param_value("TZID").and_then(|t| self.resolve_tz(t));
        let value_is_date = prop
            .param_value("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
        prop.value
            .split(',')
            .filter_map(|v| {
                let v = v.split('/').next().unwrap_or(v).trim();
                parse_date_time(v, value_is_date).map(|(naive, is_date, utc)| LocalValue {
                    naive,
                    is_date,
                    tz: if is_date {
                        None
                    } else if utc {
                        Some(Zone::Cal(CalTz::UTC))
                    } else {
                        tz.clone()
                    },
                })
            })
            .collect()
    }

    /// The UTC value of a date property.
    pub fn date_value(&self, prop: &Property) -> Option<DateValue> {
        self.local_value(prop).map(|v| v.value())
    }
}

/// Parse `YYYYMMDD` or `YYYYMMDDTHHMMSS[Z]`. Returns (naive, is_date, is_utc).
pub fn parse_date_time(v: &str, force_date: bool) -> Option<(NaiveDateTime, bool, bool)> {
    let v = v.trim();
    if v.len() == 8 || force_date {
        let d = NaiveDate::parse_from_str(&v[..8.min(v.len())], "%Y%m%d").ok()?;
        return Some((d.and_time(NaiveTime::MIN), true, false));
    }
    let utc = v.ends_with('Z') || v.ends_with('z');
    let core = v.trim_end_matches(['Z', 'z']);
    let dt = NaiveDateTime::parse_from_str(core, "%Y%m%dT%H%M%S").ok()?;
    Some((dt, false, utc))
}

/// Parse an RFC 5545 duration (`[+-]P[nW][nD][T[nH][nM][nS]]`).
pub fn parse_duration(v: &str) -> Option<Duration> {
    let v = v.trim();
    let (neg, rest) = match v.as_bytes().first()? {
        b'-' => (true, &v[1..]),
        b'+' => (false, &v[1..]),
        _ => (false, v),
    };
    let rest = rest.strip_prefix(['P', 'p'])?;
    let mut total = Duration::zero();
    let mut num = String::new();
    let mut in_time = false;
    let mut any = false;
    for c in rest.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' | 't' => in_time = true,
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                any = true;
                total += match (c.to_ascii_uppercase(), in_time) {
                    ('W', false) => Duration::weeks(n),
                    ('D', false) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    if !any || !num.is_empty() {
        return None;
    }
    Some(if neg { -total } else { total })
}

/// Format a UTC date-time as `YYYYMMDDTHHMMSSZ`.
pub fn format_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

/// Format a date as `YYYYMMDD`.
pub fn format_date(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%d").to_string()
}

/// Parse a CalDAV time-range attribute (`YYYYMMDDTHHMMSSZ`).
pub fn parse_utc(v: &str) -> Option<DateTime<Utc>> {
    let (naive, is_date, _) = parse_date_time(v, false)?;
    let _ = is_date;
    Some(Utc.from_utc_datetime(&naive))
}

// ------------------------------------------------------------------------------------------------
// Recurrence

/// Upper bound on generated occurrences per component, to bound work on pathological rules.
pub const MAX_OCCURRENCES: usize = 100_000;

/// One occurrence of a (possibly recurring) component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub start: DateValue,
    /// The occurrence start as a local value (for RECURRENCE-ID / expand output).
    pub local: NaiveDateTime,
}

/// Whether the component has recurrence (RRULE or RDATE), vobject's `child.rruleset`.
pub fn is_recurring(comp: &Component) -> bool {
    comp.has_prop("RRULE") || comp.has_prop("RDATE")
}

/// Whether any RRULE of the component is unbounded (no COUNT and no UNTIL).
pub fn is_infinite(comp: &Component) -> bool {
    comp.props_named("RRULE").any(|r| {
        let up = r.value.to_ascii_uppercase();
        !up.contains("UNTIL=") && !up.contains("COUNT=")
    })
}

/// Lazily iterate the occurrences of a recurring component (RRULE ∪ RDATE − EXDATE), in order,
/// skipping any whose start (UTC) is in `ignore`.
pub fn occurrences<'a>(
    obj: &'a CalendarObject,
    comp: &'a Component,
    ignore: &'a [DateTime<Utc>],
) -> Result<Box<dyn Iterator<Item = Occurrence> + 'a>, ValidationError> {
    // The recurrence base: DTSTART (or DUE for tasks without one, as vobject does).
    let base_prop = comp.prop("DTSTART").or_else(|| {
        if comp.name == "VTODO" {
            comp.prop("DUE")
        } else {
            None
        }
    });
    let dtstart = base_prop
        .and_then(|p| obj.local_value(p))
        .ok_or_else(|| ValidationError::Invalid("recurring component without DTSTART".into()))?;
    let zone = dtstart.tz.clone();
    let (start_is_date, start_naive) = (dtstart.is_date, dtstart.naive);
    let zone_v = zone.clone();
    let to_value = move |naive: NaiveDateTime| {
        LocalValue {
            naive,
            is_date: start_is_date,
            tz: zone_v.clone(),
        }
        .value()
    };
    // Convert another value into DTSTART's wall-clock space.
    let zone_l = zone.clone();
    let to_local = move |v: LocalValue| -> NaiveDateTime {
        if v.is_date && !start_is_date {
            v.naive.date().and_time(start_naive.time())
        } else if start_is_date || v.tz.is_none() {
            v.naive
        } else {
            let utc = v.to_utc();
            match &zone_l {
                Some(z) => z.from_utc(utc),
                None => utc.naive_utc(),
            }
        }
    };

    let mut sets: Vec<Box<dyn Iterator<Item = NaiveDateTime>>> = Vec::new();
    let floating_start = Utc
        .from_utc_datetime(&dtstart.naive)
        .with_timezone(&rrule::Tz::UTC);
    for rrule_prop in comp.props_named("RRULE") {
        let rule = build_rrule(&rrule_prop.value, &dtstart, zone.as_ref())?;
        let set = rule.build(floating_start).map_err(|e| {
            ValidationError::Invalid(format!("invalid RRULE {:?}: {e}", rrule_prop.value))
        })?;
        sets.push(Box::new(set.into_iter().map(|d| d.naive_utc())));
    }
    if comp.has_prop("RRULE") {
        // RRULE iteration includes DTSTART only if it matches the rule; RFC 5545 always counts it.
    } else {
        sets.push(Box::new(std::iter::once(dtstart.naive)));
    }
    let mut rdates: Vec<NaiveDateTime> = comp
        .props_named("RDATE")
        .flat_map(|p| obj.local_values(p))
        .map(&to_local)
        .collect();
    if comp.has_prop("RRULE") {
        rdates.push(dtstart.naive);
    }
    rdates.sort();
    rdates.dedup();
    sets.push(Box::new(rdates.into_iter()));
    let exdates: Vec<NaiveDateTime> = comp
        .props_named("EXDATE")
        .flat_map(|p| obj.local_values(p))
        .map(&to_local)
        .collect();

    let merged = MergeSorted::new(sets);
    let mut last: Option<NaiveDateTime> = None;
    let iter = merged
        .filter(move |n| {
            // dedupe
            let dup = last == Some(*n);
            last = Some(*n);
            !dup
        })
        .filter(move |n| !exdates.contains(n))
        .take(MAX_OCCURRENCES)
        .map(move |naive| Occurrence {
            start: to_value(naive),
            local: naive,
        })
        .filter(move |o| !ignore.contains(&o.start.utc));
    Ok(Box::new(iter))
}

/// Parse an RRULE value for expansion in DTSTART's wall-clock space.
fn build_rrule(
    value: &str,
    dtstart: &LocalValue,
    zone: Option<&Zone>,
) -> Result<rrule::RRule<rrule::Unvalidated>, ValidationError> {
    // Rewrite UNTIL into DTSTART's wall-clock space (the `rrule` crate requires UNTIL to be in
    // the same space as DTSTART, and we iterate "floating" local times).
    let parts: Vec<String> = value
        .trim()
        .split(';')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let Some((k, v)) = p.split_once('=') else {
                return p.to_owned();
            };
            if !k.eq_ignore_ascii_case("UNTIL") {
                return p.to_owned();
            }
            let Some((naive, is_date, utc)) = parse_date_time(v, false) else {
                return p.to_owned();
            };
            let local = if is_date {
                naive
                    .date()
                    .and_time(NaiveTime::from_hms_opt(23, 59, 59).unwrap())
            } else if utc && !dtstart.is_date {
                match zone {
                    Some(z) => z.from_utc(Utc.from_utc_datetime(&naive)),
                    None => naive,
                }
            } else {
                naive
            };
            format!("UNTIL={}", local.format("%Y%m%dT%H%M%SZ"))
        })
        .collect();
    let normalized = parts.join(";");
    rrule::RRule::<rrule::Unvalidated>::from_str(&normalized)
        .map_err(|e| ValidationError::Invalid(format!("invalid RRULE {value:?}: {e}")))
}

/// Merge several individually sorted iterators.
struct MergeSorted<T: Ord> {
    iters: Vec<std::iter::Peekable<Box<dyn Iterator<Item = T>>>>,
}

impl<T: Ord> MergeSorted<T> {
    fn new(iters: Vec<Box<dyn Iterator<Item = T>>>) -> Self {
        MergeSorted {
            iters: iters.into_iter().map(|i| i.peekable()).collect(),
        }
    }
}

impl<T: Ord + Copy> Iterator for MergeSorted<T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        let heads: Vec<Option<T>> = self.iters.iter_mut().map(|it| it.peek().copied()).collect();
        let best = heads
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.map(|v| (v, i)))
            .min()
            .map(|(_, i)| i)?;
        self.iters[best].next()
    }
}

// ------------------------------------------------------------------------------------------------
// Validation of uploaded objects (Radicale's check_and_sanitize_items, single object)

/// The result of validating an uploaded calendar object.
#[derive(Debug, Clone)]
pub struct PreparedCalendar {
    /// The (possibly sanitised) serialised object to store.
    pub text: String,
    pub uid: String,
    /// VEVENT / VTODO / VJOURNAL / … (first non-VTIMEZONE component).
    pub component: String,
}

/// Validate a calendar object uploaded to a calendar collection, applying Radicale's client
/// workarounds. Errors map to HTTP 400.
pub fn prepare_calendar_object(text: &str) -> Result<PreparedCalendar, ValidationError> {
    let mut all = contentline::parse_all(text)?;
    if all.len() != 1 {
        return Err(ValidationError::Invalid(format!(
            "item contains {} components",
            all.len()
        )));
    }
    let mut root = all.swap_remove(0);
    if root.name != "VCALENDAR" {
        return Err(ValidationError::Invalid(format!(
            "item type {} not supported in a calendar",
            root.name
        )));
    }
    // calcard must be able to make sense of it too.
    match calcard::Parser::new(text).entry() {
        calcard::Entry::ICalendar(_) => {}
        other => return Err(ValidationError::Syntax(format!("{other:?}"))),
    }
    // Microsoft clients append trailing spaces to TZID/TZNAME values.
    strip_tzid_spaces(&mut root);

    let mut component_name: Option<String> = None;
    let mut object_uid: Option<String> = None;
    let mut uid_set = false;
    for comp in &root.children {
        if comp.name == "VTIMEZONE" {
            continue;
        }
        match &component_name {
            None => component_name = Some(comp.name.clone()),
            Some(n) if *n != comp.name => {
                return Err(ValidationError::Invalid(format!(
                    "multiple component types in object: {n}, {}",
                    comp.name
                )));
            }
            _ => {}
        }
        if !matches!(comp.name.as_str(), "VTODO" | "VEVENT" | "VJOURNAL") {
            continue;
        }
        let uid = comp
            .prop("UID")
            .map(|p| p.value.trim().to_owned())
            .unwrap_or_default();
        if !uid_set {
            uid_set = true;
            if uid.is_empty() {
                return Err(ValidationError::Invalid(format!(
                    "{} component without UID in object",
                    comp.name
                )));
            }
            object_uid = Some(uid);
        } else if object_uid.as_deref() != Some(uid.as_str()) {
            return Err(ValidationError::Invalid(format!(
                "multiple {} components with different UIDs in object",
                comp.name
            )));
        }
    }
    let component =
        component_name.ok_or_else(|| ValidationError::Invalid("empty calendar object".into()))?;
    let uid = match object_uid {
        Some(u) => u,
        None => {
            return Err(ValidationError::Invalid(format!(
                "{component} objects are not supported"
            )));
        }
    };

    // Per-component workarounds and checks.
    let snapshot = CalendarObject::from_component(root.clone());
    for comp in root
        .children
        .iter_mut()
        .filter(|c| matches!(c.name.as_str(), "VTODO" | "VEVENT" | "VJOURNAL"))
    {
        // Lightning (Thunderbird): rescheduling one occurrence of a series creates an event with
        // both DTEND and DURATION:PT0S.
        if comp.has_prop("DTEND")
            && comp.prop("DURATION").and_then(|d| parse_duration(&d.value))
                == Some(Duration::zero())
        {
            comp.remove_props("DURATION");
        }
        // Evolution: EXDATE/RDATE as DATE when DTSTART is a DATE-TIME (or the reverse). Convert
        // them to DTSTART's value type.
        if let Some(dtstart_prop) = comp.prop("DTSTART").cloned()
            && let Some(ref_value) = snapshot.local_value(&dtstart_prop)
        {
            for prop in comp
                .props
                .iter_mut()
                .filter(|p| p.is("EXDATE") || p.is("RDATE"))
            {
                coerce_date_list(prop, &dtstart_prop, &ref_value);
            }
        }
        // Recurrence rules must be valid.
        if is_recurring(comp) {
            let obj = CalendarObject::from_component(Component {
                children: vec![comp.clone()],
                ..snapshot.root.clone()
            });
            let comp_ref = &obj.root.children[0];
            let mut it = occurrences(&obj, comp_ref, &[])?;
            let _ = it.next();
        }
    }
    Ok(PreparedCalendar {
        text: root.serialize(),
        uid,
        component,
    })
}

fn strip_tzid_spaces(comp: &mut Component) {
    for p in &mut comp.props {
        if let Some(values) = p
            .params
            .iter_mut()
            .find(|pa| pa.name.eq_ignore_ascii_case("TZID"))
        {
            for v in &mut values.values {
                *v = v.trim().to_owned();
            }
        }
        if comp.name == "VTIMEZONE" && p.is("TZID") || p.is("TZNAME") {
            p.value = p.value.trim().to_owned();
        }
    }
    for c in &mut comp.children {
        strip_tzid_spaces(c);
    }
}

fn coerce_date_list(prop: &mut Property, dtstart: &Property, ref_value: &LocalValue) {
    let values: Vec<&str> = prop.value.split(',').map(str::trim).collect();
    let prop_is_date = |v: &str| v.len() == 8;
    let all_same = values.iter().all(|v| prop_is_date(v) == ref_value.is_date);
    if all_same || values.iter().any(|v| v.contains('/')) {
        return;
    }
    let converted: Vec<String> = values
        .iter()
        .filter_map(|v| {
            let (naive, _, _) = parse_date_time(v, false)?;
            Some(if ref_value.is_date {
                naive.format("%Y%m%d").to_string()
            } else {
                let dt = naive.date().and_time(ref_value.naive.time());
                let utc = dtstart.value.trim().ends_with('Z');
                format!(
                    "{}{}",
                    dt.format("%Y%m%dT%H%M%S"),
                    if utc { "Z" } else { "" }
                )
            })
        })
        .collect();
    prop.value = converted.join(",");
    prop.remove_param("VALUE");
    if let Some(v) = dtstart.param("VALUE") {
        prop.set_param("VALUE", v.to_vec());
    }
    prop.remove_param("TZID");
    if let Some(t) = dtstart.param("TZID")
        && !ref_value.is_date
    {
        prop.set_param("TZID", t.to_vec());
    }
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

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("-P1D"), Some(Duration::days(-1)));
        assert_eq!(parse_duration("P2W"), Some(Duration::weeks(2)));
        assert_eq!(parse_duration("PT0S"), Some(Duration::zero()));
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(parse_duration("garbage"), None);
        assert_eq!(parse_duration("P"), None);
    }

    #[test]
    fn dst_aware_occurrences() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=America/New_York:20240301T090000\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\n",
        );
        let comp = o.components("VEVENT").next().unwrap();
        let starts: Vec<String> = occurrences(&o, comp, &[])
            .unwrap()
            .map(|x| format_utc(x.start.utc))
            .collect();
        assert_eq!(
            starts,
            ["20240301T140000Z", "20240308T140000Z", "20240315T130000Z"]
        );
    }

    #[test]
    fn exdate_rdate_and_dtstart_not_matching_rule() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART:20240101T100000Z\r\nRRULE:FREQ=DAILY;COUNT=4\r\nEXDATE:20240102T100000Z\r\nRDATE:20240301T100000Z\r\nEND:VEVENT\r\n",
        );
        let comp = o.components("VEVENT").next().unwrap();
        let starts: Vec<String> = occurrences(&o, comp, &[])
            .unwrap()
            .map(|x| format_utc(x.start.utc))
            .collect();
        assert_eq!(
            starts,
            [
                "20240101T100000Z",
                "20240103T100000Z",
                "20240104T100000Z",
                "20240301T100000Z"
            ]
        );
    }

    #[test]
    fn until_in_utc_with_local_start() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=Europe/Berlin:20240101T090000\r\nRRULE:FREQ=DAILY;UNTIL=20240103T080000Z\r\nEND:VEVENT\r\n",
        );
        let comp = o.components("VEVENT").next().unwrap();
        assert_eq!(occurrences(&o, comp, &[]).unwrap().count(), 3);
    }

    #[test]
    fn all_day_series() {
        let o = obj(
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART;VALUE=DATE:19900415\r\nRRULE:FREQ=YEARLY\r\nEND:VEVENT\r\n",
        );
        let comp = o.components("VEVENT").next().unwrap();
        let first: Vec<_> = occurrences(&o, comp, &[])
            .unwrap()
            .take(2)
            .map(|x| (format_date(x.start.utc), x.start.is_date))
            .collect();
        assert_eq!(
            first,
            [("19900415".to_owned(), true), ("19910415".to_owned(), true)]
        );
    }

    #[test]
    fn custom_vtimezone_with_dst() {
        // A custom zone with DST rules (US Eastern under another name).
        let o = obj(concat!(
            "BEGIN:VTIMEZONE\r\nTZID:My Eastern\r\n",
            "BEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nDTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\r\nEND:DAYLIGHT\r\n",
            "BEGIN:STANDARD\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nDTSTART:19701101T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\r\nEND:STANDARD\r\n",
            "END:VTIMEZONE\r\n",
            "BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=My Eastern:20240301T090000\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\n",
        ));
        let comp = o.components("VEVENT").next().unwrap();
        let starts: Vec<String> = occurrences(&o, comp, &[])
            .unwrap()
            .map(|x| format_utc(x.start.utc))
            .collect();
        assert_eq!(
            starts,
            ["20240301T140000Z", "20240308T140000Z", "20240315T130000Z"]
        );
    }

    #[test]
    fn recurring_todo_based_on_due() {
        let o = obj(
            "BEGIN:VTODO\r\nUID:t\r\nDUE:20240101T100000Z\r\nRRULE:FREQ=DAILY;COUNT=2\r\nEND:VTODO\r\n",
        );
        let comp = o.components("VTODO").next().unwrap();
        assert_eq!(occurrences(&o, comp, &[]).unwrap().count(), 2);
    }

    #[test]
    fn validation_rules() {
        let ok = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20240101T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(prepare_calendar_object(ok).unwrap().uid, "a");
        assert!(prepare_calendar_object(&ok.replace("UID:a\r\n", "")).is_err());
        let mixed = ok.replace(
            "END:VEVENT\r\n",
            "END:VEVENT\r\nBEGIN:VTODO\r\nUID:a\r\nEND:VTODO\r\n",
        );
        assert!(prepare_calendar_object(&mixed).is_err());
        let two_uids = ok.replace(
            "END:VEVENT\r\n",
            "END:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nEND:VEVENT\r\n",
        );
        assert!(prepare_calendar_object(&two_uids).is_err());
        let bad_rule = ok.replace("UID:a\r\n", "UID:a\r\nRRULE:FREQ=SOMETIMES\r\n");
        assert!(prepare_calendar_object(&bad_rule).is_err());
        assert!(
            prepare_calendar_object("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:x\r\nEND:VCARD\r\n")
                .is_err()
        );
    }

    #[test]
    fn lightning_and_evolution_workarounds() {
        let t = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20240101T100000Z\r\nDTEND:20240101T110000Z\r\nDURATION:PT0S\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEXDATE;VALUE=DATE:20240102\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let p = prepare_calendar_object(t).unwrap();
        assert!(!p.text.contains("DURATION"), "{}", p.text);
        assert!(p.text.contains("EXDATE:20240102T100000Z"), "{}", p.text);
    }
}
