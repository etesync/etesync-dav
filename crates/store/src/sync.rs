//! Syncing the local cache with the etebase server (runs on a user's network worker).
//!
//! Order per run: import the legacy cache (once), push local collection changes, pull the
//! collection list, then per collection push local item changes and pull remote ones. Network
//! calls are never made while a database transaction is open.

use anyhow::{Result, anyhow};
use etebase::error::Error as EbError;
use etebase::{CollectionAccessLevel, FetchOptions};

use crate::accounts::COL_TYPES;
use crate::db::Db;
use crate::worker::EbCtx;

const PUSH_CHUNK: usize = 30;

fn eb(e: EbError) -> anyhow::Error {
    anyhow!("{e}")
}

fn is_unauthorized(e: &anyhow::Error) -> bool {
    e.to_string().to_ascii_lowercase().contains("unauthorized")
}

/// The DAV extension for a collection type.
pub fn extension(col_type: &str) -> &'static str {
    if col_type == "etebase.vcard" {
        "vcf"
    } else {
        "ics"
    }
}

/// What a sync did (for the log).
#[derive(Debug, Default, Clone, Copy)]
pub struct SyncStats {
    /// Items uploaded.
    pub pushed: usize,
    /// Items received (new, changed or deleted on the server).
    pub pulled: usize,
}

/// Run a full sync, refreshing the auth token once if the server rejects it.
pub fn sync(
    ctx: &mut EbCtx,
    db: &Db,
    user_id: i64,
    legacy_db: &std::path::Path,
) -> Result<SyncStats> {
    if !db.user_migrated(user_id)? {
        if let Err(e) = crate::migrate::import_legacy(ctx, db, user_id, legacy_db) {
            tracing::warn!(
                "importing the legacy cache for {} failed (falling back to a full sync): {e:#}",
                ctx.username
            );
        }
        db.set_user_migrated(user_id)?;
    }
    match sync_once(ctx, db, user_id) {
        Err(e) if is_unauthorized(&e) => {
            ctx.refresh_token()?;
            sync_once(ctx, db, user_id)
        }
        r => r,
    }
}

fn sync_once(ctx: &mut EbCtx, db: &Db, user_id: i64) -> Result<SyncStats> {
    let mut stats = SyncStats::default();
    push_collections(ctx, db, user_id)?;
    pull_collections(ctx, db, user_id)?;
    for col in db
        .collections(user_id)?
        .into_iter()
        .filter(|c| !c.deleted && !c.is_new)
    {
        match push_items(ctx, db, col.id) {
            Ok(n) => stats.pushed += n,
            Err(e) if is_unauthorized(&e) => return Err(e),
            Err(e) => tracing::warn!("pushing changes of collection {} failed: {e:#}", col.uid),
        }
        match pull_items(ctx, db, col.id) {
            Ok(n) => stats.pulled += n,
            Err(e) if is_unauthorized(&e) => return Err(e),
            Err(e) => tracing::warn!("pulling collection {} failed: {e:#}", col.uid),
        }
    }
    Ok(stats)
}

fn push_collections(ctx: &mut EbCtx, db: &Db, user_id: i64) -> Result<()> {
    let col_mgr = ctx.account.collection_manager().map_err(eb)?;
    for row in db.dirty_collections(user_id)? {
        let col = col_mgr.cache_load(&row.cache).map_err(eb)?;
        if row.deleted && row.is_new {
            // Created and deleted before it was ever uploaded.
            db.mark_collection_pushed(row.id, row.local_rev, &row.cache)?;
            continue;
        }
        match col_mgr.upload(&col, None) {
            Ok(()) => {
                let cache = col_mgr.cache_save(&col).map_err(eb)?;
                db.mark_collection_pushed(row.id, row.local_rev, &cache)?;
            }
            Err(EbError::Conflict(msg)) => {
                // Changed on the server meanwhile: the server version wins.
                tracing::warn!(
                    "collection {} changed on the server, dropping the local change: {msg}",
                    row.uid
                );
                db.mark_collection_pushed(row.id, row.local_rev, &row.cache)?;
                db.set_user_col_stoken(user_id, None)?;
            }
            Err(e) => return Err(eb(e)),
        }
    }
    Ok(())
}

