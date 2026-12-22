//! "Before upload" (`BeforeUploadWindow`): 900 by 560 (down to 720 by 460), topmost.
//! The destinations this kind of upload can go to as radio buttons on the left, the
//! picture (or the file's name) on the right, Cancel and Upload under both. Picking a
//! destination rewrites the task's destination settings, as upstream's options do.

use std::path::Path;
use std::sync::Arc;

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_core::custom_uploader::{CustomTarget, CustomUploaders, UploaderKind};
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, s, t};
use modlight_core::tasks::info::{DataType, TaskInfo};
use modlight_core::tasks::settings::{
    FileDestination, ImageDestination, TaskSettings, TextDestination,
};

use super::background;
use super::chrome::header_band;
use super::url_upload::compact_looks;
use crate::theme::{Colors, Weight};
use crate::widgets::{
    Content, button_at, button_width, layout, paint_icon, paint_text, trimmed, wrapped,
};

pub const WIDTH: f32 = 900.0;
pub const HEIGHT: f32 = 560.0;
pub const MIN_WIDTH: f32 = 720.0;
pub const MIN_HEIGHT: f32 = 460.0;

/// One radio button (`BeforeUploadDestinationOption`) and what choosing it sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Image(ImageDestination),
    ImageFile(FileDestination),
    Text(TextDestination),
    TextFile(FileDestination),
    File(FileDestination),
    Shortener,
}

pub struct BeforeUpload {
    pub task: u64,
    pub info: TaskInfo,
    /// Each with the reason it cannot work (a custom uploader nobody chose).
    options: Vec<(Destination, String, Option<&'static str>)>,
    selected: Option<usize>,
    pub image: Option<Arc<image::RgbaImage>>,
    texture: Option<egui::TextureHandle>,
}

/// What the person decided: upload (with the settings the destination choice left) or not.
#[derive(Clone, Debug, PartialEq)]
pub enum BeforeUploadOutcome {
    Upload(Box<TaskSettings>),
    Cancel,
    CopyImage,
    /// The custom uploaders page: nothing is chosen there for this kind.
    OpenSettings,
}

impl BeforeUpload {
    pub fn new(task: u64, info: TaskInfo, signed_in: bool) -> BeforeUpload {
        let (options, selected) = Self::destinations(&info, signed_in);
        let mut image = info.metadata.image.clone();
        if image.is_none() {
            let path = info.file_path();
            if !path.is_empty()
                && Path::new(path).is_file()
                && modlight_core::names::file_helpers::is_image_file(path)
            {
                image = modlight_core::image_decode::open(Path::new(path))
                    .ok()
                    .map(|i| Arc::new(i.into_rgba8()));
            }
        }
        BeforeUpload {
            task,
            info,
            options,
            selected,
            image,
            texture: None,
        }
    }

    /// Whether a custom uploader nobody chose is among the destinations.
    pub fn misses_uploader(&self) -> bool {
        self.options.iter().any(|(_, _, problem)| problem.is_some())
    }

    /// The custom uploaders changed while this window waits (its own button opens their
    /// page): offer what can be chosen now.
    pub fn offer(&mut self, uploaders: Option<Arc<CustomUploaders>>, signed_in: bool) {
        self.info.custom_uploaders = uploaders;
        (self.options, self.selected) = Self::destinations(&self.info, signed_in);
    }

