//! Port of `lib/media/actions.ts`: permanent and soft deletes of media rows,
//! with their bytes, derived files and the owners' quota.

use futures_util::StreamExt;
use sqlx::PgPool;
use uuid::Uuid;

use crate::db::types::JsDate;
use crate::media::derived_cache::purge_derived;
use crate::storage::StorageDriver;

/// The columns a permanent delete actually needs (`DeletableMedia`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DeletableMedia {
    pub id: Uuid,
    pub owner_id: Option<String>,
    pub size: i64,
    pub storage_key: String,
    pub thumb_key: Option<String>,
}

impl From<&crate::db::models::Upload> for DeletableMedia {
    /// A full row carries everything a delete needs.
    fn from(u: &crate::db::models::Upload) -> Self {
        DeletableMedia {
            id: u.id,
            owner_id: u.owner_id.clone(),
            size: u.size,
            storage_key: u.storage_key.clone(),
            thumb_key: u.thumb_key.clone(),
        }
    }
}

/// `BulkDeleteResult`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct BulkDeleteResult {
    /// Rows removed from the database.
    pub deleted: i64,
    /// Bytes reclaimed (sum of the removed rows' sizes).
    pub bytes: i64,
    /// Rows left alone because storage refused to give up their object.
    pub failed: i64,
}

/// How many storage objects we delete at once.
const STORAGE_CONCURRENCY: usize = 16;

/// Rows deleted per DELETE statement.
const ROW_BATCH: usize = 500;

/// Local ENOENT / S3 NoSuchKey: the object is already gone, which is success.
pub fn is_missing_object_error(err: &anyhow::Error) -> bool {
    crate::storage::is_not_found(err)
}

/// The refund statement: `used_quota = GREATEST(0, used_quota - amount)`
/// (drizzle's `$onUpdate` stamps `updated_at` on every user update).
async fn refund_quota(db: &mut sqlx::PgConnection, owner_id: &str, amount: i64) -> sqlx::Result<()> {
    sqlx::query(
        r#"update "user" set "used_quota" = GREATEST(0, "user"."used_quota" - $1), "updated_at" = $2 where "user"."id" = $3"#,
    )
    .bind(amount)
    .bind(JsDate::now())
    .bind(owner_id)
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Not upstream: the objects of `rows` that a row outside them points at too.
/// Uploads stored before keys were unique (`urls::new_storage_key`) may share
/// one, and deleting one of them took the other's file. One query for them all.
async fn shared_objects(db: &PgPool, rows: &[DeletableMedia]) -> sqlx::Result<std::collections::HashSet<String>> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let keys: Vec<&str> = rows.iter().map(|r| r.storage_key.as_str()).collect();
    let shared: Vec<String> = sqlx::query_scalar(
        r#"select distinct "storage_key" from "uploads" where "storage_key" = any($1) and not ("id" = any($2))"#,
    )
    .bind(&keys)
    .bind(&ids)
    .fetch_all(db)
    .await?;
    Ok(shared.into_iter().collect())
}

