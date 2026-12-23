//! Captures on the window's side (`CaptureBase.Capture`, `UploadManager.RunImageTask`,
//! `TaskHelpers.ExecuteJob`, `HotkeyManager`): the delay, hiding the main window, taking
//! the picture off the UI thread, the overlay, the capture sound, the quick task menu and
//! the after-capture window, and the task that follows. Hotkeys arrive here too.
//!
//! The screen is ScreenCaptureKit in the real app and a fake desktop everywhere else
//! (`--qa-profile`, headless runs, tests): QA never asks macOS for Screen Recording.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use modlight_core::capture::geometry::IRect;
use modlight_core::capture::region::{RegionKind, RegionOutcome, RegionSession};
use modlight_core::capture::source::{CaptureError, FakeSource, LeaveOut, SharedSource};
use modlight_core::capture::{self, CaptureKind, CaptureStep, Captured};
use modlight_core::hotkeys::{FakeBackend, HotkeyManager, HotkeySettings, HotkeyType};
use modlight_core::l10n::{Arg, format, s, t};
use modlight_core::recording::ScreenRecordOutput;
use modlight_core::tasks::host::{MessageIcon, NotificationSound};
use modlight_core::tasks::info::TaskMetadata;
use modlight_core::tasks::settings::{AfterCaptureTasks, TaskSettings};
use modlight_core::tasks::worker::WorkerTask;

use crate::app::Mode;
use crate::dialogs::after_capture::{AfterCapture, AfterCaptureOutcome};
use crate::dialogs::message::MessageBox;
use crate::dialogs::upload_file::OnPicture;
use crate::region_overlay::{OverlayPurpose, RegionOverlay};
use crate::state::{AppState, Effect};

/// `ScreenRecordStartMethod`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStartMethod {
    Region,
    ActiveWindow,
    CustomRegion,
    LastRegion,
}

/// A capture waiting for its delay or for the main window to get out of the way.
pub struct Scheduled {
    pub at: f64,
    pub kind: CaptureKind,
    pub settings: TaskSettings,
    pub auto_hide: bool,
    /// The main window was hidden for it.
    pub hidden: bool,
}

/// A picture (or a recording) waiting for the quick task menu or the after-capture window.
#[derive(Clone)]
pub struct PendingImage {
    pub metadata: TaskMetadata,
    pub settings: TaskSettings,
    /// A recording's file (`ShowAfterCaptureWindow(…, filePath)`).
    pub file: Option<PathBuf>,
    pub skip_quick_menu: bool,
}

/// `HotkeyForm`'s repeat limit: when the last system hotkey press was taken (UI seconds).
#[derive(Clone, Copy, Debug, Default)]
pub struct RepeatLimit {
    last: Option<f64>,
}