    #[allow(clippy::type_complexity)]
    fn destinations(
        info: &TaskInfo,
        signed_in: bool,
    ) -> (
        Vec<(Destination, String, Option<&'static str>)>,
        Option<usize>,
    ) {
        let settings = &info.settings;
        let mut options = Vec::new();
        let mut selected = None;
        // Only destinations whose account is configured are offered
        // (`UploadersConfigValidator`): Modlight, when signed in; a custom uploader where
        // the kind goes to one (not upstream), which needs no account.
        let custom = info.custom_uploaders.as_deref();
        let mut add = |destination: Destination, kind: UploaderKind, is_selected: bool| {
            let (label, problem) = match custom.and_then(|c| c.target(kind)) {
                Some(CustomTarget::NotSet(kind)) => (
                    t(port::CustomUploaderPageNotSetLabel).to_string(),
                    Some(kind.not_set_text()),
                ),
                Some(target) => (target.name(), None),
                None if signed_in => ("Modlight".to_string(), None),
                None => return,
            };
            if is_selected && selected.is_none() {
                selected = Some(options.len());
            }
            options.push((destination, label, problem));
        };
        match info.data_type {
            DataType::Image => {
                add(
                    Destination::Image(ImageDestination::Modlight),
                    UploaderKind::Image,
                    settings.image_destination == ImageDestination::Modlight,
                );
                add(
                    Destination::ImageFile(FileDestination::Modlight),
                    UploaderKind::File,
                    settings.image_destination == ImageDestination::FileUploader
                        && settings.image_file_destination == FileDestination::Modlight,
                );
            }
            DataType::Text => {
                add(
                    Destination::Text(TextDestination::Modlight),
                    UploaderKind::Text,
                    settings.text_destination == TextDestination::Modlight,
                );
                add(
                    Destination::TextFile(FileDestination::Modlight),
                    UploaderKind::File,
                    settings.text_destination == TextDestination::FileUploader
                        && settings.text_file_destination == FileDestination::Modlight,
                );
            }
            DataType::File => add(
                Destination::File(FileDestination::Modlight),
                UploaderKind::File,
                settings.file_destination == FileDestination::Modlight,
            ),
            DataType::Url => add(Destination::Shortener, UploaderKind::UrlShortener, true),
            DataType::Default => {}
        }
        (options, selected)
    }

    #[cfg(test)]
    pub fn destination_names(&self) -> Vec<String> {
        self.options
            .iter()
            .map(|(_, name, _)| name.clone())
            .collect()
    }

    /// Why the chosen destination cannot take it.
    fn problem(&self) -> Option<&'static str> {
        self.options.get(self.selected?)?.2
    }

    fn prompt(&self) -> String {
        match self.selected.and_then(|i| self.options.get(i)) {
            Some((_, _, Some(problem))) => (*problem).to_string(),
            Some((_, label, None)) => format(
                t(s::BeforeUploadWindow_UploadPrompt),
                &[Arg::from(&self.info.file_name), Arg::from(label)],
            ),
            None => t(s::BeforeUploadWindow_ChooseDestination).to_string(),
        }
    }

