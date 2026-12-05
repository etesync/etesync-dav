use etesync_dav_tests::*;

#[tokio::test(flavor = "multi_thread")]
async fn home_lists_default_collections() {
    let env = env().await;
    let user = env.new_user().await;
    let ms = user
        .dav
        .propfind_props(
            &user.home(),
            "1",
            &[(NS_DAV, "resourcetype"), (NS_DAV, "displayname")],
        )
        .await
        .multistatus();
    let mut names: Vec<_> = ms
        .responses
        .iter()
        .filter_map(|r| r.prop(NS_DAV, "displayname").map(|p| p.text.clone()))
        .filter(|n| !n.is_empty())
        .collect();
    names.sort();
    assert_eq!(names, ["My Calendar", "My Contacts", "My Tasks"]);
}
