//! What a custom uploader asks for or shows (not upstream's windows; ShareX's `{inputbox}`,
//! `{select}` and `{outputbox}`): one line of text, a choice, or a text to read and copy.
//! Closing a question cancels the upload. The texts may be secrets: nothing here prints
//! them.

use egui::{Rect, Sense, Ui, pos2, vec2};
use modlight_core::icons;
use modlight_core::l10n::{Arg, avalonia, format, port, t};

use super::background;
use super::chrome::header_band;
use super::url_upload::{compact_looks, select_all};
use crate::theme::{Colors, Weight};
use crate::widgets::{Content, Field, button_at, button_width, layout, wrapped};

pub const WIDTH: f32 = 480.0;
/// The choices' or the text's tallest height before it scrolls.
const BODY: f32 = 220.0;
/// The same of the uploader's own words.
const PROMPT: f32 = 84.0;

pub enum Asked {
    Input(String),
    Select(Vec<String>, usize),
    Output(String),
}

pub struct UploaderQuestion {
    /// What the uploader says; empty when that is nothing more than the heading.
    pub prompt: String,
    /// Whose words these are, apart from them: the prompt (and the choices) are the
    /// uploader's own and can say anything. The host comes first, whatever the name.
    pub from: String,
    pub asked: Asked,
    focused: bool,
    /// The chosen row moved by a key: bring it into view.
    moved: bool,
    pub content_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Cancel,
    Copy,
}

impl UploaderQuestion {
    pub fn new(title: &str, uploader: &str, host: &str, asked: Asked) -> UploaderQuestion {
        let mut window = UploaderQuestion {
            prompt: String::new(),
            from: format(
                t(port::CustomUploaderPageFrom),
                &[Arg::from(if host.is_empty() || host == uploader {
                    uploader.to_string()
                } else {
                    format!("{host} ({uploader})")
                })],
            ),
            asked,
            focused: false,
            moved: false,
            content_height: 220.0,
        };
        if title.trim() != window.heading() {
            window.prompt = title.trim().to_string();
        }
        window
    }

