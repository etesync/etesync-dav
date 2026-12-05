//! Configuration documented in the README: environment variables, CLI flags, HTTPS, proxies,
//! self-signed etebase servers and default locations.

use std::time::Duration;

use etesync_dav_tests::proxy::CountingProxy;
use etesync_dav_tests::*;

use crate::common::*;

async fn propfind_ok(dav: &Dav, user: &TestUser) {
    let resp = dav
        .propfind_props(&user.home(), "0", &[(NS_DAV, "resourcetype")])
        .await;
    assert_eq!(resp.status, 207, "{}", resp.body);
}

/// `ETESYNC_SERVER_HOSTS` with several addresses (IPv4 and IPv6) listens on all of them.
#[tokio::test(flavor = "multi_thread")]
async fn server_hosts_multiple_addresses() {
    let env = env().await;
    let user = env.new_user().await;
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        eprintln!("[dav-tests] SKIP: no IPv6 loopback");
        return;
    }
    let p2 = etesync_dav_tests::process::free_port();
    user.instance.set_env(
        "ETESYNC_SERVER_HOSTS",
        Some(&format!("127.0.0.1:{},[::1]:{p2}", user.instance.port)),
    );
    user.instance.restart().await;
    propfind_ok(&user.dav, &user).await;
    let v6 = Dav::new(
        &format!("http://[::1]:{p2}"),
        Some((&user.username, &user.dav_password)),
    );
    eventually("IPv6 listener", Duration::from_secs(10), || async {
        let r = v6.request("OPTIONS", "/").try_send().await.ok()?;
        (r.status == 200).then_some(())
    })
    .await;
    propfind_ok(&v6, &user).await;
}

/// `ETESYNC_NO_WEBUI` disables the management UI; DAV keeps working.
#[tokio::test(flavor = "multi_thread")]
async fn no_webui() {
    let env = env().await;
    let user = env.new_user().await;
    user.instance.set_env("ETESYNC_NO_WEBUI", Some("1"));
    user.instance.restart().await;
    let resp = user.instance.anonymous().get("/.web/login/").await;
    assert!(
        resp.status != 200 || !resp.body.contains("csrf_token"),
        "web UI still served: {}",
        resp.status
    );
    propfind_ok(&user.dav, &user).await;
}

/// `ETESYNC_LOGFILE` sends the log to a file; `-D` enables debug logging.
#[tokio::test(flavor = "multi_thread")]
async fn logfile_and_debug_flag() {
    let env = env().await;
    let user = env.new_user().await;
    let logfile = user.instance.data_dir.parent().unwrap().join("custom.log");
    user.instance
        .set_env("ETESYNC_LOGFILE", Some(logfile.to_str().unwrap()));
    user.instance.set_args(&["-D"]);
    user.instance.restart().await;
    propfind_ok(&user.dav, &user).await;
    let log = eventually("log written", Duration::from_secs(10), || async {
        std::fs::read_to_string(&logfile)
            .ok()
            .filter(|l| !l.trim().is_empty())
    })
    .await;
    assert!(
        log.to_ascii_lowercase().contains("debug"),
        "debug output expected with -D:\n{log}"
    );
}

/// `manage add` prompts for the password when `--password` isn't given (Docker's documented
/// `docker run -it … manage add USERNAME`).
#[tokio::test(flavor = "multi_thread")]
async fn manage_add_prompts_for_password() {
    use tokio::io::AsyncWriteExt;
    let env = env().await;
    let inst = env.instance().await;
    let (username, password, _) = env.etebase_user().await;
    let mut cmd = tokio::process::Command::from(inst.dav_command(&["manage", "add", &username]));
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{password}\n").as_bytes())
        .await
        .unwrap();
    let out = child.wait_with_output().await.unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        etesync_dav_tests::env::parse_password(&stdout).is_some(),
        "{stdout}"
    );
}

