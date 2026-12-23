//! "After upload" (`AfterUploadWindow`): 940 by 580, resizable down to 760 by 460. The
//! link in every clipboard format on the left, the picture on the right on a checkered
//! surface with its size, and a row of buttons: copy the image, copy the selected
//! format, open the link, open the file, open its folder, close. Closes itself after a
//! minute when `AutoCloseAfterUploadForm` is set.

use std::path::PathBuf;
use std::sync::Arc;

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_core::icons;
use modlight_core::l10n::{s, t, uploaders};
use modlight_core::names::upload_info as formats;
use modlight_core::tasks::info::{DataType, TaskInfo};

use super::background;
use super::chrome::header_band;
use super::upload_file::{self, OnPicture, Seen};
use crate::media::Preview;
use crate::theme::{Colors, Weight};
use crate::widgets::{
    Content, Look, button_at, button_width, job, layout, paint_icon, paint_text, trimmed,
};

pub const WIDTH: f32 = 940.0;
pub const HEIGHT: f32 = 580.0;
pub const MIN_WIDTH: f32 = 760.0;
pub const MIN_HEIGHT: f32 = 460.0;

/// One row of the format list (`AfterUploadFormatItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct FormatItem {
    pub group: String,
    pub description: String,
    pub text: String,
}

/// What a click asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum AfterUploadAction {
    Picture(OnPicture),
    CopyText(String),
    OpenUrl(String),
    OpenFile(PathBuf),
    RevealFile(PathBuf),
    Close,
}

pub struct AfterUpload {
    pub key: u64,
    pub info: TaskInfo,
    pub formats: Vec<FormatItem>,
    pub selected: usize,
    /// The file and its picture, once another thread has looked.
    seen: Option<Seen>,
    pub opened_at: Option<f64>,
    pub auto_close: bool,
    /// The remote picture was asked for (only once).
    pub remote_requested: bool,
}

