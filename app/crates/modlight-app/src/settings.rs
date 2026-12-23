//! The settings window (`SettingsWindow`, `SettingsNavigation`, `AccountSettingsView`
//! and the theme and general pages of `ApplicationSettingsView`).
//!
//! Every page upstream has is in the navigation with its header; phase 1 fills the
//! account pages, "Theme & colours" and "Language & tray". The other pages open with
//! their header and description, and are filled in the phases that bring their
//! features (see `docs/STATUS.md`).

use egui::{Id, Rect, Sense, Stroke, Ui, pos2, vec2};
use modlight_api::AccountInfo;
use modlight_core::format::cloud_size;
use modlight_core::icons;
use modlight_core::l10n::{Arg, Key, avalonia, format, port, s, t};
use modlight_core::theme::{SKINS, resolve_skin};

use crate::commands::Command;
use crate::state::AppState;
use crate::theme::{Colors, Weight};
use crate::widgets::{
    Content, Field, Look, button, button_width, checkbox, combo, icon_galley, job, layout,
    paint_icon, trimmed, wrapped,
};

pub const ACCOUNT_SECTION: &str = "account.profile";
pub const DEFAULT_SECTION: &str = "account.profile";
pub const WIDTH: f32 = 1120.0;
pub const HEIGHT: f32 = 780.0;
pub const MIN_WIDTH: f32 = 950.0;
pub const MIN_HEIGHT: f32 = 700.0;

/// One page (`SettingsSection`).
pub struct Section {
    pub id: &'static str,
    pub title: Key,
    pub icon: char,
    pub hint: Key,
    pub aliases: &'static str,
}

/// A group of pages (`SettingsGroup`).
pub struct Group {
    pub title: Key,
    pub icon: char,
    pub sections: &'static [Section],
}

macro_rules! section {
    ($id:literal, $title:expr, $icon:expr, $hint:expr, $aliases:literal) => {
        Section {
            id: $id,
            title: $title,
            icon: $icon,
            hint: $hint,
            aliases: $aliases,
        }
    };
}

/// Texts upstream words for a PC that the Mac port words for a Mac
/// (`modlight_core::l10n::mac`, `MACOS.md` "Texts"): upstream's own on Windows.
#[cfg(windows)]
mod texts {
    use modlight_core::l10n::{Key, s};
    pub const HINT_FILE_NAMES: Key = s::SettingsWindow_HintFileNames;
    pub const HINT_WATCH_FOLDERS: Key = s::SettingsWindow_HintWatchFolders;
    pub const PAGE_INTEGRATION: Key = s::SettingsWindow_PageWindowsIntegration;
    pub const HINT_INTEGRATION: Key = s::SettingsWindow_HintWindowsIntegration;
    pub const PAGE_LOCAL_FOLDERS: Key = s::SettingsWindow_PageLocalFolders;
    pub const HINT_LOCAL_FOLDERS: Key = s::SettingsWindow_HintLocalFolders;
    pub const ACCOUNT_SIGNED_OUT_SYNC: Key = s::SettingsWindow_AccountSignedOutSync;
}
#[cfg(not(windows))]
mod texts {
    use modlight_core::l10n::{Key, mac};
    pub const HINT_FILE_NAMES: Key = mac::HintFileNames;
    pub const HINT_WATCH_FOLDERS: Key = mac::HintWatchFolders;
    pub const PAGE_INTEGRATION: Key = mac::PageMacIntegration;
    pub const HINT_INTEGRATION: Key = mac::HintMacIntegration;
    pub const PAGE_LOCAL_FOLDERS: Key = mac::PageLocalFolders;
    pub const HINT_LOCAL_FOLDERS: Key = mac::HintLocalFolders;
    pub const ACCOUNT_SIGNED_OUT_SYNC: Key = mac::AccountSignedOutSync;
}

/// The integration page's search words (`SearchAliases`): upstream's on Windows, the
/// Mac's elsewhere.
#[cfg(windows)]
const INTEGRATION_ALIASES: &str =
    "integration windows startup context menu send to steam chrome extension firefox addon";
#[cfg(not(windows))]
const INTEGRATION_ALIASES: &str = "integration login startup open at login finder services";

