//! A small, explicit DAV client: raw requests in, parsed responses out.
//!
//! Tests deliberately build request bodies by hand (like Radicale's own test suite does) so they
//! exercise exactly the bytes real clients send, and assert on parsed multistatus responses.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

pub const NS_DAV: &str = "DAV:";
pub const NS_CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
pub const NS_CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
pub const NS_CS: &str = "http://calendarserver.org/ns/";
pub const NS_ICAL: &str = "http://apple.com/ns/ical/";

/// HTTP client bound to one DAV server and (optionally) one set of credentials.
#[derive(Clone)]
pub struct Dav {
    pub base: String,
    client: reqwest::Client,
    auth: Option<(String, String)>,
    /// Keeps the server this client talks to alive (e.g. a per-test instance).
    keep_alive: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

impl Dav {
    pub fn new(base: &str, auth: Option<(&str, &str)>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()
            .expect("building HTTP client");
        Dav {
            base: base.trim_end_matches('/').to_owned(),
            client,
            auth: auth.map(|(u, p)| (u.to_owned(), p.to_owned())),
            keep_alive: None,
        }
    }

    /// Keep `owner` alive for as long as this client (or a clone) exists.
    pub fn keeping_alive(mut self, owner: std::sync::Arc<dyn std::any::Any + Send + Sync>) -> Self {
        self.keep_alive = Some(owner);
        self
    }

    /// Same server, different (or no) credentials.
    pub fn with_auth(&self, auth: Option<(&str, &str)>) -> Self {
        Dav {
            auth: auth.map(|(u, p)| (u.to_owned(), p.to_owned())),
            ..self.clone()
        }
    }

    pub fn request(&self, method: &str, path: &str) -> Req {
        Req {
            dav: self.clone(),
            method: Method::from_bytes(method.as_bytes()).expect("valid method"),
            path: path.to_owned(),
            headers: HeaderMap::new(),
            body: None,
        }
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.request("GET", path).send().await
    }
    pub async fn head(&self, path: &str) -> Resp {
        self.request("HEAD", path).send().await
    }
    pub async fn delete(&self, path: &str) -> Resp {
        self.request("DELETE", path).send().await
    }
    pub async fn options(&self, path: &str) -> Resp {
        self.request("OPTIONS", path).send().await
    }
    pub async fn put(&self, path: &str, body: &str) -> Resp {
        let ct = content_type_for(path);
        self.request("PUT", path)
            .header("Content-Type", ct)
            .body(body)
            .send()
            .await
    }
    pub async fn propfind(&self, path: &str, depth: &str, body: &str) -> Resp {
        let mut req = self.request("PROPFIND", path).header("Depth", depth);
        if !body.is_empty() {
            req = req
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body);
        }
        req.send().await
    }
    /// PROPFIND for the given `(namespace, name)` properties.
    pub async fn propfind_props(&self, path: &str, depth: &str, props: &[(&str, &str)]) -> Resp {
        self.propfind(path, depth, &propfind_body(props)).await
    }
    pub async fn proppatch(&self, path: &str, body: &str) -> Resp {
        self.request("PROPPATCH", path)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .await
    }
    pub async fn report(&self, path: &str, depth: &str, body: &str) -> Resp {
        self.request("REPORT", path)
            .header("Depth", depth)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .await
    }
    pub async fn mkcalendar(&self, path: &str, body: &str) -> Resp {
        let mut req = self.request("MKCALENDAR", path);
        if !body.is_empty() {
            req = req
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body);
        }
        req.send().await
    }
    pub async fn mkcol(&self, path: &str, body: &str) -> Resp {
        let mut req = self.request("MKCOL", path);
        if !body.is_empty() {
            req = req
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body);
        }
        req.send().await
    }
}

/// The content type a client would send for a resource with this name.
pub fn content_type_for(path: &str) -> &'static str {
    if path.ends_with(".vcf") {
        "text/vcard; charset=utf-8"
    } else {
        "text/calendar; charset=utf-8"
    }
}

