//! Port of `lib/media/derived-cache.ts`: cache for files we DERIVE from an
//! upload (format conversions, posters, motion tiles, timelines).
//!
//! `/convert` is public for every published file, uncached, and costs seconds
//! of CPU per call. Without a cache the cheapest denial of service against this
//! deployment is a `for` loop over one link, and every honest second click pays
//! full price too.
//!
//! Four properties, and each one is a rule the rest of the app already relies on:
//!
//!  1. CONTENT-ADDRESSED. The key carries a sha256 of the source bytes (or the
//!     row's checksum) plus a variant tag naming the target AND the encoder
//!     settings.
//!  2. OUTSIDE THE QUOTA. Derived objects live under `derived/`, never under a
//!     user's tag, and the admin's stray file scan skips the prefix.
//!  3. CLEANED UP WITH THE SOURCE. One prefix per upload id, one
//!     `delete_prefix` on delete, on trash, and on the retention purge.
//!  4. NEVER FOR A RESTRICTED FILE. A password, an expiry, a view cap or an
//!     unpublished flag means the bytes are gated, and a cache entry is a copy
//!     that outlives the gate.
//!
//! Every read and write takes the lazily built [`Storage`] and swallows a
//! driver that cannot be built, as upstream's `getStorage()` inside its `try`.

use std::path::Path;

use bytes::Bytes;
use sha2::{Digest, Sha256};

use crate::storage::{ByteStream, Storage, StorageDriver, bytes_stream};

/// Everything derived lives under this one prefix. Never a user tag.
pub const DERIVED_PREFIX: &str = "derived";

/// Bumped when the meaning of a cached object changes for reasons the variant
/// tag cannot express.
pub const CACHE_EPOCH: &str = "1";

/// Everything cached for one upload. Handed straight to `delete_prefix`.
pub fn derived_prefix_for(upload_id: &str) -> String {
    format!("{DERIVED_PREFIX}/{upload_id}/")
}

/// Where one derived artefact lives.
pub fn derived_key(upload_id: &str, content_hash: &str, variant: &str, ext: &str) -> String {
    format!("{}{content_hash}.{CACHE_EPOCH}.{variant}.{ext}", derived_prefix_for(upload_id))
}

/// `CacheableMedia`: what decides whether a derivative may be kept.
#[derive(Debug, Clone, Copy)]
pub struct CacheableMedia<'a> {
    pub published: bool,
    pub password_hash: Option<&'a str>,
    pub expires_at: Option<crate::db::types::JsDate>,
    pub max_views: Option<i32>,
    /// Not upstream: the owner's file vault covers it (docs/ENCRYPTION.md):
    /// nothing derived from its bytes is ever kept.
    pub vaulted: bool,
}

impl<'a> From<&'a crate::db::models::Upload> for CacheableMedia<'a> {
    fn from(u: &'a crate::db::models::Upload) -> Self {
        CacheableMedia {
            published: u.published,
            password_hash: u.password_hash.as_deref(),
            expires_at: u.expires_at,
            max_views: u.max_views,
            vaulted: u.is_vaulted(),
        }
    }
}

/// `mayCacheDerived(media)`: only an ordinary public file may have a cached
/// derivative; a copy of a gated file would outlive its gate (and an expiry
/// deletes no row, so nothing would chase it).
pub fn may_cache_derived(media: CacheableMedia<'_>) -> bool {
    media.published
        && media.password_hash.is_none_or(str::is_empty)
        && media.expires_at.is_none()
        && media.max_views.is_none()
        && !media.vaulted
}

/// sha256 of the bytes, hex. The content half of the address.
pub fn content_hash(buf: &[u8]) -> String {
    hex::encode(Sha256::digest(buf))
}

/// `readDerived(key)`: cached bytes, or `None` on a miss (or on any storage
/// trouble - a miss is safe).
pub async fn read_derived(storage: &Storage, key: &str) -> Option<Bytes> {
    let driver = storage.get().ok()?;
    driver.read_buffer(key).await.ok()
}

/// `writeDerived(key, body)`: best effort; a cache that cannot be written is
/// still a working conversion.
pub async fn write_derived(storage: &Storage, key: &str, body: Bytes) {
    if let Ok(driver) = storage.get() {
        let _ = driver.write(key, bytes_stream(body)).await;
    }
}

/// `writeDerivedFile(key, localPath)`: cache a derived file that lives on
/// local disk, without loading it. A remux is the same size as its source - up
/// to 512 MB - so the video path hands storage a STREAM of a COPY (the file
/// itself stays where it is: the response streams it afterwards). Best effort.
pub async fn write_derived_file(storage: &Storage, key: &str, local_path: &Path) {
    let Ok(driver) = storage.get() else { return };
    let Ok(file) = tokio::fs::File::open(local_path).await else { return };
    let body: ByteStream =
        Box::pin(tokio_util::io::ReaderStream::with_capacity(file, crate::storage::local::READ_CHUNK));
    let _ = driver.write(key, body).await;
}