/// `ETESYNC_DAV_URL` sets the base of the collection links in the web UI.
#[tokio::test(flavor = "multi_thread")]
async fn dav_url_in_web_ui() {
    let env = env().await;
    let user = env.new_user().await;
    user.instance
        .set_env("ETESYNC_DAV_URL", Some("https://dav.example.com/"));
    user.instance.restart().await;
    user.wait_synced().await;
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();
    let base = &user.instance.url;
    let page = client
        .get(format!("{base}/.web/login/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let i = page.find("csrf_token").unwrap();
    let v = page[i..].find("value=\"").unwrap() + i + 7;
    let token = page[v..page[v..].find('"').unwrap() + v].to_owned();
    client
        .post(format!("{base}/.web/login/"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!(
            "csrf_token={token}&username={}&login_password={}",
            user.username, user.password
        ))
        .send()
        .await
        .unwrap();
    let page = client
        .get(format!("{base}/.web/user/{}", user.username))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let expected = format!(
        "https://dav.example.com/{}/{}/",
        user.username,
        user.calendar()
    );
    assert!(
        page.contains(&expected),
        "collection link with ETESYNC_DAV_URL missing ({expected})"
    );
}

/// `certgen` + restart serves DAV over HTTPS, with a certificate Apple's clients accept: valid at
/// most 825 days, `serverAuth` extended key usage, `localhost` in the subjectAltName.
#[tokio::test(flavor = "multi_thread")]
async fn https_with_generated_certificate() {
    let env = env().await;
    let user = env.new_user().await;
    // On Linux trusting the certificate isn't possible (exit status may be non-zero); the files
    // are what matters here.
    let _ = tokio::process::Command::from(user.instance.dav_command(&["certgen"]))
        .output()
        .await
        .unwrap();
    let cert_path = user.instance.data_dir.join("etesync.crt");
    let pem = std::fs::read(&cert_path).expect("certificate generated");
    user.instance.restart().await;
    let cert = reqwest::Certificate::from_pem(&pem).unwrap();
    let client = reqwest::Client::builder()
        .add_root_certificate(cert)
        .build()
        .unwrap();
    let resp = client
        .request(
            reqwest::Method::from_bytes(b"PROPFIND").unwrap(),
            format!(
                "https://localhost:{}/{}/",
                user.instance.port, user.username
            ),
        )
        .basic_auth(&user.username, Some(&user.dav_password))
        .header("Depth", "0")
        .send()
        .await
        .expect("HTTPS request");
    assert_eq!(resp.status().as_u16(), 207);

    let (_, parsed) = x509_parser::pem::parse_x509_pem(&pem).unwrap();
    let x509 = parsed.parse_x509().unwrap();
    let validity = x509.validity();
    let days = (validity.not_after.timestamp() - validity.not_before.timestamp()) / 86400;
    let has_server_auth = x509
        .extended_key_usage()
        .ok()
        .flatten()
        .is_some_and(|e| e.value.server_auth);
    let san_localhost = x509
        .subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|s| {
            s.value.general_names.iter().any(|n| {
                matches!(
                    n,
                    x509_parser::extensions::GeneralName::DNSName("localhost")
                )
            })
        });
    assert!(san_localhost, "subjectAltName must contain localhost");
    legacy_bug("generated certificate is valid for 10 years and lacks the serverAuth EKU (rejected by macOS/iOS)", async {
        assert!(days <= 825, "certificate valid for {days} days");
        assert!(has_server_auth, "certificate lacks the serverAuth extended key usage");
    })
    .await;
}

/// A self-hosted etebase server with a self-signed certificate works when its certificate is
/// given with `SSL_CERT_FILE` / `REQUESTS_CA_BUNDLE`, or with verification disabled
/// (`REQUESTS_CA_BUNDLE=''`), and is refused otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn self_signed_etebase_server() {
    let env = env().await;
    let (tls_url, cert) = env.tls_etebase().await;
    let cert = cert.to_str().unwrap().to_owned();
    // (description, CA environment variable, expected to connect)
    type Case<'a> = (&'a str, Option<(&'a str, &'a str)>, bool);
    let cases: [Case; 4] = [
        ("no CA configured", None, false),
        (
            "SSL_CERT_FILE",
            Some(("SSL_CERT_FILE", cert.as_str())),
            true,
        ),
        (
            "REQUESTS_CA_BUNDLE",
            Some(("REQUESTS_CA_BUNDLE", cert.as_str())),
            true,
        ),
        (
            "verification disabled",
            Some(("REQUESTS_CA_BUNDLE", "")),
            true,
        ),
    ];
    let mut failures = Vec::new();
    for (what, var, should_work) in cases {
        let inst = env.instance().await;
        inst.set_env("ETESYNC_URL", Some(&tls_url));
        if let Some((k, v)) = var {
            inst.set_env(k, Some(v));
        }
        let (username, password, _) = env.etebase_user().await;
        let (ok, out, err) = inst
            .manage_raw(&["add", &username, "--password", &password])
            .await;
        if ok != should_work {
            failures.push(format!(
                "{what}: manage add success={ok}, expected {should_work}\n{out}\n{err}"
            ));
        }
    }
    legacy_bug(
        "REQUESTS_CA_BUNDLE / CURL_CA_BUNDLE (documented) aren't honoured by the etebase client",
        async {
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        },
    )
    .await;
}

