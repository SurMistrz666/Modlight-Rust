//! Not upstream: what a server that was stopped in the middle of its work left in
//! `UPLOAD_TMP_PATH` ([`sweep`]) and in its storage ([`sweep_parts`]).
//!
//! A file sent to the API is written there until it is complete, and ffmpeg and "Remove
//! metadata" work in a folder of their own beside it. Whoever made one of them removes it,
//! also when it fails, but not when the process ends under it: an update or a restart waits
//! ten seconds for a long upload, a crash not at all. What there was of the file then stayed
//! for ever, gigabytes with the years, listed nowhere, and for an account with encrypted
//! files it was their plain content.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Left behind is what nobody has written to for so long. (No conversion may take that
/// long, and no upload is that slow.)
const LEFT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

pub const TEMP_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// An object is written into the local storage under another name until it is whole
/// (`storage::local`), by this server alone and from its own disk: one that nobody has
/// written to for so long is never finished.
const PART_LEFT_AFTER: Duration = Duration::from_secs(60 * 60);

/// How long after its start the server looks for them, once: whatever the last one left is
/// old enough by then. Not every hour, it goes through the whole storage.
pub const PART_SWEEP_DELAY: Duration = Duration::from_secs(70 * 60);

/// Remove it, and say how many files and folders it was. Only what this server names so:
/// the folder may be one that others use too (`/tmp`), and the unfinished uploads of the
/// download area in it have rules of their own ([`crate::downloads`]).
pub async fn sweep(dir: &Path, now: SystemTime) -> usize {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || sweep_folder(&dir, now)).await.unwrap_or(0)
}

fn sweep_folder(dir: &Path, now: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut swept = 0;
    for entry in entries.flatten() {
        // (Of a link itself, not of what it points at.)
        let (Ok(kind), name) = (entry.file_type(), entry.file_name()) else { continue };
        let name = name.to_string_lossy();
        let ours = (kind.is_file() && is_upload(&name)) || (kind.is_dir() && is_workspace(&name));
        let path = entry.path();
        if !ours || !is_left(&path, now, LEFT_AFTER) {
            continue;
        }
        let removed = if kind.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        match removed {
            Ok(()) => swept += 1,
            Err(err) => tracing::warn!("[tmp] could not remove {}: {err}", path.display()),
        }
    }
    swept
}

/// Remove the parts of objects that a server which was killed left in the local storage, and
/// say how many. Each is as large as what there was of the object (a film that was being
/// encrypted, copied from another disk or converted), and nothing else ever removed one: the
/// scan of the storage in the panel only counts it.
pub async fn sweep_parts(storage: &Path, now: SystemTime) -> usize {
    let storage = storage.to_path_buf();
    tokio::task::spawn_blocking(move || sweep_tree(storage, now)).await.unwrap_or(0)
}

fn sweep_tree(storage: PathBuf, now: SystemTime) -> usize {
    let (mut swept, mut folders) = (0, vec![storage]);
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let (Ok(kind), path) = (entry.file_type(), entry.path()) else { continue };
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file()
                && crate::storage::local::is_part(&entry.file_name().to_string_lossy())
                && is_left(&path, now, PART_LEFT_AFTER)
            {
                match std::fs::remove_file(&path) {
                    Ok(()) => swept += 1,
                    Err(err) => tracing::warn!("[storage] could not remove {}: {err}", path.display()),
                }
            }
        }
    }
    swept
}

/// `upload::sharex` names its file with a UUID.
fn is_upload(name: &str) -> bool {
    name.len() == 36 && uuid::Uuid::parse_str(name).is_ok()
}

/// `media::av_workspace`: `av-` or `strip-` and six letters or digits.
fn is_workspace(name: &str) -> bool {
    let end = name.strip_prefix("av-").or_else(|| name.strip_prefix("strip-"));
    end.is_some_and(|end| end.len() == 6 && end.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Neither it nor, in a folder, any file of it was written to for so long.
fn is_left(path: &Path, now: SystemTime, after: Duration) -> bool {
    let old = |path: &Path| {
        let written = std::fs::symlink_metadata(path).and_then(|m| m.modified());
        written.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age >= after))
    };
    old(path) && std::fs::read_dir(path).map_or(true, |files| files.flatten().all(|file| old(&file.path())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server killed while it was writing an object left what there was of it for good.
    #[tokio::test]
    async fn parts_nobody_writes_to_leave_the_storage() {
        use crate::storage::{LocalDriver, StorageDriver};
        use futures_util::StreamExt;

        let dir = tempfile::tempdir().unwrap();
        let driver = LocalDriver::new(dir.path().to_str().unwrap());
        let names = |folder: &str| {
            let entries = std::fs::read_dir(dir.path().join(folder)).into_iter().flatten().flatten();
            entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        for (folder, key) in [("tag", "tag/film-0011.mp4"), ("derived/id", "derived/id/x.webp")] {
            let half = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"half of it"))]);
            let mut write = driver.write(key, Box::pin(half.chain(futures_util::stream::pending())));
            while names(folder).is_empty() {
                assert!(tokio::time::timeout(Duration::from_millis(20), &mut write).await.is_err());
            }
            // Killed: nothing of it is run any more, not even what tidies up.
            std::mem::forget(write);
        }
        let others = ["film-0022.part", ".hidden", ".0123456789abcdef.part.mp4"];
        for name in others {
            std::fs::write(dir.path().join("tag").join(name), b"not a part").unwrap();
        }
        let hours = |n: u64| SystemTime::now() + Duration::from_secs(n * 60 * 60);
        assert_eq!(sweep_parts(dir.path(), hours(0)).await, 0);
        assert_eq!((names("tag").len(), names("derived/id").len()), (4, 1));
        assert_eq!(sweep_parts(dir.path(), hours(2)).await, 2);
        assert_eq!((names("tag").len(), names("derived/id").len()), (3, 0));
    }

    #[test]
    fn only_what_this_server_names_so() {
        assert!(is_upload("921368b8-5fa2-43ef-86a1-c143af340aa5"));
        for name in ["921368b85fa243ef86a1c143af340aa5", "notes.txt", "", "921368b8-5fa2-43ef-86a1-c143af340aa5.mp4"] {
            assert!(!is_upload(name), "{name}");
        }
        assert!(is_workspace("av-Xy12Zq") && is_workspace("strip-000000"));
        for name in ["av-", "av-Xy12Z", "av-Xy12Zqq", "av-Xy12Z.", "releases", "strip", "my-av-Xy12Zq"] {
            assert!(!is_workspace(name), "{name}");
        }
    }
}
