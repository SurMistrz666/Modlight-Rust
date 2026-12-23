//! `ImageViewerWindow` and `ImageViewerViewModel`: a picture over the whole display on
//! the checkered background, never enlarged; the other pictures of its folder (or of the
//! list it was given) one key, click or wheel step away; the status line on top; any
//! click, Escape, Enter, Space or leaving the window closes it.
//!
//! Not upstream: a pinch, Cmd and the wheel, + and - enlarge the picture, which a drag, the
//! wheel or two fingers then move; 0 fits it again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Align2, Id, Pos2, Rect, Sense, TextureHandle, Ui, Vec2, pos2, vec2};
use image::RgbaImage;
use modlight_core::icons;
use modlight_core::image_decode::is_picture_file;
use modlight_core::l10n::{helpers as h, s, t};

use super::kit;
use super::{ToolWindow, WindowSpec};
use crate::state::AppState;
use crate::theme::Weight;

pub struct ImageViewerWindow {
    pub key: u64,
    images: Vec<PathBuf>,
    index: usize,
    current: Option<Arc<RgbaImage>>,
    texture: Option<TextureHandle>,
    /// `CurrentImageFilePath` (a display name for a picture without a file).
    name: Option<String>,
    pub status: String,
    /// `SupportWrap`.
    pub wrap: bool,
    close_on_deactivate: bool,
    was_focused: bool,
    wheel: crate::controls::Wheel,
    /// How many times larger than fitted, and how far its middle is from the window's.
    zoom: f32,
    pan: Vec2,
    /// What is wrong with the picture that could not be read.
    error: Option<String>,
    /// Where the window sits (the display it covers).
    pub screen: Rect,
}

impl ImageViewerWindow {
    /// An empty viewer covering `screen` (tests and QA fill it).
    pub fn new_on(screen: Rect) -> ImageViewerWindow {
        ImageViewerWindow::empty(0, screen)
    }

