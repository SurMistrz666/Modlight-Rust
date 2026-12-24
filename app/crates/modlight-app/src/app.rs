//! The eframe application: one frame of the main window, the secondary windows as
//! immediate viewports, background completions, and the platform effects.

use egui::{Rect, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};
use modlight_core::l10n::{port, s, t};

use crate::dialogs::{confirm, duplicates, folder_delete, link_settings, prompt};
use crate::notification::NotificationOutcome;
use crate::state::{AppState, Effect};

/// The main window's size (`MainWindow.axaml`).
pub const MAIN_SIZE: Vec2 = Vec2::new(1040.0, 720.0);
pub const MAIN_MIN_SIZE: Vec2 = Vec2::new(880.0, 540.0);

/// The main window's size under the Graphite skin, whose navigation panel takes
/// [`crate::shell::SIDE_PANEL_WIDTH`] down the left: the content keeps about the room
/// it has under the tab strip.
pub const GRAPHITE_MAIN_SIZE: Vec2 = Vec2::new(1280.0, 760.0);
pub const GRAPHITE_MAIN_MIN_SIZE: Vec2 = Vec2::new(1120.0, 560.0);

/// The main window's size and smallest size for a skin.
pub fn main_sizes(skin: &str) -> (Vec2, Vec2) {
    if skin == crate::theme::GRAPHITE {
        (GRAPHITE_MAIN_SIZE, GRAPHITE_MAIN_MIN_SIZE)
    } else {
        (MAIN_SIZE, MAIN_MIN_SIZE)
    }
}

/// How the app was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The real app: tray, Keychain, windows.
    Normal,
    /// `--qa-profile` with a window a person drives: no tray, no Keychain.
    Qa,
    /// Automated end-to-end runs: talks to a server like `Qa`, but opens no window,
    /// touches no clipboard and opens no browser; tests drive the dialogs' state.
    Headless,
    /// A headless render: nothing is started, nothing talks to a server.
    Shot,
}

pub struct ModlightApp {
    pub state: AppState,
    pub mode: Mode,
    /// The title band's logo, and whether it is the Graphite one.
    logo: Option<(bool, egui::TextureHandle)>,
    tray: Option<crate::tray::Tray>,
    /// The icon of a recording that runs.
    recording_tray: Option<crate::recording_tray::RecordingTray>,
    clipboard: Option<arboard::Clipboard>,
    allow_close: bool,
    focused: bool,
    system_dark: Option<bool>,
    /// The last thing copied, for headless checks.
    pub copied: Vec<String>,
    tray_checked_at: f64,
    /// The window title last given to the system.
    window_title: String,
    /// "Minimize to tray on start" (and `-silent` on Windows): hide the window after its
    /// first frame (eframe shows the window once it has drawn it).
    pub start_hidden: bool,
    /// Windows: the taskbar button's progress (`TaskbarManager`).
    #[cfg(windows)]
    taskbar: Option<crate::win32::TaskbarProgress>,
    /// When to look next whether the settings have changes no save has written (UI
    /// seconds).
    settings_look_at: f64,
    /// The GPU every window draws with, waited on before the region overlay is revealed.
    pub(crate) gpu: Option<eframe::wgpu::Device>,
    /// When the last frame ended ([`ModlightApp::rest_unseen`]).
    last_frame: std::time::Instant,
}

/// The least time between two frames while no window of the app can be seen.
const UNSEEN_FRAME: std::time::Duration = std::time::Duration::from_millis(50);

/// The window that is never shown ([`keep_running_unseen`]).
fn unseen_window() -> ViewportId {
    ViewportId::from_hash_of("modlight-unseen")
}

/// Go on drawing frames while the main window cannot be seen. eframe skips them then: a
/// minimised window's, and on a Mac a hidden or wholly covered one's. But this app is out
/// of sight most of the time, and all it does is done in those frames: a hotkey's capture,
/// the steps after it, uploads and their notices, the tray's entries. Even a capture
/// started in the window hides that window first, and on a Mac it was never taken then.
///
/// eframe does draw them when a child window may be seen, and it goes by what the system
/// said about that window: nothing at all when it was never shown. So one such window is
/// always there. It has no title, by which the platform's `show_app_windows` knows to
/// leave it alone.
fn keep_running_unseen(ctx: &egui::Context) {
    let builder = ViewportBuilder::default()
        .with_title("")
        .with_visible(false)
        .with_active(false)
        .with_decorations(false)
        .with_taskbar(false)
        .with_inner_size(vec2(1.0, 1.0));
    ctx.show_viewport_deferred(unseen_window(), builder, |_, _| {});
}

/// Whether the system says of every window that nobody can see it.
fn all_unseen<'a>(
    mut windows: impl Iterator<Item = (&'a ViewportId, &'a egui::ViewportInfo)>,
) -> bool {
    windows.all(|(id, info)| *id == unseen_window() || info.visible() == Some(false))
}

/// Hands the GPU the texture changes of the frames nobody can see. eframe does so only as
/// it paints a frame, which it does not with these: the pictures of every closed region
/// overlay, as large as the screens, stayed on the GPU for as long as the app sat in the
/// tray.
struct UnseenTextures {
    gpu: eframe::egui_wgpu::RenderState,
    /// The passes under way (a child window's is inside its parent's), and whether nobody
    /// can see their window.
    passes: Vec<bool>,
}

impl egui::Plugin for UnseenTextures {
    fn debug_name(&self) -> &'static str {
        "unseen-textures"
    }

    fn input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        let window = input.viewports.get_key_value(&input.viewport_id);
        self.passes
            .push(window.is_some() && all_unseen(window.into_iter()));
    }

    fn output_hook(&mut self, _: &egui::Context, output: &mut egui::FullOutput) {
        let changes = &mut output.textures_delta;
        if self.passes.pop() != Some(true) || changes.is_empty() {
            return;
        }
        let mut renderer = self.gpu.renderer.write();
        for (id, images) in changes.set.drain() {
            for image in images {
                renderer.update_texture(&self.gpu.device, &self.gpu.queue, id, &image);
            }
        }
        for id in changes.free.drain() {
            renderer.free_texture(&id);
        }
        // What was written waits for the next submission, and here none may come.
        self.gpu.queue.submit([]);
    }
}

/// How often the settings are looked at for unsaved changes, and how long the main
/// window's bounds must stay put before they are written to disk.
const SETTINGS_LOOK: f64 = 1.0;

/// Whether the main window stays away at the start (`MainForm`): `-silent` or "Minimize to
/// tray on start", when there is a tray icon to bring it back from.
pub fn starts_hidden(config: &modlight_core::config::AppConfig, silent: bool) -> bool {
    (silent || config.silent_run()) && config.show_tray()
}

/// What a frame says about the main window (`WindowState`, `Position`, `ClientSize`).
pub fn window_snapshot(info: &egui::ViewportInfo) -> modlight_core::config::WindowSnapshot {
    modlight_core::config::WindowSnapshot {
        minimized: info.minimized == Some(true),
        maximized: info.maximized == Some(true),
        fullscreen: info.fullscreen == Some(true),
        position: info.outer_rect.map(|r| (r.min.x, r.min.y)),
        size: info.inner_rect.map(|r| (r.width(), r.height())),
    }
}

/// The app icon (`assets/icons/Modlight.ico`), decoded at its largest.
pub fn app_icon() -> Option<image::RgbaImage> {
    let bytes = include_bytes!("../../../assets/icons/Modlight.ico");
    image::load_from_memory_with_format(bytes, image::ImageFormat::Ico)
        .ok()
        .map(|i| i.to_rgba8())
}