    fn choose(&mut self, index: usize) {
        self.selected = Some(index);
        let settings = &mut self.info.settings;
        match self.options[index].0 {
            Destination::Image(destination) => settings.image_destination = destination,
            Destination::ImageFile(destination) => {
                settings.image_destination = ImageDestination::FileUploader;
                settings.image_file_destination = destination;
            }
            Destination::Text(destination) => settings.text_destination = destination,
            Destination::TextFile(destination) => {
                settings.text_destination = TextDestination::FileUploader;
                settings.text_file_destination = destination;
            }
            Destination::File(destination) => {
                settings.image_destination = ImageDestination::FileUploader;
                settings.text_destination = TextDestination::FileUploader;
                settings.image_file_destination = destination;
                settings.text_file_destination = destination;
                settings.file_destination = destination;
            }
            Destination::Shortener => {}
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, colors: &Colors) -> Option<BeforeUploadOutcome> {
        background(ui, colors);
        let full = ui.max_rect();
        let prompt = self.prompt();
        let band = header_band(
            ui,
            colors,
            full.min,
            full.width(),
            icons::UPLOAD,
            t(s::BeforeUploadWindow_Heading),
            19.0,
            Some(&prompt),
            6.0,
            true,
        );
        let body = Rect::from_min_max(
            pos2(full.left() + 18.0, band.bottom() + 14.0),
            pos2(full.right() - 18.0, full.bottom() - 18.0),
        );
        let buttons_top = body.bottom() - 40.0;
        let list = Rect::from_min_max(body.min, pos2(body.left() + 360.0, buttons_top - 10.0));
        let preview = Rect::from_min_max(
            pos2(list.right() + 14.0, body.top()),
            pos2(body.right(), buttons_top - 10.0),
        );
        let painter = ui.painter().clone();
        let mut outcome = None;

        // Destinations.
        painter.rect_filled(list, 6.0, colors.background_panel());
        painter.rect_stroke(
            list,
            6.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        let inner = list.shrink(8.0);
        let head = Rect::from_min_size(inner.min, vec2(inner.width(), 7.0 + 18.0 + 7.0));
        painter.rect_filled(head, 6.0, colors.background_toolbar());
        paint_icon(
            ui,
            &painter,
            pos2(head.left() + 10.0 + 8.0, head.center().y),
            icons::UPLOAD,
            16.0,
            colors.accent_start(),
        );
        paint_text(
            ui,
            &painter,
            Rect::from_min_max(pos2(head.left() + 10.0 + 16.0 + 7.0, head.top()), head.max),
            Align2::LEFT_CENTER,
            t(s::BeforeUploadWindow_Destination),
            13.0,
            Weight::SemiBold,
            colors.text_secondary(),
        );
        let mut y = head.bottom() + 6.0 + 2.0;
        for index in 0..self.options.len() {
            let row = Rect::from_min_size(
                pos2(inner.left() + 4.0 + 2.0, y),
                vec2(inner.width() - 12.0, 28.0),
            );
            let response = ui.interact(
                row,
                egui::Id::new(("before-upload-option", index)),
                Sense::click(),
            );
            let checked = self.selected == Some(index);
            let circle = pos2(row.left() + 7.0 + 10.0, row.center().y);
            painter.circle_filled(
                circle,
                10.0,
                if checked {
                    colors.accent_start()
                } else {
                    colors.control_background()
                },
            );
            if checked {
                painter.circle_filled(circle, 4.0, colors.accent_foreground());
            } else {
                painter.circle_stroke(
                    circle,
                    9.5,
                    Stroke::new(
                        1.0,
                        if response.hovered() {
                            colors.accent_start()
                        } else {
                            colors.border()
                        },
                    ),
                );
            }
            let label = layout(
                ui,
                trimmed(
                    &self.options[index].1,
                    13.0,
                    Weight::Normal,
                    colors.text(),
                    row.width() - 40.0,
                    1,
                ),
            );
            crate::widgets::paint_text_left(
                &painter,
                circle.x + 10.0 + 8.0,
                row.center().y,
                label,
                colors.text(),
            );
            if response.clicked() {
                self.choose(index);
            }
            y += 28.0;
        }

        // The preview.
        // `panel-card checkered-surface`: the window's panel-card background wins.
        painter.rect_filled(preview, 6.0, colors.background_panel());
        painter.rect_stroke(
            preview,
            6.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        if let Some(image) = &self.image {
            let texture = self.texture.get_or_insert_with(|| {
                // Past one texture's side the GPU refuses it and the app ends.
                let color = crate::media::texture_color_image(ui.ctx(), image);
                ui.ctx().load_texture(
                    format!("before-upload-{}", self.task),
                    color,
                    egui::TextureOptions::LINEAR,
                )
            });
            let area = preview.shrink(10.0);
            let (w, h) = (image.width() as f32, image.height() as f32);
            let scale = (area.width() / w).min(area.height() / h);
            let rect = Rect::from_center_size(area.center(), vec2(w * scale, h * scale));
            painter.image(
                texture.id(),
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            let badge_text = format!("{} × {}", image.width(), image.height());
            let galley = layout(
                ui,
                trimmed(
                    &badge_text,
                    12.0,
                    Weight::SemiBold,
                    Color32::WHITE,
                    200.0,
                    1,
                ),
            );
            let badge = Rect::from_min_size(
                pos2(
                    preview.right() - 8.0 - galley.size().x - 14.0,
                    preview.bottom() - 8.0 - galley.size().y - 6.0,
                ),
                vec2(galley.size().x + 14.0, galley.size().y + 6.0),
            );
            painter.rect_filled(
                badge,
                4.0,
                Color32::from_rgba_unmultiplied(0x20, 0x20, 0x20, 0xCC),
            );
            painter.galley(badge.min + vec2(7.0, 3.0), galley, Color32::WHITE);
            let surface = ui.interact(
                preview,
                egui::Id::new(("before-upload-preview", self.task)),
                Sense::click(),
            );
            egui::Popup::context_menu(&surface)
                .frame(crate::menus::frame(colors))
                .show(|ui| {
                    let entries = [crate::menus::Entry::item(
                        t(s::BeforeUploadWindow_CopyPreviewImage),
                        icons::IMAGE,
                        crate::commands::Command::NotYet,
                    )];
                    if crate::menus::entries(ui, colors, &entries).is_some() {
                        outcome = Some(BeforeUploadOutcome::CopyImage);
                    }
                });
        } else {
            let text = if self.info.file_name.is_empty() {
                t(s::BeforeUploadWindow_NoPreview).to_string()
            } else {
                self.info.file_name.clone()
            };
            let note = layout(ui, {
                let mut job = wrapped(
                    &text,
                    13.0,
                    Weight::SemiBold,
                    colors.text_secondary(),
                    320.0_f32.min(preview.width() - 20.0),
                );
                job.halign = egui::Align::Center;
                job
            });
            let total = 48.0 + 8.0 + note.size().y;
            let top = preview.center().y - total / 2.0;
            let mut faded = painter.clone();
            faded.set_opacity(0.45);
            paint_icon(
                ui,
                &faded,
                pos2(preview.center().x, top + 24.0),
                icons::FILE_TEXT,
                48.0,
                colors.text_secondary(),
            );
            painter.galley(
                pos2(preview.center().x, top + 48.0 + 8.0),
                note,
                colors.text_secondary(),
            );
        }

        // Cancel, Upload.
        let (plain, primary) = compact_looks(colors);
        let (cancel, upload) = (
            t(s::BeforeUploadWindow_Cancel),
            t(s::BeforeUploadWindow_Upload),
        );
        let upload_w = button_width(ui, &primary, Content::label(upload));
        let cancel_w = button_width(ui, &plain, Content::label(cancel));
        let upload_rect = Rect::from_min_size(
            pos2(body.right() - upload_w, buttons_top),
            vec2(upload_w, 40.0),
        );
        let cancel_rect = Rect::from_min_size(
            pos2(upload_rect.left() - 7.0 - cancel_w, buttons_top),
            vec2(cancel_w, 40.0),
        );
        if button_at(
            ui,
            colors,
            &plain,
            Content::label(cancel),
            true,
            cancel_rect,
        )
        .clicked()
            || ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            outcome = Some(BeforeUploadOutcome::Cancel);
        }
        let problem = self.problem().is_some();
        if problem {
            let open = t(port::CustomUploaderPageOpenSettings);
            let open_w = button_width(ui, &plain, Content::label(open));
            let open_rect = Rect::from_min_size(
                pos2(cancel_rect.left() - 7.0 - open_w, buttons_top),
                vec2(open_w, 40.0),
            );
            if button_at(ui, colors, &plain, Content::label(open), true, open_rect).clicked() {
                outcome = Some(BeforeUploadOutcome::OpenSettings);
            }
        }
        if !problem
            && (button_at(
                ui,
                colors,
                &primary,
                Content::label(upload),
                true,
                upload_rect,
            )
            .clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            outcome = Some(BeforeUploadOutcome::Upload(Box::new(
                self.info.settings.clone(),
            )));
        }
        if problem {
            // Nothing to press: it could only fail.
            let _ = button_at(
                ui,
                colors,
                &primary,
                Content::label(upload),
                false,
                upload_rect,
            );
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture past one texture's side is shown shrunk to one texture; uploaded whole,
    /// the GPU refuses it and the app ends as the window opens.
    #[test]
    fn a_picture_larger_than_a_texture_still_shows() {
        let mut info = TaskInfo::new(Default::default());
        info.data_type = DataType::Image;
        info.metadata.image = Some(Arc::new(crate::media::picture_past_a_texture()));
        let window = BeforeUpload::new(1, info, true);
        let colors = crate::media::test_colors();
        let harness = crate::media::render(window, move |ui, window: &mut BeforeUpload| {
            let _ = window.ui(ui, &colors);
        });
        assert!(harness.state().texture.is_some());
        crate::media::assert_textures_fit(&harness.ctx);
    }
}
