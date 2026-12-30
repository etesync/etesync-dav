//! Direct access to the etebase server, acting as "another device".
//!
//! Used to set up state the DAV layer must pick up (collections, items, shares) and to verify
//! that changes made over DAV really reach the server. The etebase crate is blocking, so every
//! public function here is async and runs the work on the blocking pool.

use anyhow::{Context, Result, anyhow};
use etebase::{Account, Client, CollectionAccessLevel, FetchOptions, ItemMetadata, User};

pub const COL_TYPE_CALENDAR: &str = "etebase.vevent";
pub const COL_TYPE_TASKS: &str = "etebase.vtodo";
pub const COL_TYPE_CONTACTS: &str = "etebase.vcard";

/// A collection as stored on the server.
#[derive(Clone, Debug)]
pub struct RemoteCollection {
    pub uid: String,
    pub col_type: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub color: Option<String>,
    pub access_level: CollectionAccessLevel,
    pub deleted: bool,
    /// The full decoded meta, including keys the typed `ItemMetadata` doesn't know about.
    pub raw_meta: rmpv::Value,
}

/// An item as stored on the server.
#[derive(Clone, Debug)]
pub struct RemoteItem {
    pub uid: String,
    /// `meta.name`: the vobject UID of the content.
    pub name: Option<String>,
    pub content: String,
    pub deleted: bool,
    pub etag: String,
}

/// A logged-in etebase session, stored as a string so it is cheap to move across threads.
#[derive(Clone, Debug)]
pub struct Session {
    pub server_url: String,
    pub username: String,
    pub stored: String,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .context("blocking task panicked")?
}

fn client(server_url: &str) -> Result<Client> {
    Ok(Client::new("etesync-dav-tests", server_url)?)
}