/// The logo drawn inside the windows (title band, About): the app icon under the
/// Graphite skin; upstream's `Modlight_Icon.ico` under the others, which keep the look
/// they always had.
pub fn window_logo(graphite: bool) -> Option<image::RgbaImage> {
    if graphite {
        return app_icon();
    }
    let bytes = include_bytes!("../../../assets/upstream/icons/Modlight_Icon.ico");
    image::load_from_memory_with_format(bytes, image::ImageFormat::Ico)
        .ok()
        .map(|i| i.to_rgba8())
}

/// [`window_logo`] at 34 px, as a texture.
fn title_logo(ctx: &egui::Context, graphite: bool) -> Option<egui::TextureHandle> {
    window_logo(graphite).map(|icon| {
        let small = image::imageops::resize(&icon, 34, 34, image::imageops::FilterType::Lanczos3);
        let image = egui::ColorImage::from_rgba_unmultiplied([34, 34], small.as_raw());
        ctx.load_texture("title-logo", image, egui::TextureOptions::LINEAR)
    })
}

/// What the app's context needs before its first frame, beyond the skin: egui's own
/// keyboard shortcuts off, which upstream has no counterpart of. Its keyboard zoom
/// scales every window at once on Cmd+Plus, Cmd+Minus and Cmd+0, which are the app's
/// keys (a pinned picture's opacity, the editor's shortcuts). Its quit shortcut closes
/// whatever window has the key on Cmd+Q (Ctrl+Q on Windows, where no menu takes it
/// first): typed into the text upload window, it closed the window and dropped the text.
/// A Mac's Quit stays the menu bar's.
pub fn prepare_context(ctx: &egui::Context) {
    ctx.options_mut(|options| {
        options.zoom_with_keyboard = false;
        options.quit_shortcuts.clear();
    });
}

impl ModlightApp {
    pub fn new(cc: &eframe::CreationContext<'_>, mut state: AppState, mode: Mode) -> ModlightApp {
        let ctx = &cc.egui_ctx;
        state.mode = mode;
        prepare_context(ctx);
        if let Some(gpu) = &cc.wgpu_render_state {
            ctx.add_plugin(UnseenTextures {
                gpu: gpu.clone(),
                passes: Vec::new(),
            });
        }
        ctx.set_fonts(crate::theme::fonts());
        state.rt.attach(ctx);
        crate::theme::apply_style(ctx, &state.colors);
        crate::system_fonts::install(ctx);
        #[cfg(not(windows))]
        crate::window_keys::install(ctx);
        #[cfg(not(windows))]
        if matches!(mode, Mode::Normal | Mode::Qa) {
            crate::platform::menu::name_app_menu();
        }
        // The image effects library: the editor's effects, and `%ShareXImageEffects%`
        // (`HelpersOptions.ShareXSpecialFolders`) for the presets' pictures.
        modlight_effects::register();
        modlight_core::names::file_helpers::set_custom_special_folders(vec![(
            "ShareXImageEffects".to_string(),
            state.image_effects_folder().to_string_lossy().into_owned(),
        )]);
        let graphite = state.colors.graphite;
        let logo = title_logo(ctx, graphite).map(|texture| (graphite, texture));
        let mut app = ModlightApp {
            state,
            mode,
            logo,
            tray: None,
            recording_tray: None,
            clipboard: None,
            allow_close: false,
            focused: true,
            system_dark: None,
            copied: Vec::new(),
            tray_checked_at: f64::NEG_INFINITY,
            window_title: modlight_core::title(),
            start_hidden: false,
            #[cfg(windows)]
            taskbar: None,
            settings_look_at: 0.0,
            gpu: cc.wgpu_render_state.as_ref().map(|gpu| gpu.device.clone()),
            last_frame: std::time::Instant::now(),
        };
        if mode == Mode::Normal {
            let wake = ctx.clone();
            crate::platform::hotkeys::wake_with(move || crate::main_loop::prompt(&wake));
        }
        if mode != Mode::Shot {
            app.start(ctx);
        }
        if matches!(mode, Mode::Normal | Mode::Qa) {
            crate::platform::keys::install();
            modlight_core::tasks::manager::set_fullscreen_probe(
                crate::platform::system::active_window_fullscreen,
            );
        }
        if mode == Mode::Normal {
            crate::platform::integration::install_services_provider();
            let wake = ctx.clone();
            #[cfg(not(windows))]
            {
                let opened = ctx.clone();
                crate::platform::open::set_waker(move || crate::main_loop::prompt(&opened));
                crate::platform::quit::install(move || crate::main_loop::prompt(&wake));
            }
            #[cfg(windows)]
            if let Some(window) = crate::win32::window_handle(cc) {
                use modlight_core::recording::session::finish_active;
                let hooks = crate::platform::quit::Hooks {
                    reason: Box::new(|| t(modlight_core::l10n::port::QuitWaitsForWork).to_string()),
                    wake: Box::new(move || crate::main_loop::prompt(&wake)),
                    // Windows ends a program that takes five seconds.
                    last: Box::new(|| finish_active(std::time::Duration::from_secs(4))),
                };
                crate::platform::quit::install(window, hooks);
            }
            // Windows: files and requests from later starts wake the window.
            #[cfg(windows)]
            {
                let wake = ctx.clone();
                crate::platform::integration::set_waker(move || crate::main_loop::prompt(&wake));
            }
            crate::editor_window::install_system_services();
        }
        if mode == Mode::Normal && app.state.config.show_tray() {
            app.tray = crate::tray::Tray::new(ctx, &app.state);
        }
        #[cfg(windows)]
        if mode == Mode::Normal {
            app.taskbar = crate::win32::window_handle(cc).map(crate::win32::TaskbarProgress::new);
        }
        app
    }

    /// What the window does once when it opens: the account, the library, the skin.
    fn start(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        state.schedule.start(std::time::Instant::now());
        state.refresh_account_strip();
        state.request_avatar(ctx);
        state.space_refresh_account();
        state.sync_skin();
        state.start_uploads();
        state.start_hotkeys();
        crate::media_windows::on_start(state);
        state.bring_in_recordings();
        // There is no installer to open the first-time configuration: the first launch
        // of the app bundle (on Windows, of an installed copy) does.
        if state.first_launch
            && state.mode == Mode::Normal
            && crate::platform::integration::in_app_bundle()
        {
            state.show_first_run();
        }
    }