    /// The heading, and the window's title: this app's words.
    pub fn heading(&self) -> &'static str {
        t(match self.asked {
            Asked::Input(_) => port::CustomUploaderInputTitle,
            Asked::Select(..) => port::CustomUploaderPageSelectTitle,
            Asked::Output(_) => port::CustomUploaderOutputTitle,
        })
    }

    pub fn ui(&mut self, ui: &mut Ui, colors: &Colors) -> Option<Outcome> {
        background(ui, colors);
        let full = ui.max_rect();
        let band = header_band(
            ui,
            colors,
            full.min,
            full.width(),
            icons::PLUG,
            self.heading(),
            17.0,
            Some(&self.from),
            6.0,
            true,
        );
        let mut top = band.bottom() + 14.0;
        let left = full.left() + 18.0;
        let width = full.width() - 36.0;
        if !self.prompt.is_empty() {
            let galley = layout(
                ui,
                wrapped(
                    &self.prompt,
                    13.0,
                    Weight::Normal,
                    colors.text(),
                    width - 10.0,
                ),
            );
            let height = galley.size().y.min(PROMPT);
            let area = Rect::from_min_size(pos2(left, top), vec2(width, height));
            let mut words = ui.new_child(egui::UiBuilder::new().max_rect(area));
            egui::ScrollArea::vertical()
                .id_salt("custom-uploader-prompt")
                .max_height(height)
                .auto_shrink([false, false])
                .show(&mut words, |ui| {
                    let size = vec2(width - 10.0, galley.size().y);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    ui.painter().galley(rect.min, galley, colors.text());
                });
            top += height + 10.0;
        }
        let height = match &self.asked {
            Asked::Input(_) => 36.0,
            Asked::Select(values, _) => (values.len() as f32 * 32.0).clamp(32.0, BODY),
            Asked::Output(_) => BODY,
        };
        let area = Rect::from_min_size(pos2(left, top), vec2(width, height));
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(area));
        match &mut self.asked {
            Asked::Input(value) => {
                let id = egui::Id::new("custom-uploader-input");
                let response = Field {
                    height: 36.0,
                    width: Some(width),
                    id: Some(id),
                    ..Field::new(value)
                }
                .show(&mut body, colors);
                if !self.focused {
                    response.request_focus();
                    select_all(ui, id, value);
                    self.focused = true;
                }
            }
            Asked::Select(values, selected) => {
                let (up, down) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                    )
                });
                let before = *selected;
                if up {
                    *selected = selected.saturating_sub(1);
                }
                if down && *selected + 1 < values.len() {
                    *selected += 1;
                }
                self.moved |= before != *selected;
                let moved = std::mem::take(&mut self.moved);
                egui::ScrollArea::vertical()
                    .id_salt("custom-uploader-select")
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show(&mut body, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (index, value) in values.iter().enumerate() {
                            let response = crate::controls::radio_row_within(
                                ui,
                                colors,
                                *selected == index,
                                value,
                                true,
                                width - 28.0 - 12.0,
                            );
                            if moved && *selected == index {
                                ui.scroll_to_rect_animation(
                                    response.rect,
                                    None,
                                    egui::style::ScrollAnimation::none(),
                                );
                            }
                            // The arrows choose; they do not walk the focus.
                            if response.has_focus() {
                                ui.memory_mut(|m| {
                                    m.set_focus_lock_filter(
                                        response.id,
                                        egui::EventFilter {
                                            vertical_arrows: true,
                                            ..Default::default()
                                        },
                                    )
                                });
                            }
                            if response.on_hover_text(value.as_str()).clicked() {
                                *selected = index;
                            }
                        }
                    });
            }
            Asked::Output(text) => {
                super::chrome::input_card(&body, colors, area);
                let mut inner = body.new_child(egui::UiBuilder::new().max_rect(area.shrink(8.0)));
                egui::ScrollArea::vertical()
                    .id_salt("custom-uploader-output")
                    .max_height(height - 16.0)
                    .auto_shrink([false, false])
                    .show(&mut inner, |ui| {
                        // Read only, and selectable.
                        let mut shown = text.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .frame(egui::Frame::NONE)
                                .font(egui::FontId::proportional(13.0))
                                .text_color(colors.text())
                                .desired_width(f32::INFINITY),
                        );
                    });
            }
        }

        let buttons = area.bottom() + 14.0;
        let output = matches!(self.asked, Asked::Output(_));
        let (plain, primary) = compact_looks(colors);
        let ok = t(avalonia::MessageBox_OK);
        let other = t(if output {
            port::CustomUploaderPageCopy
        } else {
            port::CustomUploaderPageCancel
        });
        let ok_w = button_width(ui, &primary, Content::label(ok));
        let other_w = button_width(ui, &plain, Content::label(other));
        let ok_rect =
            Rect::from_min_size(pos2(full.right() - 18.0 - ok_w, buttons), vec2(ok_w, 40.0));
        let other_rect = Rect::from_min_size(
            pos2(ok_rect.left() - 7.0 - other_w, buttons),
            vec2(other_w, 40.0),
        );
        let other_response = button_at(ui, colors, &plain, Content::label(other), true, other_rect);
        let ok_response = button_at(ui, colors, &primary, Content::label(ok), true, ok_rect);
        let mut outcome = None;
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            outcome = Some(Outcome::Cancel);
        } else if other_response.clicked() {
            outcome = Some(if output {
                Outcome::Copy
            } else {
                Outcome::Cancel
            });
        } else if ok_response.clicked()
            // Enter is the OK button's, unless the other one is the one it presses.
            || (!other_response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            outcome = Some(Outcome::Ok);
        }
        let bottom = buttons + 40.0 + 18.0;
        ui.allocate_rect(
            Rect::from_min_max(full.min, pos2(full.right(), bottom)),
            Sense::hover(),
        );
        self.content_height = bottom - full.top();
        outcome
    }
}