/// Permanently delete a batch of media: bytes first, then rows, then quota.
///
/// Deleting the object before the row means a crash in between leaves a row
/// pointing at nothing (visible, fixable) rather than bytes nobody remembers.
/// When storage refuses, the row is KEPT and counted in `failed`. Quota
/// refunds are grouped per owner and skip orphans.
pub async fn delete_media_bulk(
    db: &PgPool,
    storage: &dyn StorageDriver,
    rows: &[DeletableMedia],
) -> anyhow::Result<BulkDeleteResult> {
    if rows.is_empty() {
        return Ok(BulkDeleteResult::default());
    }
    let shared = shared_objects(db, rows).await?;
    let shared = &shared;
    let mut removable: Vec<Uuid> = Vec::new();
    let mut bytes = 0i64;
    let mut failed = 0i64;
    for slice in rows.chunks(STORAGE_CONCURRENCY) {
        let outcomes = futures_util::future::join_all(slice.iter().map(|row| async move {
            if !shared.contains(&row.storage_key)
                && let Err(err) = storage.delete(&row.storage_key).await
                && !is_missing_object_error(&err)
            {
                return false;
            }
            if let Some(thumb) = row.thumb_key.as_deref() {
                // A stale thumbnail is cosmetic - never block reclaiming the row.
                let _ = storage.delete(thumb).await;
            }
            // Cached conversions live under derived/{id}/ and belong to this file.
            purge_derived(storage, &row.id.to_string()).await;
            true
        }))
        .await;
        for (ok, row) in outcomes.into_iter().zip(slice) {
            if !ok {
                failed += 1;
                continue;
            }
            removable.push(row.id);
            bytes += row.size;
        }
    }
    // Refunds follow the rows THIS statement removed, never the rows the caller
    // read: two deletes of the same files at once (a double-clicked "Empty
    // trash", two API calls) both get this far, and refunding what was read
    // credited the owner twice, a quota that went down by more than was freed.
    // Each batch's rows and their refunds go in ONE transaction: a quota
    // recount (which locks the account row first) sees either both or neither.
    let handed: std::collections::HashMap<Uuid, &DeletableMedia> = rows.iter().map(|r| (r.id, r)).collect();
    for batch in removable.chunks(ROW_BATCH) {
        let mut tx = db.begin().await?;
        let gone: Vec<GoneRow> = sqlx::query_as(
            r#"delete from "uploads" where "uploads"."id" = any($1)
               returning "id", "owner_id", "size", "storage_key", "thumb_key""#,
        )
        .bind(batch)
        .fetch_all(&mut *tx)
        .await?;
        // owner id -> bytes to refund; in one order, so two of these never
        // wait on each other's accounts.
        let mut refunds: std::collections::BTreeMap<&str, i64> = std::collections::BTreeMap::new();
        for row in &gone {
            if let Some(owner) = row.owner_id.as_deref() {
                *refunds.entry(owner).or_insert(0) += row.size;
            }
        }
        for (owner, amount) in &refunds {
            refund_quota(&mut tx, owner, *amount).await?;
        }
        tx.commit().await?;
        for row in &gone {
            if let Some(read) = handed.get(&row.id) {
                delete_moved_objects(db, storage, read, row).await;
            }
        }
        clear_late_derivatives(storage, gone.iter().map(|row| row.id)).await;
    }
    Ok(BulkDeleteResult { deleted: removable.len() as i64, bytes, failed })
}