/// `SettingsSections.All()`, with upstream's search aliases.
pub static GROUPS: [Group; 11] = [
    Group {
        title: s::SettingsWindow_GroupAccount,
        icon: icons::CIRCLE_USER,
        sections: &[
            section!(
                "account.profile",
                s::SettingsWindow_AccountProfile,
                icons::CIRCLE_USER_ROUND,
                s::SettingsWindow_HintProfile,
                "account profile token api key sign in"
            ),
            section!(
                "account.links",
                s::SettingsWindow_AccountLinks,
                icons::LINK,
                s::SettingsWindow_HintLinks,
                "url shortener short links copy url"
            ),
            section!(
                "account.storage",
                s::SettingsWindow_AccountStorage,
                icons::HARD_DRIVE,
                s::SettingsWindow_HintStorage,
                "storage quota disk space"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupCapture,
        icon: icons::CAMERA,
        sections: &[
            section!(
                "task.capture-region",
                s::SettingsWindow_PageRegion,
                icons::CROP,
                s::SettingsWindow_HintRegion,
                "region capture rectangle capture crop"
            ),
            section!(
                "task.capture",
                s::SettingsWindow_PageScreenshots,
                icons::CAMERA,
                s::SettingsWindow_HintScreenshots,
                "capture screenshot screen capture window capture cursor"
            ),
            section!(
                "task.image",
                s::SettingsWindow_PageImageFormat,
                icons::IMAGE,
                s::SettingsWindow_HintImageFormat,
                "image format quality png jpeg jpg gif"
            ),
            section!(
                "task.image-effects",
                s::SettingsWindow_PageEffects,
                icons::WAND_SPARKLES,
                s::SettingsWindow_HintEffects,
                "effects image effects watermark"
            ),
            section!(
                "task.image-thumbnail",
                s::SettingsWindow_PageFileThumbnails,
                icons::IMAGES,
                s::SettingsWindow_HintFileThumbnails,
                "thumbnail thumbnails"
            ),
            section!(
                "task.upload-file-naming",
                s::SettingsWindow_PageFileNames,
                icons::FILE_PEN,
                texts::HINT_FILE_NAMES,
                "file naming name pattern name format filename"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupRecording,
        icon: icons::VIDEO,
        sections: &[section!(
            "task.capture-screen-recorder",
            s::SettingsWindow_GroupRecording,
            icons::VIDEO,
            s::SettingsWindow_HintRecording,
            "screen recorder recording ffmpeg gif"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupTextFromImage,
        icon: icons::SCAN_TEXT,
        sections: &[section!(
            "task.capture-ocr",
            s::SettingsWindow_GroupTextFromImage,
            icons::SCAN_TEXT,
            s::SettingsWindow_HintOcr,
            "ocr text capture"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupSharing,
        icon: icons::UPLOAD,
        sections: &[
            section!(
                "application.clipboard-formats",
                s::SettingsWindow_PageCopyFormats,
                icons::CLIPBOARD_LIST,
                port::ClipboardFormatsPageHint,
                "clipboard formats copy formats"
            ),
            section!(
                "task.upload-clipboard",
                s::SettingsWindow_PageFromClipboard,
                icons::CLIPBOARD,
                s::SettingsWindow_HintFromClipboard,
                "clipboard upload clipboard"
            ),
            section!(
                "application.upload",
                s::SettingsWindow_PageUploadLimits,
                icons::UPLOAD,
                s::SettingsWindow_HintUploadLimits,
                "upload uploader retry buffer metadata exif gps location privacy metadane prywatność"
            ),
            section!(
                "application.custom-uploaders",
                port::CustomUploaders,
                icons::PLUG,
                port::CustomUploaderPageHint,
                "custom uploader uploaders sharex sxcu import host server service destination imgur własny serwer serwis niestandardowy"
            ),
            section!(
                "application.history",
                s::SettingsWindow_PageHistory,
                icons::HISTORY,
                s::SettingsWindow_HintHistory,
                "history"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupShortcuts,
        icon: icons::KEYBOARD,
        sections: &[section!(
            "hotkeys.list",
            s::SettingsWindow_GroupShortcuts,
            icons::KEYBOARD,
            s::SettingsWindow_HintShortcuts,
            "hotkey hotkeys shortcut keys keyboard"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupSounds,
        icon: icons::BELL,
        sections: &[section!(
            "task.general-notifications",
            s::SettingsWindow_GroupSounds,
            icons::BELL,
            s::SettingsWindow_HintSounds,
            "sound sounds notification toast"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupTools,
        icon: icons::WRENCH,
        sections: &[
            section!(
                "task.tools",
                s::SettingsWindow_PageEditor,
                icons::WRENCH,
                s::SettingsWindow_HintEditor,
                "image editor tools"
            ),
            section!(
                "task.actions",
                s::SettingsWindow_PageExternalPrograms,
                icons::ZAP,
                s::SettingsWindow_HintExternalPrograms,
                "actions external programs"
            ),
            section!(
                "task.watch-folders",
                s::TaskSettingsWindow_WatchFolders,
                icons::FOLDER_SEARCH,
                texts::HINT_WATCH_FOLDERS,
                "watch folders watch folder"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupAppearance,
        icon: icons::PALETTE,
        sections: &[
            section!(
                "application.theme",
                s::SettingsWindow_PageThemeColours,
                icons::PALETTE,
                s::SettingsWindow_HintThemeColours,
                "theme skin accent color dark light"
            ),
            // Not upstream: no "Main window and tiles". Its thumbnail view went with the
            // old main window, and nothing reads what the page sets, there or here.
        ],
    },
    Group {
        title: s::SettingsWindow_GroupApplication,
        icon: icons::SETTINGS,
        sections: &[
            section!(
                "application.general",
                s::SettingsWindow_PageLanguageTray,
                icons::SETTINGS,
                s::SettingsWindow_HintLanguageTray,
                "general language tray tray icon"
            ),
            Section {
                id: "application.integration",
                title: texts::PAGE_INTEGRATION,
                icon: icons::PLUG,
                hint: texts::HINT_INTEGRATION,
                aliases: INTEGRATION_ALIASES,
            },
            section!(
                "application.components",
                s::SettingsWindow_PageComponents,
                icons::PACKAGE,
                s::SettingsWindow_HintComponents,
                "components ffmpeg yt-dlp ytdlp exiftool"
            ),
            section!(
                "application.paths",
                texts::PAGE_LOCAL_FOLDERS,
                icons::FOLDER,
                texts::HINT_LOCAL_FOLDERS,
                "paths personal folder screenshots folder sub folder pattern"
            ),
            section!(
                "application.settings",
                s::SettingsWindow_PageBackup,
                icons::DATABASE_BACKUP,
                s::SettingsWindow_HintBackup,
                "settings backup export import reset"
            ),
            section!(
                "application.print",
                s::ApplicationSettingsWindow_Print,
                icons::PRINTER,
                s::SettingsWindow_HintPrint,
                "print printer"
            ),
            section!(
                "application.proxy",
                s::SettingsWindow_PageProxy,
                icons::NETWORK,
                s::SettingsWindow_HintProxy,
                "proxy"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupAdvanced,
        icon: icons::SLIDERS_HORIZONTAL,
        sections: &[
            section!(
                "application.advanced",
                s::SettingsWindow_PageAllApplication,
                icons::SETTINGS,
                s::SettingsWindow_HintAllApplication,
                "advanced"
            ),
            section!(
                "task.advanced",
                s::SettingsWindow_AdvancedTasks,
                icons::ZAP,
                s::SettingsWindow_HintAllCapture,
                "advanced"
            ),
        ],
    },
];

/// `SettingsSections.ForTaskOverrides()`: one hotkey's settings window. The Task group
/// first (task, general, upload, Modlight folder), then the task sections of every group
/// of the full window, under the same group names.
pub static OVERRIDE_GROUPS: [Group; 8] = [
    Group {
        title: s::TaskSettingsWindow_Task,
        icon: icons::KEYBOARD,
        sections: &[
            section!(
                "task.task",
                s::TaskSettingsWindow_Task,
                icons::KEYBOARD,
                s::SettingsWindow_HintTask,
                "task job description after capture after upload destinations"
            ),
            section!(
                "task.general",
                s::TaskSettingsWindow_General,
                icons::SETTINGS,
                s::SettingsWindow_HintTaskGeneral,
                "general"
            ),
            section!(
                "task.upload",
                s::TaskSettingsWindow_Upload,
                icons::UPLOAD,
                s::SettingsWindow_HintTaskUpload,
                "upload"
            ),
            section!(
                "task.upload-modlight",
                s::TaskSettingsWindow_ModlightDestination,
                icons::FOLDER_UP,
                s::SettingsWindow_HintTaskFolder,
                "folder modlight folder destination"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupCapture,
        icon: icons::CAMERA,
        sections: &[
            section!(
                "task.capture-region",
                s::SettingsWindow_PageRegion,
                icons::CROP,
                s::SettingsWindow_HintRegion,
                "region capture rectangle capture crop"
            ),
            section!(
                "task.capture",
                s::SettingsWindow_PageScreenshots,
                icons::CAMERA,
                s::SettingsWindow_HintScreenshots,
                "capture screenshot screen capture window capture cursor"
            ),
            section!(
                "task.image",
                s::SettingsWindow_PageImageFormat,
                icons::IMAGE,
                s::SettingsWindow_HintImageFormat,
                "image format quality png jpeg jpg gif"
            ),
            section!(
                "task.image-effects",
                s::SettingsWindow_PageEffects,
                icons::WAND_SPARKLES,
                s::SettingsWindow_HintEffects,
                "effects image effects watermark"
            ),
            section!(
                "task.image-thumbnail",
                s::SettingsWindow_PageFileThumbnails,
                icons::IMAGES,
                s::SettingsWindow_HintFileThumbnails,
                "thumbnail thumbnails"
            ),
            section!(
                "task.upload-file-naming",
                s::SettingsWindow_PageFileNames,
                icons::FILE_PEN,
                texts::HINT_FILE_NAMES,
                "file naming name pattern name format filename"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupRecording,
        icon: icons::VIDEO,
        sections: &[section!(
            "task.capture-screen-recorder",
            s::SettingsWindow_GroupRecording,
            icons::VIDEO,
            s::SettingsWindow_HintRecording,
            "screen recorder recording ffmpeg gif"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupTextFromImage,
        icon: icons::SCAN_TEXT,
        sections: &[section!(
            "task.capture-ocr",
            s::SettingsWindow_GroupTextFromImage,
            icons::SCAN_TEXT,
            s::SettingsWindow_HintOcr,
            "ocr text capture"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupSharing,
        icon: icons::UPLOAD,
        sections: &[section!(
            "task.upload-clipboard",
            s::SettingsWindow_PageFromClipboard,
            icons::CLIPBOARD,
            s::SettingsWindow_HintFromClipboard,
            "clipboard upload clipboard"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupSounds,
        icon: icons::BELL,
        sections: &[section!(
            "task.general-notifications",
            s::SettingsWindow_GroupSounds,
            icons::BELL,
            s::SettingsWindow_HintSounds,
            "sound sounds notification toast"
        )],
    },
    Group {
        title: s::SettingsWindow_GroupTools,
        icon: icons::WRENCH,
        sections: &[
            section!(
                "task.tools",
                s::SettingsWindow_PageEditor,
                icons::WRENCH,
                s::SettingsWindow_HintEditor,
                "image editor tools"
            ),
            section!(
                "task.actions",
                s::SettingsWindow_PageExternalPrograms,
                icons::ZAP,
                s::SettingsWindow_HintExternalPrograms,
                "actions external programs"
            ),
            section!(
                "task.watch-folders",
                s::TaskSettingsWindow_WatchFolders,
                icons::FOLDER_SEARCH,
                texts::HINT_WATCH_FOLDERS,
                "watch folders watch folder"
            ),
        ],
    },
    Group {
        title: s::SettingsWindow_GroupAdvanced,
        icon: icons::SLIDERS_HORIZONTAL,
        sections: &[section!(
            "task.advanced",
            s::SettingsWindow_AdvancedTasks,
            icons::ZAP,
            s::SettingsWindow_HintAllCapture,
            "advanced"
        )],
    },
];

pub fn find_section(id: &str) -> Option<(&'static Group, &'static Section)> {
    GROUPS
        .iter()
        .chain(OVERRIDE_GROUPS.iter())
        .find_map(|g| g.sections.iter().find(|s| s.id == id).map(|s| (g, s)))
}

/// Not upstream: the account's "Remove metadata from files on upload" switch, kept by
/// the server (`GET`/`PUT /api/strip-metadata`) and shown on the upload page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StripSwitch {
    /// What the server holds, once read (`None` before that, or signed out).
    pub enabled: Option<bool>,
    /// A change on its way to the server.
    pub busy: bool,
    /// Why the last reading or change failed, in the words the page shows.
    pub error: Option<String>,
    /// Which reading or change an answer belongs to.
    pub generation: u64,
}

/// How a failed call reads on the upload page.
pub fn strip_error_text(error: &modlight_api::ApiError) -> String {
    use modlight_api::ApiError;
    let detail = match error {
        ApiError::NotSupported => return t(port::StripMetadataNotSupported).to_string(),
        ApiError::Unauthorized => t(s::ModlightSignIn_TokenRejected).to_string(),
        ApiError::Refused {
            status: 403,
            detail,
            ..
        } if detail.is_empty() => t(port::StripMetadataRefused).to_string(),
        ApiError::Refused { detail, status, .. } if detail.is_empty() => format!("HTTP {status}"),
        ApiError::Refused { detail, .. } => detail.clone(),
        ApiError::Timeout | ApiError::Transport(_) => t(port::StripMetadataUnreachable).to_string(),
        ApiError::Status(status) => format!("HTTP {status}"),
        other => modlight_core::messages::reason(other),
    };
    format(t(port::StripMetadataFailed), &[Arg::from(detail.as_str())])
}

/// The account page's own reading of `/api/me` (`AccountSettingsViewModel`).
#[derive(Clone, Debug, Default)]
pub struct AccountPage {
    pub info: Option<AccountInfo>,
    pub host: String,
    pub status: String,
    pub busy: bool,
    pub generation: u64,
}

pub struct SettingsWindow {
    pub section: String,
    pub search: String,
    /// The search had the keyboard when it was drawn last: the Escape that takes it away from
    /// there is for the search.
    searching: bool,
    pub expanded: Vec<bool>,
    pub account: AccountPage,
    /// The skin when the window opened: pushed to the server on close if it changed.
    pub opened_skin: String,
    /// The task pages' selections and open editor.
    pub task_pages: crate::task_pages::TaskPagesState,
    /// The application pages' selections, editor and backup status.
    pub app_pages: crate::app_pages::AppPagesState,
    /// `StartupManager.State`, read when the integration page opens.
    pub startup: Option<crate::platform::integration::StartupState>,
    /// Windows: Modlight's entries in Explorer's menus, read when the page opens.
    pub explorer: Option<crate::app_pages::ExplorerMenus>,
    /// Windows: the folder of another copy Windows starts, read with `startup`.
    pub startup_other_copy: Option<String>,
    /// Where the page is drawn (the editors' veil covers it).
    pub page_area: Rect,
    /// The keyboard shortcuts page.
    pub hotkeys: crate::hotkey_page::HotkeyPageState,
    /// The sections this window lists: the full window or one hotkey's.
    pub groups: &'static [Group],
    /// The task settings the task pages edit.
    pub target: crate::task_pages::TaskTarget,
    /// The window title of a hotkey's settings (`ShareXTaskSettingsFor0`).
    pub title: String,
    /// Drawn in the main window's content area instead of a window of its own: the
    /// Graphite skin's side panel lists the sections in place of the tree.
    pub embedded: bool,
    /// Not upstream: the account's metadata switch (the upload page).
    pub strip: StripSwitch,
    /// Not upstream: the custom uploaders page.
    pub custom: crate::custom_uploaders_page::CustomUploadersPage,
}

impl SettingsWindow {
    pub fn new(section: &str, skin: &str) -> SettingsWindow {
        let mut window = SettingsWindow {
            section: section.to_string(),
            search: String::new(),
            searching: false,
            expanded: vec![false; GROUPS.len().max(OVERRIDE_GROUPS.len())],
            account: AccountPage::default(),
            opened_skin: skin.to_string(),
            task_pages: Default::default(),
            app_pages: Default::default(),
            startup: None,
            explorer: None,
            startup_other_copy: None,
            page_area: Rect::NOTHING,
            hotkeys: Default::default(),
            groups: &GROUPS,
            target: crate::task_pages::TaskTarget::Defaults,
            title: t(s::SettingsWindow_WindowTitle).to_string(),
            embedded: false,
            strip: StripSwitch::default(),
            custom: Default::default(),
        };
        window.reveal(section);
        window
    }

    /// The same window holding one hotkey's overrides (`SettingsWindow(TaskSettings)`).
    pub fn for_hotkey(serial: u64, title: String, skin: &str) -> SettingsWindow {
        let mut window = SettingsWindow::new("task.task", skin);
        window.groups = &OVERRIDE_GROUPS;
        window.target = crate::task_pages::TaskTarget::Hotkey(serial);
        window.title = title;
        window.expanded = vec![false; OVERRIDE_GROUPS.len()];
        window.reveal("task.task");
        window
    }

    /// Expand the group holding `section` so the selection is on screen.
    pub fn reveal(&mut self, section: &str) {
        for (index, group) in self.groups.iter().enumerate() {
            if group.sections.len() > 1 && group.sections.iter().any(|s| s.id == section) {
                self.expanded[index] = true;
            }
        }
    }

    /// Whether the tree lists a page: it, or a setting on it, is what the search says.
    fn matches(&self, group: &Group, section: &Section) -> bool {
        self.search.trim().is_empty()
            || self.page_matches(group, section)
            || !self.settings_found(section).is_empty()
    }

    fn any_match(&self) -> bool {
        let mut groups = self.groups.iter();
        groups.any(|g| g.sections.iter().any(|sec| self.matches(g, sec)))
    }

    fn page_matches(&self, group: &Group, section: &Section) -> bool {
        let haystack = format!(
            "{} {} {} {} {}",
            t(section.title),
            t(section.hint),
            section.aliases,
            crate::settings_index::polish_words(section.id),
            t(group.title)
        );
        crate::myspace::search::matches(&haystack, self.search.trim())
    }

    /// Not upstream: the single settings of a page that the search names, the best first.
    /// Upstream's search knows the pages alone.
    fn settings_found(&self, section: &Section) -> Vec<Key> {
        use modlight_core::names::helpers::fold;
        let query = fold(self.search.trim());
        let words: Vec<&str> = query.split_whitespace().collect();
        // One letter is in nearly every name.
        if query.chars().count() < 2 {
            return Vec::new();
        }
        let page = fold(t(section.title));
        let mut found: Vec<(u8, Key)> = crate::settings_index::of(section.id)
            .filter_map(|setting| {
                let part = setting.part.map_or("", t);
                let around = format!("{page} {}", fold(part));
                let rank = crate::finder::fit(&fold(t(setting.key)), &around, &words)?;
                (rank < crate::finder::AROUND).then_some((rank, setting.key))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.truncate(FOUND_ON_A_PAGE);
        found.into_iter().map(|(_, key)| key).collect()
    }
}

/// The most settings of one page the tree lists for a search.
const FOUND_ON_A_PAGE: usize = 6;

impl AppState {
    /// Open the settings window, or bring it to `section` (`SettingsWindowIntegration`).
    ///
    /// Under the Graphite skin the page opens in the main window instead, where the side
    /// panel lists the sections; a settings window already open moves in there.
    pub fn show_settings(&mut self, section: Option<&str>) {
        let section = section.unwrap_or(DEFAULT_SECTION);
        let embed = crate::shell::uses_side_panel(self);
        if embed {
            // The Information page gives way, as it does to a tab.
            self.side.information = None;
            self.side.reveal_section(section);
        }
        match self.windows.settings.as_mut() {
            Some(window) => {
                window.section = section.to_string();
                window.reveal(section);
                if embed && !window.embedded {
                    window.embedded = true;
                    // The window's search box is not drawn in there.
                    window.search.clear();
                }
                if !window.embedded {
                    self.bring_forward("settings");
                }
            }
            None => {
                let mut window = SettingsWindow::new(section, &self.options.skin);
                window.embedded = embed;
                self.windows.settings = Some(window);
                self.refresh_account_page();
                // `HotkeySettingsAvaloniaService`: the keys that failed are tried again.
                self.captures.hotkeys.register_failed();
            }
        }
    }

    /// Re-read the account for the settings pages (`AccountSettingsViewModel.Refresh`).
    pub fn refresh_account_page(&mut self) {
        let credential = self.credential();
        let Some(window) = self.windows.settings.as_mut() else {
            return;
        };
        let Some(credential) = credential else {
            // Counted on: an answer still out is about the account that went.
            window.account = AccountPage {
                generation: window.account.generation + 1,
                ..AccountPage::default()
            };
            window.strip = StripSwitch {
                generation: window.strip.generation + 1,
                ..StripSwitch::default()
            };
            return;
        };
        self.refresh_strip_switch(&credential);
        let Some(window) = self.windows.settings.as_mut() else {
            return;
        };
        window.account.generation += 1;
        window.account.busy = true;
        window.account.status = t(s::SettingsWindow_AccountLoading).to_string();
        window.account.host = credential.host.clone();
        let generation = window.account.generation;
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_account(&credential).await;
            Box::new(move |state: &mut AppState, ctx: &egui::Context| {
                let Some(window) = state.windows.settings.as_mut() else {
                    return;
                };
                if window.account.generation != generation {
                    return;
                }
                window.account.busy = false;
                match answer {
                    Ok(Some(info)) => {
                        window.account.status.clear();
                        window.account.info = Some(info.clone());
                        state.note_account(&credential, &info);
                        state.request_avatar(ctx);
                    }
                    Ok(None) => {
                        window.account.status = t(s::ModlightSignIn_TokenRejected).to_string();
                        state.note_token_refused(&credential);
                    }
                    Err(_) => {
                        window.account.status = t(s::SettingsWindow_AccountUnreachable).to_string()
                    }
                }
            })
        });
    }

    /// Not upstream: read the account's metadata switch for the upload page.
    fn refresh_strip_switch(&mut self, credential: &modlight_api::Credential) {
        let Some(window) = self.windows.settings.as_mut() else {
            return;
        };
        window.strip.generation += 1;
        window.strip.busy = false;
        window.strip.error = None;
        let generation = window.strip.generation;
        let (api, credential) = (self.api.clone(), credential.clone());
        self.rt.spawn(async move {
            let answer = api.get_strip_metadata(&credential).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let Some(window) = state.windows.settings.as_mut() else {
                    return;
                };
                if window.strip.generation != generation {
                    return;
                }
                match answer {
                    Ok(enabled) => window.strip.enabled = Some(enabled),
                    Err(error) => window.strip.error = Some(strip_error_text(&error)),
                }
            })
        });
    }

    /// Not upstream: turn the account's metadata switch on or off. The page shows the
    /// new position at once; a refusal puts the old one back and says why.
    pub fn set_strip_metadata(&mut self, enabled: bool) {
        let Some(credential) = self.credential() else {
            return;
        };
        let Some(window) = self.windows.settings.as_mut() else {
            return;
        };
        if window.strip.busy || window.strip.enabled.is_none() {
            return;
        }
        let before = window.strip.enabled;
        window.strip.generation += 1;
        window.strip.enabled = Some(enabled);
        window.strip.busy = true;
        window.strip.error = None;
        let generation = window.strip.generation;
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.set_strip_metadata(&credential, enabled).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let Some(window) = state.windows.settings.as_mut() else {
                    return;
                };
                if window.strip.generation != generation {
                    return;
                }
                window.strip.busy = false;
                match answer {
                    Ok(stored) => window.strip.enabled = Some(stored),
                    Err(error) => {
                        window.strip.enabled = before;
                        window.strip.error = Some(strip_error_text(&error));
                    }
                }
            })
        });
    }

    /// The window closed: settings are saved and a changed skin goes to the server once
    /// (`ApplicationSettingsViewModel.Dispose`).
    pub fn close_settings(&mut self) {
        self.commit_custom_draft();
        let Some(window) = self.windows.settings.take() else {
            return;
        };
        #[cfg(windows)]
        self.flush_personal_path(&window.app_pages);
        self.save_config();
        if !window.opened_skin.eq_ignore_ascii_case(&self.options.skin) {
            self.push_skin();
        }
    }
}

/// What the window asked for this frame.
pub enum SettingsAsk {
    Command(Command),
    Close,
    Refresh,
    /// Not upstream: the settings and the account's, now.
    SyncNow,
    OpenOnServer(&'static str),
    SignOut,
    /// What a task page asked of the app.
    TaskPage(crate::task_pages::TaskPageAsk),
    /// What an application page asked of the app.
    AppPage(crate::app_pages::AppPageAsk),
}

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Vec<SettingsAsk> {
    let colors = state.colors.clone();
    let full = ui.max_rect();
    ui.painter()
        .rect_filled(full, 0.0, colors.background_main());
    // Not upstream: the keys of the search in the main window lead to this window's own.
    let find = |i: &mut egui::InputState| {
        i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)
            || i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)
    };
    let search = Id::new("settings-search");
    // Not while a shortcut is being typed: it may be made of these very keys.
    if !state.captures.hotkeys.ignore && ui.input_mut(find) {
        ui.memory_mut(|m| m.request_focus(search));
    }
    let Some(window) = state.windows.settings.as_mut() else {
        return Vec::new();
    };
    let mut escape = crate::dialogs::chrome::escape_is_for_the_window(ui);
    // Not upstream, where Escape closes the window with the search in it, and does nothing at
    // all when nothing was found: it empties the search first.
    if escape && !window.search.is_empty() && (window.searching || !window.any_match()) {
        window.search.clear();
        ui.memory_mut(|m| m.request_focus(search));
        escape = false;
    }
    let nav_width = (full.width() * 0.26).clamp(220.0, 276.0);
    let nav = Rect::from_min_size(full.min, vec2(nav_width, full.height()));
    navigation(ui, state, &colors, nav);
    let right = Rect::from_min_max(pos2(nav.right(), full.top()), full.max);
    let Some(window) = state.windows.settings.as_ref() else {
        return Vec::new();
    };
    if !window.any_match() {
        no_results(ui, state, &colors, right);
        return Vec::new();
    }
    let editor_open = window.task_pages.editor.is_some() || window.app_pages.editor.is_some();
    let mut asks = page_view(ui, state, &colors, right);
    // Something on the page may have taken it.
    if !editor_open && escape && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        asks.push(SettingsAsk::Close);
    }
    asks
}

/// The settings page in the main window's content area (`rect`), under the Graphite
/// skin: the side panel stands for the tree, and Escape does not leave the page.
pub fn embedded_ui(ui: &mut Ui, state: &mut AppState, rect: Rect) -> Vec<SettingsAsk> {
    let colors = state.colors.clone();
    page_view(ui, state, &colors, rect)
}

/// The chosen section's header and its page, scrolling, in `right`.
fn page_view(ui: &mut Ui, state: &mut AppState, colors: &Colors, right: Rect) -> Vec<SettingsAsk> {
    let mut asks = Vec::new();
    let Some(window) = state.windows.settings.as_mut() else {
        return asks;
    };
    let section_id = window.section.clone();
    window.page_area = right;
    let header_h = header(ui, colors, right, &section_id);
    let body = Rect::from_min_max(pos2(right.left(), right.top() + header_h), right.max);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(body);
    egui::ScrollArea::vertical()
        .id_salt(("settings-page", section_id.as_str()))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let width = body.width().min(820.0 + 56.0);
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                ui.add_space(28.0);
                ui.vertical(|ui| {
                    ui.set_width((width - 56.0).max(200.0));
                    crate::landmarks::page(ui, |ui| {
                        page(ui, state, colors, &section_id, &mut asks);
                    });
                });
            });
            ui.add_space(36.0);
        });
    asks
}

fn navigation(ui: &mut Ui, state: &mut AppState, colors: &Colors, rect: Rect) {
    let colors = &colors.chrome();
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, colors.background_toolbar());
    painter.vline(
        rect.right() - 0.5,
        rect.y_range(),
        Stroke::new(1.0, colors.border()),
    );
    let inner = rect.shrink(8.0);
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };

    // The search box: icon at 8, text padded 30 left, clear button when there is a query.
    let search = Rect::from_min_size(inner.min, vec2(inner.width(), 36.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(search));
    let field = Field {
        height: 36.0,
        width: Some(search.width()),
        hint: t(avalonia::SettingsNavigation_Search_settings),
        padding_x: 30.0,
        id: Some(Id::new("settings-search")),
        ..Field::new(&mut window.search)
    }
    .show(&mut child, colors);
    window.searching = field.has_focus();
    // Not upstream: Enter opens the first page found, at the setting that was found on it.
    let first = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    paint_icon(
        ui,
        &painter,
        pos2(search.left() + 8.0 + 8.0, search.center().y),
        icons::SEARCH,
        16.0,
        colors.text_secondary(),
    );
    if !window.search.is_empty() {
        let clear = Rect::from_center_size(
            pos2(search.right() - 7.0 - 13.0, search.center().y),
            vec2(26.0, 26.0),
        );
        let response = ui.interact(clear, Id::new("settings-search-clear"), Sense::click());
        if response.hovered() {
            painter.circle_filled(clear.center(), 13.0, colors.control_background_hover());
        }
        paint_icon(
            ui,
            &painter,
            clear.center(),
            icons::X,
            15.0,
            colors.text_secondary(),
        );
        if response
            .on_hover_text(t(avalonia::SettingsNavigation_ClearSearch))
            .clicked()
        {
            window.search.clear();
        }
    }

    let list = Rect::from_min_max(pos2(inner.left(), search.bottom() + 10.0), inner.max);
    let mut list_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(list)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    list_ui.set_clip_rect(list);
    let searching = !window.search.trim().is_empty();
    let mut select = None;
    let mut look_for = None;
    if first && searching {
        let mut pages = window
            .groups
            .iter()
            .flat_map(|g| g.sections.iter().map(move |sec| (g, sec)));
        if let Some((_, section)) = pages.find(|(g, sec)| window.matches(g, sec)) {
            select = Some(section.id);
            // A page that is called so itself opens at its top.
            if !crate::myspace::search::matches(t(section.title), window.search.trim()) {
                look_for = window.settings_found(section).first().copied();
            }
        }
    }
    egui::ScrollArea::vertical()
        .id_salt("settings-nav")
        .auto_shrink([false, false])
        .show(&mut list_ui, |ui| {
            let width = list.width();
            for (index, group) in window.groups.iter().enumerate() {
                let visible: Vec<&Section> = group
                    .sections
                    .iter()
                    .filter(|sec| window.matches(group, sec))
                    .collect();
                if visible.is_empty() {
                    continue;
                }
                if group.sections.len() == 1 {
                    let section = group.sections[0].id;
                    let selected = window.section == section;
                    if nav_item(
                        ui,
                        colors,
                        width,
                        0.0,
                        Some(group.icon),
                        t(group.title),
                        selected,
                        None,
                    )
                    .clicked()
                    {
                        select = Some(section);
                    }
                    if searching
                        && let Some(key) = found_rows(ui, colors, width, 0.0, window, visible[0])
                    {
                        select = Some(section);
                        look_for = Some(key);
                    }
                    continue;
                }
                let expanded = window.expanded[index] || searching;
                let response = nav_item(
                    ui,
                    colors,
                    width,
                    0.0,
                    Some(group.icon),
                    t(group.title),
                    false,
                    Some(expanded),
                );
                if response.clicked() {
                    window.expanded[index] = !window.expanded[index];
                    if !window.expanded[index] {
                        continue;
                    }
                    select = Some(visible[0].id);
                }
                if expanded {
                    for section in visible {
                        let selected = window.section == section.id;
                        if nav_item(
                            ui,
                            colors,
                            width,
                            16.0,
                            Some(section.icon),
                            t(section.title),
                            selected,
                            None,
                        )
                        .clicked()
                        {
                            select = Some(section.id);
                        }
                        if searching
                            && let Some(key) = found_rows(ui, colors, width, 16.0, window, section)
                        {
                            select = Some(section.id);
                            look_for = Some(key);
                        }
                    }
                }
            }
        });
    if let Some(section) = select {
        window.section = section.to_string();
        window.reveal(section);
    }
    if let Some(key) = look_for {
        crate::landmarks::look_for(ui.ctx(), t(key));
    }
}

/// Not upstream: the settings a search found on a page, under the page's line. Returns the one
/// that was clicked.
fn found_rows(
    ui: &mut Ui,
    colors: &Colors,
    width: f32,
    indent: f32,
    window: &SettingsWindow,
    section: &Section,
) -> Option<Key> {
    let mut clicked = None;
    for key in window.settings_found(section) {
        let name = crate::settings_index::name(key);
        let color = colors.text_on_panel();
        // A long name goes on in a second line.
        let room = width - 66.0 - indent;
        let galley = layout(ui, trimmed(name, 12.0, Weight::Normal, color, room, 2));
        let height = galley.size().y.max(16.0) + 10.0;
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        let painter = ui.painter();
        if response.hovered() {
            painter.rect_filled(rect, 6.0, colors.control_background_hover());
        }
        let left = rect.left() + 60.0 + indent;
        painter.circle_filled(pos2(left - 12.0, rect.center().y), 2.0, colors.accent_ink());
        let cut = galley.elided;
        painter.galley(
            pos2(left, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
        let response = if cut {
            response.on_hover_text(name)
        } else {
            response
        };
        if response.clicked() {
            clicked = Some(key);
        }
    }
    clicked
}

/// One line of the tree: 32 tall, 1 apart, the selected one on the accent.
#[allow(clippy::too_many_arguments)]
fn nav_item(
    ui: &mut Ui,
    colors: &Colors,
    width: f32,
    indent: f32,
    glyph: Option<char>,
    title: &str,
    selected: bool,
    expander: Option<bool>,
) -> egui::Response {
    ui.add_space(1.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    ui.add_space(1.0);
    let painter = ui.painter();
    let radius = if colors.graphite { 8.0 } else { 4.0 };
    if selected {
        painter.rect_filled(rect, radius, colors.selected_fill());
    } else if response.hovered() {
        painter.rect_filled(rect, radius, colors.control_background_hover());
    }
    let color = if selected {
        colors.selected_text()
    } else {
        colors.text_on_panel()
    };
    let mut x = rect.left() + 4.0 + indent;
    if let Some(open) = expander {
        let chevron = if open {
            icons::CHEVRON_DOWN
        } else {
            icons::CHEVRON_RIGHT
        };
        paint_icon(
            ui,
            painter,
            pos2(x + 8.0, rect.center().y),
            chevron,
            12.0,
            color,
        );
    }
    x += 16.0;
    if let Some(glyph) = glyph {
        paint_icon(
            ui,
            painter,
            pos2(x + 2.0 + 10.0, rect.center().y),
            glyph,
            16.0,
            color,
        );
        x += 2.0 + 20.0 + 6.0;
    }
    let text = layout(
        ui,
        trimmed(
            title,
            13.0,
            Weight::Normal,
            color,
            (rect.right() - 6.0 - x).max(10.0),
            1,
        ),
    );
    painter.galley(pos2(x, rect.center().y - text.size().y / 2.0), text, color);
    response
}

fn header(ui: &mut Ui, colors: &Colors, rect: Rect, section_id: &str) -> f32 {
    let Some((group, section)) = find_section(section_id) else {
        return 0.0;
    };
    let width = (rect.width() - 56.0).min(820.0);
    let left = rect.left() + 28.0;
    let group_title = t(group.title);
    let show_group = !group_title.is_empty() && group_title != t(section.title);
    let group_g = show_group.then(|| {
        layout(
            ui,
            job(group_title, 12.0, Weight::Normal, colors.text_secondary()),
        )
    });
    let icon = icon_galley(ui, section.icon, 22.0, colors.accent_ink());
    let title = layout(
        ui,
        trimmed(
            t(section.title),
            24.0,
            Weight::SemiBold,
            colors.heading(),
            width - icon.size().x - 10.0,
            1,
        ),
    );
    let description = layout(
        ui,
        wrapped(
            t(section.hint),
            13.0,
            Weight::Normal,
            colors.text_secondary(),
            width.min(640.0),
        ),
    );
    let mut h = 18.0;
    if let Some(g) = &group_g {
        h += g.size().y + 5.0;
    }
    let title_row = title.size().y.max(icon.size().y);
    h += title_row + 5.0 + description.size().y + 16.0 + 1.0;
    let band = Rect::from_min_size(rect.min, vec2(rect.width(), h));
    let painter = ui.painter();
    painter.hline(
        band.x_range(),
        band.bottom() - 0.5,
        Stroke::new(1.0, colors.border()),
    );
    let mut y = band.top() + 18.0;
    if let Some(g) = group_g {
        let gh = g.size().y;
        painter.galley(pos2(left, y), g, colors.text_secondary());
        y += gh + 5.0;
    }
    let icon_w = icon.size().x;
    painter.galley(
        pos2(left, y + (title_row - icon.size().y) / 2.0),
        icon,
        colors.accent_ink(),
    );
    painter.galley(
        pos2(left + icon_w + 10.0, y + (title_row - title.size().y) / 2.0),
        title,
        colors.heading(),
    );
    y += title_row + 5.0;
    painter.galley(pos2(left, y), description, colors.text_secondary());
    h
}

fn no_results(ui: &mut Ui, state: &mut AppState, colors: &Colors, rect: Rect) {
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };
    let query = window.search.clone();
    let painter = ui.painter().clone();
    let title = layout(
        ui,
        wrapped(
            &format(
                t(s::SettingsWindow_NoResultsTitle),
                &[Arg::from(query.as_str())],
            ),
            17.0,
            Weight::SemiBold,
            colors.text_secondary(),
            440.0,
        ),
    );
    let hint = layout(
        ui,
        wrapped(
            t(s::SettingsWindow_NoResultsHint),
            13.0,
            Weight::Normal,
            colors.text_secondary(),
            440.0,
        ),
    );
    let icon = icon_galley(ui, icons::SEARCH_X, 38.0, colors.text_secondary());
    let h = icon.size().y + 12.0 + title.size().y + 12.0 + hint.size().y + 12.0 + 40.0;
    let mut y = rect.center().y - h / 2.0;
    let cx = rect.center().x;
    let icon_h = icon.size().y;
    painter.galley(
        pos2(cx - icon.size().x / 2.0, y),
        icon,
        colors.text_secondary(),
    );
    y += icon_h + 12.0;
    let title_h = title.size().y;
    painter.galley(
        pos2(cx - title.size().x / 2.0, y),
        title,
        colors.text_secondary(),
    );
    y += title_h + 12.0;
    let hint_h = hint.size().y;
    painter.galley(
        pos2(cx - hint.size().x / 2.0, y),
        hint,
        colors.text_secondary(),
    );
    y += hint_h + 12.0;
    let look = Look::button(colors);
    let label = t(s::SettingsWindow_ClearSearch);
    let w = button_width(ui, &look, Content::label(label));
    if crate::widgets::button_at(
        ui,
        colors,
        &look,
        Content::label(label),
        true,
        Rect::from_min_size(pos2(cx - w / 2.0, y), vec2(w, 40.0)),
    )
    .clicked()
    {
        window.search.clear();
    }
}

/// `Border.section-card`: popup fill, 8 px corners, 16,14 padding, 12 below.
fn section_card(ui: &mut Ui, colors: &Colors, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(colors.background_popup())
        .stroke(Stroke::new(1.0, colors.border()))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(width - 34.0);
            add(ui);
        });
    ui.add_space(12.0);
}

fn section_title(ui: &mut Ui, colors: &Colors, text: &str) {
    ui.add_space(1.0);
    let at = crate::widgets::text(ui, text, 15.0, Weight::SemiBold, colors.text());
    crate::landmarks::title(ui, colors, text, at.rect);
    ui.add_space(3.0);
}

fn hint(ui: &mut Ui, colors: &Colors, text: &str) {
    crate::widgets::text_wrapped(ui, text, 12.0, Weight::Normal, colors.text_secondary());
}

/// `Button.compact` of the settings pages: 32 tall, 10 px padding.
fn compact(colors: &Colors) -> Look {
    Look {
        spacing: 6.0,
        ..Look::button(colors).height(32.0).padding(10.0)
    }
}

/// A label column of `label_w` and a value.
fn field_row(ui: &mut Ui, colors: &Colors, label_w: f32, label: &str, value: &str) {
    let width = ui.available_width();
    let label_g = layout(
        ui,
        wrapped(
            label,
            13.0,
            Weight::Normal,
            colors.text_secondary(),
            label_w,
        ),
    );
    let value_g = layout(
        ui,
        wrapped(
            value,
            13.0,
            Weight::Normal,
            colors.text(),
            (width - label_w - 8.0).max(40.0),
        ),
    );
    let h = label_g.size().y.max(value_g.size().y);
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    ui.painter().galley(
        pos2(r.left(), r.center().y - label_g.size().y / 2.0),
        label_g,
        colors.text_secondary(),
    );
    ui.painter().galley(
        pos2(
            r.left() + label_w + 8.0,
            r.center().y - value_g.size().y / 2.0,
        ),
        value_g,
        colors.text(),
    );
}

fn page(
    ui: &mut Ui,
    state: &mut AppState,
    colors: &Colors,
    section: &str,
    asks: &mut Vec<SettingsAsk>,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    match section {
        "account.profile" => profile_page(ui, state, colors, asks),
        "account.links" => links_page(ui, state, colors, asks),
        "account.storage" => storage_page(ui, colors),
        "application.theme" => theme_page(ui, state, colors),
        "application.general"
        | "application.integration"
        | "application.paths"
        | "application.settings"
        | "application.clipboard-formats"
        | "application.upload"
        | "application.history"
        | "application.print"
        | "application.proxy"
        | "application.advanced" => app_page(ui, state, colors, section, asks),
        crate::custom_uploaders_page::SECTION => {
            crate::custom_uploaders_page::page(ui, state, colors)
        }
        "application.components" => crate::components_window::settings_page(ui, state, colors),
        "hotkeys.list" => {
            let area = state
                .windows
                .settings
                .as_ref()
                .map(|w| w.page_area)
                .unwrap_or(Rect::NOTHING);
            crate::hotkey_page::page(ui, state, colors, area)
        }
        task if task.starts_with("task.") => task_page(ui, state, colors, task, asks),
        _ => {}
    }
}

/// An application page over the settings document.
fn app_page(
    ui: &mut Ui,
    state: &mut AppState,
    colors: &Colors,
    section: &str,
    asks: &mut Vec<SettingsAsk>,
) {
    use crate::app_pages::{AppPagesCtx, format_editor, page};
    use crate::settings_kit::Binder;
    let qa = state.env.qa || state.mode != crate::app::Mode::Normal;
    let screenshots_preview = state.screenshots_folder_preview();
    let personal_folder = state.env.profile.display().to_string();
    // Windows: an empty box means `Documents\Modlight`; QA shows its own folder there.
    #[cfg(windows)]
    let personal_default = if qa {
        personal_folder.clone()
    } else {
        crate::personal_folder::default_folder()
            .display()
            .to_string()
    };
    #[cfg(not(windows))]
    let personal_default = personal_folder.clone();
    let language = state.config.language();
    let signed_in = state.account.is_signed_in();
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };
    // Back from the system's settings, where the app is allowed to start with the computer or
    // taken off the list: the page says how it is there now.
    if ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
        window.startup = None;
    }
    if section == "application.integration" && window.startup.is_none() {
        window.startup = Some(if qa {
            crate::platform::integration::StartupState::NotAvailable
        } else {
            crate::platform::integration::startup_state()
        });
        // `StartupManager.OtherCopyStartupTargetPath`: the folder, which tells the copies
        // apart and fits on the check box.
        #[cfg(windows)]
        if !qa {
            window.startup_other_copy = crate::platform::integration::startup_other_copy()
                .and_then(|exe| exe.parent().map(|f| f.display().to_string()));
        }
    }
    #[cfg(windows)]
    if section == "application.integration" && window.explorer.is_none() {
        window.explorer = Some(if qa {
            crate::app_pages::ExplorerMenus::default()
        } else {
            crate::app_pages::ExplorerMenus {
                context_menu: crate::platform::integration::context_menu_enabled(),
                send_to: crate::platform::integration::send_to_enabled(),
            }
        });
    }
    // Windows: `ReadPersonalPathConfig` when the page first shows (QA reads no file).
    #[cfg(windows)]
    if section == "application.paths" && window.app_pages.personal_path.is_none() {
        window.app_pages.personal_path = Some(if qa {
            String::new()
        } else {
            crate::personal_folder::read_config()
        });
    }
    let explorer = window.explorer.unwrap_or_default();
    let startup = window
        .startup
        .unwrap_or(crate::platform::integration::StartupState::NotAvailable);
    let mut pages = std::mem::take(&mut window.app_pages);
    let area = window.page_area;
    let mut ctx = AppPagesCtx {
        colors,
        state: &mut pages,
        asks: Vec::new(),
        language,
        personal_folder,
        personal_default,
        screenshots_preview,
        startup,
        startup_other_copy: window.startup_other_copy.clone(),
        explorer,
        updates_visible: modlight_core::update::has_release_channel(),
        dialogs: !qa,
        strip: window.strip.clone(),
        signed_in,
    };
    let mut root = std::mem::take(state.config.values_mut());
    let mut binder = Binder::new(&mut root);
    page(ui, &mut ctx, &mut binder, section);
    format_editor(ui, colors, ctx.state, &mut binder, area);
    let changed = binder.changed;
    let page_asks = std::mem::take(&mut ctx.asks);
    *state.config.values_mut() = root;
    if let Some(window) = state.windows.settings.as_mut() {
        window.app_pages = pages;
    }
    if changed {
        state.sync_upload_settings();
        state.save_config();
    }
    asks.extend(page_asks.into_iter().map(SettingsAsk::AppPage));
}

/// A task page over `DefaultTaskSettings` (every card enabled, no override cards).
fn task_page(
    ui: &mut Ui,
    state: &mut AppState,
    colors: &Colors,
    section: &str,
    asks: &mut Vec<SettingsAsk>,
) {
    use crate::settings_kit::Binder;
    use crate::task_pages::{TaskPagesCtx, TaskTarget, editors, page};
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };
    let mut pages = std::mem::take(&mut window.task_pages);
    let area = window.page_area;
    let target = window.target;
    let mut object = state.task_object(target);
    let mut auto_increment = state
        .config
        .get("NameParserAutoIncrementNumber")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let defaults = state.config.get("DefaultTaskSettings");
    let covers = defaults.and_then(|d| d.pointer("/ImageSettings/CoverPrivateData"));
    let covers_everywhere = covers.and_then(serde_json::Value::as_bool) == Some(true);
    let mut ctx = TaskPagesCtx {
        colors,
        covers_everywhere,
        is_default: target == TaskTarget::Defaults,
        state: &mut pages,
        asks: Vec::new(),
        auto_increment: &mut auto_increment,
        auto_increment_changed: false,
        dev_mode: state.config.dev_mode(),
        dialogs: !state.env.qa && state.mode == crate::app::Mode::Normal,
    };
    let mut binder = Binder::new(&mut object);
    page(ui, &mut ctx, &mut binder, section);
    editors(ui, &mut ctx, &mut binder, area);
    let changed = binder.changed;
    let page_asks = std::mem::take(&mut ctx.asks);
    let auto_changed = ctx.auto_increment_changed;
    if let Some(window) = state.windows.settings.as_mut() {
        window.task_pages = pages;
    }
    if changed {
        match target {
            TaskTarget::Defaults => {
                state
                    .config
                    .set("DefaultTaskSettings", serde_json::Value::Object(object));
            }
            TaskTarget::Hotkey(serial) => {
                if let Some(hotkey) = state.hotkey_mut(serial) {
                    hotkey.task = serde_json::Value::Object(object);
                }
                state.captures.hotkeys.follow_tasks();
                state.save_hotkeys();
            }
        }
    }
    if auto_changed {
        state.set_name_counter(auto_increment);
    }
    if (changed && target == TaskTarget::Defaults) || auto_changed {
        state.save_config();
    }
    asks.extend(page_asks.into_iter().map(SettingsAsk::TaskPage));
}

fn signed_out_card(ui: &mut Ui, colors: &Colors, asks: &mut Vec<SettingsAsk>, tall: bool) {
    section_card(ui, colors, |ui| {
        if tall {
            ui.set_min_height(380.0 - 28.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(440.0);
                ui.add_space(((380.0 - 28.0 - 300.0) / 2.0_f32).max(0.0));
                crate::widgets::icon(ui, icons::CIRCLE_USER_ROUND, 44.0, colors.accent_ink());
                ui.add_space(10.0);
                section_title(ui, colors, t(s::SettingsWindow_AccountSignedOut));
                ui.add_space(10.0);
                let g = layout(ui, {
                    let mut j = wrapped(
                        t(s::SettingsWindow_AccountSignedOutHint),
                        12.0,
                        Weight::Normal,
                        colors.text_secondary(),
                        440.0,
                    );
                    j.halign = egui::Align::Center;
                    j
                });
                let (r, _) = ui.allocate_exact_size(vec2(440.0, g.size().y), Sense::hover());
                ui.painter()
                    .galley(pos2(r.center().x, r.top()), g, colors.text_secondary());
                ui.add_space(16.0);
                for (glyph, key) in [
                    (icons::UPLOAD, s::SettingsWindow_AccountSignedOutUploads),
                    (icons::IMAGES, s::SettingsWindow_AccountSignedOutLibrary),
                    (icons::PALETTE, texts::ACCOUNT_SIGNED_OUT_SYNC),
                ] {
                    let text = layout(
                        ui,
                        wrapped(
                            t(key),
                            12.0,
                            Weight::Normal,
                            colors.text_secondary(),
                            440.0 - 24.0,
                        ),
                    );
                    let (r, _) = ui
                        .allocate_exact_size(vec2(440.0, text.size().y.max(16.0)), Sense::hover());
                    paint_icon(
                        ui,
                        ui.painter(),
                        pos2(r.left() + 7.5, r.top() + 8.0),
                        glyph,
                        15.0,
                        colors.text_secondary(),
                    );
                    ui.painter().galley(
                        pos2(r.left() + 24.0, r.top()),
                        text,
                        colors.text_secondary(),
                    );
                    ui.add_space(7.0);
                }
                ui.add_space(4.0);
                if button(
                    ui,
                    colors,
                    &compact(colors),
                    Content::label(t(s::MainMenuBuilder_SignIn)),
                    true,
                )
                .clicked()
                {
                    asks.push(SettingsAsk::Command(Command::ShowSignIn));
                }
            });
        } else {
            section_title(ui, colors, t(s::SettingsWindow_AccountSignedOut));
            ui.add_space(8.0);
            hint(ui, colors, t(s::SettingsWindow_AccountSignedOutHint));
            ui.add_space(8.0);
            if button(
                ui,
                colors,
                &compact(colors),
                Content::label(t(s::MainMenuBuilder_SignIn)),
                true,
            )
            .clicked()
            {
                asks.push(SettingsAsk::Command(Command::ShowSignIn));
            }
        }
    });
}

fn profile_page(ui: &mut Ui, state: &mut AppState, colors: &Colors, asks: &mut Vec<SettingsAsk>) {
    if !state.account.is_signed_in() {
        signed_out_card(ui, colors, asks, true);
        return;
    }
    let Some(window) = state.windows.settings.as_ref() else {
        return;
    };
    let page = window.account.clone();
    let stored = state.account.account().clone();
    let name = page
        .info
        .as_ref()
        .map(modlight_api::display_name)
        .unwrap_or_else(|| state.account.display_name());
    let email = page
        .info
        .as_ref()
        .and_then(|i| i.email.clone())
        .unwrap_or(stored.email.clone());
    let host = page
        .info
        .as_ref()
        .and_then(|i| i.host.clone())
        .unwrap_or(stored.host.clone());
    let texture = state.media.avatar.texture().cloned();
    section_card(ui, colors, |ui| {
        ui.horizontal(|ui| {
            let (circle, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            crate::signin::paint_avatar(ui, colors, circle, texture.as_ref(), &name, 34.0, 24.0);
            ui.painter()
                .circle_stroke(circle.center(), 32.0, Stroke::new(1.0, colors.border()));
            ui.add_space(14.0);
            ui.vertical(|ui| {
                ui.add_space(4.0);
                crate::widgets::text(ui, &name, 18.0, Weight::SemiBold, colors.text_secondary());
                ui.add_space(3.0);
                crate::widgets::text(ui, &email, 13.0, Weight::Normal, colors.text());
                ui.add_space(3.0);
                crate::widgets::text(ui, &host, 13.0, Weight::Normal, colors.text());
            });
        });
        ui.add_space(10.0);
        hint(ui, colors, t(s::SettingsWindow_AccountAvatarHint));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if button(
                ui,
                colors,
                &compact(colors),
                Content::both(
                    icons::EXTERNAL_LINK,
                    t(s::SettingsWindow_AccountOpenProfile),
                ),
                true,
            )
            .clicked()
            {
                asks.push(SettingsAsk::OpenOnServer("/dashboard/profile"));
            }
            ui.add_space(8.0);
            if button(
                ui,
                colors,
                &compact(colors),
                Content::label(t(s::SettingsWindow_AccountRefresh)),
                true,
            )
            .clicked()
            {
                asks.push(SettingsAsk::Refresh);
            }
        });
        if !page.status.is_empty() {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if page.busy {
                    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    crate::widgets::paint_progress(
                        ui,
                        colors,
                        Rect::from_center_size(r.center(), vec2(16.0, 3.0)),
                        None,
                    );
                    ui.add_space(8.0);
                }
                hint(ui, colors, &page.status);
            });
        }
    });
    // Storage.
    let (quota_text, percent) = quota(page.info.as_ref());
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::SettingsWindow_AccountStorageUsed));
        ui.add_space(6.0);
        crate::widgets::text_wrapped(ui, &quota_text, 13.0, Weight::Normal, colors.text());
        if let Some(percent) = percent {
            ui.add_space(6.0);
            let w = ui.available_width();
            crate::widgets::progress(ui, colors, w, 8.0, Some(percent / 100.0));
        }
    });
    // Not upstream: whether the settings follow the account, and when they last did.
    let running = state.sync_running || state.sync_note.asked;
    let note = state.sync_note.text(state.sync_running, state.env.now());
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(port::SettingsSyncTitle));
        ui.add_space(6.0);
        hint(ui, colors, t(port::SettingsSyncHint));
        ui.add_space(6.0);
        crate::widgets::text_wrapped(ui, &note, 13.0, Weight::Normal, colors.text());
        ui.add_space(8.0);
        let again = Content::both(icons::REFRESH_CW, t(port::SettingsSyncNow));
        if button(ui, colors, &compact(colors), again, !running).clicked() {
            asks.push(SettingsAsk::SyncNow);
        }
    });
    // "2 min ago" goes on.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs(30));
    // Security.
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::SettingsWindow_AccountSecurity));
        ui.add_space(6.0);
        hint(ui, colors, t(s::SettingsWindow_AccountPasswordHint));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if button(
                ui,
                colors,
                &compact(colors),
                Content::both(icons::KEY_ROUND, t(s::SettingsWindow_AccountChangePassword)),
                true,
            )
            .clicked()
            {
                asks.push(SettingsAsk::OpenOnServer("/dashboard/profile"));
            }
            ui.add_space(8.0);
            if button(
                ui,
                colors,
                &compact(colors),
                Content::both(icons::LOG_OUT, t(s::SettingsWindow_AccountSignOut)),
                true,
            )
            .clicked()
            {
                asks.push(SettingsAsk::SignOut);
            }
        });
    });
}

