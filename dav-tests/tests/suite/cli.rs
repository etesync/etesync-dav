//! The `etesync-dav manage` command line, which packagers' docs and users' scripts rely on.

use etesync_dav_tests::*;

/// `manage add` prints the generated DAV password; `get` returns the same one; `list` lists the
/// user; `del` removes access.
#[tokio::test(flavor = "multi_thread")]
async fn manage_add_get_list_del() {
    let env = env().await;
    let inst = env.instance().await;
    let (username, password, _) = env.etebase_user().await;
    let out = inst
        .manage(&["add", &username, "--password", &password])
        .await
        .unwrap();
    assert!(out.contains(&format!("User: {username}")), "{out}");
    let dav_password = etesync_dav_tests::env::parse_password(&out).expect("password printed");
    assert_eq!(dav_password.len(), 16);
    assert!(dav_password.chars().all(|c| c.is_ascii_alphanumeric()));

    let got = inst.manage(&["get", &username]).await.unwrap();
    assert_eq!(
        etesync_dav_tests::env::parse_password(&got).as_deref(),
        Some(dav_password.as_str())
    );

    let list = inst.manage(&["list"]).await.unwrap();
    assert!(list.lines().any(|l| l.trim() == username), "{list}");

    let dav = Dav::new(&inst.url, Some((&username, &dav_password)));
    let home = format!("/{username}/");
    assert_eq!(
        dav.propfind_props(&home, "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        207
    );

    inst.manage(&["del", &username]).await.unwrap();
    let list = inst.manage(&["list"]).await.unwrap();
    assert!(!list.lines().any(|l| l.trim() == username), "{list}");
    assert_eq!(
        dav.propfind_props(&home, "0", &[(NS_DAV, "resourcetype")])
            .await
            .status,
        401
    );
}

/// Adding an existing user fails and keeps the existing password.
#[tokio::test(flavor = "multi_thread")]
async fn manage_add_existing_fails() {
    let env = env().await;
    let user = env.new_user().await;
    let (ok, _, _) = user
        .instance
        .manage_raw(&["add", &user.username, "--password", &user.password])
        .await;
    assert!(!ok, "adding an existing user must fail");
    let got = user
        .instance
        .manage(&["get", &user.username])
        .await
        .unwrap();
    assert_eq!(
        etesync_dav_tests::env::parse_password(&got).as_deref(),
        Some(user.dav_password.as_str())
    );
}

/// A wrong etebase password fails and leaves no half-added user behind.
#[tokio::test(flavor = "multi_thread")]
async fn manage_add_wrong_password_fails_cleanly() {
    let env = env().await;
    let inst = env.instance().await;
    let (username, _, _) = env.etebase_user().await;
    let (ok, _, _) = inst
        .manage_raw(&["add", &username, "--password", "definitely-wrong"])
        .await;
    assert!(!ok);
    let list = inst.manage(&["list"]).await.unwrap();
    assert!(!list.contains(&username), "{list}");
}

/// Usernames with a colon can't work with Basic auth / htpasswd and are rejected.
#[tokio::test(flavor = "multi_thread")]
async fn manage_rejects_colon_in_username() {
    let env = env().await;
    let inst = env.instance().await;
    let (ok, _, _) = inst
        .manage_raw(&["add", "bad:name", "--password", "x"])
        .await;
    assert!(!ok);
}

/// `get`/`del` of an unknown user fail.
#[tokio::test(flavor = "multi_thread")]
async fn manage_unknown_user_fails() {
    let env = env().await;
    let inst = env.instance().await;
    assert!(!inst.manage_raw(&["get", "nobody_at_all"]).await.0);
    assert!(!inst.manage_raw(&["del", "nobody_at_all"]).await.0);
}

/// A new (empty) account gets the default collections; an account with data gets none added.
#[tokio::test(flavor = "multi_thread")]
async fn default_collections_only_for_empty_accounts() {
    let env = env().await;
    let fresh = env.new_user().await;
    let mut names: Vec<_> = fresh
        .collections
        .iter()
        .filter_map(|c| c.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, ["My Calendar", "My Contacts", "My Tasks"]);

    let existing = env
        .user()
        .await
        .collection(NewCollection::calendar("Mine"))
        .build()
        .await;
    let names: Vec<_> = existing
        .collections
        .iter()
        .filter_map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["Mine"]);
}

/// The DAV password survives a server restart and is stable across `get` calls.
#[tokio::test(flavor = "multi_thread")]
async fn password_stable_across_restart() {
    let env = env().await;
    let user = env.new_user().await;
    user.instance.restart().await;
    let got = user
        .instance
        .manage(&["get", &user.username])
        .await
        .unwrap();
    assert_eq!(
        etesync_dav_tests::env::parse_password(&got).as_deref(),
        Some(user.dav_password.as_str())
    );
    user.wait_synced().await;
}

/// `--version` works.
#[tokio::test(flavor = "multi_thread")]
async fn version_flag() {
    let env = env().await;
    let inst = env.instance().await;
    let out = tokio::process::Command::from(inst.dav_command(&["--version"]))
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.to_lowercase().contains("etesync"), "{text}");
}

/// Unknown command-line options are an error (not silently ignored), so a mistyped option in a
/// service file is noticed.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_option_is_an_error() {
    let env = env().await;
    let inst = env.instance().await;
    let out = tokio::process::Command::from(inst.dav_command(&["--no-such-option"]))
        .output()
        .await
        .unwrap();
    assert!(!out.status.success(), "accepted an unknown option");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--no-such-option"), "{err}");
}
