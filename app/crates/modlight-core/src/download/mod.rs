//! The Download tab's engine (`ShareX/Presentation/Download`): addresses, formats, the
//! yt-dlp run, its errors, the YouTube cookie jar, finding the tools, and the queue's
//! rows. The window side is `modlight-app::download_tab`.

pub mod cookies;
pub mod error;
pub mod format;
pub mod item;
pub mod kept;
pub mod link;
pub mod listing;
pub mod run;
pub mod tool;
pub mod version_check;

use serde_json::{Value, json};

use crate::config::AppConfig;
pub use format::{AudioFormat, DownloadFormat, MediaKind, Quality};
pub use link::DownloadLink;

/// Where a finished download ends up (`DownloadDestination`). One setting for the tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Destination {
    /// Keep the file on this computer and do nothing else. The default.
    #[default]
    Disk,
    /// Upload it and put the link on the clipboard, the way a capture goes.
    Modlight,
    /// Both: the file stays here and a copy goes up.
    Both,
}

impl Destination {
    pub const ALL: [Destination; 3] = [Destination::Disk, Destination::Modlight, Destination::Both];

    pub fn name(self) -> &'static str {
        match self {
            Destination::Disk => "Disk",
            Destination::Modlight => "Modlight",
            Destination::Both => "Both",
        }
    }
}

/// An enum member as Newtonsoft may have written it: its name, or its number.
fn read_enum<T: Copy>(
    config: &AppConfig,
    member: &str,
    all: &[T],
    name: fn(T) -> &'static str,
) -> Option<T> {
    match config.get(member)? {
        Value::String(text) => all
            .iter()
            .copied()
            .find(|v| name(*v).eq_ignore_ascii_case(text)),
        Value::Number(number) => number.as_u64().and_then(|i| all.get(i as usize).copied()),
        _ => None,
    }
}

/// The `ApplicationConfig` members of the Download tab.
pub mod settings {
    use super::*;

    pub fn destination(config: &AppConfig) -> Destination {
        read_enum(
            config,
            "DownloadDestination",
            &Destination::ALL,
            Destination::name,
        )
        .unwrap_or_default()
    }

    pub fn set_destination(config: &mut AppConfig, value: Destination) {
        config.set("DownloadDestination", json!(value.name()));
    }

    pub fn media_kind(config: &AppConfig) -> MediaKind {
        read_enum(
            config,
            "DownloadMediaKind",
            &MediaKind::ALL,
            MediaKind::name,
        )
        .unwrap_or_default()
    }

    pub fn set_media_kind(config: &mut AppConfig, value: MediaKind) {
        config.set("DownloadMediaKind", json!(value.name()));
    }

    pub fn video_quality(config: &AppConfig) -> Quality {
        read_enum(config, "DownloadVideoQuality", &Quality::ALL, Quality::name).unwrap_or_default()
    }

    pub fn set_video_quality(config: &mut AppConfig, value: Quality) {
        config.set("DownloadVideoQuality", json!(value.name()));
    }

    pub fn audio_format(config: &AppConfig) -> AudioFormat {
        read_enum(
            config,
            "DownloadAudioFormat",
            &AudioFormat::ALL,
            AudioFormat::name,
        )
        .unwrap_or_default()
    }

    pub fn set_audio_format(config: &mut AppConfig, value: AudioFormat) {
        config.set("DownloadAudioFormat", json!(value.name()));
    }

