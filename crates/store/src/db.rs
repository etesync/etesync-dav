//! The local cache database.
//!
//! Concurrency design (the legacy implementation's "database is locked" errors came from holding
//! SQLite transactions across network calls in a background thread while requests wrote too):
//! * one connection per process, behind a mutex (all access is serialised in-process),
//! * WAL mode and a generous busy timeout (other processes, e.g. `manage del`, may touch it),
//! * every write is a short `BEGIN IMMEDIATE` transaction, and no network I/O ever happens while a
//!   transaction (or the mutex) is held.
//!
//! Change tracking: each collection has a modification sequence (`modseq`) bumped on every item
//! change; items record the modseq of their last change, and deleted items stay as tombstones.
//! Sync tokens and ctags are derived from these.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub struct Db {
    conn: Mutex<Connection>,
}

#[derive(Clone, Debug)]
pub struct ColRow {
    pub id: i64,
    pub uid: String,
    pub dav_id: String,
    pub col_type: String,
    pub cache: Vec<u8>,
    pub items_stoken: Option<String>,
    /// All items were fetched at least once.
    pub pulled: bool,
    pub dirty: bool,
    pub is_new: bool,
    pub deleted: bool,
    pub local_rev: i64,
    pub modseq: i64,
    pub min_modseq: i64,
    pub extra_props: Vec<(String, String)>,
    pub mtime: i64,
}

#[derive(Clone, Debug)]
pub struct ItemRow {
    pub id: i64,
    pub collection_id: i64,
    pub etebase_uid: String,
    pub vobject_uid: String,
    pub href: String,
    pub cache: Vec<u8>,
    pub etag: String,
    pub dirty: bool,
    pub is_new: bool,
    pub deleted: bool,
    pub local_rev: i64,
    pub modseq: i64,
    pub mtime: i64,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    col_stoken TEXT,
    migrated INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS collections (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    uid TEXT NOT NULL,
    dav_id TEXT NOT NULL,
    col_type TEXT NOT NULL,
    cache BLOB NOT NULL,
    items_stoken TEXT,
    -- Every item was fetched at least once (until then, the collection is still syncing).
    pulled INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 0,
    is_new INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    local_rev INTEGER NOT NULL DEFAULT 0,
    modseq INTEGER NOT NULL DEFAULT 0,
    min_modseq INTEGER NOT NULL DEFAULT 0,
    extra_props TEXT NOT NULL DEFAULT '[]',
    mtime INTEGER NOT NULL DEFAULT 0,
    UNIQUE(user_id, uid)
);
CREATE UNIQUE INDEX IF NOT EXISTS collections_dav_id ON collections(user_id, dav_id) WHERE deleted = 0;
CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    etebase_uid TEXT NOT NULL,
    vobject_uid TEXT NOT NULL,
    href TEXT NOT NULL,
    cache BLOB NOT NULL,
    etag TEXT NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 0,
    is_new INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    local_rev INTEGER NOT NULL DEFAULT 0,
    modseq INTEGER NOT NULL DEFAULT 0,
    mtime INTEGER NOT NULL DEFAULT 0,
    UNIQUE(collection_id, etebase_uid)
);
CREATE UNIQUE INDEX IF NOT EXISTS items_live_href ON items(collection_id, href) WHERE deleted = 0;
CREATE INDEX IF NOT EXISTS items_live_vuid ON items(collection_id, vobject_uid) WHERE deleted = 0;
CREATE INDEX IF NOT EXISTS items_modseq ON items(collection_id, modseq);
"#;

const SCHEMA_VERSION: &str = "1";

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn col_from_row(r: &rusqlite::Row) -> rusqlite::Result<ColRow> {
    let extra: String = r.get("extra_props")?;
    Ok(ColRow {
        id: r.get("id")?,
        uid: r.get("uid")?,
        dav_id: r.get("dav_id")?,
        col_type: r.get("col_type")?,
        cache: r.get("cache")?,
        items_stoken: r.get("items_stoken")?,
        pulled: r.get("pulled")?,
        dirty: r.get("dirty")?,
        is_new: r.get("is_new")?,
        deleted: r.get("deleted")?,
        local_rev: r.get("local_rev")?,
        modseq: r.get("modseq")?,
        min_modseq: r.get("min_modseq")?,
        extra_props: serde_json::from_str(&extra).unwrap_or_default(),
        mtime: r.get("mtime")?,
    })
}