impl RepeatLimit {
    /// `CheckRepeatLimitTime`: whether a press at `now` is taken, `limit_ms` after the last
    /// one at the earliest; a press taken starts the wait again.
    pub fn allow(&mut self, now: f64, limit_ms: f64) -> bool {
        if limit_ms > 0.0
            && let Some(last) = self.last
            && (now - last) * 1000.0 < limit_ms
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// The task settings a hotkey opened an upload window with (`ExecuteJob` hands each of
/// them `safeTaskSettings`): what that window uploads with when it answers. `None`: the
/// window was opened from a menu, and uploads with the defaults.
#[derive(Default)]
pub struct UploadJobs {
    pub text: Option<TaskSettings>,
    pub url: Option<TaskSettings>,
    pub shorten: Option<TaskSettings>,
    pub drop: Option<TaskSettings>,
}

/// Everything captures need, held by the app state.
pub struct Captures {
    pub source: SharedSource,
    pub mac: Option<Arc<crate::platform::capture::ScreenSource>>,
    pub overlay: Option<RegionOverlay>,
    pub scheduled: Vec<Scheduled>,
    /// A picture is being taken on the background pool.
    pub busy: bool,
    pub hotkeys: HotkeyManager,
    /// The key a hotkey (by its serial) had before another began to be typed for it.
    pub typed_over: Option<(u64, modlight_core::hotkeys::HotkeyInfo)>,
    /// `HotkeyRepeatLimit` between system hotkey presses.
    pub repeat_limit: RepeatLimit,
    /// The settings of the upload windows a hotkey opened.
    pub upload_jobs: UploadJobs,
    pub after_capture: VecDeque<(AfterCapture, PendingImage)>,
    pub quick_menu: Option<(crate::dialogs::quick_task_menu::QuickTaskMenu, PendingImage)>,
    /// Pictures whose quick task menu waits for the one showing to close.
    pub quick_menu_waiting: VecDeque<PendingImage>,
    pub recording: Option<crate::recording_ui::Recording>,
    pub auto_capture: crate::dialogs::auto_capture::AutoCaptureState,
    /// Hotkeys pressed this frame (QA and tests press them through here).
    pub simulated: Vec<usize>,
    /// The main window was hidden for a capture and comes back afterwards.
    pub main_hidden: bool,
    /// The quick task menu's editor.
    /// The screen recording options window (`FFmpegOptionsWindow`).
    pub ffmpeg_window: Option<crate::ffmpeg_window::FFmpegWindow>,
    pub quick_task_editor: Option<crate::dialogs::quick_task_editor::QuickTaskEditor>,
}

impl Captures {
    /// The fake desktop of QA runs: `<profile>/qa-capture` when it holds one, else the
    /// built-in sample.
    pub fn fake_source(profile: &std::path::Path) -> SharedSource {
        Arc::new(
            FakeSource::from_folder(&profile.join("qa-capture")).unwrap_or_else(FakeSource::sample),
        )
    }

    pub fn new(profile: &std::path::Path, qa: bool) -> Captures {
        let (source, mac): (SharedSource, _) = if qa {
            (Captures::fake_source(profile), None)
        } else {
            let mac = crate::platform::capture::ScreenSource::new();
            (mac.clone() as SharedSource, Some(mac))
        };
        Captures {
            source,
            mac,
            overlay: None,
            scheduled: Vec::new(),
            busy: false,
            hotkeys: HotkeyManager::new(Box::new(FakeBackend::default()), Vec::new(), false),
            typed_over: None,
            repeat_limit: RepeatLimit::default(),
            upload_jobs: UploadJobs::default(),
            after_capture: VecDeque::new(),
            quick_menu: None,
            quick_menu_waiting: VecDeque::new(),
            recording: None,
            auto_capture: Default::default(),
            simulated: Vec::new(),
            main_hidden: false,
            ffmpeg_window: None,
            quick_task_editor: None,
        }
    }

    /// Whether a capture or a recording owns the screen right now.
    pub fn active(&self) -> bool {
        self.overlay.is_some() || self.busy || !self.scheduled.is_empty()
    }
}

impl AppState {
    // ------------------------------------------------------------------ hotkeys

    /// Load the hotkeys and, in the real app, register them (`HotkeyManager.UpdateHotkeys`).
    /// QA and headless runs keep a fake registration; nothing is taken from the system.
    pub fn start_hotkeys(&mut self) {
        let system = self.mode == Mode::Normal && !self.env.qa;
        self.start_hotkeys_with(|| -> Box<dyn modlight_core::hotkeys::HotkeyBackend> {
            if system {
                Box::new(crate::platform::hotkeys::SystemHotkeys::new())
            } else {
                Box::new(FakeBackend::default())
            }
        });
    }

    /// `start_hotkeys` with the registration `make` gives. The old registration goes
    /// first: macOS takes one per app (a second Carbon handler is refused), so making the
    /// new one while the old one lived left every hotkey unregistered after each settings
    /// document that came in from sync, an import or a reset.
    pub(crate) fn start_hotkeys_with(
        &mut self,
        make: impl FnOnce() -> Box<dyn modlight_core::hotkeys::HotkeyBackend>,
    ) {
        let list = modlight_core::hotkeys::load(&self.config);
        let disabled = self
            .config
            .get("DisableHotkeys")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.captures.hotkeys =
            HotkeyManager::new(Box::new(FakeBackend::default()), Vec::new(), false);
        self.captures.hotkeys = HotkeyManager::new(make(), list, disabled);
        self.captures.hotkeys.register_all();
        if self.mode == Mode::Normal && !self.captures.hotkeys.failed().is_empty() {
            log::warn!(
                "{} hotkey(s) could not be registered",
                self.captures.hotkeys.failed().len()
            );
        }
    }

    /// Write the hotkeys back (`SettingManager.SaveHotkeysConfigAsync`).
    pub fn save_hotkeys(&mut self) {
        modlight_core::hotkeys::save(&mut self.config, &self.captures.hotkeys.hotkeys);
        self.save_config();
        // A hotkey may watch folders: one removed or reset went on uploading from them,
        // and one changed did so with the settings it had before.
        self.update_watch_folders();
    }

    /// Hotkeys pressed since the last frame, and those QA pressed. Whether any ran.
    pub fn pump_hotkeys(&mut self) -> bool {
        self.end_orphaned_hotkey_capture();
        let mut pressed: Vec<HotkeySettings> = Vec::new();
        if self.mode == Mode::Normal && !self.env.qa {
            let ids = crate::platform::hotkeys::SystemHotkeys::pressed();
            pressed = self.system_hotkeys_pressed(ids);
        }
        for index in std::mem::take(&mut self.captures.simulated) {
            if !self.captures.hotkeys.ignore
                && let Some(hotkey) = self.captures.hotkeys.hotkeys.get(index)
            {
                pressed.push(hotkey.clone());
            }
        }
        let any = !pressed.is_empty();
        for hotkey in pressed {
            let defaults = self
                .config
                .get("DefaultTaskSettings")
                .cloned()
                .unwrap_or_default();
            let settings = hotkey.task_settings(&defaults);
            self.execute_job(hotkey.job(), settings);
        }
        any
    }

    /// The hotkeys the system's presses stand for (`HotkeyForm.WndProc` and
    /// `HotkeyManager`'s handler): a press closer than `HotkeyRepeatLimit` milliseconds
    /// (500 unless set, never under 200) to the last press taken is dropped, whichever
    /// key it was (`CheckRepeatLimitTime`), so a key pressed twice in a hurry starts one
    /// capture, not a second one over the first; then the full-screen rule.
    pub(crate) fn system_hotkeys_pressed(&mut self, ids: Vec<u32>) -> Vec<HotkeySettings> {
        let limit = self
            .config
            .get("HotkeyRepeatLimit")
            .and_then(|v| v.as_f64())
            .unwrap_or(500.0)
            .max(200.0);
        let mut pressed = Vec::new();
        for id in ids {
            if self.captures.hotkeys.is_held_escape(id) {
                crate::scrolling::stop(self);
                continue;
            }
            if !self.captures.repeat_limit.allow(self.time, limit) {
                continue;
            }
            // `DisableHotkeysOnFullscreen`.
            let fullscreen_block = self
                .config
                .get("DisableHotkeysOnFullscreen")
                .and_then(|v| v.as_bool())
                == Some(true)
                && crate::platform::system::active_window_fullscreen();
            if fullscreen_block {
                continue;
            }
            if let Some(hotkey) = self.captures.hotkeys.triggered(id) {
                pressed.push(hotkey.clone());
            }
        }
        pressed
    }

    /// `TaskHelpers.ToggleHotkeys` with the default task settings.
    pub fn toggle_hotkeys(&mut self) {
        let settings = self.default_task_settings();
        self.toggle_hotkeys_with(&settings);
    }

    /// `TaskHelpers.ToggleHotkeys(taskSettings)`: the sound and the notice follow the
    /// task's settings (a "Disable hotkeys" key's own).
    pub fn toggle_hotkeys_with(&mut self, settings: &TaskSettings) {
        let disabled = !self.captures.hotkeys.disabled;
        self.config
            .set("DisableHotkeys", serde_json::json!(disabled));
        self.captures.hotkeys.toggle(disabled);
        self.save_config();
        if settings.general_settings.play_sound_after_action {
            self.play_task_sound(NotificationSound::ActionCompleted, settings);
        }
        if settings
            .general_settings
            .show_toast_notification_after_task_completed
        {
            let text = if disabled {
                t(s::TaskHelpers_ToggleHotkeys_Hotkeys_disabled_)
            } else {
                t(s::TaskHelpers_ToggleHotkeys_Hotkeys_enabled_)
            };
            self.show_notification_tip(text, "Modlight", None);
        }
    }

    /// `TaskHelpers.ExecuteJob`.
    pub fn execute_job(&mut self, job: HotkeyType, settings: TaskSettings) {
        log::info!("Executing: {}", job.text());
        use HotkeyType::*;
        match job {
            None => {}
            FileUpload => self.pick_and_upload_with(Option::None, settings),
            FolderUpload => self.pick_folder_and_upload_with(settings),
            ClipboardUpload => self.clipboard_upload(settings),
            ClipboardUploadWithContentViewer => self.open_clipboard_viewer(settings, false),
            // The windows keep the hotkey's settings for their answer (`safeTaskSettings`);
            // one already open from a menu stays as it is.
            UploadText => {
                let opens = self.uploads.windows.text_upload.is_none();
                self.open_text_upload();
                if opens && self.uploads.windows.text_upload.is_some() {
                    self.captures.upload_jobs.text = Some(settings);
                }
            }
            UploadURL => {
                let opens = self.uploads.windows.url_upload.is_none();
                self.open_url_upload();
                if opens && self.uploads.windows.url_upload.is_some() {
                    self.captures.upload_jobs.url = Some(settings);
                }
            }
            DragDropUpload => {
                self.open_drop_window();
                self.captures.upload_jobs.drop = Some(settings);
            }
            ShortenURL => {
                let opens = self.uploads.windows.shorten_url.is_none();
                self.open_shorten_url();
                if opens && let Some(window) = self.uploads.windows.shorten_url.as_mut() {
                    if settings.targets_modlight_only() {
                        window.custom = Option::None;
                    }
                    self.captures.upload_jobs.shorten = Some(settings);
                }
            }
            StopUploads => self.uploads.tasks.stop_all(&self.uploads.ctx),
            PrintScreen => self.capture_with(CaptureKind::Fullscreen, settings, false),
            ActiveWindow => self.capture_with(CaptureKind::ActiveWindow, settings, false),
            ActiveMonitor => self.capture_with(CaptureKind::ActiveMonitor, settings, false),
            RectangleRegion => {
                self.capture_with(CaptureKind::Region(RegionKind::Default), settings, false)
            }
            RectangleLight => {
                self.capture_with(CaptureKind::Region(RegionKind::Light), settings, false)
            }
            RectangleTransparent => self.capture_with(
                CaptureKind::Region(RegionKind::Transparent),
                settings,
                false,
            ),
            CustomRegion => self.capture_with(CaptureKind::CustomRegion, settings, false),
            CustomWindow => self.capture_with(CaptureKind::CustomWindow, settings, false),
            LastRegion => self.capture_with(CaptureKind::LastRegion, settings, false),
            ScrollingCapture => self.open_scrolling_capture(settings),
            AutoCapture => self.open_auto_capture(settings),
            StartAutoCapture => self.start_auto_capture(settings),
            StopAutoCapture => self.stop_auto_capture(),
            ScreenRecorder => self.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::Region,
                settings,
            ),
            ScreenRecorderActiveWindow => self.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::ActiveWindow,
                settings,
            ),
            ScreenRecorderCustomRegion => self.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::CustomRegion,
                settings,
            ),
            StartScreenRecorder => self.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::LastRegion,
                settings,
            ),
            ScreenRecorderGIF => self.start_screen_recording(
                ScreenRecordOutput::Gif,
                RecordStartMethod::Region,
                settings,
            ),
            ScreenRecorderGIFActiveWindow => self.start_screen_recording(
                ScreenRecordOutput::Gif,
                RecordStartMethod::ActiveWindow,
                settings,
            ),
            ScreenRecorderGIFCustomRegion => self.start_screen_recording(
                ScreenRecordOutput::Gif,
                RecordStartMethod::CustomRegion,
                settings,
            ),
            StartScreenRecorderGIF => self.start_screen_recording(
                ScreenRecordOutput::Gif,
                RecordStartMethod::LastRegion,
                settings,
            ),
            StopScreenRecording => self.recording_stop(),
            PauseScreenRecording => self.recording_pause(),
            AbortScreenRecording => self.recording_abort(),
            DisableHotkeys => self.toggle_hotkeys_with(&settings),
            OpenMainWindow => self.push(crate::commands::Command::ShowMainWindow),
            OpenScreenshotsFolder => self.open_screenshots_folder(),
            ToggleTrayMenu => self.effects.push(crate::state::Effect::TrayMenu),
            ExitShareX => self.quit_requested = true,
            // `TaskHelpers.OpenImageEditor`. Not upstream: no "choose an image editor"
            // first (`ShowImageEditorSelector`). The legacy editor is not ported, so both of
            // its choices opened this one.
            ImageEditor => self.open_image_editor_window(settings),
            // The tools, pinning and the history windows (phase 5).
            _ => self.run_tool_job(job, settings),
        }
    }

    // ------------------------------------------------------------------ captures

    /// `CaptureBase.Capture(autoHideForm)` with the default task settings.
    pub fn capture(&mut self, kind: CaptureKind, auto_hide: bool) {
        let settings = self.default_task_settings();
        self.capture_with(kind, settings, auto_hide);
    }

    /// `CaptureBase.Capture(taskSettings, autoHideForm)`.
    pub fn capture_with(&mut self, kind: CaptureKind, settings: TaskSettings, auto_hide: bool) {
        if self.captures.overlay.is_some() {
            return;
        }
        if settings.general_settings.toast_window_auto_hide {
            self.windows.set_notice(None);
        }
        let delay = settings.capture_settings.screenshot_delay.max(0.0);
        self.captures.scheduled.push(Scheduled {
            at: self.time + delay,
            kind,
            settings,
            auto_hide: auto_hide && self.mode == Mode::Normal,
            hidden: false,
        });
    }

    /// Run what is due: delays, the main window out of the way, the picture.
    pub fn tick_captures(&mut self, ctx: &egui::Context) {
        if let Some(mac) = &self.captures.mac {
            // AppKit's display names and visible frames are main-thread only.
            if !self.captures.scheduled.is_empty() {
                mac.refresh_on_main_thread();
            }
        }
        let now = self.time;
        let mut due = Vec::new();
        let mut index = 0;
        // While an overlay holds the screen a capture that comes due waits for it to
        // close: taken now, its picture would be of the overlay, and a region kind would
        // put its own overlay in the place of the open one (upstream opens a second one).
        while index < self.captures.scheduled.len() {
            if self.captures.scheduled[index].at <= now
                && !self.captures.busy
                && self.captures.overlay.is_none()
            {
                due.push(self.captures.scheduled.remove(index));
            } else {
                index += 1;
            }
        }
        // Back when the next one comes due. Not looking twenty times a second until then:
        // with a delay of ten seconds that was two hundred frames for nothing.
        let next = self.captures.scheduled.iter().map(|item| item.at - now);
        if let Some(wait) = next.reduce(f64::min) {
            // One that is due already waits for the capture under way.
            let wait = if wait > 0.0 { wait.min(3600.0) } else { 0.05 };
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
        for mut item in due {
            if item.auto_hide && !item.hidden && !self.captures.main_hidden {
                // `Program.MainForm.Hide()` and 250 ms for it to go.
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.captures.main_hidden = true;
                item.hidden = true;
                item.at = now + 0.25;
                self.captures.scheduled.push(item);
                ctx.request_repaint_after(std::time::Duration::from_millis(260));
                continue;
            }
            self.take_capture(item);
        }
        if self
            .captures
            .overlay
            .as_mut()
            .is_some_and(|o| o.take_paste())
        {
            let picture = self.clipboard_picture().map(|(picture, ..)| picture);
            if let Some(overlay) = self.captures.overlay.as_mut() {
                overlay.paste(picture);
            }
        }
        if let Some(overlay) = self.captures.overlay.as_mut() {
            overlay.tick(now);
            if overlay.session.is_closed() {
                let overlay = self.captures.overlay.take().unwrap();
                self.overlay_closed(overlay, ctx);
            }
        }
        if self.captures.main_hidden
            && !self.captures.busy
            && self.captures.overlay.is_none()
            && self.captures.scheduled.is_empty()
        {
            self.captures.main_hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        self.tick_auto_capture(ctx);
        self.tick_recording(ctx);
        // A hotkey's settings go with its upload window: none once the window is gone.
        let windows = &self.uploads.windows;
        let jobs = &mut self.captures.upload_jobs;
        if windows.text_upload.is_none() {
            jobs.text = None;
        }
        if windows.url_upload.is_none() {
            jobs.url = None;
        }
        if windows.shorten_url.is_none() {
            jobs.shorten = None;
        }
        if windows.drop_window.is_none() {
            jobs.drop = None;
        }
        // Files Finder handed to "Upload with Modlight".
        let files = crate::platform::integration::take_service_files();
        if !files.is_empty() {
            let settings = self.default_task_settings();
            self.upload_files_with(files, settings);
        }
        #[cfg(not(windows))]
        {
            self.edit_pictures(crate::platform::integration::take_service_pictures());
            self.open_files(crate::platform::open::take());
        }
    }

    fn take_capture(&mut self, item: Scheduled) {
        self.captures.busy = true;
        let source = self.captures.source.clone();
        let Scheduled { kind, settings, .. } = item;
        self.rt.spawn_blocking(move || {
            let step = capture::capture(kind, &settings, source.as_ref());
            move |state: &mut AppState, _ctx: &egui::Context| {
                state.captures.busy = false;
                state.capture_step(step, settings);
            }
        });
    }

    fn capture_step(&mut self, step: CaptureStep, settings: TaskSettings) {
        match step {
            CaptureStep::Done(captured) => self.after_capture(captured, settings),
            CaptureStep::Region(request) => {
                let mut session = RegionSession::new(request);
                session.render_scale = session.request.scale;
                let mut overlay =
                    RegionOverlay::new(session, OverlayPurpose::Capture, settings, self.time);
                overlay.enable_workspace(self.editor_options());
                self.captures.overlay = Some(overlay);
            }
            CaptureStep::Message(text) => self.uploads.windows.messages.push_back(MessageBox::new(
                "Modlight",
                &text,
                MessageIcon::Information,
            )),
            CaptureStep::Nothing(error) => self.capture_failed(error),
        }
    }

    /// A capture that took nothing: a refusal is said out loud, anything else is logged.
    pub(crate) fn capture_failed(&mut self, error: Option<CaptureError>) {
        match error {
            Some(CaptureError::NotPermitted) => self.screen_recording_refused(),
            Some(other) => log::warn!("Capture failed: {other}"),
            None => {}
        }
    }

    /// macOS refused the screen's pixels: the Screen Recording permission is off (after
    /// each rebuild of an ad hoc signed app, too). Say how to turn it on and offer to
    /// open that place in System Settings; with another question open, say it in a
    /// message box instead.
    pub(crate) fn screen_recording_refused(&mut self) {
        use modlight_core::l10n::mac;
        log::warn!("Capture: {}", CaptureError::NotPermitted);
        let title = t(mac::ScreenRecordingTitle);
        let denied = t(mac::ScreenRecordingDenied);
        use crate::dialogs::confirm::{Confirm, ConfirmAction};
        match &self.windows.confirm {
            None => {
                self.ask_confirm(Confirm::new(
                    title,
                    &format!("{denied}\n\n{}", t(mac::ScreenRecordingOpenSettings)),
                    ConfirmAction::OpenScreenRecordingSettings,
                ));
            }
            // Already asked: one question is enough however often the capture is tried.
            Some(open) if open.action == ConfirmAction::OpenScreenRecordingSettings => {}
            Some(_) => {
                if !self
                    .uploads
                    .windows
                    .messages
                    .iter()
                    .any(|m| m.text == denied)
                {
                    self.uploads.windows.messages.push_back(MessageBox::new(
                        &format!("Modlight - {title}"),
                        denied,
                        MessageIcon::Warning,
                    ));
                }
            }
        }
    }

    fn overlay_closed(&mut self, mut overlay: RegionOverlay, ctx: &egui::Context) {
        // The annotations drawn on the desktop go with the picture (`GetSnapshot`).
        let annotated = overlay.annotated_image();
        // The tools worked on a copy of the editor's options; upstream's work on the options
        // themselves, so what was chosen here stays for the next capture and the editor.
        if let Some(workspace) = &overlay.workspace {
            let options = &workspace.editor.options;
            if options.to_value() != self.editor_options().to_value() {
                self.store_editor_options(options);
            }
        }
        let RegionOverlay {
            mut session,
            purpose,
            settings,
            ..
        } = overlay;
        let modified = annotated.is_some();
        if let Some(image) = annotated {
            session.request.image = Some(image);
        }
        let Some(outcome) = session.outcome.clone() else {
            return;
        };
        if matches!(purpose, OverlayPurpose::Capture) && session.request.kind == RegionKind::Default
        {
            self.remember_magnifier(&session, &settings);
        }
        match purpose {
            OverlayPurpose::Capture => {
                if session.request.kind == RegionKind::Transparent {
                    // The area is taken after the overlay has gone.
                    if let RegionOutcome::Completed { .. } = outcome {
                        self.captures.busy = true;
                        let source = self.captures.source.clone();
                        let request = session.request.clone();
                        self.rt.spawn_blocking(move || {
                            std::thread::sleep(std::time::Duration::from_millis(100));
                            let captured =
                                capture::finish_region(&request, &outcome, source.as_ref(), false);
                            move |state: &mut AppState, _ctx: &egui::Context| {
                                state.captures.busy = false;
                                match captured {
                                    Ok(captured) => state.after_capture(captured, settings),
                                    Err(error) => state.capture_failed(Some(error)),
                                }
                            }
                        });
                    }
                } else if let Ok(captured) = capture::finish_region(
                    &session.request,
                    &outcome,
                    self.captures.source.as_ref(),
                    modified,
                ) {
                    self.after_capture(captured, settings);
                }
            }
            OverlayPurpose::Tool(target) => {
                // A tool's picture: the area as the overlay left it, with where it was.
                // No capture: "Last region" keeps repeating the last capture's area.
                let picture = match &outcome {
                    RegionOutcome::Completed { screen_rect, .. } => capture::region_picture(
                        &session.request,
                        &outcome,
                        self.captures.source.as_ref(),
                    )
                    .ok()
                    .map(|image| (Arc::new(image), *screen_rect)),
                    _ => None,
                };
                self.tool_region_closed(target, picture);
            }
            OverlayPurpose::AutoCaptureRegion => {
                if let RegionOutcome::Completed { screen_rect, .. } = outcome {
                    self.auto_capture_region_chosen(screen_rect);
                }
            }
            OverlayPurpose::CustomRegion(target) => {
                if let RegionOutcome::Completed { screen_rect, .. } = outcome {
                    self.set_task_member(
                        target,
                        &["CaptureSettings", "CaptureCustomRegion"],
                        serde_json::json!(screen_rect.to_text()),
                    );
                }
            }
            OverlayPurpose::ScrollingRegion => {
                if let RegionOutcome::Completed {
                    screen_rect,
                    window,
                    ..
                } = outcome
                {
                    crate::scrolling::region_chosen(self, screen_rect, window);
                } else {
                    crate::scrolling::selection_cancelled(self);
                }
            }
            OverlayPurpose::Recording(output) => {
                if let RegionOutcome::Completed {
                    screen_rect,
                    window,
                    ..
                } = outcome
                {
                    let mut metadata = TaskMetadata::default();
                    if let Some(window) = window {
                        metadata.window_title = Some(window.title);
                        metadata.process_name = Some(window.process_name);
                    }
                    self.begin_recording(output, screen_rect, metadata, settings, true, ctx);
                }
            }
        }
    }

    /// The region capture's options are upstream's `CaptureSettingsReference
    /// .SurfaceOptions` itself, so the magnifier's zoom (the wheel, normalized to the
    /// display) and the magnifier the wheel showed stay for the next capture, in the
    /// defaults or the hotkey's own capture settings.
    fn remember_magnifier(&mut self, session: &RegionSession, settings: &TaskSettings) {
        let options = &session.request.options;
        if session.magnifier_pixel_count == options.magnifier_pixel_count
            && session.show_magnifier == options.show_magnifier
        {
            return;
        }
        let home = crate::tools::jobs::OptionsHome::of_capture(settings);
        // Merged into `SurfaceOptions`, its other members untouched.
        self.save_task_member(
            &home,
            &["CaptureSettings", "SurfaceOptions"],
            &serde_json::json!({
                "MagnifierPixelCount": session.magnifier_pixel_count,
                "ShowMagnifier": session.show_magnifier,
            }),
        );
    }

    /// `CaptureBase.AfterCapture`.
    pub fn after_capture(&mut self, captured: Captured, settings: TaskSettings) {
        if captured.metadata.image.is_none() {
            return;
        }
        if captured.kind.is_region() {
            // Not upstream: "Last region" repeats this area after a restart too.
            let last = capture::last_region().to_value();
            self.config.set(capture::LastRegion::MEMBER, last);
            self.config_dirty = true;
        }
        self.play_task_sound(NotificationSound::Capture, &settings);
        let settings = capture::after_capture_settings(&captured, &settings);
        self.run_image_task(PendingImage {
            metadata: TaskMetadata {
                captured: true,
                ..captured.metadata
            },
            settings,
            file: None,
            skip_quick_menu: false,
        });
    }

    /// `UploadManager.RunImageTask` with the quick task menu and the after-capture window.
    pub fn run_image_task(&mut self, pending: PendingImage) {
        let job = pending.settings.after_capture_job;
        if !pending.skip_quick_menu
            && job.has(AfterCaptureTasks::ShowQuickTaskMenu)
            && pending.file.is_none()
        {
            if self.captures.quick_menu.is_some() {
                // Upstream opens a menu per picture; here one shows at a time and the
                // next waits for it, instead of taking its place (and its picture).
                self.captures.quick_menu_waiting.push_back(pending);
                return;
            }
            let menu = crate::dialogs::quick_task_menu::QuickTaskMenu::new(&self.config);
            self.captures.quick_menu = Some((menu, pending));
            return;
        }
        if job.has(AfterCaptureTasks::ShowAfterCaptureWindow) {
            let window = AfterCapture::new(
                self.uploads.window_key(),
                &pending.settings,
                &pending.metadata,
                pending.file.as_deref(),
                &self.uploads.ctx,
            );
            self.captures.after_capture.push_back((window, pending));
            return;
        }
        self.start_image_task(pending, None);
    }

    fn start_image_task(&mut self, pending: PendingImage, custom_name: Option<String>) {
        let ctx = self.uploads.ctx.clone();
        // Not upstream: a slash typed into the name is a part of it ("Invoice 12/2026"),
        // not a folder to make or a way out of the screenshots folder.
        let custom_name = custom_name
            .map(|name| modlight_core::names::file_helpers::sanitize_file_name_with(&name, "_"));
        match pending.file {
            Some(path) => {
                // `FinishRecording`: a new name renames the file first.
                let path = self.recording_file_named(path, custom_name.as_deref());
                if let Some(task) = WorkerTask::file_job(
                    &path,
                    pending.metadata,
                    pending.settings,
                    custom_name.as_deref(),
                    &ctx,
                ) {
                    self.uploads.tasks.start(task, &ctx);
                }
            }
            None => {
                let task = WorkerTask::image_upload(
                    pending.metadata,
                    pending.settings,
                    custom_name.as_deref(),
                    &ctx,
                );
                self.uploads.tasks.start(task, &ctx);
            }
        }
    }

    /// The after-capture window answered.
    pub fn after_capture_finished(&mut self, key: u64, outcome: AfterCaptureOutcome) {
        let Some(index) = self
            .captures
            .after_capture
            .iter()
            .position(|(w, _)| w.key == key)
        else {
            return;
        };
        if let AfterCaptureOutcome::Picture(asked) = outcome {
            let (window, pending) = &self.captures.after_capture[index];
            let (picture, scale) = (window.image.clone(), pending.metadata.scale);
            let covers = pending.settings.image_settings.cover_private_data;
            return match (asked, picture) {
                (OnPicture::Copy, Some(picture)) if covers && pending.metadata.captured => {
                    self.copy_covered(picture, scale);
                }
                (asked, picture) => self.on_picture(asked, picture, scale),
            };
        }
        let (_, mut pending) = self.captures.after_capture.remove(index).unwrap();
        match outcome {
            AfterCaptureOutcome::Continue {
                settings,
                file_name,
            } => {
                pending.settings = *settings;
                self.start_image_task(pending, Some(file_name));
            }
            AfterCaptureOutcome::Picture(_) | AfterCaptureOutcome::Cancel => {}
        }
    }

    /// The quick task menu answered (`TaskInfoSelected`).
    pub fn quick_menu_finished(
        &mut self,
        choice: Option<
            Option<(
                AfterCaptureTasks,
                modlight_core::tasks::settings::AfterUploadTasks,
            )>,
        >,
    ) {
        let Some((_, mut pending)) = self.captures.quick_menu.take() else {
            return;
        };
        match choice {
            // Closed without a choice: nothing happens, as upstream's menu closing does.
            None => {}
            // "Continue": the task as it was.
            Some(None) => {
                pending.skip_quick_menu = true;
                self.run_image_task(pending);
            }
            Some(Some((after_capture, after_upload))) => {
                pending.settings.after_capture_job = after_capture;
                pending.settings.after_upload_job = after_upload;
                pending.skip_quick_menu = true;
                self.run_image_task(pending);
            }
        }
        // The next picture's menu, if one waits.
        if self.captures.quick_menu.is_none()
            && let Some(next) = self.captures.quick_menu_waiting.pop_front()
        {
            self.run_image_task(next);
        }
    }

    /// `TaskHelpers.PlayNotificationSoundAsync` for the window's own events.
    pub fn play_task_sound(&mut self, sound: NotificationSound, settings: &TaskSettings) {
        let general = &settings.general_settings;
        let (wanted, custom, path) = match sound {
            NotificationSound::Capture => (
                general.play_sound_after_capture,
                general.use_custom_capture_sound,
                general.custom_capture_sound_path.clone(),
            ),
            NotificationSound::TaskCompleted => (
                general.play_sound_after_upload,
                general.use_custom_task_completed_sound,
                general.custom_task_completed_sound_path.clone(),
            ),
            NotificationSound::ActionCompleted => (
                general.play_sound_after_action,
                general.use_custom_action_completed_sound,
                general.custom_action_completed_sound_path.clone(),
            ),
            NotificationSound::Error => (
                true,
                general.use_custom_error_sound,
                general.custom_error_sound_path.clone(),
            ),
        };
        if wanted {
            let custom = custom.then_some(path).flatten().filter(|p| !p.is_empty());
            self.effects.push(Effect::PlaySound(sound, custom));
        }
    }

    /// `QuickTaskMenuEditorIntegration.Show`.
    pub fn open_quick_task_menu_editor(&mut self) {
        if self.captures.quick_task_editor.is_some() {
            self.bring_forward("quick-task-editor");
        } else {
            let presets = crate::dialogs::quick_task_menu::QuickTaskInfo::presets(&self.config);
            self.captures.quick_task_editor = Some(
                crate::dialogs::quick_task_editor::QuickTaskEditor::new(presets),
            );
        }
    }

    /// Save what the editor changed (`SettingManager.SaveApplicationConfigAsync`).
    pub fn save_quick_task_presets(&mut self) {
        if let Some(editor) = self.captures.quick_task_editor.as_mut()
            && editor.dirty
        {
            editor.dirty = false;
            let value = editor.to_value();
            self.config.set("QuickTaskPresets", value);
            self.save_config();
        }
    }

    /// The default task settings' capture delay (`SetAvaloniaScreenshotDelay`).
    pub fn set_screenshot_delay(&mut self, seconds: f64) {
        self.set_default_capture_member("ScreenshotDelay", serde_json::json!(seconds));
    }

    /// `ShowCursor` of the default task settings.
    pub fn toggle_show_cursor(&mut self) {
        let current = self.default_task_settings().capture_settings.show_cursor;
        self.set_default_capture_member("ShowCursor", serde_json::json!(!current));
    }

    fn set_default_capture_member(&mut self, member: &str, value: serde_json::Value) {
        let mut defaults = self
            .config
            .get("DefaultTaskSettings")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let capture = defaults
            .entry("CaptureSettings")
            .or_insert_with(|| serde_json::json!({}));
        if !capture.is_object() {
            *capture = serde_json::json!({});
        }
        capture[member] = value;
        self.config
            .set("DefaultTaskSettings", serde_json::Value::Object(defaults));
        self.save_config();
    }

    /// `Settings.ScreenRecordRegion`.
    pub fn screen_record_region(&self) -> IRect {
        self.config
            .get("ScreenRecordRegion")
            .and_then(IRect::parse_value)
            .unwrap_or_default()
    }

    pub fn set_screen_record_region(&mut self, rect: IRect) {
        self.config
            .set("ScreenRecordRegion", serde_json::json!(rect.to_text()));
        self.config_dirty = true;
    }

    /// The tray and the capture menu's monitor list: "1. 1440x900", the size in pixels
    /// where the platform gives them (Windows, as upstream's `BuildMonitorMenu`), else in
    /// points (a Mac).
    pub fn monitor_entries(&self) -> Vec<(String, IRect, bool)> {
        self.captures
            .source
            .screens()
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (width, height) = s.pixel_size.unwrap_or((s.bounds.width, s.bounds.height));
                (format!("{}. {width}x{height}", i + 1), s.bounds, i == 0)
            })
            .collect()
    }

    /// The window list for the capture menu: titles cut to 50 characters, the last three
    /// of them dots (`Truncate(50, "...")`).
    pub fn window_entries(&self) -> Vec<(String, modlight_core::capture::source::WindowInfo)> {
        self.captures
            .source
            .windows()
            .into_iter()
            .map(|w| {
                let mut title = if w.title.is_empty() {
                    w.process_name.clone()
                } else {
                    w.title.clone()
                };
                if title.chars().count() > 50 {
                    title = title.chars().take(47).collect::<String>() + "...";
                }
                (title, w)
            })
            .collect()
    }

    /// `ScreenshotDelay0S` with the current delay, "0.#".
    pub fn screenshot_delay_text(&self) -> String {
        let delay = self
            .default_task_settings()
            .capture_settings
            .screenshot_delay;
        let text = if delay.fract().abs() < 1e-9 {
            format!("{}", delay as i64)
        } else {
            modlight_core::culture::Culture::current().fixed(delay, 1)
        };
        format(t(s::ScreenshotDelay0S), &[Arg::from(text)])
    }
}

