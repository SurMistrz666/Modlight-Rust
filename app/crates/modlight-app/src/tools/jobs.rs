//! `TaskHelpers.ExecuteJob` for the tools: which window opens, with which options, and
//! what runs without one. `ToolsSettingsReference` is the task's `ToolsSettings` (the
//! hotkey's own when it overrides them, else the defaults); edits a window makes are
//! written back to the same place.

use std::path::PathBuf;

use modlight_core::hotkeys::HotkeyType;
use modlight_core::tasks::settings::TaskSettings;
use serde::Serialize;
use serde::de::DeserializeOwned;

use modlight_core::l10n::{mac, s, t};
use modlight_core::tasks::host::{MessageIcon, NotificationSound};

use crate::state::AppState;

/// Where a task's options live in the settings, for writing them back: the defaults, or
/// the hotkey the settings came from (`TaskSettings::hotkey`, upstream's
/// `TaskSettingsReference`) when it overrides the group (`UseDefault<group>` false). Settings
/// that name no hotkey go to the first hotkey running `job` that overrides the group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionsHome {
    Defaults,
    Hotkey(Option<u64>, HotkeyType, &'static str),
}

impl OptionsHome {
    /// `ToolsSettingsReference`.
    pub fn of(settings: &TaskSettings) -> OptionsHome {
        if settings.use_default_tools_settings {
            OptionsHome::Defaults
        } else {
            OptionsHome::Hotkey(settings.hotkey, settings.job, "UseDefaultToolsSettings")
        }
    }

    /// `CaptureSettingsReference`.
    pub fn of_capture(settings: &TaskSettings) -> OptionsHome {
        if settings.use_default_capture_settings {
            OptionsHome::Defaults
        } else {
            OptionsHome::Hotkey(settings.hotkey, settings.job, "UseDefaultCaptureSettings")
        }
    }
}

/// A tool waiting for a component (ffmpeg, ExifTool, the model) to be installed.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolContinuation {
    VideoConverter {
        file: Option<PathBuf>,
        settings: Box<TaskSettings>,
    },
    Metadata {
        file: Option<PathBuf>,
    },
    StripMetadata {
        file: PathBuf,
        settings: Box<TaskSettings>,
    },
    /// Opens whether or not a model came (upstream offers the download, then opens).
    BackgroundRemover {
        settings: Box<TaskSettings>,
    },
}

/// The components window closed: the tool opens if what it needs is there now.
pub fn after_components(state: &mut AppState, next: ToolContinuation, satisfied: bool) {
    if let ToolContinuation::BackgroundRemover { settings } = next {
        state.show_background_remover(*settings);
        return;
    }
    if !satisfied {
        return;
    }
    match next {
        ToolContinuation::VideoConverter { file, settings } => {
            state.open_video_converter(file, *settings)
        }
        ToolContinuation::Metadata { file } => state.open_metadata(file),
        ToolContinuation::StripMetadata { file, settings } => {
            state.strip_metadata(Some(file), *settings)
        }
        ToolContinuation::BackgroundRemover { settings } => {
            state.show_background_remover(*settings)
        }
    }
}

/// Read one member of the task's `ToolsSettings`.
pub fn tool_options<T: DeserializeOwned + Default>(settings: &TaskSettings, member: &str) -> T {
    modlight_tools::settings::read(settings.tools_settings.get(member))
}

impl AppState {
    /// Write a member of a task's settings (`path` from the `TaskSettings` object) back
    /// where it came from, and save.
    pub fn save_task_member<T: Serialize>(&mut self, home: &OptionsHome, path: &[&str], value: &T) {
        match home {
            OptionsHome::Defaults => {
                let mut full = vec!["DefaultTaskSettings"];
                full.extend_from_slice(path);
                modlight_tools::settings::write(self.config.values_mut(), &full, value);
            }
            OptionsHome::Hotkey(serial, job, flag) => {
                let mut list = self.captures.hotkeys.hotkeys.clone();
                let Some(hotkey) = list.iter_mut().find(|h| {
                    let this = match serial {
                        // The hotkey the settings came from (another with the same job
                        // has settings of its own); gone since, nothing is written.
                        Some(serial) => h.serial == *serial,
                        None => h.job() == *job,
                    };
                    this && h.task.get(*flag).and_then(|v| v.as_bool()) == Some(false)
                }) else {
                    return;
                };
                if let serde_json::Value::Object(task) = &mut hotkey.task {
                    modlight_tools::settings::write(task, path, value);
                }
                self.captures.hotkeys.hotkeys = list;
                self.save_hotkeys();
            }
        }
        self.save_config();
    }

