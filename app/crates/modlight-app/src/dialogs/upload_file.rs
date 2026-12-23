//! What the windows before and after an upload show of its file: whether it is there, and
//! its picture. Not upstream, which read the picture before the window opened and asked for
//! the file again as the window was drawn, on the thread of all windows: a photo of 48
//! megapixels stopped them, and a disk that was busy, or a server that had gone away, did
//! for as long as it took to answer. Here another thread looks ([`Seen`]).

use std::path::Path;
use std::sync::Arc;

use egui::{CursorIcon, Popup, Rect, Sense, Ui, Vec2, vec2};
use image::RgbaImage;
use modlight_core::icons;
use modlight_core::tasks::info::{DataType, TaskInfo};

use crate::commands::Command;
use crate::media::Preview;
use crate::menus::{self, Entry};
use crate::state::{AppState, Effect};
use crate::theme::Colors;

/// The most these windows show of a picture, in points: in height what a window as high as a
/// display has for it.
const SHOWN: Vec2 = vec2(380.0, 1200.0);

/// A picture as these windows show it. Not for the thread of the windows.
pub fn preview(picture: Arc<RgbaImage>) -> Preview {
    Preview::within(picture, SHOWN)
}

/// What the picture in a window was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnPicture {
    /// `OnPreviewPointerPressed`: the image viewer.
    Show,
    /// `OnCopyPreviewClick`.
    Copy,
}

/// The place `rect` the picture stands in, and its menu when that has a name for "copy".
pub fn surface(
    ui: &Ui,
    colors: &Colors,
    rect: Rect,
    id: egui::Id,
    copy: Option<&str>,
) -> Option<OnPicture> {
    // A click beside an open menu closes the menu.
    let menu_is_open = Popup::is_any_open(ui.ctx());
    let surface = ui.interact(rect, id, Sense::click());
    let surface = surface.on_hover_cursor(CursorIcon::PointingHand);
    let mut asked = (surface.clicked() && !menu_is_open).then_some(OnPicture::Show);
    if let Some(copy) = copy {
        let menu = Popup::context_menu(&surface).frame(menus::frame(colors));
        menu.show(|ui| {
            let entries = [Entry::item(copy, icons::IMAGE, Command::Nothing)];
            if menus::entries(ui, colors, &entries).is_some() {
                asked = Some(OnPicture::Copy);
            }
        });
    }
    asked
}

impl AppState {
    /// `scale`: how many pixels of it make a point, when that is known.
    pub(crate) fn on_picture(
        &mut self,
        asked: OnPicture,
        picture: Option<Arc<RgbaImage>>,
        scale: Option<f64>,
    ) {
        match (asked, picture) {
            (_, None) => {}
            (OnPicture::Show, Some(picture)) => self.open_image_viewer_picture(picture, ""),
            (OnPicture::Copy, Some(picture)) => {
                self.effects.push(Effect::CopyImage(picture, scale));
            }
        }
    }
}

/// What another thread found out about the file of an upload.
pub struct Seen {
    pub file_is_there: bool,
    pub preview: Option<Preview>,
    /// How many pixels of the picture make a point, when that is known.
    pub scale: Option<f64>,
}

impl Seen {
    /// For the window before the upload: the picture in memory, else the one in the file.
    pub fn before(info: &TaskInfo) -> Seen {
        let known = info.metadata.image.clone();
        let picture = known.map(|picture| (picture, info.metadata.scale));
        let picture = picture.or_else(|| read(info.file_path()));
        Seen::with(info, picture)
    }

    /// For the one after it, which shows pictures only: the one in the file, which an action
    /// may have changed, else the one in memory.
    pub fn after(info: &TaskInfo) -> Seen {
        if info.data_type != DataType::Image {
            return Seen::with(info, None);
        }
        let known = info.metadata.image.clone();
        let picture = read(info.file_path());
        Seen::with(info, picture.or(known.map(|p| (p, info.metadata.scale))))
    }

    fn with(info: &TaskInfo, picture: Option<(Arc<RgbaImage>, Option<f64>)>) -> Seen {
        let (picture, scale) = picture.unzip();
        Seen {
            file_is_there: Path::new(info.file_path()).is_file(),
            preview: picture.map(preview),
            scale: scale.flatten(),
        }
    }
}