    /// The folder every download goes to, or empty for "ask me".
    pub fn folder(config: &AppConfig) -> String {
        config
            .get("DownloadFolder")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    pub fn set_folder(config: &mut AppConfig, value: &str) {
        config.set("DownloadFolder", json!(value.trim()));
    }

    /// Not upstream: whether the videos of a list go to a folder of their own.
    pub fn list_in_folder(config: &AppConfig) -> bool {
        let member = config.get("DownloadListInFolder");
        member.and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn set_list_in_folder(config: &mut AppConfig, value: bool) {
        config.set("DownloadListInFolder", json!(value));
    }

    /// Not upstream: whether the names of their files begin with their places in the list.
    pub fn list_numbered(config: &AppConfig) -> bool {
        let member = config.get("DownloadListNumbered");
        member.and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn set_list_numbered(config: &mut AppConfig, value: bool) {
        config.set("DownloadListNumbered", json!(value));
    }

    /// `BinaryUnits`: local sizes in KiB and MiB.
    pub fn binary_units(config: &AppConfig) -> bool {
        config
            .get("BinaryUnits")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// What a row queued right now would be asked to fetch (`CurrentFormat`).
    pub fn current_format(config: &AppConfig) -> DownloadFormat {
        DownloadFormat::new(
            media_kind(config),
            video_quality(config),
            audio_format(config),
        )
    }
}

/// Where a Modlight-only download's copy lives until the upload has had it.
pub fn scratch_folder() -> std::path::PathBuf {
    std::env::temp_dir().join(crate::APP_NAME).join("Downloads")
}

/// The folder one such download writes into. Not upstream, which puts them all into
/// [`scratch_folder`]: yt-dlp leaves a file with the right name alone, so the same video
/// asked for again in another quality within a day went up in the old one.
pub fn scratch_folder_for_row() -> std::path::PathBuf {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    scratch_folder().join(format!("{:x}", now.as_nanos()))
}

/// How long such a copy may linger (`scratchLifetime`).
pub const SCRATCH_LIFETIME: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Yesterday's Modlight-only downloads, whose uploads finished long ago. Not upstream:
/// `waiting` stay, the files the upload queue still has to send (for up to two weeks), and
/// the folders of downloads that are not done.
pub fn sweep_scratch(folder: &std::path::Path, waiting: &[std::path::PathBuf]) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        if waiting.contains(&entry.path()) {
            continue;
        }
        // Of the entry itself: a link is neither a file nor a folder of ours.
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age > SCRATCH_LIFETIME);
        if meta.is_dir() {
            // A row's folder (`scratch_folder_for_row`): it goes when it is empty.
            sweep_scratch(&entry.path(), waiting);
            if old {
                let _ = std::fs::remove_dir(entry.path());
            }
        } else if old && meta.is_file() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_names_and_numbers_and_write_names() {
        let mut config = AppConfig::in_memory();
        assert_eq!(settings::destination(&config), Destination::Disk);
        assert_eq!(settings::video_quality(&config), Quality::Best);
        config.set("DownloadDestination", json!(2));
        assert_eq!(settings::destination(&config), Destination::Both);
        settings::set_destination(&mut config, Destination::Modlight);
        assert_eq!(config.get("DownloadDestination"), Some(&json!("Modlight")));
        settings::set_video_quality(&mut config, Quality::H720);
        assert_eq!(settings::video_quality(&config), Quality::H720);
        settings::set_media_kind(&mut config, MediaKind::Audio);
        settings::set_audio_format(&mut config, AudioFormat::Mp3);
        assert_eq!(
            settings::current_format(&config),
            DownloadFormat::new(MediaKind::Audio, Quality::H720, AudioFormat::Mp3)
        );
        settings::set_folder(&mut config, "  /Users/alex/Movies ");
        assert_eq!(settings::folder(&config), "/Users/alex/Movies");
        config.set("DownloadMediaKind", json!("Nonsense"));
        assert_eq!(settings::media_kind(&config), MediaKind::Video);
    }

    /// "Send to Modlight" with the server away: the upload queue takes the download and
    /// promises to send it once the connection is back, for up to two weeks. The sweep
    /// took the file from under it after a day, and the download was gone.
    #[test]
    fn a_download_that_waits_in_the_queue_is_not_swept() {
        use crate::upload::queue::{QueueAccount, TakeOver, UploadQueue};
        use crate::upload::store::QueueStore;
        use crate::upload::transport::ApiTransport;
        use std::sync::Arc;
        use std::time::{Duration, SystemTime};
        let (folder, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let two_days_old = |name: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, b"a video").unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            let then = SystemTime::now() - Duration::from_secs(48 * 3600);
            file.set_modified(then).unwrap();
            path
        };
        let (waits, sent) = (two_days_old("waits.mp4"), two_days_old("sent.mp4"));
        let queue = UploadQueue::new(
            QueueStore::new(profile.path()),
            Default::default(),
            Arc::new(ApiTransport::with_tus(
                modlight_api::Api::new("0.0.0").unwrap(),
                modlight_api::TusClient::new("0.0.0").unwrap(),
            )),
            Arc::new(|| false),
        );
        assert!(queue.try_take_over(TakeOver {
            file_name: "waits.mp4".into(),
            folder_id: None,
            file_path: Some(waits.clone()),
            data: None,
            answer: None,
            session: None,
            account: Some(QueueAccount {
                host: "http://127.0.0.1:1".into(),
                token: "token".into(),
                tag: "alex".into(),
                display_name: "Alex".into(),
            }),
        }));
        let waiting: Vec<std::path::PathBuf> = queue
            .snapshot()
            .into_iter()
            .map(|item| item.source_path.into())
            .collect();
        sweep_scratch(folder.path(), &waiting);
        assert!(!sent.exists(), "what was sent long ago goes");
        assert!(waits.is_file(), "what the queue still has to send stays");
    }

    /// Every download has a folder of its own now, and the sweep has to look into them.
    #[test]
    fn the_sweep_clears_the_folders_of_the_downloads_too() {
        use std::time::{Duration, SystemTime};
        assert_ne!(scratch_folder_for_row(), scratch_folder_for_row());
        assert_eq!(
            scratch_folder_for_row().parent(),
            Some(scratch_folder().as_path())
        );
        let root = tempfile::tempdir().unwrap();
        let then = SystemTime::now() - Duration::from_secs(48 * 3600);
        let row = |name: &str, old: bool| {
            let folder = root.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            let file = folder.join("clip.mp4");
            std::fs::write(&file, b"a video").unwrap();
            if old {
                let open = std::fs::File::options().write(true).open(&file).unwrap();
                open.set_modified(then).unwrap();
            }
            file
        };
        let (old, waits, new) = (row("a", true), row("b", true), row("c", false));
        // Paused two days ago.
        let paused = row("e", true);
        // One that a download is about to write into.
        let begun = root.path().join("d");
        std::fs::create_dir(&begun).unwrap();
        // A folder's own time can only be set on Unix.
        #[cfg(unix)]
        std::fs::File::open(old.parent().unwrap())
            .unwrap()
            .set_modified(then)
            .unwrap();
        let folder = paused.parent().unwrap().to_path_buf();
        sweep_scratch(root.path(), &[waits.clone(), folder]);
        assert!(!old.exists() && waits.is_file() && new.is_file() && begun.is_dir());
        assert!(
            paused.is_file(),
            "a download that is not done goes on from it"
        );
        #[cfg(unix)]
        assert!(!old.parent().unwrap().exists(), "an old, empty folder goes");
    }
}
