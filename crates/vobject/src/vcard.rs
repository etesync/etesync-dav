//! vCard handling: validation of uploaded cards and 3.0 ⇄ 4.0 conversion.
//!
//! EteSync clients store vCard 4.0. Apple Contacts only accepts 3.0 and silently drops a whole
//! sync on a card with 4.0 syntax in it, so cards are served as 3.0 unless the client asks for
//! 4.0 (RFC 6352 §5.1.1). The conversion is modelled on sabre/vobject's `VCardConverter`, as a
//! targeted rewrite of content lines so nothing we don't understand is lost.

use crate::contentline::{self, Component, Param, Property};
use crate::ical::ValidationError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V3,
    V4,
}

impl Version {
    pub fn as_str(self) -> &'static str {
        match self {
            Version::V3 => "3.0",
            Version::V4 => "4.0",
        }
    }
    pub fn parse(v: &str) -> Option<Self> {
        match v.trim() {
            "3.0" => Some(Version::V3),
            "4.0" => Some(Version::V4),
            _ => None,
        }
    }
}

/// The result of validating an uploaded card.
#[derive(Clone, Debug)]
pub struct PreparedCard {
    pub text: String,
    pub uid: String,
}

/// Validate a card uploaded to an address book (Radicale semantics: exactly one VCARD/VLIST with
/// a UID). Errors map to HTTP 400.
pub fn prepare_vcard(text: &str) -> Result<PreparedCard, ValidationError> {
    let all = contentline::parse_all(text)?;
    if all.len() != 1 {
        return Err(ValidationError::Invalid(format!(
            "item contains {} components",
            all.len()
        )));
    }
    let card = &all[0];
    if card.name != "VCARD" && card.name != "VLIST" {
        return Err(ValidationError::Invalid(format!(
            "item type {} not supported in an address book",
            card.name
        )));
    }
    if card.name == "VCARD" {
        match calcard::Parser::new(text).entry() {
            calcard::Entry::VCard(_) => {}
            other => return Err(ValidationError::Syntax(format!("{other:?}"))),
        }
        if !card.has_prop("VERSION") {
            return Err(ValidationError::Invalid("VCARD without VERSION".into()));
        }
        // FN is required by both vCard 3.0 and 4.0 (and by vobject, which Radicale validated with).
        if !card.has_prop("FN") {
            return Err(ValidationError::Invalid("VCARD without FN".into()));
        }
    }
    let uid = card
        .prop("UID")
        .map(|p| p.value.trim().to_owned())
        .unwrap_or_default();
    if uid.is_empty() {
        return Err(ValidationError::Invalid(format!(
            "{} without UID",
            card.name
        )));
    }
    Ok(PreparedCard {
        text: card.serialize(),
        uid,
    })
}

/// The VERSION of a card's text (defaults to 3.0 when absent or unknown).
pub fn version_of(card: &Component) -> Version {
    card.prop("VERSION")
        .and_then(|v| Version::parse(&v.value))
        .unwrap_or(Version::V3)
}

/// Serve `text` (a stored card) as `target`. Returns the original text if no conversion is
/// needed (or possible).
pub fn convert(text: &str, target: Version) -> String {
    let Ok(card) = contentline::parse_one(text) else {
        return text.to_owned();
    };
    if card.name != "VCARD" || version_of(&card) == target {
        return text.to_owned();
    }
    let converted = match target {
        Version::V3 => to_v3(card),
        Version::V4 => to_v4(card),
    };
    match converted {
        Some(c) => c.serialize(),
        None => text.to_owned(),
    }
}

fn is_group(card: &Component) -> bool {
    card.prop("KIND")
        .is_some_and(|k| k.value.trim().eq_ignore_ascii_case("group"))
}

/// Split comma-joined values inside parameter values (`TYPE="voice,home"` → `voice`, `home`).
fn flatten_param_values(p: &mut Param) {
    p.values = p
        .values
        .iter()
        .flat_map(|v| v.split(',').map(|s| s.trim().to_owned()))
        .filter(|v| !v.is_empty())
        .collect();
}

