//! One-time import of the Python implementation's cache (`etebase_data.db`).
//!
//! The legacy cache holds etebase cache blobs (which etebase-rs reads as-is), the items' hrefs
//! (client-chosen names that clients identify resources by) and unsynced local changes. Importing
//! it means an upgrade keeps every href and ETag (no re-download, no duplicates on clients) and
//! no pending change is lost. It's done offline, without talking to the server.

use std::path::Path;

use anyhow::{Result, anyhow};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::accounts::COL_TYPES;
use crate::db::Db;
use crate::sync::extension;
use crate::worker::EbCtx;

/// `collectionentity`: id, uid, eb_col (etebase cache), deleted, local_stoken (how far the items
/// were fetched, saved per page), stoken (the collection's latest, from the collection list).
type LegacyCollectionRow = (i64, String, Vec<u8>, bool, Option<String>, Option<String>);
/// `itementity` joined with `hrefmapper`: uid, eb_item, new, dirty, deleted, href.
type LegacyItemRow = (String, Vec<u8>, bool, bool, bool, Option<String>);

pub fn import_legacy(ctx: &mut EbCtx, db: &Db, user_id: i64, legacy_db: &Path) -> Result<()> {
    if !legacy_db.exists() {
        return Ok(());
    }
    let legacy = Connection::open_with_flags(
        legacy_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    legacy.busy_timeout(std::time::Duration::from_secs(10))?;
    let Some((legacy_user, col_stoken)) = legacy
        .query_row(
            "SELECT id, stoken FROM \"user\" WHERE username = ?1",
            [&ctx.username],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let col_mgr = ctx
        .account
        .collection_manager()
        .map_err(|e| anyhow!("{e}"))?;
    let mut cols = legacy.prepare("SELECT id, uid, eb_col, deleted, local_stoken, stoken FROM collectionentity WHERE local_user_id = ?1")?;
    let cols: Vec<LegacyCollectionRow> = cols
        .query_map([legacy_user], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut imported_cols = 0;
    let mut imported_items = 0;
    for (legacy_col_id, uid, blob, deleted, local_stoken, legacy_col_stoken) in cols {
        let col = match col_mgr.cache_load(&blob) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("skipping unreadable legacy collection {uid}: {e}");
                continue;
            }
        };
        let col_type = col.collection_type().map_err(|e| anyhow!("{e}"))?;
        if !COL_TYPES.contains(&col_type.as_str()) {
            continue;
        }
        let cache = col_mgr.cache_save(&col).map_err(|e| anyhow!("{e}"))?;
        db.apply_remote_collection(user_id, &uid, &col_type, &cache, deleted)?;
        let Some(row) = db.collection_by_uid(user_id, &uid)? else {
            continue;
        };
        imported_cols += 1;

        let item_mgr = col_mgr.item_manager(&col).map_err(|e| anyhow!("{e}"))?;
        let ext = extension(&col_type);
        let mut items = legacy.prepare(
            "SELECT i.uid, i.eb_item, i.new, i.dirty, i.deleted, h.href FROM itementity i LEFT JOIN hrefmapper h ON h.content_id = i.id WHERE i.collection_id = ?1 ORDER BY i.id",
        )?;
        let items: Vec<LegacyItemRow> = items
            .query_map([legacy_col_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut complete = true;
        for (vuid, blob, is_new, dirty, item_deleted, href) in items {
            let item = match item_mgr.cache_load(&blob) {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!("skipping unreadable legacy item {vuid}: {e}");
                    complete = false;
                    continue;
                }
            };
            if item.content().is_err() {
                complete = false;
                continue;
            }
            let cache = item_mgr
                .cache_save_with_content(&item)
                .map_err(|e| anyhow!("{e}"))?;
            let default_href = format!("{}.{ext}", item.uid());
            let href = href
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| default_href.clone());
            db.write(|tx| {
                let taken = !item_deleted
                    && tx
                        .query_row("SELECT 1 FROM items WHERE collection_id = ?1 AND href = ?2 AND deleted = 0", params![row.id, href], |_| Ok(()))
                        .optional()?
                        .is_some();
                let href = if taken { default_href.clone() } else { href.clone() };
                tx.execute(
                    "INSERT OR IGNORE INTO items (collection_id, etebase_uid, vobject_uid, href, cache, etag, dirty, is_new, deleted, modseq, mtime)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
                    params![row.id, item.uid(), vuid, href, cache, item.etag(), dirty || is_new, is_new, item_deleted, chrono::Utc::now().timestamp_millis()],
                )?;
                Ok(())
            })?;
            imported_items += 1;
        }
        // Continue syncing items from where legacy left off, unless something couldn't be
        // imported (then do a full fetch; existing items are matched by their etebase uid).
        // Legacy saved its items stoken after every page: it had everything only when it caught up
        // with the collection's stoken.
        let resume = if complete {
            local_stoken.as_deref()
        } else {
            None
        };
        let caught_up = resume.is_some() && local_stoken == legacy_col_stoken;
        db.set_items_stoken(row.id, resume, caught_up)?;
    }
    if imported_cols > 0 {
        db.set_user_col_stoken(user_id, col_stoken.as_deref())?;
        tracing::info!(
            "imported {imported_cols} collections and {imported_items} items of {} from the legacy cache",
            ctx.username
        );
    }
    Ok(())
}