fn restore(session: &Session) -> Result<Account> {
    Ok(Account::restore(
        client(&session.server_url)?,
        &session.stored,
        None,
    )?)
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub async fn signup(server_url: &str, username: &str, password: &str) -> Result<Session> {
    let (server_url, username, password) = (
        server_url.to_owned(),
        username.to_owned(),
        password.to_owned(),
    );
    blocking(move || {
        let user = User::new(&username, &format!("{username}@example.com"));
        let account = Account::signup(client(&server_url)?, &user, &password)
            .with_context(|| format!("signing up {username}"))?;
        Ok(Session {
            server_url,
            username,
            stored: account.save(None)?,
        })
    })
    .await
}

#[derive(Clone, Debug, Default)]
pub struct NewCollection {
    pub col_type: String,
    pub name: String,
    pub description: Option<String>,
    pub color: Option<String>,
}

impl NewCollection {
    pub fn new(col_type: &str, name: &str) -> Self {
        NewCollection {
            col_type: col_type.into(),
            name: name.into(),
            ..Default::default()
        }
    }
    pub fn calendar(name: &str) -> Self {
        Self::new(COL_TYPE_CALENDAR, name)
    }
    pub fn tasks(name: &str) -> Self {
        Self::new(COL_TYPE_TASKS, name)
    }
    pub fn contacts(name: &str) -> Self {
        Self::new(COL_TYPE_CONTACTS, name)
    }
    pub fn description(mut self, d: &str) -> Self {
        self.description = Some(d.into());
        self
    }
    pub fn color(mut self, c: &str) -> Self {
        self.color = Some(c.into());
        self
    }
}

impl Session {
    pub async fn create_collection(&self, spec: NewCollection) -> Result<String> {
        let session = self.clone();
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let mut meta = ItemMetadata::new();
            meta.set_name(Some(spec.name))
                .set_mtime(Some(now_millis()))
                .set_description(spec.description)
                .set_color(spec.color);
            let col = col_mgr.create(&spec.col_type, &meta, b"")?;
            col_mgr.upload(&col, None)?;
            Ok(col.uid().to_owned())
        })
        .await
    }

    /// All collections of the DAV-relevant types, including deleted ones.
    pub async fn list_collections(&self) -> Result<Vec<RemoteCollection>> {
        let session = self.clone();
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let mut out = Vec::new();
            let mut stoken: Option<String> = None;
            loop {
                let opts = FetchOptions::new().stoken(stoken.as_deref());
                let list = col_mgr.list_multi(
                    [COL_TYPE_CALENDAR, COL_TYPE_TASKS, COL_TYPE_CONTACTS],
                    Some(&opts),
                )?;
                for col in list.data() {
                    let meta = col.meta()?;
                    out.push(RemoteCollection {
                        uid: col.uid().to_owned(),
                        col_type: col.collection_type()?,
                        name: meta.name().map(str::to_owned),
                        description: meta.description().map(str::to_owned),
                        color: meta.color().map(str::to_owned),
                        access_level: col.access_level(),
                        deleted: col.is_deleted(),
                        raw_meta: rmpv::decode::read_value(&mut col.meta_raw()?.as_slice())?,
                    });
                }
                stoken = list.stoken().map(str::to_owned);
                if list.done() {
                    break;
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn collection(&self, uid: &str) -> Result<RemoteCollection> {
        self.list_collections()
            .await?
            .into_iter()
            .find(|c| c.uid == uid)
            .ok_or_else(|| anyhow!("collection {uid} not found on server"))
    }

    pub async fn update_collection_meta(
        &self,
        col_uid: &str,
        f: impl FnOnce(&mut ItemMetadata) + Send + 'static,
    ) -> Result<()> {
        let (session, col_uid) = (self.clone(), col_uid.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let mut col = col_mgr.fetch(&col_uid, None)?;
            let mut meta = col.meta()?;
            f(&mut meta);
            meta.set_mtime(Some(now_millis()));
            col.set_meta(&meta)?;
            col_mgr.upload(&col, None)?;
            Ok(())
        })
        .await
    }

    pub async fn delete_collection(&self, col_uid: &str) -> Result<()> {
        let (session, col_uid) = (self.clone(), col_uid.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let mut col = col_mgr.fetch(&col_uid, None)?;
            col.delete()?;
            col_mgr.upload(&col, None)?;
            Ok(())
        })
        .await
    }

    /// All items in a collection, including deleted ones.
    pub async fn list_items(&self, col_uid: &str) -> Result<Vec<RemoteItem>> {
        let (session, col_uid) = (self.clone(), col_uid.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let col = col_mgr.fetch(&col_uid, None)?;
            let item_mgr = col_mgr.item_manager(&col)?;
            let mut out = Vec::new();
            let mut stoken: Option<String> = None;
            loop {
                let opts = FetchOptions::new().stoken(stoken.as_deref());
                let list = item_mgr.list(Some(&opts))?;
                for item in list.data() {
                    out.push(RemoteItem {
                        uid: item.uid().to_owned(),
                        name: item.meta()?.name().map(str::to_owned),
                        content: String::from_utf8_lossy(&item.content()?).into_owned(),
                        deleted: item.is_deleted(),
                        etag: item.etag().to_owned(),
                    });
                }
                stoken = list.stoken().map(str::to_owned);
                if list.done() {
                    break;
                }
            }
            Ok(out)
        })
        .await
    }

    /// Live (non-deleted) items, keyed by their vobject UID (`meta.name`).
    pub async fn live_items(&self, col_uid: &str) -> Result<Vec<RemoteItem>> {
        Ok(self
            .list_items(col_uid)
            .await?
            .into_iter()
            .filter(|i| !i.deleted)
            .collect())
    }

    /// Create an item the way the EteSync apps do: meta `{name: <vobject UID>, mtime}`.
    pub async fn create_item(
        &self,
        col_uid: &str,
        vobject_uid: &str,
        content: &str,
    ) -> Result<String> {
        let (session, col_uid, name, content) = (
            self.clone(),
            col_uid.to_owned(),
            vobject_uid.to_owned(),
            content.to_owned(),
        );
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let col = col_mgr.fetch(&col_uid, None)?;
            let item_mgr = col_mgr.item_manager(&col)?;
            let mut meta = ItemMetadata::new();
            meta.set_name(Some(name)).set_mtime(Some(now_millis()));
            let item = item_mgr.create(&meta, content.as_bytes())?;
            item_mgr.batch([&item].into_iter(), None)?;
            Ok(item.uid().to_owned())
        })
        .await
    }

    /// Create an item whose meta has no `name` (as buggy/foreign clients may write).
    pub async fn create_item_without_name(&self, col_uid: &str, content: &str) -> Result<String> {
        let (session, col_uid, content) = (self.clone(), col_uid.to_owned(), content.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let col = col_mgr.fetch(&col_uid, None)?;
            let item_mgr = col_mgr.item_manager(&col)?;
            let mut meta = ItemMetadata::new();
            meta.set_mtime(Some(now_millis()));
            let item = item_mgr.create(&meta, content.as_bytes())?;
            item_mgr.batch([&item].into_iter(), None)?;
            Ok(item.uid().to_owned())
        })
        .await
    }

    /// Replace the content of the live item whose `meta.name` is `vobject_uid`.
    pub async fn update_item(&self, col_uid: &str, vobject_uid: &str, content: &str) -> Result<()> {
        self.modify_item(col_uid, vobject_uid, Some(content.to_owned()))
            .await
    }

    /// Delete the live item whose `meta.name` is `vobject_uid`.
    pub async fn delete_item(&self, col_uid: &str, vobject_uid: &str) -> Result<()> {
        self.modify_item(col_uid, vobject_uid, None).await
    }

    async fn modify_item(
        &self,
        col_uid: &str,
        vobject_uid: &str,
        content: Option<String>,
    ) -> Result<()> {
        let (session, col_uid, name) = (self.clone(), col_uid.to_owned(), vobject_uid.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let col = col_mgr.fetch(&col_uid, None)?;
            let item_mgr = col_mgr.item_manager(&col)?;
            let list = item_mgr.list(None)?;
            let mut item = list
                .data()
                .iter()
                .find(|i| {
                    !i.is_deleted()
                        && i.meta().ok().and_then(|m| m.name().map(str::to_owned))
                            == Some(name.clone())
                })
                .cloned()
                .ok_or_else(|| anyhow!("item {name} not found in {col_uid}"))?;
            match content {
                Some(content) => {
                    let mut meta = item.meta()?;
                    meta.set_mtime(Some(now_millis()));
                    item.set_meta(&meta)?;
                    item.set_content(content.as_bytes())?;
                }
                None => item.delete()?,
            }
            item_mgr.batch([&item].into_iter(), None)?;
            Ok(())
        })
        .await
    }

    /// Share `col_uid` with `other` at `access`, and have `other` accept the invitation.
    pub async fn share_collection(
        &self,
        col_uid: &str,
        other: &Session,
        access: CollectionAccessLevel,
    ) -> Result<()> {
        let (session, other, col_uid) = (self.clone(), other.clone(), col_uid.to_owned());
        blocking(move || {
            let account = restore(&session)?;
            let col_mgr = account.collection_manager()?;
            let col = col_mgr.fetch(&col_uid, None)?;
            let inv_mgr = account.invitation_manager()?;
            let profile = inv_mgr.fetch_user_profile(&other.username)?;
            inv_mgr.invite(&col, &other.username, profile.pubkey(), access)?;

            let other_account = restore(&other)?;
            let other_inv = other_account.invitation_manager()?;
            let incoming = other_inv.list_incoming(None)?;
            for inv in incoming.data() {
                if inv.collection() == col_uid {
                    other_inv.accept(inv)?;
                }
            }
            Ok(())
        })
        .await
    }
}

impl RemoteCollection {
    /// Look up a key in the raw meta map.
    pub fn raw_meta_get(&self, key: &str) -> Option<&rmpv::Value> {
        self.raw_meta
            .as_map()?
            .iter()
            .find(|(k, _)| k.as_str() == Some(key))
            .map(|(_, v)| v)
    }
}