fn add_type(prop: &mut Property, value: &str) {
    match prop
        .params
        .iter_mut()
        .find(|p| p.name.eq_ignore_ascii_case("TYPE"))
    {
        Some(p) => {
            if !p.values.iter().any(|v| v.eq_ignore_ascii_case(value)) {
                p.values.push(value.to_owned());
            }
        }
        None => prop.params.push(Param {
            name: "TYPE".into(),
            values: vec![value.to_owned()],
        }),
    }
}

/// 4.0-only parameters with no 3.0 equivalent.
const V4_ONLY_PARAMS: &[&str] = &[
    "PID", "ALTID", "CALSCALE", "SORT-AS", "GEO", "TZ", "INDEX", "LEVEL", "CC", "LABEL",
];

fn to_v3(mut card: Component) -> Option<Component> {
    // Groups have no 3.0 representation that helps; leave them alone (as etesync-dav always did).
    if is_group(&card) {
        return None;
    }
    let mut out_props = Vec::with_capacity(card.props.len() + 1);
    for mut p in std::mem::take(&mut card.props) {
        let name = p.name.to_ascii_uppercase();
        for param in &mut p.params {
            if param.name.eq_ignore_ascii_case("TYPE") {
                flatten_param_values(param);
            }
        }
        // PREF=n → TYPE=pref
        if p.has_param("PREF") {
            p.remove_param("PREF");
            add_type(&mut p, "pref");
        }
        match name.as_str() {
            "VERSION" => {
                p.value = "3.0".into();
                p.params.clear();
            }
            "KIND" | "GENDER" | "LANG" | "CLIENTPIDMAP" | "XML" => {
                // No 3.0 equivalent; keep the information as an X- property.
                p.name = format!("X-{name}");
            }
            "ANNIVERSARY" => p.name = "X-ANNIVERSARY".into(),
            "PHOTO" | "LOGO" | "SOUND" => media_to_v3(&mut p),
            "TEL" => {
                let is_uri = p
                    .param_value("VALUE")
                    .is_some_and(|v| v.eq_ignore_ascii_case("uri"));
                if let Some(num) = p
                    .value
                    .strip_prefix("tel:")
                    .or_else(|| p.value.strip_prefix("TEL:"))
                {
                    p.value = num.split(';').next().unwrap_or(num).to_owned();
                    p.remove_param("VALUE");
                } else if is_uri {
                    p.remove_param("VALUE");
                }
            }
            "BDAY" | "DEATHDATE" => date_to_v3(&mut p),
            "MEMBER" => p.name = "X-ADDRESSBOOKSERVER-MEMBER".into(),
            _ => {}
        }
        for param in V4_ONLY_PARAMS {
            p.remove_param(param);
        }
        if p.has_param("MEDIATYPE") && !matches!(name.as_str(), "PHOTO" | "LOGO" | "SOUND") {
            p.remove_param("MEDIATYPE");
        }
        out_props.push(p);
    }
    card.props = out_props;
    // 3.0 requires FN and N.
    if !card.has_prop("FN") {
        let fn_value = card
            .prop("N")
            .map(|n| {
                let parts = contentline::split_unescaped(&n.value, ';');
                let given = parts.get(1).cloned().unwrap_or_default();
                let family = parts.first().cloned().unwrap_or_default();
                format!("{given} {family}").trim().to_owned()
            })
            .or_else(|| {
                card.prop("ORG")
                    .map(|o| contentline::split_unescaped(&o.value, ';')[0].clone())
            })
            .or_else(|| card.prop("EMAIL").map(|e| e.value.clone()))
            .unwrap_or_default();
        insert_after_version(&mut card, Property::new("FN", &fn_value));
    }
    if !card.has_prop("N") {
        let fn_value = card.prop("FN").map(|f| f.value.clone()).unwrap_or_default();
        insert_after_version(&mut card, Property::new("N", &format!("{fn_value};;;;")));
    }
    Some(card)
}

fn insert_after_version(card: &mut Component, prop: Property) {
    let pos = card
        .props
        .iter()
        .position(|p| p.is("VERSION"))
        .map(|i| i + 1)
        .unwrap_or(0);
    card.props.insert(pos, prop);
}

