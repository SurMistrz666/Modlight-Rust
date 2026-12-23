//! The task flow's view of the naming helpers (`TaskHelpers.GetFileName`,
//! `GetScreenshotsFolder`'s pattern, `UploadInfoParser`, the URL and file helpers), so
//! the worker reads like upstream's code and the helpers stay in `names`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::names::file_helpers;
use crate::names::name_parser::{NameParser, NameParserType};
use crate::names::upload_info::{UploadInfo, UploadInfoParser, UploadLinks};
use crate::names::url_helpers;
use crate::tasks::context::TaskContext;
use crate::tasks::info::{DataType, TaskInfo, TaskMetadata};
use crate::tasks::settings::{TaskSettings, UploadSettings};

/// `TaskHelpers.GetFileName`: a name from the naming pattern (the active-window one when
/// a window title is known), with `extension` appended. Returns the name and the counter
/// as the parse left it.
pub fn file_name(
    settings: &TaskSettings,
    extension: Option<&str>,
    metadata: Option<&TaskMetadata>,
    counter: i64,
) -> (String, i64) {
    let mut parser = NameParser::new(NameParserType::FileName);
    parser.auto_increment_number = counter.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    parser.max_name_length = settings.advanced_settings.name_pattern_max_length as i32;
    parser.max_title_length = settings.advanced_settings.name_pattern_max_title_length as i32;
    if settings.upload_settings.use_custom_time_zone {
        // UTC is honoured; another zone falls back to local time (MACOS.md).
        parser.custom_time_zone = Some(
            crate::names::name_parser::CustomTimeZone::from_time_zone_info(
                settings.upload_settings.custom_time_zone.as_ref(),
            ),
        );
    }
    if let Some(metadata) = metadata {
        if let Some(image) = &metadata.image {
            parser.image_width = image.width() as i32;
            parser.image_height = image.height() as i32;
        }
        parser.window_text = metadata.window_title.clone();
        parser.process_name = metadata.process_name.clone();
    }
    let pattern = if !settings
        .upload_settings
        .name_format_pattern_active_window
        .is_empty()
        && parser.window_text.as_deref().is_some_and(|w| !w.is_empty())
    {
        settings
            .upload_settings
            .name_format_pattern_active_window
            .clone()
    } else {
        settings.upload_settings.name_format_pattern.clone()
    };
    let mut name = parser.parse(&pattern).unwrap_or_default();
    if name.is_empty() {
        // Not upstream: nothing but an extension names a file that Finder does not show,
        // the same one for every capture.
        name = parser
            .parse(&UploadSettings::default().name_format_pattern)
            .unwrap_or_default();
    }
    let mut name = file_helpers::limit_file_stem(&name).to_string();
    let counter = parser.auto_increment_number as i64;
    if let Some(extension) = extension.filter(|e| !e.is_empty()) {
        name.push('.');
        name.push_str(extension.trim_start_matches('.'));
    }
    (name, counter)
}

/// A folder pattern (`SaveImageSubFolderPattern`, an overridden screenshots folder)
/// parsed as a path.
pub fn parse_path_pattern(pattern: &str, metadata: Option<&TaskMetadata>) -> String {
    let mut parser = NameParser::new(NameParserType::FilePath);
    if let Some(metadata) = metadata {
        if let Some(image) = &metadata.image {
            parser.image_width = image.width() as i32;
            parser.image_height = image.height() as i32;
        }
        parser.window_text = metadata.window_title.clone();
        parser.process_name = metadata.process_name.clone();
    }
    file_helpers::limit_folder_names(&parser.parse(pattern).unwrap_or_default())
}

/// `FileHelpers.GetAbsolutePath`.
pub fn absolute_path(path: &Path) -> PathBuf {
    PathBuf::from(file_helpers::get_absolute_path(&path.to_string_lossy()))
}

/// `FileHelpers.ExpandFolderVariables`.
pub fn expand_folder_variables(path: &str) -> String {
    file_helpers::expand_folder_variables(path, true)
}