    pub(super) fn empty(key: u64, screen: Rect) -> ImageViewerWindow {
        ImageViewerWindow {
            key,
            images: Vec::new(),
            index: 0,
            current: None,
            texture: None,
            name: None,
            status: String::new(),
            wrap: false,
            close_on_deactivate: true,
            was_focused: false,
            wheel: Default::default(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            error: None,
            screen,
        }
    }

    pub fn has_image(&self) -> bool {
        self.current.is_some()
    }

    pub fn can_navigate(&self) -> bool {
        self.images.len() > 1
    }

    pub fn can_navigate_left(&self) -> bool {
        self.can_navigate() && (self.wrap || self.index > 0)
    }

    pub fn can_navigate_right(&self) -> bool {
        self.can_navigate() && (self.wrap || self.index + 1 < self.images.len())
    }

    /// `LoadFile`: the file and the other pictures of its folder.
    pub fn load_file(&mut self, file: &Path) -> bool {
        let text = file.to_string_lossy();
        if !file.is_file() || !is_picture_file(&text) {
            return false;
        }
        let mut images: Vec<PathBuf> = file
            .parent()
            .and_then(|folder| std::fs::read_dir(folder).ok())
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_file() && is_picture_file(&p.to_string_lossy()))
                    .collect()
            })
            .unwrap_or_default();
        // `Directory.GetFiles` order: by name, as NTFS lists them.
        images.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        let found = images.iter().position(|p| {
            p.to_string_lossy()
                .eq_ignore_ascii_case(&file.to_string_lossy())
        });
        match found {
            Some(index) => {
                self.images = images;
                self.index = index;
            }
            None => {
                self.images = vec![file.to_path_buf()];
                self.index = 0;
            }
        }
        self.load_current()
    }

    /// `LoadFiles`: the existing pictures of a list, starting at `selected`.
    pub fn load_files(&mut self, files: &[PathBuf], selected: usize) -> bool {
        let mut images = Vec::new();
        let mut filtered = None;
        for (index, path) in files.iter().enumerate() {
            if !path.is_file() || !is_picture_file(&path.to_string_lossy()) {
                continue;
            }
            if index == selected {
                filtered = Some(images.len());
            }
            images.push(path.clone());
        }
        if images.is_empty() {
            return false;
        }
        self.index = filtered.unwrap_or_else(|| selected.min(images.len() - 1));
        self.images = images;
        self.load_current()
    }

    /// `LoadEncodedImage`: a picture without a file.
    pub fn load_picture(&mut self, image: Arc<RgbaImage>, name: Option<&str>) -> bool {
        if image.width() == 0 || image.height() == 0 {
            return false;
        }
        self.current = Some(image);
        self.texture = None;
        self.fit();
        self.images.clear();
        self.index = 0;
        self.name = name.map(str::to_string);
        self.update_status();
        true
    }

    fn load_current(&mut self) -> bool {
        let Some(path) = self.images.get(self.index).cloned() else {
            return false;
        };
        self.name = Some(path.to_string_lossy().into_owned());
        // Not upstream, which goes on showing the picture before under the new name.
        let read = super::files::read_image(&path);
        self.error = read.as_ref().err().cloned();
        self.current = read.ok().map(Arc::new);
        self.texture = None;
        self.fit();
        self.update_status();
        self.current.is_some()
    }

    fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    /// Where a picture (or its texture) of this size is drawn: fitted, never enlarged
    /// (`Stretch="Uniform"`), then zoomed.
    fn place(&self, full: Rect, size: Vec2) -> Rect {
        let fitted = size * fitting(full, size);
        Rect::from_center_size(full.center() + self.pan, fitted * self.zoom)
    }

    /// Larger or smaller around a point of the window, which goes on showing the same place
    /// of the picture.
    fn zoom_at(&mut self, full: Rect, size: Vec2, pixels: f32, factor: f32, at: Pos2) {
        // Up to eight pixels of the display for one of the picture's.
        let most = (8.0 / pixels / fitting(full, size)).max(4.0);
        let zoom = (self.zoom * factor).clamp(1.0, most);
        let from = at - full.center();
        self.pan = from - (from - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
    }

    /// The pinch, the wheel and the keys that enlarge the picture and move it; the pictures
    /// to go on by, when they did neither.
    fn look_closer(&mut self, ui: &Ui, response: &egui::Response, full: Rect, size: Vec2) -> i64 {
        let mut steps = 0;
        ui.input(|i| {
            let (mut factor, mut moved) = (1.0, Vec2::ZERO);
            if response.hovered() {
                for event in &i.raw.events {
                    match event {
                        egui::Event::Zoom(pinched) => factor *= pinched,
                        egui::Event::MouseWheel { unit, delta, .. } => {
                            moved += *delta
                                * match unit {
                                    egui::MouseWheelUnit::Point => 1.0,
                                    egui::MouseWheelUnit::Line => 50.0,
                                    egui::MouseWheelUnit::Page => full.height(),
                                };
                        }
                        _ => {}
                    }
                }
            }
            if i.modifiers.command {
                factor *= (moved.y / 250.0).exp();
                moved = Vec2::ZERO;
            } else if self.zoom == 1.0 {
                moved = Vec2::ZERO;
                steps = self.wheel.steps(&i.raw.events, 50.0);
            } else if i.modifiers.shift && moved.x == 0.0 {
                moved = vec2(moved.y, 0.0);
            }
            if i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals) {
                factor *= 1.25;
            }
            if i.key_pressed(egui::Key::Minus) {
                factor /= 1.25;
            }
            if i.key_pressed(egui::Key::Num0) {
                self.fit();
            }
            if factor != 1.0 {
                let at = i.pointer.hover_pos().unwrap_or(full.center());
                self.zoom_at(full, size, i.pixels_per_point, factor, at);
            }
            self.pan += moved;
        });
        self.pan += response.drag_delta();
        // No empty edge while there is more of the picture on the other side.
        let over = ((self.place(full, size).size() - full.size()) / 2.0).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-over, over);
        if self.zoom > 1.0 {
            let held = response.is_pointer_button_down_on();
            ui.ctx().set_cursor_icon(match held {
                true => egui::CursorIcon::Grabbing,
                false => egui::CursorIcon::Grab,
            });
        }
        if response.hovered() { -steps } else { 0 }
    }

    /// `Navigate(offset)`.
    pub fn navigate(&mut self, offset: i64) {
        if !self.can_navigate() {
            return;
        }
        let len = self.images.len() as i64;
        let mut next = self.index as i64 + offset;
        next = if self.wrap {
            (next + len).rem_euclid(len)
        } else {
            next.clamp(0, len - 1)
        };
        if next as usize != self.index {
            self.index = next as usize;
            self.load_current();
        }
    }

    /// `UpdateStatus`: "2 / 7  |  name.png  |  1920 × 1080".
    fn update_status(&mut self) {
        let mut parts = Vec::new();
        if self.can_navigate() {
            parts.push(format!("{} / {}", self.index + 1, self.images.len()));
        }
        if let Some(name) = self.name.as_deref().filter(|n| !n.trim().is_empty()) {
            let file_name = Path::new(name)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.to_string());
            if file_name.chars().count() > 128 {
                let short: String = file_name.chars().take(125).collect();
                parts.push(format!("{short}..."));
            } else {
                parts.push(file_name);
            }
        }
        if let Some(image) = &self.current {
            parts.push(format!("{} × {}", image.width(), image.height()));
        }
        if let Some(reason) = self.error.as_deref().and_then(|e| e.lines().last()) {
            parts.push(reason.to_string());
        }
        self.status = parts.join("  |  ");
    }
}

