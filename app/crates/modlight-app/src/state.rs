//! The whole app's state: settings, the account, the skin, what the main window shows,
//! and which secondary windows are open. Drawing lives elsewhere; this is the model.

use std::path::PathBuf;
use std::time::Instant;

use chrono::{DateTime, Utc};
use modlight_api::{AccountInfo, Api, Credential};
use modlight_core::account::{AccountStore, AdminFlag};
use modlight_core::config::AppConfig;
use modlight_core::culture::{Culture, set_culture};
use modlight_core::l10n::{self, Language, s, t};
use modlight_core::sync::{SyncSchedule, SyncState};
use modlight_core::theme::{ResolvedTheme, Rgba, ThemeOptions, resolve};

use crate::dialogs::Windows;
use crate::media::Media;
use crate::myspace::details::Details;
use crate::myspace::model::MySpace;
use crate::runtime::Runtime;
use crate::strip::AccountStrip;
use crate::theme::Colors;

/// The tabs of the main window (`MainWindowTab`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    MySpace,
    Upload,
    Download,
    Create,
    Tools,
    Admin,
}

/// Where the app runs and what the system said at start.
#[derive(Clone, Debug)]
pub struct Env {
    pub profile: PathBuf,
    /// QA mode: no Keychain, no tray, no system prompts; a fixed clock when set.
    pub qa: bool,
    pub frozen_now: Option<DateTime<Utc>>,
    pub machine: String,
    pub system_language: String,
    pub system_locale: String,
    pub reduce_motion: bool,
    /// The system appearance, when known (egui reports it each frame in the real app).
    pub system_dark: Option<bool>,
}

impl Env {
    pub fn now(&self) -> DateTime<Utc> {
        self.frozen_now.unwrap_or_else(Utc::now)
    }
}

/// One notice in the window's corner (`UploadToastViewModel`).
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub icon: char,
    pub title: String,
    pub name: String,
    pub detail: String,
    pub link: String,
    pub failed: bool,
    /// Not upstream: what takes back what this notice says. A button does it, and ⌘Z.
    pub undo: Option<crate::commands::Command>,
    /// Not upstream: the file it is about. A button shows it in Finder.
    pub shows: Option<std::path::PathBuf>,
    pub expires: f64,
    pub copied_until: f64,
}

/// Where completed work tells the person what happened.
pub const MAX_TOASTS: usize = 4;
pub const DONE_TOAST_SECONDS: f64 = 6.0;
/// A notice with something to undo stays longer: it has to be read and reached.
pub const UNDO_TOAST_SECONDS: f64 = 12.0;
pub const FAILED_TOAST_SECONDS: f64 = 14.0;