/// `TaskHelpers.FindDataType`: by the extension lists of the task's settings.
pub fn find_data_type(path: &str, settings: &TaskSettings) -> DataType {
    let images = settings.advanced_settings.image_extensions();
    let images: Vec<&str> = images.iter().map(String::as_str).collect();
    if file_helpers::check_extension(path, &images) {
        return DataType::Image;
    }
    let texts = settings.advanced_settings.text_extensions();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    if file_helpers::check_extension(path, &texts) {
        return DataType::Text;
    }
    DataType::File
}

/// `FileHelpers.GetFileNameExtension` without the dot.
pub fn extension(path: &str) -> String {
    file_helpers::get_file_name_extension(path, false)
}

/// `FileHelpers.AppendExtension`.
pub fn append_extension(name: &str, extension: &str) -> String {
    file_helpers::append_extension(name, extension)
}

/// `Path.ChangeExtension(name, extension)`.
pub fn change_extension(name: &str, extension: &str) -> String {
    file_helpers::change_file_name_extension(name, extension)
}

/// `FileHelpers.SanitizeFileName`.
pub fn sanitize_file_name(name: &str) -> String {
    file_helpers::sanitize_file_name(name)
}

/// `FileHelpers.GetUniqueFilePath`.
pub fn unique_file_path(path: &Path) -> PathBuf {
    PathBuf::from(file_helpers::get_unique_file_path(&path.to_string_lossy()))
}

/// Takes a name no file has, `path` or the next free one, by making an empty file there.
/// Between asking for a free name and writing under it, somebody else can take it.
pub fn claim_file_path(path: &Path) -> std::io::Result<PathBuf> {
    loop {
        let free = unique_file_path(path);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&free)
        {
            Ok(_) => return Ok(free),
            // Taken just now, or something that is not a file has the name.
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && unique_file_path(path) != free => {}
            Err(error) => return Err(error),
        }
    }
}

/// How the name of a file ends that is on its way to another volume ([`move_to_free_path`]).
const COPYING: &str = ".modlight-copy";

/// Nobody is at a copy any more that has not changed for this long.
const GIVEN_UP: Duration = Duration::from_secs(600);

/// Whether a file is a copy that is being made, or was cut off: nobody's file yet.
pub fn is_unfinished_copy(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(COPYING))
}

/// Deletes the copies in a folder that nobody is making any more: the app was closed, or the
/// computer went down, in the middle of one. (The file they were to be is where it was.) The
/// folder may be one that several computers move their files to.
pub fn delete_unfinished_copies(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if !is_unfinished_copy(&path) {
            continue;
        }
        let changed = entry.metadata().and_then(|metadata| metadata.modified());
        let is_old = changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > GIVEN_UP));
        if is_old && !crate::watch::is_any_written(&[&path]) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Gives a file a name nobody has, on its own volume. Where it is now.
fn rename_to_free_path(from: &Path, to: &Path) -> std::io::Result<PathBuf> {
    let target = claim_file_path(to)?;
    std::fs::rename(from, &target)
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&target);
        })
        .map(|()| target)
}

/// `File.Move(from, to)` for a destination that must not cost anybody a file: under the
/// name, or the next free one. Also between volumes, by copying and deleting, which takes
/// as long as the file is large. Where the file is now.
pub fn move_to_free_path(from: &Path, to: &Path) -> std::io::Result<PathBuf> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
        // It is there already.
        if to.file_name() == from.file_name()
            && let Some(own) = from.parent()
            && let (Ok(a), Ok(b)) = (own.canonicalize(), parent.canonicalize())
            && a == b
        {
            return Ok(from.to_path_buf());
        }
    }
    rename_to_free_path(from, to)
        .or_else(|_| copy_to_free_path(from, to, |from, copy| std::fs::copy(from, copy)))
}

/// The move to another volume. The copy has a name of its own until it is whole: cut off, half
/// a file had the name of the whole one.
fn copy_to_free_path(
    from: &Path,
    to: &Path,
    copy: impl FnOnce(&Path, &Path) -> std::io::Result<u64>,
) -> std::io::Result<PathBuf> {
    // Not with the file's name in it, which may be as long as a name can be.
    let half = to.with_file_name(format!(".{:016x}{COPYING}", rand::random::<u64>()));
    if let Some(folder) = to.parent() {
        delete_unfinished_copies(folder);
    }
    let moved = copy(from, &half)
        .and_then(|_| rename_to_free_path(&half, to))
        .and_then(|target| match std::fs::remove_file(from) {
            Ok(()) => Ok(target),
            Err(error) => {
                // It is still where it was, so that is where it is.
                let _ = std::fs::remove_file(&target);
                Err(error)
            }
        });
    if moved.is_err() {
        let _ = std::fs::remove_file(&half);
    }
    moved
}