    /// Everything that is not drawing, before the frame.
    fn before(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        state.time = ctx.input(|i| i.time);
        for completion in state.rt.drain() {
            completion(state, ctx);
        }
        if self.mode != Mode::Shot {
            state.pump_uploads(ctx);
            state.pump_hotkeys();
            state.tick_captures(ctx);
        }
        // The system appearance, when following it.
        let system = ctx
            .input(|i| i.raw.system_theme)
            .map(|theme| theme == egui::Theme::Dark);
        if system.is_some() && system != self.system_dark {
            self.system_dark = system;
            state.env.system_dark = system;
            state.refresh_theme(Some(ctx));
        }
        // The system's accent colour, when following it. Nothing tells that it changed.
        if self.mode == Mode::Normal && state.options.use_system_accent_color {
            let accent = crate::platform::system::accent_color();
            if accent != state.system_accent {
                state.system_accent = accent;
                state.refresh_theme(Some(ctx));
            }
        }
        // Coming back to the window refreshes the storage reading (at most every 20 s).
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.focused && self.mode != Mode::Shot {
            state.refresh_account_strip();
            // Not upstream: the files too, when they are not fresh any more.
            state.space_look_again(false);
        }
        self.focused = focused;
        state.looked_at = focused;
        if self.mode != Mode::Shot {
            state.files_from_finder(ctx);
        }
        let dialog = state.windows.modal_open() || state.uploads.modal_open();
        // My space on screen, not under a settings or Information page of the side panel.
        let my_space = state.shows_tab(crate::state::Tab::MySpace);
        if !dialog {
            state.window_keys(ctx, my_space && state.space.has_account);
        }
        let modal = dialog || state.finder.is_some();
        if my_space && !modal {
            state.my_space_keys(ctx);
        }
        // Cmd+V outside a text field uploads the clipboard (`ClipboardUploadMainWindow`);
        // upstream's window keys answer on My space only. The flag is read every frame
        // so a press on another tab does not fire later.
        let pasted = if crate::platform::keys::monitoring() {
            crate::platform::keys::take_command_v()
        } else {
            ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))))
        };
        let main_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        // The annotation tools of a region capture, or another window that has the key: an
        // image editor takes the paste if it is that one.
        if pasted && let Some(overlay) = state.captures.overlay.as_mut() {
            overlay.paste_pressed();
        } else if pasted && !main_focused {
            state.windows.editors.paste = true;
        }
        if pasted
            && main_focused
            && state.captures.overlay.is_none()
            && my_space
            && !modal
            && !ctx.egui_wants_keyboard_input()
            && self.mode != Mode::Shot
        {
            state.push(crate::commands::Command::PasteToMySpace);
        }
        state.details_tick(ctx);
        state.tick_motion(ctx);
        if self.mode != Mode::Shot {
            state.tick_settings_sync(ctx);
        }
        if let Some(tray) = &mut self.tray {
            // The menu is rebuilt from the settings at most twice a second.
            if self.state.time - self.tray_checked_at >= 0.5 {
                self.tray_checked_at = self.state.time;
                tray.update(&self.state);
            }
            // `UpdateTrayIcon` with the average progress, when the setting asks for it.
            let enabled = self.state.app_upload_settings().tray_icon_progress_enabled;
            let progress = match self.state.uploads.tasks.average_progress() {
                Some(progress) if enabled => progress as i32,
                _ => -1,
            };
            tray.show_progress(progress);
            for command in tray.commands(&self.state) {
                self.state.push(command);
            }
        }
        // With or without the app's own icon, as upstream's.
        if self.mode == Mode::Normal {
            crate::recording_tray::follow(&mut self.recording_tray, ctx, &mut self.state);
        }
        // "Show tray icon" takes the icon away and brings it back at once.
        if self.mode == Mode::Normal {
            let wanted = self.state.config.show_tray();
            match &mut self.tray {
                Some(tray) => tray.set_visible(wanted),
                None if wanted => self.tray = crate::tray::Tray::new(ctx, &self.state),
                None => {}
            }
        }
        // `TaskbarManager`: the same average on the taskbar button (on a Mac on the Dock
        // icon), when asked for.
        if self.mode == Mode::Normal {
            let enabled = self
                .state
                .config
                .get("TaskbarProgressEnabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            // Not upstream: of a download from My space when nothing is sent.
            let sent = self.state.uploads.tasks.average_progress();
            let progress = sent.or_else(|| self.state.fetches.percentage());
            let progress = progress.filter(|_| enabled).map(|p| p as i32);
            #[cfg(windows)]
            if let Some(taskbar) = &mut self.taskbar {
                taskbar.show(progress);
            }
            #[cfg(not(windows))]
            crate::platform::dock::show_progress(progress);
        }
    }

    /// Windows, before every frame: the tray's commands (Exit closes the app; an entry that
    /// opens a window shows the main one too), and a later start that asked for the window
    /// (`ForceActivate`).
    #[cfg(windows)]
    fn windows_logic(&mut self, ctx: &egui::Context) {
        if self.mode != Mode::Normal {
            return;
        }
        let mut show = crate::platform::integration::take_activation_request();
        if let Some(tray) = &mut self.tray {
            let commands = tray.commands(&self.state);
            let exit = tray.take_exit();
            if exit && self.state.quit_has_to_wait() {
                self.state.quit_requested = true;
                show = true;
            } else if exit {
                self.state.save_config();
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            // The menu's handler showed the windows through Win32 (`show_app_windows`):
            // winit hears it here too, or it would ignore the next hide (a capture's).
            show |= tray.take_showed();
            for command in commands {
                self.state.push(command);
            }
        }
        if show {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    /// The main window's close button: hide to the tray, or quit (`OnClosing`).
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.allow_close {
            return;
        }
        self.state.commit_custom_draft();
        // Kept in place of the plain close below when something is unfinished.
        let waits = self.state.quit_has_to_wait();
        if self.tray.is_some() && self.state.config.show_tray() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            if self.state.config.first_time_minimize_to_tray() {
                self.state.config.set_first_time_minimize_to_tray(false);
                self.state.save_config();
                self.state.show_notification_tip(
                    t(s::ShareXIsMinimizedToTheSystemTray),
                    "Modlight",
                    Some(8000.0),
                );
            }
            return;
        }
        if waits {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.state.quit_requested = true;
            return;
        }
        self.state.save_config();
        self.allow_close = true;
    }

    /// After drawing: commands, then the platform effects.
    fn after(&mut self, ctx: &egui::Context) {
        let pending = std::mem::take(&mut self.state.pending);
        for command in pending {
            self.state.run(command, ctx);
        }
        for effect in std::mem::take(&mut self.state.effects) {
            self.perform(effect, ctx);
        }
        if self.mode == Mode::Normal && crate::platform::quit::take_asked() {
            self.state.quit_requested = true;
        }
        let asked = std::mem::take(&mut self.state.quit_requested);
        if self.state.quit_step(asked, ctx) && crate::update_window::start_helper(&mut self.state) {
            self.state.commit_custom_draft();
            self.state.save_config();
            self.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            // A quit that waited kept the menu bar's Exit from ending the process.
            #[cfg(not(windows))]
            if self.mode == Mode::Normal && crate::platform::quit::busy() {
                crate::tray::leave_soon();
            }
        }
        if self.mode == Mode::Normal {
            crate::platform::quit::set_busy(self.state.quit_has_to_wait());
            let state = &self.state;
            let working = state.uploads.tasks.is_busy()
                || !state.queue_snapshot.is_empty()
                || state.captures.auto_capture.running
                || !state.captures.scheduled.is_empty()
                || state.downloads.queue.items().iter().any(|d| d.is_active())
                || !state.fetches.is_empty();
            crate::platform::system::set_working(working, state.captures.recording.is_some());
        }
    }

    /// One platform effect. Only the real app opens, reveals or plays anything; the QA
    /// window also writes the clipboard (writing asks no permission), headless runs
    /// only record what they would have done.
    fn perform(&mut self, effect: Effect, ctx: &egui::Context) {
        let real = self.mode == Mode::Normal;
        let writes_clipboard = matches!(self.mode, Mode::Normal | Mode::Qa);
        match effect {
            Effect::OpenUrl(url) => {
                if real {
                    let browser = self.state.config.browser_path();
                    crate::platform::system::open_url_in(&url, &browser);
                } else {
                    log::info!("QA mode: not opening {url}");
                }
            }
            Effect::CopyText(text) => {
                self.copied.push(text.clone());
                if writes_clipboard
                    && let Some(clipboard) = self.clipboard()
                    && let Err(error) = clipboard.set_text(text)
                {
                    log::warn!("Modlight: the clipboard refused the text: {error}");
                }
            }
            Effect::CopyImage(image, scale) => {
                self.copied
                    .push(format!("<image {}x{}>", image.width(), image.height()));
                if writes_clipboard {
                    self.copy_image(&image, scale);
                }
            }
            Effect::CopyFiles(files) => {
                self.copied
                    .extend(files.iter().map(|f| f.display().to_string()));
                if writes_clipboard
                    && let Some(clipboard) = self.clipboard()
                    && let Err(error) = clipboard.set().file_list(&files)
                {
                    log::warn!("Modlight: the clipboard refused the files: {error}");
                }
            }
            Effect::ClearClipboard => {
                if writes_clipboard && let Some(clipboard) = self.clipboard() {
                    let _ = clipboard.clear();
                }
            }
            Effect::Reveal(path) => {
                if real {
                    crate::platform::system::reveal_in_finder(&path);
                } else {
                    log::info!("QA mode: not revealing {}", path.display());
                }
            }
            Effect::OpenFile(path) => {
                if real {
                    crate::platform::system::open_path(&path);
                } else {
                    log::info!("QA mode: not opening {}", path.display());
                }
            }
            Effect::PlaySound(sound, custom) => {
                if real {
                    AppState::play_sound(sound, custom);
                }
            }
            Effect::TrayMenu => {
                if real {
                    if self.tray.is_none() {
                        // Without an icon since the start: the menu alone.
                        self.tray = crate::tray::Tray::new(ctx, &self.state);
                    }
                    if let Some(tray) = &mut self.tray {
                        tray.set_visible(self.state.config.show_tray());
                        tray.toggle_menu(&self.state);
                    }
                } else {
                    log::info!("QA mode: not opening the tray menu");
                }
            }
            Effect::Quit => self.state.quit_requested = true,
        }
    }

    /// The picture on the clipboard. On a Mac as a PNG that says how dense it is; what
    /// arboard puts there has no PNG, and pasted a Retina screen at twice its size.
    #[cfg(target_os = "macos")]
    fn copy_image(&mut self, image: &image::RgbaImage, scale: Option<f64>) {
        let png = modlight_core::tasks::image::png_at(image, scale);
        if png.is_empty() || !crate::platform::pasteboard::set_png(&png) {
            log::warn!("Modlight: the clipboard refused the image");
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn copy_image(&mut self, image: &image::RgbaImage, _scale: Option<f64>) {
        let Some(clipboard) = self.clipboard() else {
            return;
        };
        let data = arboard::ImageData {
            width: image.width() as usize,
            height: image.height() as usize,
            bytes: std::borrow::Cow::Borrowed(image.as_raw()),
        };
        if let Err(error) = clipboard.set_image(data) {
            log::warn!("Modlight: the clipboard refused the image: {error}");
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(error) => log::warn!("Modlight: the clipboard cannot be opened: {error}"),
            }
        }
        self.clipboard.as_mut()
    }

    /// The secondary windows, each its own native window.
    fn viewports(&mut self, ctx: &egui::Context) {
        let main = ctx.input(|i| i.viewport().outer_rect);
        let state = &mut self.state;
        let colors = state.colors.clone();

        for id in std::mem::take(&mut state.forward) {
            let viewport = ViewportId::from_hash_of(("dialog", id));
            // One that opens with this frame comes up in front by itself.
            if is_open(ctx, viewport) {
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
            }
        }

        // The image editor's windows.
        crate::editor_window::editor_viewports(state, ctx);

        if state.windows.sign_in.is_some() {
            let height = state
                .windows
                .sign_in
                .as_ref()
                .map(|w| w.content_height)
                .unwrap_or(300.0);
            let (action, close) = dialog(
                ctx,
                "sign-in",
                t(s::SignInWindow_Title),
                vec2(crate::signin::WIDTH, height),
                Placement::owner(main),
                false,
                |ui| {
                    state.sign_in_opened();
                    crate::signin::ui(ui, state)
                },
            );
            if let Some(action) = action {
                state.sign_in_action(action);
            }
            if close {
                state.sign_in_action(crate::signin::SignInAction::Close);
            }
        }

        // Under the Graphite skin the settings are drawn in the main window instead.
        if state.windows.settings.as_ref().is_some_and(|w| !w.embedded) {
            let size = vec2(crate::settings::WIDTH, crate::settings::HEIGHT);
            let builder_min = vec2(crate::settings::MIN_WIDTH, crate::settings::MIN_HEIGHT);
            let (asks, close) = dialog_resizable(
                ctx,
                "settings",
                t(s::SettingsWindow_WindowTitle),
                size,
                builder_min,
                Placement::owner(main),
                |ui| crate::settings::ui(ui, state),
            );
            crate::settings::handle(state, asks);
            if close {
                state.close_settings();
            }
        }

        if let Some(window) = state.windows.prompt.as_mut() {
            let title = window.heading.clone();
            let (outcome, close) = dialog(
                ctx,
                "prompt",
                &title,
                vec2(prompt::WIDTH, window.content_height),
                Placement::owner(main),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.prompt_finished(outcome);
            } else if close {
                state.prompt_finished(prompt::PromptOutcome::Cancelled);
            }
        }

        if let Some(window) = state.windows.folder_delete.as_mut() {
            let now = state.time;
            let (choice, close) = dialog(
                ctx,
                "folder-delete",
                t(s::MySpace_DeleteFolderTitle),
                vec2(folder_delete::WIDTH, window.content_height),
                Placement::owner(main),
                true,
                |ui| window.ui(ui, &colors, now),
            );
            if let Some(choice) = choice {
                state.folder_delete_finished(choice);
            } else if close {
                state.folder_delete_finished(folder_delete::FolderDeleteChoice::Cancel);
            }
        }

        if let Some(window) = state.windows.link_settings.as_mut() {
            let now = state.env.now();
            let (outcome, close) = dialog(
                ctx,
                "link-settings",
                t(s::MySpace_LinkSettings),
                vec2(link_settings::WIDTH, window.content_height),
                Placement::owner(main),
                true,
                |ui| window.ui(ui, &colors, now),
            );
            if let Some(outcome) = outcome {
                state.link_settings_finished(outcome);
            } else if close {
                state.link_settings_finished(link_settings::LinkSettingsOutcome::Cancel);
            }
        }

        if let Some(window) = state.windows.duplicates.as_mut() {
            let now = state.env.now();
            let (action, close) = dialog_resizable(
                ctx,
                "duplicates",
                t(s::MySpace_DuplicatesTitle),
                vec2(duplicates::WIDTH, duplicates::HEIGHT),
                vec2(560.0, 420.0),
                Placement::owner(main),
                |ui| window.ui(ui, &colors, now),
            );
            if let Some(action) = action {
                state.duplicates_action(action);
            } else if close {
                state.duplicates_action(duplicates::DuplicatesAction::Close);
            }
        }

        if let Some(window) = state.windows.confirm.as_mut() {
            let title = window.title.clone();
            let (outcome, close) = dialog(
                ctx,
                "confirm",
                &title,
                vec2(confirm::WIDTH, window.content_height),
                Placement::owner(main),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.confirm_finished(outcome);
            } else if close {
                state.confirm_finished(confirm::ConfirmOutcome::No);
            }
        }

        self.upload_viewports(ctx, main);
        self.capture_viewports(ctx, main);
        crate::media_windows::viewports(ctx, &mut self.state);
        crate::tools::viewports(ctx, &mut self.state);

        if self.state.windows.notification.is_some() {
            self.notification(ctx);
        }
        if self.state.uploads.windows.drop_window.is_some() {
            self.drop_window(ctx);
        }
    }

    /// The upload flow's windows (`TaskHelpers`, `UploadManager`, the task questions).
    fn upload_viewports(&mut self, ctx: &egui::Context, main: Option<Rect>) {
        use crate::dialogs::{
            after_upload, already_there, before_upload, clipboard_upload, file_exists, message,
            paste, shorten_url, text_upload, upload_confirm, uploader_question, url_upload,
        };
        let state = &mut self.state;
        let colors = state.colors.clone();

        if let Some(window) = state.uploads.windows.custom_question.as_mut() {
            let title = window.heading();
            let (outcome, close) = dialog(
                ctx,
                "custom-uploader-question",
                title,
                vec2(uploader_question::WIDTH, window.content_height),
                Placement::screen(true),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.custom_question_finished(outcome == uploader_question::Outcome::Ok);
            } else if close {
                state.custom_question_finished(false);
            }
        }
        if let Some(window) = state.uploads.windows.custom_outputs.front_mut() {
            let title = window.heading();
            let (outcome, close) = dialog(
                ctx,
                "custom-uploader-output",
                title,
                vec2(uploader_question::WIDTH, window.content_height),
                Placement::screen(false),
                false,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.custom_output_outcome(outcome);
            } else if close {
                state.custom_output_outcome(uploader_question::Outcome::Cancel);
            }
        }

        if let Some(window) = state.uploads.windows.messages.front_mut() {
            let title = window.title.clone();
            let (closed, close) = dialog(
                ctx,
                "message",
                &title,
                vec2(message::WIDTH, window.content_height),
                Placement::screen(false),
                true,
                |ui| window.ui(ui, &colors).then_some(()),
            );
            if closed.is_some() || close {
                state.uploads.windows.messages.pop_front();
            }
        }

        if let Some((window, _)) = state.uploads.windows.multi_upload.as_mut() {
            let title = window.title();
            let (outcome, close) = dialog(
                ctx,
                "multi-upload",
                title,
                vec2(upload_confirm::WIDTH, window.content_height),
                Placement::screen(true),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.multi_upload_finished(outcome);
            } else if close {
                state.multi_upload_finished(upload_confirm::UploadConfirmOutcome::CLOSED);
            }
        }

        if let Some(window) = state.uploads.windows.large_file.as_mut() {
            let title = window.title();
            let (outcome, close) = dialog(
                ctx,
                "large-file",
                title,
                vec2(upload_confirm::WIDTH, window.content_height),
                Placement::screen(true),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.large_file_finished(outcome);
            } else if close {
                state.large_file_finished(upload_confirm::UploadConfirmOutcome::CLOSED);
            }
        }

        if let Some(window) = state.uploads.windows.file_exists.as_mut() {
            let (outcome, close) = dialog(
                ctx,
                "file-exists",
                t(s::FileExistWindow_Title),
                vec2(file_exists::WIDTH, window.content_height),
                Placement::screen(true),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(path) = outcome {
                state.file_exists_finished(path);
            } else if close {
                let path = window.closed();
                state.file_exists_finished(path);
            }
        }

        if let Some(window) = state.uploads.windows.already_there.as_mut() {
            let (outcome, close) = dialog(
                ctx,
                "already-there",
                t(port::CopyFoundTitle),
                vec2(already_there::WIDTH, window.content_height),
                Placement::screen(true),
                true,
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.already_there_finished(outcome);
            } else if close {
                state.already_there_finished(already_there::AlreadyThere::CLOSED);
            }
        }

        if let Some(window) = state.uploads.windows.before_upload.as_mut() {
            let (outcome, close) = dialog_resizable(
                ctx,
                "before-upload",
                t(s::BeforeUploadWindow_Title),
                vec2(before_upload::WIDTH, before_upload::HEIGHT),
                vec2(before_upload::MIN_WIDTH, before_upload::MIN_HEIGHT),
                Placement::screen(true),
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.before_upload_finished(outcome);
            } else if close {
                state.before_upload_finished(before_upload::BeforeUploadOutcome::Cancel);
            }
        }

        let now = state.time;
        let mut actions = Vec::new();
        let mut previews = Vec::new();
        for window in state.uploads.windows.after_uploads.iter_mut() {
            if let Some(url) = window.wants_remote_preview() {
                previews.push((window.key, url));
            }
            let title = window.title();
            let key = window.key;
            let (action, close) = dialog_resizable(
                ctx,
                &format!("after-upload-{key}"),
                &title,
                vec2(after_upload::WIDTH, after_upload::HEIGHT),
                vec2(after_upload::MIN_WIDTH, after_upload::MIN_HEIGHT),
                Placement::screen(false),
                |ui| window.ui(ui, &colors, now),
            );
            if let Some(action) = action {
                actions.push((key, action));
            } else if close {
                actions.push((key, after_upload::AfterUploadAction::Close));
            }
        }
        for (key, url) in previews {
            state.load_after_upload_preview(key, url);
        }
        for (key, action) in actions {
            state.after_upload_action(key, action);
        }

        if let Some(window) = state.uploads.windows.paste.as_mut() {
            let (outcome, close) = dialog_resizable(
                ctx,
                "paste",
                t(s::Paste_WindowTitle),
                vec2(paste::WIDTH, paste::HEIGHT),
                vec2(paste::MIN_WIDTH, paste::MIN_HEIGHT),
                Placement::owner(main),
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.paste_finished(outcome);
            } else if close {
                state.paste_finished(paste::PasteOutcome::Cancel);
            }
        }

        if let Some(window) = state.uploads.windows.text_upload.as_mut() {
            let (outcome, close) = dialog_resizable(
                ctx,
                "text-upload",
                text_upload::TextUpload::title(),
                vec2(text_upload::WIDTH, text_upload::HEIGHT),
                vec2(text_upload::MIN_WIDTH, text_upload::MIN_HEIGHT),
                Placement::screen(false),
                |ui| window.ui(ui, &colors),
            );
            if let Some(text) = outcome {
                state.text_upload_finished(text);
            } else if close {
                state.text_upload_finished(None);
            }
        }

        if let Some(window) = state.uploads.windows.shorten_url.as_mut() {
            let (outcome, close) = dialog(
                ctx,
                "shorten-url",
                t(s::ShortenURLWindow_Title),
                vec2(shorten_url::WIDTH, window.content_height),
                Placement::screen(false),
                false,
                |ui| window.ui(ui, &colors),
            );
            let open_settings = std::mem::take(&mut window.open_settings);
            if open_settings {
                state.shorten_url_finished(None);
                state.show_settings(Some(crate::custom_uploaders_page::SECTION));
            } else if let Some(request) = outcome {
                state.shorten_url_finished(request);
            } else if close {
                state.shorten_url_finished(None);
            }
        }

        if let Some(window) = state.uploads.windows.url_upload.as_mut() {
            let (outcome, close) = dialog(
                ctx,
                "url-upload",
                t(s::URLUploadWindow_Title),
                vec2(url_upload::WIDTH, window.content_height),
                Placement::screen(false),
                false,
                |ui| window.ui(ui, &colors),
            );
            if let Some(url) = outcome {
                state.url_upload_finished(url);
            } else if close {
                state.url_upload_finished(None);
            }
        }

        if let Some((window, _)) = state.uploads.windows.clipboard_upload.as_mut() {
            let (outcome, close) = dialog_resizable(
                ctx,
                "clipboard-upload",
                &clipboard_upload::ClipboardUpload::title(),
                vec2(clipboard_upload::WIDTH, clipboard_upload::HEIGHT),
                vec2(clipboard_upload::MIN_WIDTH, clipboard_upload::MIN_HEIGHT),
                Placement::screen(false),
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                state.clipboard_viewer_finished(outcome);
            } else if close {
                state.clipboard_viewer_finished(clipboard_upload::ClipboardOutcome::Cancel);
            }
        }
    }

    /// The drag-and-drop target: undecorated, topmost, at a corner of the screen.
    fn drop_window(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        let Some(window) = state.uploads.windows.drop_window.as_mut() else {
            return;
        };
        // The screen it opened on: a position that follows the key window's screen moves
        // the window (see `builder`).
        let area = *window.area.get_or_insert_with(screen_area);
        let builder = ViewportBuilder::default()
            .with_title(t(s::DragDropUploadWindow_DropHere))
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_inner_size(window.window_size())
            .with_position(window.position(area));
        let colors = state.colors.clone();
        let outcome = ctx.show_viewport_immediate(
            ViewportId::from_hash_of("drop-window"),
            builder,
            |ui, _| {
                let (hovering, dropped) = ui.ctx().input(|i| {
                    (
                        !i.raw.hovered_files.is_empty(),
                        i.raw
                            .dropped_files
                            .iter()
                            .map(|f| f.path().to_path_buf())
                            .filter(|p| !p.as_os_str().is_empty())
                            .collect::<Vec<_>>(),
                    )
                });
                let outcome = window.ui(ui, &colors, hovering, dropped);
                if outcome == Some(crate::dialogs::drop_window::DropOutcome::StartDrag) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
                outcome
            },
        );
        if let Some(outcome) = outcome {
            state.drop_window_outcome(outcome);
        }
    }

    fn notification(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        let Some(notice) = state.windows.notification.as_mut() else {
            return;
        };
        let (opacity, done) = notice.tick(state.time);
        if done {
            state.windows.notification = None;
            return;
        }
        // The corner of the screen it opened on (see `builder`).
        let area = *notice.area.get_or_insert_with(screen_area);
        let size = notice.window_size();
        let position = notice.position(area);
        let builder = ViewportBuilder::default()
            .with_title("Modlight")
            .with_decorations(false)
            .with_transparent(true)
            // The card draws its own.
            .with_has_shadow(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_inner_size(size)
            .with_position(position);
        let colors = state.colors.clone();
        let outcome = ctx.show_viewport_immediate(
            ViewportId::from_hash_of("notification"),
            builder,
            |ui, _| {
                let rect = ui.max_rect();
                ui.painter()
                    .rect_filled(rect.expand(2.0), 0.0, egui::Color32::TRANSPARENT);
                let outcome = notice.ui(ui, &colors, opacity);
                let wanted = notice.window_size();
                if (ui
                    .ctx()
                    .input(|i| i.viewport().inner_rect.map(|r| r.size()))
                    .unwrap_or(wanted)
                    - wanted)
                    .length()
                    > 0.5
                {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::InnerSize(wanted));
                }
                outcome
            },
        );
        match outcome {
            Some(NotificationOutcome::Close) => state.windows.notification = None,
            Some(NotificationOutcome::Run(action)) => state.notification_action(action, true),
            Some(NotificationOutcome::Button(action, dismiss)) => {
                state.notification_action(action, dismiss)
            }
            None => {}
        }
        // After drawing it: only then is it known whether the pointer is on it.
        let notice = state.windows.notification.as_ref();
        if let Some(wait) = notice.and_then(|notice| notice.next_frame(state.time)) {
            // Smooth also with the main window hidden, as it is when most notices come.
            crate::main_loop::hurry();
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
    }

    /// `QueueWindowBoundsSave`, for every setting: what no save has written yet goes to
    /// disk within a second. The main window's bounds go into the settings as they change,
    /// and to disk once they have stayed put for a moment (a drag changes them every
    /// frame). The name counter, the recent items and the last save folder upstream
    /// writes only as it closes, and a crash, a power cut or a sign-out of Windows took
    /// them back to the app's start: the counter then gave out names it had already
    /// given. Only a window a person sees.
    fn save_what_changed(&mut self, ctx: &egui::Context) {
        if !matches!(self.mode, Mode::Normal | Mode::Qa) {
            return;
        }
        let (snapshot, now) = ctx.input(|i| (window_snapshot(i.viewport()), i.time));
        if self.state.config.record_main_window(&snapshot) {
            self.settings_look_at = now + SETTINGS_LOOK;
        }
        if now < self.settings_look_at {
            // This may be the last frame for a long while.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                self.settings_look_at - now,
            ));
            return;
        }
        self.settings_look_at = now + SETTINGS_LOOK;
        if self.state.config.unsaved() && !self.state.write_config() {
            // A full disk is not asked again every second.
            self.settings_look_at = now + 60.0;
        }
    }

    /// While no window can be seen there is no display to wait for: anything that asks for
    /// the next frame at once (a spinner, a preview in motion) drew a thousand of them a
    /// second behind another app's window. Not during a capture, whose steps take a frame
    /// each.
    fn rest_unseen(&mut self, ctx: &egui::Context) {
        let (captures, tools) = (&self.state.captures, &self.state.tools);
        let capturing = captures.busy
            || captures.overlay.is_some()
            || !captures.scheduled.is_empty()
            || tools.pending_pick.is_some()
            || tools.screen_pick_busy
            || tools.screen_picker.is_some();
        if capturing {
            // The main window is hidden as a rule, and the next step need not wait for it.
            crate::main_loop::hurry();
        } else if ctx.input(|i| all_unseen(i.raw.viewports.iter())) {
            std::thread::sleep(UNSEEN_FRAME.saturating_sub(self.last_frame.elapsed()));
        }
        self.last_frame = std::time::Instant::now();
    }

    /// One frame of the whole app, drawn into `ui` (the main window).
    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.start_hidden) && self.tray.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        self.save_what_changed(&ctx);
        self.before(&ctx);
        self.handle_close(&ctx);
        let graphite = self.state.colors.graphite;
        if self.logo.as_ref().is_some_and(|(g, _)| *g != graphite) {
            self.logo = title_logo(&ctx, graphite).map(|texture| (graphite, texture));
        }
        crate::shell::ui(ui, &mut self.state, self.logo.as_ref().map(|(_, t)| t));
        self.state.update_drag(&ctx);
        self.state.paint_drag_ghost(&ctx);
        if self.state.windows.modal_open() || self.state.uploads.modal_open() {
            crate::shell::block_input(&ctx, ui.max_rect());
        } else {
            crate::finder::ui(&ctx, &mut self.state, ui.max_rect());
        }
        if matches!(self.mode, Mode::Normal | Mode::Qa) {
            keep_running_unseen(&ctx);
            self.viewports(&ctx);
            crate::platform::windows::show_srgb();
            // `UpdateMainWindowTitle`: the system's title follows the progress too.
            let title = self.state.uploads.tasks.title();
            if title != self.window_title {
                ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
                self.window_title = title;
            }
        }
        self.after(&ctx);
    }
}

