//! The [`Store`] implementation: the local cache plus per-user background sync.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::anyhow;
use async_trait::async_trait;
use etebase::{CollectionAccessLevel, ItemMetadata};
use etesync_dav_protocol::store::{
    Changes, CollectionInfo, CollectionKind, CollectionPatch, Item, NewCollection, Precondition,
    PutOutcome, Store, StoreError, StoreResult,
};
use tokio::sync::{Notify, watch};

use crate::accounts::Accounts;
use crate::config::SyncTiming;
use crate::db::{ColRow, Db, ItemRow};
use crate::worker::Worker;

const SYNC_TOKEN_PREFIX: &str = "http://etesync.com/ns/sync/";
const CONTENT_CACHE_MAX: usize = 50_000;

#[derive(Clone, Debug, Default)]
struct SyncState {
    generation: u64,
    running: bool,
    last_sync: Option<Instant>,
    last_error: Option<String>,
    /// A sync succeeded since startup.
    succeeded_once: bool,
}

struct UserEngine {
    /// Set when the account is removed: the sync loop exits.
    stopped: Arc<std::sync::atomic::AtomicBool>,
    user_id: i64,
    crypto: Worker,
    trigger: Arc<Notify>,
    state: watch::Receiver<SyncState>,
}

/// Decrypted collection metadata.
#[derive(Clone, Debug, Default)]
struct ColMeta {
    name: Option<String>,
    description: Option<String>,
    color: Option<String>,
    read_only: bool,
}

pub struct EtebaseStore {
    accounts: Arc<Accounts>,
    db: Arc<Db>,
    timing: SyncTiming,
    users: Mutex<HashMap<String, Arc<UserEngine>>>,
    content_cache: Mutex<HashMap<(i64, String), Arc<String>>>,
    meta_cache: Mutex<HashMap<(i64, u64), ColMeta>>,
}

fn kind_of(col_type: &str) -> Option<CollectionKind> {
    match col_type {
        "etebase.vevent" => Some(CollectionKind::Calendar),
        "etebase.vtodo" => Some(CollectionKind::Tasks),
        "etebase.vcard" => Some(CollectionKind::AddressBook),
        _ => None,
    }
}

fn col_type_of(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Calendar => "etebase.vevent",
        CollectionKind::Tasks => "etebase.vtodo",
        CollectionKind::AddressBook => "etebase.vcard",
    }
}

fn http_date(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.format("%a, %d %b %Y %H:%M:%S GMT").to_string())
}