// ---------------------------------------------------------------------- auto capture

impl AppState {
    fn auto_capture_region(&self) -> IRect {
        self.config
            .get("AutoCaptureRegion")
            .and_then(IRect::parse_value)
            .unwrap_or_default()
    }

    /// What the auto-capture window shows (`Program.Settings.AutoCapture*`).
    pub fn auto_capture_view(&self) -> crate::dialogs::auto_capture::AutoCaptureView {
        crate::dialogs::auto_capture::AutoCaptureView {
            region: self.auto_capture_region(),
            repeat_time: self
                .config
                .get("AutoCaptureRepeatTime")
                .and_then(|v| v.as_f64())
                .unwrap_or(60.0),
            minimize: self
                .config
                .get("AutoCaptureMinimizeToTray")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            wait_uploads: self
                .config
                .get("AutoCaptureWaitUpload")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
        }
    }

    /// `AutoCaptureWindowIntegration.Show`.
    pub fn open_auto_capture(&mut self, settings: TaskSettings) {
        let region = self.auto_capture_region();
        self.bring_forward("auto-capture");
        let auto = &mut self.captures.auto_capture;
        auto.settings = Some(settings);
        auto.window_open = true;
        auto.hidden = false;
        if auto.custom_region.is_empty() {
            auto.custom_region = region;
        }
    }

