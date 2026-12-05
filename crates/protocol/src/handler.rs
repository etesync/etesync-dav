//! The DAV request handler: a port of Radicale's request handling (`radicale/app/*.py`, the
//! behaviour clients were tuned against) onto the [`Store`] interface, fixing the places where
//! legacy etesync-dav crashed or misbehaved (see the DAV test suite's legacy_bug markers).

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use etesync_dav_vobject::filter::{
    AddressbookFilter, CalendarFilter, CompFilter, MatchType, ParamFilter, PropFilter, TextMatch,
    TimeRange,
};
use etesync_dav_vobject::ical::{self, CalendarObject};
use etesync_dav_vobject::{contentline, expand, vcard};
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};

use crate::paths::{self, Target};
use crate::store::{
    CollectionInfo, CollectionKind, CollectionPatch, Item, NewCollection, Precondition, Store,
    StoreError,
};
use crate::xml::{self, CALDAV, CARDDAV, CS, DAV, Element, ICAL, QName};

pub type Body = axum::body::Body;

pub const DAV_HEADER: &str = "1, 2, 3, calendar-access, addressbook, extended-mkcol";
const ALLOW: &str =
    "DELETE, GET, HEAD, MKCALENDAR, MKCOL, MOVE, OPTIONS, POST, PROPFIND, PROPPATCH, PUT, REPORT";
const MAX_FREEBUSY_OCCURRENCES: usize = 10_000;

/// Handler configuration.
#[derive(Clone, Debug)]
pub struct DavConfig {
    pub auth_realm: String,
    /// Base of the random delay after a failed login (Radicale's `auth.delay`).
    pub auth_delay: Duration,
    pub max_body: usize,
}

impl Default for DavConfig {
    fn default() -> Self {
        DavConfig {
            auth_realm: "EteSync DAV".into(),
            auth_delay: Duration::from_secs(1),
            max_body: 100 * 1024 * 1024,
        }
    }
}

/// The DAV application.
pub struct Dav<S: Store> {
    pub store: Arc<S>,
    pub config: DavConfig,
}

// ------------------------------------------------------------------------------------------------
// Responses

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Resp {
    fn new(status: u16) -> Self {
        Resp {
            status: StatusCode::from_u16(status).unwrap(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        }
    }
    fn text(status: u16, text: &str) -> Self {
        Resp::new(status)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(text.as_bytes().to_vec())
    }
    fn xml(status: u16, doc: String) -> Self {
        Resp::new(status)
            .header("Content-Type", "text/xml; charset=utf-8")
            .body(doc.into_bytes())
    }
    fn header(mut self, k: &'static str, v: &str) -> Self {
        if let Ok(v) = HeaderValue::from_str(v) {
            self.headers.insert(k, v);
        }
        self
    }
    fn body(mut self, b: Vec<u8>) -> Self {
        self.body = b.into();
        self
    }
    fn is_not_allowed(&self) -> bool {
        self.status == StatusCode::FORBIDDEN && self.body.as_ref() == NOT_ALLOWED_TEXT.as_bytes()
    }
}

const NOT_ALLOWED_TEXT: &str = "Access to the requested resource forbidden.";

fn not_allowed() -> Resp {
    Resp::text(403, NOT_ALLOWED_TEXT)
}
fn forbidden() -> Resp {
    Resp::text(403, "Action on the requested resource refused.")
}
fn bad_request() -> Resp {
    Resp::text(400, "Bad Request")
}
fn not_found() -> Resp {
    Resp::text(404, "The requested resource could not be found.")
}
fn conflict() -> Resp {
    Resp::text(409, "Conflict in the request.")
}
fn method_not_allowed() -> Resp {
    Resp::text(405, "The method is not allowed on the requested resource.")
}
fn precondition_failed() -> Resp {
    Resp::text(412, "Precondition failed.")
}
fn internal_error() -> Resp {
    Resp::text(
        500,
        "A server error occurred.  Please contact the administrator.",
    )
}
fn redirect(location: &str, status: u16) -> Resp {
    Resp::text(status, &format!("Redirected to {location}")).header("Location", location)
}
fn dav_error(status: u16, ns: &str, name: &str) -> Resp {
    Resp::xml(status, xml::webdav_error(ns, name))
}

fn store_error(e: StoreError) -> Resp {
    match e {
        StoreError::NotFound => not_found(),
        StoreError::PreconditionFailed => precondition_failed(),
        StoreError::Forbidden => forbidden(),
        StoreError::Conflict => conflict(),
        StoreError::InvalidSyncToken => dav_error(403, DAV, "valid-sync-token"),
        StoreError::BadRequest(m) => {
            tracing::warn!("bad request: {m}");
            bad_request()
        }
        StoreError::Unavailable {
            message,
            retry_after,
        } => {
            tracing::info!("503: {message}");
            Resp::text(503, &message).header("Retry-After", &retry_after.to_string())
        }
        StoreError::Internal(e) => {
            tracing::error!("storage error: {e}");
            internal_error()
        }
    }
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return store_error(e),
        }
    };
}

// ------------------------------------------------------------------------------------------------
// Resources

#[derive(Clone, Debug)]
enum Res {
    Root,
    Principal(String),
    Collection(CollectionInfo),
    Item(CollectionInfo, Item),
}

struct Ctx<'a> {
    base: String,
    path: String,
    user: String,
    headers: &'a HeaderMap,
    body: Bytes,
}

impl Ctx<'_> {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
    fn depth(&self) -> &str {
        self.header("Depth").unwrap_or("0")
    }
    /// Decode the request body as text (charset from Content-Type, then UTF-8, then Latin-1).
    fn body_text(&self) -> String {
        let charset = self
            .header("Content-Type")
            .and_then(|ct| ct.split("charset=").nth(1))
            .map(|c| {
                c.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .to_ascii_lowercase()
            });
        match charset.as_deref() {
            Some("iso-8859-1") | Some("latin-1") | Some("latin1") => {
                self.body.iter().map(|&b| b as char).collect()
            }
            _ => match std::str::from_utf8(&self.body) {
                Ok(s) => s.to_owned(),
                Err(_) => self.body.iter().map(|&b| b as char).collect(),
            },
        }
    }
}

fn intersect(a: &str, b: &str) -> bool {
    b.chars().any(|c| a.contains(c))
}

fn parent_path(path: &str) -> String {
    let stripped = paths::strip_path(path);
    match stripped.rsplit_once('/') {
        Some((parent, _)) => format!("/{parent}/"),
        None => "/".to_owned(),
    }
}

/// Collection path ("/user/col/") for a collection.
fn col_path(user: &str, col: &str) -> String {
    format!("/{user}/{col}/")
}

impl<S: Store> Dav<S> {
    pub fn new(store: Arc<S>, config: DavConfig) -> Self {
        Dav { store, config }
    }

    /// etesync-dav's rights: users only see their own home; read-only shared collections are
    /// read-only.
    async fn authorization(&self, user: &str, path: &str) -> String {
        if user.is_empty() {
            return String::new();
        }
        match paths::parse_target(path) {
            Target::Root => "R".into(),
            Target::Principal { user: u } => {
                if u == user {
                    "RW".into()
                } else {
                    String::new()
                }
            }
            Target::Collection { user: u, col } => {
                if u != user {
                    return String::new();
                }
                match self.store.collection(user, &col).await {
                    Ok(Some(c)) if c.read_only => "r".into(),
                    _ => "rw".into(),
                }
            }
            Target::Item { .. } => String::new(),
        }
    }

    /// Radicale's `Access` helper.
    async fn access(&self, user: &str, path: &str) -> Access {
        let parent = parent_path(path);
        let permissions = self.authorization(user, path).await;
        let parent_permissions = if parent == path {
            permissions.clone()
        } else {
            self.authorization(user, &parent).await
        };
        Access {
            path: path.to_owned(),
            parent_path: parent,
            permissions,
            parent_permissions,
        }
    }

