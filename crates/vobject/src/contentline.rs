//! A small, lossless iCalendar/vCard content-line layer (RFC 5545 §3.1, RFC 6350 §3.3).
//!
//! It parses text into a tree of components and properties *without* interpreting values, and
//! writes it back out unchanged except for line folding. That makes it the right tool for the
//! targeted rewrites etesync-dav does (client quirk fixes, vCard version conversion, expand):
//! everything we don't explicitly touch survives byte-for-byte (modulo folding).
//!
//! Semantic work (dates, time zones, recurrence) is done with `calcard` on top of this.

use std::fmt::Write as _;

/// A property parameter: `NAME=value1,value2`. Values keep their original quoting removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub values: Vec<String>,
}

/// One content line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    /// vCard property group (`item1.TEL`), if any.
    pub group: Option<String>,
    pub name: String,
    pub params: Vec<Param>,
    /// The raw (still escaped) value.
    pub value: String,
}

impl Property {
    pub fn new(name: &str, value: &str) -> Self {
        Property {
            group: None,
            name: name.to_owned(),
            params: vec![],
            value: value.to_owned(),
        }
    }

    /// Case-insensitive property name check.
    pub fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    /// The values of parameter `name` (case-insensitive), if present.
    pub fn param(&self, name: &str) -> Option<&[String]> {
        self.params
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .map(|p| p.values.as_slice())
    }

    /// The first value of parameter `name`.
    pub fn param_value(&self, name: &str) -> Option<&str> {
        self.param(name).and_then(|v| v.first()).map(String::as_str)
    }

    pub fn has_param(&self, name: &str) -> bool {
        self.param(name).is_some()
    }

    pub fn remove_param(&mut self, name: &str) {
        self.params.retain(|p| !p.name.eq_ignore_ascii_case(name));
    }

    pub fn set_param(&mut self, name: &str, values: Vec<String>) {
        match self
            .params
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(name))
        {
            Some(p) => p.values = values,
            None => self.params.push(Param {
                name: name.to_owned(),
                values,
            }),
        }
    }

    /// The value with text escapes (RFC 5545 §3.3.11) removed.
    pub fn text_value(&self) -> String {
        unescape_text(&self.value)
    }

    /// The value split on unescaped commas, each part unescaped (multi-valued text such as
    /// CATEGORIES).
    pub fn text_values(&self) -> Vec<String> {
        split_unescaped(&self.value, ',')
            .iter()
            .map(|v| unescape_text(v))
            .collect()
    }

    /// Serialise as an (unfolded) content line.
    pub fn to_line(&self) -> String {
        let mut out = String::new();
        if let Some(g) = &self.group {
            out.push_str(g);
            out.push('.');
        }
        out.push_str(&self.name);
        for p in &self.params {
            out.push(';');
            out.push_str(&p.name);
            if !p.values.is_empty() {
                out.push('=');
                for (i, v) in p.values.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if v.contains([':', ';', ',']) {
                        let _ = write!(out, "\"{v}\"");
                    } else {
                        out.push_str(v);
                    }
                }
            }
        }
        out.push(':');
        out.push_str(&self.value);
        out
    }
}

