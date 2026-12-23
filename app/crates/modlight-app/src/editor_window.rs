//! The image editor's window (`EditorWindow` through `ImageEditorIntegration`) and
//! `TaskHelpers`' ways into it: the Image editor hotkey and menu (`OpenImageEditor`, the
//! start screen), a file (`AnnotateImageFromFile`, the notice's "Annotate image"), and a
//! task's picture (`AnnotateImage` in task mode, `BeautifyImage` with the Background
//! panel open). What the editor asks for (`ImageEditorCallbacks`: copy, save, save as,
//! upload; open, insert, paste, the clipboard, a URL) is done here; closing hands the
//! result back (`EditorTaskResult`): to the waiting task, or to `RunImageTask`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{ViewportBuilder, ViewportCommand, ViewportId, vec2};
use image::RgbaImage;
use modlight_core::messages;
use modlight_core::tasks::info::TaskMetadata;
use modlight_core::tasks::settings::ImageFormat;
use modlight_core::tasks::{TaskAnswer, TaskSettings};
use modlight_editor::editor::private_data::PrivateData;
use modlight_editor::editor::{Editor, EditorConfig, Request, TaskResult};
use modlight_editor::effects::ParamValue;
use modlight_editor::options::ImageEditorOptions;
use modlight_editor::ui::EditorView;
use tokio::sync::oneshot;

use crate::state::AppState;

/// Where the editor's result goes when its window closes.
pub enum Finish {
    /// A task waits for the picture (`TaskQuestion::Annotate`/`Beautify`).
    Task(oneshot::Sender<TaskAnswer>),
    /// `AnnotateImageAsync`: a picture that comes back runs as a new image task.
    RunImageTask,
}

/// One open editor window.
pub struct EditorSession {
    pub key: u64,
    pub editor: Editor,
    pub view: EditorView,
    finish: Option<Finish>,
    /// The settings of the hotkey or the task it was opened for; `None`: the default ones.
    settings: Option<TaskSettings>,
    /// The window asked to close and the editor agreed (`CloseRequested`).
    pub closed: bool,
    /// The title last given to the window.
    title: String,
    /// A save of this frame's requests could not write the picture.
    save_failed: bool,
    /// The options the window opened with: closing writes back only the members this
    /// window changed (upstream's windows share one live options object).
    opened_options: serde_json::Value,
    /// The window's size and state as it opened (`RememberWindowState`, `WindowWidth`,
    /// `WindowHeight`, `IsWindowMaximized`); the options follow the window afterwards.
    opened_window: (bool, f64, f64, bool),
}

impl EditorSession {
    /// The picture as the window shows it, and how many of its pixels make a point.
    fn shown(&mut self) -> Option<(RgbaImage, Option<f64>)> {
        let picture = self.editor.snapshot()?;
        Some((picture, self.editor.density()))
    }
}

/// The editor windows and their counter.
#[derive(Default)]
pub struct EditorWindows {
    pub sessions: Vec<EditorSession>,
    counter: u64,
    /// Cmd+V from the AppKit key monitor while an editor window had the focus.
    pub paste: bool,
    /// The annotation copied last, in whichever window.
    copied: Option<modlight_editor::model::Annotation>,
}

/// Pictures the editor opens but cannot write.
const READ_ONLY_FORMATS: [&str; 10] = [
    "heic", "heif", "avif", "jxl", "jp2", "ico", "icns", "svg", "psd", "tga",
];

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether Save can put the picture back where it was opened from. Upstream wrote a PNG
/// over a photo of any other kind, under the photo's own name; here Save then asks where,
/// as Save As does.
fn can_save_to(path: &Path) -> bool {
    !READ_ONLY_FORMATS.contains(&extension(path).as_str()) && !is_animation(path)
}

/// Whether a file has more pictures than the one the editor opened: a recording saved as a
/// GIF, of which Save would leave the first picture.
fn is_animation(path: &Path) -> bool {
    use image::AnimationDecoder;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let file = std::io::BufReader::new(file);
    match extension(path).as_str() {
        "gif" => image::codecs::gif::GifDecoder::new(file)
            .is_ok_and(|gif| gif.into_frames().take(2).filter(Result::is_ok).count() > 1),
        "webp" => {
            image::codecs::webp::WebPDecoder::new(file).is_ok_and(|webp| webp.has_animation())
        }
        "png" => image::codecs::png::PngDecoder::new(file)
            .is_ok_and(|png| png.is_apng().unwrap_or(false)),
        _ => false,
    }
}

/// Writes the picture over the one it was opened from. What was there is put back when the
/// new one does not fit on the disk: by then the old one has been cut to nothing.
fn overwrite(
    path: &Path,
    bytes: &[u8],
    write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let before = std::fs::read(path).ok();
    write(path, bytes).inspect_err(|_| {
        if let Some(before) = before
            && std::fs::read(path).is_ok_and(|now| now != before)
            && let Err(error) = std::fs::write(path, before)
        {
            log::warn!(
                "Modlight: {} could not be put back: {error}",
                path.display()
            );
        }
    })
}

/// `ImageHelpers.SaveImage` by the file's extension (`GetImageFormat`: png, jpg, jpeg,
/// jpe, jfif, gif, bmp, tif, tiff; PNG for anything else). Not upstream: `.webp` is a WebP
/// (lossless), not a PNG with that name.
pub fn encode_for_path(image: &RgbaImage, path: &Path, settings: &TaskSettings) -> Vec<u8> {
    let ext = extension(path);
    if ext == "webp" {
        return modlight_core::tasks::image::webp(image);
    }
    let format = match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => ImageFormat::JPEG,
        "gif" => ImageFormat::GIF,
        "bmp" => ImageFormat::BMP,
        "tif" | "tiff" => ImageFormat::TIFF,
        _ => ImageFormat::PNG,
    };
    let images = &settings.image_settings;
    modlight_core::tasks::image::save_image(
        image,
        format,
        images.image_png_bit_depth,
        images.image_jpeg_quality,
        images.image_gif_quality,
    )
}

/// The picture formats the open panels offer (`ImageFileFilter`), and what the system reads
/// for the app: an iPhone's photos.
const IMAGE_EXTENSIONS: [&str; 12] = [
    "png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif", "avif", "jxl",
];

use modlight_editor::editor::background::open_image as load_image;

/// The desktop picture for the Wallpaper background (`IDesktopWallpaperService`).
struct SystemWallpaper;

impl modlight_editor::editor::background::WallpaperService for SystemWallpaper {
    fn wallpaper(&self) -> Option<(String, modlight_editor::frame::ImageLayout)> {
        use modlight_editor::frame::ImageLayout;
        #[cfg(not(windows))]
        let (path, options) = crate::platform::editor::desktop_wallpaper()?;
        // `MapDesktopWallpaperLayout` from `NSImageScaling` (and clipping).
        #[cfg(not(windows))]
        let layout = match options.scaling {
            2 => ImageLayout::Center,
            1 => ImageLayout::Stretch,
            0 => ImageLayout::Fit,
            _ if options.allow_clipping => ImageLayout::Fill,
            _ => ImageLayout::Fit,
        };
        // Windows: the desktop's own style (`WindowsDesktopWallpaperService`, Fill when
        // it cannot be read); the editor draws Tile at the picture's size and Span
        // stretched, as upstream's `CreateImageBrush`.
        #[cfg(windows)]
        let (path, _) = crate::platform::editor::desktop_wallpaper()?;
        #[cfg(windows)]
        let layout = {
            use crate::platform::editor::WallpaperStyle as W;
            match crate::platform::editor::desktop_wallpaper_style() {
                Some(W::Fit) => ImageLayout::Fit,
                Some(W::Stretch) => ImageLayout::Stretch,
                Some(W::Tile) => ImageLayout::Tile,
                Some(W::Center) => ImageLayout::Center,
                Some(W::Span) => ImageLayout::Span,
                Some(W::Fill) | None => ImageLayout::Fill,
            }
        };
        Some((path.to_string_lossy().into_owned(), layout))
    }
}

/// The system's part of the editor: the system's cursors for cursor annotations, the
/// desktop picture, and the system's decoders (ImageIO, WIC) for formats the image crate
/// does not read, which the tools and the tasks use too. Real app only.
pub fn install_system_services() {
    modlight_editor::cursor::set_provider(Box::new(|cursor| {
        crate::platform::editor::cursor_image(cursor.name())
    }));
    modlight_editor::emoji::set_names_provider(Box::new(crate::platform::editor::emoji_names));
    modlight_editor::editor::background::set_wallpaper_service(Some(Box::new(SystemWallpaper)));
    modlight_core::image_decode::set_system_reader(crate::platform::editor::load_image);
}