    /// Find the resource at `path` and (depth 1) its children.
    async fn discover(&self, user: &str, path: &str, depth: &str) -> Result<Vec<Res>, StoreError> {
        let mut out = Vec::new();
        match paths::parse_target(path) {
            Target::Root => {
                out.push(Res::Root);
                if depth != "0" && !user.is_empty() {
                    out.push(Res::Principal(user.to_owned()));
                }
            }
            Target::Principal { user: u } => {
                out.push(Res::Principal(u.clone()));
                if depth != "0" && u == user {
                    let mut cols = self.store.collections(user).await?;
                    cols.sort_by(|a, b| a.id.cmp(&b.id));
                    out.extend(cols.into_iter().map(Res::Collection));
                }
            }
            Target::Collection { user: u, col } => {
                if u != user {
                    return Ok(out);
                }
                let Some(c) = self.store.collection(user, &col).await? else {
                    return Ok(out);
                };
                out.push(Res::Collection(c.clone()));
                if depth != "0" {
                    let mut items = self.store.items(user, &col).await?;
                    items.sort_by(|a, b| a.href.cmp(&b.href));
                    out.extend(items.into_iter().map(|i| Res::Item(c.clone(), i)));
                }
            }
            Target::Item { user: u, col, href } => {
                if u != user {
                    return Ok(out);
                }
                let Some(c) = self.store.collection(user, &col).await? else {
                    return Ok(out);
                };
                let mut got = self
                    .store
                    .get_items(user, &col, std::slice::from_ref(&href))
                    .await?;
                if let Some((_, Some(item))) = got.pop() {
                    out.push(Res::Item(c, item));
                }
            }
        }
        Ok(out)
    }

    // --------------------------------------------------------------------------------------------

    /// Handle one request.
    pub async fn handle(
        &self,
        method: &Method,
        raw_path: &str,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Response<Body> {
        let resp = self.handle_inner(method, raw_path, headers, body).await;
        let is_head = method == Method::HEAD;
        let mut builder = Response::builder().status(resp.status);
        let len = resp.body.len();
        for (k, v) in &resp.headers {
            builder = builder.header(k, v);
        }
        if !resp.headers.contains_key(header::CONTENT_LENGTH)
            && (len > 0 || resp.status != StatusCode::NO_CONTENT)
        {
            builder = builder.header(header::CONTENT_LENGTH, len);
        }
        let body = if is_head {
            Body::empty()
        } else {
            Body::from(resp.body)
        };
        builder
            .body(body)
            .unwrap_or_else(|_| Response::new(Body::empty()))
    }

    async fn handle_inner(
        &self,
        method: &Method,
        raw_path: &str,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Resp {
        let decoded = paths::percent_decode(raw_path.split('?').next().unwrap_or(raw_path));
        let path = paths::sanitize_path(&decoded);
        // Reverse proxies can mount us under a prefix (X-Script-Name, as Radicale).
        let mut base = headers
            .get("X-Script-Name")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !base.is_empty() && !base.starts_with('/') {
            return bad_request();
        }
        while base.ends_with('/') {
            base.pop();
        }

        let known = matches!(
            method.as_str(),
            "DELETE"
                | "GET"
                | "HEAD"
                | "MKCALENDAR"
                | "MKCOL"
                | "MOVE"
                | "OPTIONS"
                | "POST"
                | "PROPFIND"
                | "PROPPATCH"
                | "PUT"
                | "REPORT"
        );
        if !known {
            return method_not_allowed();
        }
        // Redirect all ".../.well-known/{caldav,carddav}" to "/" with 301 (TbSync needs a 301).
        let trimmed = path.trim_end_matches('/');
        if trimmed.ends_with("/.well-known/caldav") || trimmed.ends_with("/.well-known/carddav") {
            return redirect(&format!("{base}/"), 301);
        }
        if path.ends_with("/.well-known") || path.contains("/.well-known/") {
            return not_found();
        }

        // Authentication (HTTP Basic). Malformed credentials are simply not credentials.
        let (login, password) = parse_basic(headers);
        let mut user = String::new();
        if !login.is_empty() {
            match self.store.authenticate(&login, &password).await {
                Some(u) if paths::is_safe_component(&u) => user = u,
                _ => {
                    tracing::warn!("failed login attempt for {login:?}");
                    // Random delay against timing oracles and brute force (as Radicale).
                    let base_delay = self.config.auth_delay.as_secs_f64();
                    if base_delay > 0.0 {
                        let jitter = 0.5 + rand_fraction();
                        tokio::time::sleep(Duration::from_secs_f64(base_delay * jitter)).await;
                    }
                }
            }
        }
        if body.len() > self.config.max_body {
            return Resp::text(413, "Request body too large.");
        }

        let resp = if login.is_empty() || !user.is_empty() {
            if !user.is_empty() {
                self.store.begin_request(&user).await;
            }
            let ctx = Ctx {
                base: base.clone(),
                path: path.clone(),
                user: user.clone(),
                headers,
                body,
            };
            match method.as_str() {
                "OPTIONS" => self.options(),
                "GET" | "HEAD" => self.get(&ctx).await,
                "PROPFIND" => self.propfind(&ctx).await,
                "PROPPATCH" => self.proppatch(&ctx).await,
                "REPORT" => self.report(&ctx).await,
                "PUT" => self.put(&ctx).await,
                "DELETE" => self.delete(&ctx).await,
                "MKCOL" => self.mkcol(&ctx, false).await,
                "MKCALENDAR" => self.mkcol(&ctx, true).await,
                "MOVE" => self.move_(&ctx).await,
                _ => method_not_allowed(),
            }
        } else {
            not_allowed()
        };
        if resp.is_not_allowed() && user.is_empty() {
            return Resp {
                status: StatusCode::UNAUTHORIZED,
                ..resp
            }
            .header(
                "WWW-Authenticate",
                &format!("Basic realm=\"{}\"", self.config.auth_realm),
            );
        }
        resp
    }

    fn options(&self) -> Resp {
        Resp::new(200)
            .header("Allow", ALLOW)
            .header("DAV", DAV_HEADER)
    }

    // --------------------------------------------------------------------------------------------
    // GET / HEAD

    async fn get(&self, ctx: &Ctx<'_>) -> Resp {
        if paths::strip_path(&ctx.path).is_empty() {
            return redirect(&format!("{}/.web", ctx.base), 302);
        }
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("r", None) {
            return not_allowed();
        }
        let found = tri!(self.discover(&ctx.user, &ctx.path, "0").await);
        let Some(res) = found.into_iter().next() else {
            return not_found();
        };
        if !access.check("r", Some(&res)) {
            return not_allowed();
        }
        match res {
            Res::Root | Res::Principal(_) => {
                Resp::text(403, "Directory listings are not supported.")
            }
            Res::Collection(c) => {
                let items = tri!(self.store.items(&ctx.user, &c.id).await);
                let (ct, body) = export_collection(&c, &items);
                let filename = proposed_filename(&c);
                Resp::new(200)
                    .header("Content-Type", &format!("{ct}; charset=utf-8"))
                    .header("ETag", &format!("\"{}\"", c.ctag))
                    .header(
                        "Last-Modified",
                        c.last_modified.as_deref().unwrap_or(&http_now()),
                    )
                    .header(
                        "Content-Disposition",
                        &format!("attachment; filename*=utf-8''{}", paths::quote(&filename)),
                    )
                    .body(body.into_bytes())
            }
            Res::Item(c, item) => {
                let version = requested_vcard_version(ctx.header("Accept"));
                let (content, etag) = representation(&c, &item, version);
                let ct = if c.kind.is_calendar() {
                    "text/calendar"
                } else {
                    "text/vcard"
                };
                Resp::new(200)
                    .header("Content-Type", &format!("{ct}; charset=utf-8"))
                    .header("ETag", &etag)
                    .header(
                        "Last-Modified",
                        item.last_modified.as_deref().unwrap_or(&http_now()),
                    )
                    .body(content.into_bytes())
            }
        }
    }

    // --------------------------------------------------------------------------------------------
    // PROPFIND

    async fn propfind(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("r", None) {
            return not_allowed();
        }
        let text = ctx.body_text();
        let doc = match xml::parse_body(&text) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("bad PROPFIND request on {:?}: {e}", ctx.path);
                return bad_request();
            }
        };
        let resources = tri!(self.discover(&ctx.user, &ctx.path, ctx.depth()).await);
        let Some(first) = resources.first() else {
            return not_found();
        };
        if !access.check("r", Some(first)) {
            return not_allowed();
        }
        // Request mode
        let mut mode = PropMode::AllProp;
        if let Some(doc) = &doc {
            let root = doc.root_element();
            match xml::children(root).next() {
                Some(n) if xml::is(&n, DAV, "propname") => mode = PropMode::PropName,
                Some(n) if xml::is(&n, DAV, "prop") => {
                    mode = PropMode::Props(xml::children(n).map(|c| QName::of(&c)).collect())
                }
                Some(n) if xml::is(&n, DAV, "allprop") => mode = PropMode::AllProp,
                _ => mode = PropMode::Props(vec![]),
            }
        }
        if let PropMode::Props(props) = &mode
            && ctx.user.is_empty()
            && props.iter().any(|p| p.is(DAV, "current-user-principal"))
        {
            // Ask for authentication (DAVx5 doesn't handle RFC 5397's unauthenticated
            // pseudo-principal).
            return not_allowed();
        }
        let mut ms = Element::new(DAV, "multistatus");
        for res in &resources {
            let perm = self.permission_for(&ctx.user, res).await;
            if perm.is_empty() {
                continue;
            }
            ms.push(self.propfind_response(ctx, res, &mode, perm == "w").await);
        }
        Resp::xml(207, ms.to_document()).header("DAV", DAV_HEADER)
    }

