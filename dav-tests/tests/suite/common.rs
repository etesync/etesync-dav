//! Helpers shared by the suite's modules.

#![allow(dead_code)]

use etesync_dav_tests::fixtures::radicale;
use etesync_dav_tests::*;

/// PUT and assert success (201 created / 204 updated). Returns the ETag if one was sent.
pub async fn put_ok(user: &TestUser, path: &str, body: &str) -> Option<String> {
    let resp = user.dav.put(path, body).await;
    assert!(
        resp.status == 201 || resp.status == 204,
        "PUT {path} returned {}: {}\nserver log:\n{}",
        resp.status,
        resp.body,
        user.instance.log_tail(30)
    );
    resp.etag().map(str::to_owned)
}

/// GET and assert 200, returning the body.
pub async fn get_ok(user: &TestUser, path: &str) -> Resp {
    let resp = user.dav.get(path).await;
    resp.expect_status(200);
    resp
}

/// Fetch a resource's content and ETag the way most clients do: a calendar-multiget /
/// addressbook-multiget REPORT on its collection. Panics unless the resource is returned.
pub async fn fetch(user: &TestUser, path: &str) -> (String, String) {
    fetch_opt(user, path)
        .await
        .unwrap_or_else(|| panic!("{path} not returned by multiget"))
}

/// List a collection (PROPFIND depth 1) and return the item hrefs. Clients always list before
/// fetching; the legacy implementation only assigns hrefs to remote items while listing.
pub async fn list_items(user: &TestUser, col: &str) -> Vec<String> {
    let base = etesync_dav_tests::dav::normalize_href(&user.col_path(col));
    let ms = user
        .dav
        .propfind_props(&user.col_path(col), "1", &[(NS_DAV, "getetag")])
        .await
        .multistatus();
    ms.hrefs().into_iter().filter(|h| *h != base).collect()
}

/// Wait until a resource is listed in its collection, then fetch it.
pub async fn wait_and_fetch(user: &TestUser, path: &str) -> (String, String) {
    let (col_path, _) = path.rsplit_once('/').expect("item path");
    let col = col_path.rsplit('/').next().unwrap().to_owned();
    let want = etesync_dav_tests::dav::normalize_href(path);
    eventually(&format!("{path} listed"), SYNC_TIMEOUT, || async {
        list_items(user, &col).await.contains(&want).then_some(())
    })
    .await;
    fetch(user, path).await
}

/// Like [`fetch`], but `None` if the resource doesn't exist (404 in the multistatus).
pub async fn fetch_opt(user: &TestUser, path: &str) -> Option<(String, String)> {
    let (col, _) = path.rsplit_once('/').expect("item path");
    let ms = user
        .dav
        .report(&format!("{col}/"), "1", &multiget_body(path, &[path]))
        .await
        .multistatus();
    let r = ms.expect_response(path);
    let data = r
        .prop(NS_CALDAV, "calendar-data")
        .or_else(|| r.prop(NS_CARDDAV, "address-data"))?;
    let etag = r.expect_prop(NS_DAV, "getetag").text.clone();
    Some((etag, data.text.clone()))
}

/// A calendar-multiget (for .ics) or addressbook-multiget (for .vcf) body for `hrefs`, asking for
/// getetag and the data. `kind_path` decides which.
pub fn multiget_body(kind_path: &str, hrefs: &[&str]) -> String {
    let hrefs: String = hrefs
        .iter()
        .map(|h| format!("<D:href>{h}</D:href>"))
        .collect();
    if kind_path.ends_with(".vcf") {
        format!(
            r#"<?xml version="1.0" encoding="utf-8" ?>
<C:addressbook-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">
    <D:prop><D:getetag/><C:address-data/></D:prop>
    {hrefs}
</C:addressbook-multiget>"#
        )
    } else {
        format!(
            r#"<?xml version="1.0" encoding="utf-8" ?>
<C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
    <D:prop><D:getetag/><C:calendar-data/></D:prop>
    {hrefs}
</C:calendar-multiget>"#
        )
    }
}

/// The legacy implementation answers every GET/HEAD of an item with 500 (Radicale 3.2 asserts
/// `item.last_modified`, which the Python etesync-dav (0.37.0) sets to ""). Shared marker text.
pub const LEGACY_GET_BUG: &str =
    "GET/HEAD of items crashes (500): Radicale 3.2 asserts last_modified, legacy sets it to \"\"";

/// Radicale's expand keeps the master's DTSTART/DTEND on every expanded instance instead of the
/// instance's own times (RFC 4791 §9.6.5).
pub const LEGACY_EXPAND_DTSTART: &str =
    "expand keeps the master DTSTART on every instance instead of each instance's own start";

/// Several users on one legacy instance share one SQLite cache and global peewee state; their
/// background syncs and requests intermittently fail with "database is locked" (500).
pub const LEGACY_MULTI_USER_RACE: &str = "multiple users on one legacy instance race on the shared SQLite cache (\"database is locked\")";

/// Last path segment of an href (the resource name).
pub fn name_of(href: &str) -> String {
    etesync_dav_tests::dav::normalize_href(href)
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_owned()
}

