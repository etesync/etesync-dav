//! Differential snapshots: "respond like the legacy implementation did".
//!
//! Explicit assertions only cover what someone thought to check. Snapshots catch the rest of
//! Radicale's implicit behaviour (which properties come back as 404, response shapes, headers…).
//!
//! * Snapshots are *recorded from the legacy implementation* (`DAV_SNAPSHOT=update`, legacy
//!   target) and committed under `snapshots/`.
//! * Every target is compared against them. A difference fails the test unless the test
//!   declares it with [`Snap::differs_on`] / a reason, which documents it as an intended change.
//!
//! Responses are normalised before comparison so that the comparison is about semantics, not
//! incidental bytes:
//! * usernames, collection UIDs and other random IDs are replaced by stable placeholders,
//! * ETag / ctag / sync-token values are replaced by `<etag>` etc. (presence still matters),
//! * XML is canonicalised: namespace prefixes dropped, attributes sorted, multistatus responses
//!   sorted by href, properties sorted by name, whitespace trimmed,
//! * iCalendar/vCard payloads are unfolded and the property lines of each component sorted,
//!   with volatile properties (DTSTAMP, PRODID, REV…) masked.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::config::{Target, crate_dir};
use crate::dav::Resp;
use crate::env::target;

/// Values to replace with placeholders, longest first so overlapping values behave.
#[derive(Clone, Default, Debug)]
pub struct Redactions {
    pairs: Vec<(String, String)>,
}

impl Redactions {
    pub fn add(&mut self, value: impl Into<String>, placeholder: impl Into<String>) -> &mut Self {
        let value = value.into();
        if !value.is_empty() && !self.pairs.iter().any(|(v, _)| *v == value) {
            self.pairs.push((value, placeholder.into()));
            self.pairs.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
        }
        self
    }
    fn apply(&self, s: &str) -> String {
        let mut out = s.to_owned();
        for (v, p) in &self.pairs {
            out = out.replace(v.as_str(), p);
        }
        out
    }
}

/// Response headers that are part of the observable contract.
const HEADERS: &[&str] = &[
    "content-type",
    "dav",
    "allow",
    "location",
    "www-authenticate",
    "etag",
];

/// Volatile iCalendar/vCard properties masked in payloads.
const VOLATILE_PROPS: &[&str] = &["DTSTAMP", "PRODID", "REV", "LAST-MODIFIED", "CREATED"];

pub fn normalize(resp: &Resp, red: &Redactions) -> String {
    let mut out = String::new();
    writeln!(out, "{} {}", resp.method, red.apply(&resp.path)).unwrap();
    writeln!(out, "status: {}", resp.status).unwrap();
    for h in HEADERS {
        if let Some(v) = resp.header(h) {
            let v = match *h {
                "etag" => "<etag>".to_owned(),
                "content-type" => v.to_ascii_lowercase().replace(' ', ""),
                "allow" | "dav" => {
                    let mut parts: Vec<_> = v.split(',').map(|p| p.trim().to_owned()).collect();
                    parts.sort();
                    parts.join(", ")
                }
                _ => red.apply(v),
            };
            writeln!(out, "{h}: {v}").unwrap();
        }
    }
    writeln!(out, "---").unwrap();
    let body = resp.body.trim();
    if body.is_empty() || resp.method == "HEAD" {
        // nothing
    } else if body.starts_with('<') && roxmltree::Document::parse(body).is_ok() {
        let doc = roxmltree::Document::parse(body).unwrap();
        canonical_xml(doc.root_element(), 0, red, &mut out);
    } else if body.starts_with("BEGIN:") {
        out.push_str(&canonical_vobject(body, red));
    } else {
        // Free text (error pages etc.): only record that there is a body; wording isn't contract.
        out.push_str("<non-XML body>\n");
    }
    out
}

fn qname(node: &roxmltree::Node) -> String {
    match node.tag_name().namespace() {
        Some(ns) => format!("{{{ns}}}{}", node.tag_name().name()),
        None => node.tag_name().name().to_owned(),
    }
}

fn sort_key(node: &roxmltree::Node) -> String {
    // Sort multistatus responses by href, everything else by name (then content).
    let name = qname(node);
    if name == "{DAV:}response" {
        let href = node
            .children()
            .find(|c| c.is_element() && qname(c) == "{DAV:}href")
            .and_then(|h| h.text())
            .unwrap_or("");
        return format!("response {}", crate::dav::normalize_href(href));
    }
    if name == "{DAV:}propstat" {
        let status = node
            .children()
            .find(|c| c.is_element() && qname(c) == "{DAV:}status")
            .and_then(|h| h.text())
            .unwrap_or("");
        return format!("propstat {status}");
    }
    name
}