pub struct AppState {
    pub env: Env,
    pub rt: Runtime,
    pub api: Api,
    pub config: AppConfig,
    pub account: AccountStore,
    pub admin: AdminFlag,
    pub options: ThemeOptions,
    /// The system's accent colour, read while the theme follows it.
    pub system_accent: Option<Rgba>,
    pub theme: ResolvedTheme,
    pub colors: Colors,
    pub language: Language,
    pub tab: Tab,
    pub strip: AccountStrip,
    pub space: MySpace,
    pub details: Details,
    pub media: Media,
    pub windows: Windows,
    pub toasts: Vec<Toast>,
    pub toast_counter: u64,
    /// Not upstream: the downloads from My space that are under way.
    pub fetches: crate::myspace::fetches::Fetches,
    /// Whether the main window has the keyboard, as far as its last frame knows.
    pub looked_at: bool,
    pub sync: SyncState,
    pub schedule: SyncSchedule,
    pub sync_running: bool,
    /// Not upstream: what the account page says about the last rounds.
    pub sync_note: crate::sync::SyncNote,
    /// The library side panel (`ModlightLibraryPanel`), and the two sections' folds.
    pub library_panel: bool,
    pub folders_section: bool,
    pub files_section: bool,
    pub config_dirty: bool,
    /// The clock of the UI (seconds, egui's time), kept for timers set outside a frame.
    pub time: f64,
    /// Things the window needs the platform to do this frame (copy, open, close...).
    pub effects: Vec<Effect>,
    pub started: Instant,
    /// Exit was asked for (tray, menu).
    pub quit_requested: bool,
    /// The quit that waits for an editor's answer or a recording.
    pub quitting: Option<crate::quit::Quitting>,
    /// When a quit was put off because of a conversion or a download ([`crate::quit`]).
    pub quit_put_off: Option<Instant>,
    /// The settings could not be written the last time, and the person was told.
    pub save_failed: bool,
    /// Commands raised while drawing, run after the frame.
    pub pending: Vec<crate::commands::Command>,
    /// Windows asked for while they are open: they come to the front with the next frame.
    pub forward: Vec<&'static str>,
    /// When the library panel last started to slide (UI seconds).
    pub panel_moved_at: f64,
    /// A drag of cards towards a folder.
    pub drag: crate::myspace::drag::Drag,
    pub emptying_trash: bool,
    pub scanning_duplicates: bool,
    /// The card range last reported as on screen.
    pub visible_range: Option<(usize, usize)>,
    /// A new listing: the grid scrolls back to the top.
    pub scroll_to_top: bool,
    /// The grid as it was last laid out, for the keys.
    pub grid_shape: crate::myspace::keys::Shape,
    /// What the keys just marked: the grid scrolls as far as it takes to see it.
    pub bring_into_view: Option<crate::myspace::keys::Place>,
    /// Files dragged in from Finder are over the window.
    pub drop_hover: bool,
    /// Where: egui hears nothing of the pointer during such a drag.
    pub drop_at: Option<egui::Pos2>,
    /// What hovers is for the custom uploaders page, not for an upload.
    pub drop_import: bool,
    /// The details drawer was the last thing clicked: arrows and Escape go to it.
    pub drawer_has_keys: bool,
    /// How the app was started (set by the window).
    pub mode: crate::app::Mode,
    /// Tasks, the offline queue and the upload windows.
    pub uploads: crate::uploads::Uploads,
    /// The Upload tab's rows.
    pub upload_tab: crate::upload_tab::UploadTab,
    /// The queue as last read, and when (UI seconds).
    pub queue_snapshot: Vec<modlight_core::upload::QueueItem>,
    pub queue_snapshot_at: f64,
    /// What "the clipboard" holds in QA and headless runs (the real one is never read).
    pub qa_clipboard: Option<modlight_core::tasks::upload_manager::ClipboardContent>,
    /// Captures, hotkeys, recording, auto capture.
    pub captures: crate::capture_flow::Captures,
    /// The Server tab's disk report.
    pub server_tab: crate::admin_tab::AdminTab,
    /// No settings file existed when the app started (the first-run window opens).
    pub first_launch: bool,
    /// The scrolling capture window.
    pub scrolling: Option<crate::scrolling::ScrollingWindow>,
    /// The Download tab (phase 3, media).
    pub downloads: crate::download_tab::DownloadTab,
    /// The components list and its window (phase 3, media).
    pub components: crate::components_window::Components,
    /// The app's own update check and its windows (phase 3, media).
    pub updates: crate::update_window::Updates,
    /// The tool windows (phase 5, tools).
    pub tools: crate::tools::Tools,
    /// The Graphite skin's side panel: its folds, and the Information page it shows.
    pub side: crate::side_panel::SidePanel,
    /// Not upstream: the account's encrypted files, their grant and the unlock banner.
    pub vault: crate::vault::Vault,
    /// Not upstream: the search through the app, while it is open.
    pub finder: Option<crate::finder::Finder>,
}

/// A request to the platform layer, handled after the frame is drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    OpenUrl(String),
    CopyText(String),
    /// The picture, and how many of its pixels make a point when that is known.
    CopyImage(std::sync::Arc<image::RgbaImage>, Option<f64>),
    CopyFiles(Vec<PathBuf>),
    ClearClipboard,
    /// Show a file in Finder.
    Reveal(PathBuf),
    /// Open a file or folder with its app.
    OpenFile(PathBuf),
    PlaySound(
        modlight_core::tasks::host::NotificationSound,
        Option<String>,
    ),
    /// `MainWindowIntegration.ShowTrayMenu`.
    TrayMenu,
    Quit,
}

