//! vCard handling. EteSync stores vCard 4.0; Apple Contacts (macOS/iOS) only accepts 3.0 and
//! drops a whole sync on a single 4.0 card. So by default cards are served as 3.0, and clients
//! that ask for 4.0 (RFC 6352 §5.1.1 / §10.4 version negotiation) get it.

use etesync_dav_tests::fixtures::{prop_lines, prop_values};
use etesync_dav_tests::*;

use crate::common::*;

/// Store a card on the server like the EteSync apps do and return its DAV path.
async fn remote_card(user: &TestUser, uid: &str, card: &str) -> String {
    let col = user.contacts();
    let etebase_uid = user.session.create_item(&col, uid, card).await.unwrap();
    let path = user.item_path(&col, &format!("{etebase_uid}.vcf"));
    wait_and_fetch(user, &path).await;
    path
}

fn card4(uid: &str, extra: &str) -> String {
    format!(
        "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:{uid}\r\nFN:Jane Doe\r\nN:Doe;Jane;;;\r\n{extra}END:VCARD\r\n"
    )
}

/// The default representation of a 4.0 card is 3.0 (what Apple Contacts needs).
#[tokio::test(flavor = "multi_thread")]
async fn v4_served_as_v3_by_default() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(&user, "v4", &card4("v4", "EMAIL:jane@example.com\r\n")).await;
    let (_, body) = fetch(&user, &path).await;
    assert_eq!(prop_values(&body, "VERSION"), ["3.0"], "{body}");
    assert_eq!(prop_values(&body, "FN"), ["Jane Doe"]);
    assert_eq!(prop_values(&body, "EMAIL"), ["jane@example.com"]);
    let mut snap = user.snap("vcard/v4_default");
    snap.record_text("served", &body);
    snap.check();
}

/// Inline photos (data: URIs) become 3.0 base64 photos.
#[tokio::test(flavor = "multi_thread")]
async fn v4_photo_data_uri_to_v3() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(
        &user,
        "photo",
        &card4("photo", "PHOTO:data:image/jpeg;base64,/9j/4AAQSkZJRg==\r\n"),
    )
    .await;
    let (_, body) = fetch(&user, &path).await;
    let lines = prop_lines(&body, "PHOTO");
    assert_eq!(lines.len(), 1, "{body}");
    let line = &lines[0];
    assert!(
        line.contains("ENCODING=b") || line.contains("ENCODING=B"),
        "{line}"
    );
    assert!(line.to_ascii_uppercase().contains("TYPE=JPEG"), "{line}");
    assert!(line.ends_with(":/9j/4AAQSkZJRg=="), "{line}");
    assert!(!line.contains("data:"), "{line}");
}

/// Photo URLs become VALUE=uri photos.
#[tokio::test(flavor = "multi_thread")]
async fn v4_photo_url_to_v3() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(
        &user,
        "photourl",
        &card4("photourl", "PHOTO:https://example.com/jane.jpg\r\n"),
    )
    .await;
    let (_, body) = fetch(&user, &path).await;
    let lines = prop_lines(&body, "PHOTO");
    assert_eq!(lines.len(), 1, "{body}");
    assert!(
        lines[0].to_ascii_uppercase().contains("VALUE=URI"),
        "{}",
        lines[0]
    );
    known_bug(
        "photo URL regex eats the 'http' prefix: https://x becomes s://x",
        async {
            assert!(
                lines[0].ends_with(":https://example.com/jane.jpg"),
                "{}",
                lines[0]
            );
        },
    )
    .await;
}

/// Groups (KIND:group) are passed through untouched (3.0 has no equivalent).
#[tokio::test(flavor = "multi_thread")]
async fn v4_group_passed_through() {
    let env = env().await;
    let user = env.new_user().await;
    let group = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:group-1\r\nKIND:group\r\nFN:Friends\r\nMEMBER:urn:uuid:v4\r\nEND:VCARD\r\n";
    let path = remote_card(&user, "group-1", group).await;
    let (_, body) = fetch(&user, &path).await;
    assert_eq!(
        prop_values(&body, "KIND")
            .iter()
            .map(|k| k.to_ascii_lowercase())
            .collect::<Vec<_>>(),
        ["group"]
    );
    assert_eq!(prop_values(&body, "MEMBER"), ["urn:uuid:v4"]);
}