impl eframe::App for ModlightApp {
    #[cfg(windows)]
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.windows_logic(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
        self.rest_unseen(ui.ctx());
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self) {
        self.state.fetches.stop();
        self.state.downloads_shutdown();
        self.state.uploads.stop_watching();
        crate::tools::close_all(&mut self.state);
        // An open settings window closes as its own button would close it: a personal
        // folder typed there is written then (Windows).
        self.state.close_settings();
        self.state.commit_custom_draft();
        self.state.save_config();
    }
}

impl AppState {
    /// `TaskHelpers.ShowNotificationTip`.
    pub fn show_notification_tip(&mut self, text: &str, title: &str, duration_ms: Option<f64>) {
        let settings = self.config.toast();
        let now = self.time;
        let notice =
            crate::notification::Notification::tip(text, title, duration_ms, &settings, now);
        self.windows.set_notice(Some(notice));
    }
}

/// The working area of the screen with the key window, where notices and the drop
/// window go (a laptop's screen when the system says nothing).
fn screen_area() -> Rect {
    crate::platform::system::visible_frame()
        .map(|(x, y, w, h)| Rect::from_min_size(pos2(x, y), vec2(w, h)))
        .unwrap_or_else(|| Rect::from_min_size(pos2(0.0, 25.0), vec2(1440.0, 850.0)))
}