    /// Write one member of `ToolsSettings` back where it came from.
    pub fn save_tool_options<T: Serialize>(&mut self, home: &OptionsHome, member: &str, value: &T) {
        self.save_task_member(home, &["ToolsSettings", member], value);
    }

    /// Write what a window changed of its options since `saved`, and only that. Not upstream,
    /// where the windows and the settings hold one object: here each window has a copy, and
    /// writing all of an older one undid what was changed elsewhere since it opened.
    pub fn save_changed_options<T: Serialize + Clone>(
        &mut self,
        home: &OptionsHome,
        path: &[&str],
        saved: &mut T,
        now: &T,
    ) {
        let members = |options: &T| match serde_json::to_value(options) {
            Ok(serde_json::Value::Object(members)) => members,
            _ => Default::default(),
        };
        let before = members(saved);
        let mut changed = members(now);
        changed.retain(|name, value| before.get(name) != Some(value));
        *saved = now.clone();
        if !changed.is_empty() {
            self.save_task_member(home, path, &changed);
        }
    }

    /// Write a member of `CaptureSettings` (OCR options, the colour picker's palette).
    pub fn save_capture_options<T: Serialize>(
        &mut self,
        home: &OptionsHome,
        path: &[&str],
        value: &T,
    ) {
        let mut full = vec!["CaptureSettings"];
        full.extend_from_slice(path);
        self.save_task_member(home, &full, value);
    }

    /// Write an application member (`HistorySettings`, `ImageHistorySettings`).
    pub fn save_app_options<T: Serialize>(&mut self, member: &str, value: &T) {
        modlight_tools::settings::write(self.config.values_mut(), &[member], value);
        self.save_config();
    }
}

/// `ExecuteJob(job, filePath)` for the jobs `capture_flow` leaves to the tools.
pub fn run(state: &mut AppState, job: HotkeyType, settings: TaskSettings, file: Option<PathBuf>) {
    use HotkeyType as H;
    match job {
        H::ColorPicker => state.open_color_picker(&settings),
        H::ScreenColorPicker => state.open_screen_color_picker(settings),
        H::ImageViewer => match file {
            Some(file) => {
                if file.is_file() {
                    state.open_image_viewer_file(&file);
                }
            }
            None => state.open_image_viewer(),
        },
        H::QRCode => match file {
            Some(file) => state.open_qr_code_scan(Some(file), None),
            None => state.open_qr_code(None),
        },
        H::QRCodeDecodeFromScreen => {
            state.open_qr_code_scan(None, Some(super::qr::ScanMode::Screen))
        }
        H::QRCodeScanRegion => state.open_qr_code_scan(None, Some(super::qr::ScanMode::Region)),
        H::PinToScreen => match file {
            Some(file) => state.pin_file(&file, None, &settings),
            None => state.open_pin_startup(settings),
        },
        H::PinToScreenFromScreen => state.pin_from_screen(settings),
        H::PinToScreenFromClipboard => state.pin_from_clipboard(settings),
        H::PinToScreenFromFile => match file {
            Some(file) => state.pin_file(&file, None, &settings),
            None => state.pin_from_file(settings),
        },
        H::PinToScreenCloseAll => state.pin_close_all(settings),
        H::ImageCombiner => state.open_image_combiner(Vec::new(), settings),
        H::Metadata => state.open_metadata(file),
        H::OCR => match file {
            Some(file) => state.ocr_file(file, settings),
            None => state.ocr_region(settings),
        },
        H::IndexFolder => state.index_folder(file, settings),
        H::AnalyzeImage => state.open_analyze_image(file, settings),
        H::BackgroundRemover => state.open_background_remover(settings),
        H::ActiveWindowBorderless => state.active_window_borderless(settings),
        H::ActiveWindowTopMost => state.active_window_top_most(settings),
        H::OpenHistory => state.open_history(),
        H::OpenImageHistory => state.open_image_history(),
        H::StripMetadata => state.strip_metadata(file, settings),
        H::VideoConverter => match file {
            Some(file) => state.open_video_converter(Some(file), settings),
            None => state.open_video_converter(None, settings),
        },
        H::ImageEffects => state.open_image_effects(file, settings),
        // The rest is `capture_flow`'s.
        _ => log::warn!("Modlight: {} is no job of the tools", job.name()),
    }
}