/// A 3.0 card stays 3.0.
#[tokio::test(flavor = "multi_thread")]
async fn v3_served_unchanged() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(&user, "v3", &simple_vcard("v3", "Three")).await;
    let (_, body) = fetch(&user, &path).await;
    assert_eq!(prop_values(&body, "VERSION"), ["3.0"]);
    assert_eq!(prop_values(&body, "FN"), ["Three"]);
}

/// The 3.0 output must not contain 4.0-only syntax: Apple Contacts silently drops such cards.
#[tokio::test(flavor = "multi_thread")]
async fn v3_output_has_no_v4_leftovers() {
    let env = env().await;
    let user = env.new_user().await;
    let extra = concat!(
        "TEL;VALUE=uri;TYPE=\"voice,home\":tel:+1-555-555-5555\r\n",
        "EMAIL;PREF=1:jane@example.com\r\n",
        "ADR;TYPE=work:;;123 Main St;Springfield;IL;62701;USA\r\n",
        "BDAY:19800415\r\n",
    );
    let path = remote_card(&user, "leftovers", &card4("leftovers", extra)).await;
    let (_, body) = fetch(&user, &path).await;
    known_bug(
        "4.0→3.0 conversion only rewrites VERSION/PHOTO; 4.0 syntax leaks into the 3.0 output",
        async {
            let tel = prop_lines(&body, "TEL");
            assert_eq!(tel.len(), 1, "{body}");
            let tel = &tel[0];
            assert!(
                !tel.contains("tel:"),
                "3.0 TEL must be a plain number: {tel}"
            );
            assert!(!tel.to_ascii_uppercase().contains("VALUE=URI"), "{tel}");
            assert!(!tel.contains('"'), "3.0 has no quoted TYPE lists: {tel}");
            assert!(tel.ends_with(":+1-555-555-5555"), "{tel}");
            let up = tel.to_ascii_uppercase();
            assert!(up.contains("VOICE") && up.contains("HOME"), "{tel}");
            let email = &prop_lines(&body, "EMAIL")[0];
            assert!(
                !email.to_ascii_uppercase().contains("PREF=1"),
                "3.0 uses TYPE=pref: {email}"
            );
            assert!(
                email.to_ascii_uppercase().contains("PREF"),
                "preference must be kept: {email}"
            );
            assert_eq!(
                prop_values(&body, "ADR"),
                [";;123 Main St;Springfield;IL;62701;USA"]
            );
        },
    )
    .await;
}

fn addressbook_multiget_version(path: &str, version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<C:addressbook-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">
    <D:prop><D:getetag/><C:address-data content-type="text/vcard" version="{version}"/></D:prop>
    <D:href>{path}</D:href>
</C:addressbook-multiget>"#
    )
}

/// RFC 6352 negotiation: a client asking for 4.0 gets the stored 4.0 card, untouched.
#[tokio::test(flavor = "multi_thread")]
async fn v4_on_request() {
    let env = env().await;
    let user = env.new_user().await;
    let original = card4("neg", "TEL;VALUE=uri;TYPE=cell:tel:+1-555-0100\r\n");
    let path = remote_card(&user, "neg", &original).await;
    let col = user.col_path(&user.contacts());
    let ms = user
        .dav
        .report(&col, "1", &addressbook_multiget_version(&path, "3.0"))
        .await
        .multistatus();
    let v3 = ms
        .expect_response(&path)
        .expect_prop(NS_CARDDAV, "address-data")
        .text
        .clone();
    assert_eq!(prop_values(&v3, "VERSION"), ["3.0"]);
    known_bug(
        "address-data version negotiation is ignored (always 3.0)",
        async {
            let ms = user
                .dav
                .report(&col, "1", &addressbook_multiget_version(&path, "4.0"))
                .await
                .multistatus();
            let r = ms.expect_response(&path);
            let v4 = &r.expect_prop(NS_CARDDAV, "address-data").text;
            assert_eq!(prop_values(v4, "VERSION"), ["4.0"]);
            assert_eq!(
                prop_lines(v4, "TEL"),
                ["TEL;VALUE=uri;TYPE=cell:tel:+1-555-0100"]
            );
            // Different representations, different ETags.
            let etag3 = fetch(&user, &path).await.0;
            assert_ne!(&r.expect_prop(NS_DAV, "getetag").text, &etag3);
        },
    )
    .await;
}