/// `ShowQuota`: the sentence, and the percentage when there is a limit.
fn quota(info: Option<&AccountInfo>) -> (String, Option<f32>) {
    let Some(quota) = info.and_then(|i| i.quota.as_ref()) else {
        return (String::new(), None);
    };
    match quota.max.filter(|max| !quota.unlimited && *max > 0) {
        None => (
            format(
                t(s::SettingsWindow_AccountQuotaUnlimited),
                &[Arg::from(cloud_size(quota.used))],
            ),
            None,
        ),
        Some(max) => (
            format(
                t(s::SettingsWindow_AccountQuotaUsed),
                &[
                    Arg::from(cloud_size(quota.used)),
                    Arg::from(cloud_size(max)),
                ],
            ),
            Some((quota.used as f32 * 100.0 / max as f32).clamp(0.0, 100.0)),
        ),
    }
}

fn links_page(ui: &mut Ui, state: &mut AppState, colors: &Colors, asks: &mut Vec<SettingsAsk>) {
    if !state.account.is_signed_in() {
        signed_out_card(ui, colors, asks, false);
    } else {
        let Some(window) = state.windows.settings.as_ref() else {
            return;
        };
        let info = window.account.info.clone();
        let stored = state.account.account().clone();
        let host = info
            .as_ref()
            .and_then(|i| i.host.clone())
            .unwrap_or(stored.host.clone());
        let tag = info
            .as_ref()
            .and_then(|i| i.tag.clone())
            .unwrap_or(stored.tag.clone());
        let preview = if host.is_empty() {
            String::new()
        } else if tag.is_empty() {
            format!("{}/…", host.trim_end_matches('/'))
        } else {
            format!("{}/{}/…", host.trim_end_matches('/'), tag)
        };
        section_card(ui, colors, |ui| {
            section_title(ui, colors, t(s::SettingsWindow_AccountLinkShape));
            ui.add_space(8.0);
            field_row(ui, colors, 190.0, t(s::SettingsWindow_AccountDomain), &host);
            ui.add_space(6.0);
            field_row(ui, colors, 190.0, t(s::SettingsWindow_AccountTag), &tag);
            ui.add_space(6.0);
            field_row(
                ui,
                colors,
                190.0,
                t(s::SettingsWindow_AccountLinkPreview),
                &preview,
            );
            ui.add_space(8.0);
            hint(ui, colors, t(s::SettingsWindow_AccountDomainHint));
        });
        let privacy = info
            .as_ref()
            .map(|i| {
                if i.hide_uploads {
                    t(s::SettingsWindow_AccountPrivateYes)
                } else {
                    t(s::SettingsWindow_AccountPrivateNo)
                }
            })
            .unwrap_or("");
        let copied = info
            .as_ref()
            .map(|i| {
                if i.copy_raw {
                    t(s::SettingsWindow_AccountCopyRaw)
                } else {
                    t(s::SettingsWindow_AccountCopyPage)
                }
            })
            .unwrap_or("");
        section_card(ui, colors, |ui| {
            section_title(ui, colors, t(s::SettingsWindow_AccountPrivacy));
            ui.add_space(8.0);
            field_row(
                ui,
                colors,
                190.0,
                t(s::SettingsWindow_AccountPrivateByDefault),
                privacy,
            );
            ui.add_space(6.0);
            field_row(
                ui,
                colors,
                190.0,
                t(s::SettingsWindow_AccountCopiedLink),
                copied,
            );
            ui.add_space(8.0);
            hint(ui, colors, t(s::SettingsWindow_AccountPrivacyHint));
        });
    }
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::SettingsWindow_AccountNaming));
        ui.add_space(8.0);
        hint(ui, colors, t(s::SettingsWindow_AccountNamingHint));
    });
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::SettingsWindow_AccountFilePassword));
        ui.add_space(8.0);
        hint(ui, colors, t(s::SettingsWindow_AccountFilePasswordHint));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            crate::widgets::icon(ui, icons::TRIANGLE_ALERT, 16.0, colors.accent_ink());
            ui.add_space(8.0);
            ui.vertical(|ui| hint(ui, colors, t(s::SettingsWindow_AccountFilePasswordWarning)));
        });
    });
    if button(
        ui,
        colors,
        &compact(colors),
        Content::both(
            icons::EXTERNAL_LINK,
            t(s::SettingsWindow_AccountOpenProfile),
        ),
        true,
    )
    .clicked()
    {
        asks.push(SettingsAsk::OpenOnServer("/dashboard/profile"));
    }
}