/// Permanently delete a single media: storage object + row, and refund quota.
pub async fn delete_media_hard(db: &PgPool, storage: &dyn StorageDriver, media: &DeletableMedia) -> anyhow::Result<()> {
    // The file may already be gone.
    if shared_objects(db, std::slice::from_ref(media)).await?.is_empty() {
        let _ = storage.delete(&media.storage_key).await;
    }
    if let Some(thumb) = media.thumb_key.as_deref() {
        let _ = storage.delete(thumb).await;
    }
    purge_derived(storage, &media.id.to_string()).await;
    // Refunded only when this call removed the row (see `delete_media_bulk`):
    // a second delete of the same file credits nothing.
    // The row and its refund in one transaction (see `delete_media_bulk`).
    let mut tx = db.begin().await?;
    let gone: Option<GoneRow> = sqlx::query_as(
        r#"delete from "uploads" where "uploads"."id" = $1
           returning "id", "owner_id", "size", "storage_key", "thumb_key""#,
    )
    .bind(media.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(gone) = gone else {
        return Ok(());
    };
    // No owner means the file outlived its account: no quota counter to credit.
    if let Some(owner) = gone.owner_id.as_deref() {
        refund_quota(&mut tx, owner, gone.size).await?;
    }
    tx.commit().await?;
    delete_moved_objects(db, storage, media, &gone).await;
    clear_late_derivatives(storage, [media.id]).await;
    Ok(())
}

/// Not upstream: the cached conversions of deleted files, once more. They go before the row
/// does (a crash in between leaves none behind), so a conversion that ended in between still
/// found the row and kept its copy (`derived_cache::keep_derived`); nobody would find it again.
pub(crate) async fn clear_late_derivatives(storage: &dyn StorageDriver, ids: impl IntoIterator<Item = Uuid>) {
    let ids: Vec<Uuid> = ids.into_iter().collect();
    for slice in ids.chunks(STORAGE_CONCURRENCY) {
        let cleared = slice.iter().map(|id| async move { purge_derived(storage, &id.to_string()).await });
        futures_util::future::join_all(cleared).await;
    }
}

/// A row as its permanent delete removed it.
#[derive(sqlx::FromRow)]
struct GoneRow {
    id: Uuid,
    owner_id: Option<String>,
    size: i64,
    storage_key: String,
    thumb_key: Option<String>,
}

/// The objects of the row the delete REMOVED, when they are no longer the
/// ones the caller read (and already deleted). Between that read and the
/// delete, the file-vault pass (switching encryption on or off) or an in-place
/// conversion may have pointed the row at a new object and retired the old
/// one; deleting only the old key left the new one in storage with nothing
/// pointing at it: the bytes of a file deleted "forever", in plaintext after a
/// pass that decrypts. A key some other row still points at is never touched.
async fn delete_moved_objects(db: &PgPool, storage: &dyn StorageDriver, read: &DeletableMedia, gone: &GoneRow) {
    let moved = [
        Some(gone.storage_key.as_str()).filter(|k| *k != read.storage_key),
        gone.thumb_key.as_deref().filter(|k| !k.is_empty() && Some(*k) != read.thumb_key.as_deref()),
    ];
    for key in moved.into_iter().flatten() {
        match crate::vault::store::is_referenced(db, key).await {
            Ok(false) => {
                if let Err(err) = storage.delete(key).await
                    && !is_missing_object_error(&err)
                {
                    tracing::error!("[delete] object left behind: {key} {err:#}");
                }
            }
            Ok(true) => {}
            Err(err) => tracing::error!("[delete] object left behind: {key} {err}"),
        }
    }
}

/// Soft-delete (move to trash). `WHERE deleted_at IS NULL` so trashing
/// something already in the trash does not re-stamp it (the stamp is what the
/// thirty-day sweeper counts from). The cached conversions go now.
pub async fn soft_delete_media(db: &PgPool, storage: &dyn StorageDriver, id: Uuid) -> anyhow::Result<()> {
    stamp_deleted(db, id).await?;
    purge_derived(storage, &id.to_string()).await;
    Ok(())
}

/// [`soft_delete_media`] with upstream's lazy `getStorage()`: the purge
/// swallows a storage driver that cannot be built, the stamp still lands.
pub async fn soft_delete_media_lazy(db: &PgPool, storage: &crate::storage::Storage, id: Uuid) -> anyhow::Result<()> {
    stamp_deleted(db, id).await?;
    crate::media::derived_cache::purge_derived_lazy(storage, &id.to_string()).await;
    Ok(())
}

/// Not upstream: [`soft_delete_media_lazy`] for many files, in one statement. The rows are
/// locked in one order: two of these about the same files wait for one another instead of
/// deadlocking.
pub async fn soft_delete_many(db: &PgPool, storage: &crate::storage::Storage, ids: &[Uuid]) -> anyhow::Result<()> {
    sqlx::query(
        r#"update "uploads" set "deleted_at" = $1 where "id" in (
             select "id" from "uploads" where "id" = any($2) and "deleted_at" is null order by "id" for update)"#,
    )
    .bind(JsDate::now())
    .bind(ids)
    .execute(db)
    .await?;
    if let Ok(driver) = storage.get() {
        let purge = |id: &Uuid| {
            let (driver, id) = (driver.clone(), id.to_string());
            async move { purge_derived(driver.as_ref(), &id).await }
        };
        futures_util::stream::iter(ids.iter().map(purge)).buffer_unordered(16).collect::<Vec<()>>().await;
    }
    Ok(())
}

/// Not upstream: [`restore_media`] for many files, in one statement. The ones that came
/// back: a file may have been deleted for good meanwhile.
pub async fn restore_many(db: &PgPool, ids: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        r#"update "uploads" set "deleted_at" = null where "id" in (
             select "id" from "uploads" where "id" = any($1) order by "id" for update) returning "id""#,
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

async fn stamp_deleted(db: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"update "uploads" set "deleted_at" = $1 where ("uploads"."id" = $2 and "uploads"."deleted_at" is null)"#,
    )
    .bind(JsDate::now())
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Back out of the trash. False when the file has gone for good meanwhile (the sweep, or
/// another window's "Delete forever"). Not upstream: that answered "restored" there.
pub async fn restore_media(db: &PgPool, id: Uuid) -> anyhow::Result<bool> {
    let restored = sqlx::query(r#"update "uploads" set "deleted_at" = null where "uploads"."id" = $1"#)
        .bind(id)
        .execute(db)
        .await?;
    Ok(restored.rows_affected() > 0)
}