/// Where a dialog opens: centred on an area (the main window for `CenterOwner`, the
/// screen's visible frame for `CenterScreen`), and whether it stays on top (`Topmost`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement {
    area: Option<Rect>,
    topmost: bool,
}

impl Placement {
    pub(crate) fn owner(main: Option<Rect>) -> Placement {
        Placement {
            area: main,
            topmost: false,
        }
    }

    pub(crate) fn screen(topmost: bool) -> Placement {
        Placement {
            area: crate::platform::system::visible_frame()
                .map(|(x, y, w, h)| Rect::from_min_size(pos2(x, y), vec2(w, h))),
            topmost,
        }
    }
}

/// Whether the window of `viewport` is open already: the system has it, and eframe lists
/// it in every frame's input.
pub(crate) fn is_open(ctx: &egui::Context, viewport: ViewportId) -> bool {
    ctx.input(|i| i.raw.viewports.contains_key(&viewport))
}

/// The builder of a dialog window centred where `place` says, as it opens. A window that
/// is open already is not placed again: egui moves a window whenever the position its
/// builder gives changes, so placing it every frame made a dialog follow the main window
/// when that moved and, on a Mac, jump to the middle of the screen it was dragged to
/// (`visible_frame` is the screen of the key window). Avalonia's `CenterOwner` and
/// `CenterScreen` place a window once, when it opens.
fn builder(
    ctx: &egui::Context,
    viewport: ViewportId,
    title: &str,
    size: Vec2,
    place: Placement,
    resizable: bool,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(resizable)
        .with_minimize_button(false)
        .with_maximize_button(resizable);
    if place.topmost {
        builder = builder.with_always_on_top();
    }
    if let Some(area) = place.area
        && !is_open(ctx, viewport)
    {
        builder = builder.with_position(pos2(
            area.center().x - size.x / 2.0,
            (area.center().y - size.y / 2.0).max(area.top()),
        ));
    }
    builder
}