/// The file name `CreateDownloadTask` makes from an address: decoded (ten passes), the
/// last segment, sanitised.
pub fn file_name_from_url(url: &str) -> String {
    let decoded = url_helpers::url_decode(url, 10);
    let mut name = url_helpers::get_file_name(&decoded);
    if name.is_empty() {
        // Not upstream, where an address that ends in a slash or a question gave no name,
        // and nothing was done with it: the last part that has one.
        let place = decoded.split(['?', '#']).next().unwrap_or_default();
        name = url_helpers::get_file_name(place.trim_end_matches('/'));
    }
    file_helpers::sanitize_file_name(&name)
}

/// `URLHelpers.IsValidURL`.
pub fn is_valid_url(url: &str) -> bool {
    url_helpers::is_valid_url(url)
}

/// `HttpUtility.HtmlEncode`.
pub fn html_encode(text: &str) -> String {
    url_helpers::html_encode(text)
}

/// `Regex.Replace(input, pattern, replacement)`. A pattern the regex engine cannot take
/// leaves the text as it is (and says so in the log).
pub fn regex_replace(input: &str, pattern: &str, replacement: &str) -> String {
    match regex::Regex::new(pattern) {
        Ok(regex) => regex
            .replace_all(input, dotnet_replacement(replacement).as_str())
            .into_owned(),
        Err(error) => {
            log::warn!("Modlight: the URL replacement pattern could not be used: {error}");
            input.to_string()
        }
    }
}

/// A .NET replacement string in the regex crate's syntax. .NET reads `$` and the digits
/// after it as a group number and stops there (`$1_thumb` is group 1, then `_thumb`); the
/// regex crate reads letters, digits and `_` after `$` as one group name (`$1_thumb` is a
/// group called `1_thumb`, which does not exist, so nothing). Numbered references become
/// `${n}`; `$$` and `${name}` mean the same in both and stay.
fn dotnet_replacement(replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len());
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                chars.next();
                out.push_str("$$");
            }
            Some(d) if d.is_ascii_digit() => {
                let mut number = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    number.push(*d);
                    chars.next();
                }
                out.push_str("${");
                out.push_str(&number);
                out.push('}');
            }
            _ => out.push('$'),
        }
    }
    out
}

/// `new UploadInfoParser().Parse(info, pattern)`.
pub fn parse_upload_info(info: &TaskInfo, pattern: &str, _ctx: &TaskContext) -> String {
    let values = UploadInfo {
        result: Some(UploadLinks {
            url: info.result.url.clone(),
            thumbnail_url: info.result.thumbnail_url.clone(),
            deletion_url: info.result.deletion_url.clone(),
            shortened_url: info.result.shortened_url.clone(),
        }),
        file_name: info.file_name.clone(),
        file_path: info.file_path().to_string(),
        thumbnail_file_path: info.thumbnail_file_path.clone(),
        upload_duration_ms: info.upload_duration.map(|d| d.as_millis() as u64),
    };
    UploadInfoParser::new()
        .parse(&values, pattern)
        .unwrap_or_else(|error| error.to_string())
}

/// The name an upload goes under, treated as the live path treats it (`NameFor` and
/// `UploadData`): bidirectional controls removed, reserved characters replaced when
/// asked, "file" when nothing is left.
pub fn upload_name(name: &str, settings: &TaskSettings) -> String {
    let mut name = url_helpers::remove_bidi_control_characters(name);
    if settings
        .upload_settings
        .file_upload_replace_problematic_characters
    {
        name = url_helpers::replace_reserved_characters(&name, "_");
    }
    name
}

