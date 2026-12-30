//! State that must survive restarts: data, hrefs, ETags and changes not yet pushed.

use etesync_dav_tests::*;

use crate::common::*;

/// Items, client-chosen hrefs and ETags survive a restart.
#[tokio::test(flavor = "multi_thread")]
async fn data_survives_restart() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let path = user.item_path(&col, "my-client-chose-this.ics");
    put_ok(&user, &path, &simple_event("persist-1", "Persist")).await;
    let remote_uid = user
        .session
        .create_item(&col, "persist-remote", &simple_event("persist-remote", "R"))
        .await
        .unwrap();
    let remote_path = user.item_path(&col, &format!("{remote_uid}.ics"));
    wait_and_fetch(&user, &remote_path).await;
    eventually("pushed", SYNC_TIMEOUT, || async {
        user.session
            .live_items(&col)
            .await
            .ok()?
            .into_iter()
            .find(|i| i.name.as_deref() == Some("persist-1"))
    })
    .await;
    let before = (fetch(&user, &path).await, fetch(&user, &remote_path).await);

    user.instance.restart().await;
    user.wait_synced().await;
    let mut hrefs = list_items(&user, &col).await;
    hrefs.sort();
    let mut want = vec![path.clone(), remote_path.clone()];
    want.sort();
    assert_eq!(hrefs, want);
    let after = (fetch(&user, &path).await, fetch(&user, &remote_path).await);
    assert_eq!(before.0.0, after.0.0, "ETag changed across restart");
    assert_eq!(before.1.0, after.1.0, "ETag changed across restart");
}

/// A change accepted over DAV is never lost, even if the server is killed right after.
#[tokio::test(flavor = "multi_thread")]
async fn accepted_changes_are_not_lost_on_restart() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    for i in 0..5 {
        put_ok(
            &user,
            &user.item_path(&col, &format!("k{i}.ics")),
            &simple_event(&format!("killed-{i}"), "K"),
        )
        .await;
    }
    user.instance.restart().await;
    user.wait_synced().await;
    eventually(
        "all accepted changes on the server",
        SYNC_TIMEOUT,
        || async { (user.session.live_items(&col).await.ok()?.len() == 5).then_some(()) },
    )
    .await;
    assert_eq!(list_items(&user, &col).await.len(), 5);
}

/// Changes made on the server while etesync-dav was down are picked up after it starts.
#[tokio::test(flavor = "multi_thread")]
async fn remote_changes_while_down() {
    let env = env().await;
    let user = env.new_user().await;
    let col = user.calendar();
    let inst = user.instance.clone();
    user.session
        .create_item(&col, "while-down", &simple_event("while-down", "W"))
        .await
        .unwrap();
    inst.restart().await;
    eventually(
        "remote item visible after restart",
        SYNC_TIMEOUT,
        || async { (list_items(&user, &col).await.len() == 1).then_some(()) },
    )
    .await;
}
