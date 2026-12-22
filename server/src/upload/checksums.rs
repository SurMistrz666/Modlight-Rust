//! Not upstream: the SHA-256 of files that came without one.
//!
//! Upstream takes it from the body of a ShareX upload and from a conversion, and never
//! from a tus upload: of everything the panel and the desktop app send there was none,
//! so the search for duplicates, and the question asked before an upload, did not see
//! the greater part of a library. Now an upload gets it as it is finished, and a scan
//! gives it to the older files that may have a twin.

use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::state::AppState;
use crate::storage::StorageDriver;

/// The largest file hashed while its upload waits for the answer: seconds, where the
/// disk is slow. A larger one gets its sum from a scan.
pub const AT_FINISH_MAX: i64 = 512 * 1024 * 1024;

/// Files hashed at a time by one scan (S3 answers each after a while).
const AT_ONCE: usize = 4;

/// The largest file a scan reads, for each second it may take. One that takes longer than
/// the scan would be read again, and paid for on S3, by every scan, and never to its end.
const PER_SECOND: i64 = 50 * 1024 * 1024;

/// Scans that read files at the same time; another one goes without.
static SCANS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Of a file on this disk.
pub async fn of_file(path: &Path) -> anyhow::Result<String> {
    let path = path.to_path_buf();
    let sum = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(path)?;
        let mut hash = Sha256::new();
        std::io::copy(&mut std::io::BufReader::with_capacity(1024 * 1024, &mut file), &mut hash)?;
        std::io::Result::Ok(hex::encode(hash.finalize()))
    });
    Ok(sum.await??)
}

/// Of bytes that are in memory anyway.
pub async fn of_bytes(bytes: Bytes) -> Option<String> {
    tokio::task::spawn_blocking(move || hex::encode(Sha256::digest(&bytes))).await.ok()
}

async fn of_object(storage: &dyn StorageDriver, key: &str) -> anyhow::Result<String> {
    let mut body = storage.read_stream(key, None).await?;
    let mut hash = Sha256::new();
    while let Some(chunk) = body.next().await {
        hash.update(&chunk?);
    }
    Ok(hex::encode(hash.finalize()))
}

/// Hash the account's files that have no checksum and may have a twin: another live file
/// of the same size. Smallest first, and for `patience` at most; the next scan goes on.
/// Files too large for that are left to a scan with more of it. Encrypted ones are left
/// alone (docs/ENCRYPTION.md section 10). Never fails a scan.
pub async fn fill_missing(state: &AppState, owner_id: &str, patience: Duration) -> usize {
    let Ok(_turn) = SCANS.try_acquire() else {
        return 0;
    };
    match fill(state, owner_id, patience).await {
        Ok(filled) => filled,
        Err(err) => {
            tracing::warn!("[duplicates] could not hash the files of {owner_id}: {err:#}");
            0
        }
    }
}

async fn fill(state: &AppState, owner_id: &str, patience: Duration) -> anyhow::Result<usize> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"select "id", "storage_key" from "uploads"
           where "owner_id" = $1 and "deleted_at" is null and "encryption" is null
             and ("checksum" is null or "checksum" = '') and "size" > 0 and "size" <= $2
             and "size" in (select "size" from "uploads" where "owner_id" = $1 and "deleted_at" is null
                            group by "size" having count(*) > 1)
           order by "size", "id" limit 5000"#,
    )
    .bind(owner_id)
    .bind(PER_SECOND * patience.as_secs() as i64)
    .fetch_all(&state.db)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let storage = state.storage.get()?;
    let one = |(id, key): (Uuid, String)| {
        let storage = storage.clone();
        async move {
            let sum = of_object(storage.as_ref(), &key).await?;
            // Not when the file was converted or encrypted meanwhile: the sum is of the
            // object that was read.
            let done = sqlx::query(
                r#"update "uploads" set "checksum" = $1
                   where "id" = $2 and "storage_key" = $3 and "encryption" is null
                     and ("checksum" is null or "checksum" = '')"#,
            )
            .bind(sum)
            .bind(id)
            .bind(&key)
            .execute(&state.db)
            .await?;
            anyhow::Ok(done.rows_affected() as usize)
        }
    };
    let mut hashed = futures_util::stream::iter(rows)
        .map(one)
        .buffer_unordered(AT_ONCE)
        .take_until(Box::pin(tokio::time::sleep(patience)));
    let mut filled = 0;
    while let Some(result) = hashed.next().await {
        match result {
            Ok(n) => filled += n,
            // An object that is missing says nothing about the others.
            Err(err) => tracing::debug!("[duplicates] a file could not be hashed: {err:#}"),
        }
    }
    Ok(filled)
}