/// Requests to the etebase server go through `HTTP_PROXY`.
#[tokio::test(flavor = "multi_thread")]
async fn http_proxy_is_used() {
    let env = env().await;
    let proxy = CountingProxy::start().await;
    let inst = env.instance().await;
    for var in ["HTTP_PROXY", "http_proxy"] {
        inst.set_env(var, Some(&proxy.url));
    }
    inst.set_env("NO_PROXY", Some(""));
    inst.set_env("no_proxy", Some(""));
    inst.restart().await;
    let user = inst.new_user().await;
    put_ok(
        &user,
        &user.item_path(&user.calendar(), "p.ics"),
        &simple_event("proxied", "Via proxy"),
    )
    .await;
    eventually("pushed via proxy", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&user.calendar())
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("proxied"))
    })
    .await;
    assert!(proxy.requests() > 0, "no requests went through HTTP_PROXY");
}

/// Without `ETESYNC_DATA_DIR`, data goes to the platform data directory (as appdirs computes it:
/// `$XDG_DATA_HOME/etesync-dav` on Linux), so existing installs are found.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn default_data_dir_location() {
    let env = env().await;
    let inst = env.instance().await;
    let xdg = inst.data_dir.parent().unwrap().join("xdg-data");
    let mut cmd = inst.dav_command(&["manage", "list"]);
    cmd.env_remove("ETESYNC_DATA_DIR")
        .env("XDG_DATA_HOME", &xdg)
        .env("HOME", inst.data_dir.parent().unwrap());
    let out = tokio::process::Command::from(cmd).output().await.unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        xdg.join("etesync-dav").join("htpaswd").exists(),
        "expected the data dir under $XDG_DATA_HOME/etesync-dav"
    );
}

/// `--legacy` (EteSync 1.0) gives a clear error now that it's unsupported.
#[tokio::test(flavor = "multi_thread")]
async fn legacy_flag_explained() {
    if skip_on(Target::Legacy, "legacy still has the --legacy code path") {
        return;
    }
    let env = env().await;
    let inst = env.instance().await;
    let (ok, out, err) = inst
        .manage_raw(&["add", "someone", "--legacy", "--password", "x"])
        .await;
    assert!(!ok);
    assert!(
        format!("{out}{err}").contains("no longer supported"),
        "{out}{err}"
    );
}

/// While the etebase server is unreachable, DAV keeps working from the cache: reads are served
/// and writes are accepted (and pushed later).
#[tokio::test(flavor = "multi_thread")]
async fn requests_work_while_server_unreachable() {
    let env = env().await;
    let user = env.new_user().await;
    let cal = user.calendar();
    put_ok(
        &user,
        &user.item_path(&cal, "before.ics"),
        &simple_event("before-offline", "Before"),
    )
    .await;
    for var in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
    ] {
        user.instance.set_env(var, Some("http://127.0.0.1:9"));
    }
    user.instance.set_env("NO_PROXY", Some(""));
    user.instance.restart().await;
    legacy_bug("the first request after a failed background sync fails with 500 (the sync error is re-raised)", async {
        let resp = user.dav.propfind_props(&user.col_path(&cal), "1", &[(NS_DAV, "getetag")]).await;
        assert_eq!(resp.status, 207, "{}", resp.body);
        let resp = user.dav.put(&user.item_path(&cal, "offline.ics"), &simple_event("while-offline", "Offline")).await;
        assert!(resp.status == 201 || resp.status == 204, "{} {}", resp.status, resp.body);
        assert_eq!(list_items(&user, &cal).await.len(), 2);
    })
    .await;
}