fn media_to_v3(p: &mut Property) {
    let mediatype = p.param_value("MEDIATYPE").map(str::to_owned);
    p.remove_param("MEDIATYPE");
    p.remove_param("VALUE");
    if let Some(rest) = p.value.strip_prefix("data:") {
        // data:[<mediatype>][;base64],<data>
        let (header, data) = rest.split_once(',').unwrap_or(("", rest));
        let header = header.trim_end_matches('\\');
        let mut parts = header.split(';');
        let mime = parts.next().unwrap_or("");
        let subtype = mime.rsplit('/').next().unwrap_or("").to_ascii_uppercase();
        p.value = data.to_owned();
        p.params
            .retain(|pa| !pa.name.eq_ignore_ascii_case("ENCODING"));
        p.params.push(Param {
            name: "ENCODING".into(),
            values: vec!["b".into()],
        });
        if !subtype.is_empty() && !p.has_param("TYPE") {
            p.params.push(Param {
                name: "TYPE".into(),
                values: vec![subtype],
            });
        }
    } else if !p.value.is_empty() {
        p.params.push(Param {
            name: "VALUE".into(),
            values: vec!["uri".into()],
        });
        if let (Some(mt), false) = (mediatype, p.has_param("TYPE"))
            && let Some(sub) = mt.rsplit('/').next()
        {
            p.params.push(Param {
                name: "TYPE".into(),
                values: vec![sub.to_ascii_uppercase()],
            });
        }
    }
}

/// 4.0 dates may omit the year (`--0415`) or be partial; 3.0 can't express that. Use Apple's
/// convention (`X-APPLE-OMIT-YEAR=1604`) for year-less dates, and basic → extended format.
fn date_to_v3(p: &mut Property) {
    let v = p.value.trim().to_owned();
    if let Some(md) = v.strip_prefix("--")
        && md.len() >= 4
        && md[..4].chars().all(|c| c.is_ascii_digit())
    {
        p.value = format!("1604-{}-{}", &md[..2], &md[2..4]);
        p.set_param("X-APPLE-OMIT-YEAR", vec!["1604".into()]);
    }
    p.remove_param("VALUE");
}