/// A fixed-size dialog whose height follows its content. Returns what `add` returned
/// and whether its window was closed.
pub(crate) fn dialog<R>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Vec2,
    place: Placement,
    _modal: bool,
    mut add: impl FnMut(&mut Ui) -> Option<R>,
) -> (Option<R>, bool) {
    let size = vec2(size.x, size.y.max(80.0).round());
    let viewport = ViewportId::from_hash_of(("dialog", id));
    let builder = builder(ctx, viewport, title, size, place, false);
    ctx.show_viewport_immediate(viewport, builder, |ui, _| {
        let close = ui.ctx().input(|i| i.viewport().close_requested());
        let current = ui
            .ctx()
            .input(|i| i.viewport().inner_rect.map(|r| r.size()));
        if let Some(current) = current
            && (current.y - size.y).abs() > 0.5
        {
            ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
        let result = add(ui);
        (result, close)
    })
}

/// A resizable window (settings, duplicates).
pub(crate) fn dialog_resizable<R>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Vec2,
    min: Vec2,
    place: Placement,
    mut add: impl FnMut(&mut Ui) -> R,
) -> (R, bool) {
    let viewport = ViewportId::from_hash_of(("dialog", id));
    let builder = builder(ctx, viewport, title, size, place, true).with_min_inner_size(min);
    ctx.show_viewport_immediate(viewport, builder, |ui, _| {
        let close = ui.ctx().input(|i| i.viewport().close_requested());
        (add(ui), close)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Mac shows the check box as well, and the window opened at every login all the same.
    #[test]
    fn minimize_to_tray_on_start_keeps_the_window_away() {
        let mut config = modlight_core::config::AppConfig::in_memory();
        assert!(!starts_hidden(&config, false));
        config.set("SilentRun", true.into());
        assert!(starts_hidden(&config, false));
        config.set("ShowTray", false.into());
        assert!(
            !starts_hidden(&config, false),
            "nothing would bring it back"
        );
    }

    /// Frames rest between two of them only while no window can be seen, and what the
    /// system has said nothing about may be seen. The window that is never shown is what
    /// keeps the frames coming, not one somebody looks at.
    #[test]
    fn frames_rest_when_no_window_can_be_seen() {
        let window = |minimized, occluded| egui::ViewportInfo {
            minimized,
            occluded,
            ..Default::default()
        };
        let editor = ViewportId::from_hash_of("editor");
        let unseen = |windows: &[(ViewportId, egui::ViewportInfo)]| {
            all_unseen(windows.iter().map(|(id, info)| (id, info)))
        };
        let never_shown = (unseen_window(), window(Some(false), None));
        let covered = window(Some(false), Some(true));
        let minimised = window(Some(true), None);
        for main in [covered.clone(), minimised] {
            assert!(unseen(&[(ViewportId::ROOT, main), never_shown.clone()]));
        }
        for main in [window(Some(false), Some(false)), window(Some(false), None)] {
            assert!(!unseen(&[(ViewportId::ROOT, main), never_shown.clone()]));
        }
        let main = (ViewportId::ROOT, covered.clone());
        let shown = (editor, window(Some(false), Some(false)));
        assert!(!unseen(&[main.clone(), shown, never_shown.clone()]));
        assert!(unseen(&[main, (editor, covered), never_shown]));
    }

    /// The texture changes of a frame of the hidden main window reach the GPU at once.
    /// eframe keeps them until it paints that window again: each region capture from the
    /// tray left its overlay's pictures of the screens on the GPU. A frame that is painted,
    /// a child window's inside a hidden one's too, stays eframe's, which frees a texture
    /// only after drawing with it.
    #[test]
    fn texture_changes_of_unseen_frames_reach_the_gpu() {
        use eframe::egui_wgpu::RendererOptions;
        use egui_kittest::wgpu::{create_render_state, default_wgpu_setup};
        use std::{cell::RefCell, rc::Rc};
        let gpu = create_render_state(default_wgpu_setup(), RendererOptions::PREDICTABLE);
        let mut cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        cc.wgpu_render_state = Some(gpu.clone());
        let state = crate::qa::state(&crate::qa::Look::default(), false);
        let _app = ModlightApp::new(&cc, state, Mode::Shot);
        let ctx = &cc.egui_ctx;
        let raw = |viewport_id: ViewportId, occluded: bool| egui::RawInput {
            viewport_id,
            viewports: [(
                viewport_id,
                egui::ViewportInfo {
                    minimized: Some(false),
                    occluded: Some(occluded),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let picture = |name: &str| {
            let image = egui::ColorImage::filled([8, 8], egui::Color32::RED);
            ctx.load_texture(name, image, Default::default())
        };
        let on_gpu = |id: egui::TextureId| gpu.renderer.read().texture(&id).is_some();
        // What eframe is left to do for a frame, and does when it paints it.
        let paint = |mut output: egui::FullOutput| {
            let changes = &mut output.textures_delta;
            let left = (changes.set.len(), changes.free.len());
            let mut renderer = gpu.renderer.write();
            for (id, images) in changes.set.drain() {
                for image in images {
                    renderer.update_texture(&gpu.device, &gpu.queue, id, &image);
                }
            }
            for id in changes.free.drain() {
                renderer.free_texture(&id);
            }
            left
        };

        // The window is on screen: eframe's.
        let overlay = picture("overlay");
        let output = ctx.run_ui(raw(ViewportId::ROOT, false), |_| {});
        assert!(!on_gpu(overlay.id()), "taken from a frame that is painted");
        assert!(paint(output).0 > 0);
        assert!(on_gpu(overlay.id()));

        // Hidden: the closed overlay's picture goes, a new one and new letters come.
        let (closed, atlas) = (overlay.id(), egui::TextureId::default());
        drop(overlay);
        let mut notice = None;
        let mut output = ctx.run_ui(raw(ViewportId::ROOT, true), |ui| {
            notice.get_or_insert_with(|| picture("notice"));
            ui.label("Zażółć gęślą jaźń");
        });
        let left = !output.textures_delta.is_empty();
        output.textures_delta.clear();
        assert!(!on_gpu(closed), "the overlay's picture stays on the GPU");
        assert!(on_gpu(notice.as_ref().unwrap().id()) && on_gpu(atlas));
        assert!(!left, "eframe would do them again");

        // A child window on screen inside the hidden window's frame: eframe's again, and
        // what is left for the hidden one after it is not.
        ctx.set_embed_viewports(false);
        let child = Rc::new(RefCell::new(None));
        let ended = child.clone();
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut window| {
            let input = egui::RawInput {
                viewport_id: window.ids.this,
                viewports: [(window.ids.this, Default::default())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            *ended.borrow_mut() = Some(ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui)));
        });
        let closed = notice.take().unwrap().id();
        let mut after = None;
        let mut output = ctx.run_ui(raw(ViewportId::ROOT, true), |ui| {
            let id = ViewportId::from_hash_of("notification");
            ui.ctx()
                .show_viewport_immediate(id, ViewportBuilder::default(), |_, _| {});
            after.get_or_insert_with(|| picture("after"));
        });
        output.textures_delta.clear();
        assert!(on_gpu(closed), "freed before the child window was painted");
        assert!(paint(child.take().expect("the child window's frame")).1 > 0);
        assert!(!on_gpu(closed));
        assert!(on_gpu(after.unwrap().id()));
    }

    /// Cmd+Plus, Cmd+Minus and Cmd+0 are the app's own keys (a pinned picture's opacity,
    /// the editor's shortcuts): egui's default zooms the WHOLE interface on them, every
    /// window at once, which upstream never does, and the main window's bounds were then
    /// recorded in zoomed points (a smaller window at the next start). Its Cmd/Ctrl+Q
    /// closed the window with the key.
    #[test]
    fn egui_s_own_shortcuts_do_not_zoom_or_close() {
        let ctx = egui::Context::default();
        prepare_context(&ctx);
        let press = |key: egui::Key| egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        for key in [egui::Key::Plus, egui::Key::Equals, egui::Key::Minus] {
            ctx.run_ui(press(key), |_| {}).textures_delta.clear();
            assert_eq!(ctx.zoom_factor(), 1.0, "{key:?}");
        }
        // Cmd/Ctrl+Q closes no window (a dialog's text with it).
        let mut output = ctx.run_ui(press(egui::Key::Q), |_| {});
        output.textures_delta.clear();
        let commands = output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        assert!(!commands.contains(&ViewportCommand::Close), "{commands:?}");
    }

    /// A dialog is placed as it opens, and never again: egui moves a window each time
    /// the position its builder gives changes, so a dialog placed every frame followed
    /// the main window around and, on a Mac, jumped to the middle of the screen it was
    /// dragged to.
    #[test]
    fn a_dialog_is_placed_once_as_it_opens() {
        let ctx = egui::Context::default();
        let id = ViewportId::from_hash_of(("dialog", "test"));
        let size = vec2(400.0, 200.0);
        let position = |raw: egui::RawInput, main: Rect| {
            let mut placed = None;
            ctx.run_ui(raw, |ui| {
                placed = builder(
                    ui.ctx(),
                    id,
                    "Test",
                    size,
                    Placement::owner(Some(main)),
                    false,
                )
                .position;
            })
            .textures_delta
            .clear();
            placed
        };
        let main = Rect::from_min_size(pos2(100.0, 100.0), vec2(800.0, 600.0));
        assert_eq!(
            position(egui::RawInput::default(), main),
            Some(pos2(300.0, 300.0)),
            "centred on its owner as it opens"
        );
        // Open (eframe lists every window it has in the frame's input): the owner moved,
        // and the dialog stays where it is.
        let mut open = egui::RawInput::default();
        open.viewports.insert(id, egui::ViewportInfo::default());
        let moved = main.translate(vec2(500.0, 0.0));
        assert_eq!(position(open, moved), None);
        // Closed and opened again: placed again.
        assert_eq!(
            position(egui::RawInput::default(), moved),
            Some(pos2(800.0, 300.0))
        );
    }

    /// The main window's frame report becomes what `SaveWindowBounds` records: the
    /// frame's top left corner and the client area's size, with the window's state.
    #[test]
    fn a_frame_reports_the_main_window_as_upstream_reads_it() {
        let info = egui::ViewportInfo {
            outer_rect: Some(Rect::from_min_size(pos2(120.0, 80.0), vec2(1040.0, 748.0))),
            inner_rect: Some(Rect::from_min_size(pos2(120.0, 108.0), vec2(1040.0, 720.0))),
            minimized: Some(false),
            maximized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        };
        let snapshot = window_snapshot(&info);
        assert_eq!(snapshot.position, Some((120.0, 80.0)));
        assert_eq!(snapshot.size, Some((1040.0, 720.0)));
        let mut config = modlight_core::config::AppConfig::in_memory();
        assert!(config.record_main_window(&snapshot));
        let bounds = config.main_window();
        assert_eq!(bounds.size, Some((1040, 720)));
        assert_eq!(bounds.position, Some((120, 80)));
        // A minimised window reports no rectangles and records nothing.
        let minimized = window_snapshot(&egui::ViewportInfo {
            minimized: Some(true),
            ..Default::default()
        });
        assert!(minimized.minimized && minimized.size.is_none());
        assert!(!config.record_main_window(&minimized));
    }
}