impl AppState {
    pub fn new(env: Env, config: AppConfig, account: AccountStore) -> AppState {
        let options = config.theme_options();
        let theme = resolve(&options, env.system_dark, None);
        let colors = Colors::new(&theme);
        let language = config.language().resolve(&env.system_language);
        l10n::set_language(language);
        set_culture(Culture::for_locale(&env.system_locale));
        let space = MySpace {
            page_size: modlight_core::library::pager::clamp_page_size(config.page_size()),
            ..MySpace::default()
        };
        let rt = Runtime::new();
        let env_profile = env.profile.clone();
        let env_qa = env.qa;
        modlight_core::proxy::choose(config.proxy_choice());
        let api = Api::new(env!("CARGO_PKG_VERSION")).expect("the HTTP client starts");
        let uploads = crate::uploads::Uploads::new(
            api.clone(),
            rt.handle(),
            &env.profile,
            modlight_core::tasks::settings::AppUploadSettings::from_config(&config),
            rt.waker(),
        );
        AppState {
            library_panel: config.library_panel(),
            folders_section: config.folders_section(),
            files_section: config.files_section(),
            env,
            rt,
            api,
            config,
            account,
            admin: AdminFlag::default(),
            options,
            system_accent: None,
            theme,
            colors,
            language,
            tab: Tab::MySpace,
            strip: AccountStrip::default(),
            space,
            details: Details::default(),
            media: Media::default(),
            windows: Windows::default(),
            toasts: Vec::new(),
            toast_counter: 0,
            fetches: Default::default(),
            looked_at: true,
            sync: SyncState::default(),
            schedule: SyncSchedule::default(),
            sync_running: false,
            sync_note: Default::default(),
            config_dirty: false,
            time: 0.0,
            effects: Vec::new(),
            started: Instant::now(),
            quit_requested: false,
            quitting: None,
            quit_put_off: None,
            save_failed: false,
            pending: Vec::new(),
            forward: Vec::new(),
            panel_moved_at: f64::NEG_INFINITY,
            drag: Default::default(),
            emptying_trash: false,
            scanning_duplicates: false,
            visible_range: None,
            scroll_to_top: false,
            grid_shape: Default::default(),
            bring_into_view: None,
            drop_hover: false,
            drop_at: None,
            drop_import: false,
            drawer_has_keys: false,
            mode: crate::app::Mode::Normal,
            uploads,
            upload_tab: crate::upload_tab::UploadTab::default(),
            queue_snapshot: Vec::new(),
            queue_snapshot_at: f64::NEG_INFINITY,
            qa_clipboard: None,
            captures: crate::capture_flow::Captures::new(&env_profile, env_qa),
            server_tab: Default::default(),
            first_launch: false,
            scrolling: None,
            downloads: Default::default(),
            components: Default::default(),
            updates: Default::default(),
            tools: Default::default(),
            side: Default::default(),
            vault: Default::default(),
            finder: None,
        }
    }

    pub fn credential(&self) -> Option<Credential> {
        self.account.credential()
    }

    pub fn is_admin(&self) -> bool {
        self.account
            .credential()
            .map(|_| self.account.account_key())
            .is_some_and(|key| self.admin.is_admin(Some(&key)))
    }

    /// Re-resolve the skin after the options, the system appearance or the language moved.
    pub fn refresh_theme(&mut self, ctx: Option<&egui::Context>) {
        let before = self.theme.skin.id;
        self.theme = resolve(&self.options, self.env.system_dark, self.system_accent);
        self.colors = Colors::new(&self.theme);
        // A skin without the side panel has nowhere to show its pages in the window.
        if !crate::shell::uses_side_panel(self) {
            self.undock_side_pages();
        }
        if let Some(ctx) = ctx {
            crate::theme::apply_style(ctx, &self.colors);
            // A skin with another layout (Graphite's side panel) needs another
            // smallest window; a window below it grows to it.
            let (_, min_before) = crate::app::main_sizes(before);
            let (_, min_after) = crate::app::main_sizes(self.theme.skin.id);
            if min_before != min_after
                && matches!(self.mode, crate::app::Mode::Normal | crate::app::Mode::Qa)
            {
                ctx.send_viewport_cmd_to(
                    egui::ViewportId::ROOT,
                    egui::ViewportCommand::MinInnerSize(min_after),
                );
            }
        }
    }

    pub fn set_language_setting(&mut self, setting: l10n::LanguageSetting) {
        self.config.set_language(setting);
        let language = setting.resolve(&self.env.system_language);
        let changed = language != self.language;
        self.language = language;
        l10n::set_language(self.language);
        // Windows: the Explorer menu entry is registered in the interface language; a
        // new language registers it again.
        #[cfg(windows)]
        if changed
            && self.mode == crate::app::Mode::Normal
            && !self.env.qa
            && crate::platform::integration::context_menu_enabled()
            && let Err(error) = crate::platform::integration::set_context_menu(true)
        {
            log::warn!("Explorer integration: {error}");
        }
        #[cfg(not(windows))]
        if changed && matches!(self.mode, crate::app::Mode::Normal | crate::app::Mode::Qa) {
            crate::platform::menu::name_app_menu();
        }
        self.space.pager.refresh_texts();
        self.space.update_count();
        if changed {
            // The words of both were put together when the server answered.
            self.storage_changed();
            self.apply_admin_role();
        }
        self.save_config();
    }

    /// Persist the settings, and tell sync a change may need sending.
    pub fn save_config(&mut self) {
        self.config.set_theme_options(&self.options);
        self.config.set_library_panel(self.library_panel);
        self.config.set_folders_section(self.folders_section);
        self.config.set_files_section(self.files_section);
        // Not the library's page size and folder: those are written when the person
        // changes them (`remember_folder`, `space_set_page_size`), as upstream's
        // RememberFolder and RememberPageSize do. Copying them here wrote the defaults of
        // a library that never loaded (signed out) over what was remembered.
        self.write_config();
        // `HelpersOptions.CurrentProxy = Program.Settings.ProxySettings`.
        modlight_core::proxy::choose(self.config.proxy_choice());
        self.schedule.nudge(Instant::now());
    }