fn canonical_xml(node: roxmltree::Node, depth: usize, red: &Redactions, out: &mut String) {
    let indent = "  ".repeat(depth);
    let name = qname(&node);
    let mut attrs: Vec<_> = node
        .attributes()
        .map(|a| format!("{}={:?}", a.name(), red.apply(a.value())))
        .collect();
    attrs.sort();
    let attrs = if attrs.is_empty() {
        String::new()
    } else {
        format!(" [{}]", attrs.join(" "))
    };

    let mut children: Vec<_> = node.children().filter(|c| c.is_element()).collect();
    let text: String = node
        .children()
        .filter(|c| c.is_text())
        .filter_map(|c| c.text())
        .collect();
    let text = text.trim();

    if children.is_empty() {
        let value = match name.as_str() {
            "{DAV:}getetag" | "{http://calendarserver.org/ns/}getctag" if !text.is_empty() => {
                "<etag>".to_owned()
            }
            "{DAV:}sync-token" if !text.is_empty() => "<sync-token>".to_owned(),
            "{DAV:}getlastmodified" if !text.is_empty() => "<date>".to_owned(),
            "{DAV:}href" => {
                let decoded = crate::dav::percent_decode(text);
                red.apply(&decoded)
            }
            "{urn:ietf:params:xml:ns:caldav}calendar-data"
            | "{urn:ietf:params:xml:ns:carddav}address-data"
                if !text.is_empty() =>
            {
                format!(
                    "\n{}",
                    indent_block(&canonical_vobject(text, red), depth + 1)
                )
            }
            _ => red.apply(text),
        };
        if value.is_empty() {
            writeln!(out, "{indent}{name}{attrs}").unwrap();
        } else {
            writeln!(out, "{indent}{name}{attrs}: {value}").unwrap();
        }
        return;
    }
    writeln!(out, "{indent}{name}{attrs}").unwrap();
    if !text.is_empty() {
        writeln!(out, "{indent}  #text: {}", red.apply(text)).unwrap();
    }
    // Render children, then sort rendered blocks by key so ordering never matters.
    children.sort_by_key(sort_key);
    let mut blocks: Vec<(String, String)> = children
        .into_iter()
        .map(|c| {
            let mut s = String::new();
            canonical_xml(c, depth + 1, red, &mut s);
            (red.apply(&sort_key(&c)), s)
        })
        .collect();
    blocks.sort();
    for (_, b) in blocks {
        out.push_str(&b);
    }
}

fn indent_block(s: &str, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    s.lines()
        .map(|l| format!("{indent}{l}\n"))
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Canonical form of iCalendar/vCard text: per component, sorted unfolded property lines.
pub fn canonical_vobject(text: &str, red: &Redactions) -> String {
    let unfolded = crate::fixtures::unfold(&text.replace("\r\n", "\n"));
    // Stack of (component name, lines, rendered children)
    let mut stack: Vec<(String, Vec<String>, Vec<String>)> = vec![("ROOT".into(), vec![], vec![])];
    for line in unfolded.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let upper_name = line
            .split([':', ';'])
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if upper_name == "BEGIN" {
            let comp = line
                .split_once(':')
                .map(|x| x.1)
                .unwrap_or("")
                .to_ascii_uppercase();
            stack.push((comp, vec![], vec![]));
        } else if upper_name == "END" {
            if stack.len() > 1 {
                let (name, mut lines, mut kids) = stack.pop().unwrap();
                lines.sort();
                kids.sort();
                let mut s = format!("BEGIN:{name}\n");
                for l in lines {
                    s.push_str(&format!("  {l}\n"));
                }
                for k in kids {
                    for kl in k.lines() {
                        s.push_str(&format!("  {kl}\n"));
                    }
                }
                s.push_str(&format!("END:{name}\n"));
                stack.last_mut().unwrap().2.push(s);
            }
        } else {
            let masked = if VOLATILE_PROPS.contains(&upper_name.as_str()) {
                format!("{upper_name}:<volatile>")
            } else {
                // Property names and parameter names are case-insensitive; parameter values
                // may be quoted and contain ':' / ';'.
                match split_content_line(line) {
                    Some((pname, params, value)) => {
                        let mut params: Vec<String> = params
                            .into_iter()
                            .map(|p| match p.split_once('=') {
                                Some((k, v)) => format!("{}={}", k.to_ascii_uppercase(), v),
                                None => p.to_ascii_uppercase(),
                            })
                            .collect();
                        params.sort();
                        let head = std::iter::once(pname.to_ascii_uppercase())
                            .chain(params)
                            .collect::<Vec<_>>()
                            .join(";");
                        format!("{head}:{value}")
                    }
                    None => line.to_owned(),
                }
            };
            stack.last_mut().unwrap().1.push(red.apply(&masked));
        }
    }
    let (_, lines, mut kids) = stack.swap_remove(0);
    kids.sort();
    let mut s = String::new();
    for l in lines {
        s.push_str(&format!("{l}\n"));
    }
    for k in kids {
        s.push_str(&k);
    }
    s
}

