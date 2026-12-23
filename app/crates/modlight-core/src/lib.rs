//! Everything of Modlight App that is not a window and not a network call: texts,
//! formats, skins, icons, settings and their sync, the account, and the library's logic.

pub mod account;
pub mod admin;
pub mod background_removal;
pub mod backup;
pub mod build_info;
pub mod capture;
pub mod config;
pub mod culture;
// Not upstream's fork: ShareX's custom uploaders, as an option.
pub mod custom_uploader;
pub mod debug_log;
pub mod density;
pub mod dotnet;
pub mod folders;
pub mod format;
pub mod history;
pub mod hotkeys;
pub mod icons;
pub mod image_decode;
pub mod l10n;
pub mod library;
pub mod messages;
pub mod names;
#[cfg(target_os = "macos")]
mod open_files;
pub mod picture_texts;
pub mod png;
// Not upstream: where the words of a picture are.
pub mod read_text;
pub mod recording;
// Not upstream: pictures without their metadata, for custom uploaders.
pub mod strip;
pub mod sync;
pub mod tasks;
pub mod theme;
pub mod upload;
// Not upstream: the grant that opens an account's encrypted files.
pub mod vault;
pub mod watch;
// Phase 3, media: components, the Download tab, the app's own updates.
pub mod components;
pub mod download;
pub mod update;

pub use folders::personal_folder;
/// For the crates that make HTTP clients or read the system's proxy without knowing the
/// server's protocol.
pub use modlight_api::proxy;

/// The product's name, as upstream's `Program.AppName`.
pub const APP_NAME: &str = "Modlight";

/// The version, as upstream's `VersionText`: "0.7.7 Dev" (upstream hard-codes Dev).
pub fn version_text() -> String {
    let version = build_info::shown_version();
    let mut parts = version.split('.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    let build = parts.next().unwrap_or("0");
    let mut text = format!("{major}.{minor}");
    if build != "0" {
        text.push('.');
        text.push_str(build);
    }
    text.push_str(" Dev");
    text
}

/// `Program.Title`: "Modlight 0.7.7 Dev".
pub fn title() -> String {
    format!("{APP_NAME} {}", version_text())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_title_reads_like_upstream() {
        super::build_info::show_version("0.7.7");
        assert_eq!(super::title(), "Modlight 0.7.7 Dev");
        super::build_info::show_version("1.2.0");
        assert_eq!(super::title(), "Modlight 1.2 Dev");
    }
}