/// A component (`BEGIN:X` … `END:X`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    /// Upper-cased component name (VCALENDAR, VEVENT, VCARD, …).
    pub name: String,
    pub props: Vec<Property>,
    pub children: Vec<Component>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Component {
            name: name.to_ascii_uppercase(),
            props: vec![],
            children: vec![],
        }
    }

    pub fn prop(&self, name: &str) -> Option<&Property> {
        self.props.iter().find(|p| p.is(name))
    }

    pub fn prop_mut(&mut self, name: &str) -> Option<&mut Property> {
        self.props.iter_mut().find(|p| p.is(name))
    }

    pub fn props_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> + 'a {
        self.props.iter().filter(move |p| p.is(name))
    }

    pub fn has_prop(&self, name: &str) -> bool {
        self.prop(name).is_some()
    }

    pub fn remove_props(&mut self, name: &str) {
        self.props.retain(|p| !p.is(name));
    }

    /// Replace (or add) the single property `name`.
    pub fn set_prop(&mut self, prop: Property) {
        match self.props.iter().position(|p| p.is(&prop.name)) {
            Some(i) => {
                self.props[i] = prop;
                let name = self.props[i].name.clone();
                let mut seen = false;
                self.props.retain(|p| {
                    if p.is(&name) {
                        let keep = !seen;
                        seen = true;
                        keep
                    } else {
                        true
                    }
                });
            }
            None => self.props.push(prop),
        }
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Component> + 'a {
        self.children
            .iter()
            .filter(move |c| c.name.eq_ignore_ascii_case(name))
    }

    /// Serialise with CRLF line endings and RFC folding at 75 octets.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        self.write_into(&mut out);
        out
    }

    fn write_into(&self, out: &mut String) {
        fold_into(out, &format!("BEGIN:{}", self.name));
        for p in &self.props {
            fold_into(out, &p.to_line());
        }
        for c in &self.children {
            c.write_into(out);
        }
        fold_into(out, &format!("END:{}", self.name));
    }
}

/// Errors from the content-line parser.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("empty input")]
    Empty,
    #[error("line {0}: content outside of a component")]
    OutsideComponent(usize),
    #[error("line {0}: invalid content line")]
    InvalidLine(usize),
    #[error("line {0}: END:{1} does not match BEGIN:{2}")]
    Mismatched(usize, String, String),
    #[error("unterminated component {0}")]
    Unterminated(String),
}

/// Unfold lines (RFC 5545 §3.1). Accepts CRLF and bare LF. Blank lines are dropped (a known
/// workaround for clients that emit them).
pub fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if (line.starts_with(' ') || line.starts_with('\t')) && !lines.is_empty() {
            lines.last_mut().unwrap().push_str(&line[1..]);
        } else if !line.trim().is_empty() {
            lines.push(line.to_owned());
        }
    }
    lines
}

/// Parse one unfolded content line.
pub fn parse_line(line: &str) -> Option<Property> {
    // name / group
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] != b';' && bytes[i] != b':' {
        i += 1;
    }
    if i == 0 || i >= bytes.len() {
        return None;
    }
    let full_name = &line[..i];
    let (group, name) = match full_name.rsplit_once('.') {
        Some((g, n)) if !n.is_empty() => (Some(g.to_owned()), n.to_owned()),
        _ => (None, full_name.to_owned()),
    };
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let mut params = Vec::new();
    while i < bytes.len() && bytes[i] == b';' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b';' && bytes[i] != b':' {
            i += 1;
        }
        let pname = line[start..i].to_owned();
        let mut values = Vec::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            loop {
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                    let vstart = i;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    values.push(line[vstart..i.min(bytes.len())].to_owned());
                    if i < bytes.len() {
                        i += 1;
                    }
                } else {
                    let vstart = i;
                    while i < bytes.len()
                        && bytes[i] != b','
                        && bytes[i] != b';'
                        && bytes[i] != b':'
                    {
                        i += 1;
                    }
                    values.push(line[vstart..i].to_owned());
                }
                if i < bytes.len() && bytes[i] == b',' {
                    i += 1;
                    continue;
                }
                break;
            }
        }
        if pname.is_empty() {
            return None;
        }
        params.push(Param {
            name: pname,
            values,
        });
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    Some(Property {
        group,
        name,
        params,
        value: line[i + 1..].to_owned(),
    })
}

/// Parse a text that may contain several top-level components.
pub fn parse_all(text: &str) -> Result<Vec<Component>, ParseError> {
    let lines = unfold(text);
    if lines.is_empty() {
        return Err(ParseError::Empty);
    }
    let mut stack: Vec<Component> = Vec::new();
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let lineno = n + 1;
        let prop = parse_line(line).ok_or(ParseError::InvalidLine(lineno))?;
        if prop.is("BEGIN") {
            stack.push(Component::new(prop.value.trim()));
        } else if prop.is("END") {
            let comp = stack.pop().ok_or(ParseError::OutsideComponent(lineno))?;
            if !comp.name.eq_ignore_ascii_case(prop.value.trim()) {
                return Err(ParseError::Mismatched(
                    lineno,
                    prop.value.trim().to_owned(),
                    comp.name,
                ));
            }
            match stack.last_mut() {
                Some(parent) => parent.children.push(comp),
                None => out.push(comp),
            }
        } else {
            stack
                .last_mut()
                .ok_or(ParseError::OutsideComponent(lineno))?
                .props
                .push(prop);
        }
    }
    if let Some(c) = stack.pop() {
        return Err(ParseError::Unterminated(c.name));
    }
    if out.is_empty() {
        return Err(ParseError::Empty);
    }
    Ok(out)
}