    /// `AutoCaptureWindowIntegration.Start`.
    pub fn start_auto_capture(&mut self, settings: TaskSettings) {
        if self.captures.auto_capture.running {
            return;
        }
        self.open_auto_capture(settings);
        self.auto_capture_execute();
    }

    /// `AutoCaptureWindowIntegration.Stop`.
    pub fn stop_auto_capture(&mut self) {
        if self.captures.auto_capture.running {
            self.auto_capture_execute();
        }
    }

    /// `Execute`: start or stop.
    pub fn auto_capture_execute(&mut self) {
        let view = self.auto_capture_view();
        let now = self.time;
        let auto = &mut self.captures.auto_capture;
        if auto.running {
            auto.running = false;
            auto.count = 0;
            return;
        }
        if view.region.is_empty() {
            return;
        }
        auto.running = true;
        auto.delay = view.repeat_time.max(1.0);
        auto.wait_uploads = view.wait_uploads;
        // The first shot comes after one second, as the timer's first interval.
        auto.waited_from = now;
        auto.next_at = now + 1.0;
        if view.minimize {
            auto.hidden = true;
        }
    }

    /// `RegionCaptureTasks.GetRectangleRegion` for the task settings' `Select region...`,
    /// with the region options of the settings being edited.
    pub fn select_custom_region(&mut self, target: crate::task_pages::TaskTarget) {
        if self.captures.overlay.is_some() || self.captures.busy {
            return;
        }
        let settings = self.task_settings_of(target);
        let source = self.captures.source.clone();
        self.captures.busy = true;
        self.rt.spawn_blocking(move || {
            let request = capture::region_request(RegionKind::Default, &settings, source.as_ref());
            move |state: &mut AppState, _ctx: &egui::Context| {
                state.captures.busy = false;
                let mut request = match request {
                    Ok(request) => request,
                    Err(error) => return state.capture_failed(Some(error)),
                };
                request.enable_annotations = false;
                let session = RegionSession::new(request);
                state.captures.overlay = Some(RegionOverlay::new(
                    session,
                    OverlayPurpose::CustomRegion(target),
                    settings,
                    state.time,
                ));
            }
        });
    }

    pub fn auto_capture_action(&mut self, action: crate::dialogs::auto_capture::AutoCaptureAction) {
        use crate::dialogs::auto_capture::AutoCaptureAction as A;
        match action {
            A::Execute => self.auto_capture_execute(),
            // The screen is another capture's (an overlay open or being prepared).
            A::SelectRegion if self.captures.overlay.is_some() || self.captures.busy => {}
            A::SelectRegion => {
                let settings = self
                    .captures
                    .auto_capture
                    .settings
                    .clone()
                    .unwrap_or_else(|| self.default_task_settings());
                let source = self.captures.source.clone();
                self.captures.busy = true;
                self.rt.spawn_blocking(move || {
                    let request =
                        capture::region_request(RegionKind::Default, &settings, source.as_ref());
                    move |state: &mut AppState, _ctx: &egui::Context| {
                        state.captures.busy = false;
                        let mut request = match request {
                            Ok(request) => request,
                            Err(error) => return state.capture_failed(Some(error)),
                        };
                        request.enable_annotations = false;
                        let session = RegionSession::new(request);
                        state.captures.overlay = Some(RegionOverlay::new(
                            session,
                            OverlayPurpose::AutoCaptureRegion,
                            settings,
                            state.time,
                        ));
                    }
                });
            }
            A::Fullscreen => {
                self.captures.auto_capture.custom_region = self.auto_capture_region();
                self.captures.auto_capture.fullscreen = true;
                let bounds = self.captures.source.screen_bounds();
                self.config
                    .set("AutoCaptureRegion", serde_json::json!(bounds.to_text()));
                self.save_config();
            }
            A::CustomRegion => {
                self.captures.auto_capture.fullscreen = false;
                let region = self.captures.auto_capture.custom_region;
                self.config
                    .set("AutoCaptureRegion", serde_json::json!(region.to_text()));
                self.save_config();
            }
            A::RepeatTime(value) => {
                self.config
                    .set("AutoCaptureRepeatTime", serde_json::json!(value));
                self.save_config();
            }
            A::AutoMinimize(value) => {
                self.config
                    .set("AutoCaptureMinimizeToTray", serde_json::json!(value));
                self.save_config();
            }
            A::WaitUploads(value) => {
                self.config
                    .set("AutoCaptureWaitUpload", serde_json::json!(value));
                self.save_config();
            }
        }
    }

