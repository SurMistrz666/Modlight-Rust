//! Not upstream: what a server that was stopped in the middle of its work left in
//! `UPLOAD_TMP_PATH`.
//!
//! A file sent to the API is written there until it is complete, and ffmpeg and "Remove
//! metadata" work in a folder of their own beside it. Whoever made one of them removes it,
//! also when it fails, but not when the process ends under it: an update or a restart waits
//! ten seconds for a long upload, a crash not at all. What there was of the file then stayed
//! for ever, gigabytes with the years, listed nowhere, and for an account with encrypted
//! files it was their plain content.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// Left behind is what nobody has written to for so long. (No conversion may take that
/// long, and no upload is that slow.)
const LEFT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

pub const TEMP_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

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
        if !ours || !is_left(&path, now) {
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

/// `upload::sharex` names its file with a UUID.
fn is_upload(name: &str) -> bool {
    name.len() == 36 && uuid::Uuid::parse_str(name).is_ok()
}

/// `media::av_workspace`: `av-` or `strip-` and six letters or digits.
fn is_workspace(name: &str) -> bool {
    let end = name.strip_prefix("av-").or_else(|| name.strip_prefix("strip-"));
    end.is_some_and(|end| end.len() == 6 && end.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Neither it nor, in a folder, any file of it was written to lately.
fn is_left(path: &Path, now: SystemTime) -> bool {
    let old = |path: &Path| {
        let written = std::fs::symlink_metadata(path).and_then(|m| m.modified());
        written.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age >= LEFT_AFTER))
    };
    old(path) && std::fs::read_dir(path).map_or(true, |files| files.flatten().all(|file| old(&file.path())))
}

#[cfg(test)]
mod tests {
    use super::*;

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
