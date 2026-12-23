//! Controls the phase-3 windows add to `widgets`: the numeric box (`NumericUpDown`),
//! the radio row and the field row used by the settings pages.

use egui::{Align2, FontFamily, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::theme::{Colors, Weight};
use crate::widgets::{layout, paint_icon, trimmed};

/// The steps a wheel was turned: one a notch of a mouse (upstream's one an event), and one
/// every so many points of a trackpad, which sends a short swipe as dozens of small events.
/// What is left over counts with the next ones.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wheel(f32);

impl Wheel {
    /// Up is positive.
    pub fn steps(&mut self, events: &[egui::Event], points: f32) -> i64 {
        let mut notches = 0;
        for event in events {
            match event {
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    ..
                } => self.0 += delta.y,
                // A sideways swipe is no step.
                egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => {
                    notches += delta.y.signum() as i64;
                }
                _ => {}
            }
        }
        let swiped = (self.0 / points) as i64;
        self.0 %= points;
        notches + swiped
    }
}

/// `NumericUpDown`: a text box with up and down spinners on the right. The value is kept
/// between `min` and `max`, shown with `decimals` places in the current culture. Returns
/// whether the value changed.
#[allow(clippy::too_many_arguments)]
pub fn number_box(
    ui: &mut Ui,
    colors: &Colors,
    id: impl std::hash::Hash + std::fmt::Debug,
    width: f32,
    height: f32,
    value: &mut f64,
    min: f64,
    max: f64,
    step: f64,
    decimals: usize,
    enabled: bool,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    number_box_at(
        ui, colors, id, rect, value, min, max, step, decimals, enabled,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn number_box_at(
    ui: &mut Ui,
    colors: &Colors,
    id: impl std::hash::Hash + std::fmt::Debug,
    rect: Rect,
    value: &mut f64,
    min: f64,
    max: f64,
    step: f64,
    decimals: usize,
    enabled: bool,
) -> bool {
    number_box_impl(
        ui, colors, id, rect, value, min, max, step, decimals, false, enabled,
    )
}

/// `NumericUpDown` with `FormatString="0.###"`: up to `decimals` places, trailing zeros
/// left out.
#[allow(clippy::too_many_arguments)]
pub fn number_box_trimmed_at(
    ui: &mut Ui,
    colors: &Colors,
    id: impl std::hash::Hash + std::fmt::Debug,
    rect: Rect,
    value: &mut f64,
    min: f64,
    max: f64,
    step: f64,
    decimals: usize,
    enabled: bool,
) -> bool {
    number_box_impl(
        ui, colors, id, rect, value, min, max, step, decimals, true, enabled,
    )
}

#[allow(clippy::too_many_arguments)]
fn number_box_impl(
    ui: &mut Ui,
    colors: &Colors,
    id: impl std::hash::Hash + std::fmt::Debug,
    rect: Rect,
    value: &mut f64,
    min: f64,
    max: f64,
    step: f64,
    decimals: usize,
    trim: bool,
    enabled: bool,
) -> bool {
    let id = egui::Id::new("number-box").with(id);
    let culture = modlight_core::culture::Culture::current();
    let format = |v: f64| {
        let text = culture.fixed(v, decimals);
        if trim && text.contains(culture.decimal) {
            text.trim_end_matches('0')
                .trim_end_matches(culture.decimal)
                .to_string()
        } else {
            text
        }
    };
    let text_id = id.with("text");
    let focused = ui.memory(|m| m.has_focus(text_id));
    let clamp = |v: f64| {
        let scale = 10f64.powi(decimals as i32);
        ((v * scale).round() / scale).clamp(min, max)
    };
    let mut changed = false;
    // The arrows turn the number, as Avalonia's spinner does.
    if focused && enabled {
        let turned = ui.input_mut(|i| {
            let up = i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            let down = i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            up as f64 - down as f64
        });
        let v = clamp(*value + step * turned);
        if turned != 0.0 && (v - *value).abs() > f64::EPSILON {
            *value = v;
            changed = true;
            ui.data_mut(|d| d.insert_temp(id, format(v)));
        }
    }
    let mut text: String = ui
        .data(|d| d.get_temp::<String>(id))
        .filter(|_| focused)
        .unwrap_or_else(|| format(*value));
    let painter = ui.painter().clone();
    let fill = if !enabled {
        colors.control_background_disabled()
    } else if ui.rect_contains_pointer(rect) && !focused {
        colors.control_background_hover()
    } else {
        colors.control_background()
    };
    painter.rect_filled(rect, 8.0, fill);
    painter.rect_stroke(
        rect,
        8.0,
        if focused {
            Stroke::new(2.0, colors.focus())
        } else {
            Stroke::new(1.0, colors.border())
        },
        StrokeKind::Inside,
    );
    let spinner_w = 24.0;
    let inner = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.top()),
        pos2(rect.right() - spinner_w - 4.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let response = child.add_enabled(
        enabled,
        egui::TextEdit::singleline(&mut text)
            .id(text_id)
            .frame(egui::Frame::NONE)
            .font(FontId::new(13.0, FontFamily::Proportional))
            .text_color(if enabled {
                colors.text()
            } else {
                colors.text_secondary()
            })
            .vertical_align(egui::Align::Center)
            .margin(egui::Margin::ZERO)
            .desired_width(inner.width()),
    );
    if response.changed() {
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
        let parsed = text
            .trim()
            .replace(culture.decimal, ".")
            .replace(['\u{a0}', ' '], "");
        if let Ok(v) = parsed.parse::<f64>() {
            let v = clamp(v);
            if (v - *value).abs() > f64::EPSILON {
                *value = v;
                changed = true;
            }
        }
    }
    if response.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    // The spinners.
    let up = Rect::from_min_max(
        pos2(rect.right() - spinner_w - 2.0, rect.top() + 2.0),
        pos2(rect.right() - 2.0, rect.center().y),
    );
    let down = Rect::from_min_max(
        pos2(up.left(), rect.center().y),
        pos2(up.right(), rect.bottom() - 2.0),
    );
    for (r, glyph, delta) in [
        (up, modlight_core::icons::CHEVRON_UP, step),
        (down, modlight_core::icons::CHEVRON_DOWN, -step),
    ] {
        let response = ui.interact(
            r,
            id.with(glyph),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if response.hovered() && enabled {
            painter.rect_filled(r, 4.0, colors.control_background_hover());
        }
        paint_icon(
            ui,
            &painter,
            r.center(),
            glyph,
            12.0,
            colors.text_secondary(),
        );
        if response.clicked() {
            let v = clamp(*value + delta);
            if (v - *value).abs() > f64::EPSILON {
                *value = v;
                changed = true;
            }
        }
    }
    // The wheel turns the number only while the box has the keyboard (as Avalonia's
    // spinner), one step a notch or 50 points of a trackpad, and scrolls nothing then.
    if focused && enabled && response.hovered() {
        let kept = id.with("wheel");
        let mut wheel: Wheel = ui.data(|d| d.get_temp(kept)).unwrap_or_default();
        let turned = ui.input(|i| wheel.steps(&i.events, 50.0));
        ui.data_mut(|d| d.insert_temp(kept, wheel));
        ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        let v = clamp(*value + step * turned as f64);
        if (v - *value).abs() > f64::EPSILON {
            *value = v;
            changed = true;
            ui.data_mut(|d| d.insert_temp(id, format(v)));
        }
    }
    changed
}

/// A radio button with its label (`RadioButton`). Returns the click.
pub fn radio_row(
    ui: &mut Ui,
    colors: &Colors,
    checked: bool,
    label: &str,
    enabled: bool,
) -> Response {
    radio_row_within(ui, colors, checked, label, enabled, 600.0)
}

/// [`radio_row`] whose label ends within `label_w`.
pub fn radio_row_within(
    ui: &mut Ui,
    colors: &Colors,
    checked: bool,
    label: &str,
    enabled: bool,
    label_w: f32,
) -> Response {
    let galley = layout(
        ui,
        trimmed(
            label,
            13.0,
            Weight::SemiBold,
            if enabled {
                colors.text()
            } else {
                colors.text_secondary()
            },
            label_w,
            1,
        ),
    );
    let (rect, response) = ui.allocate_exact_size(
        vec2(20.0 + 8.0 + galley.size().x, 32.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let center = pos2(rect.left() + 10.0, rect.center().y);
    crate::dialogs::after_capture::radio(
        ui,
        colors,
        center,
        checked,
        response.hovered() && enabled,
    );
    ui.painter().galley(
        pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
        galley,
        if enabled {
            colors.text()
        } else {
            colors.text_secondary()
        },
    );
    response
}

/// A label in its own colour and weight, left-aligned in a rect.
pub fn label_at(ui: &Ui, rect: Rect, text: &str, weight: Weight, color: egui::Color32) {
    crate::widgets::paint_text(
        ui,
        ui.painter(),
        rect,
        Align2::LEFT_CENTER,
        text,
        13.0,
        weight,
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    /// A number box (50, one a step) in a panel that scrolls: the value and how far the
    /// panel was scrolled.
    fn panel() -> egui_kittest::Harness<'static, (f64, f32)> {
        let colors = crate::media::test_colors();
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(300.0, 200.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, (value, scrolled): &mut (f64, f32)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    let out = egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_space(80.0);
                        number_box(
                            ui, &colors, "n", 120.0, 32.0, value, 0.0, 100.0, 1.0, 0, true,
                        );
                        ui.add_space(2000.0);
                    });
                    *scrolled = out.state.offset.y;
                },
                (50.0, 0.0),
            );
        harness.run_steps(3);
        let over = harness
            .get_by(|n| n.role() == egui::accesskit::Role::TextInput)
            .rect()
            .center();
        harness.event(egui::Event::PointerMoved(over));
        harness.run_steps(2);
        harness
    }

    fn wheel(
        harness: &mut egui_kittest::Harness<'static, (f64, f32)>,
        unit: egui::MouseWheelUnit,
        y: f32,
        times: usize,
    ) {
        for _ in 0..times {
            harness.event(egui::Event::MouseWheel {
                unit,
                delta: vec2(0.0, y),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
            harness.run_steps(1);
        }
        harness.run_steps(60);
    }

    /// Scrolling a settings page moves the page, not the numbers that pass under the
    /// pointer.
    #[test]
    fn the_wheel_over_a_number_scrolls_the_page() {
        let mut harness = panel();
        wheel(&mut harness, egui::MouseWheelUnit::Line, -1.0, 1);
        let (value, scrolled) = *harness.state();
        assert_eq!(
            (value, scrolled > 10.0),
            (50.0, true),
            "a notch: {scrolled}"
        );
        let mut harness = panel();
        wheel(&mut harness, egui::MouseWheelUnit::Point, -6.0, 10);
        let (value, scrolled) = *harness.state();
        assert_eq!(
            (value, scrolled > 10.0),
            (50.0, true),
            "a swipe: {scrolled}"
        );
    }

    /// With the keyboard in the box the wheel turns the number: one step a notch.
    #[test]
    fn the_wheel_turns_a_number_being_edited_one_step_a_notch() {
        let mut harness = panel();
        harness
            .get_by(|n| n.role() == egui::accesskit::Role::TextInput)
            .focus();
        harness.run_steps(2);
        wheel(&mut harness, egui::MouseWheelUnit::Line, 1.0, 1);
        assert_eq!(*harness.state(), (51.0, 0.0));
        wheel(&mut harness, egui::MouseWheelUnit::Line, -1.0, 3);
        assert_eq!(*harness.state(), (48.0, 0.0));
        wheel(&mut harness, egui::MouseWheelUnit::Point, 5.0, 20);
        assert_eq!(*harness.state(), (50.0, 0.0));
        // The arrows of the keyboard do the same (they moved the text cursor), and what is
        // typed after them goes on from there.
        for _ in 0..3 {
            harness.key_press(egui::Key::ArrowUp);
            harness.run_steps(2);
        }
        assert_eq!(*harness.state(), (53.0, 0.0));
        harness.key_press(egui::Key::ArrowDown);
        harness.run_steps(2);
        harness.key_press(egui::Key::Backspace);
        harness.run_steps(2);
        assert_eq!(*harness.state(), (5.0, 0.0));
    }
}