    /// "w", "r" or "" for a resource (Radicale's `_collect_allowed_items`).
    async fn permission_for(&self, user: &str, res: &Res) -> &'static str {
        let (path, mask) = match res {
            Res::Root => ("/".to_owned(), "RW"),
            Res::Principal(u) => (format!("/{u}/"), "RW"),
            Res::Collection(c) => (col_path(user, &c.id), "rw"),
            Res::Item(c, _) => (col_path(user, &c.id), "rw"),
        };
        let perms = self.authorization(user, &path).await;
        let perms: String = perms.chars().filter(|c| mask.contains(*c)).collect();
        if intersect(&perms, "Ww") {
            "w"
        } else if intersect(&perms, "Rr") {
            "r"
        } else {
            ""
        }
    }

    async fn propfind_response(
        &self,
        ctx: &Ctx<'_>,
        res: &Res,
        mode: &PropMode,
        write: bool,
    ) -> Element {
        let user = &ctx.user;
        let (uri, is_collection, is_leaf, is_principal) = match res {
            Res::Root => ("/".to_owned(), true, false, false),
            Res::Principal(u) => (format!("/{u}/"), true, false, true),
            Res::Collection(c) => (col_path(user, &c.id), true, true, false),
            Res::Item(c, i) => (format!("/{user}/{}/{}", c.id, i.href), false, false, false),
        };
        let owner = match res {
            Res::Root => None,
            Res::Principal(u) => Some(u.clone()),
            _ => Some(user.clone()),
        };
        let mut response = Element::new(DAV, "response")
            .child(Element::new(DAV, "href").text(paths::make_href(&ctx.base, &uri)));

        let props: Vec<QName> = match mode {
            PropMode::Props(p) => p.clone(),
            PropMode::AllProp | PropMode::PropName => {
                let mut p = vec![
                    QName::new(DAV, "principal-collection-set"),
                    QName::new(DAV, "current-user-principal"),
                    QName::new(DAV, "current-user-privilege-set"),
                    QName::new(DAV, "supported-report-set"),
                    QName::new(DAV, "resourcetype"),
                    QName::new(DAV, "owner"),
                ];
                if is_principal {
                    p.push(QName::new(CALDAV, "calendar-user-address-set"));
                    p.push(QName::new(DAV, "principal-URL"));
                    p.push(QName::new(CARDDAV, "addressbook-home-set"));
                    p.push(QName::new(CALDAV, "calendar-home-set"));
                }
                if !is_collection || is_leaf {
                    p.push(QName::new(DAV, "getetag"));
                    p.push(QName::new(DAV, "getlastmodified"));
                    p.push(QName::new(DAV, "getcontenttype"));
                    p.push(QName::new(DAV, "getcontentlength"));
                }
                if let Res::Collection(c) = res {
                    p.push(QName::new(DAV, "displayname"));
                    p.push(QName::new(DAV, "sync-token"));
                    if c.kind.is_calendar() {
                        p.push(QName::new(CS, "getctag"));
                        p.push(QName::new(CALDAV, "supported-calendar-component-set"));
                    }
                    for (k, _) in collection_meta(c) {
                        if !p.contains(&k) {
                            p.push(k);
                        }
                    }
                }
                p
            }
        };

        let mut ok: Vec<Element> = Vec::new();
        let mut missing: Vec<Element> = Vec::new();
        if matches!(mode, PropMode::PropName) {
            for p in &props {
                ok.push(Element::from_qname(p));
            }
        } else {
            for tag in &props {
                match self.prop_value(
                    ctx,
                    res,
                    tag,
                    write,
                    is_collection,
                    is_leaf,
                    is_principal,
                    owner.as_deref(),
                ) {
                    Some(el) => ok.push(el),
                    None => missing.push(Element::from_qname(tag)),
                }
            }
        }
        for (code, list) in [(200, ok), (404, missing)] {
            if list.is_empty() {
                continue;
            }
            let mut prop = Element::new(DAV, "prop");
            prop.children = list;
            response.push(
                Element::new(DAV, "propstat")
                    .child(prop)
                    .child(Element::new(DAV, "status").text(xml::status_line(code))),
            );
        }
        response
    }

    /// The value of one property, or None for 404.
    #[allow(clippy::too_many_arguments)]
    fn prop_value(
        &self,
        ctx: &Ctx<'_>,
        res: &Res,
        tag: &QName,
        write: bool,
        is_collection: bool,
        is_leaf: bool,
        is_principal: bool,
        owner: Option<&str>,
    ) -> Option<Element> {
        let el = Element::from_qname(tag);
        let href = |p: &str| Element::new(DAV, "href").text(paths::make_href(&ctx.base, p));
        let ns = tag.ns.as_str();
        let name = tag.name.as_str();
        match (ns, name) {
            (DAV, "getetag") => match res {
                Res::Item(c, i) => Some(el.text(representation(c, i, vcard::Version::V3).1)),
                Res::Collection(c) => Some(el.text(format!("\"{}\"", c.ctag))),
                _ => None,
            },
            (DAV, "getlastmodified") => match res {
                Res::Item(_, i) => Some(el.text(i.last_modified.clone().unwrap_or_else(http_now))),
                Res::Collection(c) => {
                    Some(el.text(c.last_modified.clone().unwrap_or_else(http_now)))
                }
                _ => None,
            },
            (DAV, "principal-collection-set") => Some(el.child(href("/"))),
            (CALDAV, "calendar-user-address-set")
            | (DAV, "principal-URL")
            | (CARDDAV, "addressbook-home-set")
            | (CALDAV, "calendar-home-set")
                if is_principal =>
            {
                Some(el.child(href(&ctx.path)))
            }
            (CALDAV, "supported-calendar-component-set") => match res {
                Res::Collection(c) => c
                    .kind
                    .component()
                    .map(|comp| el.child(Element::new(CALDAV, "comp").attr("name", comp))),
                _ => None,
            },
            (DAV, "current-user-principal") => {
                if ctx.user.is_empty() {
                    Some(el.child(Element::new(DAV, "unauthenticated")))
                } else {
                    Some(el.child(href(&format!("/{}/", ctx.user))))
                }
            }
            (DAV, "current-user-privilege-set") => {
                let mut privs = vec!["read"];
                if write {
                    privs.extend(["all", "write", "write-properties", "write-content"]);
                }
                let mut el = el;
                for p in privs {
                    el.push(Element::new(DAV, "privilege").child(Element::new(DAV, p)));
                }
                Some(el)
            }
            (DAV, "supported-report-set") => {
                let mut reports = vec![
                    (DAV, "expand-property"),
                    (DAV, "principal-search-property-set"),
                    (DAV, "principal-property-search"),
                ];
                if let Res::Collection(c) = res {
                    reports.push((DAV, "sync-collection"));
                    if c.kind.is_calendar() {
                        reports.push((CALDAV, "calendar-multiget"));
                        reports.push((CALDAV, "calendar-query"));
                    } else {
                        reports.push((CARDDAV, "addressbook-multiget"));
                        reports.push((CARDDAV, "addressbook-query"));
                    }
                }
                let mut el = el;
                for (rns, r) in reports {
                    el.push(
                        Element::new(DAV, "supported-report")
                            .child(Element::new(DAV, "report").child(Element::new(rns, r))),
                    );
                }
                Some(el)
            }
            (DAV, "getcontentlength") => match res {
                Res::Item(c, i) => {
                    Some(el.text(representation(c, i, vcard::Version::V3).0.len().to_string()))
                }
                _ => None,
            },
            (DAV, "owner") => Some(match owner {
                Some(o) => el.child(href(&format!("/{o}/"))),
                None => el,
            }),
            (CARDDAV, "supported-address-data") => match res {
                Res::Collection(c) if !c.kind.is_calendar() => Some(
                    el.child(
                        Element::new(CARDDAV, "address-data-type")
                            .attr("content-type", "text/vcard")
                            .attr("version", "3.0"),
                    )
                    .child(
                        Element::new(CARDDAV, "address-data-type")
                            .attr("content-type", "text/vcard")
                            .attr("version", "4.0"),
                    ),
                ),
                _ => None,
            },
            (CALDAV, "supported-calendar-data") => match res {
                Res::Collection(c) if c.kind.is_calendar() => Some(
                    el.child(
                        Element::new(CALDAV, "calendar-data")
                            .attr("content-type", "text/calendar")
                            .attr("version", "2.0"),
                    ),
                ),
                _ => None,
            },
            _ if is_collection => match (ns, name) {
                (DAV, "getcontenttype") => match res {
                    Res::Collection(c) => Some(el.text(if c.kind.is_calendar() {
                        "text/calendar"
                    } else {
                        "text/vcard"
                    })),
                    _ => None,
                },
                (DAV, "resourcetype") => {
                    let mut el = el;
                    if is_principal {
                        el.push(Element::new(DAV, "principal"));
                    }
                    if let Res::Collection(c) = res {
                        el.push(if c.kind.is_calendar() {
                            Element::new(CALDAV, "calendar")
                        } else {
                            Element::new(CARDDAV, "addressbook")
                        });
                    }
                    el.push(Element::new(DAV, "collection"));
                    Some(el)
                }
                (DAV, "displayname") => match res {
                    Res::Collection(c) => Some(
                        el.text(
                            c.displayname
                                .clone()
                                .filter(|d| !d.is_empty())
                                .unwrap_or_else(|| format!("{}/{}", ctx.user, c.id)),
                        ),
                    ),
                    // Root and principal: empty (legacy behaviour).
                    _ => Some(el),
                },
                (CS, "getctag") => match res {
                    Res::Collection(c) => Some(el.text(format!("\"{}\"", c.ctag))),
                    _ => None,
                },
                (DAV, "sync-token") => match res {
                    Res::Collection(c) => Some(el.text(c.sync_token.clone())),
                    _ => None,
                },
                _ => match res {
                    Res::Collection(c) => collection_meta(c)
                        .into_iter()
                        .find(|(k, _)| k == tag)
                        .map(|(_, v)| el.text(v)),
                    // Root and principal answer any other property with an empty value (legacy).
                    _ if !is_leaf => Some(el),
                    _ => None,
                },
            },
            (DAV, "getcontenttype") => match res {
                Res::Item(c, i) => Some(el.text(item_content_type(c, i))),
                _ => None,
            },
            // resourcetype must be empty for non-collections
            (DAV, "resourcetype") => Some(el),
            _ => None,
        }
    }

    // --------------------------------------------------------------------------------------------
    // PROPPATCH

    async fn proppatch(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("w", None) {
            return not_allowed();
        }
        let text = ctx.body_text();
        let doc = match xml::parse_body(&text) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("bad PROPPATCH request on {:?}: {e}", ctx.path);
                return bad_request();
            }
        };
        let found = tri!(self.discover(&ctx.user, &ctx.path, "0").await);
        let Some(res) = found.into_iter().next() else {
            return not_found();
        };
        if !access.check("w", Some(&res)) {
            return not_allowed();
        }
        let Res::Collection(col) = res else {
            return forbidden();
        };
        let changes = match &doc {
            Some(doc) => props_from_request(doc.root_element()),
            None => vec![],
        };
        let mut patch = CollectionPatch::default();
        for (q, value) in &changes {
            match (q.ns.as_str(), q.name.as_str()) {
                (DAV, "displayname") => patch.displayname = Some(value.clone()),
                (CALDAV, "calendar-description") | (CARDDAV, "addressbook-description") => {
                    patch.description = Some(value.clone())
                }
                (ICAL, "calendar-color") => patch.color = Some(value.clone()),
                // The collection type can't be changed.
                (DAV, "resourcetype") | (CALDAV, "supported-calendar-component-set") => {}
                _ => patch.extra.push((q.clark(), value.clone())),
            }
        }
        tri!(
            self.store
                .update_collection(&ctx.user, &col.id, patch)
                .await
        );
        let mut prop = Element::new(DAV, "prop");
        for (q, _) in &changes {
            prop.push(Element::from_qname(q));
        }
        let ms = Element::new(DAV, "multistatus").child(
            Element::new(DAV, "response")
                .child(Element::new(DAV, "href").text(paths::make_href(&ctx.base, &ctx.path)))
                .child(
                    Element::new(DAV, "propstat")
                        .child(prop)
                        .child(Element::new(DAV, "status").text(xml::status_line(200))),
                ),
        );
        Resp::xml(207, ms.to_document()).header("DAV", DAV_HEADER)
    }

    // --------------------------------------------------------------------------------------------
    // MKCOL / MKCALENDAR

    async fn mkcol(&self, ctx: &Ctx<'_>, calendar: bool) -> Resp {
        let perms = self.authorization(&ctx.user, &ctx.path).await;
        if !intersect(&perms, "Ww") {
            return not_allowed();
        }
        let text = ctx.body_text();
        let doc = match xml::parse_body(&text) {
            Ok(d) => d,
            Err(_) => return bad_request(),
        };
        let changes = match &doc {
            Some(doc) => props_from_request(doc.root_element()),
            None => vec![],
        };
        // Determine the kind.
        let mut resource: Option<&str> = if calendar { Some("calendar") } else { None };
        let mut components: Option<Vec<String>> = None;
        if let Some(doc) = &doc {
            for set in xml::children(doc.root_element()).filter(|n| xml::is(n, DAV, "set")) {
                for prop in xml::children(set).filter(|n| xml::is(n, DAV, "prop")) {
                    for p in xml::children(prop) {
                        if xml::is(&p, DAV, "resourcetype") {
                            for rt in xml::children(p) {
                                if xml::is(&rt, CALDAV, "calendar") {
                                    resource = Some("calendar");
                                } else if xml::is(&rt, CARDDAV, "addressbook") {
                                    resource = Some("addressbook");
                                }
                            }
                        } else if xml::is(&p, CALDAV, "supported-calendar-component-set") {
                            components = Some(
                                xml::children(p)
                                    .filter(|c| xml::is(c, CALDAV, "comp"))
                                    .filter_map(|c| c.attribute("name"))
                                    .map(|s| s.to_ascii_uppercase())
                                    .collect(),
                            );
                        }
                    }
                }
            }
        }
        let kind = match resource {
            Some("calendar") => match &components {
                Some(c) if c.iter().any(|x| x == "VTODO") && !c.iter().any(|x| x == "VEVENT") => {
                    CollectionKind::Tasks
                }
                _ => CollectionKind::Calendar,
            },
            Some("addressbook") => CollectionKind::AddressBook,
            // Plain collections can't be stored in EteSync.
            _ => return forbidden(),
        };
        let Target::Collection { user, col } = paths::parse_target(&ctx.path) else {
            return match paths::parse_target(&ctx.path) {
                Target::Item { .. } => conflict(),
                _ => {
                    if calendar {
                        dav_error(409, DAV, "resource-must-be-null")
                    } else {
                        method_not_allowed()
                    }
                }
            };
        };
        if user != ctx.user
            || !paths::is_safe_component(&col)
            || paths::strip_path(&ctx.path).matches('/').count() != 1
        {
            return if user != ctx.user {
                not_allowed()
            } else {
                conflict()
            };
        }
        if tri!(self.store.collection(&ctx.user, &col).await).is_some() {
            return if calendar {
                dav_error(409, DAV, "resource-must-be-null")
            } else {
                method_not_allowed()
            };
        }
        let mut patch = CollectionPatch::default();
        for (q, value) in &changes {
            match (q.ns.as_str(), q.name.as_str()) {
                (DAV, "displayname") => patch.displayname = Some(value.clone()),
                (CALDAV, "calendar-description") | (CARDDAV, "addressbook-description") => {
                    patch.description = Some(value.clone())
                }
                (ICAL, "calendar-color") => patch.color = Some(value.clone()),
                (DAV, "resourcetype") | (CALDAV, "supported-calendar-component-set") => {}
                _ => patch.extra.push((q.clark(), value.clone())),
            }
        }
        tri!(
            self.store
                .create_collection(
                    &ctx.user,
                    NewCollection {
                        id: col,
                        kind,
                        patch
                    }
                )
                .await
        );
        Resp::new(201)
    }

    // --------------------------------------------------------------------------------------------
    // DELETE

    async fn delete(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("w", None) {
            return not_allowed();
        }
        let found = tri!(self.discover(&ctx.user, &ctx.path, "0").await);
        let Some(res) = found.into_iter().next() else {
            return not_found();
        };
        if !access.check("w", Some(&res)) {
            return not_allowed();
        }
        let if_match = ctx.header("If-Match").map(str::to_owned);
        match &res {
            // Never delete a whole account through DAV.
            Res::Root | Res::Principal(_) => return forbidden(),
            Res::Collection(c) => {
                if let Some(m) = &if_match
                    && m != "*"
                    && *m != format!("\"{}\"", c.ctag)
                {
                    return precondition_failed();
                }
                tri!(self.store.delete_collection(&ctx.user, &c.id).await);
            }
            Res::Item(c, item) => {
                let pre = match &if_match {
                    None => Precondition::None,
                    Some(m) if m.trim() == "*" => Precondition::None,
                    Some(m) => {
                        if !etag_matches(m, c, item) {
                            return precondition_failed();
                        }
                        Precondition::IfMatch(vec![item.etag.clone()])
                    }
                };
                tri!(
                    self.store
                        .delete_item(&ctx.user, &c.id, &item.href, pre)
                        .await
                );
            }
        }
        let ms = Element::new(DAV, "multistatus").child(
            Element::new(DAV, "response")
                .child(Element::new(DAV, "href").text(paths::make_href(&ctx.base, &ctx.path)))
                .child(Element::new(DAV, "status").text(xml::status_line(200))),
        );
        Resp::xml(200, ms.to_document())
    }

    // --------------------------------------------------------------------------------------------
    // PUT

    async fn put(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("w", None) {
            return not_allowed();
        }
        let content = ctx.body_text();
        let Target::Item { user, col, href } = paths::parse_target(&ctx.path) else {
            // Writing whole collections isn't supported.
            return match paths::parse_target(&ctx.path) {
                Target::Collection { user, .. } if user == ctx.user => forbidden(),
                Target::Root => conflict(),
                _ => not_allowed(),
            };
        };
        if user != ctx.user {
            return not_allowed();
        }
        let Some(collection) = tri!(self.store.collection(&ctx.user, &col).await) else {
            return conflict();
        };
        if collection.read_only || !intersect(&access.parent_permissions, "w") {
            return not_allowed();
        }
        if !paths::is_safe_component(&href) {
            return bad_request();
        }
        let existing = tri!(
            self.store
                .get_items(&ctx.user, &col, std::slice::from_ref(&href))
                .await
        )
        .pop()
        .and_then(|(_, i)| i);

        // Preconditions
        if let Some(m) = ctx.header("If-Match") {
            match &existing {
                None => return precondition_failed(),
                Some(item) if m.trim() != "*" && !etag_matches(m, &collection, item) => {
                    return precondition_failed();
                }
                _ => {}
            }
        }
        if ctx.header("If-None-Match").map(str::trim) == Some("*") && existing.is_some() {
            return precondition_failed();
        }

        // Validate the object for this collection type.
        let (text, uid) = if collection.kind.is_calendar() {
            match ical::prepare_calendar_object(&content) {
                Ok(p) => (p.text, p.uid),
                Err(e) => {
                    tracing::warn!("bad PUT request on {:?}: {e}", ctx.path);
                    return bad_request();
                }
            }
        } else {
            match vcard::prepare_vcard(&content) {
                Ok(p) => (p.text, p.uid),
                Err(e) => {
                    tracing::warn!("bad PUT request on {:?}: {e}", ctx.path);
                    return bad_request();
                }
            }
        };
        // UID rules (RFC 4791 §5.3.2 / RFC 6352 §6.3.2.1)
        let conflict_tag = if collection.kind.is_calendar() {
            (CALDAV, "no-uid-conflict")
        } else {
            (CARDDAV, "no-uid-conflict")
        };
        match &existing {
            Some(item) => {
                if item_uid(&collection, item).as_deref() != Some(uid.as_str()) {
                    return dav_error(409, conflict_tag.0, conflict_tag.1);
                }
            }
            None => {
                if tri!(self.store.find_uid(&ctx.user, &col, &uid).await).is_some() {
                    return dav_error(409, conflict_tag.0, conflict_tag.1);
                }
            }
        }
        // Enforce the client's own conditions atomically in the store (concurrent writers without
        // conditions simply race, last writer wins, as with any DAV server).
        let pre = if ctx.header("If-None-Match").map(str::trim) == Some("*") {
            Precondition::IfNoneMatchAny
        } else if let (Some(m), Some(item)) = (ctx.header("If-Match"), &existing) {
            if m.trim() == "*" {
                Precondition::None
            } else {
                Precondition::IfMatch(vec![item.etag.clone()])
            }
        } else {
            Precondition::None
        };
        let outcome = tri!(
            self.store
                .put_item(&ctx.user, &col, &href, &uid, &text, pre)
                .await
        );
        Resp::new(if outcome.created { 201 } else { 204 })
            .header("ETag", &format!("\"{}\"", outcome.etag))
    }

    // --------------------------------------------------------------------------------------------
    // MOVE (items between collections of the same user)

    async fn move_(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("w", None) {
            return not_allowed();
        }
        let Some(dest_raw) = ctx.header("Destination") else {
            return bad_request();
        };
        let dest_path_raw = match dest_raw.find("://") {
            Some(i) => dest_raw[i + 3..]
                .find('/')
                .map(|j| &dest_raw[i + 3 + j..])
                .unwrap_or("/"),
            None => dest_raw,
        };
        let dest_path = paths::sanitize_path(&paths::percent_decode(dest_path_raw));
        let dest_path = match dest_path.strip_prefix(&ctx.base) {
            Some(p) if p.starts_with('/') || ctx.base.is_empty() => p.to_owned(),
            _ => return Resp::text(502, "Remote destination not supported."),
        };
        let (
            Target::Item {
                user: su,
                col: scol,
                href: shref,
            },
            Target::Item {
                user: du,
                col: dcol,
                href: dhref,
            },
        ) = (
            paths::parse_target(&ctx.path),
            paths::parse_target(&dest_path),
        )
        else {
            return forbidden();
        };
        if su != ctx.user || du != ctx.user {
            return not_allowed();
        }
        let Some(src_col) = tri!(self.store.collection(&ctx.user, &scol).await) else {
            return not_found();
        };
        let Some(dst_col) = tri!(self.store.collection(&ctx.user, &dcol).await) else {
            return conflict();
        };
        if src_col.read_only || dst_col.read_only {
            return not_allowed();
        }
        if src_col.kind.is_calendar() != dst_col.kind.is_calendar() {
            return forbidden();
        }
        let Some(item) = tri!(
            self.store
                .get_items(&ctx.user, &scol, std::slice::from_ref(&shref))
                .await
        )
        .pop()
        .and_then(|(_, i)| i) else {
            return not_found();
        };
        let uid = item_uid(&src_col, &item).unwrap_or_default();
        let dest_existing = tri!(
            self.store
                .get_items(&ctx.user, &dcol, std::slice::from_ref(&dhref))
                .await
        )
        .pop()
        .and_then(|(_, i)| i);
        let overwrite = ctx
            .header("Overwrite")
            .map(|o| o.trim().eq_ignore_ascii_case("T"))
            .unwrap_or(false);
        if dest_existing.is_some() && !overwrite {
            return precondition_failed();
        }
        let conflict_tag = if dst_col.kind.is_calendar() {
            CALDAV
        } else {
            CARDDAV
        };
        if let Some(d) = &dest_existing {
            if item_uid(&dst_col, d).as_deref() != Some(uid.as_str()) {
                return dav_error(409, conflict_tag, "no-uid-conflict");
            }
        } else if let Some(other) = tri!(self.store.find_uid(&ctx.user, &dcol, &uid).await)
            && !(scol == dcol && other == shref)
        {
            return dav_error(409, conflict_tag, "no-uid-conflict");
        }
        if scol == dcol && shref == dhref {
            return forbidden();
        }
        // Remove first when moving within a collection (the UID must stay unique).
        let created = dest_existing.is_none();
        let pre = match &dest_existing {
            Some(d) => Precondition::IfMatch(vec![d.etag.clone()]),
            None => Precondition::IfNoneMatchAny,
        };
        if scol == dcol {
            tri!(
                self.store
                    .delete_item(&ctx.user, &scol, &shref, Precondition::None)
                    .await
            );
            tri!(
                self.store
                    .put_item(&ctx.user, &dcol, &dhref, &uid, &item.content, pre)
                    .await
            );
        } else {
            tri!(
                self.store
                    .put_item(&ctx.user, &dcol, &dhref, &uid, &item.content, pre)
                    .await
            );
            tri!(
                self.store
                    .delete_item(&ctx.user, &scol, &shref, Precondition::None)
                    .await
            );
        }
        Resp::new(if created { 201 } else { 204 })
    }

    // --------------------------------------------------------------------------------------------
    // REPORT

    async fn report(&self, ctx: &Ctx<'_>) -> Resp {
        let access = self.access(&ctx.user, &ctx.path).await;
        if !access.check("r", None) {
            return not_allowed();
        }
        let text = ctx.body_text();
        let doc = match xml::parse_body(&text) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("bad REPORT request on {:?}: {e}", ctx.path);
                return bad_request();
            }
        };
        let found = tri!(self.discover(&ctx.user, &ctx.path, "0").await);
        let Some(res) = found.into_iter().next() else {
            return not_found();
        };
        if !access.check("r", Some(&res)) {
            return not_allowed();
        }
        let collection = match &res {
            Res::Collection(c) | Res::Item(c, _) => c.clone(),
            _ => {
                // Reports on the root/principal: empty multistatus.
                return Resp::xml(207, Element::new(DAV, "multistatus").to_document());
            }
        };
        let Some(doc) = doc else {
            return Resp::xml(207, Element::new(DAV, "multistatus").to_document());
        };
        let root = doc.root_element();
        let q = QName::of(&root);
        let mut ms = Element::new(DAV, "multistatus");

        if q.is(DAV, "principal-search-property-set")
            || q.is(DAV, "principal-property-search")
            || q.is(DAV, "expand-property")
        {
            // Unsupported; InfCloud breaks on an error, so answer empty.
            return Resp::xml(207, ms.to_document());
        }
        if (q.is(CALDAV, "calendar-multiget") && !collection.kind.is_calendar())
            || (q.is(CARDDAV, "addressbook-multiget") && collection.kind.is_calendar())
            || (q.is(CALDAV, "free-busy-query") && !collection.kind.is_calendar())
        {
            return dav_error(403, DAV, "supported-report");
        }
        if q.is(CALDAV, "free-busy-query") {
            return self.free_busy(ctx, &collection, root).await;
        }

        let props: Vec<roxmltree::Node> = xml::find(root, DAV, "prop")
            .map(|p| xml::children(p).collect())
            .unwrap_or_default();
        let col_uri = col_path(&ctx.user, &collection.id);

        // Which items?
        let mut names: Vec<String> = Vec::new();
        let mut whole_collection = false;
        let mut sync_mode = false;
        if q.is(CALDAV, "calendar-multiget") || q.is(CARDDAV, "addressbook-multiget") {
            for h in xml::children(root).filter(|n| xml::is(n, DAV, "href")) {
                let raw = xml::text_of(h);
                let raw = raw.trim();
                let path_part = match raw.find("://") {
                    Some(i) => raw[i + 3..]
                        .find('/')
                        .map(|j| &raw[i + 3 + j..])
                        .unwrap_or("/"),
                    None => raw,
                };
                let href_path = paths::sanitize_path(&paths::percent_decode(
                    path_part.split('?').next().unwrap_or(path_part),
                ));
                let Some(rel) = href_path
                    .strip_prefix(&ctx.base)
                    .filter(|r| r.starts_with('/'))
                else {
                    continue;
                };
                match name_in_collection(rel, &col_uri) {
                    Some(Some(n)) => {
                        if !names.contains(&n) {
                            names.push(n);
                        }
                    }
                    Some(None) => whole_collection = true,
                    None => ms.push(item_404(&ctx.base, rel)),
                }
            }
        } else if q.is(DAV, "sync-collection") {
            sync_mode = true;
            let token = xml::find(root, DAV, "sync-token")
                .map(xml::text_of)
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty());
            let changes = match self
                .store
                .changes_since(&ctx.user, &collection.id, token.as_deref())
                .await
            {
                Ok(c) => c,
                Err(StoreError::InvalidSyncToken) => {
                    return dav_error(403, DAV, "valid-sync-token");
                }
                Err(e) => return store_error(e),
            };
            ms.push(Element::new(DAV, "sync-token").text(changes.new_token.clone()));
            names.extend(changes.changed);
            names.extend(changes.deleted);
        } else {
            match &res {
                Res::Item(_, i) => names.push(i.href.clone()),
                _ => whole_collection = true,
            }
        }

        // Filters
        let mut cal_filters: Vec<CalendarFilter> = Vec::new();
        let mut card_filters: Vec<AddressbookFilter> = Vec::new();
        for f in xml::children(root)
            .filter(|n| xml::is(n, CALDAV, "filter") || xml::is(n, CARDDAV, "filter"))
        {
            if collection.kind.is_calendar() {
                match parse_calendar_filter(f) {
                    Ok(cf) => cal_filters.push(cf),
                    Err(e) => {
                        tracing::warn!("bad REPORT filter: {e}");
                        return bad_request();
                    }
                }
            } else {
                match parse_addressbook_filter(f) {
                    Ok(af) => card_filters.push(af),
                    Err(e) => {
                        tracing::warn!("bad REPORT filter: {e}");
                        return bad_request();
                    }
                }
            }
        }

        let mut items: Vec<Item> = Vec::new();
        if !names.is_empty() {
            for (name, item) in tri!(
                self.store
                    .get_items(&ctx.user, &collection.id, &names)
                    .await
            ) {
                match item {
                    Some(i) => items.push(i),
                    None => ms.push(item_404(&ctx.base, &format!("{col_uri}{name}"))),
                }
            }
        }
        if whole_collection {
            items.extend(tri!(self.store.items(&ctx.user, &collection.id).await));
        }
        let _ = sync_mode;

        for item in items {
            // Filtering
            if !cal_filters.is_empty() || !card_filters.is_empty() {
                let matched = if collection.kind.is_calendar() {
                    match CalendarObject::parse(&item.content) {
                        Ok(obj) => {
                            let mut ok = true;
                            for f in &cal_filters {
                                match f.matches(&obj) {
                                    Ok(true) => {}
                                    Ok(false) => {
                                        ok = false;
                                        break;
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            "failed to filter item {:?}: {e}",
                                            item.href
                                        );
                                        return bad_request();
                                    }
                                }
                            }
                            ok
                        }
                        Err(_) => false,
                    }
                } else {
                    // Filter on the default (3.0) representation, as served.
                    let served = vcard::convert(&item.content, vcard::Version::V3);
                    match contentline::parse_one(&served) {
                        Ok(card) => card_filters
                            .iter()
                            .all(|f| f.matches(&card).unwrap_or(false)),
                        Err(_) => false,
                    }
                };
                if !matched {
                    continue;
                }
            }
            let mut found_props = Vec::new();
            let mut missing_props = Vec::new();
            // The vCard version requested via address-data (affects the ETag too).
            let version = props
                .iter()
                .find(|p| xml::is(p, CARDDAV, "address-data"))
                .and_then(|p| p.attribute("version"))
                .and_then(vcard::Version::parse)
                .unwrap_or(vcard::Version::V3);
            for p in &props {
                let pq = QName::of(p);
                let el = Element::from_qname(&pq);
                if pq.is(DAV, "getetag") {
                    found_props.push(el.text(representation(&collection, &item, version).1));
                } else if pq.is(DAV, "getcontenttype") {
                    found_props.push(el.text(item_content_type(&collection, &item)));
                } else if pq.is(CALDAV, "calendar-data") || pq.is(CARDDAV, "address-data") {
                    let mut data = representation(&collection, &item, version).0;
                    if let Some(exp) = xml::find(*p, CALDAV, "expand") {
                        let (Some(s), Some(e)) = (
                            exp.attribute("start").and_then(ical::parse_utc),
                            exp.attribute("end").and_then(ical::parse_utc),
                        ) else {
                            return dav_error(403, CALDAV, "expand");
                        };
                        if let Ok(obj) = CalendarObject::parse(&data) {
                            data = expand::expand(&obj, s, e);
                        }
                    }
                    found_props.push(el.text(data));
                } else {
                    missing_props.push(el);
                }
            }
            let mut response = Element::new(DAV, "response").child(Element::new(DAV, "href").text(
                paths::make_href(&ctx.base, &format!("{col_uri}{}", item.href)),
            ));
            for (code, list) in [(200, found_props), (404, missing_props)] {
                if list.is_empty() {
                    continue;
                }
                let mut prop = Element::new(DAV, "prop");
                prop.children = list;
                response.push(
                    Element::new(DAV, "propstat")
                        .child(prop)
                        .child(Element::new(DAV, "status").text(xml::status_line(code))),
                );
            }
            ms.push(response);
        }
        Resp::xml(207, ms.to_document())
    }

    async fn free_busy(
        &self,
        ctx: &Ctx<'_>,
        collection: &CollectionInfo,
        root: roxmltree::Node<'_, '_>,
    ) -> Resp {
        let Some(tr) = xml::find(root, CALDAV, "time-range") else {
            return bad_request();
        };
        let start = tr.attribute("start").and_then(ical::parse_utc);
        let end = tr.attribute("end").and_then(ical::parse_utc);
        let (s, e) = (
            start.unwrap_or(chrono::DateTime::<chrono::Utc>::MIN_UTC),
            end.unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC),
        );
        let range = TimeRange { start, end };
        let items = tri!(self.store.items(&ctx.user, &collection.id).await);
        let mut periods = Vec::new();
        for item in items {
            let Ok(obj) = CalendarObject::parse(&item.content) else {
                continue;
            };
            if obj.component_name() != Some("VEVENT") {
                continue;
            }
            match etesync_dav_vobject::filter::time_range_match(&obj, &range, "VEVENT") {
                Ok(true) => {}
                _ => continue,
            }
            match expand::busy_periods(&obj, s, e, MAX_FREEBUSY_OCCURRENCES) {
                Ok(p) => periods.extend(p),
                Err(_) => return bad_request(),
            }
            if periods.len() > MAX_FREEBUSY_OCCURRENCES {
                return bad_request();
            }
        }
        let body = expand::freebusy_calendar(&periods, s, e, chrono::Utc::now());
        Resp::new(200)
            .header("Content-Type", "text/calendar; charset=utf-8")
            .body(body.into_bytes())
    }
}