fn pull_collections(ctx: &mut EbCtx, db: &Db, user_id: i64) -> Result<()> {
    let col_mgr = ctx.account.collection_manager().map_err(eb)?;
    let mut stoken = db.user_col_stoken(user_id)?;
    loop {
        let opts = FetchOptions::new().stoken(stoken.as_deref());
        let list = col_mgr.list_multi(COL_TYPES, Some(&opts)).map_err(eb)?;
        for col in list.data() {
            let col_type = col.collection_type().map_err(eb)?;
            let cache = col_mgr.cache_save(col).map_err(eb)?;
            db.apply_remote_collection(user_id, col.uid(), &col_type, &cache, col.is_deleted())?;
        }
        if let Some(removed) = list.removed_memberships() {
            for r in removed {
                db.mark_collection_removed(user_id, r.uid())?;
            }
        }
        stoken = list.stoken().map(str::to_owned);
        db.set_user_col_stoken(user_id, stoken.as_deref())?;
        if list.done() {
            break;
        }
    }
    Ok(())
}

fn push_items(ctx: &mut EbCtx, db: &Db, collection_id: i64) -> Result<usize> {
    let Some(col_row) = db.collection(collection_id)? else {
        return Ok(0);
    };
    let dirty = db.dirty_items(collection_id)?;
    if dirty.is_empty() {
        return Ok(0);
    }
    let col_mgr = ctx.account.collection_manager().map_err(eb)?;
    let col = col_mgr.cache_load(&col_row.cache).map_err(eb)?;
    if col.access_level() == CollectionAccessLevel::ReadOnly {
        return Ok(0);
    }
    let item_mgr = col_mgr.item_manager(&col).map_err(eb)?;
    let mut pushed = 0;
    for chunk in dirty.chunks(PUSH_CHUNK) {
        let mut to_upload = Vec::new();
        for row in chunk {
            if row.deleted && row.is_new {
                // Created and deleted locally before upload: nothing to tell the server.
                db.mark_item_pushed(row.id, row.local_rev, &row.cache)?;
                continue;
            }
            to_upload.push((row, item_mgr.cache_load(&row.cache).map_err(eb)?));
        }
        if to_upload.is_empty() {
            continue;
        }
        item_mgr
            .batch(to_upload.iter().map(|(_, i)| i), None)
            .map_err(eb)?;
        for (row, item) in &to_upload {
            let cache = item_mgr.cache_save_with_content(item).map_err(eb)?;
            db.mark_item_pushed(row.id, row.local_rev, &cache)?;
        }
        pushed += to_upload.len();
    }
    Ok(pushed)
}

fn pull_items(ctx: &mut EbCtx, db: &Db, collection_id: i64) -> Result<usize> {
    let Some(col_row) = db.collection(collection_id)? else {
        return Ok(0);
    };
    let col_mgr = ctx.account.collection_manager().map_err(eb)?;
    let col = col_mgr.cache_load(&col_row.cache).map_err(eb)?;
    let item_mgr = col_mgr.item_manager(&col).map_err(eb)?;
    let ext = extension(&col_row.col_type);
    let mut stoken = col_row.items_stoken.clone();
    let mut pulled = 0;
    loop {
        let opts = FetchOptions::new().stoken(stoken.as_deref());
        let list = item_mgr.list(Some(&opts)).map_err(eb)?;
        pulled += list.data().len();
        for item in list.data() {
            let Ok(meta) = item.meta() else { continue };
            // Entries without a name (the object UID) are malformed: skip them, as before.
            let Some(vuid) = meta.name().map(str::to_owned) else {
                continue;
            };
            let cache = item_mgr.cache_save_with_content(item).map_err(eb)?;
            db.apply_remote_item(
                collection_id,
                item.uid(),
                &vuid,
                &cache,
                item.etag(),
                item.is_deleted(),
                &format!("{}.{ext}", item.uid()),
            )?;
        }
        stoken = list.stoken().map(str::to_owned);
        db.set_items_stoken(collection_id, stoken.as_deref(), list.done())?;
        if list.done() {
            break;
        }
    }
    Ok(pulled)
}