/// Parse text that must contain exactly one top-level component.
pub fn parse_one(text: &str) -> Result<Component, ParseError> {
    let mut all = parse_all(text)?;
    // Extra top-level components are reported by the callers that care.
    Ok(all.swap_remove(0))
}

/// Append `line` folded at 75 octets (never splitting a UTF-8 sequence) plus CRLF.
pub fn fold_into(out: &mut String, line: &str) {
    const LIMIT: usize = 75;
    let mut width = 0;
    let mut first = true;
    for ch in line.chars() {
        let len = ch.len_utf8();
        let limit = if first { LIMIT } else { LIMIT - 1 };
        if width + len > limit {
            out.push_str("\r\n ");
            width = 0;
            first = false;
        }
        out.push(ch);
        width += len;
    }
    out.push_str("\r\n");
}

/// Remove RFC 5545 text escapes.
pub fn unescape_text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Escape text for a property value.
pub fn escape_text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Split on a separator that isn't backslash-escaped (escapes are kept).
pub fn split_unescaped(v: &str, sep: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut escaped = false;
    for c in v.chars() {
        if escaped {
            parts.last_mut().unwrap().push(c);
            escaped = false;
        } else if c == '\\' {
            parts.last_mut().unwrap().push(c);
            escaped = true;
        } else if c == sep {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_folding() {
        let long = "x".repeat(200);
        let text = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY;LANGUAGE=en:{long}\r\nX-A;X-P=\"a:b\",c:v\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let c = parse_one(&text).unwrap();
        assert_eq!(c.name, "VCALENDAR");
        let ev = &c.children[0];
        assert_eq!(ev.prop("summary").unwrap().value, long);
        assert_eq!(ev.prop("X-A").unwrap().param("X-P").unwrap(), ["a:b", "c"]);
        let out = c.serialize();
        assert!(out.lines().all(|l| l.trim_end_matches('\r').len() <= 75));
        assert_eq!(parse_one(&out).unwrap(), c);
    }

    #[test]
    fn folding_respects_utf8() {
        let mut out = String::new();
        fold_into(&mut out, &format!("SUMMARY:{}", "ü".repeat(60)));
        for l in out.split("\r\n") {
            assert!(l.len() <= 75, "{l}");
        }
        assert_eq!(unfold(&out)[0], format!("SUMMARY:{}", "ü".repeat(60)));
    }

    #[test]
    fn groups_and_lf_input() {
        let c =
            parse_one("BEGIN:VCARD\nVERSION:3.0\nitem1.TEL;TYPE=CELL:123\n\nEND:VCARD\n").unwrap();
        let tel = c.prop("TEL").unwrap();
        assert_eq!(tel.group.as_deref(), Some("item1"));
        assert_eq!(tel.to_line(), "item1.TEL;TYPE=CELL:123");
    }

    #[test]
    fn errors() {
        assert!(parse_all("").is_err());
        assert!(parse_all("BEGIN:VCALENDAR\r\n").is_err());
        assert!(parse_all("BEGIN:A\r\nEND:B\r\n").is_err());
        assert!(parse_all("garbage").is_err());
    }

    #[test]
    fn text_escapes() {
        let p = Property::new("CATEGORIES", "a\\,b,c\\nd");
        assert_eq!(p.text_values(), ["a,b", "c\nd"]);
        assert_eq!(escape_text("a,b;c\n"), "a\\,b\\;c\\n");
    }
}