    /// Write the settings as they are; whether that worked. When it did not, they are gone
    /// with the next start, and the person hears of it (`Settings_SettingsSaveFailed`): once
    /// until they can be written again, for a full disk stays full.
    pub fn write_config(&mut self) -> bool {
        let saved = self.config.save();
        let told = std::mem::replace(&mut self.save_failed, saved.is_err());
        let Err(error) = saved else {
            return true;
        };
        log::warn!("Modlight: settings could not be saved: {error}");
        if !told {
            let kept_out = matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
            );
            let text = if cfg!(windows) && kept_out {
                t(s::YourAntiVirusSoftwareOrTheControlledFolderAccessFeatureInWindowsCouldBeBlockingShareX)
                    .to_string()
            } else {
                modlight_core::messages::io(&error)
            };
            let title = format!("Modlight - {}", t(s::FailedToSaveSettings));
            self.show_notification_tip(&text, &title, Some(5000.0));
        }
        false
    }

    pub fn open_url(&mut self, url: &str) {
        if !url.is_empty() {
            self.effects.push(Effect::OpenUrl(url.to_string()));
        }
    }

    pub fn copy_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.effects.push(Effect::CopyText(text.to_string()));
        }
    }

    /// A notice in the corner (`MainWindow.Notice`).
    pub fn notice(&mut self, icon: char, title: &str, detail: &str, failed: bool) {
        self.toast_counter += 1;
        let life = if failed {
            FAILED_TOAST_SECONDS
        } else {
            DONE_TOAST_SECONDS
        };
        self.toasts.insert(
            0,
            Toast {
                id: self.toast_counter,
                icon,
                title: title.to_string(),
                name: String::new(),
                detail: detail.to_string(),
                link: String::new(),
                failed,
                undo: None,
                shows: None,
                expires: self.time + life,
                copied_until: 0.0,
            },
        );
        self.toasts.truncate(MAX_TOASTS);
    }

    /// A finished upload in the corner, with its link to copy or open.
    pub fn toast_upload(&mut self, title: &str, name: &str, detail_or_link: &str, failed: bool) {
        self.toast_counter += 1;
        let life = if failed {
            FAILED_TOAST_SECONDS
        } else {
            DONE_TOAST_SECONDS
        };
        let (icon, link) = if failed {
            (modlight_core::icons::TRIANGLE_ALERT, String::new())
        } else {
            (
                modlight_core::icons::CIRCLE_CHECK,
                detail_or_link.to_string(),
            )
        };
        self.toasts.insert(
            0,
            Toast {
                id: self.toast_counter,
                icon,
                title: title.to_string(),
                name: name.to_string(),
                detail: detail_or_link.to_string(),
                link,
                failed,
                undo: None,
                shows: None,
                expires: self.time + life,
                copied_until: 0.0,
            },
        );
        self.toasts.truncate(MAX_TOASTS);
    }

    /// The window called `id` ([`crate::app::dialog`]) was asked for while it is open
    /// (`_window.Activate()`): it may be minimised or behind another one.
    pub fn bring_forward(&mut self, id: &'static str) {
        self.forward.push(id);
    }

    /// Ask for a command to run after this frame.
    pub fn push(&mut self, command: crate::commands::Command) {
        self.pending.push(command);
    }

    /// `/api/me` answered for `credential`: keep the identity, the role, the quota.
    ///
    /// Only while `credential` is still the one signed in. An answer that set out before
    /// a sign-out or another sign-in is about the account that went away, and keeping it
    /// would give the new token the old account's tag (which decides whose queued
    /// uploads it sends and whose settings marker counts), name and role.
    pub fn note_account(&mut self, credential: &Credential, info: &AccountInfo) {
        if self.credential().as_ref() != Some(credential) {
            return;
        }
        let role_changed = self.admin.record(&credential.host, info);
        self.account.adopt(info);
        if role_changed {
            self.apply_admin_role();
        }
    }

    /// `credential` was refused: the role it carried goes with it (`ModlightAdmin.Forget`
    /// in `GetAccountAsync`). A refusal of a credential no longer signed in says nothing
    /// about the one that is.
    pub fn note_token_refused(&mut self, credential: &Credential) {
        if self.credential().as_ref() != Some(credential) {
            return;
        }
        if self.admin.forget() {
            self.apply_admin_role();
        }
    }
}