fn to_v4(mut card: Component) -> Option<Component> {
    let mut out_props = Vec::with_capacity(card.props.len());
    for mut p in std::mem::take(&mut card.props) {
        let name = p.name.to_ascii_uppercase();
        // TYPE=pref → PREF=1
        if let Some(t) = p
            .params
            .iter_mut()
            .find(|pa| pa.name.eq_ignore_ascii_case("TYPE"))
        {
            flatten_param_values(t);
            if t.values.iter().any(|v| v.eq_ignore_ascii_case("pref")) {
                t.values.retain(|v| !v.eq_ignore_ascii_case("pref"));
                if t.values.is_empty() {
                    p.remove_param("TYPE");
                }
                p.params.push(Param {
                    name: "PREF".into(),
                    values: vec!["1".into()],
                });
            }
        }
        match name.as_str() {
            "VERSION" => {
                p.value = "4.0".into();
                p.params.clear();
            }
            "X-ANNIVERSARY" => p.name = "ANNIVERSARY".into(),
            "X-KIND" => p.name = "KIND".into(),
            "X-GENDER" => p.name = "GENDER".into(),
            "X-ADDRESSBOOKSERVER-MEMBER" => p.name = "MEMBER".into(),
            "X-ADDRESSBOOKSERVER-KIND" => p.name = "KIND".into(),
            "PHOTO" | "LOGO" | "SOUND" => {
                let is_b = p.param_value("ENCODING").is_some_and(|e| {
                    e.eq_ignore_ascii_case("b") || e.eq_ignore_ascii_case("base64")
                });
                if is_b {
                    let subtype = p.param_value("TYPE").unwrap_or("jpeg").to_ascii_lowercase();
                    let kind = if name == "SOUND" { "audio" } else { "image" };
                    p.value = format!("data:{kind}/{subtype};base64,{}", p.value);
                    p.remove_param("ENCODING");
                    p.remove_param("TYPE");
                } else if p
                    .param_value("VALUE")
                    .is_some_and(|v| v.eq_ignore_ascii_case("uri"))
                {
                    p.remove_param("VALUE");
                    p.remove_param("TYPE");
                }
            }
            "BDAY" if p.param_value("X-APPLE-OMIT-YEAR").is_some() => {
                let digits: String = p.value.chars().filter(char::is_ascii_digit).collect();
                if digits.len() >= 8 {
                    p.value = format!("--{}", &digits[4..8]);
                }
                p.remove_param("X-APPLE-OMIT-YEAR");
            }
            _ => {}
        }
        p.remove_param("CHARSET");
        out_props.push(p);
    }
    card.props = out_props;
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contentline::parse_one;

    fn card4(extra: &str) -> String {
        format!(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:u\r\nFN:Jane Doe\r\nN:Doe;Jane;;;\r\n{extra}END:VCARD\r\n"
        )
    }
    fn lines(text: &str, name: &str) -> Vec<String> {
        let c = parse_one(text).unwrap();
        c.props_named(name).map(|p| p.to_line()).collect()
    }

    #[test]
    fn photo_data_uri() {
        let out = convert(
            &card4("PHOTO:data:image/jpeg;base64,/9j/4AAQ==\r\n"),
            Version::V3,
        );
        assert_eq!(lines(&out, "VERSION"), ["VERSION:3.0"]);
        assert_eq!(
            lines(&out, "PHOTO"),
            ["PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQ=="]
        );
        // and back
        let back = convert(&out, Version::V4);
        assert_eq!(
            lines(&back, "PHOTO"),
            ["PHOTO:data:image/jpeg;base64,/9j/4AAQ=="]
        );
    }

    #[test]
    fn photo_url_keeps_scheme() {
        let out = convert(
            &card4("PHOTO:https://example.com/jane.jpg\r\n"),
            Version::V3,
        );
        assert_eq!(
            lines(&out, "PHOTO"),
            ["PHOTO;VALUE=uri:https://example.com/jane.jpg"]
        );
    }

    #[test]
    fn tel_uri_pref_and_quoted_types() {
        let out = convert(
            &card4(
                "TEL;VALUE=uri;TYPE=\"voice,home\";PREF=1:tel:+1-555-555-5555\r\nEMAIL;PREF=1:j@example.com\r\n",
            ),
            Version::V3,
        );
        assert_eq!(
            lines(&out, "TEL"),
            ["TEL;TYPE=voice,home,pref:+1-555-555-5555"]
        );
        assert_eq!(lines(&out, "EMAIL"), ["EMAIL;TYPE=pref:j@example.com"]);
    }

    #[test]
    fn yearless_birthday() {
        let out = convert(&card4("BDAY:--0415\r\n"), Version::V3);
        assert_eq!(
            lines(&out, "BDAY"),
            ["BDAY;X-APPLE-OMIT-YEAR=1604:1604-04-15"]
        );
        assert_eq!(lines(&convert(&out, Version::V4), "BDAY"), ["BDAY:--0415"]);
    }

    #[test]
    fn groups_untouched_and_v3_unchanged() {
        let group = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:g\r\nKIND:group\r\nFN:Friends\r\nMEMBER:urn:uuid:x\r\nEND:VCARD\r\n";
        assert_eq!(convert(group, Version::V3), group);
        let v3 = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:x\r\nFN:X\r\nN:X;;;;\r\nEND:VCARD\r\n";
        assert_eq!(convert(v3, Version::V3), v3);
    }

    #[test]
    fn missing_fn_added() {
        let out = convert(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:x\r\nN:Doe;Jane;;;\r\nEND:VCARD\r\n",
            Version::V3,
        );
        assert_eq!(lines(&out, "FN"), ["FN:Jane Doe"]);
    }

    #[test]
    fn validation() {
        assert!(
            prepare_vcard("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:a\r\nFN:A\r\nEND:VCARD\r\n").is_ok()
        );
        assert!(prepare_vcard("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nEND:VCARD\r\n").is_err());
        assert!(
            prepare_vcard(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:a\r\nEMAIL:x@example.com\r\nEND:VCARD\r\n"
            )
            .is_err()
        );
        assert!(prepare_vcard("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n").is_err());
        assert!(prepare_vcard("nonsense").is_err());
    }
}