/// What fits a picture of this size into the window, without enlarging it.
fn fitting(full: Rect, size: Vec2) -> f32 {
    (full.width() / size.x).min(full.height() / size.y).min(1.0)
}

impl ToolWindow for ImageViewerWindow {
    fn spec(&self) -> WindowSpec {
        WindowSpec {
            title: t(h::ImageViewerWindow_Title).to_string(),
            size: self.screen.size(),
            min_size: None,
            topmost: true,
            fit_height: false,
            screen: Some(self.screen),
            position: None,
            maximized: false,
        }
    }

    fn ui(&mut self, ui: &mut Ui, state: &mut AppState) -> bool {
        let colors = state.colors.clone();
        kit::fill(ui, &colors);
        let full = ui.max_rect();
        kit::paint_checkered_big(ui, &colors, full);
        let mut close = false;

        // The picture, never enlarged on its own.
        let response = ui.interact(
            full,
            Id::new(("image-viewer", self.key)),
            Sense::click_and_drag(),
        );
        let mut closer = String::new();
        // `PointerWheelChanged`: a picture a step. However many steps come with a frame, only
        // the last picture is read.
        let mut on = 0;
        if let Some(image) = self.current.clone() {
            if self.texture.is_none() {
                self.texture = Some(kit::texture(
                    ui.ctx(),
                    &format!("image-viewer-{}", self.key),
                    &image,
                    false,
                ));
            }
            let texture = self.texture.clone();
            // The picture's own size: the texture of a very large one is smaller.
            let size = vec2(image.width() as f32, image.height() as f32);
            on = self.look_closer(ui, &response, full, size);
            let drawn = self.place(full, size);
            if let Some(texture) = texture {
                ui.painter().image(
                    texture.id(),
                    drawn,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            if self.zoom > 1.0 {
                let shown = drawn.width() * ui.ctx().pixels_per_point() / size.x;
                closer = format!("  |  {:.0}%", shown * 100.0);
            }
        } else if response.hovered() {
            on = -ui.input(|i| self.wheel.steps(&i.raw.events, 50.0));
        }
        if on != 0 {
            self.navigate(on);
        }
        if response.clicked() || response.secondary_clicked() {
            close = true;
        }

        // The status line.
        if self.has_image() {
            let status = format!("{}{closer}", self.status);
            let text_w = kit::text_width(ui, &status, 13.0, Weight::Normal);
            let panel = Rect::from_min_size(
                pos2(full.center().x - (text_w + 22.0) / 2.0, full.top() + 16.0),
                vec2(text_w + 22.0, 16.0 + 16.0),
            );
            kit::panel(ui, &colors, panel);
            kit::text_at(
                ui,
                panel,
                Align2::CENTER_CENTER,
                &status,
                13.0,
                Weight::Normal,
                colors.text_secondary(),
            );
        }

        // Previous and next.
        let left = Rect::from_min_size(
            pos2(full.left() + 20.0, full.center().y - 48.0),
            vec2(72.0, 96.0),
        );
        let right = Rect::from_min_size(
            pos2(full.right() - 20.0 - 72.0, full.center().y - 48.0),
            vec2(72.0, 96.0),
        );
        let look = crate::widgets::Look::button(&colors).icon(38.0, None);
        if self.can_navigate_left() {
            let mut child = kit::child(ui, left);
            if crate::widgets::button_at(
                &mut child,
                &colors,
                &look.clone().width(72.0).height(96.0),
                crate::widgets::Content::icon(icons::CHEVRON_LEFT),
                true,
                left,
            )
            .clicked()
            {
                self.navigate(-1);
                close = false;
            }
        }
        if self.can_navigate_right() {
            let mut child = kit::child(ui, right);
            if crate::widgets::button_at(
                &mut child,
                &colors,
                &look.width(72.0).height(96.0),
                crate::widgets::Content::icon(icons::CHEVRON_RIGHT),
                true,
                right,
            )
            .clicked()
            {
                self.navigate(1);
                close = false;
            }
        }
        if (self.can_navigate_left()
            && left.contains(ui.input(|i| i.pointer.interact_pos()).unwrap_or_default()))
            || (self.can_navigate_right()
                && right.contains(ui.input(|i| i.pointer.interact_pos()).unwrap_or_default()))
        {
            close = false;
        }

        // Keys.
        ui.input(|i| {
            if i.key_pressed(egui::Key::ArrowLeft) {
                self.navigate(-1);
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                self.navigate(1);
            }
            if i.key_pressed(egui::Key::Escape)
                || i.key_pressed(egui::Key::Enter)
                || i.key_pressed(egui::Key::Space)
            {
                close = true;
            }
        });
        // `Deactivated`: leaving the window closes it.
        let focused = ui.ctx().input(|i| i.viewport().focused);
        if focused == Some(true) {
            self.was_focused = true;
        } else if focused == Some(false) && self.was_focused && self.close_on_deactivate {
            close = true;
        }
        close
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl AppState {
    /// The display the viewer covers: the main one.
    fn viewer_screen(&self) -> Rect {
        let screens = self.captures.source.screens();
        let screen = screens
            .iter()
            .find(|s| s.primary)
            .or_else(|| screens.first());
        match screen {
            Some(s) => Rect::from_min_size(
                pos2(s.bounds.x as f32, s.bounds.y as f32),
                vec2(s.bounds.width as f32, s.bounds.height as f32),
            ),
            None => Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0)),
        }
    }

    /// `ImageViewerWindowIntegration.ShowImage()`: pick a picture first.
    pub fn open_image_viewer(&mut self) {
        let Some(path) = self.tool_open_file(
            t(h::ImageViewerWindow_Open_image),
            &[(t(s::MySpace_KindImage), &super::files::IMAGE_EXTENSIONS)],
        ) else {
            return;
        };
        self.open_image_viewer_file(&path);
    }

    /// `ShowImage(filePath)`.
    pub fn open_image_viewer_file(&mut self, path: &Path) {
        let screen = self.viewer_screen();
        let mut window = ImageViewerWindow::empty(0, screen);
        if window.load_file(path) {
            self.tools.open_keyed(|key| {
                window.key = key;
                Box::new(window)
            });
        } else if let Some(error) = window.error {
            self.show_error(&error);
        }
    }

    /// `ShowImage(filePaths, selectedIndex)`.
    pub fn open_image_viewer_files(&mut self, files: &[PathBuf], selected: usize) {
        let screen = self.viewer_screen();
        let mut window = ImageViewerWindow::empty(0, screen);
        if window.load_files(files, selected) {
            self.tools.open_keyed(|key| {
                window.key = key;
                Box::new(window)
            });
        } else if let Some(error) = window.error {
            self.show_error(&error);
        }
    }

    /// `ShowImage(imageData, displayName)`.
    pub fn open_image_viewer_picture(&mut self, image: Arc<RgbaImage>, name: &str) {
        let screen = self.viewer_screen();
        let mut window = ImageViewerWindow::empty(0, screen);
        if window.load_picture(image, Some(name)) {
            self.tools.open_keyed(|key| {
                window.key = key;
                Box::new(window)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, w) in [("b.png", 3), ("a.png", 2), ("c.jpg", 4)] {
            modlight_tools::images::save(&RgbaImage::new(w, 1), &dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        dir
    }

    #[test]
    fn a_file_brings_its_folder() {
        let dir = folder();
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(viewer.load_file(&dir.path().join("b.png")));
        assert_eq!(viewer.status, "2 / 3  |  b.png  |  3 × 1");
        assert!(viewer.can_navigate_left() && viewer.can_navigate_right());
        viewer.navigate(1);
        assert_eq!(viewer.status, "3 / 3  |  c.jpg  |  4 × 1");
        viewer.navigate(1);
        assert_eq!(viewer.status, "3 / 3  |  c.jpg  |  4 × 1");
        assert!(!viewer.can_navigate_right());
        assert!(!viewer.load_file(&dir.path().join("notes.txt")));
    }

    #[test]
    fn a_list_skips_what_is_not_a_picture() {
        let dir = folder();
        let files = vec![
            dir.path().join("notes.txt"),
            dir.path().join("missing.png"),
            dir.path().join("c.jpg"),
            dir.path().join("a.png"),
        ];
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(viewer.load_files(&files, 3));
        assert_eq!(viewer.status, "2 / 2  |  a.png  |  2 × 1");
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(!viewer.load_files(&files[..2], 0));
    }

    #[test]
    fn a_picture_without_a_file() {
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(viewer.load_picture(Arc::new(RgbaImage::new(5, 6)), Some("QR code")));
        assert_eq!(viewer.status, "QR code  |  5 × 6");
        assert!(!viewer.can_navigate());
    }

    /// A trackpad sends one swipe as dozens of small wheel events: a short one goes a
    /// picture or two on, not one for each event. A notch of a mouse goes one on.
    #[test]
    fn a_short_swipe_goes_a_picture_on_not_thirty() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..40)
            .map(|n| {
                let path = dir.path().join(format!("{n:02}.png"));
                modlight_tools::images::save(&RgbaImage::new(2, 1), &path).unwrap();
                path
            })
            .collect();
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(viewer.load_files(&files, 0));
        let state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(800.0, 600.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, (viewer, state): &mut (ImageViewerWindow, AppState)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    viewer.ui(ui, state);
                },
                (viewer, state),
            );
        harness.event(egui::Event::PointerMoved(pos2(400.0, 300.0)));
        harness.run_steps(3);
        let mut wheel = |unit, y: f32, times: usize| {
            for _ in 0..times {
                harness.event(egui::Event::MouseWheel {
                    unit,
                    delta: vec2(0.0, y),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
                harness.run_steps(1);
            }
            harness.state().0.index
        };
        assert_eq!(wheel(egui::MouseWheelUnit::Line, -1.0, 1), 1);
        assert_eq!(wheel(egui::MouseWheelUnit::Line, 1.0, 1), 0);
        // Past one that cannot be read, too.
        let folder = dir.path().join("01.png");
        std::fs::write(&folder, "not a picture").unwrap();
        assert_eq!(wheel(egui::MouseWheelUnit::Line, -1.0, 2), 2);
        assert_eq!(wheel(egui::MouseWheelUnit::Line, 1.0, 2), 0);
        // 90 points in half a second: two fingers moved by a finger's width.
        let shown = wheel(egui::MouseWheelUnit::Point, -3.0, 30);
        assert!((1..=2).contains(&shown), "picture {} of 40", shown + 1);
    }

    /// A large screenshot was only ever shown shrunk to the display: nothing in it could be
    /// read. A pinch enlarges it where the fingers are, two fingers then move it.
    #[test]
    fn a_pinch_looks_closer_and_two_fingers_move_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = ["a.png", "b.png"]
            .map(|name| {
                let path = dir.path().join(name);
                modlight_tools::images::save(&RgbaImage::new(1600, 1200), &path).unwrap();
                path
            })
            .to_vec();
        let mut viewer = ImageViewerWindow::empty(1, Rect::NOTHING);
        assert!(viewer.load_files(&files, 0));
        let state = crate::qa::state(&crate::qa::Look::default(), false);
        let window = std::rc::Rc::new(std::cell::Cell::new(Rect::NOTHING));
        let shown = window.clone();
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(816.0, 616.0))
            .build_ui_state(
                move |ui, (viewer, state): &mut (ImageViewerWindow, AppState)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    shown.set(ui.max_rect());
                    assert!(!viewer.ui(ui, state), "nothing here closes it");
                },
                (viewer, state),
            );
        harness.run_steps(2);
        let full = window.get();
        assert_eq!(full.size(), vec2(800.0, 600.0));
        let size = vec2(1600.0, 1200.0);
        let fingers = full.min + vec2(200.0, 150.0);
        harness.event(egui::Event::PointerMoved(fingers));
        harness.run_steps(3);
        assert_eq!(harness.state().0.place(full, size), full);
        harness.event(egui::Event::Zoom(2.0));
        harness.run_steps(1);
        let drawn = harness.state().0.place(full, size);
        // The place under the fingers, a quarter in, stays there.
        assert_eq!(drawn.size(), size);
        assert!((drawn.lerp_inside(vec2(0.25, 0.25)) - fingers).length() < 0.1);
        // The wheel moves the picture now, up to its edge, and does not leave it.
        let swipe = |x, y| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(x, y),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        harness.event(swipe(0.0, -100.0));
        harness.run_steps(1);
        let viewer = &harness.state().0;
        let top = viewer.place(full, size).top() - full.top();
        assert_eq!((viewer.index, top), (0, -250.0));
        harness.event(swipe(-5000.0, -5000.0));
        harness.run_steps(1);
        assert_eq!(harness.state().0.place(full, size).max, full.max);
        // Smaller than fitted it never gets, and the next picture starts fitted.
        harness.event(egui::Event::Zoom(0.1));
        harness.run_steps(1);
        assert_eq!(harness.state().0.place(full, size), full);
        harness.key_press(egui::Key::Plus);
        harness.run_steps(2);
        assert!(harness.state().0.zoom > 1.2);
        harness.key_press(egui::Key::ArrowRight);
        harness.run_steps(2);
        let viewer = &harness.state().0;
        assert_eq!((viewer.index, viewer.zoom), (1, 1.0));
    }
}