fn item_from_row(r: &rusqlite::Row) -> rusqlite::Result<ItemRow> {
    Ok(ItemRow {
        id: r.get("id")?,
        collection_id: r.get("collection_id")?,
        etebase_uid: r.get("etebase_uid")?,
        vobject_uid: r.get("vobject_uid")?,
        href: r.get("href")?,
        cache: r.get("cache")?,
        etag: r.get("etag")?,
        dirty: r.get("dirty")?,
        is_new: r.get("is_new")?,
        deleted: r.get("deleted")?,
        local_rev: r.get("local_rev")?,
        modseq: r.get("modseq")?,
        mtime: r.get("mtime")?,
    })
}

/// Bring databases created by earlier builds up to date.
fn upgrade_schema(conn: &Connection) -> Result<()> {
    let has_pulled: bool = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('collections') WHERE name = 'pulled'",
        [],
        |r| r.get::<_, i64>(0).map(|n| n > 0),
    )?;
    if !has_pulled {
        conn.execute_batch(
            "ALTER TABLE collections ADD COLUMN pulled INTEGER NOT NULL DEFAULT 0;
             UPDATE collections SET pulled = 1 WHERE items_stoken IS NOT NULL OR is_new = 1;",
        )?;
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        crate::config::restrict_file(path);
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Overwrite deleted content (a removed account's cache doesn't linger in free pages).
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.execute_batch(SCHEMA)?;
        upgrade_schema(&conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
            [SCHEMA_VERSION],
        )?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    /// Run `f` with the connection (read-only usage or single statements).
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R> {
        let conn = self.conn.lock().unwrap();
        Ok(f(&conn)?)
    }

    /// Run `f` in a short `BEGIN IMMEDIATE` transaction.
    pub fn write<R>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<R>,
    ) -> Result<R> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let r = f(&tx)?;
        tx.commit()?;
        Ok(r)
    }

    // ---------------------------------------------------------------------------------------- users

    pub fn user_id(&self, username: &str) -> Result<i64> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO users (username) VALUES (?1)",
                [username],
            )?;
            tx.query_row(
                "SELECT id FROM users WHERE username = ?1",
                [username],
                |r| r.get(0),
            )
        })
    }

    /// Remove a user and their whole cache (collections and items cascade), and checkpoint the
    /// WAL so no copy of it stays there either.
    pub fn delete_user(&self, username: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM users WHERE username = ?1", [username])
                .map(|_| ())
        })?;
        self.checkpoint();
        Ok(())
    }

    /// Move the WAL into the database and truncate it (best effort: it doesn't complete while
    /// another connection is reading).
    pub fn checkpoint(&self) {
        let conn = self.conn.lock().unwrap();
        if let Err(e) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            tracing::debug!("WAL checkpoint: {e}");
        }
    }

    pub fn user_col_stoken(&self, user_id: i64) -> Result<Option<String>> {
        self.read(|c| {
            c.query_row(
                "SELECT col_stoken FROM users WHERE id = ?1",
                [user_id],
                |r| r.get(0),
            )
        })
    }

    pub fn set_user_col_stoken(&self, user_id: i64, stoken: Option<&str>) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE users SET col_stoken = ?2 WHERE id = ?1",
                params![user_id, stoken],
            )
            .map(|_| ())
        })
    }

    pub fn user_migrated(&self, user_id: i64) -> Result<bool> {
        self.read(|c| {
            c.query_row("SELECT migrated FROM users WHERE id = ?1", [user_id], |r| {
                r.get(0)
            })
        })
    }

    pub fn set_user_migrated(&self, user_id: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE users SET migrated = 1 WHERE id = ?1", [user_id])
                .map(|_| ())
        })
    }

    // ---------------------------------------------------------------------------------- collections

    pub fn collections(&self, user_id: i64) -> Result<Vec<ColRow>> {
        self.read(|c| {
            let mut st = c.prepare("SELECT * FROM collections WHERE user_id = ?1 ORDER BY id")?;
            st.query_map([user_id], col_from_row)?.collect()
        })
    }

    pub fn live_collection_by_dav_id(&self, user_id: i64, dav_id: &str) -> Result<Option<ColRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT * FROM collections WHERE user_id = ?1 AND dav_id = ?2 AND deleted = 0",
                params![user_id, dav_id],
                col_from_row,
            )
            .optional()
        })
    }

    pub fn collection_by_uid(&self, user_id: i64, uid: &str) -> Result<Option<ColRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT * FROM collections WHERE user_id = ?1 AND uid = ?2",
                params![user_id, uid],
                col_from_row,
            )
            .optional()
        })
    }

    pub fn collection(&self, id: i64) -> Result<Option<ColRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT * FROM collections WHERE id = ?1",
                [id],
                col_from_row,
            )
            .optional()
        })
    }

    /// Apply a collection fetched from the server. Local unsynced changes win (they're pushed
    /// before pulling).
    pub fn apply_remote_collection(
        &self,
        user_id: i64,
        uid: &str,
        col_type: &str,
        cache: &[u8],
        deleted: bool,
    ) -> Result<()> {
        self.write(|tx| {
            let existing: Option<(i64, bool)> = tx
                .query_row("SELECT id, dirty FROM collections WHERE user_id = ?1 AND uid = ?2", params![user_id, uid], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            match existing {
                Some((_, true)) => Ok(()),
                Some((id, false)) => {
                    tx.execute("UPDATE collections SET cache = ?2, deleted = ?3, mtime = ?4 WHERE id = ?1", params![id, cache, deleted, now_ms()])?;
                    Ok(())
                }
                None if deleted => Ok(()),
                None => {
                    // The DAV id defaults to the etebase uid (the hrefs existing clients know).
                    tx.execute(
                        "INSERT INTO collections (user_id, uid, dav_id, col_type, cache, mtime) VALUES (?1, ?2, ?2, ?3, ?4, ?5)",
                        params![user_id, uid, col_type, cache, now_ms()],
                    )?;
                    Ok(())
                }
            }
        })
    }

    pub fn mark_collection_removed(&self, user_id: i64, uid: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE collections SET deleted = 1 WHERE user_id = ?1 AND uid = ?2",
                params![user_id, uid],
            )
            .map(|_| ())
        })
    }

    /// Insert a collection created locally (MKCALENDAR / MKCOL).
    pub fn insert_local_collection(
        &self,
        user_id: i64,
        uid: &str,
        dav_id: &str,
        col_type: &str,
        cache: &[u8],
        extra: &[(String, String)],
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO collections (user_id, uid, dav_id, col_type, cache, dirty, is_new, pulled, extra_props, mtime) VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, 1, ?6, ?7)",
                params![user_id, uid, dav_id, col_type, cache, serde_json::to_string(extra).unwrap_or_default(), now_ms()],
            )?;
            Ok(())
        })
    }

    /// Update a collection locally (meta change or deletion), marking it for upload.
    pub fn update_local_collection(
        &self,
        id: i64,
        cache: &[u8],
        deleted: bool,
        extra: Option<&[(String, String)]>,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE collections SET cache = ?2, deleted = ?3, dirty = 1, local_rev = local_rev + 1, mtime = ?4 WHERE id = ?1",
                params![id, cache, deleted, now_ms()],
            )?;
            if let Some(extra) = extra {
                tx.execute("UPDATE collections SET extra_props = ?2 WHERE id = ?1", params![id, serde_json::to_string(extra).unwrap_or_default()])?;
            }
            Ok(())
        })
    }

    /// Update only the local (non-synced) dead properties.
    pub fn set_extra_props(&self, id: i64, extra: &[(String, String)]) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE collections SET extra_props = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(extra).unwrap_or_default()],
            )
            .map(|_| ())
        })
    }

    pub fn dirty_collections(&self, user_id: i64) -> Result<Vec<ColRow>> {
        self.read(|c| {
            let mut st = c.prepare("SELECT * FROM collections WHERE user_id = ?1 AND dirty = 1")?;
            st.query_map([user_id], col_from_row)?.collect()
        })
    }

    /// Mark a collection as uploaded, unless it changed again in the meantime.
    pub fn mark_collection_pushed(&self, id: i64, local_rev: i64, cache: &[u8]) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE collections SET dirty = 0, is_new = 0, cache = ?3 WHERE id = ?1 AND local_rev = ?2", params![id, local_rev, cache])?;
            Ok(())
        })
    }

    /// Record how far the items were fetched; `done` once the last page was fetched.
    pub fn set_items_stoken(&self, id: i64, stoken: Option<&str>, done: bool) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE collections SET items_stoken = ?2, pulled = (pulled OR ?3) WHERE id = ?1",
                params![id, stoken, done],
            )
            .map(|_| ())
        })
    }

    // ---------------------------------------------------------------------------------------- items

    pub fn live_items(&self, collection_id: i64) -> Result<Vec<ItemRow>> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT * FROM items WHERE collection_id = ?1 AND deleted = 0 ORDER BY href",
            )?;
            st.query_map([collection_id], item_from_row)?.collect()
        })
    }

    pub fn live_item_by_href(&self, collection_id: i64, href: &str) -> Result<Option<ItemRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT * FROM items WHERE collection_id = ?1 AND href = ?2 AND deleted = 0",
                params![collection_id, href],
                item_from_row,
            )
            .optional()
        })
    }

    pub fn live_item_by_vuid(&self, collection_id: i64, vuid: &str) -> Result<Option<ItemRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT * FROM items WHERE collection_id = ?1 AND vobject_uid = ?2 AND deleted = 0",
                params![collection_id, vuid],
                item_from_row,
            )
            .optional()
        })
    }

    fn bump_modseq(tx: &rusqlite::Transaction, collection_id: i64) -> rusqlite::Result<i64> {
        tx.execute(
            "UPDATE collections SET modseq = modseq + 1, mtime = ?2 WHERE id = ?1",
            params![collection_id, now_ms()],
        )?;
        tx.query_row(
            "SELECT modseq FROM collections WHERE id = ?1",
            [collection_id],
            |r| r.get(0),
        )
    }

    /// Insert an item created locally (not yet uploaded).
    pub fn insert_local_item(
        &self,
        collection_id: i64,
        etebase_uid: &str,
        vuid: &str,
        href: &str,
        cache: &[u8],
        etag: &str,
    ) -> Result<()> {
        self.write(|tx| {
            let modseq = Self::bump_modseq(tx, collection_id)?;
            tx.execute(
                "INSERT INTO items (collection_id, etebase_uid, vobject_uid, href, cache, etag, dirty, is_new, modseq, mtime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 1, ?7, ?8)",
                params![collection_id, etebase_uid, vuid, href, cache, etag, modseq, now_ms()],
            )?;
            Ok(())
        })
    }

    /// Update an item locally (new content, or deletion), marking it for upload.
    /// `expected_etag` guards against concurrent modification (None = unconditional).
    pub fn update_local_item(
        &self,
        id: i64,
        cache: &[u8],
        etag: &str,
        deleted: bool,
        expected_etag: Option<&str>,
    ) -> Result<bool> {
        self.write(|tx| {
            let (collection_id, current): (i64, String) = tx.query_row("SELECT collection_id, etag FROM items WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if expected_etag.is_some_and(|e| e != current) {
                return Ok(false);
            }
            let modseq = Self::bump_modseq(tx, collection_id)?;
            tx.execute(
                "UPDATE items SET cache = ?2, etag = ?3, deleted = ?4, dirty = 1, local_rev = local_rev + 1, modseq = ?5, mtime = ?6 WHERE id = ?1",
                params![id, cache, etag, deleted, modseq, now_ms()],
            )?;
            Ok(true)
        })
    }

    pub fn dirty_items(&self, collection_id: i64) -> Result<Vec<ItemRow>> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT * FROM items WHERE collection_id = ?1 AND dirty = 1 ORDER BY id",
            )?;
            st.query_map([collection_id], item_from_row)?.collect()
        })
    }

    /// Mark an item as uploaded (with the cache after upload), unless it changed meanwhile.
    pub fn mark_item_pushed(&self, id: i64, local_rev: i64, cache: &[u8]) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE items SET dirty = 0, is_new = 0, cache = ?3 WHERE id = ?1 AND local_rev = ?2", params![id, local_rev, cache])?;
            Ok(())
        })
    }

    /// Apply an item fetched from the server. Returns true if the local view changed.
    /// `default_href` is used for items not seen before.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_remote_item(
        &self,
        collection_id: i64,
        etebase_uid: &str,
        vuid: &str,
        cache: &[u8],
        etag: &str,
        deleted: bool,
        default_href: &str,
    ) -> Result<bool> {
        self.write(|tx| {
            let existing: Option<(i64, bool, String, bool)> = tx
                .query_row(
                    "SELECT id, dirty, etag, deleted FROM items WHERE collection_id = ?1 AND etebase_uid = ?2",
                    params![collection_id, etebase_uid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            match existing {
                // Local changes not yet uploaded win (pushed before pulling; last writer wins).
                Some((_, true, _, _)) => Ok(false),
                Some((id, false, old_etag, was_deleted)) => {
                    if old_etag == etag && was_deleted == deleted {
                        // Our own upload coming back: refresh the cache, keep the change state.
                        tx.execute("UPDATE items SET cache = ?2 WHERE id = ?1", params![id, cache])?;
                        return Ok(false);
                    }
                    if !deleted {
                        // Another live item with that vobject UID would clash; skip silently.
                        let clash: Option<i64> = tx
                            .query_row(
                                "SELECT id FROM items WHERE collection_id = ?1 AND vobject_uid = ?2 AND deleted = 0 AND id != ?3",
                                params![collection_id, vuid, id],
                                |r| r.get(0),
                            )
                            .optional()?;
                        if clash.is_some() && was_deleted {
                            return Ok(false);
                        }
                    }
                    let modseq = Self::bump_modseq(tx, collection_id)?;
                    tx.execute(
                        "UPDATE items SET cache = ?2, etag = ?3, deleted = ?4, vobject_uid = ?5, modseq = ?6, mtime = ?7 WHERE id = ?1",
                        params![id, cache, etag, deleted, vuid, modseq, now_ms()],
                    )?;
                    Ok(true)
                }
                None if deleted => Ok(false),
                None => {
                    // Pick a free href (the default is `<etebase uid>.<ext>`).
                    let mut href = default_href.to_owned();
                    let mut n = 1;
                    while tx
                        .query_row("SELECT 1 FROM items WHERE collection_id = ?1 AND href = ?2 AND deleted = 0", params![collection_id, href], |_| Ok(()))
                        .optional()?
                        .is_some()
                    {
                        href = format!("{n}-{default_href}");
                        n += 1;
                    }
                    let modseq = Self::bump_modseq(tx, collection_id)?;
                    tx.execute(
                        "INSERT INTO items (collection_id, etebase_uid, vobject_uid, href, cache, etag, modseq, mtime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![collection_id, etebase_uid, vuid, href, cache, etag, modseq, now_ms()],
                    )?;
                    Ok(true)
                }
            }
        })
    }

    /// Hrefs changed and deleted since `modseq` (live items win over tombstones of the same href).
    pub fn changes_since(
        &self,
        collection_id: i64,
        modseq: i64,
    ) -> Result<(Vec<String>, Vec<String>)> {
        self.read(|c| {
            let mut st = c.prepare("SELECT href, deleted FROM items WHERE collection_id = ?1 AND modseq > ?2 ORDER BY modseq")?;
            let rows: Vec<(String, bool)> = st.query_map(params![collection_id, modseq], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let mut live_st = c.prepare("SELECT 1 FROM items WHERE collection_id = ?1 AND href = ?2 AND deleted = 0")?;
            let mut changed = Vec::new();
            let mut deleted = Vec::new();
            for (href, is_deleted) in rows {
                if is_deleted {
                    let live = live_st.query_row(params![collection_id, href], |_| Ok(())).optional()?.is_some();
                    if !live && !deleted.contains(&href) {
                        deleted.push(href);
                    }
                } else if !changed.contains(&href) {
                    changed.push(href);
                }
            }
            deleted.retain(|h| !changed.contains(h));
            Ok((changed, deleted))
        })
    }

    /// Remove all items of a collection that the server says we no longer have (e.g. after a
    /// membership was removed), as tombstones.
    pub fn tombstone_all(&self, collection_id: i64) -> Result<()> {
        self.write(|tx| {
            let modseq = Self::bump_modseq(tx, collection_id)?;
            tx.execute("UPDATE items SET deleted = 1, modseq = ?2 WHERE collection_id = ?1 AND deleted = 0", params![collection_id, modseq])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_tracking() {
        let db = Db::open_in_memory().unwrap();
        let user = db.user_id("u").unwrap();
        db.apply_remote_collection(user, "c1", "etebase.vevent", b"blob", false)
            .unwrap();
        let col = db.collection_by_uid(user, "c1").unwrap().unwrap();
        assert_eq!(col.dav_id, "c1");
        assert_eq!(col.modseq, 0);
        db.insert_local_item(col.id, "e1", "v1", "a.ics", b"x", "t1")
            .unwrap();
        db.apply_remote_item(col.id, "e2", "v2", b"y", "t2", false, "e2.ics")
            .unwrap();
        let (changed, deleted) = db.changes_since(col.id, 0).unwrap();
        assert_eq!(changed, ["a.ics", "e2.ics"]);
        assert!(deleted.is_empty());
        let m = db.collection(col.id).unwrap().unwrap().modseq;
        let item = db.live_item_by_href(col.id, "a.ics").unwrap().unwrap();
        db.update_local_item(item.id, b"x", "t1", true, None)
            .unwrap();
        let (changed, deleted) = db.changes_since(col.id, m).unwrap();
        assert!(changed.is_empty());
        assert_eq!(deleted, ["a.ics"]);
        // Re-create at the same href: allowed (only live hrefs are unique).
        db.insert_local_item(col.id, "e3", "v1", "a.ics", b"z", "t3")
            .unwrap();
        let (changed, deleted) = db.changes_since(col.id, m).unwrap();
        assert_eq!(changed, ["a.ics"]);
        assert!(deleted.is_empty());
    }

    #[test]
    fn local_changes_win_over_pulls_and_echo_is_quiet() {
        let db = Db::open_in_memory().unwrap();
        let user = db.user_id("u").unwrap();
        db.apply_remote_collection(user, "c1", "etebase.vevent", b"blob", false)
            .unwrap();
        let col = db.collection_by_uid(user, "c1").unwrap().unwrap();
        db.insert_local_item(col.id, "e1", "v1", "a.ics", b"local", "t1")
            .unwrap();
        assert!(
            !db.apply_remote_item(col.id, "e1", "v1", b"remote", "t9", false, "e1.ics")
                .unwrap()
        );
        let it = db.live_item_by_href(col.id, "a.ics").unwrap().unwrap();
        assert_eq!(it.cache, b"local");
        db.mark_item_pushed(it.id, it.local_rev, b"pushed").unwrap();
        let before = db.collection(col.id).unwrap().unwrap().modseq;
        assert!(
            !db.apply_remote_item(col.id, "e1", "v1", b"pushed", "t1", false, "e1.ics")
                .unwrap()
        );
        assert_eq!(
            db.collection(col.id).unwrap().unwrap().modseq,
            before,
            "own upload echo doesn't change the ctag"
        );
    }

    #[test]
    fn concurrent_modification_detected() {
        let db = Db::open_in_memory().unwrap();
        let user = db.user_id("u").unwrap();
        db.apply_remote_collection(user, "c1", "etebase.vevent", b"blob", false)
            .unwrap();
        let col = db.collection_by_uid(user, "c1").unwrap().unwrap();
        db.insert_local_item(col.id, "e1", "v1", "a.ics", b"x", "t1")
            .unwrap();
        let it = db.live_item_by_href(col.id, "a.ics").unwrap().unwrap();
        assert!(
            db.update_local_item(it.id, b"y", "t2", false, Some("t1"))
                .unwrap()
        );
        assert!(
            !db.update_local_item(it.id, b"z", "t3", false, Some("t1"))
                .unwrap()
        );
    }
}