/// Split an unfolded content line into (name, params, value), honouring quoted parameter values.
fn split_content_line(line: &str) -> Option<(String, Vec<String>, String)> {
    let mut in_quotes = false;
    let mut parts: Vec<String> = vec![String::new()];
    for (i, c) in line.char_indices() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                parts.last_mut().unwrap().push(c);
            }
            ';' if !in_quotes => parts.push(String::new()),
            ':' if !in_quotes => {
                let name = parts.remove(0);
                return Some((name, parts, line[i + 1..].to_owned()));
            }
            c => parts.last_mut().unwrap().push(c),
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Compare against the recorded snapshot (default).
    Check,
    /// Record snapshots (legacy target only).
    Update,
}

fn mode() -> Mode {
    match std::env::var("DAV_SNAPSHOT").as_deref() {
        Ok("update") => Mode::Update,
        _ => Mode::Check,
    }
}

fn snapshot_path(name: &str) -> std::path::PathBuf {
    crate_dir().join("snapshots").join(format!("{name}.snap"))
}

/// A set of responses recorded under one name (one test), compared as a whole at the end so a
/// failure shows the full transcript diff.
pub struct Snap {
    name: String,
    red: Redactions,
    entries: Vec<String>,
    differs: BTreeMap<&'static str, &'static str>,
}

impl Snap {
    pub fn new(name: &str, red: Redactions) -> Self {
        Snap {
            name: name.to_owned(),
            red,
            entries: vec![],
            differs: BTreeMap::new(),
        }
    }

    /// Declare that on `target` the transcript intentionally differs from legacy, and why.
    pub fn differs_on(mut self, target: Target, reason: &'static str) -> Self {
        self.differs.insert(target.name(), reason);
        self
    }

    pub fn redactions(&mut self) -> &mut Redactions {
        &mut self.red
    }

    /// Record a response.
    pub fn record(&mut self, resp: &Resp) {
        self.entries.push(normalize(resp, &self.red));
    }

    /// Record a free-form labelled value (e.g. content fetched from the etebase server).
    pub fn record_text(&mut self, label: &str, text: &str) {
        let body = if text.trim_start().starts_with("BEGIN:") {
            canonical_vobject(text, &self.red)
        } else {
            self.red.apply(text)
        };
        self.entries.push(format!("[{label}]\n{body}"));
    }

    /// Compare (or record) the transcript.
    #[track_caller]
    pub fn check(self) {
        let transcript = self.entries.join("\n");
        let path = snapshot_path(&self.name);
        let t = target();
        match (mode(), t) {
            (Mode::Update, Target::Legacy) => {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, &transcript).unwrap();
            }
            (Mode::Update, _) => panic!("DAV_SNAPSHOT=update is only valid with DAV_TARGET=legacy"),
            (Mode::Check, _) => {
                let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
                    panic!(
                        "missing snapshot {}; record it with DAV_TARGET=legacy DAV_SNAPSHOT=update",
                        path.display()
                    )
                });
                if expected == transcript {
                    if let Some(reason) = self.differs.get(t.name()) {
                        panic!(
                            "snapshot {} declared to differ on {} ({reason}) but it matches legacy; \
                             remove the differs_on marker",
                            self.name,
                            t.name()
                        );
                    }
                    return;
                }
                if let Some(reason) = self.differs.get(t.name()) {
                    eprintln!(
                        "[dav-tests] snapshot {} differs on {} as declared: {reason}",
                        self.name,
                        t.name()
                    );
                    return;
                }
                let diff = similar::TextDiff::from_lines(&expected, &transcript);
                panic!(
                    "snapshot {} differs from legacy (- legacy, + {}):\n{}",
                    self.name,
                    t.name(),
                    diff.unified_diff().context_radius(4)
                );
            }
        }
    }
}