/// `Indexer.Index` with the task's `IndexerSettings` and the application's `BinaryUnits`.
pub fn folder_indexer(
    folder: &std::path::Path,
    settings: &TaskSettings,
    binary_units: bool,
) -> Option<(String, &'static str)> {
    let mut indexer: modlight_tools::settings::IndexerSettings =
        tool_options(settings, "IndexerSettings");
    indexer.binary_units = binary_units;
    let text = modlight_tools::indexer::index(folder, &indexer, chrono::Utc::now());
    (!text.is_empty()).then(|| (text, indexer.output.extension()))
}

impl AppState {
    /// `UploadManager.IndexFolder()`: a folder chosen, indexed off the UI thread, uploaded.
    pub fn index_folder(&mut self, folder: Option<PathBuf>, settings: TaskSettings) {
        let folder = match folder {
            Some(folder) => folder,
            None => match self.tool_pick_folder(
                modlight_core::l10n::t(
                    modlight_core::l10n::tools::DirectoryIndexerWindow_Select_folder_to_index_dialog,
                ),
                None,
            ) {
                Some(folder) => folder,
                None => return,
            },
        };
        if !folder.is_dir() {
            return;
        }
        let binary = self.app_upload_settings().binary_units;
        self.rt.spawn_blocking(move || {
            let index = folder_indexer(&folder, &settings, binary);
            move |state: &mut AppState, _ctx: &egui::Context| {
                if let Some((source, extension)) = index {
                    let ctx = state.uploads.ctx.clone();
                    modlight_core::tasks::upload_manager::start_index_upload(
                        &mut state.uploads.tasks,
                        &source,
                        extension,
                        &settings,
                        &ctx,
                    );
                }
            }
        });
    }
}

impl AppState {
    /// After-capture "Analyze image" (`TaskHelpers.AnalyzeImage(filePath)`).
    pub fn task_analyze_image(&mut self, file: PathBuf, settings: TaskSettings) {
        self.open_analyze_image(Some(file), settings);
    }

    /// `TaskHelpers.PrintImage(image)`.
    pub fn print_image(&mut self, image: image::RgbaImage) {
        self.print_picture(image);
    }
}

impl AppState {
    /// `e.ShowError()`: a message box with the error.
    pub fn show_error(&mut self, error: &str) {
        self.uploads
            .windows
            .messages
            .push_back(crate::dialogs::message::MessageBox::new(
                &format!("Modlight - {}", t(s::Error)),
                &modlight_core::messages::plain(error),
                MessageIcon::Error,
            ));
    }

    pub fn window_tool_message(&mut self, job: HotkeyType, text: &str, icon: MessageIcon) {
        self.uploads
            .windows
            .messages
            .push_back(crate::dialogs::message::MessageBox::new(
                &format!("Modlight - {}", job.text()),
                text,
                icon,
            ));
    }

    /// `MakeActiveWindowBorderless`: the active window fills its screen
    /// (`modlight_tools::borderless` picks which), and goes back the second time. On
    /// Windows it also loses its caption and frame, as upstream; on macOS the frame
    /// stays (another app's title bar cannot be taken off). QA and headless runs never
    /// touch other apps' windows.
    pub fn active_window_borderless(&mut self, settings: TaskSettings) {
        if self.env.qa || self.mode != crate::app::Mode::Normal {
            log::info!("QA run: the active window is left as it is");
            return;
        }
        let options: modlight_tools::settings::BorderlessWindowSettings =
            tool_options(&settings, "BorderlessWindowSettings");
        let working_area = options.exclude_taskbar_area;
        let outcome = crate::platform::ax::toggle_active_window(|window, screens| {
            use modlight_tools::borderless::{Frame, Screen, target_frame};
            let frame = |r: (f64, f64, f64, f64)| Frame::new(r.0, r.1, r.2, r.3);
            let screens: Vec<Screen> = screens
                .iter()
                .map(|(whole, visible)| Screen {
                    frame: frame(*whole),
                    visible: frame(*visible),
                })
                .collect();
            target_frame(&frame(window), &screens, working_area)
                .map(|f| (f.x, f.y, f.width, f.height))
        });
        use crate::platform::ax::Toggled;
        match outcome {
            Toggled::Filled | Toggled::Restored => {
                self.play_task_sound(NotificationSound::ActionCompleted, &settings)
            }
            Toggled::NotTrusted => self.window_tool_message(
                HotkeyType::ActiveWindowBorderless,
                t(mac::BorderlessNeedsAccessibility),
                MessageIcon::Information,
            ),
            Toggled::NoWindow => {}
            Toggled::Failed(error) => self.window_tool_message(
                HotkeyType::ActiveWindowBorderless,
                &error,
                MessageIcon::Error,
            ),
        }
    }