/// Whether the row says NOW that a derivative of this upload may be kept. False for a file
/// that is gone or in the trash, and when the database does not say.
async fn may_cache_now(db: &sqlx::PgPool, upload_id: uuid::Uuid) -> bool {
    type Row = (bool, Option<String>, Option<crate::db::types::JsDate>, Option<i32>, Option<String>, Option<String>);
    let row: Option<Row> = sqlx::query_as(
        r#"select "published", "password_hash", "expires_at", "max_views", "encryption",
                  (select "state" from "file_vaults" where "file_vaults"."user_id" = "uploads"."owner_id")
           from "uploads" where "uploads"."id" = $1 and "uploads"."deleted_at" is null"#,
    )
    .bind(upload_id)
    .fetch_optional(db)
    .await
    .unwrap_or_default();
    row.is_some_and(|(published, password_hash, expires_at, max_views, encryption, vault)| {
        let gated = vault.as_deref().and_then(crate::vault::VaultState::parse).is_some_and(|s| s.is_gated());
        may_cache_derived(CacheableMedia {
            published,
            password_hash: password_hash.as_deref(),
            expires_at,
            max_views,
            vaulted: gated || encryption.is_some_and(|e| !e.is_empty()),
        })
    })
}

/// Keep a derivative of an upload, if and for as long as it may have one.
///
/// Not upstream, which asked whether it may before the work and wrote after it. The work on
/// a video takes minutes; a file encrypted, deleted or given a password meanwhile got a
/// plain copy written after its cache had been cleared, and nothing cleared it again. The
/// row is read once more before the write and once more after it: whatever changes the file
/// later than that clears the cache itself.
pub async fn keep_derived(state: &crate::state::AppState, upload_id: uuid::Uuid, key: &str, body: Bytes) {
    if may_cache_now(&state.db, upload_id).await {
        write_derived(&state.storage, key, body).await;
        forget_if_gated(state, upload_id, key).await;
    }
}

/// [`keep_derived`] for a file on local disk ([`write_derived_file`]).
pub async fn keep_derived_file(state: &crate::state::AppState, upload_id: uuid::Uuid, key: &str, local_path: &Path) {
    if may_cache_now(&state.db, upload_id).await {
        write_derived_file(&state.storage, key, local_path).await;
        forget_if_gated(state, upload_id, key).await;
    }
}

async fn forget_if_gated(state: &crate::state::AppState, upload_id: uuid::Uuid, key: &str) {
    if !may_cache_now(&state.db, upload_id).await
        && let Ok(driver) = state.storage.get()
    {
        let _ = driver.delete(key).await;
    }
}

/// `readDerivedStream(key)`: a cached object as a stream plus its size, or
/// `None` on a miss. Size comes first and separately because the response
/// needs a Content-Length.
pub async fn read_derived_stream(storage: &Storage, key: &str) -> Option<(ByteStream, u64)> {
    let driver = storage.get().ok()?;
    let info = driver.stat(key).await.ok()??;
    if info.size == 0 {
        return None;
    }
    let stream = driver.read_stream(key, None).await.ok()?;
    Some((stream, info.size))
}

/// Drop everything derived from one upload. Safe to call for an id that has
/// none; a cache we failed to clear is dead weight, never a failed delete.
pub async fn purge_derived(storage: &dyn StorageDriver, upload_id: &str) {
    let _ = storage.delete_prefix(&derived_prefix_for(upload_id)).await;
}

/// [`purge_derived`] with upstream's lazy `getStorage()` inside the `try`: a
/// storage driver that cannot be built is swallowed like any other failure.
pub async fn purge_derived_lazy(storage: &crate::storage::Storage, upload_id: &str) {
    if let Ok(driver) = storage.get() {
        purge_derived(driver.as_ref(), upload_id).await;
    }
}

#[cfg(test)]
mod tests {
    //! tests/unit/derived-cache.test.ts
    use super::*;

    const UPLOAD: &str = "6f1c0f2e-0f3a-4a1a-9d3e-2f0d8c9a1b22";

    #[test]
    fn where_a_derived_file_lives() {
        let key = derived_key(UPLOAD, &content_hash(b"x"), "png", "png");
        assert!(key.starts_with(&format!("{DERIVED_PREFIX}/")));
        assert!(key.starts_with(&derived_prefix_for(UPLOAD)));
        let hash = content_hash(b"x");
        for variant in ["png", "pdf", "webp-anim", "avif"] {
            let ext = variant.split('-').next().unwrap();
            assert!(derived_key(UPLOAD, &hash, variant, ext).starts_with(&derived_prefix_for(UPLOAD)));
        }
        assert!(derived_prefix_for(UPLOAD).ends_with('/'));
        let (a, b) = (content_hash(b"one"), content_hash(b"two"));
        assert_ne!(a, b);
        assert_ne!(derived_key(UPLOAD, &a, "png", "png"), derived_key(UPLOAD, &b, "png", "png"));
        assert_ne!(derived_key(UPLOAD, &a, "webp", "webp"), derived_key(UPLOAD, &a, "webp-anim", "webp"));
        let h = content_hash(b"same bytes");
        assert_eq!(derived_key(UPLOAD, &h, "pdf", "pdf"), derived_key(UPLOAD, &h, "pdf", "pdf"));
    }

    #[test]
    fn what_may_be_cached() {
        let open =
            CacheableMedia { published: true, password_hash: None, expires_at: None, max_views: None, vaulted: false };
        assert!(may_cache_derived(open));
        assert!(!may_cache_derived(CacheableMedia { published: false, ..open }));
        assert!(!may_cache_derived(CacheableMedia { password_hash: Some("scrypt$..."), ..open }));
        assert!(!may_cache_derived(CacheableMedia { expires_at: Some(crate::db::types::JsDate::now()), ..open }));
        assert!(!may_cache_derived(CacheableMedia { max_views: Some(1), ..open }));
        // Not upstream: a file of an encrypted account (docs/ENCRYPTION.md).
        assert!(!may_cache_derived(CacheableMedia { vaulted: true, ..open }));
    }
}