fn blob_hash(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

fn internal(e: impl std::fmt::Display) -> StoreError {
    StoreError::internal(e)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Update keys of a msgpack meta map, keeping any keys we don't know about.
fn patch_meta(raw: &[u8], updates: &[(&str, Option<rmpv::Value>)]) -> anyhow::Result<Vec<u8>> {
    let mut value = if raw.is_empty() {
        rmpv::Value::Map(vec![])
    } else {
        rmpv::decode::read_value(&mut &raw[..])?
    };
    let map = match &mut value {
        rmpv::Value::Map(m) => m,
        _ => return Err(anyhow!("collection meta is not a map")),
    };
    for (key, v) in updates {
        map.retain(|(k, _)| k.as_str() != Some(key));
        if let Some(v) = v {
            map.push((rmpv::Value::from(*key), v.clone()));
        }
    }
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, &value)?;
    Ok(out)
}

impl EtebaseStore {
    pub fn new(accounts: Arc<Accounts>, timing: SyncTiming) -> anyhow::Result<Self> {
        let db = Arc::new(Db::open(&accounts.paths().cache_db)?);
        Ok(EtebaseStore {
            accounts,
            db,
            timing,
            users: Mutex::new(HashMap::new()),
            content_cache: Mutex::new(HashMap::new()),
            meta_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn accounts(&self) -> &Arc<Accounts> {
        &self.accounts
    }

    /// The engine for a user, starting it (and its background sync) on first use.
    fn engine(&self, user: &str) -> StoreResult<Arc<UserEngine>> {
        let mut users = self.users.lock().unwrap();
        if let Some(e) = users.get(user)
            && !e.stopped.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(e.clone());
        }
        let user_id = self.db.user_id(user).map_err(internal)?;
        let crypto = Worker::spawn("crypto", user, self.accounts.clone()).map_err(internal)?;
        let net = Arc::new(Worker::spawn("sync", user, self.accounts.clone()).map_err(internal)?);
        let trigger = Arc::new(Notify::new());
        let (state_tx, state_rx) = watch::channel(SyncState::default());
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine = Arc::new(UserEngine {
            stopped: stopped.clone(),
            user_id,
            crypto,
            trigger: trigger.clone(),
            state: state_rx,
        });
        users.insert(user.to_owned(), engine.clone());

        // Background sync loop.
        let db = self.db.clone();
        let legacy_db = self.accounts.paths().legacy_cache_db.clone();
        let interval = self.timing.interval;
        let username = user.to_owned();
        let accounts = self.accounts.clone();
        tokio::spawn(async move {
            loop {
                // The account was removed (from the web UI, or `manage del` meanwhile).
                let removed = {
                    let (a, u) = (accounts.clone(), username.clone());
                    !tokio::task::spawn_blocking(move || a.exists(&u).unwrap_or(true))
                        .await
                        .unwrap_or(true)
                };
                if removed || stopped.load(std::sync::atomic::Ordering::SeqCst) {
                    stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                    tracing::info!("stopped syncing {username} (account removed)");
                    return;
                }
                let db = db.clone();
                let legacy_db = legacy_db.clone();
                state_tx.send_modify(|s| s.running = true);
                tracing::info!("sync of {username} started");
                let started = Instant::now();
                let result = net
                    .run(move |ctx| crate::sync::sync(ctx, &db, user_id, &legacy_db))
                    .await;
                match &result {
                    Ok(stats) => tracing::info!(
                        "sync of {username} finished in {:.2}s: {} item(s) received, {} sent",
                        started.elapsed().as_secs_f64(),
                        stats.pulled,
                        stats.pushed
                    ),
                    Err(e) => tracing::warn!(
                        "sync of {username} failed after {:.2}s (retrying later): {e:#}",
                        started.elapsed().as_secs_f64()
                    ),
                }
                state_tx.send_modify(|s| {
                    s.running = false;
                    s.generation += 1;
                    s.last_sync = Some(Instant::now());
                    s.succeeded_once |= result.is_ok();
                    s.last_error = result.err().map(|e| e.to_string());
                });
                tokio::select! {
                    _ = trigger.notified() => {}
                    _ = tokio::time::sleep(interval) => {}
                }
            }
        });
        Ok(engine)
    }

    /// Start a user's background sync now (at startup and when an account is added), rather than
    /// on their first request, so their data is there when clients come.
    pub fn start(&self, user: &str) {
        if let Err(e) = self.engine(user) {
            tracing::warn!("can't start syncing {user}: {e}");
        }
    }

    /// Stop a removed account's background sync.
    pub fn stop(&self, user: &str) {
        if let Some(e) = self.users.lock().unwrap().remove(user) {
            e.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
            e.trigger.notify_one();
        }
    }

    /// Whether the user's data was synced at least once since startup (or is still being
    /// fetched for the first time), and the error of the last sync, if it failed.
    pub fn sync_status(&self, user: &str) -> StoreResult<(bool, Vec<String>, Option<String>)> {
        let pending = self.syncing_collections(user)?;
        let eng = self.engine(user)?;
        let state = eng.state.borrow().clone();
        Ok((state.generation > 0, pending, state.last_error))
    }

    /// Ask for a sync soon (after a local change).
    fn push_soon(&self, eng: &UserEngine) {
        eng.trigger.notify_one();
    }

    async fn wait_for_generation(&self, eng: &UserEngine, after: u64) {
        let mut rx = eng.state.clone();
        let _ = tokio::time::timeout(self.timing.request_wait, async {
            loop {
                {
                    let s = rx.borrow_and_update();
                    if s.generation > after && !s.running {
                        return;
                    }
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
    }

    /// Whether the user's collection list is known: a sync succeeded since startup, or there is
    /// cached data from before (which keeps being served when the server is unreachable).
    fn listed(&self, eng: &UserEngine) -> StoreResult<bool> {
        Ok(eng.state.borrow().succeeded_once
            || !self
                .db
                .collections(eng.user_id)
                .map_err(internal)?
                .is_empty())
    }

    /// Wait (syncing meanwhile) until `check` gives a value. Used for the collection list right
    /// after an account was added: one quick request, but without it clients would see an
    /// account without calendars or address books. Only if that takes longer than
    /// `initial_wait` (the server is unreachable) the answer is "unavailable, retry later".
    /// Items are never waited for: they are served as they arrive.
    async fn wait_initial<T>(
        &self,
        eng: &UserEngine,
        check: impl Fn() -> StoreResult<Option<T>>,
    ) -> StoreResult<T> {
        let deadline = tokio::time::Instant::now() + self.timing.initial_wait;
        let mut rx = eng.state.clone();
        loop {
            if let Some(v) = check()? {
                return Ok(v);
            }
            if !rx.borrow_and_update().running {
                eng.trigger.notify_one();
            }
            if tokio::time::timeout_at(deadline, rx.changed())
                .await
                .is_err()
            {
                return Err(StoreError::Unavailable {
                    message: "etesync-dav couldn't fetch the account's collection list from the EteSync server yet; please retry shortly.".into(),
                    retry_after: 10,
                });
            }
        }
    }

    /// Whether the user's collection list is known yet (see `listed`).
    pub fn has_collection_list(&self, user: &str) -> bool {
        self.engine(user)
            .and_then(|eng| self.listed(&eng))
            .unwrap_or(false)
    }

    /// The `dav_id`s of a user's collections still being fetched for the first time.
    pub fn syncing_collections(&self, user: &str) -> StoreResult<Vec<String>> {
        let eng = self.engine(user)?;
        Ok(self
            .db
            .collections(eng.user_id)
            .map_err(internal)?
            .into_iter()
            .filter(|c| !c.deleted && !c.pulled)
            .map(|c| c.dav_id)
            .collect())
    }

    fn live_col(&self, eng: &UserEngine, dav_id: &str) -> StoreResult<ColRow> {
        self.db
            .live_collection_by_dav_id(eng.user_id, dav_id)
            .map_err(internal)?
            .ok_or(StoreError::NotFound)
    }

    /// Decrypted metadata of collections (cached by blob content).
    async fn metas(&self, eng: &UserEngine, rows: &[ColRow]) -> StoreResult<Vec<ColMeta>> {
        let mut out: Vec<Option<ColMeta>> = Vec::with_capacity(rows.len());
        let mut todo: Vec<(usize, Vec<u8>)> = Vec::new();
        {
            let cache = self.meta_cache.lock().unwrap();
            for (i, r) in rows.iter().enumerate() {
                match cache.get(&(r.id, blob_hash(&r.cache))) {
                    Some(m) => out.push(Some(m.clone())),
                    None => {
                        out.push(None);
                        todo.push((i, r.cache.clone()));
                    }
                }
            }
        }
        if !todo.is_empty() {
            let blobs: Vec<Vec<u8>> = todo.iter().map(|(_, b)| b.clone()).collect();
            let metas = eng
                .crypto
                .run(move |ctx| {
                    let col_mgr = ctx
                        .account
                        .collection_manager()
                        .map_err(|e| anyhow!("{e}"))?;
                    blobs
                        .iter()
                        .map(|b| {
                            let col = col_mgr.cache_load(b).map_err(|e| anyhow!("{e}"))?;
                            let meta = col.meta().map_err(|e| anyhow!("{e}"))?;
                            Ok(ColMeta {
                                name: meta.name().map(str::to_owned),
                                description: meta.description().map(str::to_owned),
                                color: meta.color().map(str::to_owned),
                                read_only: col.access_level() == CollectionAccessLevel::ReadOnly,
                            })
                        })
                        .collect::<anyhow::Result<Vec<_>>>()
                })
                .await
                .map_err(internal)?;
            let mut cache = self.meta_cache.lock().unwrap();
            for ((i, blob), meta) in todo.into_iter().zip(metas) {
                cache.insert((rows[i].id, blob_hash(&blob)), meta.clone());
                out[i] = Some(meta);
            }
        }
        Ok(out.into_iter().map(Option::unwrap_or_default).collect())
    }

    fn info(&self, row: &ColRow, meta: &ColMeta) -> Option<CollectionInfo> {
        let kind = kind_of(&row.col_type)?;
        let short: String = row.uid.chars().take(8).collect();
        Some(CollectionInfo {
            id: row.dav_id.clone(),
            kind,
            displayname: meta.name.clone(),
            description: meta.description.clone(),
            color: meta.color.clone(),
            read_only: meta.read_only,
            ctag: format!("{short}-{}", row.modseq),
            sync_token: format!("{SYNC_TOKEN_PREFIX}{}/{}", row.uid, row.modseq),
            extra_props: row.extra_props.clone(),
            last_modified: http_date(row.mtime),
        })
    }

    /// Decrypted contents of items (cached by item id + etag).
    async fn contents(
        &self,
        eng: &UserEngine,
        col: &ColRow,
        rows: Vec<ItemRow>,
    ) -> StoreResult<Vec<Item>> {
        let mut out: Vec<Option<Item>> = Vec::with_capacity(rows.len());
        let mut todo: Vec<(usize, Vec<u8>)> = Vec::new();
        {
            let cache = self.content_cache.lock().unwrap();
            for (i, r) in rows.iter().enumerate() {
                match cache.get(&(r.id, r.etag.clone())) {
                    Some(c) => out.push(Some(Item {
                        href: r.href.clone(),
                        etag: r.etag.clone(),
                        content: (**c).clone(),
                        last_modified: http_date(r.mtime),
                    })),
                    None => {
                        out.push(None);
                        todo.push((i, r.cache.clone()));
                    }
                }
            }
        }
        if !todo.is_empty() {
            let col_blob = col.cache.clone();
            let blobs: Vec<Vec<u8>> = todo.iter().map(|(_, b)| b.clone()).collect();
            let contents = eng
                .crypto
                .run(move |ctx| {
                    let col_mgr = ctx
                        .account
                        .collection_manager()
                        .map_err(|e| anyhow!("{e}"))?;
                    let col = col_mgr.cache_load(&col_blob).map_err(|e| anyhow!("{e}"))?;
                    let item_mgr = col_mgr.item_manager(&col).map_err(|e| anyhow!("{e}"))?;
                    Ok(blobs
                        .iter()
                        .map(|b| {
                            item_mgr
                                .cache_load(b)
                                .and_then(|i| i.content())
                                .map(|c| String::from_utf8_lossy(&c).into_owned())
                                .unwrap_or_default()
                        })
                        .collect::<Vec<_>>())
                })
                .await
                .map_err(internal)?;
            let mut cache = self.content_cache.lock().unwrap();
            if cache.len() > CONTENT_CACHE_MAX {
                cache.clear();
            }
            for ((i, _), content) in todo.into_iter().zip(contents) {
                let r = &rows[i];
                cache.insert((r.id, r.etag.clone()), Arc::new(content.clone()));
                out[i] = Some(Item {
                    href: r.href.clone(),
                    etag: r.etag.clone(),
                    content,
                    last_modified: http_date(r.mtime),
                });
            }
        }
        Ok(out
            .into_iter()
            .flatten()
            .filter(|i| !i.content.is_empty())
            .collect())
    }

    /// Sync status of a user (for the web UI / diagnostics).
    pub fn last_sync_error(&self, user: &str) -> Option<String> {
        self.users
            .lock()
            .unwrap()
            .get(user)
            .and_then(|e| e.state.borrow().last_error.clone())
    }

    /// Trigger an immediate sync of a user's collection list and wait (bounded) for it.
    pub async fn sync_now(&self, user: &str) -> StoreResult<()> {
        let eng = self.engine(user)?;
        let generation = eng.state.borrow().generation;
        eng.trigger.notify_one();
        self.wait_for_generation(&eng, generation).await;
        Ok(())
    }
}

#[async_trait]
impl Store for EtebaseStore {
    async fn authenticate(&self, user: &str, password: &str) -> Option<String> {
        let accounts = self.accounts.clone();
        let (u, p) = (user.to_owned(), password.to_owned());
        let ok = tokio::task::spawn_blocking(move || accounts.check_dav_password(&u, &p))
            .await
            .unwrap_or(false);
        ok.then(|| user.to_owned())
    }

    async fn begin_request(&self, user: &str) {
        let Ok(eng) = self.engine(user) else { return };
        let state = eng.state.borrow().clone();
        let stale = state
            .last_sync
            .is_none_or(|t| t.elapsed() >= self.timing.minimum);
        if state.running {
            self.wait_for_generation(&eng, state.generation).await;
        } else if stale {
            eng.trigger.notify_one();
            self.wait_for_generation(&eng, state.generation).await;
        }
    }

    async fn collections(&self, user: &str) -> StoreResult<Vec<CollectionInfo>> {
        let eng = self.engine(user)?;
        self.wait_initial(&eng, || Ok(self.listed(&eng)?.then_some(())))
            .await?;
        let rows: Vec<ColRow> = self
            .db
            .collections(eng.user_id)
            .map_err(internal)?
            .into_iter()
            .filter(|c| !c.deleted)
            .collect();
        let metas = self.metas(&eng, &rows).await?;
        Ok(rows
            .iter()
            .zip(metas.iter())
            .filter_map(|(r, m)| self.info(r, m))
            .collect())
    }

    async fn collection(&self, user: &str, id: &str) -> StoreResult<Option<CollectionInfo>> {
        let eng = self.engine(user)?;
        self.wait_initial(&eng, || Ok(self.listed(&eng)?.then_some(())))
            .await?;
        let Some(row) = self
            .db
            .live_collection_by_dav_id(eng.user_id, id)
            .map_err(internal)?
        else {
            return Ok(None);
        };
        let meta = self
            .metas(&eng, std::slice::from_ref(&row))
            .await?
            .pop()
            .unwrap_or_default();
        Ok(self.info(&row, &meta))
    }

    async fn items(&self, user: &str, col: &str) -> StoreResult<Vec<Item>> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        let items = self.db.live_items(row.id).map_err(internal)?;
        self.contents(&eng, &row, items).await
    }

    async fn get_items(
        &self,
        user: &str,
        col: &str,
        hrefs: &[String],
    ) -> StoreResult<Vec<(String, Option<Item>)>> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        let mut rows = Vec::new();
        for h in hrefs {
            if let Some(r) = self.db.live_item_by_href(row.id, h).map_err(internal)? {
                rows.push(r);
            }
        }
        let items = self.contents(&eng, &row, rows).await?;
        Ok(hrefs
            .iter()
            .map(|h| (h.clone(), items.iter().find(|i| &i.href == h).cloned()))
            .collect())
    }

    async fn find_uid(&self, user: &str, col: &str, uid: &str) -> StoreResult<Option<String>> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        Ok(self
            .db
            .live_item_by_vuid(row.id, uid)
            .map_err(internal)?
            .map(|r| r.href))
    }

    async fn put_item(
        &self,
        user: &str,
        col: &str,
        href: &str,
        uid: &str,
        content: &str,
        pre: Precondition,
    ) -> StoreResult<PutOutcome> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        if self
            .metas(&eng, std::slice::from_ref(&row))
            .await?
            .pop()
            .unwrap_or_default()
            .read_only
        {
            return Err(StoreError::Forbidden);
        }
        let existing = self.db.live_item_by_href(row.id, href).map_err(internal)?;
        match (&pre, &existing) {
            (Precondition::IfNoneMatchAny, Some(_)) => return Err(StoreError::PreconditionFailed),
            (Precondition::IfMatch(_), None) => return Err(StoreError::PreconditionFailed),
            (Precondition::IfMatch(tags), Some(e)) if !tags.contains(&e.etag) => {
                return Err(StoreError::PreconditionFailed);
            }
            _ => {}
        }
        let col_blob = row.cache.clone();
        let existing_blob = existing.as_ref().map(|e| e.cache.clone());
        let (uid_owned, content_owned) = (uid.to_owned(), content.to_owned());
        let (etebase_uid, cache, etag) = eng
            .crypto
            .run(move |ctx| {
                let col_mgr = ctx
                    .account
                    .collection_manager()
                    .map_err(|e| anyhow!("{e}"))?;
                let col = col_mgr.cache_load(&col_blob).map_err(|e| anyhow!("{e}"))?;
                let item_mgr = col_mgr.item_manager(&col).map_err(|e| anyhow!("{e}"))?;
                let item = match existing_blob {
                    Some(b) => {
                        let mut item = item_mgr.cache_load(&b).map_err(|e| anyhow!("{e}"))?;
                        let raw = item.meta_raw().map_err(|e| anyhow!("{e}"))?;
                        let meta = patch_meta(
                            &raw,
                            &[
                                ("name", Some(uid_owned.clone().into())),
                                ("mtime", Some(now_ms().into())),
                            ],
                        )?;
                        item.set_meta_raw(&meta).map_err(|e| anyhow!("{e}"))?;
                        item.set_content(content_owned.as_bytes())
                            .map_err(|e| anyhow!("{e}"))?;
                        item
                    }
                    None => {
                        let mut meta = ItemMetadata::new();
                        meta.set_name(Some(uid_owned.clone()))
                            .set_mtime(Some(now_ms()));
                        item_mgr
                            .create(&meta, content_owned.as_bytes())
                            .map_err(|e| anyhow!("{e}"))?
                    }
                };
                let cache = item_mgr
                    .cache_save_with_content(&item)
                    .map_err(|e| anyhow!("{e}"))?;
                Ok((item.uid().to_owned(), cache, item.etag().to_owned()))
            })
            .await
            .map_err(internal)?;
        // Only the client's own conditions are enforced; unconditional writers race (last wins).
        let expected = match &pre {
            Precondition::IfMatch(_) => existing.as_ref().map(|e| e.etag.clone()),
            _ => None,
        };
        let created = match &existing {
            Some(e) => {
                if !self
                    .db
                    .update_local_item(e.id, &cache, &etag, false, expected.as_deref())
                    .map_err(internal)?
                {
                    return Err(StoreError::PreconditionFailed);
                }
                false
            }
            None => match self
                .db
                .insert_local_item(row.id, &etebase_uid, uid, href, &cache, &etag)
            {
                Ok(()) => true,
                Err(e) if e.to_string().contains("UNIQUE") => {
                    // Created concurrently by another request.
                    if pre == Precondition::IfNoneMatchAny {
                        return Err(StoreError::PreconditionFailed);
                    }
                    return Box::pin(self.put_item(
                        user,
                        col,
                        href,
                        uid,
                        content,
                        Precondition::None,
                    ))
                    .await;
                }
                Err(e) => return Err(internal(e)),
            },
        };
        self.push_soon(&eng);
        Ok(PutOutcome { created, etag })
    }

    async fn delete_item(
        &self,
        user: &str,
        col: &str,
        href: &str,
        pre: Precondition,
    ) -> StoreResult<()> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        if self
            .metas(&eng, std::slice::from_ref(&row))
            .await?
            .pop()
            .unwrap_or_default()
            .read_only
        {
            return Err(StoreError::Forbidden);
        }
        let existing = self
            .db
            .live_item_by_href(row.id, href)
            .map_err(internal)?
            .ok_or(StoreError::NotFound)?;
        if let Precondition::IfMatch(tags) = &pre
            && !tags.contains(&existing.etag)
        {
            return Err(StoreError::PreconditionFailed);
        }
        let col_blob = row.cache.clone();
        let blob = existing.cache.clone();
        let (cache, etag) = eng
            .crypto
            .run(move |ctx| {
                let col_mgr = ctx
                    .account
                    .collection_manager()
                    .map_err(|e| anyhow!("{e}"))?;
                let col = col_mgr.cache_load(&col_blob).map_err(|e| anyhow!("{e}"))?;
                let item_mgr = col_mgr.item_manager(&col).map_err(|e| anyhow!("{e}"))?;
                let mut item = item_mgr.cache_load(&blob).map_err(|e| anyhow!("{e}"))?;
                item.delete().map_err(|e| anyhow!("{e}"))?;
                Ok((
                    item_mgr
                        .cache_save_with_content(&item)
                        .map_err(|e| anyhow!("{e}"))?,
                    item.etag().to_owned(),
                ))
            })
            .await
            .map_err(internal)?;
        if !self
            .db
            .update_local_item(existing.id, &cache, &etag, true, Some(&existing.etag))
            .map_err(internal)?
        {
            return Err(StoreError::PreconditionFailed);
        }
        self.push_soon(&eng);
        Ok(())
    }

    async fn create_collection(&self, user: &str, new: NewCollection) -> StoreResult<()> {
        let eng = self.engine(user)?;
        if self
            .db
            .live_collection_by_dav_id(eng.user_id, &new.id)
            .map_err(internal)?
            .is_some()
        {
            return Err(StoreError::Conflict);
        }
        let col_type = col_type_of(new.kind);
        let patch = new.patch.clone();
        let (uid, cache) = eng
            .crypto
            .run(move |ctx| {
                let col_mgr = ctx
                    .account
                    .collection_manager()
                    .map_err(|e| anyhow!("{e}"))?;
                let mut meta = ItemMetadata::new();
                meta.set_name(patch.displayname.flatten())
                    .set_description(patch.description.flatten())
                    .set_color(patch.color.flatten())
                    .set_mtime(Some(now_ms()));
                let col = col_mgr
                    .create(col_type, &meta, b"")
                    .map_err(|e| anyhow!("{e}"))?;
                Ok((
                    col.uid().to_owned(),
                    col_mgr.cache_save(&col).map_err(|e| anyhow!("{e}"))?,
                ))
            })
            .await
            .map_err(internal)?;
        let extra: Vec<(String, String)> = new
            .patch
            .extra
            .iter()
            .filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v)))
            .collect();
        self.db
            .insert_local_collection(eng.user_id, &uid, &new.id, col_type, &cache, &extra)
            .map_err(internal)?;
        // Upload right away so the collection exists on the server for other devices.
        let generation = eng.state.borrow().generation;
        self.push_soon(&eng);
        self.wait_for_generation(&eng, generation).await;
        Ok(())
    }

    async fn update_collection(
        &self,
        user: &str,
        col: &str,
        patch: CollectionPatch,
    ) -> StoreResult<()> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        let meta = self
            .metas(&eng, std::slice::from_ref(&row))
            .await?
            .pop()
            .unwrap_or_default();
        let meta_change =
            patch.displayname.is_some() || patch.description.is_some() || patch.color.is_some();
        if meta_change && meta.read_only {
            return Err(StoreError::Forbidden);
        }
        // Dead properties are kept locally only.
        let mut extra = row.extra_props.clone();
        for (k, v) in &patch.extra {
            extra.retain(|(ek, _)| ek != k);
            if let Some(v) = v {
                extra.push((k.clone(), v.clone()));
            }
        }
        if !meta_change {
            self.db.set_extra_props(row.id, &extra).map_err(internal)?;
            return Ok(());
        }
        let blob = row.cache.clone();
        let cache = eng
            .crypto
            .run(move |ctx| {
                let col_mgr = ctx
                    .account
                    .collection_manager()
                    .map_err(|e| anyhow!("{e}"))?;
                let mut col = col_mgr.cache_load(&blob).map_err(|e| anyhow!("{e}"))?;
                let raw = col.meta_raw().map_err(|e| anyhow!("{e}"))?;
                let mut updates: Vec<(&str, Option<rmpv::Value>)> =
                    vec![("mtime", Some(now_ms().into()))];
                if let Some(v) = &patch.displayname {
                    updates.push(("name", v.clone().map(Into::into)));
                }
                if let Some(v) = &patch.description {
                    updates.push(("description", v.clone().map(Into::into)));
                }
                if let Some(v) = &patch.color {
                    updates.push(("color", v.clone().map(Into::into)));
                }
                let new_meta = patch_meta(&raw, &updates)?;
                col.set_meta_raw(&new_meta).map_err(|e| anyhow!("{e}"))?;
                col_mgr.cache_save(&col).map_err(|e| anyhow!("{e}"))
            })
            .await
            .map_err(internal)?;
        self.db
            .update_local_collection(row.id, &cache, false, Some(&extra))
            .map_err(internal)?;
        self.push_soon(&eng);
        Ok(())
    }

    async fn delete_collection(&self, user: &str, col: &str) -> StoreResult<()> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        if self
            .metas(&eng, std::slice::from_ref(&row))
            .await?
            .pop()
            .unwrap_or_default()
            .read_only
        {
            return Err(StoreError::Forbidden);
        }
        let blob = row.cache.clone();
        let cache = eng
            .crypto
            .run(move |ctx| {
                let col_mgr = ctx
                    .account
                    .collection_manager()
                    .map_err(|e| anyhow!("{e}"))?;
                let mut col = col_mgr.cache_load(&blob).map_err(|e| anyhow!("{e}"))?;
                col.delete().map_err(|e| anyhow!("{e}"))?;
                col_mgr.cache_save(&col).map_err(|e| anyhow!("{e}"))
            })
            .await
            .map_err(internal)?;
        self.db
            .update_local_collection(row.id, &cache, true, None)
            .map_err(internal)?;
        self.push_soon(&eng);
        Ok(())
    }

    async fn changes_since(
        &self,
        user: &str,
        col: &str,
        token: Option<&str>,
    ) -> StoreResult<Changes> {
        let eng = self.engine(user)?;
        let row = self.live_col(&eng, col)?;
        let new_token = format!("{SYNC_TOKEN_PREFIX}{}/{}", row.uid, row.modseq);
        let since = match token {
            None => {
                let items = self.db.live_items(row.id).map_err(internal)?;
                return Ok(Changes {
                    new_token,
                    changed: items.into_iter().map(|i| i.href).collect(),
                    deleted: vec![],
                });
            }
            Some(t) => {
                let rest = t
                    .strip_prefix(SYNC_TOKEN_PREFIX)
                    .ok_or(StoreError::InvalidSyncToken)?;
                let (uid, n) = rest.rsplit_once('/').ok_or(StoreError::InvalidSyncToken)?;
                let n: i64 = n.parse().map_err(|_| StoreError::InvalidSyncToken)?;
                if uid != row.uid || n > row.modseq || n < row.min_modseq {
                    return Err(StoreError::InvalidSyncToken);
                }
                n
            }
        };
        let (changed, deleted) = self.db.changes_since(row.id, since).map_err(internal)?;
        Ok(Changes {
            new_token,
            changed,
            deleted,
        })
    }
}