/// `<C:calendar-query>` asking for getetag with the given `<C:filter>` contents.
pub fn calendar_query_etag(filters: &[&str]) -> String {
    let filters: String = filters
        .iter()
        .map(|f| format!("<C:filter>{f}</C:filter>"))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:calendar-query xmlns:C="urn:ietf:params:xml:ns:caldav">
    <D:prop xmlns:D="DAV:">
        <D:getetag/>
    </D:prop>
    {filters}
</C:calendar-query>"#
    )
}

/// `<C:addressbook-query>` asking for getetag with the given filters.
pub fn addressbook_query_etag(filters: &[&str], test: Option<&str>) -> String {
    let open = match test {
        Some(t) => format!(r#"<C:filter test="{t}">"#),
        None => "<C:filter>".to_owned(),
    };
    let filters: String = filters
        .iter()
        .map(|f| format!("{open}{f}</C:filter>"))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:addressbook-query xmlns:C="urn:ietf:params:xml:ns:carddav">
    <D:prop xmlns:D="DAV:">
        <D:getetag/>
    </D:prop>
    {filters}
</C:addressbook-query>"#
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Event,
    Todo,
    Journal,
    Contact,
}

impl Kind {
    fn prefix(self) -> &'static str {
        match self {
            Kind::Event => "event",
            Kind::Todo => "todo",
            Kind::Journal => "journal",
            Kind::Contact => "contact",
        }
    }
    fn ext(self) -> &'static str {
        if self == Kind::Contact { "vcf" } else { "ics" }
    }
}

/// Port of Radicale's `_test_filter`: a collection holding `<kind><n>.<ext>` fixtures, queried
/// with filters; returns the names of matching resources. Radicale recreates the collection for
/// every query with a possibly different item subset; since its assertions only ever check the
/// membership of named items, we upload the union once and reuse it.
pub struct FilterFixture {
    pub user: TestUser,
    pub col: String,
    pub kind: Kind,
}

impl FilterFixture {
    pub async fn new(kind: Kind, items: impl IntoIterator<Item = u32>) -> Self {
        let env = env().await;
        let user = env.new_user().await;
        let col = match kind {
            Kind::Event | Kind::Journal => user.calendar(),
            Kind::Todo => user.tasks(),
            Kind::Contact => user.contacts(),
        };
        for i in items {
            let name = format!("{}{i}.{}", kind.prefix(), kind.ext());
            put_ok(&user, &user.item_path(&col, &name), &radicale(&name)).await;
        }
        FilterFixture { user, col, kind }
    }

    /// Run the query; returns the names of the matching resources.
    pub async fn query(&self, filters: &[&str]) -> Vec<String> {
        self.query_test(filters, None).await
    }

    /// `query` with a single owned filter (convenient in closures).
    pub async fn query_owned(&self, filter: String) -> Vec<String> {
        self.query(&[&filter]).await
    }

    pub async fn query_test(&self, filters: &[&str], test: Option<&str>) -> Vec<String> {
        let body = match self.kind {
            Kind::Contact => addressbook_query_etag(filters, test),
            _ => calendar_query_etag(filters),
        };
        let ms = self
            .user
            .dav
            .report(&self.user.col_path(&self.col), "1", &body)
            .await
            .multistatus();
        ms.responses
            .iter()
            .map(|r| {
                let etag = r.expect_prop(NS_DAV, "getetag");
                assert!(!etag.text.is_empty(), "empty getetag for {}", r.href);
                name_of(&r.href)
            })
            .collect()
    }

    /// Assert exactly which of `names` match (others in the collection are ignored).
    #[track_caller]
    pub fn check(result: &[String], present: &[&str], absent: &[&str]) {
        for p in present {
            assert!(
                result.iter().any(|r| r == p),
                "{p} should match; got {result:?}"
            );
        }
        for a in absent {
            assert!(
                !result.iter().any(|r| r == a),
                "{a} should not match; got {result:?}"
            );
        }
    }
}

/// Wrap a time-range in the standard VCALENDAR/<comp> comp-filter nesting.
pub fn time_range_filter(comp: &str, start: Option<&str>, end: Option<&str>) -> String {
    let start = start
        .map(|s| format!(r#" start="{s}""#))
        .unwrap_or_default();
    let end = end.map(|e| format!(r#" end="{e}""#)).unwrap_or_default();
    format!(
        r#"<C:comp-filter name="VCALENDAR"><C:comp-filter name="{comp}"><C:time-range{start}{end}/></C:comp-filter></C:comp-filter>"#
    )
}

/// A minimal valid VEVENT with the given UID and summary.
pub fn simple_event(uid: &str, summary: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//etesync-dav-tests//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20240101T000000Z\r\nDTSTART:20240102T100000Z\r\nDTEND:20240102T110000Z\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// A minimal valid VTODO.
pub fn simple_todo(uid: &str, summary: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//etesync-dav-tests//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:20240101T000000Z\r\nSUMMARY:{summary}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    )
}

/// A minimal valid vCard 3.0.
pub fn simple_vcard(uid: &str, name: &str) -> String {
    format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:{name};;;;\r\nEND:VCARD\r\n")
}

/// sync-collection REPORT body.
pub fn sync_collection_body(token: Option<&str>) -> String {
    let token = match token {
        Some(t) => format!("<sync-token><![CDATA[{t}]]></sync-token>"),
        None => "<sync-token />".to_owned(),
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<sync-collection xmlns="DAV:">
    <sync-level>1</sync-level>
    <prop>
        <getetag />
    </prop>
    {token}
</sync-collection>"#
    )
}
