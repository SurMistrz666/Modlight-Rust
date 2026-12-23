//! "This file is already on the server": asked before a file somebody chose is uploaded,
//! when the account has one with exactly the same content. Not in upstream's app; its web
//! panel asks the same before it uploads. Drawn like "This file already exists": a toolbar
//! header, the file that is there, and what can be done as wide buttons.

use egui::{Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_api::ExistingFile;
use modlight_core::icons;
use modlight_core::l10n::{port, s, t};
use modlight_core::tasks::host::CopyChoice;

use super::background;
use super::file_exists::{action_button, header};
use crate::theme::{Colors, Weight};
use crate::widgets::{checkbox_weighted, layout, paint_icon, trimmed};

pub const WIDTH: f32 = 520.0;

#[derive(Clone, Debug, PartialEq)]
pub struct AlreadyThere {
    /// The task that waits for the answer.
    pub task: u64,
    name: String,
    /// Where it is, how old and how large.
    details: String,
    link: String,
    /// Whether other uploads are waiting, which the same can be done with.
    others: bool,
    for_all: bool,
    pub content_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlreadyThereOutcome {
    pub choice: CopyChoice,
    /// The same for every file of this batch the account has.
    pub for_all: bool,
}

impl AlreadyThere {
    /// Not uploading, which closing the window means as well.
    pub const CLOSED: AlreadyThereOutcome = AlreadyThereOutcome {
        choice: CopyChoice::Skip,
        for_all: false,
    };

    /// `asked_for` is the name of the file being uploaded, for one the server has no name of.
    pub fn new(
        task: u64,
        asked_for: &str,
        existing: &ExistingFile,
        others: bool,
        now: chrono::DateTime<chrono::Utc>,
    ) -> AlreadyThere {
        let folder = existing
            .folder_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| t(s::MySpace_DuplicatesNoFolder).to_string());
        let created = existing
            .created_at
            .as_deref()
            .and_then(modlight_api::models::parse_time);
        AlreadyThere {
            task,
            name: existing
                .filename
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| asked_for.to_string()),
            details: [
                folder,
                modlight_core::format::age_of(created, now),
                modlight_core::format::cloud_size(existing.size),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · "),
            link: existing.link().unwrap_or_default().to_string(),
            others,
            for_all: false,
            content_height: 400.0,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, colors: &Colors) -> Option<AlreadyThereOutcome> {
        background(ui, colors);
        let full = ui.max_rect();
        let bottom = header(
            ui,
            colors,
            icons::CLOUD_CHECK,
            t(port::CopyFoundHeading),
            t(port::CopyFoundInstruction),
        );
        let left = full.left() + 18.0;
        let inner = full.width() - 36.0;
        let mut y = bottom + 14.0;

        // The file that is there: its name, and where, when and how large.
        let painter = ui.painter().clone();
        let card = Rect::from_min_size(pos2(left, y), vec2(inner, 54.0));
        painter.rect_filled(card, 6.0, colors.background_panel());
        painter.rect_stroke(
            card,
            6.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        paint_icon(
            ui,
            &painter,
            pos2(card.left() + 12.0 + 9.0, card.center().y),
            icons::FILE,
            18.0,
            colors.accent_ink(),
        );
        let text_left = card.left() + 12.0 + 18.0 + 10.0;
        let text_width = card.right() - 12.0 - text_left;
        let name = layout(
            ui,
            trimmed(
                &self.name,
                13.0,
                Weight::SemiBold,
                colors.heading(),
                text_width,
                1,
            ),
        );
        let details = layout(
            ui,
            trimmed(
                &self.details,
                12.0,
                Weight::Normal,
                colors.text_secondary(),
                text_width,
                1,
            ),
        );
        let top = card.center().y - (name.size().y + 2.0 + details.size().y) / 2.0;
        let name_height = name.size().y;
        painter.galley(pos2(text_left, top), name, colors.heading());
        painter.galley(
            pos2(text_left, top + name_height + 2.0),
            details,
            colors.text_secondary(),
        );
        ui.interact(card, ui.id().with("there"), Sense::hover())
            .on_hover_text(&self.name);
        y = card.bottom() + 12.0;

        let mut choice = None;
        let actions = [
            (
                icons::LINK,
                t(port::CopyFoundUse),
                Some(self.link.as_str()),
                CopyChoice::UseIt,
            ),
            (
                icons::UPLOAD,
                t(port::CopyFoundUpload),
                Some(t(port::CopyFoundUploadHint)),
                CopyChoice::UploadAgain,
            ),
            (icons::X, t(port::CopyFoundSkip), None, CopyChoice::Skip),
        ];
        for (glyph, title, line, which) in actions {
            let rect = Rect::from_min_size(pos2(left, y), vec2(inner, 52.0));
            let plain = which == CopyChoice::Skip;
            if action_button(ui, colors, rect, glyph, title, line, None, true, plain) {
                choice = Some(which);
            }
            y += 52.0 + 8.0;
        }
        if self.others {
            let mut check = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(pos2(left, y), vec2(inner, 32.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            checkbox_weighted(
                &mut check,
                colors,
                &mut self.for_all,
                Some(t(port::CopyFoundForAll)),
                true,
                Weight::Normal,
            );
            y += 32.0 + 8.0;
        }
        let end = y - 8.0 + 18.0;
        ui.allocate_rect(
            Rect::from_min_max(full.min, pos2(full.right(), end)),
            Sense::hover(),
        );
        self.content_height = end - full.top();

        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if super::chrome::enter_is_for_the_default(ui) {
            choice = Some(CopyChoice::UseIt);
        }
        if escape {
            choice = Some(CopyChoice::Skip);
        }
        choice.map(|choice| AlreadyThereOutcome {
            choice,
            for_all: self.for_all,
        })
    }
}