fn storage_page(ui: &mut Ui, colors: &Colors) {
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::SettingsWindow_AccountDefaultFolder));
        ui.add_space(8.0);
        hint(ui, colors, t(s::TaskSettingsWindow_ModlightFolderHint));
    });
}

fn label_row(ui: &mut Ui, colors: &Colors, label: &str, add: impl FnOnce(&mut Ui)) {
    let line = ui.horizontal(|ui| {
        let g = layout(
            ui,
            wrapped(label, 13.0, Weight::Normal, colors.text_secondary(), 190.0),
        );
        let (r, _) = ui.allocate_exact_size(vec2(190.0, 32.0), Sense::hover());
        ui.painter().galley(
            pos2(r.left(), r.center().y - g.size().y / 2.0),
            g,
            colors.text_secondary(),
        );
        ui.add_space(8.0);
        add(ui);
    });
    crate::landmarks::here(ui, colors, label, line.response.rect);
}

fn theme_page(ui: &mut Ui, state: &mut AppState, colors: &Colors) {
    let mut changed = false;
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::ApplicationSettingsWindow_ApplicationTheme));
        ui.add_space(6.0);
        let mut follow = state.options.use_system_theme;
        if checkbox(
            ui,
            colors,
            &mut follow,
            Some(t(s::ApplicationSettingsWindow_FollowSystemTheme)),
            true,
        )
        .changed()
        {
            state.options.use_system_theme = follow;
            changed = true;
        }
        if !state.options.use_system_theme {
            ui.add_space(6.0);
            let current = if state.options.theme.eq_ignore_ascii_case("light") {
                "Light"
            } else {
                "Dark"
            }
            .to_string();
            let options = vec![
                (
                    "Dark".to_string(),
                    t(s::ApplicationSettingsWindow_Dark).to_string(),
                ),
                (
                    "Light".to_string(),
                    t(s::ApplicationSettingsWindow_Light).to_string(),
                ),
            ];
            label_row(
                ui,
                colors,
                t(s::ApplicationSettingsWindow_ThemeLabel),
                |ui| {
                    if let Some(theme) = combo(ui, colors, "theme", 130.0, &current, &options) {
                        state.options.theme = theme;
                        changed = true;
                    }
                },
            );
        }
    });
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::ApplicationSettingsWindow_Skin));
        ui.add_space(6.0);
        let current = resolve_skin(Some(&state.options.skin)).id.to_string();
        let options: Vec<(String, String)> = SKINS
            .iter()
            .map(|skin| (skin.id.to_string(), skin.name(state.language).to_string()))
            .collect();
        label_row(ui, colors, t(s::ApplicationSettingsWindow_Skin), |ui| {
            if let Some(skin) = combo(ui, colors, "skin", 200.0, &current, &options) {
                state.options.set_skin(&skin);
                changed = true;
            }
        });
        ui.add_space(6.0);
        hint(ui, colors, t(s::ApplicationSettingsWindow_SkinNote));
    });
    section_card(ui, colors, |ui| {
        section_title(ui, colors, t(s::ApplicationSettingsWindow_AccentColor));
        ui.add_space(6.0);
        let mut follow = state.options.use_system_accent_color;
        if checkbox(
            ui,
            colors,
            &mut follow,
            Some(t(s::ApplicationSettingsWindow_FollowSystemAccentColor)),
            true,
        )
        .changed()
        {
            state.options.use_system_accent_color = follow;
            changed = true;
        }
        if !state.options.use_system_accent_color {
            ui.add_space(6.0);
            label_row(
                ui,
                colors,
                t(s::ApplicationSettingsWindow_AccentColorLabel),
                |ui| {
                    // `ColorPickerDropdown` bound to `AccentColor` (MinWidth 130).
                    // Graphite: the brand default stands for the skin's own accent,
                    // which is what the window is painted with, so that is shown.
                    let accent = if colors.graphite && state.options.is_accent_default() {
                        colors.palette.skin_accent
                    } else {
                        state.options.accent_color()
                    };
                    let (r, _) = ui.allocate_exact_size(vec2(130.0, 32.0), Sense::hover());
                    let editor_colors = modlight_editor::ui::style::Colors {
                        dark: colors.dark,
                        palette: colors.palette,
                        graphite: colors.graphite,
                    };
                    let current = modlight_editor::color::Color::argb(
                        accent.a(),
                        accent.r(),
                        accent.g(),
                        accent.b(),
                    );
                    if let Some(modlight_editor::ui::pickers::ColorEvent::Picked(c)) =
                        modlight_editor::ui::pickers::color_dropdown(
                            ui,
                            &editor_colors,
                            Id::new("accent-color"),
                            r,
                            current,
                            false,
                            false,
                            true,
                            "",
                        )
                    {
                        set_accent_color(&mut state.options, c);
                        changed = true;
                    }
                },
            );
        }
    });
    if changed {
        state.refresh_theme(Some(ui.ctx()));
        state.save_config();
    }
}