// ------------------------------------------------------------------------------------------------
// Helpers

enum PropMode {
    AllProp,
    PropName,
    Props(Vec<QName>),
}

struct Access {
    path: String,
    parent_path: String,
    permissions: String,
    parent_permissions: String,
}

impl Access {
    /// Radicale's `Access.check`.
    fn check(&self, permission: &str, item: Option<&Res>) -> bool {
        let upper = permission.to_ascii_uppercase();
        let (permissions, parent_permissions): (String, String) = match item {
            None => (format!("{permission}{upper}"), permission.to_owned()),
            Some(Res::Collection(_)) => (permission.to_owned(), String::new()),
            Some(Res::Root) | Some(Res::Principal(_)) => (upper, String::new()),
            Some(Res::Item(..)) => (String::new(), permission.to_owned()),
        };
        intersect(&self.permissions, &permissions)
            || (self.path != self.parent_path
                && intersect(&self.parent_permissions, &parent_permissions))
    }
}

/// Parse `Authorization: Basic …`. Anything malformed yields no credentials (→ 401).
fn parse_basic(headers: &HeaderMap) -> (String, String) {
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return Default::default();
    };
    let Some(rest) = auth.strip_prefix("Basic") else {
        return Default::default();
    };
    let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(rest.trim()) else {
        return ("\u{0}invalid".into(), String::new());
    };
    let text = match String::from_utf8(decoded.clone()) {
        Ok(t) => t,
        Err(_) => decoded.iter().map(|&b| b as char).collect(),
    };
    match text.split_once(':') {
        Some((u, p)) => (u.to_owned(), p.to_owned()),
        // A credential without ':' is invalid: treat it as a failed login.
        None => ("\u{0}invalid".into(), String::new()),
    }
}