    /// `MakeActiveWindowTopMost`: on Windows the active window's top-most state is
    /// toggled (`WS_EX_TOPMOST`) and the "action completed" sound plays, as upstream.
    /// macOS has no public way to keep another app's window above the others (window
    /// levels belong to the app that owns the window), so there the hotkey says so and
    /// points at Pin to screen. QA and headless runs never touch other apps' windows.
    #[cfg(windows)]
    pub fn active_window_top_most(&mut self, settings: TaskSettings) {
        if self.env.qa || self.mode != crate::app::Mode::Normal {
            log::info!("QA run: the active window is left as it is");
            return;
        }
        if crate::platform::ax::toggle_active_window_topmost().is_some() {
            self.play_task_sound(NotificationSound::ActionCompleted, &settings);
        }
    }

    /// `MakeActiveWindowTopMost`: on Windows the active window's top-most state is
    /// toggled (`WS_EX_TOPMOST`) and the "action completed" sound plays, as upstream.
    /// macOS has no public way to keep another app's window above the others (window
    /// levels belong to the app that owns the window), so there the hotkey says so and
    /// points at Pin to screen.
    #[cfg(not(windows))]
    pub fn active_window_top_most(&mut self, settings: TaskSettings) {
        let _ = settings;
        self.window_tool_message(
            HotkeyType::ActiveWindowTopMost,
            t(mac::TopMostUnavailable),
            MessageIcon::Information,
        );
    }
}

/// The application settings the tools' helpers read from process-wide options, as
/// upstream's main form copies them into `HelpersOptions`.
pub fn apply_app_options(state: &AppState) {
    let rotate = state
        .config
        .get("RotateImageByExifOrientationData")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    modlight_core::image_decode::set_rotate_by_exif(rotate);
}

/// Every frame: background results the tools wait for.
pub fn tick(state: &mut AppState, ctx: &egui::Context) {
    static INDEXER: std::sync::Once = std::sync::Once::new();
    INDEXER.call_once(|| modlight_core::tasks::upload_manager::set_folder_indexer(folder_indexer));
    apply_app_options(state);
    static PANIC_HOOK: std::sync::Once = std::sync::Once::new();
    if state.mode == crate::app::Mode::Normal && !state.env.qa {
        static VISION: std::sync::Once = std::sync::Once::new();
        VISION.call_once(|| {
            std::thread::spawn(super::ocr::use_vision_languages);
        });
    }
    if state.mode == crate::app::Mode::Normal {
        PANIC_HOOK.call_once(super::boxes::install_panic_hook);
        state.tick_panics();
    }
    state.tick_screen_pick(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4 x 2 JPEG whose EXIF says "turn 90 degrees clockwise" (orientation 6).
    fn jpeg_turned_by_exif() -> Vec<u8> {
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 2))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let mut tiff: Vec<u8> = b"II*\0".to_vec();
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&6u16.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    /// `RotateImageByExifOrientationData` off: the tools (pin from a file, OCR of a file,
    /// the viewer, the combiner) take a photo as it is stored, as upstream's
    /// `ImageHelpers.LoadImage` does; on (the default) they turn it.
    #[test]
    fn the_exif_setting_reaches_the_tools() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portrait.jpg");
        std::fs::write(&path, jpeg_turned_by_exif()).unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.config.set(
            "RotateImageByExifOrientationData",
            serde_json::Value::Bool(false),
        );
        apply_app_options(&state);
        let kept = super::super::files::load_image(&path).map(|i| i.dimensions());
        state.config.set(
            "RotateImageByExifOrientationData",
            serde_json::Value::Bool(true),
        );
        apply_app_options(&state);
        assert_eq!(kept, Some((4, 2)));
        assert_eq!(
            super::super::files::load_image(&path).map(|i| i.dimensions()),
            Some((2, 4))
        );
    }
}