    /// The region chosen for the auto capture (`SelectRegion`).
    pub fn auto_capture_region_chosen(&mut self, rect: IRect) {
        self.config
            .set("AutoCaptureRegion", serde_json::json!(rect.to_text()));
        self.captures.auto_capture.custom_region = rect;
        self.save_config();
    }

    /// `OnScreenshotTimerTick` and `TakeScreenshot`.
    pub fn tick_auto_capture(&mut self, ctx: &egui::Context) {
        if !self.captures.auto_capture.running {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let now = self.time;
        // Not upstream: an overlay on the screen would be in the picture, on a Mac too. Closed,
        // its windows have the same moment to go as for a transparent region.
        if self.captures.overlay.is_some() {
            let gone = now + 0.1;
            self.captures.auto_capture.next_at = self.captures.auto_capture.next_at.max(gone);
            return;
        }
        if now < self.captures.auto_capture.next_at || self.captures.busy {
            return;
        }
        if self.captures.auto_capture.wait_uploads && self.uploads.tasks.is_busy() {
            self.captures.auto_capture.next_at = now + 1.0;
            return;
        }
        let delay = self.captures.auto_capture.delay;
        self.captures.auto_capture.waited_from = now;
        self.captures.auto_capture.next_at = now + delay;
        let rect = self.auto_capture_region();
        if rect.is_empty() {
            return;
        }
        let mut settings = self
            .captures
            .auto_capture
            .settings
            .clone()
            .unwrap_or_else(|| self.default_task_settings());
        settings.unattended = true;
        settings.after_capture_job = settings
            .after_capture_job
            .remove(AfterCaptureTasks::AnnotateImage);
        settings.general_settings.play_sound_after_upload = false;
        settings.general_settings.play_sound_after_action = false;
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let source = self.captures.source.clone();
        let cursor = settings.capture_settings.show_cursor;
        // Not upstream: without the desktop's icons when captures are taken without them. On
        // Windows they would blink every few seconds: the system hides them for everybody.
        let leave_out = LeaveOut {
            icons: cfg!(not(windows)) && settings.capture_settings.capture_auto_hide_desktop_icons,
            ..LeaveOut::default()
        };
        self.captures.busy = true;
        self.rt.spawn_blocking(move || {
            let picture = source.capture_rect_without(rect, cursor, leave_out);
            let scale = source.scale_for(rect);
            move |state: &mut AppState, _ctx: &egui::Context| {
                state.captures.busy = false;
                let picture = match picture {
                    Ok(picture) => picture,
                    // Not upstream, which counted it as taken: with the permission off it
                    // went on for hours, "42 captures", and there was not one.
                    Err(error) => {
                        if matches!(error, CaptureError::NotPermitted) {
                            state.stop_auto_capture();
                        }
                        state.capture_failed(Some(error));
                        return;
                    }
                };
                if state.captures.auto_capture.running {
                    state.captures.auto_capture.count += 1;
                }
                // `RunImageTask(bitmap, settings, true, true)`: no menu, no window.
                let mut settings = settings;
                settings.after_capture_job = settings
                    .after_capture_job
                    .remove(AfterCaptureTasks::ShowQuickTaskMenu)
                    .remove(AfterCaptureTasks::ShowAfterCaptureWindow);
                state.start_image_task(
                    PendingImage {
                        metadata: TaskMetadata {
                            image: Some(Arc::new(picture)),
                            scale: Some(scale),
                            captured: true,
                            ..TaskMetadata::default()
                        },
                        settings,
                        file: None,
                        skip_quick_menu: true,
                    },
                    None,
                );
            }
        });
    }

    /// Scrolling capture (`TaskHelpers.OpenScrollingCapture`).
    pub fn open_scrolling_capture(&mut self, settings: TaskSettings) {
        crate::scrolling::open(self, settings);
    }
}

// ---------------------------------------------------------------------- menus

/// `MainMenuBuilder.BuildCaptureMenu`. `from_tray`: captures started from the tray do not
/// hide the main window (`autoHide = !_trayMenu`).
pub fn capture_menu(state: &AppState, from_tray: bool) -> Vec<crate::menus::Entry> {
    use crate::commands::Command;
    use crate::menus::{Entry, Toggle};
    use modlight_core::icons;
    let auto_hide = !from_tray;
    let windows: Vec<Entry> = {
        let list = state.window_entries();
        if list.is_empty() {
            vec![Entry::Item {
                label: t(s::MainMenuBuilder_NoWindowsFound).to_string(),
                icon: Some(icons::APP_WINDOW),
                enabled: false,
                toggle: Toggle::None,
                command: None,
            }]
        } else {
            list.into_iter()
                .map(|(title, window)| Entry::Item {
                    label: title,
                    icon: None,
                    enabled: true,
                    toggle: Toggle::None,
                    command: Some(Command::Capture(CaptureKind::Window(window), auto_hide)),
                })
                .collect()
        }
    };
    let monitors: Vec<Entry> = state
        .monitor_entries()
        .into_iter()
        .map(|(label, bounds, first)| {
            Entry::item(
                label,
                if first {
                    icons::MONITOR
                } else {
                    icons::MONITOR_UP
                },
                Command::Capture(CaptureKind::Monitor(bounds), auto_hide),
            )
        })
        .collect();
    let settings = state.default_task_settings();
    let current = settings.capture_settings.screenshot_delay;
    let culture = modlight_core::culture::Culture::current();
    let delays: Vec<Entry> = (0..6)
        .map(|delay| Entry::Item {
            label: format(
                t(s::ScreenshotDelay0S),
                &[Arg::from(culture.general(delay as f64))],
            ),
            icon: Some(if delay == 0 {
                icons::TIMER_OFF
            } else {
                icons::TIMER
            }),
            enabled: true,
            toggle: Toggle::Radio((current - delay as f64).abs() < 0.01),
            command: Some(Command::SetScreenshotDelay(delay)),
        })
        .collect();
    vec![
        Entry::item(
            t(s::MainMenuBuilder_Fullscreen),
            icons::MAXIMIZE,
            Command::Capture(CaptureKind::Fullscreen, auto_hide),
        ),
        Entry::submenu(
            t(s::MainMenuBuilder_Window),
            icons::APP_WINDOW,
            true,
            windows,
        ),
        Entry::submenu(
            t(s::MainMenuBuilder_Monitor),
            icons::MONITOR,
            true,
            monitors,
        ),
        Entry::item(
            t(s::MainMenuBuilder_Region),
            icons::SCAN,
            Command::Capture(CaptureKind::Region(RegionKind::Default), auto_hide),
        ),
        Entry::item(
            t(s::MainMenuBuilder_RegionLight),
            icons::SQUARE,
            Command::Capture(CaptureKind::Region(RegionKind::Light), auto_hide),
        ),
        Entry::item(
            t(s::MainMenuBuilder_RegionTransparent),
            icons::SQUARE_DASHED,
            Command::Capture(CaptureKind::Region(RegionKind::Transparent), auto_hide),
        ),
        Entry::item(
            t(s::MainMenuBuilder_LastRegion),
            icons::LAYERS,
            Command::Capture(CaptureKind::LastRegion, auto_hide),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ScreenRecording),
            icons::VIDEO,
            Command::StartRecording(ScreenRecordOutput::FFmpeg, RecordStartMethod::Region),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ScreenRecordingGif),
            icons::FILM,
            Command::StartRecording(ScreenRecordOutput::Gif, RecordStartMethod::Region),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ScrollingCapture),
            icons::SCROLL_TEXT,
            Command::OpenScrollingCapture,
        ),
        Entry::item(
            t(s::MainMenuBuilder_AutoCapture),
            icons::CLOCK,
            Command::OpenAutoCapture,
        ),
        Entry::Separator,
        Entry::check(
            t(s::MainMenuBuilder_ShowCursor),
            icons::MOUSE_POINTER_2,
            settings.capture_settings.show_cursor,
            Command::ToggleShowCursor,
        ),
        Entry::submenu(state.screenshot_delay_text(), icons::TIMER, true, delays),
    ]
}

/// `MainMenuBuilder.BuildToolsMenu`: every tool; those of later phases say so when
/// picked.
pub fn tools_menu() -> Vec<crate::menus::Entry> {
    use crate::commands::Command;
    use crate::menus::Entry;
    use modlight_core::icons;
    let job = |job: HotkeyType| Command::RunJob(job);
    vec![
        Entry::item(
            t(s::MainMenuBuilder_ColorPicker),
            icons::PALETTE,
            job(HotkeyType::ColorPicker),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ScreenColorPicker),
            icons::PIPETTE,
            job(HotkeyType::ScreenColorPicker),
        ),
        Entry::item(
            t(s::MainMenuBuilder_PinToScreenDialog),
            icons::PIN,
            job(HotkeyType::PinToScreen),
        ),
        Entry::Separator,
        Entry::item(
            t(s::MainMenuBuilder_ImageEditor),
            icons::IMAGE,
            job(HotkeyType::ImageEditor),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ImageEffects),
            icons::WAND_SPARKLES,
            job(HotkeyType::ImageEffects),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ImageViewer),
            icons::EYE,
            job(HotkeyType::ImageViewer),
        ),
        Entry::item(
            t(s::MainMenuBuilder_BackgroundRemover),
            icons::ERASER,
            job(HotkeyType::BackgroundRemover),
        ),
        Entry::item(
            t(s::MainMenuBuilder_ImageCombiner),
            icons::COMBINE,
            job(HotkeyType::ImageCombiner),
        ),
        Entry::Separator,
        Entry::item(
            t(s::MainMenuBuilder_VideoConverter),
            icons::FILE_VIDEO,
            job(HotkeyType::VideoConverter),
        ),
        Entry::Separator,
        Entry::item(
            t(s::MainMenuBuilder_OCR),
            icons::SCAN_TEXT,
            job(HotkeyType::OCR),
        ),
        Entry::item(
            t(s::MainMenuBuilder_QRCode),
            icons::QR_CODE,
            job(HotkeyType::QRCode),
        ),
        Entry::item(
            t(s::MainMenuBuilder_Metadata),
            icons::TAGS,
            job(HotkeyType::Metadata),
        ),
    ]
}