/// `ModlightUploadQueue.NameFor`.
pub fn name_for_queue(info: &TaskInfo) -> String {
    let mut name = info.file_name.clone();
    if name.is_empty() {
        name = Path::new(info.file_path())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    let name = upload_name(&name, &info.settings);
    if name.is_empty() { "file".into() } else { name }
}

/// `URLHelpers.URLEncode`, for the sharing services' addresses: the UTF-8 bytes, with
/// everything but letters, digits and `-._~` as `%XX`.
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name pattern that gives nothing (the field was cleared, the list `%rf` reads is
    /// gone) made every capture ".png": a file Finder does not show, the same for each
    /// capture. Such a name comes from the pattern the settings start with.
    #[test]
    fn a_pattern_that_gives_nothing_still_names_the_file() {
        let mut settings = TaskSettings::default();
        for pattern in ["", "   ", "%rf{/nowhere/names.txt}"] {
            settings.upload_settings.name_format_pattern = pattern.into();
            let (name, _) = file_name(&settings, Some("png"), None, 0);
            assert!(!name.starts_with('.'), "{pattern:?} gave {name:?}");
            assert_eq!(
                name.len(),
                "0123456789.png".len(),
                "{pattern:?} gave {name:?}"
            );
        }
        // The same for the pattern of a window's capture.
        settings.upload_settings.name_format_pattern_active_window = "%rf{/nowhere}".into();
        let metadata = TaskMetadata {
            window_title: Some("Notes".into()),
            ..TaskMetadata::default()
        };
        let (name, _) = file_name(&settings, Some("png"), Some(&metadata), 0);
        assert!(!name.starts_with('.'), "gave {name:?}");
        // A pattern that gives a name is used as it is.
        settings.upload_settings.name_format_pattern = "shot".into();
        assert_eq!(file_name(&settings, Some("png"), None, 0).0, "shot.png");
    }

    /// Two programs that save `shot.png` at the same moment both found the name free, and
    /// the second replaced the picture of the first.
    #[test]
    fn a_name_is_taken_once() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("shot.png");
        let names: std::collections::HashSet<PathBuf> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..16)
                .map(|_| scope.spawn(|| claim_file_path(&path).unwrap()))
                .collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        assert_eq!(names.len(), 16);
        assert!(names.contains(&path));
        // A folder has the name: said, not tried for ever.
        std::fs::create_dir(folder.path().join("folder")).unwrap();
        assert!(claim_file_path(&folder.path().join("folder")).is_err());
    }

    #[test]
    fn a_moved_file_replaces_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (folder.path().join("in"), folder.path().join("out"));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("a.txt"), "1").unwrap();
        assert_eq!(
            move_to_free_path(&from.join("a.txt"), &to.join("a.txt")).unwrap(),
            to.join("a.txt")
        );
        std::fs::write(from.join("a.txt"), "2").unwrap();
        let second = move_to_free_path(&from.join("a.txt"), &to.join("a.txt")).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "2");
        // From the folder itself: it stays what it is.
        assert_eq!(
            move_to_free_path(&second, &to.join(second.file_name().unwrap())).unwrap(),
            second
        );
        // Nothing to move leaves nothing behind.
        assert!(move_to_free_path(&from.join("none"), &to.join("none")).is_err());
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 2);
    }

    /// The app ends in the middle of a move to another drive: what is there by then has not
    /// the name of the file, no watched folder takes it for one, and the next move there
    /// deletes it. Half a film lay there under its own name, for good.
    #[test]
    fn a_move_that_is_cut_off_leaves_no_half_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (folder.path().join("in"), folder.path().join("out"));
        std::fs::create_dir(&from).unwrap();
        std::fs::create_dir(&to).unwrap();
        let film = from.join("film.mov");
        std::fs::write(&film, "whole").unwrap();
        let names = || -> Vec<PathBuf> {
            let entries = std::fs::read_dir(&to).unwrap().flatten();
            entries.map(|entry| entry.path()).collect()
        };
        let cut_off = std::panic::catch_unwind(|| {
            copy_to_free_path(&film, &to.join("film.mov"), |_, copy| {
                std::fs::write(copy, "who").unwrap();
                panic!("the app ends here");
            })
        });
        assert!(cut_off.is_err());
        let left = names();
        assert_eq!(left.len(), 1);
        assert!(is_unfinished_copy(&left[0]), "{left:?}");
        assert!(film.exists());
        // Another computer may be at it, until nothing has happened to it for long enough.
        delete_unfinished_copies(&to);
        assert_eq!(names(), left);
        let age = |path: &Path| {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - GIVEN_UP * 2)
                .unwrap();
        };
        age(&left[0]);

        let copied = copy_to_free_path(&film, &to.join("film.mov"), |from, copy| {
            assert!(!to.join("film.mov").exists(), "taken before it is there");
            std::fs::copy(from, copy)
        });
        assert_eq!(copied.unwrap(), to.join("film.mov"));
        assert_eq!(names(), [to.join("film.mov")]);
        assert_eq!(std::fs::read(to.join("film.mov")).unwrap(), b"whole");
        assert!(!film.exists());

        // Nor is one deleted that somebody here has open: its data may be slow to arrive.
        #[cfg(any(target_os = "macos", windows))]
        {
            let theirs = to.join(format!(".1{COPYING}"));
            let open = std::fs::File::create(&theirs).unwrap();
            age(&theirs);
            delete_unfinished_copies(&to);
            assert!(theirs.exists());
            drop(open);
            delete_unfinished_copies(&to);
            assert_eq!(names(), [to.join("film.mov")]);
        }
    }
    use chrono::Timelike;

    /// "URL regex replace" takes .NET's replacement syntax: `$1` is group 1 even with a
    /// letter, digit or `_` right after it. Read with the regex crate's own rules
    /// `$1_thumb` was a group named `1_thumb`, nothing, and the copied link lost its path.
    #[test]
    fn url_replacements_read_group_numbers_as_dotnet_does() {
        let pattern = "^https://a\\.example/(.+)$";
        let url = "https://a.example/k3P9xQ";
        assert_eq!(
            regex_replace(url, pattern, "https://cdn.example/$1_thumb"),
            "https://cdn.example/k3P9xQ_thumb"
        );
        assert_eq!(
            regex_replace(url, pattern, "https://cdn.example/$1x"),
            "https://cdn.example/k3P9xQx"
        );
        // The default, `${name}`, `$$` and a lone `$` keep their meaning.
        assert_eq!(
            regex_replace(url, "^https?://(.+)$", "https://$1"),
            "https://a.example/k3P9xQ"
        );
        assert_eq!(
            regex_replace(url, "^https://(?<rest>.+)$", "s://${rest}"),
            "s://a.example/k3P9xQ"
        );
        assert_eq!(regex_replace("ab", "b", "$$1"), "a$1");
        assert_eq!(regex_replace("ab", "b", "x$"), "ax$");
    }

    /// `GetFileName` with "Use custom time zone": the zone the settings name
    /// (`UploadSettings.CustomTimeZone`, a `TimeZoneInfo` as Newtonsoft writes it). UTC is
    /// honoured; any other zone falls back to local time on a Mac (MACOS.md), it is not
    /// read as UTC.
    #[test]
    fn the_custom_time_zone_is_the_one_the_settings_name() {
        let settings = |zone: serde_json::Value| -> TaskSettings {
            serde_json::from_value(serde_json::json!({
                "UploadSettings": {
                    "UseCustomTimeZone": true,
                    "CustomTimeZone": zone,
                    "NameFormatPattern": "%h"
                }
            }))
            .unwrap()
        };
        let hours = |now: chrono::DateTime<chrono::Utc>| {
            (
                format!("{:02}", now.with_timezone(&chrono::Local).hour()),
                format!("{:02}", now.hour()),
            )
        };
        let windows_zone = settings(serde_json::json!({
            "Id": "Central European Standard Time",
            "DisplayName": "(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna",
            "BaseUtcOffset": "01:00:00",
            "SupportsDaylightSavingTime": true
        }));
        let utc_zone = settings(serde_json::json!({"Id": "UTC", "BaseUtcOffset": "00:00:00"}));
        let unnamed = settings(serde_json::Value::Null);
        // The clock may pass a full hour between the reads: accept either side of it.
        let before = hours(chrono::Utc::now());
        let (local, _) = file_name(&windows_zone, None, None, 0);
        let (utc, _) = file_name(&utc_zone, None, None, 0);
        let (default, _) = file_name(&unnamed, None, None, 0);
        let after = hours(chrono::Utc::now());
        assert!(local == before.0 || local == after.0, "{local} {before:?}");
        assert!(utc == before.1 || utc == after.1, "{utc} {before:?}");
        assert!(
            default == before.1 || default == after.1,
            "TimeZoneInfo.Utc"
        );
    }
}