/// `CreateFormats`: every link format that has a value, and then the person's own; those
/// around a picture only when their link shows one.
///
/// Not upstream, which had the last three kinds for a link that ends in an image's name
/// alone. What Modlight hands out is the file's page, as a rule, next to the link of the
/// file itself; a link may say more after a "?" (Discord's end in "a.png?ex=65"); and
/// without a thumbnail the formats around one show a broken picture.
pub fn create_formats(
    info: &TaskInfo,
    custom: &[(String, String)],
    parse: &dyn Fn(&str) -> String,
) -> Vec<FormatItem> {
    let shows_image = |link: &str| {
        let file = link.split(['?', '#']).next().unwrap_or_default();
        [link, file]
            .into_iter()
            .any(modlight_core::names::file_helpers::is_image_file)
    };
    let thumbnail = info.result.thumbnail_url.as_str();
    let is_image_url = shows_image(&info.result.url);
    let has_thumbnail = !thumbnail.is_empty() && (is_image_url || shows_image(thumbnail));
    let links = t(s::AfterUploadWindow_GroupLinks).to_string();
    let forums = t(s::AfterUploadWindow_GroupForums).to_string();
    let local = t(s::AfterUploadWindow_GroupLocal).to_string();
    let rows: [(&str, &'static str, String, bool); 11] = [
        (
            &links,
            t(uploaders::LinkFormatEnum_URL),
            info.result.url.clone(),
            true,
        ),
        (
            &forums,
            t(uploaders::LinkFormatEnum_ForumImage),
            parse(formats::FORUM_IMAGE),
            is_image_url,
        ),
        (
            "HTML",
            t(uploaders::LinkFormatEnum_HTMLImage),
            parse(formats::HTML_IMAGE),
            is_image_url,
        ),
        (
            "Wiki",
            t(uploaders::LinkFormatEnum_WikiImage),
            parse(formats::WIKI_IMAGE),
            is_image_url,
        ),
        (
            &links,
            t(uploaders::LinkFormatEnum_ShortenedURL),
            info.result.shortened_url.clone(),
            true,
        ),
        (
            &forums,
            t(uploaders::LinkFormatEnum_ForumLinkedImage),
            parse(formats::FORUM_LINKED_IMAGE),
            has_thumbnail,
        ),
        (
            "HTML",
            t(uploaders::LinkFormatEnum_HTMLLinkedImage),
            parse(formats::HTML_LINKED_IMAGE),
            has_thumbnail,
        ),
        (
            "Wiki",
            t(uploaders::LinkFormatEnum_WikiLinkedImage),
            parse(formats::WIKI_LINKED_IMAGE),
            has_thumbnail,
        ),
        (
            &links,
            t(uploaders::LinkFormatEnum_ThumbnailURL),
            thumbnail.to_string(),
            true,
        ),
        (
            &local,
            t(uploaders::LinkFormatEnum_LocalFilePath),
            info.file_path().to_string(),
            true,
        ),
        (
            &local,
            t(uploaders::LinkFormatEnum_LocalFilePathUri),
            file_uri(info.file_path()),
            true,
        ),
    ];
    let own_group = t(s::AfterUploadWindow_GroupCustom);
    let own = custom
        .iter()
        .map(|(description, format)| (own_group, description.as_str(), parse(format), true));
    rows.into_iter()
        .chain(own)
        .filter(|(_, _, text, shown)| *shown && !text.is_empty())
        .map(|(group, description, text, _)| FormatItem {
            group: group.to_string(),
            description: description.to_string(),
            text,
        })
        .collect()
}

/// `GetLocalFilePathAsUri`: `file:///...`. Only for a file that exists: the window takes it
/// off the list when there is none ([`AfterUpload::file_seen`]).
fn file_uri(path: &str) -> String {
    url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_default()
}

impl AfterUpload {
    pub fn new(
        key: u64,
        info: TaskInfo,
        formats: Vec<FormatItem>,
        auto_close: bool,
    ) -> AfterUpload {
        AfterUpload {
            key,
            info,
            formats,
            selected: 0,
            seen: None,
            opened_at: None,
            auto_close,
            remote_requested: false,
        }
    }

    /// The window title: "Modlight - After upload - `<file>`".
    pub fn title(&self) -> String {
        let path = self.info.file_path();
        let is_there = self.seen.as_ref().is_none_or(|seen| seen.file_is_there);
        let name = if !path.is_empty() && is_there {
            path.to_string()
        } else {
            self.info.file_name.clone()
        };
        format!("{} - {name}", t(s::AfterUploadWindow_Title))
    }

    /// Whether the remote picture should be fetched now (once, for an image link with
    /// nothing local to show).
    pub fn wants_remote_preview(&mut self) -> Option<String> {
        if self.remote_requested
            || self.seen.as_ref().is_none_or(|seen| seen.preview.is_some())
            || self.info.data_type != DataType::Image
            || self.info.result.url.is_empty()
        {
            return None;
        }
        self.remote_requested = true;
        Some(self.info.result.url.clone())
    }

    /// Another thread has looked for the file.
    pub fn file_seen(&mut self, seen: Seen) {
        if !seen.file_is_there {
            let selected = self.formats.get(self.selected).cloned();
            let local = t(s::AfterUploadWindow_GroupLocal);
            self.formats
                .retain(|f| f.group != local || !f.text.starts_with("file://"));
            let place = self
                .formats
                .iter()
                .position(|f| Some(f) == selected.as_ref());
            self.selected = place.unwrap_or(0);
        }
        self.seen = Some(seen);
    }

    /// The picture behind the link has come.
    pub fn set_preview(&mut self, preview: Preview) {
        if let Some(seen) = &mut self.seen {
            seen.preview = Some(preview);
        }
    }

    pub fn picture(&self) -> Option<Arc<image::RgbaImage>> {
        let preview = self.seen.as_ref()?.preview.as_ref()?;
        Some(preview.picture.clone())
    }

    /// How many pixels of the picture make a point, when that is known.
    pub fn scale(&self) -> Option<f64> {
        self.seen.as_ref()?.scale
    }

    fn selected_text(&self) -> Option<String> {
        self.formats
            .get(self.selected)
            .or_else(|| self.formats.first())
            .map(|f| f.text.clone())
            .filter(|t| !t.is_empty())
    }

    pub fn ui(&mut self, ui: &mut Ui, colors: &Colors, now: f64) -> Option<AfterUploadAction> {
        let opened = *self.opened_at.get_or_insert(now);
        if self.auto_close {
            if now - opened >= 60.0 {
                return Some(AfterUploadAction::Close);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        background(ui, colors);
        let escape = super::chrome::escape_is_for_the_window(ui);
        let full = ui.max_rect();
        let result_text = if !self.info.result.url.is_empty() {
            self.info.result.url.clone()
        } else {
            self.info.file_name.clone()
        };
        let band = header_band(
            ui,
            colors,
            full.min,
            full.width(),
            icons::CIRCLE_CHECK,
            t(s::AfterUploadWindow_UploadComplete),
            19.0,
            Some(&result_text),
            6.0,
            false,
        );

        // Body: margin 18,14,18,18; two columns (*, 380) 14 apart; buttons under both.
        let body = Rect::from_min_max(
            pos2(full.left() + 18.0, band.bottom() + 14.0),
            pos2(full.right() - 18.0, full.bottom() - 18.0),
        );
        let buttons_top = body.bottom() - 40.0;
        // The picture gives way first in a small window: the names of the formats were cut.
        let preview_width = (body.width() - 14.0 - 410.0).clamp(240.0, 380.0);
        let preview = Rect::from_min_max(
            pos2(body.right() - preview_width, body.top()),
            pos2(body.right(), buttons_top - 10.0),
        );
        let list = Rect::from_min_max(body.min, pos2(preview.left() - 14.0, buttons_top - 10.0));
        let mut action = None;

        // The format list in a panel card.
        let painter = ui.painter().clone();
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
            icons::LINK,
            16.0,
            colors.accent_ink(),
        );
        paint_text(
            ui,
            &painter,
            Rect::from_min_max(pos2(head.left() + 10.0 + 16.0 + 7.0, head.top()), head.max),
            Align2::LEFT_CENTER,
            t(s::AfterUploadWindow_ClipboardFormats),
            13.0,
            Weight::SemiBold,
            colors.text_secondary(),
        );
        let rows_rect = Rect::from_min_max(pos2(inner.left(), head.bottom() + 6.0), inner.max);
        // Not upstream, whose names have 130 and most of them are cut short.
        let names_width = self
            .formats
            .iter()
            .map(|format| {
                let name = job(&format.description, 13.0, Weight::SemiBold, colors.text());
                layout(ui, name).size().x.ceil()
            })
            .fold(130.0, f32::max)
            .min(rows_rect.width() * 0.5);
        let mut rows_ui = ui.new_child(egui::UiBuilder::new().max_rect(rows_rect));
        egui::ScrollArea::vertical()
            .id_salt(("after-upload-formats", self.key))
            .auto_shrink([false, false])
            .show(&mut rows_ui, |ui| {
                for (index, format) in self.formats.iter().enumerate() {
                    ui.add_space(1.0);
                    let (row, response) = ui.allocate_exact_size(
                        vec2(rows_rect.width(), 6.0 + 30.0 + 6.0),
                        Sense::click(),
                    );
                    ui.add_space(1.0);
                    let selected = index == self.selected;
                    // Not upstream: its item template's own colour (Text.Secondary) beats the
                    // selected item's, grey on the accent, which nobody can read.
                    let text_color = if selected {
                        colors.selected_text()
                    } else {
                        colors.text_secondary()
                    };
                    if selected {
                        crate::widgets::paint_selected_segment(ui.painter(), colors, row, 4.0);
                    } else if response.hovered() {
                        ui.painter()
                            .rect_filled(row, 4.0, colors.control_background_hover());
                    }
                    let group = layout(
                        ui,
                        trimmed(
                            &format.group,
                            11.0,
                            Weight::SemiBold,
                            text_color,
                            names_width,
                            1,
                        ),
                    );
                    let description = layout(
                        ui,
                        trimmed(
                            &format.description,
                            13.0,
                            Weight::SemiBold,
                            text_color,
                            names_width,
                            1,
                        ),
                    );
                    let stack = group.size().y + 1.0 + description.size().y;
                    let top = row.center().y - stack / 2.0;
                    let mut faded = ui.painter().clone();
                    faded.set_opacity(0.72);
                    let group_h = group.size().y;
                    faded.galley(pos2(row.left() + 8.0, top), group, text_color);
                    ui.painter().galley(
                        pos2(row.left() + 8.0, top + group_h + 1.0),
                        description,
                        text_color,
                    );
                    let text_left = row.left() + 8.0 + names_width + 10.0;
                    let text = ui.fonts_mut(|f| {
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            format.text.clone(),
                            egui::FontId::monospace(12.0),
                            text_color,
                        );
                        job.wrap = egui::text::TextWrapping {
                            max_width: (row.right() - 8.0 - text_left).max(10.0),
                            // Not upstream, which shows one line of it.
                            max_rows: 2,
                            break_anywhere: true,
                            overflow_character: Some('…'),
                        };
                        f.layout_job(job)
                    });
                    crate::widgets::paint_text_left(
                        ui.painter(),
                        text_left,
                        row.center().y,
                        text,
                        text_color,
                    );
                    let response = response.on_hover_text(&format.text);
                    if response.clicked() {
                        self.selected = index;
                    }
                    if response.double_clicked() {
                        self.selected = index;
                        action = self.selected_text().map(AfterUploadAction::CopyText);
                    }
                }
            });

        // The preview on a checkered surface, or the "no preview" note.
        // `panel-card checkered-surface`: the window's panel-card background wins.
        painter.rect_filled(preview, 6.0, colors.background_panel());
        painter.rect_stroke(
            preview,
            6.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        let has_looked = self.seen.is_some();
        if let Some(shown) = self.seen.as_mut().and_then(|seen| seen.preview.as_mut()) {
            let image = shown.picture.clone();
            let area = preview.shrink(10.0);
            let (w, h) = (image.width() as f32, image.height() as f32);
            let scale = (area.width() / w).min(area.height() / h);
            let size = vec2(w * scale, h * scale);
            let name = format!("after-upload-{}", self.key);
            let texture = shown.texture(ui.ctx(), &name, size);
            let rect = Rect::from_center_size(area.center(), size);
            painter.image(
                texture,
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
            let id = egui::Id::new(("after-upload-preview", self.key));
            let copy = t(s::AfterUploadWindow_CopyPreviewImage);
            let asked = upload_file::surface(ui, colors, preview, id, Some(copy));
            action = action.or(asked.map(AfterUploadAction::Picture));
        } else if has_looked {
            let note = layout(
                ui,
                trimmed(
                    t(s::AfterUploadWindow_NoPreview),
                    13.0,
                    Weight::SemiBold,
                    colors.text_secondary(),
                    preview.width() - 20.0,
                    1,
                ),
            );
            let total = 48.0 + 8.0 + note.size().y;
            let top = preview.center().y - total / 2.0;
            let mut faded = painter.clone();
            faded.set_opacity(0.45);
            paint_icon(
                ui,
                &faded,
                pos2(preview.center().x, top + 24.0),
                icons::LINK,
                48.0,
                colors.text_secondary(),
            );
            let note_w = note.size().x;
            painter.galley(
                pos2(preview.center().x - note_w / 2.0, top + 48.0 + 8.0),
                note,
                colors.text_secondary(),
            );
        }

        // The buttons.
        let file = self.info.file_path().to_string();
        let file_exists = self.seen.as_ref().is_some_and(|seen| seen.file_is_there);
        let mut icon_look = Look::button(colors);
        icon_look.width = Some(40.0);
        icon_look.padding_x = 0.0;
        let icon_buttons: [(char, &str, bool, u8); 5] = [
            (
                icons::IMAGE,
                t(s::AfterUploadWindow_CopyImage),
                self.picture().is_some(),
                0,
            ),
            (
                icons::COPY,
                t(s::AfterUploadWindow_CopySelectedFormat),
                !self.formats.is_empty(),
                1,
            ),
            (
                icons::EXTERNAL_LINK,
                t(s::AfterUploadWindow_OpenLink),
                !self.info.result.url.is_empty(),
                2,
            ),
            (
                icons::FILE,
                t(s::AfterUploadWindow_OpenFile),
                file_exists,
                3,
            ),
            (
                icons::FOLDER,
                t(s::AfterUploadWindow_OpenContainingFolder),
                file_exists,
                4,
            ),
        ];
        let mut x = body.left();
        for (glyph, tip, enabled, which) in icon_buttons {
            let rect = Rect::from_min_size(pos2(x, buttons_top), vec2(40.0, 40.0));
            if button_at(ui, colors, &icon_look, Content::icon(glyph), enabled, rect)
                .on_hover_text(tip)
                .clicked()
            {
                action = match which {
                    0 => Some(AfterUploadAction::Picture(OnPicture::Copy)),
                    1 => self.selected_text().map(AfterUploadAction::CopyText),
                    2 => Some(AfterUploadAction::OpenUrl(self.info.result.url.clone())),
                    3 => Some(AfterUploadAction::OpenFile(PathBuf::from(&file))),
                    _ => Some(AfterUploadAction::RevealFile(PathBuf::from(&file))),
                };
            }
            x += 40.0 + 6.0;
        }
        let mut close_look = Look::button(colors);
        close_look.string_text = Some(colors.text());
        close_look.min_width = 96.0;
        close_look.padding_x = 12.0;
        let close_label = t(s::AfterUploadWindow_Close);
        let close_w = button_width(ui, &close_look, Content::label(close_label));
        let close = Rect::from_min_size(
            pos2(body.right() - close_w, buttons_top),
            vec2(close_w, 40.0),
        );
        if button_at(
            ui,
            colors,
            &close_look,
            Content::label(close_label),
            true,
            close,
        )
        .clicked()
            || escape
        {
            action = Some(AfterUploadAction::Close);
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture past one texture's side (a 61 MP photo, three monitors, a long scrolling
    /// capture) is shown shrunk to one texture. The window uploaded it whole, which the GPU
    /// refuses: wgpu's default handler then ends the app as the window opens.
    #[test]
    fn a_picture_larger_than_a_texture_still_shows() {
        let info = TaskInfo::new(Default::default());
        let mut window = AfterUpload::new(1, info, Vec::new(), false);
        window.file_seen(Seen {
            file_is_there: false,
            preview: Some(upload_file::preview(Arc::new(
                crate::media::picture_past_a_texture(),
            ))),
            scale: None,
        });
        let colors = crate::media::test_colors();
        let harness = crate::media::render(window, move |ui, window: &mut AfterUpload| {
            let _ = window.ui(ui, &colors, 0.0);
        });
        assert!(harness.state().picture().is_some());
        crate::media::assert_textures_fit(&harness.ctx);
    }

    /// A picture on a host whose links have a question part had no format but the link, and
    /// one without a thumbnail got three that show a broken picture. The link Modlight gives
    /// is a page's unless the account wants it otherwise: its picture had none of them, and
    /// the person's own formats were nowhere to be seen.
    #[test]
    fn the_formats_are_those_that_work_with_the_link() {
        let mut info = TaskInfo::new(Default::default());
        let custom = [("Mine".to_string(), "$url".to_string())];
        let mut formats = |url: &str, thumbnail: &str| {
            info.result.url = url.into();
            info.result.thumbnail_url = thumbnail.into();
            let formats = create_formats(&info, &custom, &|pattern| pattern.to_string());
            let texts = formats.into_iter().map(|format| format.text);
            texts.filter(|text| text.contains('$')).collect::<Vec<_>>()
        };
        let plain = [
            formats::FORUM_IMAGE,
            formats::HTML_IMAGE,
            formats::WIKI_IMAGE,
        ];
        let linked = [
            formats::FORUM_LINKED_IMAGE,
            formats::HTML_LINKED_IMAGE,
            formats::WIKI_LINKED_IMAGE,
        ];
        let mine = ["$url"];
        assert_eq!(
            formats("https://h.example/a.png?ex=65&is=1", ""),
            [&plain[..], &mine].concat()
        );
        assert_eq!(
            formats("https://h.example/a.png", "https://h.example/thumb/a"),
            [&plain[..], &linked, &mine].concat()
        );
        assert_eq!(
            formats("https://h.example/u/a", "https://h.example/u/a.png"),
            [&linked[..], &mine].concat()
        );
        assert_eq!(
            formats("https://h.example/u/b", "https://h.example/u/b.zip"),
            mine
        );
        assert_eq!(formats("https://h.example/c.zip", ""), mine);
    }

    /// The window opens before anybody knows whether the file is there: nothing is asked of
    /// the link until then, and a file that is gone has no `file:///` to copy.
    #[test]
    fn what_was_seen_of_the_file_decides_what_the_window_offers() {
        let mut info = TaskInfo::new(Default::default());
        info.data_type = DataType::Image;
        info.file_name = "a.png".into();
        info.set_file_path("/x/a.png");
        info.result.url = "https://example.com/a.png".into();
        let custom = [("Mine".to_string(), "$url".to_string())];
        let formats = create_formats(&info, &custom, &|_| "<x>".into());
        let uri = |window: &AfterUpload| {
            let files = window
                .formats
                .iter()
                .filter(|f| f.text == "file:///x/a.png");
            files.count()
        };
        let open = || AfterUpload::new(1, info.clone(), formats.clone(), false);
        let seen = |file_is_there| Seen {
            file_is_there,
            preview: None,
            scale: None,
        };

        let mut there = open();
        assert_eq!(
            there.wants_remote_preview(),
            None,
            "before anybody has looked"
        );
        assert!(there.title().ends_with("/x/a.png"));
        there.file_seen(seen(true));
        assert!(there.title().ends_with("/x/a.png"));
        assert_eq!(uri(&there), 1);
        assert_eq!(
            there.wants_remote_preview().as_deref(),
            Some("https://example.com/a.png")
        );
        assert_eq!(there.wants_remote_preview(), None, "once");

        let mut gone = open();
        gone.selected = gone.formats.len() - 1;
        let chosen = gone.formats[gone.selected].clone();
        assert_eq!(chosen.description, "Mine");
        gone.file_seen(seen(false));
        assert!(gone.title().ends_with("- a.png"));
        assert_eq!(uri(&gone), 0);
        assert_eq!(gone.formats[gone.selected], chosen);
    }
}