/// `HotkeyProblemViewModel.Describe`: the keys the system would not give, or nothing. On
/// Windows upstream's words, which blame a running ShareX when its mutex exists and the
/// Snipping Tool otherwise; on a Mac the port's own.
pub fn hotkey_problem(state: &AppState) -> Option<String> {
    let failed = state.captures.hotkeys.failed();
    if failed.is_empty() {
        return None;
    }
    let keys = failed
        .iter()
        .map(|h| h.info.text())
        .collect::<Vec<_>>()
        .join(", ");
    #[cfg(windows)]
    let text = if state.mode == Mode::Normal && !state.env.qa && crate::win32::sharex_running() {
        s::MainWindow_HotkeyProblemShareX
    } else {
        s::MainWindow_HotkeyProblem
    };
    #[cfg(not(windows))]
    let text = modlight_core::l10n::mac::HotkeyProblem;
    Some(format(t(text), &[Arg::from(keys)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use modlight_core::capture::source::{CaptureSource, ScreenInfo, WindowCapture, WindowInfo};
    use modlight_core::l10n::port;

    /// A registration like macOS's: one per app. While another one lives, a new one takes
    /// no key (Carbon refuses a second handler, and `GlobalHotKeyManager::new` fails).
    struct OnePerApp {
        works: bool,
        alive: Arc<std::sync::atomic::AtomicUsize>,
        next: u32,
    }

    impl OnePerApp {
        fn new(alive: &Arc<std::sync::atomic::AtomicUsize>) -> OnePerApp {
            let before = alive.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            OnePerApp {
                works: before == 0,
                alive: alive.clone(),
                next: 0,
            }
        }
    }

    impl Drop for OnePerApp {
        fn drop(&mut self) {
            self.alive.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl modlight_core::hotkeys::HotkeyBackend for OnePerApp {
        fn register(&mut self, _: modlight_core::hotkeys::HotkeyInfo) -> Result<u32, String> {
            if !self.works {
                return Err("no hotkey manager".into());
            }
            self.next += 1;
            Ok(self.next)
        }

        fn unregister(&mut self, _: u32) {}
    }

    /// A name typed into the after-capture window is the name of the file, a slash in it
    /// included: "Invoice 12/2026" made the folder "Invoice 12" with the picture "2026" in
    /// it, "../x" left the screenshots folder, and a recording could not be renamed.
    #[test]
    fn a_slash_in_a_typed_name_makes_no_folder() {
        use modlight_core::tasks::TaskStatus;
        let profile = tempfile::tempdir().unwrap();
        for (typed, wanted) in [
            ("Invoice 12/2026", "Invoice 12_2026.png"),
            ("../x", ".._x.png"),
            ("/tmp/x", "_tmp_x.png"),
            ("plain", "plain.png"),
        ] {
            let mut state = crate::qa::state(&crate::qa::Look::default(), false);
            state.uploads.ctx.personal_folder = profile.path().to_path_buf();
            let mut settings = state.default_task_settings();
            settings.after_capture_job =
                AfterCaptureTasks::SaveImageToFile.with(AfterCaptureTasks::ShowAfterCaptureWindow);
            let folder = state.uploads.ctx.screenshots_folder(&settings, None);
            state.run_image_task(PendingImage {
                metadata: TaskMetadata {
                    image: Some(Arc::new(image::RgbaImage::new(8, 8))),
                    ..TaskMetadata::default()
                },
                settings: settings.clone(),
                file: None,
                skip_quick_menu: false,
            });
            let key = state.captures.after_capture[0].0.key;
            state.after_capture_finished(
                key,
                AfterCaptureOutcome::Continue {
                    settings: Box::new(settings),
                    file_name: typed.into(),
                },
            );
            let task = state.uploads.tasks.tasks.last().unwrap().clone();
            let started = std::time::Instant::now();
            while task.status() != TaskStatus::Completed {
                assert!(started.elapsed().as_secs() < 10, "{:?}", task.status());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(
                std::path::Path::new(task.info().file_path()),
                folder.join(wanted)
            );
            assert!(folder.join(wanted).is_file());
        }
    }

    /// "Cover private data in captures": the clipboard, the file and the notice get a capture
    /// without the address on it, and so does who presses "Copy" in the window that shows it as
    /// it was taken. A picture of another kind stays as it is.
    #[test]
    fn a_capture_goes_out_without_its_private_data() {
        use modlight_core::tasks::TaskStatus;
        let until = |state: &mut AppState, done: &dyn Fn(&AppState) -> bool| {
            let window = egui::Context::default();
            let started = std::time::Instant::now();
            while !done(state) {
                assert!(started.elapsed().as_secs() < 30);
                for completion in state.rt.drain() {
                    completion(state, &window);
                }
                state.pump_uploads(&window);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        // Two lines of strokes. The address is in the first one, about 48 to 120 across.
        let taken = Arc::new(image::RgbaImage::from_fn(400, 60, |x, y| {
            let mark = x % 5 == 0 && (6..24).contains(&(y % 30));
            image::Rgba(if mark { [0, 0, 0, 255] } else { [255; 4] })
        }));
        let covered = |picture: &image::RgbaImage| {
            let same = |x: u32, y: u32| picture.get_pixel(x, y) == taken.get_pixel(x, y);
            assert!((0..400).all(|x| same(x, 40)), "the line without an address");
            assert!((0..40).all(|x| same(x, 12)), "what stands before it");
            !(60..110).all(|x| same(x, 12))
        };
        let profile = tempfile::tempdir().unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.uploads.ctx.personal_folder = profile.path().to_path_buf();
        state.tools.qa_ocr_text = Some("Write to ola@example.com\nThe weather is fine".into());
        let mut settings = state.default_task_settings();
        settings.image_settings.cover_private_data = true;
        settings.after_capture_job =
            AfterCaptureTasks::CopyImageToClipboard.with(AfterCaptureTasks::SaveImageToFile);
        let metadata = TaskMetadata {
            image: Some(taken.clone()),
            scale: Some(2.0),
            ..TaskMetadata::default()
        };
        let captured = || Captured {
            metadata: metadata.clone(),
            modified: false,
            kind: CaptureKind::Fullscreen,
        };
        let on_the_clipboard = |effect: &Effect| matches!(effect, Effect::CopyImage(..));
        let copied = |state: &mut AppState| {
            let mut effects = std::mem::take(&mut state.effects);
            effects.retain(on_the_clipboard);
            match &effects[..] {
                [Effect::CopyImage(picture, Some(2.0))] => covered(picture),
                other => panic!("{} pictures copied", other.len()),
            }
        };
        let done = |state: &AppState| {
            let task = state.uploads.tasks.tasks.last().unwrap();
            let copied = state.effects.iter().any(on_the_clipboard);
            copied && task.status() == TaskStatus::Completed
        };

        state.after_capture(captured(), settings.clone());
        until(&mut state, &done);
        assert!(copied(&mut state));
        let info = state.uploads.tasks.tasks.last().unwrap().info();
        assert!(covered(&image::open(info.file_path()).unwrap().to_rgba8()));
        until(&mut state, &|state| state.windows.notification.is_some());
        let notice = state.windows.notification.take().unwrap();
        assert_eq!(notice.covered.as_deref(), Some(t(port::PrivateEmail)));

        // By hand, out of the window after the capture.
        let mut asks = settings.clone();
        asks.after_capture_job = AfterCaptureTasks::ShowAfterCaptureWindow;
        state.after_capture(captured(), asks);
        let key = state.captures.after_capture[0].0.key;
        state.after_capture_finished(key, AfterCaptureOutcome::Picture(OnPicture::Copy));
        until(&mut state, &|state| {
            state.effects.iter().any(on_the_clipboard)
        });
        assert!(copied(&mut state));

        // Out of the clipboard, or out of a tool.
        state.run_image_task(PendingImage {
            metadata,
            settings,
            file: None,
            skip_quick_menu: false,
        });
        until(&mut state, &done);
        assert!(!copied(&mut state));
    }

    /// "Toggle tray menu" answered that it comes later.
    #[test]
    fn the_hotkey_of_the_tray_menu_asks_for_it() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        let toasts = state.toasts.len();
        state.execute_job(HotkeyType::ToggleTrayMenu, settings);
        assert!(matches!(
            state.effects[..],
            [crate::state::Effect::TrayMenu]
        ));
        assert_eq!(state.toasts.len(), toasts);
    }

    /// A capture macOS refused (the Screen Recording permission is off) asks to open the
    /// place in System Settings where it is switched on, once however often it is tried;
    /// with another question open, the explanation comes as a message box, once.
    #[test]
    fn a_refused_capture_asks_to_open_the_screen_recording_settings() {
        use crate::dialogs::confirm::{Confirm, ConfirmAction};
        use modlight_core::l10n::mac;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.capture_failed(Some(CaptureError::NotPermitted));
        let asked = state.windows.confirm.clone().expect("the question");
        assert_eq!(asked.action, ConfirmAction::OpenScreenRecordingSettings);
        assert!(asked.text.starts_with(t(mac::ScreenRecordingDenied)));
        assert!(asked.text.ends_with(t(mac::ScreenRecordingOpenSettings)));
        state.capture_failed(Some(CaptureError::NotPermitted));
        assert_eq!(state.windows.confirm, Some(asked));
        assert!(state.uploads.windows.messages.is_empty());

        state.windows.confirm = Some(Confirm::new("Reset", "?", ConfirmAction::ResetSettings));
        state.screen_recording_refused();
        state.screen_recording_refused();
        assert_eq!(state.uploads.windows.messages.len(), 1);
        assert_eq!(
            state.windows.confirm.as_ref().map(|c| &c.action),
            Some(&ConfirmAction::ResetSettings),
            "the other question stays"
        );
        // Anything else that took nothing is only logged.
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.capture_failed(Some(CaptureError::Nothing));
        assert!(state.windows.confirm.is_none());
        assert!(state.uploads.windows.messages.is_empty());
    }

    /// A screen that takes pictures only while it may.
    struct Guarded(FakeSource, std::sync::atomic::AtomicBool);

    impl CaptureSource for Guarded {
        fn screens(&self) -> Vec<ScreenInfo> {
            self.0.screens()
        }

        fn cursor_position(&self) -> (i32, i32) {
            self.0.cursor_position()
        }

        fn windows(&self) -> Vec<WindowInfo> {
            self.0.windows()
        }

        fn active_window(&self) -> Option<WindowInfo> {
            self.0.active_window()
        }

        fn capture_rect(
            &self,
            rect: IRect,
            cursor: bool,
        ) -> Result<image::RgbaImage, CaptureError> {
            match self.1.load(std::sync::atomic::Ordering::SeqCst) {
                true => self.0.capture_rect(rect, cursor),
                false => Err(CaptureError::NotPermitted),
            }
        }

        fn capture_window(
            &self,
            window: &WindowInfo,
            how: WindowCapture,
        ) -> Result<image::RgbaImage, CaptureError> {
            self.0.capture_window(window, how)
        }
    }

    /// Everything that is under way for a capture comes to its end.
    fn settle(state: &mut AppState) {
        let window = egui::Context::default();
        let started = std::time::Instant::now();
        while state.captures.busy {
            assert!(started.elapsed().as_secs() < 10);
            for done in state.rt.drain() {
                done(state, &window);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Without the permission a capture says so and offers the place where it is given. Where
    /// an area is chosen for something else, and for the transparent region, which is taken
    /// only after its overlay has gone, nothing happened and nothing was said.
    #[test]
    fn every_way_to_the_screen_says_that_it_is_refused() {
        use crate::dialogs::auto_capture::AutoCaptureAction;
        use crate::dialogs::confirm::ConfirmAction;
        use modlight_core::capture::geometry::Rect;
        type Way = fn(&mut AppState);
        let ways: [(&str, Way); 4] = [
            ("a transparent region", |state| {
                let settings = state.default_task_settings();
                let source = state.captures.source.clone();
                let kind = RegionKind::Transparent;
                let request = capture::region_request(kind, &settings, source.as_ref()).unwrap();
                let mut session = RegionSession::new(request);
                session.complete(Rect::new(10.0, 10.0, 50.0, 50.0), false);
                let purpose = OverlayPurpose::Capture;
                let overlay = RegionOverlay::new(session, purpose, settings, 0.0);
                state.overlay_closed(overlay, &egui::Context::default());
            }),
            ("the custom region of the settings", |state| {
                state.select_custom_region(crate::task_pages::TaskTarget::Defaults)
            }),
            ("the auto capture's area", |state| {
                state.auto_capture_action(AutoCaptureAction::SelectRegion)
            }),
            ("a scrolling capture", |state| {
                let settings = state.default_task_settings();
                state.open_scrolling_capture(settings);
            }),
        ];
        for (name, way) in ways {
            let mut state = crate::qa::state(&crate::qa::Look::default(), false);
            let source = Guarded(crate::qa_capture::qa_desktop(), false.into());
            state.captures.source = Arc::new(source);
            way(&mut state);
            assert!(state.captures.busy, "{name}");
            settle(&mut state);
            assert_eq!(
                state.windows.confirm.map(|asked| asked.action),
                Some(ConfirmAction::OpenScreenRecordingSettings),
                "{name}"
            );
        }
    }

    /// An auto capture that comes due while an area is being chosen waits until that is done:
    /// its picture was one of the overlay, darkened and with its lines, not of the screen.
    #[test]
    fn an_auto_capture_waits_for_the_open_overlay() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let region = IRect::new(0, 0, 64, 48).to_text();
        state
            .config
            .set("AutoCaptureRegion", serde_json::json!(region));
        let mut settings = state.default_task_settings();
        settings.after_capture_job = AfterCaptureTasks::None;
        state.start_auto_capture(settings);
        open_overlay(&mut state);
        let ctx = egui::Context::default();
        state.time = state.captures.auto_capture.next_at;
        state.tick_auto_capture(&ctx);
        assert!(!state.captures.busy, "it took a picture of the overlay");
        // Its windows go with this frame.
        state.captures.overlay = None;
        state.tick_auto_capture(&ctx);
        assert!(!state.captures.busy, "the overlay may still be there");
        state.time += 0.11;
        state.tick_auto_capture(&ctx);
        assert!(state.captures.busy);
        settle(&mut state);
        assert_eq!(state.captures.auto_capture.count, 1);
    }

    /// "Automatically hide desktop icons" counts for auto capture as well, where hiding them
    /// is not to be seen (a Mac).
    #[test]
    fn an_auto_capture_leaves_the_desktop_icons_out() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let source = Arc::new(crate::qa_capture::qa_desktop());
        state.captures.source = source.clone();
        let region = IRect::new(0, 0, 64, 48).to_text();
        state
            .config
            .set("AutoCaptureRegion", serde_json::json!(region));
        let mut settings = state.default_task_settings();
        settings.after_capture_job = AfterCaptureTasks::None;
        settings.capture_settings.capture_auto_hide_desktop_icons = true;
        state.start_auto_capture(settings);
        state.time = state.captures.auto_capture.next_at;
        state.tick_auto_capture(&egui::Context::default());
        settle(&mut state);
        let without_icons = LeaveOut {
            icons: cfg!(not(windows)),
            ..LeaveOut::default()
        };
        assert_eq!(*source.left_out.lock().unwrap(), [without_icons]);
    }

    /// Auto capture counted every tick as a picture. With the permission off it said
    /// "42 captures" after an hour, and there was not one; now it stops and says why.
    #[test]
    fn an_auto_capture_counts_what_it_took_and_stops_when_it_may_not() {
        use std::sync::atomic::Ordering;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let source = Arc::new(Guarded(crate::qa_capture::qa_desktop(), true.into()));
        state.captures.source = source.clone();
        let mut settings = state.default_task_settings();
        settings.after_capture_job = AfterCaptureTasks::None;
        let region = IRect::new(0, 0, 64, 48).to_text();
        state
            .config
            .set("AutoCaptureRegion", serde_json::json!(region));
        state
            .config
            .set("AutoCaptureWaitUpload", serde_json::json!(false));
        state.start_auto_capture(settings);
        let window = egui::Context::default();
        let shot = |state: &mut AppState| {
            state.time = state.captures.auto_capture.next_at;
            state.tick_auto_capture(&window);
            let started = std::time::Instant::now();
            while state.captures.busy {
                assert!(started.elapsed().as_secs() < 10);
                for done in state.rt.drain() {
                    done(state, &window);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        shot(&mut state);
        shot(&mut state);
        assert_eq!(state.captures.auto_capture.count, 2);
        source.1.store(false, Ordering::SeqCst);
        shot(&mut state);
        assert!(!state.captures.auto_capture.running);
        assert_eq!(
            state.windows.confirm.map(|asked| asked.action),
            Some(crate::dialogs::confirm::ConfirmAction::OpenScreenRecordingSettings)
        );
    }

    /// A settings document that comes in again (sync, import, reset) registers the
    /// hotkeys anew; they must still work after it, however often it happens.
    #[test]
    fn hotkeys_keep_working_when_the_settings_come_in_again() {
        let alive = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        for round in 0..3 {
            state.start_hotkeys_with(|| Box::new(OnePerApp::new(&alive)));
            assert!(
                !state.captures.hotkeys.hotkeys.is_empty(),
                "round {round}: the defaults are loaded"
            );
            assert!(
                state.captures.hotkeys.failed().is_empty(),
                "round {round}: every hotkey is registered"
            );
        }
        assert_eq!(alive.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// The area a tool asked for (OCR, QR, pin from screen) is no capture: upstream's
    /// `RegionCaptureTasks.GetRegionImage` leaves `LastRegionRectangle` alone, so "Last
    /// region" still repeats the last capture's area.
    #[test]
    fn a_tools_area_is_not_the_last_region() {
        use modlight_core::capture::geometry::Rect;
        use modlight_core::capture::{LastRegion, last_region, set_last_region};
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let captured = IRect::new(1, 2, 30, 40);
        set_last_region(LastRegion {
            rect: captured,
            ..LastRegion::default()
        });
        let settings = TaskSettings::default();
        let request = capture::region_request(
            RegionKind::Default,
            &settings,
            state.captures.source.as_ref(),
        )
        .unwrap();
        let mut session = RegionSession::new(request);
        session.complete(Rect::new(10.0, 10.0, 50.0, 50.0), false);
        let overlay = RegionOverlay::new(
            session,
            OverlayPurpose::Tool(crate::tools::region::RegionFor::QrScan(7)),
            settings,
            0.0,
        );
        state.overlay_closed(overlay, &egui::Context::default());
        assert_eq!(last_region().rect, captured);
        set_last_region(LastRegion::default());
    }

    /// The annotation tools of a region capture work on upstream's
    /// `ToolsSettings.ImageEditorOptions` itself (`CaptureRegion.cs`): a colour or a size
    /// chosen there stays for the next capture and for the editor.
    #[test]
    fn what_the_annotation_tools_of_a_capture_were_set_to_is_remembered() {
        use modlight_editor::model::EditorTool;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        let mut request = capture::region_request(
            RegionKind::Default,
            &settings,
            state.captures.source.as_ref(),
        )
        .unwrap();
        request.enable_annotations = true;
        let mut session = RegionSession::new(request);
        session.cancel();
        let mut overlay = RegionOverlay::new(session, OverlayPurpose::Capture, settings, 0.0);
        overlay.enable_workspace(state.editor_options());
        let editor = &mut overlay.workspace.as_mut().expect("the tools").editor;
        editor.select_tool(EditorTool::Rectangle);
        editor.set_selected_color("#FF00FF00");
        editor.set_stroke_width(9);
        state.overlay_closed(overlay, &egui::Context::default());
        let options = state.editor_options();
        assert_eq!(options.border_color_hex, "#FF00FF00");
        assert_eq!(options.thickness, 9);
    }

    /// The region capture works on upstream's `CaptureSettingsReference.SurfaceOptions`
    /// itself: the magnifier's zoom set with the wheel (and the magnifier it shows) stays
    /// for the next capture.
    #[test]
    fn the_magnifier_zoom_is_remembered() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut settings = state.default_task_settings();
        settings.capture_settings.surface_options.show_magnifier = false;
        state.set_task_member(
            crate::task_pages::TaskTarget::Defaults,
            &["CaptureSettings", "SurfaceOptions", "ShowMagnifier"],
            serde_json::json!(false),
        );
        let CaptureStep::Region(request) = capture::capture(
            CaptureKind::Region(RegionKind::Default),
            &settings,
            state.captures.source.as_ref(),
        ) else {
            panic!("no overlay");
        };
        let mut session = RegionSession::new(request);
        session.render_scale = 2.0;
        session.wheel(-1.0);
        session.wheel(-1.0);
        assert_eq!(session.magnifier_pixel_count, 19);
        session.cancel();
        let overlay = RegionOverlay::new(session, OverlayPurpose::Capture, settings, 0.0);
        state.overlay_closed(overlay, &egui::Context::default());
        let options = state
            .default_task_settings()
            .capture_settings
            .surface_options;
        assert_eq!(options.magnifier_pixel_count, 19);
        assert!(options.show_magnifier);
    }

    /// `SelectWindowAsync`: a cancelled selection says so and brings the scrolling
    /// capture window back (`RestoreAndActivate`); it stayed hidden for good.
    #[test]
    fn a_cancelled_scrolling_selection_brings_the_window_back() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        let mut window = crate::scrolling::ScrollingWindow::new(settings.clone());
        window.minimized = true;
        state.scrolling = Some(window);
        let request = capture::region_request(
            RegionKind::Default,
            &settings,
            state.captures.source.as_ref(),
        )
        .unwrap();
        let mut session = RegionSession::new(request);
        session.cancel();
        let overlay = RegionOverlay::new(session, OverlayPurpose::ScrollingRegion, settings, 0.0);
        state.overlay_closed(overlay, &egui::Context::default());
        let window = state.scrolling.as_ref().unwrap();
        assert!(!window.minimized);
        assert!(!window.capturing);
        assert_eq!(
            window.status_text,
            t(modlight_core::l10n::capture::ScrollingCaptureWindow_Selection_cancelled)
        );
    }

    /// `ExecuteJob` hands `ToggleHotkeys` the hotkey's own settings: a "Disable hotkeys"
    /// key whose task plays no sound and shows no notice switches silently.
    #[test]
    fn the_disable_hotkeys_key_follows_its_own_settings() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let task = serde_json::json!({
            "Job": "DisableHotkeys",
            "UseDefaultGeneralSettings": false,
            "GeneralSettings": {
                "PlaySoundAfterAction": false,
                "ShowToastNotificationAfterTaskCompleted": false
            }
        });
        let hotkey = HotkeySettings {
            task,
            ..HotkeySettings::new(HotkeyType::DisableHotkeys, 0)
        };
        state.captures.hotkeys =
            HotkeyManager::new(Box::new(FakeBackend::default()), vec![hotkey], false);
        let defaults = state.default_task_settings().general_settings;
        assert!(defaults.show_toast_notification_after_task_completed);
        state.effects.clear();
        state.captures.simulated.push(0);
        assert!(state.pump_hotkeys());
        assert!(state.captures.hotkeys.disabled);
        assert!(state.windows.notification.is_none(), "no notice");
        assert!(
            !state
                .effects
                .iter()
                .any(|e| matches!(e, crate::state::Effect::PlaySound(..))),
            "no sound"
        );
    }

    /// `HotkeyForm.CheckRepeatLimitTime`: a system hotkey press closer than
    /// `HotkeyRepeatLimit` (500 ms unless set, at least 200) to the last one taken is
    /// dropped, whichever key it is; the setting was never read, so a key pressed twice in
    /// a hurry ran its job twice (two region captures, the second over the first).
    #[test]
    fn hotkey_presses_closer_than_the_repeat_limit_are_dropped() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.captures.hotkeys = HotkeyManager::new(
            Box::new(FakeBackend::default()),
            modlight_core::hotkeys::default_hotkeys(),
            false,
        );
        state.captures.hotkeys.register_all();
        let region = state.captures.hotkeys.id_of(0).expect("registered");
        let other = state.captures.hotkeys.id_of(1).expect("registered");
        state.time = 10.0;
        assert_eq!(state.system_hotkeys_pressed(vec![region, region]).len(), 1);
        state.time = 10.3;
        assert!(
            state.system_hotkeys_pressed(vec![other]).is_empty(),
            "any key within 500 ms"
        );
        state.time = 10.6;
        assert_eq!(state.system_hotkeys_pressed(vec![region]).len(), 1);
        // A setting under upstream's floor of 200 ms counts as 200.
        state.config.set("HotkeyRepeatLimit", serde_json::json!(50));
        state.time = 10.75;
        assert!(state.system_hotkeys_pressed(vec![region]).is_empty());
        state.time = 10.85;
        assert_eq!(state.system_hotkeys_pressed(vec![region]).len(), 1);
        state
            .config
            .set("HotkeyRepeatLimit", serde_json::json!(2000));
        state.time = 12.0;
        assert!(state.system_hotkeys_pressed(vec![region]).is_empty());
        state.time = 12.9;
        assert_eq!(state.system_hotkeys_pressed(vec![region]).len(), 1);
    }

    /// An overlay of a capture, open over the fake desktop.
    fn open_overlay(state: &mut AppState) {
        let settings = state.default_task_settings();
        let request = capture::region_request(
            RegionKind::Default,
            &settings,
            state.captures.source.as_ref(),
        )
        .unwrap();
        state.captures.overlay = Some(RegionOverlay::new(
            RegionSession::new(request),
            OverlayPurpose::Capture,
            settings,
            0.0,
        ));
    }

    /// A capture that comes due (after its delay) while an overlay holds the screen
    /// waits for the overlay to close: taken at once it photographed the overlay, and a
    /// region capture put its overlay in the place of the open one, whose selection was
    /// lost.
    #[test]
    fn a_capture_that_comes_due_waits_for_the_open_overlay() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let ctx = egui::Context::default();
        open_overlay(&mut state);
        state.captures.scheduled.push(Scheduled {
            at: 0.5,
            kind: CaptureKind::Region(RegionKind::Default),
            settings: state.default_task_settings(),
            auto_hide: false,
            hidden: false,
        });
        state.time = 1.0;
        state.tick_captures(&ctx);
        assert_eq!(state.captures.scheduled.len(), 1, "it waits");
        assert!(!state.captures.busy);
        // The overlay closes; the next frame takes the capture.
        state.captures.overlay.as_mut().unwrap().session.cancel();
        state.tick_captures(&ctx);
        assert!(state.captures.overlay.is_none());
        state.tick_captures(&ctx);
        assert!(state.captures.scheduled.is_empty());
        assert!(state.captures.busy, "the desktop is being taken now");
    }

    /// The auto capture's "Select region" while another capture's overlay is open (or
    /// being prepared) asks nothing: the desktop is not taken again for a second overlay
    /// that would replace the first.
    #[test]
    fn the_auto_capture_area_waits_for_the_screen() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        open_overlay(&mut state);
        state.auto_capture_action(crate::dialogs::auto_capture::AutoCaptureAction::SelectRegion);
        assert!(!state.captures.busy);
        assert!(matches!(
            state.captures.overlay.as_ref().map(|o| &o.purpose),
            Some(OverlayPurpose::Capture)
        ));
    }

    /// `ExecuteJob` hands the upload jobs the hotkey's own task settings
    /// (`safeTaskSettings`): a "Upload text" or "Drag and drop upload" key whose task has
    /// after-upload tasks of its own uploads with those, not with the defaults. Opened from
    /// a menu, the same windows upload with the defaults.
    #[test]
    fn upload_hotkeys_upload_with_their_own_settings() {
        use modlight_core::tasks::settings::AfterUploadTasks;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let own = |job: HotkeyType| HotkeySettings {
            task: serde_json::json!({
                "Job": job.name(),
                "UseDefaultAfterUploadJob": false,
                "AfterUploadJob": "OpenURL"
            }),
            ..HotkeySettings::new(job, 0)
        };
        state.captures.hotkeys = HotkeyManager::new(
            Box::new(FakeBackend::default()),
            vec![own(HotkeyType::UploadText), own(HotkeyType::DragDropUpload)],
            false,
        );
        let defaults = state.default_task_settings().after_upload_job;
        assert_ne!(defaults, AfterUploadTasks::OpenURL);
        let last_job = |state: &AppState| {
            state
                .uploads
                .tasks
                .tasks
                .last()
                .expect("a task")
                .info()
                .settings
                .after_upload_job
        };

        state.captures.simulated.push(0);
        assert!(state.pump_hotkeys());
        assert!(state.uploads.windows.text_upload.is_some());
        state.text_upload_finished(Some("hello".into()));
        assert_eq!(last_job(&state), AfterUploadTasks::OpenURL);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();
        state.captures.simulated.push(1);
        assert!(state.pump_hotkeys());
        state.drop_window_outcome(crate::dialogs::drop_window::DropOutcome::Dropped(vec![
            file.clone(),
        ]));
        assert_eq!(last_job(&state), AfterUploadTasks::OpenURL);

        // From the menus: the defaults.
        state.drop_window_outcome(crate::dialogs::drop_window::DropOutcome::Close);
        state.run(
            crate::commands::Command::UploadText,
            &egui::Context::default(),
        );
        state.text_upload_finished(Some("hello".into()));
        assert_eq!(last_job(&state), defaults);
        state.run(
            crate::commands::Command::DragDropUpload,
            &egui::Context::default(),
        );
        state.drop_window_outcome(crate::dialogs::drop_window::DropOutcome::Dropped(vec![
            file,
        ]));
        assert_eq!(last_job(&state), defaults);
    }

    /// `BuildMonitorMenu` lists each monitor's size in pixels (upstream's process is per
    /// monitor DPI aware): a 2560 by 1440 monitor at 150 % is "2560x1440", not the
    /// "1707x960" of the app's points. Where the platform gives no pixel size (a Mac), the
    /// size is in points as before.
    #[test]
    fn the_monitor_list_gives_pixels_where_the_platform_has_them() {
        use modlight_core::capture::source::{CaptureSource, FakeSource, ScreenInfo};
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let sample = FakeSource::sample();
        let screens = vec![
            ScreenInfo {
                pixel_size: Some((2560, 1440)),
                bounds: IRect::new(0, 0, 1707, 960),
                ..sample.screens()[0].clone()
            },
            ScreenInfo {
                bounds: IRect::new(1707, 0, 1280, 720),
                ..sample.screens()[1].clone()
            },
        ];
        state.captures.source = Arc::new(FakeSource::new(
            sample.desktop().clone(),
            1.0,
            screens,
            sample.windows(),
        ));
        let entries = state.monitor_entries();
        assert_eq!(entries[0].0, "1. 2560x1440");
        assert_eq!(
            entries[0].1,
            IRect::new(0, 0, 1707, 960),
            "captures in points"
        );
        assert_eq!(entries[1].0, "2. 1280x720");
    }

    /// A second picture whose task shows the quick task menu, while the first one's menu
    /// is still open (another capture key pressed meanwhile): upstream opens a menu per
    /// picture. The port's one menu took the second picture and dropped the first without
    /// a word; now the second menu waits and opens when the first one closes.
    #[test]
    fn a_second_quick_task_menu_waits_for_the_first() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut settings = state.default_task_settings();
        settings.after_capture_job =
            AfterCaptureTasks::ShowQuickTaskMenu.with(AfterCaptureTasks::SaveImageToFile);
        let picture = |title: &str| PendingImage {
            metadata: TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(4, 4))),
                window_title: Some(title.into()),
                ..TaskMetadata::default()
            },
            settings: settings.clone(),
            file: None,
            skip_quick_menu: false,
        };
        let title = |state: &AppState| {
            state
                .captures
                .quick_menu
                .as_ref()
                .and_then(|(_, p)| p.metadata.window_title.clone())
        };
        state.run_image_task(picture("first"));
        state.run_image_task(picture("second"));
        assert_eq!(title(&state).as_deref(), Some("first"));
        let tasks = state.uploads.tasks.tasks.len();
        // "Continue" on the first: its task starts, the second menu opens.
        state.quick_menu_finished(Some(None));
        assert_eq!(state.uploads.tasks.tasks.len(), tasks + 1);
        assert_eq!(title(&state).as_deref(), Some("second"));
        // Closed without a choice: nothing more waits.
        state.quick_menu_finished(None);
        assert!(state.captures.quick_menu.is_none());
        assert!(state.captures.quick_menu_waiting.is_empty());
    }

    /// `selectedWindow.Text.Truncate(50, "...")`: at most 50 characters with the dots.
    #[test]
    fn long_window_titles_are_cut_to_fifty_characters() {
        use modlight_core::capture::source::{CaptureSource, FakeSource, WindowInfo};
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let sample = FakeSource::sample();
        let long = "A window title that goes on and on, well past fifty characters";
        let fifty = "x".repeat(50);
        let windows = vec![
            WindowInfo {
                title: long.into(),
                ..sample.windows()[0].clone()
            },
            WindowInfo {
                title: fifty.clone(),
                ..sample.windows()[1].clone()
            },
        ];
        state.captures.source = Arc::new(FakeSource::new(
            sample.desktop().clone(),
            1.0,
            sample.screens(),
            windows,
        ));
        let entries = state.window_entries();
        assert_eq!(entries[0].0.chars().count(), 50);
        assert_eq!(entries[0].0, format!("{}...", &long[..47]));
        assert_eq!(entries[1].0, fifty, "fifty fit as they are");
    }
}
