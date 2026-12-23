//! Not in upstream's app, only in its web panel: before a file somebody chose is uploaded,
//! the server is asked whether the account has that very content already. If it has, its link
//! is there at once, instead of a second copy after a long upload.
//!
//! This never stands in the way of an upload. Whatever goes wrong here (no answer, an old
//! server, a file that cannot be read) reads as "not there".

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use modlight_api::ExistingFile;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::tasks::context::TaskContext;

/// The longest a file is read for its checksum: some 40 GB of a built-in disk, 2 GB of a
/// slow external one.
const PATIENCE: Duration = Duration::from_secs(15);

/// By then it is known how fast the disk is, and whether the rest is worth waiting for.
const FIRST_LOOK: Duration = Duration::from_millis(500);

const PIECE: usize = 1024 * 1024;

/// Files read at the same time. Uploads have no limit of their own unless one is set, and a
/// folder of hundreds would have all of them compete for the disk.
static READERS: Semaphore = Semaphore::const_new(3);

/// The files of the signed-in account with the content of this one, oldest first.
pub async fn find(
    ctx: &TaskContext,
    path: PathBuf,
    cancel: &CancellationToken,
) -> Vec<ExistingFile> {
    let Some(credential) = ctx.credential() else {
        return Vec::new();
    };
    let stop = cancel.clone();
    let turn = READERS.acquire().await;
    let sum = tokio::task::spawn_blocking(move || checksum(&path, || stop.is_cancelled())).await;
    drop(turn);
    let Ok(Some(sum)) = sum else {
        return Vec::new();
    };
    tokio::select! {
        () = cancel.cancelled() => Vec::new(),
        answer = ctx.api.files_with(&credential, &sum) => answer.unwrap_or_else(|error| {
            log::info!("Modlight: not known whether the server has this file: {error}");
            Vec::new()
        }),
    }
}

/// The SHA-256 of a file as the server keeps it. `None` for an empty file (one is like any
/// other), one that cannot be read, or would be read for too long, and when `stop` says so.
fn checksum(path: &Path, stop: impl Fn() -> bool) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    checksum_of(file, length, PATIENCE, stop)
}

fn checksum_of(
    mut file: impl Read,
    length: u64,
    patience: Duration,
    stop: impl Fn() -> bool,
) -> Option<String> {
    if length == 0 {
        return None;
    }
    // Not the `sha2` crate, which does without the processor's own instructions on ARM:
    // 480 MB a second where this one does 3,000.
    let mut sum = digest::Context::new(&digest::SHA256);
    let mut piece = vec![0u8; PIECE.min(length as usize).max(1)];
    let started = Instant::now();
    let mut read = 0u64;
    loop {
        if stop() {
            return None;
        }
        let count = match file.read(&mut piece) {
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if count == 0 {
            break;
        }
        sum.update(&piece[..count]);
        read += count as u64;
        let spent = started.elapsed();
        if spent > FIRST_LOOK.min(patience) {
            let whole = spent.as_secs_f64() * (length.max(read) as f64 / read as f64);
            if whole > patience.as_secs_f64() {
                return None;
            }
        }
    }
    Some(hex::encode(sum.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_the_servers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "abc").unwrap();
        assert_eq!(
            checksum(&path, || false).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        let long: Vec<u8> = (0..3 * PIECE + 17).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &long).unwrap();
        use sha2::Digest;
        assert_eq!(
            checksum(&path, || false),
            Some(hex::encode(sha2::Sha256::digest(&long)))
        );
        assert_eq!(checksum(&path, || true), None, "stopped");
        std::fs::write(&path, "").unwrap();
        assert_eq!(checksum(&path, || false), None, "every empty file is alike");
        assert_eq!(checksum(&dir.path().join("gone"), || false), None);
    }

    /// A slow disk: 1 MB in 20 ms, and a file of 10 GB. Known after the first look, not
    /// after all the patience.
    #[test]
    fn a_file_that_takes_too_long_is_given_up_early() {
        struct Slow;
        impl Read for Slow {
            fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(20));
                into.fill(1);
                Ok(into.len())
            }
        }
        let started = Instant::now();
        let sum = checksum_of(Slow, 10 << 30, Duration::from_secs(5), || false);
        assert_eq!(sum, None);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }
}