fn rand_fraction() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(nanos % 1000) / 1000.0
}

/// HTTP-date for "now".
fn http_now() -> String {
    chrono::Utc::now()
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// Collection properties stored as metadata (name, description, colour, dead properties).
fn collection_meta(c: &CollectionInfo) -> Vec<(QName, String)> {
    let mut out = Vec::new();
    if let Some(d) = &c.displayname {
        out.push((QName::new(DAV, "displayname"), d.clone()));
    }
    if let Some(d) = &c.description {
        let q = if c.kind.is_calendar() {
            QName::new(CALDAV, "calendar-description")
        } else {
            QName::new(CARDDAV, "addressbook-description")
        };
        out.push((q, d.clone()));
    }
    if let Some(col) = &c.color {
        out.push((QName::new(ICAL, "calendar-color"), col.clone()));
    }
    for (k, v) in &c.extra_props {
        if let Some(q) = QName::from_clark(k) {
            out.push((q, v.clone()));
        }
    }
    out
}

/// The vCard version a GET asks for via `Accept: text/vcard; version=4.0`.
fn requested_vcard_version(accept: Option<&str>) -> vcard::Version {
    let Some(accept) = accept else {
        return vcard::Version::V3;
    };
    for part in accept.split(',') {
        let part = part.trim().to_ascii_lowercase();
        if part.starts_with("text/vcard") && part.contains("version=4.0") {
            return vcard::Version::V4;
        }
        if part.starts_with("text/vcard") {
            return vcard::Version::V3;
        }
    }
    vcard::Version::V3
}

/// The served content and quoted ETag of an item. Cards are served as 3.0 by default; the 4.0
/// representation has its own ETag.
fn representation(c: &CollectionInfo, item: &Item, version: vcard::Version) -> (String, String) {
    if c.kind.is_calendar() {
        return (item.content.clone(), format!("\"{}\"", item.etag));
    }
    match version {
        vcard::Version::V3 => (
            vcard::convert(&item.content, vcard::Version::V3),
            format!("\"{}\"", item.etag),
        ),
        vcard::Version::V4 => (
            vcard::convert(&item.content, vcard::Version::V4),
            format!("\"{}-vcard4\"", item.etag),
        ),
    }
}

/// Does an If-Match header match the item (either representation)?
fn etag_matches(header_value: &str, c: &CollectionInfo, item: &Item) -> bool {
    let candidates = [
        representation(c, item, vcard::Version::V3).1,
        representation(c, item, vcard::Version::V4).1,
    ];
    header_value
        .split(',')
        .map(|v| v.trim().trim_start_matches("W/"))
        .any(|v| candidates.iter().any(|c| c == v))
}

fn item_uid(c: &CollectionInfo, item: &Item) -> Option<String> {
    if c.kind.is_calendar() {
        CalendarObject::parse(&item.content).ok()?.uid()
    } else {
        contentline::parse_one(&item.content)
            .ok()?
            .prop("UID")
            .map(|p| p.value.trim().to_owned())
    }
}

fn item_content_type(c: &CollectionInfo, item: &Item) -> String {
    if c.kind.is_calendar() {
        match CalendarObject::parse(&item.content)
            .ok()
            .and_then(|o| o.component_name().map(str::to_owned))
        {
            Some(comp) => format!("text/calendar;charset=utf-8;component={comp}"),
            None => "text/calendar;charset=utf-8".into(),
        }
    } else {
        "text/vcard;charset=utf-8".into()
    }
}

fn proposed_filename(c: &CollectionInfo) -> String {
    let (fallback, suffix) = if c.kind.is_calendar() {
        ("Calendar", ".ics")
    } else {
        ("Address book", ".vcf")
    };
    let mut title = c
        .displayname
        .clone()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    if !title.to_lowercase().ends_with(suffix) {
        title.push_str(suffix);
    }
    title
}

/// GET on a collection: everything as one calendar / concatenated cards.
fn export_collection(c: &CollectionInfo, items: &[Item]) -> (&'static str, String) {
    if !c.kind.is_calendar() {
        let mut out = String::new();
        for i in items {
            out.push_str(&vcard::convert(&i.content, vcard::Version::V3));
        }
        return ("text/vcard", out);
    }
    let mut cal = contentline::Component::new("VCALENDAR");
    cal.props.push(contentline::Property::new("VERSION", "2.0"));
    cal.props.push(contentline::Property::new(
        "PRODID",
        "-//EteSync//etesync-dav//EN",
    ));
    let mut tzids = std::collections::HashSet::new();
    for i in items {
        if let Ok(obj) = contentline::parse_one(&i.content) {
            for child in obj.children {
                if child.name == "VTIMEZONE" {
                    let id = child
                        .prop("TZID")
                        .map(|p| p.value.clone())
                        .unwrap_or_default();
                    if !tzids.insert(id) {
                        continue;
                    }
                }
                cal.children.push(child);
            }
        }
    }
    ("text/calendar", cal.serialize())
}

fn item_404(base: &str, path: &str) -> Element {
    Element::new(DAV, "response")
        .child(Element::new(DAV, "href").text(paths::make_href(base, path)))
        .child(Element::new(DAV, "status").text(xml::status_line(404)))
}

/// `Some(Some(name))` for an item of the collection, `Some(None)` for the collection itself,
/// `None` if the path is outside it.
fn name_in_collection(path: &str, col_uri: &str) -> Option<Option<String>> {
    let col_trim = col_uri.trim_end_matches('/');
    let p = path.trim_end_matches('/');
    if p == col_trim {
        return Some(None);
    }
    let rest = p.strip_prefix(&format!("{col_trim}/"))?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(Some(rest.to_owned()))
}

/// `D:set` / `D:remove` → (property, Some(value) | None) in document order.
fn props_from_request(root: roxmltree::Node) -> Vec<(QName, Option<String>)> {
    let mut out: Vec<(QName, Option<String>)> = Vec::new();
    for el in xml::children(root) {
        let is_set = xml::is(&el, DAV, "set");
        if !is_set && !xml::is(&el, DAV, "remove") {
            continue;
        }
        for prop in xml::children(el).filter(|n| xml::is(n, DAV, "prop")) {
            for p in xml::children(prop) {
                let q = QName::of(&p);
                let value = if is_set { Some(xml::text_of(p)) } else { None };
                out.retain(|(k, _)| k != &q);
                out.push((q, value));
            }
        }
    }
    out
}

fn parse_text_match(node: roxmltree::Node, carddav: bool) -> Result<TextMatch, String> {
    let match_type = if carddav {
        match node.attribute("match-type") {
            None => MatchType::Contains,
            Some(m) => MatchType::parse(m)
                .ok_or_else(|| format!("unexpected text-match match-type: {m:?}"))?,
        }
    } else {
        MatchType::Contains
    };
    Ok(TextMatch {
        text: xml::text_of(node),
        negate: node.attribute("negate-condition") == Some("yes"),
        match_type,
    })
}

fn parse_time_range(node: roxmltree::Node) -> TimeRange {
    TimeRange {
        start: node.attribute("start").and_then(ical::parse_utc),
        end: node.attribute("end").and_then(ical::parse_utc),
    }
}

fn parse_prop_filter(node: roxmltree::Node, ns: &str) -> Result<PropFilter, String> {
    let carddav = ns == CARDDAV;
    let kids: Vec<_> = xml::children(node).collect();
    let mut pf = PropFilter {
        name: node.attribute("name").unwrap_or("").to_owned(),
        is_not_defined: kids.len() == 1 && xml::is(&kids[0], ns, "is-not-defined"),
        time_range: None,
        text_matches: vec![],
        param_filters: vec![],
        empty: kids.is_empty(),
    };
    if pf.is_not_defined {
        return Ok(pf);
    }
    for k in kids {
        if !carddav && xml::is(&k, CALDAV, "time-range") {
            pf.time_range = Some(parse_time_range(k));
        } else if xml::is(&k, ns, "text-match") {
            pf.text_matches.push(parse_text_match(k, carddav)?);
        } else if xml::is(&k, ns, "param-filter") {
            let first = xml::children(k).next();
            pf.param_filters.push(ParamFilter {
                name: k.attribute("name").unwrap_or("").to_owned(),
                is_not_defined: first.is_some_and(|f| xml::is(&f, ns, "is-not-defined")),
                text_match: match first {
                    Some(f) if xml::is(&f, ns, "text-match") => Some(parse_text_match(f, carddav)?),
                    _ => None,
                },
            });
        } else if xml::is(&k, ns, "is-not-defined") {
            // Ignored unless it is the only child (Radicale semantics).
        } else {
            return Err(format!(
                "unexpected {:?} in prop-filter",
                k.tag_name().name()
            ));
        }
    }
    Ok(pf)
}

fn parse_comp_filter(node: roxmltree::Node) -> Result<CompFilter, String> {
    let kids: Vec<_> = xml::children(node).collect();
    let mut cf = CompFilter {
        name: node.attribute("name").unwrap_or("").to_owned(),
        is_not_defined: kids.len() == 1 && xml::is(&kids[0], CALDAV, "is-not-defined"),
        time_range: None,
        prop_filters: vec![],
        comp_filters: vec![],
        empty: kids.is_empty(),
    };
    if cf.is_not_defined {
        return Ok(cf);
    }
    for k in kids {
        if xml::is(&k, CALDAV, "prop-filter") {
            cf.prop_filters.push(parse_prop_filter(k, CALDAV)?);
        } else if xml::is(&k, CALDAV, "time-range") {
            cf.time_range = Some(parse_time_range(k));
        } else if xml::is(&k, CALDAV, "comp-filter") {
            cf.comp_filters.push(parse_comp_filter(k)?);
        } else if xml::is(&k, CALDAV, "is-not-defined") {
        } else {
            return Err(format!(
                "unexpected {:?} in comp-filter",
                k.tag_name().name()
            ));
        }
    }
    Ok(cf)
}

fn parse_calendar_filter(node: roxmltree::Node) -> Result<CalendarFilter, String> {
    let kids: Vec<_> = xml::children(node).collect();
    match kids.len() {
        0 => Ok(CalendarFilter(None)),
        1 if xml::is(&kids[0], CALDAV, "comp-filter") => {
            Ok(CalendarFilter(Some(parse_comp_filter(kids[0])?)))
        }
        1 => Err(format!(
            "unexpected {:?} in filter",
            kids[0].tag_name().name()
        )),
        n => Err(format!("filter with {n} children")),
    }
}

fn parse_addressbook_filter(node: roxmltree::Node) -> Result<AddressbookFilter, String> {
    let all_of = match node.attribute("test").unwrap_or("anyof") {
        "anyof" => false,
        "allof" => true,
        other => return Err(format!("unsupported filter test: {other:?}")),
    };
    let mut prop_filters = Vec::new();
    for k in xml::children(node) {
        if !xml::is(&k, CARDDAV, "prop-filter") {
            return Err(format!("unexpected {:?} in filter", k.tag_name().name()));
        }
        prop_filters.push(parse_prop_filter(k, CARDDAV)?);
    }
    Ok(AddressbookFilter {
        all_of,
        prop_filters,
    })
}