/// Build a `<propfind><prop>…</prop></propfind>` body.
pub fn propfind_body(props: &[(&str, &str)]) -> String {
    let mut prefixes = BTreeMap::new();
    let mut inner = String::new();
    for (ns, name) in props {
        let n = prefixes.len();
        let prefix = prefixes
            .entry(*ns)
            .or_insert_with(|| format!("n{n}"))
            .clone();
        inner.push_str(&format!("<{prefix}:{name}/>"));
    }
    let decls: String = prefixes
        .iter()
        .map(|(ns, p)| format!(r#" xmlns:{p}="{ns}""#))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"{decls}><D:prop>{inner}</D:prop></D:propfind>"#
    )
}

pub struct Req {
    dav: Dav,
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Option<String>,
}

impl Req {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(
            HeaderName::from_bytes(name.as_bytes()).expect("valid header name"),
            HeaderValue::from_str(value).expect("valid header value"),
        );
        self
    }
    pub fn body(mut self, body: &str) -> Self {
        self.body = Some(body.to_owned());
        self
    }
    pub async fn send(self) -> Resp {
        self.try_send().await.expect("sending DAV request")
    }
    pub async fn try_send(self) -> Result<Resp> {
        let url = format!("{}{}", self.dav.base, self.path);
        let mut rb = self
            .dav
            .client
            .request(self.method.clone(), &url)
            .headers(self.headers);
        if let Some((u, p)) = &self.dav.auth {
            rb = rb.basic_auth(u, Some(p));
        }
        if let Some(body) = self.body.clone() {
            rb = rb.body(body);
        }
        let resp = rb
            .send()
            .await
            .with_context(|| format!("{} {url}", self.method))?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let body = resp.text().await?;
        Ok(Resp {
            method: self.method.to_string(),
            path: self.path,
            status,
            headers,
            body,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Resp {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
    pub fn etag(&self) -> Option<&str> {
        self.header("etag")
    }
    /// Assert the status, with the full response in the failure message.
    #[track_caller]
    pub fn expect_status(&self, status: u16) -> &Self {
        assert_eq!(
            self.status, status,
            "{} {} returned {} (expected {status}); body:\n{}",
            self.method, self.path, self.status, self.body
        );
        self
    }
    /// Assert a 2xx status.
    #[track_caller]
    pub fn expect_success(&self) -> &Self {
        assert!(
            (200..300).contains(&self.status),
            "{} {} returned {}; body:\n{}",
            self.method,
            self.path,
            self.status,
            self.body
        );
        self
    }
    /// Parse the body as a 207 multistatus (asserting the status).
    #[track_caller]
    pub fn multistatus(&self) -> Multistatus {
        self.expect_status(207);
        Multistatus::parse(&self.body)
            .unwrap_or_else(|e| panic!("invalid multistatus ({e}):\n{}", self.body))
    }
}

/// A property inside a propstat.
#[derive(Clone, Debug)]
pub struct Prop {
    pub ns: String,
    pub name: String,
    /// Concatenated text content of the element and its descendants (trimmed).
    pub text: String,
    /// Direct child elements as `(namespace, local name)`.
    pub children: Vec<(String, String)>,
    /// For each direct child: its attributes (e.g. `<C:comp name="VEVENT"/>`).
    pub child_attrs: Vec<BTreeMap<String, String>>,
    /// Text of every `DAV:href` descendant.
    pub hrefs: Vec<String>,
    /// `(namespace, local name)` of every descendant element (any depth).
    pub descendants: Vec<(String, String)>,
}

impl Prop {
    pub fn has_descendant(&self, ns: &str, name: &str) -> bool {
        self.descendants.iter().any(|(n, l)| n == ns && l == name)
    }
    pub fn has_child(&self, ns: &str, name: &str) -> bool {
        self.children.iter().any(|(n, l)| n == ns && l == name)
    }
    /// Values of attribute `attr` over direct children (e.g. comp names).
    pub fn child_attr_values(&self, attr: &str) -> Vec<String> {
        self.child_attrs
            .iter()
            .filter_map(|a| a.get(attr).cloned())
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct PropStat {
    pub status: u16,
    pub props: Vec<Prop>,
}

#[derive(Clone, Debug)]
pub struct MsResponse {
    pub href: String,
    /// `<D:status>` directly in the response (for whole-resource results such as 404 in multiget
    /// or deletions in sync-collection).
    pub status: Option<u16>,
    pub propstats: Vec<PropStat>,
}

impl MsResponse {
    /// The property and the status it was reported with.
    pub fn prop_with_status(&self, ns: &str, name: &str) -> Option<(&Prop, u16)> {
        self.propstats.iter().find_map(|ps| {
            ps.props
                .iter()
                .find(|p| p.ns == ns && p.name == name)
                .map(|p| (p, ps.status))
        })
    }
    /// The property, only if reported with 200.
    pub fn prop(&self, ns: &str, name: &str) -> Option<&Prop> {
        self.prop_with_status(ns, name)
            .filter(|(_, s)| *s == 200)
            .map(|(p, _)| p)
    }
    /// The property, asserting it was reported with 200.
    #[track_caller]
    pub fn expect_prop(&self, ns: &str, name: &str) -> &Prop {
        self.prop(ns, name).unwrap_or_else(|| {
            panic!(
                "{{{ns}}}{name} not found (200) in response for {}: {self:#?}",
                self.href
            )
        })
    }
    /// Status the property was reported with (None if absent from the response).
    pub fn prop_status(&self, ns: &str, name: &str) -> Option<u16> {
        self.prop_with_status(ns, name).map(|(_, s)| s)
    }
    pub fn is_collection(&self) -> bool {
        self.prop(NS_DAV, "resourcetype")
            .is_some_and(|p| p.has_child(NS_DAV, "collection"))
    }
    pub fn resourcetype_has(&self, ns: &str, name: &str) -> bool {
        self.prop(NS_DAV, "resourcetype")
            .is_some_and(|p| p.has_child(ns, name))
    }
}

#[derive(Clone, Debug)]
pub struct Multistatus {
    pub responses: Vec<MsResponse>,
    /// `<D:sync-token>` at the multistatus level (sync-collection REPORT).
    pub sync_token: Option<String>,
}

fn status_code(text: &str) -> Option<u16> {
    // "HTTP/1.1 200 OK"
    text.split_whitespace().nth(1)?.parse().ok()
}

fn text_of(node: roxmltree::Node) -> String {
    node.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is(node: &roxmltree::Node, ns: &str, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some(ns)
}

impl Multistatus {
    pub fn parse(body: &str) -> Result<Self> {
        let doc = roxmltree::Document::parse(body)?;
        let root = doc.root_element();
        anyhow::ensure!(
            is(&root, NS_DAV, "multistatus"),
            "root is not DAV:multistatus"
        );
        let mut responses = Vec::new();
        for resp in root.children().filter(|n| is(n, NS_DAV, "response")) {
            let href = resp
                .children()
                .find(|n| is(n, NS_DAV, "href"))
                .map(text_of)
                .context("response without href")?;
            let status = resp
                .children()
                .find(|n| is(n, NS_DAV, "status"))
                .and_then(|n| status_code(&text_of(n)));
            let mut propstats = Vec::new();
            for ps in resp.children().filter(|n| is(n, NS_DAV, "propstat")) {
                let status = ps
                    .children()
                    .find(|n| is(n, NS_DAV, "status"))
                    .and_then(|n| status_code(&text_of(n)))
                    .context("propstat without status")?;
                let mut props = Vec::new();
                for prop_el in ps.children().filter(|n| is(n, NS_DAV, "prop")) {
                    for p in prop_el.children().filter(|n| n.is_element()) {
                        let children: Vec<_> = p.children().filter(|c| c.is_element()).collect();
                        props.push(Prop {
                            ns: p.tag_name().namespace().unwrap_or("").to_owned(),
                            name: p.tag_name().name().to_owned(),
                            text: text_of(p),
                            children: children
                                .iter()
                                .map(|c| {
                                    (
                                        c.tag_name().namespace().unwrap_or("").to_owned(),
                                        c.tag_name().name().to_owned(),
                                    )
                                })
                                .collect(),
                            child_attrs: children
                                .iter()
                                .map(|c| {
                                    c.attributes()
                                        .map(|a| (a.name().to_owned(), a.value().to_owned()))
                                        .collect()
                                })
                                .collect(),
                            hrefs: p
                                .descendants()
                                .filter(|d| is(d, NS_DAV, "href"))
                                .map(text_of)
                                .collect(),
                            descendants: p
                                .descendants()
                                .skip(1)
                                .filter(|d| d.is_element())
                                .map(|d| {
                                    (
                                        d.tag_name().namespace().unwrap_or("").to_owned(),
                                        d.tag_name().name().to_owned(),
                                    )
                                })
                                .collect(),
                        });
                    }
                }
                propstats.push(PropStat { status, props });
            }
            responses.push(MsResponse {
                href,
                status,
                propstats,
            });
        }
        let sync_token = root
            .children()
            .find(|n| is(n, NS_DAV, "sync-token"))
            .map(text_of);
        Ok(Multistatus {
            responses,
            sync_token,
        })
    }

    /// The response for `href` (compared after percent-decoding, ignoring a trailing slash).
    pub fn response(&self, href: &str) -> Option<&MsResponse> {
        let want = normalize_href(href);
        self.responses
            .iter()
            .find(|r| normalize_href(&r.href) == want)
    }

    #[track_caller]
    pub fn expect_response(&self, href: &str) -> &MsResponse {
        self.response(href).unwrap_or_else(|| {
            panic!(
                "no response for {href}; got: {:?}",
                self.responses.iter().map(|r| &r.href).collect::<Vec<_>>()
            )
        })
    }

    pub fn hrefs(&self) -> Vec<String> {
        self.responses
            .iter()
            .map(|r| normalize_href(&r.href))
            .collect()
    }
}

/// Normalise an href for comparison: strip scheme+host if present, percent-decode, drop trailing
/// slash.
pub fn normalize_href(href: &str) -> String {
    let path = match href.find("://") {
        Some(i) => href[i + 3..]
            .find('/')
            .map(|j| &href[i + 3 + j..])
            .unwrap_or("/"),
        None => href,
    };
    let decoded = percent_decode(path);
    if decoded.len() > 1 {
        decoded.trim_end_matches('/').to_owned()
    } else {
        decoded
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
