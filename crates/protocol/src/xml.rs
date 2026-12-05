//! Minimal XML output for DAV responses, plus helpers over `roxmltree` for parsing requests.
//!
//! Requests are parsed with `roxmltree`, which never resolves external entities and caps entity
//! expansion, so XXE and "billion laughs" style bodies are rejected rather than executed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const DAV: &str = "DAV:";
pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
pub const CS: &str = "http://calendarserver.org/ns/";
pub const ICAL: &str = "http://apple.com/ns/ical/";

/// Well-known prefixes (as Radicale registers them); DAV: is the default namespace.
const PREFIXES: &[(&str, &str)] = &[
    (DAV, ""),
    (CALDAV, "C"),
    (CARDDAV, "CR"),
    (CS, "CS"),
    (ICAL, "ICAL"),
    ("http://me.com/_namespace/", "ME"),
    ("http://radicale.org/ns/", "RADICALE"),
];

/// A qualified name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QName {
    pub ns: String,
    pub name: String,
}

impl QName {
    pub fn new(ns: &str, name: &str) -> Self {
        QName {
            ns: ns.to_owned(),
            name: name.to_owned(),
        }
    }
    pub fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }
    /// Clark notation `{ns}name`.
    pub fn clark(&self) -> String {
        format!("{{{}}}{}", self.ns, self.name)
    }
    pub fn from_clark(s: &str) -> Option<Self> {
        let rest = s.strip_prefix('{')?;
        let (ns, name) = rest.split_once('}')?;
        Some(QName::new(ns, name))
    }
    pub fn of(node: &roxmltree::Node) -> Self {
        QName::new(
            node.tag_name().namespace().unwrap_or(""),
            node.tag_name().name(),
        )
    }
}

/// An output element.
#[derive(Clone, Debug)]
pub struct Element {
    pub name: QName,
    pub attrs: Vec<(String, String)>,
    pub text: Option<String>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn new(ns: &str, name: &str) -> Self {
        Element {
            name: QName::new(ns, name),
            attrs: vec![],
            text: None,
            children: vec![],
        }
    }
    pub fn from_qname(q: &QName) -> Self {
        Element {
            name: q.clone(),
            attrs: vec![],
            text: None,
            children: vec![],
        }
    }
    pub fn text(mut self, t: impl Into<String>) -> Self {
        self.text = Some(t.into());
        self
    }
    pub fn attr(mut self, k: &str, v: &str) -> Self {
        self.attrs.push((k.to_owned(), v.to_owned()));
        self
    }
    pub fn child(mut self, c: Element) -> Self {
        self.children.push(c);
        self
    }
    pub fn push(&mut self, c: Element) {
        self.children.push(c);
    }

    fn collect_ns(&self, out: &mut BTreeMap<String, String>) {
        if !out.contains_key(&self.name.ns) && !self.name.ns.is_empty() {
            let prefix = PREFIXES
                .iter()
                .find(|(ns, _)| *ns == self.name.ns)
                .map(|(_, p)| (*p).to_owned())
                .unwrap_or_else(|| format!("ns{}", out.len()));
            out.insert(self.name.ns.clone(), prefix);
        }
        for c in &self.children {
            c.collect_ns(out);
        }
    }

    /// Serialise as a complete document.
    pub fn to_document(&self) -> String {
        let mut ns = BTreeMap::new();
        ns.insert(DAV.to_owned(), String::new());
        self.collect_ns(&mut ns);
        let mut out = String::from("<?xml version='1.0' encoding='utf-8'?>\n");
        self.write(&mut out, &ns, true);
        out
    }

    fn write(&self, out: &mut String, ns: &BTreeMap<String, String>, root: bool) {
        let tag = qualified(&self.name, ns);
        out.push('<');
        out.push_str(&tag);
        if root {
            for (uri, prefix) in ns {
                if prefix.is_empty() {
                    let _ = write!(out, " xmlns=\"{}\"", escape(uri));
                } else {
                    let _ = write!(out, " xmlns:{prefix}=\"{}\"", escape(uri));
                }
            }
        }
        for (k, v) in &self.attrs {
            let _ = write!(out, " {k}=\"{}\"", escape(v));
        }
        if self.text.is_none() && self.children.is_empty() {
            out.push_str(" />");
            return;
        }
        out.push('>');
        if let Some(t) = &self.text {
            out.push_str(&escape(t));
        }
        for c in &self.children {
            c.write(out, ns, false);
        }
        let _ = write!(out, "</{tag}>");
    }
}

fn qualified(q: &QName, ns: &BTreeMap<String, String>) -> String {
    match ns.get(&q.ns).map(String::as_str) {
        Some("") | None => q.name.clone(),
        Some(p) => format!("{p}:{}", q.name),
    }
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    out
}

/// `<D:error><child/></D:error>` body.
pub fn webdav_error(ns: &str, name: &str) -> String {
    Element::new(DAV, "error")
        .child(Element::new(ns, name))
        .to_document()
}

/// `HTTP/1.1 <code> <reason>`.
pub fn status_line(code: u16) -> String {
    let reason = http::StatusCode::from_u16(code)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("Unknown");
    format!("HTTP/1.1 {code} {reason}")
}

// ------------------------------------------------------------------------------------------------
// Parsing helpers

/// Element children of a node.
pub fn children<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    node.children().filter(|c| c.is_element())
}

pub fn is(node: &roxmltree::Node, ns: &str, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some(ns)
}

pub fn find<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
    ns: &str,
    name: &str,
) -> Option<roxmltree::Node<'a, 'i>> {
    children(node).find(|c| is(c, ns, name))
}

/// All text inside a node.
pub fn text_of(node: roxmltree::Node) -> String {
    node.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect()
}

/// Parse a request body (None for an empty body). Errors map to 400.
pub fn parse_body(body: &str) -> Result<Option<roxmltree::Document<'_>>, String> {
    if body.trim().is_empty() {
        return Ok(None);
    }
    let opts = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: 1_000_000,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(body, opts)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_namespaces() {
        let doc = Element::new(DAV, "multistatus")
            .child(
                Element::new(DAV, "response")
                    .child(Element::new(CALDAV, "calendar-data").text("a<b&c")),
            )
            .child(Element::new("http://example.com/x", "custom"))
            .to_document();
        assert!(
            doc.starts_with("<?xml version='1.0' encoding='utf-8'?>\n<multistatus xmlns=\"DAV:\""),
            "{doc}"
        );
        assert!(
            doc.contains("<C:calendar-data>a&lt;b&amp;c</C:calendar-data>"),
            "{doc}"
        );
        assert!(doc.contains("xmlns:ns"), "{doc}");
        assert!(roxmltree::Document::parse(&doc).is_ok());
    }

    #[test]
    fn rejects_entity_bombs_and_xxe() {
        let bomb = "<?xml version=\"1.0\"?><!DOCTYPE l [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\"><!ENTITY c \"&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;\"><!ENTITY d \"&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;\"><!ENTITY e \"&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;\"><!ENTITY f \"&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;\"><!ENTITY g \"&f;&f;&f;&f;&f;&f;&f;&f;&f;&f;\">]><x>&g;&g;&g;&g;&g;&g;&g;&g;&g;&g;</x>";
        assert!(parse_body(bomb).is_err());
        let xxe = "<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]><x>&e;</x>";
        if let Ok(Some(doc)) = parse_body(xxe) {
            assert!(!text_of(doc.root_element()).contains("root:"))
        }
    }
}