/// `ApplicationThemeOptions.AccentColor`'s setter: the picked colour as `#AARRGGBB`.
fn set_accent_color(
    options: &mut modlight_core::theme::ThemeOptions,
    color: modlight_editor::color::Color,
) {
    options.accent_color_hex =
        modlight_core::theme::Rgba([color.r, color.g, color.b, color.a]).to_hex_argb();
}

/// Carry out what the window asked for.
pub fn handle(state: &mut AppState, asks: Vec<SettingsAsk>) {
    for ask in asks {
        match ask {
            SettingsAsk::Command(command) => state.push(command),
            SettingsAsk::Close => state.close_settings(),
            SettingsAsk::Refresh => state.refresh_account_page(),
            SettingsAsk::SyncNow => state.sync_settings_now(),
            SettingsAsk::OpenOnServer(path) => {
                let host = state.account.host().to_string();
                if state.credential().is_none() || host.is_empty() {
                    state.show_sign_in();
                } else {
                    let url = format!("{}{}", host.trim_end_matches('/'), path);
                    state.open_url(&url);
                }
            }
            // The pages follow it.
            SettingsAsk::SignOut => state.push(Command::SignOut),
            SettingsAsk::AppPage(ask) => state.app_page_ask(ask),
            SettingsAsk::TaskPage(ask) => {
                let target = state
                    .windows
                    .settings
                    .as_ref()
                    .map(|w| w.target)
                    .unwrap_or(crate::task_pages::TaskTarget::Defaults);
                task_page_ask(state, target, ask)
            }
        }
    }
}

