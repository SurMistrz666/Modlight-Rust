//! Not upstream: where a setting stands on its page, by its words, so that a search can lead
//! to it and the page can show which one it was.
//!
//! The page's own rows say it (`settings_kit`, the check boxes): [`here`] is heard only while
//! a settings page is being drawn.

use egui::{Align, Context, Id, Rect, Stroke, StrokeKind, Ui, vec2};

use crate::theme::Colors;

/// How long the frame around the setting stays, and its fading out at the end, in seconds.
const SHOWN: f64 = 2.6;
const FADING: f64 = 0.8;

#[derive(Clone, Debug, Default)]
struct Landmarks {
    /// A settings page is being drawn.
    page: bool,
    /// The words of the setting that was looked for.
    wanted: Option<String>,
    /// When it was first drawn, and the pass it was drawn in last: two rows of a page may
    /// have the same words, and only the first is meant.
    since: Option<f64>,
    pass: Option<u64>,
    /// For the tests: every row of the page, in its order, and whether it is a title.
    heard: Option<Vec<(bool, String)>>,
}

fn with<R>(ctx: &Context, change: impl FnOnce(&mut Landmarks) -> R) -> R {
    ctx.data_mut(|d| change(d.get_temp_mut_or_default(Id::new("settings-landmarks"))))
}

/// The next page is opened for the setting with these words.
pub fn look_for(ctx: &Context, words: &str) {
    with(ctx, |marks| {
        *marks = Landmarks {
            wanted: Some(words.to_string()),
            heard: marks.heard.take(),
            ..Landmarks::default()
        }
    });
}

/// Draw a page, which leads to the setting that was looked for if it has it.
pub fn page(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) {
    let ctx = ui.ctx().clone();
    with(&ctx, |marks| marks.page = true);
    draw(ui);
    with(&ctx, |marks| {
        marks.page = false;
        // Not here: a row that is shown in some cases only.
        if marks.since.is_none() {
            marks.wanted = None;
        }
    });
}

/// The setting called `words` is at `rect`.
pub fn here(ui: &Ui, colors: &Colors, words: &str, rect: Rect) {
    heard_at(ui, colors, words, rect, false);
}

/// A part of the page called `words` begins at `rect`.
pub fn title(ui: &Ui, colors: &Colors, words: &str, rect: Rect) {
    heard_at(ui, colors, words, rect, true);
}

fn heard_at(ui: &Ui, colors: &Colors, words: &str, rect: Rect, title: bool) {
    let (now, pass) = (ui.input(|i| i.time), ui.ctx().cumulative_pass_nr());
    let shown = with(ui.ctx(), |marks| {
        if !marks.page {
            return None;
        }
        if let Some(heard) = &mut marks.heard {
            heard.push((title, words.to_string()));
        }
        // With a colon on the page or without one.
        let bare = crate::settings_index::bare;
        if marks.wanted.as_deref().map(bare) != Some(bare(words)) || marks.pass == Some(pass) {
            return None;
        }
        marks.pass = Some(pass);
        let first = marks.since.is_none();
        let since = *marks.since.get_or_insert(now);
        if now - since > SHOWN {
            marks.wanted = None;
            return None;
        }
        Some((first, since + SHOWN - now))
    });
    let Some((first, left)) = shown else {
        return;
    };
    if first {
        let still = egui::style::ScrollAnimation::none();
        ui.scroll_to_rect_animation(rect, Some(Align::Center), still);
    }
    let strength = (left / FADING).clamp(0.0, 1.0) as f32;
    ui.painter().rect_stroke(
        rect.expand2(vec2(8.0, 3.0)),
        6.0,
        Stroke::new(2.0, colors.accent_ink().gamma_multiply(strength)),
        StrokeKind::Outside,
    );
    ui.ctx().request_repaint();
}

/// What the rows drawn by `draw` are called.
#[cfg(test)]
pub fn heard(ctx: &Context, draw: impl FnOnce()) -> Vec<(bool, String)> {
    with(ctx, |marks| marks.heard = Some(Vec::new()));
    draw();
    with(ctx, |marks| marks.heard.take()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A setting far down a page is brought into view and framed, and after a while the page
    /// is as it always is: it can be scrolled away from, and nothing asks for more frames.
    #[test]
    fn a_setting_is_shown_for_a_while() {
        let state = crate::qa::state(&crate::qa::Look::default(), false);
        let colors = state.colors.clone();
        let seen = std::rc::Rc::new(std::cell::Cell::new(None));
        let at = seen.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(400.0, 300.0))
            .with_step_dt(0.25)
            .build_ui(move |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    page(ui, |ui| {
                        for row in 0..60 {
                            let size = vec2(300.0, 24.0);
                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            here(ui, &colors, &format!("Setting {row}:"), rect);
                            if row == 50 {
                                at.set(Some((rect, ui.clip_rect())));
                            }
                        }
                    });
                });
            });
        let framed = |harness: &egui_kittest::Harness| {
            let shapes = &harness.output().shapes;
            shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.stroke.width == 2.0))
        };
        harness.step();
        let (rect, clip) = seen.get().unwrap();
        assert!(!clip.contains_rect(rect) && !framed(&harness));

        // The page writes a colon after it, the list of settings does not.
        look_for(&harness.ctx, "Setting 50");
        harness.run_steps(3);
        let (rect, clip) = seen.get().unwrap();
        assert!(clip.contains_rect(rect), "{rect:?} in {clip:?}");
        assert!(framed(&harness));
        harness.run_steps(12);
        assert!(!framed(&harness));

        // Something the page does not have is forgotten with the page, not kept for the next.
        look_for(&harness.ctx, "Setting 99");
        harness.run_steps(2);
        assert!(with(&harness.ctx, |marks| marks.wanted.is_none()));
    }
}