/// The picture in a file, and how many of its pixels make a point when the file says it.
pub fn read(path: &str) -> Option<(Arc<RgbaImage>, Option<f64>)> {
    if path.is_empty() || !modlight_core::image_decode::is_picture_file(path) {
        return None;
    }
    let path = Path::new(path);
    let picture = modlight_core::image_decode::open(path).ok()?;
    let scale = modlight_core::density::of_file(path);
    Some((Arc::new(picture.into_rgba8()), scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::after_capture::{AfterCapture, AfterCaptureOutcome};
    use crate::dialogs::after_upload::{AfterUpload, AfterUploadAction};
    use crate::dialogs::before_upload::{BeforeUpload, BeforeUploadOutcome};
    use crate::dialogs::clipboard_upload::{ClipboardOutcome, ClipboardUpload};
    use modlight_core::tasks::upload_manager::ClipboardContent;

    /// What a click, then a click in the menu of the right button, ask of the picture that
    /// `draw` shows around `at`.
    fn asked_of(
        at: egui::Pos2,
        mut draw: impl FnMut(&mut Ui) -> Option<OnPicture> + 'static,
    ) -> Vec<OnPicture> {
        let mut harness = crate::media::render(Vec::new(), move |ui, asked: &mut Vec<_>| {
            asked.extend(draw(ui));
        });
        let mut click = |at: egui::Pos2, button| {
            harness.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                harness.event(egui::Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                harness.run_steps(2);
            }
        };
        click(at, egui::PointerButton::Primary);
        click(at, egui::PointerButton::Secondary);
        // The menu's one entry; a window without it is clicked once more.
        click(at + vec2(24.0, 18.0), egui::PointerButton::Primary);
        std::mem::take(harness.state_mut())
    }

    /// A click on the picture opened nothing in these windows, where upstream's opens the
    /// image viewer; the one after a capture had no menu to copy it with.
    #[test]
    fn the_pictures_of_the_windows_open_the_viewer() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let colors = state.colors.clone();
        let picture = Arc::new(RgbaImage::new(60, 40));
        let mut info = TaskInfo::new(Default::default());
        info.metadata.image = Some(picture.clone());
        let right = egui::pos2(700.0, 300.0);
        let both = [OnPicture::Show, OnPicture::Copy];

        let settings = state.default_task_settings();
        let ctx = &state.uploads.ctx;
        let mut window = AfterCapture::new(1, &settings, &info.metadata, None, ctx);
        let c = colors.clone();
        let asked = asked_of(right, move |ui| match window.ui(ui, &c) {
            Some(AfterCaptureOutcome::Picture(asked)) => Some(asked),
            _ => None,
        });
        assert_eq!(asked, both);

        let mut window = BeforeUpload::new(1, info.clone(), true);
        window.file_seen(Seen::before(&info));
        let c = colors.clone();
        let asked = asked_of(right, move |ui| match window.ui(ui, &c) {
            Some(BeforeUploadOutcome::Picture(asked)) => Some(asked),
            _ => None,
        });
        assert_eq!(asked, both);

        info.data_type = DataType::Image;
        let mut window = AfterUpload::new(1, info.clone(), Vec::new(), false);
        window.file_seen(Seen::after(&info));
        let c = colors.clone();
        let asked = asked_of(right, move |ui| match window.ui(ui, &c, 0.0) {
            Some(AfterUploadAction::Picture(asked)) => Some(asked),
            _ => None,
        });
        assert_eq!(asked, both);

        let content = ClipboardContent::Image((*picture).clone(), None);
        let mut window = ClipboardUpload::new(Some(content), false);
        let asked = asked_of(right, move |ui| match window.ui(ui, &colors) {
            Some(ClipboardOutcome::Picture(asked)) => Some(asked),
            _ => None,
        });
        assert_eq!(asked, [OnPicture::Show; 2]);

        state.on_picture(OnPicture::Show, Some(picture.clone()), None);
        assert_eq!(state.tools.windows.len(), 1);
        state.on_picture(OnPicture::Copy, Some(picture), Some(2.0));
        assert!(matches!(
            &state.effects[..],
            [Effect::CopyImage(_, Some(2.0))]
        ));
        state.on_picture(OnPicture::Show, None, None);
        assert_eq!(state.tools.windows.len(), 1);
    }

    #[test]
    fn the_windows_look_for_the_picture_where_upstream_does() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        RgbaImage::new(3000, 20).save(&file).unwrap();
        let mut info = TaskInfo::new(Default::default());
        info.data_type = DataType::Image;
        info.set_file_path(&file.to_string_lossy());
        let width = |seen: &Seen| Some(seen.preview.as_ref()?.picture.width());
        for seen in [Seen::before(&info), Seen::after(&info)] {
            assert!(seen.file_is_there);
            assert_eq!(width(&seen), Some(3000));
        }
        // In memory too: before the upload it is that one, after it the file's.
        info.metadata.image = Some(Arc::new(RgbaImage::new(10, 10)));
        assert_eq!(width(&Seen::before(&info)), Some(10));
        assert_eq!(width(&Seen::after(&info)), Some(3000));
        std::fs::remove_file(&file).unwrap();
        let seen = Seen::after(&info);
        assert!(!seen.file_is_there);
        assert_eq!(width(&seen), Some(10));
        // A file that is no picture has none after the upload.
        info.data_type = DataType::File;
        assert_eq!(width(&Seen::after(&info)), None);
        assert_eq!(width(&Seen::before(&info)), Some(10));
    }
}