/// GET with `Accept: text/vcard; version=4.0` returns 4.0.
#[tokio::test(flavor = "multi_thread")]
async fn v4_on_request_via_accept() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(&user, "acc", &card4("acc", "")).await;
    known_bug(
        "address-data version negotiation is ignored (always 3.0)",
        async {
            let resp = user
                .dav
                .request("GET", &path)
                .header("Accept", "text/vcard; version=4.0")
                .send()
                .await;
            resp.expect_status(200);
            assert_eq!(prop_values(&resp.body, "VERSION"), ["4.0"]);
            let resp = user
                .dav
                .request("GET", &path)
                .header("Accept", "text/vcard; version=3.0")
                .send()
                .await;
            assert_eq!(prop_values(&resp.body, "VERSION"), ["3.0"]);
            let resp = user.dav.get(&path).await;
            assert_eq!(prop_values(&resp.body, "VERSION"), ["3.0"]);
        },
    )
    .await;
}

/// Address books advertise both versions (3.0 first: it is the default).
#[tokio::test(flavor = "multi_thread")]
async fn supported_address_data() {
    let env = env().await;
    let user = env.new_user().await;
    let path = user.col_path(&user.contacts());
    let ms = user
        .dav
        .propfind_props(&path, "0", &[(NS_CARDDAV, "supported-address-data")])
        .await
        .multistatus();
    known_bug("supported-address-data is not reported", async {
        let p = ms
            .expect_response(&path)
            .expect_prop(NS_CARDDAV, "supported-address-data");
        assert_eq!(p.child_attr_values("version"), ["3.0", "4.0"]);
    })
    .await;
}

/// Cards PUT by a client are stored as sent (no silent version conversion on write).
#[tokio::test(flavor = "multi_thread")]
async fn put_stored_as_sent() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.contacts();
    put_ok(
        &user,
        &user.item_path(&col, "three.vcf"),
        &simple_vcard("put-v3", "Three"),
    )
    .await;
    put_ok(
        &user,
        &user.item_path(&col, "four.vcf"),
        &card4("put-v4", "NOTE:four\r\n"),
    )
    .await;
    for (uid, version) in [("put-v3", "3.0"), ("put-v4", "4.0")] {
        let item = eventually("pushed", SYNC_TIMEOUT, || async {
            user.session
                .live_items(&col)
                .await
                .ok()?
                .into_iter()
                .find(|i| i.name.as_deref() == Some(uid))
        })
        .await;
        assert_eq!(
            prop_values(&item.content, "VERSION"),
            [version],
            "{}",
            item.content
        );
    }
    // And the 4.0 one is served as 3.0 by default.
    let (_, body) = fetch(&user, &user.item_path(&col, "four.vcf")).await;
    assert_eq!(prop_values(&body, "VERSION"), ["3.0"]);
    assert_eq!(prop_values(&body, "NOTE"), ["four"]);
}

/// addressbook-query filters see the card's data regardless of stored version.
#[tokio::test(flavor = "multi_thread")]
async fn query_matches_v4_cards() {
    let env = env().await;
    let user = env.new_user().await;
    let path = remote_card(&user, "q4", &card4("q4", "NICKNAME:janey\r\n")).await;
    let body = addressbook_query_etag(
        &[
            r#"<C:prop-filter name="NICKNAME"><C:text-match collation="i;unicode-casemap" match-type="equals">janey</C:text-match></C:prop-filter>"#,
        ],
        None,
    );
    let ms = user
        .dav
        .report(&user.col_path(&user.contacts()), "1", &body)
        .await
        .multistatus();
    assert_eq!(ms.hrefs(), [etesync_dav_tests::dav::normalize_href(&path)]);
}
