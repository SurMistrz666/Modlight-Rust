//! Not upstream, whose list goes with the app: the rows of the Download tab that are not done,
//! between two runs of the app. `Downloads.json` in the profile has them from the moment they
//! are in the list, so a crash does not take them either.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "Downloads.json";

/// How a kept row stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stand {
    /// It ran, or waited for its turn.
    Waiting,
    Paused,
    Failed,
}

/// What a row has from the list its video was chosen from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct FromList {
    /// The list, by its name, when others were chosen with it.
    pub name: String,
    /// What the names of its files begin with: "07 - ".
    pub prefix: String,
    /// The folder on Modlight it is for, by its name.
    pub folder: String,
}

impl FromList {
    fn is_none(&self) -> bool {
        *self == FromList::default()
    }
}

/// One row (`DownloadItem::kept`), its choices by the names they have in the settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct KeptRow {
    pub url: String,
    pub state: Stand,
    pub destination: String,
    pub media_kind: String,
    pub quality: String,
    pub audio_format: String,
    pub folder: PathBuf,
    pub scratch: bool,
    pub title: String,
    #[serde(default, skip_serializing_if = "FromList::is_none")]
    pub list: FromList,
    /// Its place among those that wait: the lowest runs first.
    #[serde(default)]
    pub turn: u64,
    /// Of a paused one.
    pub percent: f64,
    /// Why it failed, and what would help.
    pub reason: String,
    pub needs_sign_in: bool,
    pub needs_update: bool,
    pub runs: u32,
    pub files: Vec<PathBuf>,
    pub delivered: usize,
    pub unfinished: Option<PathBuf>,
}

/// The rows of the last run. A file that cannot be read, or a row of it, is none.
pub fn read(profile: &Path) -> Vec<KeptRow> {
    let path = profile.join(FILE_NAME);
    let read = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => Err(error.to_string()),
    };
    let rows: Vec<serde_json::Value> = read.unwrap_or_else(|error| {
        log::warn!("The list of downloads could not be read: {error}");
        Vec::new()
    });
    let rows = rows.into_iter().map(serde_json::from_value);
    rows.filter_map(|row| {
        row.inspect_err(|error| log::warn!("A download could not be read: {error}"))
            .ok()
    })
    .collect()
}

/// These are the rows now. No file for none.
pub fn write(profile: &Path, rows: &[KeptRow]) {
    let path = profile.join(FILE_NAME);
    let rows: Vec<_> = rows
        .iter()
        .filter_map(|row| serde_json::to_value(row).ok())
        .collect();
    let written = if rows.is_empty() {
        std::fs::remove_file(&path)
    } else {
        // Moved over the old one: a process killed half way leaves that one.
        let temporary = profile.join(format!("{FILE_NAME}.tmp"));
        std::fs::write(
            &temporary,
            format!("{:#}\n", serde_json::Value::Array(rows)),
        )
        .and_then(|()| std::fs::rename(&temporary, &path))
    };
    if let Err(error) = written
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("The list of downloads could not be kept: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_read_does_not_stop_the_rest() {
        let profile = tempfile::tempdir().unwrap();
        assert!(read(profile.path()).is_empty());
        let row = KeptRow {
            url: "https://vimeo.com/1".into(),
            state: Stand::Paused,
            destination: "Disk".into(),
            media_kind: "Video".into(),
            quality: "Best".into(),
            audio_format: "M4a".into(),
            folder: "/d".into(),
            scratch: false,
            title: "Żółw \"1\"".into(),
            list: FromList {
                name: "Lista".into(),
                ..FromList::default()
            },
            turn: 3,
            percent: 41.5,
            reason: String::new(),
            needs_sign_in: false,
            needs_update: false,
            runs: 1,
            files: Vec::new(),
            delivered: 0,
            unfinished: Some("/d/a.mp4".into()),
        };
        write(profile.path(), &[row.clone(), row.clone()]);
        assert_eq!(read(profile.path()), [row.clone(), row.clone()]);

        let path = profile.path().join(FILE_NAME);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("Paused", "Dreaming", 1)).unwrap();
        assert_eq!(read(profile.path()), [row]);
        std::fs::write(&path, &text[..text.len() / 2]).unwrap();
        assert!(read(profile.path()).is_empty());
        write(profile.path(), &[]);
        assert!(!path.exists());
        write(profile.path(), &[]);
    }
}