impl AppState {
    /// `ToolsSettings.ImageEditorOptions` of the default task settings.
    pub fn editor_options(&self) -> ImageEditorOptions {
        let value = self
            .config
            .get("DefaultTaskSettings")
            .and_then(|d| d.get("ToolsSettings"))
            .and_then(|t| t.get("ImageEditorOptions"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        ImageEditorOptions::from_value(&value)
    }

    pub(crate) fn store_editor_options(&mut self, options: &ImageEditorOptions) {
        self.set_task_member(
            crate::task_pages::TaskTarget::Defaults,
            &["ToolsSettings", "ImageEditorOptions"],
            options.to_value(),
        );
    }

    /// `ShowEditorDialog`: a new editor window.
    pub fn open_editor(
        &mut self,
        image: Option<RgbaImage>,
        path: Option<PathBuf>,
        task_mode: bool,
        background_panel: bool,
        finish: Finish,
    ) {
        let config = EditorConfig {
            show_file_menu: true,
            show_options_button: true,
            show_task_buttons: true,
            use_continue_workflow: task_mode,
            show_bottom_toolbar: true,
            show_start_screen: !task_mode,
            open_background_panel: background_panel,
            background_previews: !self.env.qa && self.mode == crate::app::Mode::Normal,
            reads_text: true,
        };
        let options = self.editor_options();
        let opened_options = options.to_value();
        let opened_window = (
            options.remember_window_state,
            options.window_width,
            options.window_height,
            options.is_window_maximized,
        );
        let mut editor = Editor::new(options, config);
        let path_text = path.as_ref().map(|p| p.to_string_lossy().into_owned());
        match image {
            Some(image) => editor.load_image(image, path_text),
            None => {
                editor.image_file_path = path_text;
                if !task_mode {
                    editor.show_start_screen();
                }
            }
        }
        let mut view = EditorView::new();
        view.host_watches_paste = crate::platform::keys::monitoring();
        let windows = &mut self.windows.editors;
        editor.set_copied_annotation(windows.copied.clone());
        windows.counter += 1;
        windows.sessions.push(EditorSession {
            key: windows.counter,
            editor,
            view,
            finish: Some(finish),
            settings: None,
            closed: false,
            title: String::new(),
            save_failed: false,
            opened_options,
            opened_window,
        });
    }

    /// `TaskHelpers.OpenImageEditor(taskSettings)` after the selector: the start screen.
    pub fn open_image_editor_window(&mut self, settings: TaskSettings) {
        self.open_editor(None, None, false, false, Finish::RunImageTask);
        if let Some(session) = self.windows.editors.sessions.last_mut() {
            session.settings = Some(settings).filter(|settings| settings.hotkey.is_some());
        }
    }

    /// `AnnotateImageFromFile`.
    pub fn annotate_file(&mut self, path: &Path) {
        if !path.is_file() {
            let text = modlight_core::l10n::tf(
                modlight_core::l10n::s::TaskHelpers_FileDoesNotExist,
                &[path.display().to_string().into()],
            );
            self.notice(modlight_core::icons::INFO, &text, "", true);
            return;
        }
        // Not upstream: read off the windows' thread, and one that cannot be read is said
        // with why.
        let path = path.to_path_buf();
        self.rt.spawn_blocking(move || {
            let picture = crate::tools::files::read_image(&path);
            let scale = modlight_core::density::of_file(&path);
            move |state: &mut AppState, _ctx: &egui::Context| match picture {
                Ok(picture) => {
                    let finish = Finish::RunImageTask;
                    state.open_editor(Some(picture), Some(path), false, false, finish);
                    if let Some(session) = state.windows.editors.sessions.last_mut() {
                        session.editor.set_density(scale);
                    }
                }
                Err(error) => state.show_error(&error),
            }
        });
    }

    /// `TaskHelpers.AnnotateImage(…, taskMode: true)` (and `BeautifyImage` with the
    /// Background panel open): the task waits until the window closes. `settings` are the
    /// task's; `scale`: how many pixels make a point, of a picture of the screen.
    pub fn annotate_for_task(
        &mut self,
        image: Arc<RgbaImage>,
        settings: Option<TaskSettings>,
        scale: Option<f64>,
        background_panel: bool,
        reply: oneshot::Sender<TaskAnswer>,
    ) {
        self.open_editor(
            Some((*image).clone()),
            None,
            true,
            background_panel,
            Finish::Task(reply),
        );
        if let Some(session) = self.windows.editors.sessions.last_mut() {
            session.settings = settings;
            session.editor.set_density(scale);
        }
    }

    /// What one editor asked for this frame.
    pub fn editor_requests(&mut self, key: u64) {
        let Some(index) = self
            .windows
            .editors
            .sessions
            .iter()
            .position(|s| s.key == key)
        else {
            return;
        };
        let session = &mut self.windows.editors.sessions[index];
        let requests = session.editor.take_requests();
        session.save_failed = false;
        for request in requests {
            // The exit confirmation's "Yes" saves, then closes: not over a picture the
            // save could not write (upstream closed after its error message).
            if (request == Request::Close || request.replaces_picture())
                && self.session(key).is_some_and(|s| s.save_failed)
            {
                continue;
            }
            self.editor_request(key, request);
        }
    }

    fn session(&mut self, key: u64) -> Option<&mut EditorSession> {
        self.windows
            .editors
            .sessions
            .iter_mut()
            .find(|s| s.key == key)
    }

    fn editor_request(&mut self, key: u64, request: Request) {
        let headless = self.env.qa || self.mode != crate::app::Mode::Normal;
        let settings = self
            .session(key)
            .and_then(|s| s.settings.clone())
            .unwrap_or_else(|| self.default_task_settings());
        match request {
            Request::CopyImage => {
                let Some((image, scale)) = self.session(key).and_then(EditorSession::shown) else {
                    return;
                };
                self.effects
                    .push(crate::state::Effect::CopyImage(Arc::new(image), scale));
                if let Some(s) = self.session(key) {
                    s.editor.show_task_action_notification(
                        modlight_core::l10n::t(
                            modlight_core::l10n::editor::MainViewModel_ImageCopiedToClipboard,
                        ),
                        modlight_editor::ui::icons::ACTION_COPY,
                    );
                    s.editor.close_after_task_action();
                }
            }
            // `AutoCopyImageToClipboard`: only the host's copy handler runs.
            Request::AutoCopyImage => {
                if let Some((image, scale)) = self.session(key).and_then(EditorSession::shown) {
                    self.effects
                        .push(crate::state::Effect::CopyImage(Arc::new(image), scale));
                }
            }
            Request::Save | Request::SaveAs => {
                let mut save_as = matches!(request, Request::SaveAs);
                let Some((image, scale, current)) = self.session(key).and_then(|s| {
                    // What is still in an open text box belongs to the picture.
                    modlight_editor::editor::input::commit_text_edit(&mut s.editor);
                    let (image, scale) = s.shown()?;
                    Some((image, scale, s.editor.image_file_path.clone()))
                }) else {
                    return;
                };
                let default_path = match current.filter(|p| !p.is_empty()) {
                    Some(p) if can_save_to(Path::new(&p)) => PathBuf::from(p),
                    Some(p) => {
                        save_as = true;
                        Path::new(&p).with_extension("png")
                    }
                    None => {
                        let metadata = TaskMetadata {
                            image: Some(Arc::new(image.clone())),
                            ..TaskMetadata::default()
                        };
                        let folder = self
                            .uploads
                            .ctx
                            .screenshots_folder(&settings, Some(&metadata));
                        let counter = self
                            .uploads
                            .ctx
                            .auto_increment
                            .load(std::sync::atomic::Ordering::SeqCst);
                        let (name, next) = modlight_core::tasks::naming::file_name(
                            &settings,
                            Some(settings.image_settings.image_format.extension()),
                            Some(&metadata),
                            counter,
                        );
                        if next != counter {
                            self.set_name_counter(next);
                        }
                        // Not upstream, which wrote over a file that had the name: a
                        // pattern without a number or a time gives it to every picture.
                        modlight_core::tasks::naming::unique_file_path(&folder.join(name))
                    }
                };
                let path = if save_as && !headless {
                    let mut dialog = rfd::FileDialog::new()
                        .set_file_name(
                            default_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                        .add_filter("PNG", &["png"])
                        .add_filter("JPEG", &["jpg", "jpeg"])
                        .add_filter("GIF", &["gif"])
                        .add_filter("BMP", &["bmp"])
                        .add_filter("TIFF", &["tif", "tiff"])
                        .add_filter("WebP", &["webp"]);
                    if let Some(parent) = default_path.parent() {
                        dialog = dialog.set_directory(parent);
                    }
                    let Some(p) = dialog.save_file() else {
                        // Nothing was saved: the exit confirmation's "Yes" may have asked.
                        if let Some(s) = self.session(key) {
                            s.save_failed = true;
                        }
                        return;
                    };
                    p
                } else {
                    default_path
                };
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let mut bytes = encode_for_path(&image, &path, &settings);
                modlight_core::density::write(&mut bytes, scale);
                let written = if bytes.is_empty() {
                    Err("the picture could not be encoded".to_string())
                } else {
                    overwrite(&path, &bytes, |p, b| std::fs::write(p, b))
                        .map_err(|e| messages::io(&e))
                };
                if let Err(error) = written {
                    log::warn!("Modlight: the edited image could not be saved: {error}");
                    // `ImageHelpers.SaveImage`: `e.ShowError()`.
                    self.uploads.windows.messages.push_back(
                        crate::dialogs::message::MessageBox::new(
                            &format!(
                                "Modlight - {}",
                                modlight_core::l10n::t(modlight_core::l10n::s::Error)
                            ),
                            &format!("{}\n\n{error}", path.display()),
                            modlight_core::tasks::host::MessageIcon::Error,
                        ),
                    );
                    if let Some(s) = self.session(key) {
                        s.save_failed = true;
                    }
                    return;
                }
                let text = path.to_string_lossy().into_owned();
                if let Some(s) = self.session(key) {
                    s.editor.image_file_path = Some(text.clone());
                    s.editor.saved();
                    s.editor.options.add_recent_image_file(&text);
                    s.editor.saved_notification(&text, save_as);
                    s.editor.close_after_task_action();
                }
            }
            Request::Upload => {
                let Some((image, scale)) = self.session(key).and_then(EditorSession::shown) else {
                    return;
                };
                // `MainFormUploadImage`: an upload of the picture as it is.
                let mut upload = settings.clone();
                upload.after_capture_job =
                    modlight_core::tasks::settings::AfterCaptureTasks::UploadImageToHost;
                let ctx = self.uploads.ctx.clone();
                modlight_core::tasks::upload_manager::run_image_task(
                    &mut self.uploads.tasks,
                    image,
                    scale,
                    &upload,
                    &ctx,
                );
                self.editor_task_action_done(
                    key,
                    modlight_core::l10n::editor::MainViewModel_ImageIsUploading,
                    modlight_editor::ui::icons::ACTION_UPLOAD,
                );
            }
            // `TaskHelpers.PrintImage(image)` (phase 5, `tools::print`).
            Request::Print => {
                if let Some(image) = self.session(key).and_then(|s| s.editor.snapshot()) {
                    self.print_picture(image);
                    self.editor_task_action_done(
                        key,
                        modlight_core::l10n::editor::MainViewModel_ImagePrinted,
                        modlight_editor::ui::icons::ACTION_PRINT,
                    );
                }
            }
            // `TaskHelpers.PinToScreen(image)` (phase 5, `tools::pin`).
            Request::PinToScreen => {
                if let Some((image, scale)) = self.session(key).and_then(EditorSession::shown) {
                    self.pin_picture(std::sync::Arc::new(image), scale, &settings);
                    self.editor_task_action_done(
                        key,
                        modlight_core::l10n::editor::MainViewModel_ImagePinnedToScreen,
                        modlight_editor::ui::icons::ACTION_PIN_TO_SCREEN,
                    );
                }
            }
            // The screen colour picker (phase 5, `tools::editor_hooks`).
            Request::PickScreenColor(target) => self.editor_pick_screen_color(key, target),
            Request::NewImage => {
                if let Some(s) = self.session(key) {
                    s.editor.show_new_image_dialog();
                }
            }
            Request::OpenImage
            | Request::InsertImage
            | Request::ReplaceImage(_)
            | Request::BrowseBackgroundImage
            | Request::BrowseEffectFile(_) => {
                if headless {
                    return;
                }
                let panel = rfd::FileDialog::new();
                // Not upstream: "Particles" asks for a folder of pictures, and only a file
                // could be picked, with which it draws nothing.
                let picked = match &request {
                    Request::BrowseEffectFile(param) if param == "image_folder" => {
                        panel.pick_folder()
                    }
                    _ => panel
                        .add_filter(
                            modlight_core::l10n::t(modlight_core::l10n::s::MySpace_KindImage),
                            &IMAGE_EXTENSIONS,
                        )
                        .pick_file(),
                };
                if let Some(path) = picked {
                    self.editor_file_chosen(key, request, &path);
                }
            }
            // `OnLoadRecentFileRequested`: a file that is gone leaves the recent list.
            Request::OpenRecent(path) => {
                if !Path::new(&path).is_file() {
                    if let Some(s) = self.session(key) {
                        s.editor.remove_recent_image_file(&path);
                        s.editor.start_screen_status(&modlight_core::l10n::tf(
                            modlight_core::l10n::editor::EditorView_FileNoLongerExistsFormat,
                            &[path.as_str().into()],
                        ));
                    }
                    return;
                }
                self.editor_file_chosen(key, Request::OpenRecent(path.clone()), Path::new(&path));
            }
            Request::LoadFromClipboard | Request::Paste => {
                let paste = matches!(request, Request::Paste);
                let found = self.clipboard_picture();
                let Some(s) = self.session(key) else {
                    return;
                };
                match (found, paste) {
                    (Some((image, path, _)), true) => s.editor.insert_external_image(image, path),
                    (Some((image, path, scale)), false) => {
                        s.editor.modal = None;
                        s.editor.load_bitmap(image, path);
                        s.editor.set_density(scale);
                    }
                    // Nothing outside: the editor's own copied annotation.
                    (None, true) => s.editor.paste_annotation(),
                    (None, false) => s.editor.start_screen_status(modlight_core::l10n::t(
                        modlight_core::l10n::editor::EditorView_ClipboardDoesNotContainImage,
                    )),
                }
            }
            Request::LoadFromUrl(url) => {
                self.rt.spawn(async move {
                    let result = download_image(&url).await;
                    move |state: &mut AppState, _: &egui::Context| {
                        state.editor_url_loaded(key, &url, result)
                    }
                });
            }
            // An annotation was copied. Not upstream: the other windows can paste it too.
            Request::ClearClipboard => {
                self.effects.push(crate::state::Effect::ClearClipboard);
                let session = self.session(key);
                let copied = session.and_then(|s| s.editor.copied_annotation().cloned());
                let windows = &mut self.windows.editors;
                for other in windows.sessions.iter_mut().filter(|s| s.key != key) {
                    other.editor.set_copied_annotation(copied.clone());
                }
                windows.copied = copied;
            }
            Request::FindPrivateData => self.editor_find_private_data(key),
            Request::Close => {
                if let Some(s) = self.session(key) {
                    s.closed = true;
                }
            }
        }
    }

    /// `Request::FindPrivateData`: the picture's text is read off the windows' thread.
    fn editor_find_private_data(&mut self, key: u64) {
        let reader = self.private_data_reader();
        let Some(session) = self.session(key) else {
            return;
        };
        let generation = session.editor.core.generation();
        let Some(image) = session.editor.core.source().cloned() else {
            return;
        };
        self.rt.spawn_blocking(move || {
            let found = reader.find(&image);
            move |state: &mut AppState, _: &egui::Context| {
                let Some(session) = state.session(key) else {
                    return;
                };
                if let Err(error) = &found {
                    log::warn!("the text of the picture could not be read: {error}");
                }
                let found = found.map(|(places, kinds)| PrivateData {
                    generation,
                    places,
                    kinds,
                });
                session.editor.private_data_found(found);
            }
        });
    }

    /// The clipboard's picture, or the first picture file on it with its path
    /// (`PasteImageFromClipboard`), and how many of its pixels make a point when it says.
    pub(crate) fn clipboard_picture(&mut self) -> Option<(RgbaImage, Option<String>, Option<f64>)> {
        use modlight_core::tasks::upload_manager::ClipboardContent;
        match self.read_clipboard()? {
            ClipboardContent::Image(image, scale) => Some((image, None, scale)),
            ClipboardContent::Files(files) => files
                .iter()
                .filter(|f| {
                    f.extension()
                        .map(|e| e.to_string_lossy().to_ascii_lowercase())
                        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()) || e == "ico")
                })
                .find_map(|f| {
                    let name = f.to_string_lossy().into_owned();
                    Some((
                        load_image(f)?,
                        Some(name),
                        modlight_core::density::of_file(f),
                    ))
                }),
            _ => None,
        }
    }

    /// The end of the start screen's "Load image from URL" (`OnLoadFromUrlRequested`):
    /// the picture opens, or the start screen says what went wrong. Only while the start
    /// screen still waits for it: a person who left it meanwhile (closed it, opened or
    /// made a picture) keeps their work, which upstream replaced without asking, and one
    /// who cancelled and gave another address gets that one's picture.
    fn editor_url_loaded(&mut self, key: u64, url: &str, result: Result<RgbaImage, String>) {
        let Some(s) = self.session(key) else {
            return;
        };
        let waiting = matches!(
            &s.editor.modal,
            Some(modlight_editor::editor::Modal::StartScreen(screen))
                if screen.url_loading && screen.url.trim() == url
        );
        if !waiting {
            log::info!("Modlight: a picture downloaded after its start screen was left is dropped");
            return;
        }
        match result {
            Ok(image) => {
                s.editor.modal = None;
                s.editor.load_bitmap(image, None);
            }
            Err(message) => s.editor.start_screen_status(&message),
        }
    }

    fn editor_file_chosen(&mut self, key: u64, request: Request, path: &Path) {
        let text = path.to_string_lossy().into_owned();
        if let Request::BrowseBackgroundImage = request {
            if let Some(s) = self.session(key) {
                s.editor.set_background_image(&text);
            }
            return;
        }
        // The effects read it themselves, and say nothing about one they cannot read.
        if let Request::BrowseEffectFile(param) = &request
            && (path.is_dir() || load_image(path).is_some())
        {
            if let Some(s) = self.session(key) {
                s.editor.set_effect_value(param, ParamValue::Text(text));
            }
            return;
        }
        let Some(image) = load_image(path) else {
            if let Some(s) = self.session(key) {
                // A recent file always answers on the start screen (`ShowStartScreenStatus`
                // opens it).
                if matches!(request, Request::OpenRecent(_)) {
                    s.editor.show_start_screen();
                }
                s.editor.picture_unreadable(&text);
            }
            return;
        };
        let Some(s) = self.session(key) else {
            return;
        };
        match request {
            Request::InsertImage => s.editor.insert_external_image(image, Some(text)),
            Request::ReplaceImage(id) => s.editor.replace_image(id, image, Some(text)),
            _ => {
                s.editor.modal = None;
                s.editor.load_bitmap(image, Some(text.clone()));
                s.editor.set_density(modlight_core::density::of_file(path));
                s.editor.opened_notification(&text);
            }
        }
    }

    /// After Upload, Print and Pin to screen (`UploadCommand`, `PrintCommand`,
    /// `PinToScreenCommand`): their notice, then `CloseAfterTaskActionIfEnabled`.
    fn editor_task_action_done(&mut self, key: u64, notice: modlight_core::l10n::Key, icon: char) {
        if let Some(s) = self.session(key) {
            s.editor
                .show_task_action_notification(modlight_core::l10n::t(notice), icon);
            s.editor.close_after_task_action();
        }
    }

    /// The window closed: the options are kept and the result goes where it is owed.
    pub fn close_editor(&mut self, key: u64) {
        let Some(index) = self
            .windows
            .editors
            .sessions
            .iter()
            .position(|s| s.key == key)
        else {
            return;
        };
        let mut session = self.windows.editors.sessions.remove(index);
        let result = match session.editor.task_result {
            TaskResult::Continue => session.editor.snapshot(),
            TaskResult::ContinueNoSave => session.editor.source_image(),
            TaskResult::None | TaskResult::Cancel => None,
        };
        // Only what this window changed: another editor window (or the settings) may have
        // stored changes of its own since this one opened.
        let changed = session.editor.options.to_value();
        let mut stored = self.editor_options().to_value();
        if let (Some(changed), Some(opened), Some(target)) = (
            changed.as_object(),
            session.opened_options.as_object(),
            stored.as_object_mut(),
        ) {
            for (member, value) in changed {
                if opened.get(member) != Some(value) {
                    target.insert(member.clone(), value.clone());
                }
            }
        }
        self.store_editor_options(&ImageEditorOptions::from_value(&stored));
        match session.finish.take() {
            Some(Finish::Task(reply)) => {
                let _ = reply.send(TaskAnswer::Annotated(result.map(Arc::new)));
            }
            Some(Finish::RunImageTask) => {
                if let Some(image) = result {
                    let settings = session
                        .settings
                        .unwrap_or_else(|| self.default_task_settings());
                    self.run_image_task(crate::capture_flow::PendingImage {
                        metadata: TaskMetadata {
                            image: Some(Arc::new(image)),
                            scale: session.editor.density(),
                            ..TaskMetadata::default()
                        },
                        settings,
                        file: None,
                        skip_quick_menu: false,
                    });
                }
            }
            None => {}
        }
    }
}

/// The most an address opened in the editor may send: far more than any picture the
/// decoding limits let through, far less than would exhaust memory.
const MAX_URL_IMAGE_BYTES: usize = 256 * 1024 * 1024;

/// `RequestLoadFromUrl`: the picture behind an address, with upstream's messages
/// (`OnLoadFromUrlRequested`): a failed download says why, anything that does not decode
/// is "not a valid image".
async fn download_image(url: &str) -> Result<RgbaImage, String> {
    use modlight_core::l10n::{editor, tf};
    let failed = |message: String| {
        tf(
            editor::EditorView_FailedToDownloadImageFormat,
            &[message.into()],
        )
    };
    let client = modlight_core::components::net::file_client().map_err(failed)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| failed(messages::web(e)))?;
    if !response.status().is_success() {
        return Err(failed(response.status().to_string()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| failed(messages::web(e)))?
    {
        if bytes.len() + chunk.len() > MAX_URL_IMAGE_BYTES {
            log::warn!("Modlight: the editor stopped a download past {MAX_URL_IMAGE_BYTES} bytes.");
            return Err(not_an_image());
        }
        bytes.extend_from_slice(&chunk);
    }
    decode_downloaded(&bytes)
}

fn not_an_image() -> String {
    modlight_core::l10n::t(modlight_core::l10n::editor::EditorView_UrlDoesNotPointToValidImage)
        .to_string()
}

/// The downloaded bytes as a picture, under the app's decoding limits.
fn decode_downloaded(bytes: &[u8]) -> Result<RgbaImage, String> {
    modlight_core::image_decode::from_bytes(bytes)
        .map(|i| i.into_rgba8())
        .map_err(|error| {
            log::warn!("Modlight: the editor could not open a downloaded picture: {error}");
            not_an_image()
        })
}

/// The window builder: the saved size when "Remember window state" is on, otherwise
/// maximised (`WindowState="Maximized"`). Always the size the window opened with: the
/// options follow the window every frame, and egui resizes a window whose builder's
/// size changed, which fought a resize by hand.
fn builder(session: &EditorSession) -> ViewportBuilder {
    let (remember, width, height, maximized) = session.opened_window;
    let remember = remember && width > 0.0 && height > 0.0;
    let mut builder = ViewportBuilder::default()
        .with_title(session.editor.window_title())
        .with_min_inner_size(vec2(640.0, 420.0));
    if remember {
        builder = builder
            .with_inner_size(vec2(width as f32, height as f32))
            .with_maximized(maximized);
    } else {
        builder = builder
            .with_inner_size(vec2(1280.0, 720.0))
            .with_maximized(true);
    }
    builder
}

/// Draws one editor into `ui` (the window's content, and the QA shots).
pub fn editor_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    colors: &modlight_editor::ui::Colors,
) {
    session.view.show(ui, &mut session.editor, colors);
}

/// An editor's native window.
pub fn viewport_id(key: u64) -> ViewportId {
    ViewportId::from_hash_of(("image-editor", key))
}

impl EditorSession {
    /// Picture files dropped from Finder (`OnDrop`): the picture when there is none yet, an
    /// inserted image otherwise.
    fn files_dropped(&mut self, files: &[PathBuf]) {
        for path in files {
            let kind = extension(path);
            if !IMAGE_EXTENSIONS.contains(&kind.as_str()) && kind != "ico" {
                continue;
            }
            let text = path.to_string_lossy().into_owned();
            let Some(image) = load_image(path) else {
                self.editor.picture_unreadable(&text);
                continue;
            };
            if self.editor.has_image() {
                self.editor.insert_external_image(image, Some(text));
            } else {
                self.editor.modal = None;
                self.editor.load_bitmap(image, Some(text));
                self.editor
                    .set_density(modlight_core::density::of_file(path));
            }
            break;
        }
    }
}

/// Every editor window, each its own native window. Called from the app's viewports.
pub fn editor_viewports(state: &mut AppState, ctx: &egui::Context) {
    if state.windows.editors.sessions.is_empty() {
        return;
    }
    let colors = modlight_editor::ui::Colors::new(&state.theme);
    let keys: Vec<u64> = state
        .windows
        .editors
        .sessions
        .iter()
        .map(|s| s.key)
        .collect();
    for key in keys {
        let paste = state.windows.editors.paste;
        let Some(session) = state.session(key) else {
            continue;
        };
        let builder = builder(session);
        let title = session.editor.window_title();
        let focused_paste = ctx.show_viewport_immediate(viewport_id(key), builder, |ui, _| {
            let ctx = ui.ctx().clone();
            // Closing the window asks the editor first (`OnClosing` → `RequestClose`).
            if ctx.input(|i| i.viewport().close_requested()) && !session.closed {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                session.editor.request_close(true);
            }
            if session.title != title {
                session.title = title.clone();
                ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            }
            let dropped: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect()
            });
            session.files_dropped(&dropped);
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
            if paste && focused {
                session.view.paste_shortcut(&mut session.editor);
            }
            // "Remember window state": the size of the normal window and whether it is
            // maximised.
            let (inner, maximized) = ctx.input(|i| {
                (
                    i.viewport().inner_rect,
                    i.viewport().maximized.unwrap_or(false),
                )
            });
            if session.editor.options.remember_window_state {
                session.editor.options.is_window_maximized = maximized;
                if let Some(inner) = inner.filter(|_| !maximized) {
                    session.editor.options.window_width = inner.width() as f64;
                    session.editor.options.window_height = inner.height() as f64;
                }
            }
            editor_ui(ui, session, &colors);
            paste && focused
        });
        if focused_paste {
            state.windows.editors.paste = false;
        }
        state.editor_requests(key);
        if state.session(key).is_some_and(|s| s.closed) {
            state.close_editor(key);
        }
    }
    // A paste nobody took is dropped.
    state.windows.editors.paste = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor_state(image: Option<RgbaImage>, task_mode: bool) -> (AppState, u64) {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.open_editor(image, None, task_mode, false, Finish::RunImageTask);
        let key = state.windows.editors.sessions.last().unwrap().key;
        (state, key)
    }

    fn copies(state: &AppState) -> usize {
        state
            .effects
            .iter()
            .filter(|e| matches!(e, crate::state::Effect::CopyImage(..)))
            .count()
    }

    /// `AutoCopyImageToClipboard` only hands the picture to the clipboard
    /// (`RequestCopyToClipboardAsync`): no "copied" notice, and with "Close editor after
    /// task" on the editor stays open (the Copy command's own close would end a capture's
    /// annotate step before anything was drawn).
    #[test]
    fn auto_copy_copies_without_the_copy_commands_notice_or_closing() {
        let image = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        let (mut state, key) = editor_state(Some(image), true);
        {
            let s = state.session(key).unwrap();
            s.editor.options.auto_copy_image_to_clipboard = true;
            s.editor.options.auto_close_editor_on_task = true;
            let _ = s.editor.take_requests();
            let mut r = modlight_editor::model::Annotation::rectangle();
            r.end = modlight_editor::geom::Point::new(10.0, 10.0);
            s.editor.core.add_annotation(r);
            s.editor.pump();
        }
        state.editor_requests(key);
        assert_eq!(copies(&state), 1);
        let s = state.session(key).unwrap();
        assert!(!s.closed, "an automatic copy must not close the editor");
        assert_eq!(s.editor.task_result, TaskResult::None);
        assert!(s.editor.notification.is_none());
    }

    /// The editor of a hotkey (or of a capture made with one) works with that hotkey's
    /// settings: its folder and format, and its after-capture tasks for the picture that
    /// comes out. Everything went by the default settings.
    #[test]
    fn the_editor_keeps_the_settings_it_was_opened_with() {
        use modlight_core::tasks::settings::AfterCaptureTasks;
        let picture = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut settings = state.default_task_settings();
        settings.hotkey = Some(7);
        settings.override_screenshots_folder = true;
        settings.screenshots_folder = Some(dir.path().to_string_lossy().into_owned());
        settings.image_settings.image_format = ImageFormat::BMP;
        settings.after_capture_job = AfterCaptureTasks::SaveImageToFile;
        let saved = |state: &mut AppState, key| {
            state.session(key).unwrap().editor.request(Request::Save);
            state.editor_requests(key);
            let session = state.session(key).unwrap();
            PathBuf::from(session.editor.image_file_path.clone().unwrap())
        };

        // The "Image editor" hotkey.
        state.execute_job(
            modlight_core::hotkeys::HotkeyType::ImageEditor,
            settings.clone(),
        );
        let key = state.windows.editors.sessions.last().unwrap().key;
        let session = state.session(key).unwrap();
        session.editor.close_modal();
        session.editor.load_image(picture.clone(), None);
        let path = saved(&mut state, key);
        assert!(path.starts_with(dir.path()), "{path:?}");
        assert_eq!(extension(&path), "bmp");
        state.session(key).unwrap().editor.task_result = TaskResult::Continue;
        let before = state.uploads.tasks.tasks.len();
        state.close_editor(key);
        let task = &state.uploads.tasks.tasks[before];
        assert_eq!(
            task.info().settings.after_capture_job,
            AfterCaptureTasks::SaveImageToFile
        );

        // "Annotate image" of a capture made with the hotkey.
        let (reply, _answer) = oneshot::channel();
        state.annotate_for_task(Arc::new(picture), Some(settings), None, false, reply);
        let key = state.windows.editors.sessions.last().unwrap().key;
        let path = saved(&mut state, key);
        assert!(path.starts_with(dir.path()), "{path:?}");
    }

    /// The picture's text is read on another thread, and the answer finds its editor.
    #[test]
    fn private_data_is_looked_for_and_covered() {
        let image = RgbaImage::from_fn(400, 60, |x, y| {
            let mark = x % 5 == 0 && (6..24).contains(&(y % 30));
            image::Rgba(if mark { [0, 0, 0, 255] } else { [255; 4] })
        });
        let (mut state, key) = editor_state(Some(image), false);
        state.tools.qa_ocr_text = Some("Write to ola@example.com\nThe weather is fine".into());
        state.session(key).unwrap().editor.cover_private_data();
        state.editor_requests(key);
        crate::myspace::actions::tests::settle(&mut state, |state| {
            let editor = &state.windows.editors.sessions[0].editor;
            !editor.is_covering()
        });
        let editor = &state.session(key).unwrap().editor;
        assert_eq!(editor.core.annotations().len(), 1);
        let covered = editor.core.annotations()[0].bounds();
        assert!(covered.left > 30.0 && covered.right < 130.0, "{covered:?}");
        assert!(covered.bottom < 30.0, "{covered:?}");
        let said = &editor.notification.as_ref().unwrap().message;
        assert!(said.contains("1 (e-mail)"), "{said}");
    }

    /// Print and Pin to screen are task actions (`PrintCommand`, `PinToScreenCommand`):
    /// their notice, and the editor closes when "Close editor after task" is on.
    #[test]
    fn print_and_pin_show_their_notice_and_close_when_asked() {
        use modlight_core::l10n::{editor as s, t};
        for (request, notice) in [
            (Request::Print, t(s::MainViewModel_ImagePrinted)),
            (
                Request::PinToScreen,
                t(s::MainViewModel_ImagePinnedToScreen),
            ),
        ] {
            let image = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
            let (mut state, key) = editor_state(Some(image), false);
            {
                let session = state.session(key).unwrap();
                let _ = session.editor.take_requests();
                session.editor.request(request.clone());
            }
            state.editor_requests(key);
            let session = state.session(key).unwrap();
            assert_eq!(
                session
                    .editor
                    .notification
                    .as_ref()
                    .map(|n| n.message.as_str()),
                Some(notice),
                "{request:?}"
            );
            assert_eq!(session.editor.task_result, TaskResult::None);

            session.editor.options.auto_close_editor_on_task = true;
            session.editor.request(request.clone());
            state.editor_requests(key);
            let session = state.session(key).unwrap();
            assert_eq!(
                session.editor.task_result,
                TaskResult::Cancel,
                "{request:?}"
            );
            assert!(session.editor.take_requests().contains(&Request::Close));
        }
    }

    /// Upstream's editors share one live `ImageEditorOptions`. Here each window works on
    /// a copy, and closing one writes back only what that window changed, so two
    /// windows (or the settings) do not undo each other's changes.
    #[test]
    fn two_editor_windows_keep_each_others_option_changes() {
        let image = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        let (mut state, a) = editor_state(Some(image.clone()), false);
        state.open_editor(Some(image), None, false, false, Finish::RunImageTask);
        let b = state.windows.editors.sessions.last().unwrap().key;
        state.session(a).unwrap().editor.options.thickness = 9;
        state.session(b).unwrap().editor.options.quick_crop = false;
        state.close_editor(a);
        state.close_editor(b);
        let options = state.editor_options();
        assert_eq!(
            options.thickness, 9,
            "the first window's change was overwritten"
        );
        assert!(!options.quick_crop);
    }

    /// A save that fails says so (`ImageHelpers.SaveImage` shows the error), and the exit
    /// confirmation's "Yes" (save, then close) leaves the editor open instead of closing
    /// over the unsaved picture.
    #[test]
    fn a_failed_save_says_so_and_keeps_the_editor_open() {
        let image = RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        let (mut state, key) = editor_state(Some(image), false);
        let dir = tempfile::tempdir().unwrap();
        // A file where the folder should be: neither the folder nor the file can be made.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let target = blocker.join("out.png").to_string_lossy().into_owned();
        {
            let session = state.session(key).unwrap();
            session.editor.image_file_path = Some(target.clone());
            session.editor.is_dirty = true;
            session.editor.confirmation_answer(Some(true));
        }
        let messages = state.uploads.windows.messages.len();
        state.editor_requests(key);
        assert_eq!(state.uploads.windows.messages.len(), messages + 1);
        let session = state.session(key).unwrap();
        assert!(!session.closed, "the editor closed over an unsaved picture");
        assert!(session.editor.is_dirty);
        assert!(session.editor.take_requests().is_empty());
    }

    /// A picture saved while an effect is only previewed has the effect in its file. Its
    /// Cancel then leaves the two different, and closing asks: it did not, and the file kept
    /// the effect that had been cancelled.
    #[test]
    fn an_effect_cancelled_after_a_save_is_a_change() {
        let image = RgbaImage::from_pixel(8, 8, image::Rgba([200, 100, 50, 255]));
        let (mut state, key) = editor_state(Some(image), false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        let red = || image::open(&path).unwrap().to_rgba8().get_pixel(0, 0).0[0];
        let editor = &mut state.session(key).unwrap().editor;
        editor.image_file_path = Some(path.to_string_lossy().into_owned());
        editor.run_effect("brightness");
        editor.set_effect_value("amount", ParamValue::Number(20.0));
        editor.request(Request::Save);
        state.editor_requests(key);
        assert_eq!(red(), 251, "saved as it is shown");
        let editor = &mut state.session(key).unwrap().editor;
        assert!(!editor.asks_about_changes(), "just saved");
        editor.close_effects_panel();
        assert!(editor.asks_about_changes(), "the file has the effect");
        // Saved again, and an effect cancelled that no save has seen: nothing to ask.
        editor.request(Request::Save);
        state.editor_requests(key);
        assert_eq!(red(), 200);
        let editor = &mut state.session(key).unwrap().editor;
        editor.run_effect("brightness");
        editor.set_effect_value("amount", ParamValue::Number(20.0));
        editor.close_effects_panel();
        assert!(!editor.asks_about_changes());
    }

    /// Text still in its box when the app quits, its window closes or the picture is saved
    /// is part of the picture. None of them takes the focus from the box, so the text was
    /// gone without a question, and was not in the file.
    #[test]
    fn text_still_in_its_box_is_asked_about_and_saved() {
        use modlight_editor::editor::{Button, Modifiers, input};
        use modlight_editor::geom::Point;
        let white = image::Rgba([255, 255, 255, 255]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        let written = || {
            let saved = image::open(&path).unwrap().to_rgba8();
            saved.pixels().any(|p| *p != white)
        };
        let typing = || {
            let image = RgbaImage::from_pixel(200, 100, white);
            let (mut state, key) = editor_state(Some(image), false);
            let editor = &mut state.session(key).unwrap().editor;
            editor.image_file_path = Some(path.to_string_lossy().into_owned());
            editor.select_tool(modlight_editor::model::EditorTool::Text);
            let at = Point::new(20.0, 20.0);
            input::pointer_pressed(editor, at, Button::Left, Modifiers::NONE, 1);
            editor.text_editing.as_mut().expect("a text box").text = "Hello".into();
            (state, key)
        };
        let ctx = egui::Context::default();
        let (mut state, key) = typing();
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the text");
        let editor = &mut state.session(key).unwrap().editor;
        assert!(editor.confirms_closing());
        editor.confirmation_answer(Some(true));
        state.editor_requests(key);
        assert!(written(), "Yes saved the picture without the text");
        assert!(state.quit_step(false, &ctx));

        std::fs::remove_file(&path).unwrap();
        let (mut state, key) = typing();
        state.session(key).unwrap().editor.request(Request::Save);
        state.editor_requests(key);
        assert!(written(), "saved without the text");
        assert!(!state.session(key).unwrap().editor.asks_about_changes());
    }

    /// `OnLoadRecentFileRequested`: a recent file that is no longer there leaves the
    /// list (the options' and the start screen's) and the start screen says so.
    #[test]
    fn a_recent_file_that_is_gone_leaves_the_list() {
        use modlight_core::l10n::{editor as s, tf};
        use modlight_editor::editor::Modal;
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone.png").to_string_lossy().into_owned();
        let kept = dir.path().join("kept.png");
        RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .save(&kept)
            .unwrap();
        let kept = kept.to_string_lossy().into_owned();
        let (mut state, key) = editor_state(None, false);
        {
            let session = state.session(key).unwrap();
            session.editor.options.recent_image_files = vec![gone.clone(), kept.clone()];
            session.editor.close_modal();
            session.editor.show_start_screen();
            session.editor.request(Request::OpenRecent(gone.clone()));
        }
        state.editor_requests(key);
        let session = state.session(key).unwrap();
        assert_eq!(
            session.editor.options.recent_image_files,
            vec![kept.clone()]
        );
        let Some(Modal::StartScreen(screen)) = &session.editor.modal else {
            panic!("the start screen shows the reason");
        };
        assert_eq!(screen.recent_files, vec![kept.clone()]);
        assert_eq!(
            screen.status.as_deref(),
            Some(
                tf(
                    s::EditorView_FileNoLongerExistsFormat,
                    &[gone.as_str().into()]
                )
                .as_str()
            )
        );

        // The one that is there opens.
        session.editor.request(Request::OpenRecent(kept.clone()));
        state.editor_requests(key);
        let session = state.session(key).unwrap();
        assert!(session.editor.modal.is_none());
        assert_eq!(session.editor.image_size(), (4, 4));
        assert_eq!(
            session.editor.image_file_path.as_deref(),
            Some(kept.as_str())
        );
    }

    /// "Remember window state" stores the window's size every frame, and the window's
    /// builder was made from that stored size. egui turns a builder whose size changed
    /// into a resize of the window, so each frame of a resize by hand asked for the size
    /// of the frame before and the window fought the pointer. The builder keeps the
    /// size the window opened with.
    #[test]
    fn the_window_builder_keeps_the_size_it_opened_with() {
        let (mut state, key) = editor_state(None, false);
        let s = state.session(key).unwrap();
        let opened = builder(s);
        // What `editor_viewports` writes while the window is resized by hand.
        s.editor.options.is_window_maximized = false;
        s.editor.options.window_width = 900.0;
        s.editor.options.window_height = 500.0;
        let now = builder(s);
        assert_eq!(now.inner_size, opened.inner_size);
        assert_eq!(now.maximized, opened.maximized);
    }

    /// A download started on the start screen that ends after the person left it (closed
    /// the start screen, opened or made a picture and began drawing) is dropped. It
    /// replaced that picture with its annotations and history (no question, no undo), or,
    /// when it failed, brought the start screen back over the work.
    #[test]
    fn a_late_url_download_leaves_the_work_alone() {
        use modlight_editor::editor::Modal;
        let (mut state, key) = editor_state(None, false);
        let (first, second) = ("https://example.com/1.png", "https://example.com/2.png");
        let start_loading = |state: &mut AppState, url: &str| {
            let s = state.session(key).unwrap();
            s.editor.show_start_screen();
            if let Some(Modal::StartScreen(screen)) = &mut s.editor.modal {
                screen.url = format!("{url} ");
                screen.url_loading = true;
            }
        };
        start_loading(&mut state, first);
        {
            let s = state.session(key).unwrap();
            s.editor.close_modal();
            s.editor.load_image(
                RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255])),
                None,
            );
            let mut r = modlight_editor::model::Annotation::rectangle();
            r.end = modlight_editor::geom::Point::new(10.0, 10.0);
            s.editor.core.add_annotation(r);
        }
        let downloaded = RgbaImage::from_pixel(20, 10, image::Rgba([9, 9, 9, 255]));
        state.editor_url_loaded(key, first, Ok(downloaded.clone()));
        let s = state.session(key).unwrap();
        assert_eq!(s.editor.image_size(), (40, 30), "the work was replaced");
        assert_eq!(s.editor.core.annotations().len(), 1);
        state.editor_url_loaded(key, first, Err("timed out".into()));
        assert!(state.session(key).unwrap().editor.modal.is_none());

        // Still waiting on the start screen: the picture opens. Not the one of an address
        // cancelled for another, which came first and was taken for it.
        start_loading(&mut state, second);
        state.editor_url_loaded(key, first, Ok(RgbaImage::new(7, 7)));
        state.editor_url_loaded(key, first, Err("timed out".into()));
        state.editor_url_loaded(key, second, Ok(downloaded));
        let s = state.session(key).unwrap();
        assert_eq!(s.editor.image_size(), (20, 10));
        assert!(s.editor.modal.is_none());
    }

    /// `ImageHelpers.GetImageFormat`: `.jpe` and `.jfif` are JPEG as well. Saving a
    /// picture opened from `photo.jfif` (a browser's usual name for a saved JPEG) wrote
    /// PNG bytes under that name.
    #[test]
    fn jfif_and_jpe_names_are_saved_as_jpeg() {
        let settings = modlight_core::tasks::TaskSettings::default();
        let image = RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
        for name in ["photo.jfif", "photo.JPE", "photo.jpeg"] {
            let bytes = encode_for_path(&image, Path::new(name), &settings);
            assert_eq!(bytes.get(..3), Some(&[0xFF, 0xD8, 0xFF][..]), "{name}");
        }
        let png = encode_for_path(&image, Path::new("photo.xyz"), &settings);
        assert_eq!(png.get(1..4), Some(&b"PNG"[..]));
    }

    /// Saving a picture opened from `photo.webp` wrote a PNG under that name.
    #[test]
    fn a_webp_is_saved_as_a_webp() {
        let settings = modlight_core::tasks::TaskSettings::default();
        let image = RgbaImage::from_fn(9, 7, |x, y| {
            image::Rgba([x as u8 * 20, y as u8 * 30, 3, 255 - x as u8 * 25])
        });
        let bytes = encode_for_path(&image, Path::new("photo.WebP"), &settings);
        assert_eq!(bytes.get(8..12), Some(&b"WEBP"[..]));
        let read = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(read, image);
        // One side longer than the format allows is an error, not a cut picture.
        let long = RgbaImage::new(16_385, 1);
        assert!(encode_for_path(&long, Path::new("long.webp"), &settings).is_empty());
    }

    /// A photo the editor reads through the system but cannot write (`.heic`) stays as it
    /// is: Save goes to a `.png` beside it. Upstream wrote a PNG over it.
    #[test]
    fn save_leaves_a_photo_it_cannot_write_alone() {
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("photo.HEIC");
        std::fs::write(&photo, b"the original").unwrap();
        let image = RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
        let (mut state, key) = editor_state(Some(image), false);
        let s = state.session(key).unwrap();
        s.editor.image_file_path = Some(photo.to_string_lossy().into_owned());
        s.editor.request(Request::Save);
        state.editor_requests(key);
        assert_eq!(std::fs::read(&photo).unwrap(), b"the original");
        let png = folder.path().join("photo.png");
        assert_eq!(std::fs::read(&png).unwrap().get(1..4), Some(&b"PNG"[..]));
        // The next Save goes on with the new file.
        let path = &state.session(key).unwrap().editor.image_file_path;
        assert_eq!(path.as_deref(), png.to_str());
    }

    /// A capture of a Retina screen opened from its file, saved and copied: it has the size
    /// it had on the screen as before, until it is made smaller.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_edited_capture_keeps_its_size() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("capture.png");
        let image = RgbaImage::from_pixel(80, 40, image::Rgba([1, 2, 3, 255]));
        let png = modlight_core::tasks::image::png_at(&image, Some(2.0));
        std::fs::write(&path, png).unwrap();
        let said = || modlight_core::density::of_file(&path);
        let (mut state, key) = editor_state(None, false);
        let recent = Request::OpenRecent(path.to_string_lossy().into_owned());
        let save = |state: &mut AppState| {
            state.effects.clear();
            let editor = &mut state.session(key).unwrap().editor;
            editor.request(Request::Save);
            editor.request(Request::CopyImage);
            state.editor_requests(key);
            match &state.effects[..] {
                [crate::state::Effect::CopyImage(_, scale)] => *scale,
                other => panic!("{other:?}"),
            }
        };
        state.editor_request(key, recent);
        std::fs::remove_file(&path).unwrap();
        assert_eq!((save(&mut state), said()), (Some(2.0), Some(2.0)));
        let editor = &mut state.session(key).unwrap().editor;
        assert!(editor.core.resize_image(40, 20));
        assert_eq!((save(&mut state), said()), (Some(1.0), None));
        // Another picture in the same window is not a capture of that screen.
        let editor = &mut state.session(key).unwrap().editor;
        editor.load_bitmap(image, None);
        editor.image_file_path = Some(path.to_string_lossy().into_owned());
        assert_eq!((save(&mut state), said()), (None, None));
    }

    /// An animation is opened as its first picture, and Save writes that beside it. A
    /// recording lost all its other pictures.
    #[test]
    fn save_leaves_an_animation_alone() {
        use image::codecs::gif::GifEncoder;
        let folder = tempfile::tempdir().unwrap();
        let gif = |name: &str, shades: &[u8]| {
            let path = folder.path().join(name);
            let mut encoder = GifEncoder::new(std::fs::File::create(&path).unwrap());
            for shade in shades {
                let shade = image::Rgba([*shade, *shade, *shade, 255]);
                let picture = RgbaImage::from_pixel(8, 8, shade);
                encoder.encode_frame(image::Frame::new(picture)).unwrap();
            }
            drop(encoder);
            path
        };
        let save = |path: &Path| {
            let picture = RgbaImage::from_pixel(8, 8, image::Rgba([200, 0, 0, 255]));
            let (mut state, key) = editor_state(Some(picture), false);
            let s = state.session(key).unwrap();
            s.editor.image_file_path = Some(path.to_string_lossy().into_owned());
            s.editor.request(Request::Save);
            state.editor_requests(key);
        };
        let recording = gif("recording.gif", &[0, 120, 240]);
        let before = std::fs::read(&recording).unwrap();
        save(&recording);
        assert!(std::fs::read(&recording).unwrap() == before);
        assert!(folder.path().join("recording.png").is_file());
        // A GIF of one picture is a picture like any other.
        let still = gif("still.gif", &[0]);
        let before = std::fs::read(&still).unwrap();
        save(&still);
        assert!(std::fs::read(&still).unwrap() != before);
        assert!(!folder.path().join("still.png").exists());
    }

    /// An annotation copied in one window can be pasted in another, also in one that is opened
    /// later. Each window had a clipboard of its own, and Cmd+V did nothing there.
    #[test]
    fn an_annotation_goes_from_one_window_to_another() {
        let picture = |shade| RgbaImage::from_pixel(300, 200, image::Rgba([shade, 0, 0, 255]));
        let (mut state, first) = editor_state(Some(picture(10)), false);
        let open = |state: &mut AppState, shade| {
            state.open_editor(
                Some(picture(shade)),
                None,
                false,
                false,
                Finish::RunImageTask,
            );
            state.windows.editors.sessions.last().unwrap().key
        };
        let second = open(&mut state, 20);
        let copy = |state: &mut AppState, key: u64, x: f32| {
            let editor = &mut state.session(key).unwrap().editor;
            let mut shape = modlight_editor::model::Annotation::rectangle();
            (shape.start.x, shape.start.y) = (x, 20.0);
            (shape.end.x, shape.end.y) = (x + 40.0, 60.0);
            let id = shape.id;
            editor.core.add_annotation(shape);
            editor.pump();
            modlight_editor::editor::input::set_selected_shape(editor, id);
            editor.copy_annotation();
            state.editor_requests(key);
        };
        let pasted = |state: &mut AppState, key: u64| {
            let editor = &mut state.session(key).unwrap().editor;
            editor.paste_annotation();
            let all = editor.core.annotations();
            (all.len(), all.last().map(|a| a.start.x))
        };
        copy(&mut state, first, 30.0);
        assert_eq!(pasted(&mut state, second), (1, Some(50.0)));
        let third = open(&mut state, 30);
        assert_eq!(pasted(&mut state, third), (1, Some(50.0)));
        // What was copied last is pasted, everywhere.
        copy(&mut state, second, 100.0);
        assert_eq!(pasted(&mut state, first), (2, Some(120.0)));
        assert_eq!(pasted(&mut state, third), (2, Some(120.0)));
    }

    /// A new picture is saved under a name no file has. With a name pattern that has neither
    /// a number nor a time in it, the second picture was written over the first.
    #[test]
    fn a_new_picture_is_not_saved_over_another() {
        let folder = tempfile::tempdir().unwrap();
        let saved: Vec<PathBuf> = [10, 200]
            .into_iter()
            .map(|shade| {
                let image = RgbaImage::from_pixel(8, 8, image::Rgba([shade, 0, 0, 255]));
                let (mut state, key) = editor_state(Some(image), false);
                let mut settings = state.default_task_settings();
                settings.override_screenshots_folder = true;
                settings.screenshots_folder = Some(folder.path().to_string_lossy().into_owned());
                settings.upload_settings.name_format_pattern = "shot".into();
                let session = state.session(key).unwrap();
                session.settings = Some(settings);
                // Twice: its own file is written over.
                for _ in 0..2 {
                    state.session(key).unwrap().editor.request(Request::Save);
                    state.editor_requests(key);
                }
                PathBuf::from(
                    state
                        .session(key)
                        .unwrap()
                        .editor
                        .image_file_path
                        .clone()
                        .unwrap(),
                )
            })
            .collect();
        let shade = |path: &Path| image::open(path).unwrap().to_rgba8().get_pixel(0, 0)[0];
        assert_eq!(shade(&saved[0]), 10, "{saved:?}");
        assert_eq!(shade(&saved[1]), 200, "{saved:?}");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    /// A file that is no picture is said to be none, whatever it was picked for. Nothing
    /// happened at all.
    #[test]
    fn a_picked_file_that_is_no_picture_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.png");
        std::fs::write(&path, b"no picture").unwrap();
        for request in [
            Request::OpenImage,
            Request::InsertImage,
            Request::BrowseBackgroundImage,
            Request::BrowseEffectFile("image_location".into()),
        ] {
            let image = RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
            let (mut state, key) = editor_state(Some(image), false);
            state.editor_file_chosen(key, request.clone(), &path);
            let editor = &state.session(key).unwrap().editor;
            let said = editor.notification.as_ref().map(|n| n.message.as_str());
            assert!(said.is_some_and(|s| s.contains("notes.png")), "{request:?}");
            assert!(editor.modal.is_none(), "{request:?}");
            assert_eq!(editor.background.image_path, None);
        }
        // With no picture in the editor the start screen says it.
        let (mut state, key) = editor_state(None, false);
        state.session(key).unwrap().editor.close_modal();
        state.editor_file_chosen(key, Request::OpenImage, &path);
        let Some(modlight_editor::editor::Modal::StartScreen(screen)) =
            &state.session(key).unwrap().editor.modal
        else {
            panic!("no start screen");
        };
        assert!(
            screen
                .status
                .as_ref()
                .is_some_and(|s| s.contains("notes.png"))
        );
    }

    /// The same of one dropped on the window. The next one dropped with it is opened.
    #[test]
    fn a_dropped_file_that_is_no_picture_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let [notes, dot] = ["notes.png", "dot.png"].map(|name| folder.path().join(name));
        std::fs::write(&notes, b"no picture").unwrap();
        let picture = RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]));
        picture.save(&dot).unwrap();
        let (mut state, key) = editor_state(None, false);
        let session = state.session(key).unwrap();
        session.files_dropped(&[folder.path().join("notes.txt"), notes.clone()]);
        let Some(modlight_editor::editor::Modal::StartScreen(screen)) = &session.editor.modal
        else {
            panic!("no start screen");
        };
        let said = screen.status.as_ref();
        assert!(said.is_some_and(|s| s.contains("notes.png")), "{said:?}");
        session.files_dropped(&[notes, dot.clone()]);
        assert_eq!(session.editor.source_image(), Some(picture));
        assert_eq!(session.editor.image_file_path.as_deref(), dot.to_str());
        assert!(session.editor.modal.is_none());
    }

    /// "Particles" draws the pictures of the folder that was picked. Only a file could be
    /// picked, and it drew nothing.
    #[test]
    fn the_particles_come_from_the_folder_picked() {
        modlight_effects::register();
        let folder = tempfile::tempdir().unwrap();
        let dot = RgbaImage::from_pixel(4, 4, image::Rgba([250, 0, 0, 255]));
        dot.save(folder.path().join("dot.png")).unwrap();
        let plain = RgbaImage::from_pixel(60, 40, image::Rgba([255; 4]));
        let (mut state, key) = editor_state(Some(plain.clone()), false);
        let editor = &mut state.session(key).unwrap().editor;
        editor.run_effect("draw_particles");
        let request = Request::BrowseEffectFile("image_folder".into());
        state.editor_file_chosen(key, request, folder.path());
        let editor = &mut state.session(key).unwrap().editor;
        editor.apply_effect_dialog();
        assert_ne!(editor.source_image(), Some(plain));
    }

    /// A capture of a Retina screen dropped on the empty editor keeps its size when it is
    /// saved, as one that was picked does. It came out twice as large.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_dropped_capture_keeps_its_size() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("capture.png");
        let image = RgbaImage::from_pixel(80, 40, image::Rgba([1, 2, 3, 255]));
        let png = modlight_core::tasks::image::png_at(&image, Some(2.0));
        std::fs::write(&path, png).unwrap();
        let (mut state, key) = editor_state(None, false);
        let session = state.session(key).unwrap();
        session.files_dropped(std::slice::from_ref(&path));
        session.editor.request(Request::Save);
        state.editor_requests(key);
        assert_eq!(modlight_core::density::of_file(&path), Some(2.0));
    }

    /// A save that runs out of disk leaves the picture that was there.
    #[test]
    fn a_failed_save_keeps_the_picture_it_was_to_replace() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("photo.png");
        let full = |p: &Path, bytes: &[u8]| {
            std::fs::write(p, &bytes[..bytes.len() / 2])?;
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
        };
        std::fs::write(&path, b"the original").unwrap();
        assert!(overwrite(&path, b"the edited one", full).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"the original");
        overwrite(&path, b"the edited one", |p, b| std::fs::write(p, b)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"the edited one");
    }

    /// S3: an address that answers with a small file claiming an enormous picture gets
    /// upstream's "not a valid image", and nothing is allocated for it.
    #[test]
    fn a_downloaded_picture_claiming_an_enormous_size_is_not_a_valid_image() {
        let mut png = Vec::new();
        RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(decode_downloaded(&png).unwrap().dimensions(), (16, 16));

        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(16, 16, image::Rgb([1, 2, 3]))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let sof = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        jpeg[sof + 5..sof + 7].copy_from_slice(&60_000u16.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&60_000u16.to_be_bytes());
        assert_eq!(decode_downloaded(&jpeg).unwrap_err(), not_an_image());
        assert_eq!(decode_downloaded(b"<html>").unwrap_err(), not_an_image());
    }
}