/// What a task page asked of the app, for the settings `target` it edits.
pub fn task_page_ask(
    state: &mut AppState,
    target: crate::task_pages::TaskTarget,
    ask: crate::task_pages::TaskPageAsk,
) {
    use crate::task_pages::TaskPageAsk as A;
    match ask {
        A::SelectRegion => state.select_custom_region(target),
        A::ScreenRecordingOptions => state.open_ffmpeg_options(target),
        A::WatchFoldersChanged => state.update_watch_folders(),
        A::ImageEffects => state.open_image_effects_presets(target, None),
        A::LoadModlightFolders => state.load_modlight_folders(),
        // Handled by the pages themselves.
        A::NotificationButtons
        | A::PickSound(_)
        | A::EditAction(_)
        | A::EditWatchFolder(_)
        | A::PickScreenshotsFolder => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Follow system accent color" took the colour's picker away and changed nothing.
    #[test]
    fn the_accent_colour_of_the_system_is_followed_when_asked_for() {
        use modlight_core::theme::Rgba;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let own = state.theme.palette.accent_start;
        let orange = Rgba([247, 130, 27, 255]);
        state.system_accent = Some(orange);
        state.refresh_theme(None);
        assert_eq!(state.theme.palette.accent_start, own, "not asked for");
        state.options.use_system_accent_color = true;
        state.refresh_theme(None);
        assert_eq!(state.theme.palette.accent_start, orange);
        assert_eq!(state.colors.palette.accent_start, orange);
    }

    /// Signing in from the account page itself left it empty (no storage, blank links and
    /// privacy) and the upload page's metadata switch "loading" until the settings were opened
    /// again; signing in as somebody else left the one before on both.
    #[test]
    fn the_account_pages_follow_who_signs_in() {
        use modlight_core::account::{AccountStore, StoredAccount};
        let account = |tag: &str| {
            let account = StoredAccount {
                // Nobody listens there.
                host: "http://127.0.0.1:1".into(),
                tag: tag.into(),
                ..StoredAccount::default()
            };
            AccountStore::in_memory(account, &format!("token of {tag}"))
        };
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.show_settings(Some(ACCOUNT_SECTION));
        assert!(!state.windows.settings.as_ref().unwrap().account.busy);
        state.account = account("anna");
        state.signed_in(&ctx);
        let window = state.windows.settings.as_mut().unwrap();
        assert!(window.account.busy, "the account is read");
        assert_eq!(window.account.host, "http://127.0.0.1:1");
        // What the server says of her.
        window.account.info = Some(AccountInfo {
            tag: Some("anna".into()),
            ..Default::default()
        });
        window.strip.enabled = Some(true);
        // "Refresh" keeps it on the page while it asks again.
        state.refresh_account_page();
        let window = state.windows.settings.as_ref().unwrap();
        assert!(window.account.info.is_some() && window.strip.enabled.is_some());
        // Somebody else, without signing out first.
        state.account = account("bartek");
        state.signed_in(&ctx);
        let window = state.windows.settings.as_ref().unwrap();
        assert!(window.account.info.is_none(), "that was somebody else");
        assert_eq!(window.strip.enabled, None);
        assert!(window.account.busy);
        // And nobody: "Sign out" on the page itself, while he is still being read.
        let asked = window.account.generation;
        handle(&mut state, vec![SettingsAsk::SignOut]);
        assert!(state.pending.contains(&Command::SignOut));
        state.sign_out();
        let window = state.windows.settings.as_ref().unwrap();
        assert!(!window.account.busy);
        assert!(window.account.host.is_empty());
        assert!(window.account.generation > asked, "that answer is too late");
    }

    /// The Modlight folder page kept offering the folders of the account before, or "Sign in
    /// to choose a folder", after somebody signed in.
    #[test]
    fn the_folders_to_choose_from_are_of_who_is_signed_in() {
        use modlight_core::account::{AccountStore, StoredAccount};
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let account = StoredAccount {
            // Nobody listens there.
            host: "http://127.0.0.1:1".into(),
            tag: "bartek".into(),
            ..StoredAccount::default()
        };
        state.account = AccountStore::in_memory(account, "his token");
        state.show_settings(Some("task.upload-modlight"));
        let folders = &mut state.windows.settings.as_mut().unwrap().task_pages.folders;
        folders.requested = true;
        folders.folders = Some(vec![("f1".into(), "Anna's".into(), "Anna's".into())]);
        state.signed_in(&ctx);
        let folders = &mut state.windows.settings.as_mut().unwrap().task_pages.folders;
        assert!(
            folders.folders.is_none() && !folders.requested,
            "asked anew"
        );
        folders.folders = Some(Vec::new());
        state.sign_out();
        let folders = &state.windows.settings.as_ref().unwrap().task_pages.folders;
        assert!(folders.folders.is_none() && !folders.requested);
    }

    /// "Open Login Items..." leads to System Settings, where the app is allowed; back on the
    /// page it still said that it waits to be allowed, until the settings were closed.
    #[test]
    fn the_login_item_is_read_again_when_the_window_comes_back() {
        use crate::platform::integration::StartupState;
        let mut app = crate::qa::app("settings-theme", &crate::qa::Look::default());
        let state = &mut app.state_mut().app.state;
        state.show_settings(Some("application.integration"));
        app.run_steps(2);
        let window = |app: &mut egui_kittest::Harness<'static, crate::qa::ShotApp>| {
            let settings = &app.state().app.state.windows.settings;
            settings.as_ref().unwrap().startup
        };
        let read = window(&mut app);
        assert_eq!(read, Some(StartupState::NotAvailable));
        let settings = &mut app.state_mut().app.state.windows.settings;
        settings.as_mut().unwrap().startup = Some(StartupState::RequiresApproval);
        app.run_steps(2);
        assert_eq!(window(&mut app), Some(StartupState::RequiresApproval));
        app.event(egui::Event::WindowFocused(true));
        app.run_steps(2);
        assert_eq!(window(&mut app), read);
    }

    /// "powiadomien" found nothing: the page is about "powiadomień".
    #[test]
    fn a_page_is_found_without_the_accents_of_its_name() {
        use modlight_core::l10n::{Language, set_thread_language};
        set_thread_language(Some(Language::Polish));
        let mut window = SettingsWindow::new(DEFAULT_SECTION, "default");
        let mut found = |search: &str| -> Vec<&'static str> {
            window.search = search.into();
            let groups = window.groups.iter();
            let sections = groups.flat_map(|g| g.sections.iter().map(move |s| (g, s)));
            sections
                .filter(|(group, section)| window.matches(group, section))
                .map(|(_, section)| section.id)
                .collect()
        };
        let with = found("dźwięki");
        assert!(!with.is_empty());
        assert_eq!(found("dzwieki"), with);
        assert_eq!(found("  DŹWIEKI "), with);
        assert!(found("nie ma takiej strony").is_empty());
        set_thread_language(None);
    }

    /// The search knew the pages alone: "JPEG quality" was not found, though its page is there.
    /// Now the setting stands under its page in the tree, and Enter opens the page at it.
    #[test]
    fn the_search_finds_single_settings() {
        use egui::{Key as Press, Modifiers};
        use modlight_core::l10n::Language;
        let look = crate::qa::Look {
            language: Language::Polish,
            ..Default::default()
        };
        let mut app = crate::qa::app("settings-theme", &look);
        let written = |app: &egui_kittest::Harness<'static, crate::qa::ShotApp>| {
            crate::qa_words::texts(&app.output().shapes)
        };
        let row = "Jakość JPEG".to_string();
        assert!(!written(&app).contains(&row));
        // The keys that search the app lead to the field in this window.
        app.key_press_modifiers(Modifiers::COMMAND, Press::K);
        app.run_steps(2);
        app.event(egui::Event::Text("jakosc jpeg".into()));
        app.run_steps(2);
        assert!(written(&app).contains(&row), "{:?}", written(&app));
        app.key_press(Press::Enter);
        app.run_steps(3);
        let window = app.state().app.state.windows.settings.as_ref().unwrap();
        assert_eq!(window.section, "task.image");
        // Twice now: in the tree, and with its colon on the page, where it is framed.
        assert!(written(&app).contains(&format!("{row}:")));
        let framed = |shape: &egui::epaint::ClippedShape| {
            matches!(&shape.shape, egui::Shape::Rect(r) if r.stroke_kind == egui::StrokeKind::Outside
                && r.stroke.width == 2.0)
        };
        assert!(app.output().shapes.iter().any(framed));
    }

    /// Escape in the search closed the window, what was typed with it; when nothing was found
    /// it did nothing.
    #[test]
    fn escape_empties_the_search_before_it_closes_the_window() {
        use egui::{Key as Press, Modifiers};
        let mut shown = window("application.theme");
        type Shown = egui_kittest::Harness<'static, (AppState, usize)>;
        let search = |shown: &Shown| {
            let window = shown.state().0.windows.settings.as_ref().unwrap();
            window.search.clone()
        };
        let write = |shown: &mut Shown, words: &str| {
            shown.event(egui::Event::Text(words.into()));
            shown.run_steps(2);
            assert_eq!(search(shown), words);
        };
        let escape = |shown: &mut Shown| {
            shown.key_press(Press::Escape);
            shown.run_steps(2);
            (search(shown), shown.state().1)
        };
        for words in ["quality", "nothing is called so"] {
            shown.key_press_modifiers(Modifiers::COMMAND, Press::F);
            shown.run_steps(2);
            write(&mut shown, words);
            assert_eq!(escape(&mut shown), (String::new(), 0));
        }
        // The keyboard is still there.
        write(&mut shown, "proxy");
        assert_eq!(escape(&mut shown).1, 0);
        assert_eq!(escape(&mut shown).1, 1, "and now the window");
    }

    /// The accent colour picked on the Theme page is stored as upstream's `AccentColor`
    /// setter writes it (`#AARRGGBB`) and read back as that colour; a transparent pick
    /// reads as the brand default, as upstream's getter does.
    #[test]
    fn a_picked_accent_colour_is_stored_like_upstream_stores_it() {
        let mut options = modlight_core::theme::ThemeOptions::default();
        set_accent_color(
            &mut options,
            modlight_editor::color::Color::argb(255, 0x10, 0x89, 0x3E),
        );
        assert_eq!(options.accent_color_hex, "#FF10893E");
        assert_eq!(
            options.accent_color(),
            modlight_core::theme::Rgba([0x10, 0x89, 0x3E, 255])
        );
        assert!(!options.is_accent_default());
        set_accent_color(&mut options, modlight_editor::color::Color::TRANSPARENT);
        assert_eq!(options.accent_color_hex, "#00000000");
        assert_eq!(
            options.accent_color(),
            modlight_core::theme::Rgba::parse(modlight_core::theme::DEFAULT_ACCENT_COLOR_HEX)
                .unwrap()
        );
    }

    /// The window at a page, and how often it asked to be closed.
    fn window(section: &'static str) -> egui_kittest::Harness<'static, (AppState, usize)> {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.show_settings(Some(section));
        // The first pass runs before the app's fonts are in.
        let ready = std::rc::Rc::new(std::cell::Cell::new(false));
        let fonts_in = ready.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 800.0))
            .build_ui_state(
                move |ui, (state, closed): &mut (AppState, usize)| {
                    if ready.get() {
                        let asks = super::ui(ui, state);
                        let close = |ask: &&SettingsAsk| matches!(ask, SettingsAsk::Close);
                        *closed += asks.iter().filter(close).count();
                    }
                },
                (state, 0),
            );
        harness.ctx.set_fonts(crate::theme::fonts());
        harness.step();
        fonts_in.set(true);
        harness.run_steps(3);
        harness
    }

    /// Escape with a list open closed the settings with it, and so did Escape on the question
    /// about resetting the hotkeys. While a hotkey is typed it clears the key.
    #[test]
    fn escape_closes_what_is_open_on_a_page_before_the_window() {
        let escape = |window: &mut egui_kittest::Harness<'static, (AppState, usize)>| {
            window.key_press(egui::Key::Escape);
            window.run_steps(2);
            window.state().1
        };

        let mut theme = window("application.theme");
        let skins = egui::Id::new(("settings-combo", "skin"));
        egui::Popup::open_id(&theme.ctx, skins);
        theme.run_steps(2);
        assert!(egui::Popup::is_id_open(&theme.ctx, skins));
        assert_eq!(escape(&mut theme), 0, "the list");
        assert!(!egui::Popup::is_id_open(&theme.ctx, skins));
        assert_eq!(escape(&mut theme), 1);

        // The editor of an action, with the menu of its arguments open: what was typed into
        // it was gone.
        use crate::task_editors::{ActionEditor, TaskEditor};
        let pages =
            |window: &AppState| window.windows.settings.as_ref().unwrap().task_pages.clone();
        let mut actions = window("task.actions");
        let editor = Some(TaskEditor::Action(ActionEditor::new(None, None)));
        let settings = actions.state_mut().0.windows.settings.as_mut();
        settings.unwrap().task_pages.editor = editor;
        actions.run_steps(3);
        let arguments = actions.ctx.read_response(egui::Id::new("action-args"));
        let at = arguments.unwrap().rect.center();
        for pressed in [true, false] {
            actions.event(egui::Event::PointerMoved(at));
            actions.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            actions.run_steps(2);
        }
        assert!(egui::Popup::is_any_open(&actions.ctx), "$input and $output");
        assert_eq!(escape(&mut actions), 0);
        assert!(!egui::Popup::is_any_open(&actions.ctx));
        assert!(pages(&actions.state().0).editor.is_some());
        assert_eq!(escape(&mut actions), 0);
        assert!(pages(&actions.state().0).editor.is_none());

        let mut keys = window(crate::hotkey_page::HOTKEYS_SECTION);
        let page = |keys: &mut egui_kittest::Harness<'static, (AppState, usize)>,
                    change: fn(&mut crate::hotkey_page::HotkeyPageState)| {
            change(
                &mut keys
                    .state_mut()
                    .0
                    .windows
                    .settings
                    .as_mut()
                    .unwrap()
                    .hotkeys,
            );
            keys.run_steps(2);
        };
        page(&mut keys, |page| page.confirm_reset = true);
        assert_eq!(escape(&mut keys), 0, "the question about the reset");
        page(&mut keys, |page| page.confirm_reset = false);
        page(&mut keys, |page| page.capturing = Some(0));
        assert_eq!(escape(&mut keys), 0, "a hotkey being typed");
        page(&mut keys, |page| page.capturing = None);
        assert_eq!(escape(&mut keys), 1);
    }
}
