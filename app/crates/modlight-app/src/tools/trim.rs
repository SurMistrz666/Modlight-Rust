//! Not upstream: the part of the video the converter takes. The film as a strip of small
//! pictures with a handle at each end; the picture at the handle that moved last is shown
//! large above it (the first one that stays, or the last one). The mouse, the arrow keys
//! and the two boxes move them. ffmpeg makes the pictures, one large and a few small ones
//! at a time; while it does, a handle may move on and only its newest place counts.

use std::path::{Path, PathBuf};

use egui::{
    Align2, Color32, CursorIcon, Id, Key, Rect, Sense, TextureHandle, Ui, Vec2, pos2, vec2,
};
use image::RgbaImage;
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, helpers as h, port, t};
use modlight_core::messages;
use modlight_tools::film;
use modlight_tools::video::Trim;

use super::kit::{self, Track};
use super::video::VideoWindow;
use super::{ToolWindow, WindowSpec};
use crate::state::AppState;
use crate::theme::{Colors, Weight};

/// The strip: how many pictures, how tall, and how many ffmpegs work on it at once.
const PICTURES: usize = 12;
const STRIP_HEIGHT: f32 = 60.0;
const STRIP_JOBS: usize = 3;
/// Films longer than this get the nearest keyframes in the strip.
const LONG_FILM: f64 = 300.0;
/// The part ends before the picture at its end time: the last one that stays is this
/// much earlier.
const LAST_PICTURE: f64 = 0.04;
const HANDLE_WIDTH: f32 = 12.0;

/// One end of the part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    From,
    To,
}

pub struct TrimWindow {
    pub key: u64,
    /// The converter that gets the answer; 0 in QA runs.
    pub parent: u64,
    ffmpeg: PathBuf,
    input: PathBuf,
    asked: bool,
    /// In seconds; `None` until ffmpeg said it.
    pub length: Option<f64>,
    pub from: f64,
    pub to: f64,
    /// The end that moved last.
    pub end: End,
    texts: [String; 2],
    /// How far from the handle's edge it was taken.
    grab: f32,
    picture: Option<TextureHandle>,
    /// The time of the picture shown (or of the one that could not be made).
    shown: Option<f64>,
    making: bool,
    strip: Vec<Option<TextureHandle>>,
    /// The strip's pictures asked for so far, and those still being made.
    strip_asked: usize,
    strip_making: usize,
    problem: Option<String>,
}

impl TrimWindow {
    pub fn new(
        key: u64,
        parent: u64,
        ffmpeg: PathBuf,
        input: PathBuf,
        part: Option<Trim>,
    ) -> TrimWindow {
        let mut window = TrimWindow {
            key,
            parent,
            ffmpeg,
            input,
            asked: false,
            length: None,
            from: part.map_or(0.0, |p| p.from),
            to: part.map_or(f64::INFINITY, |p| p.to),
            end: End::From,
            texts: Default::default(),
            grab: 0.0,
            picture: None,
            shown: None,
            making: false,
            strip: vec![None; PICTURES],
            strip_asked: 0,
            strip_making: 0,
            problem: None,
        };
        if let Some(part) = part {
            window.measured(Ok(part.length));
        }
        window
    }

    /// What ffmpeg said of the length.
    pub fn measured(&mut self, length: Result<f64, String>) {
        self.asked = true;
        match length {
            Ok(length) => {
                self.length = Some(length);
                self.to = self.to.min(length);
                self.from = self.from.min(self.to);
                self.write_texts();
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn write_texts(&mut self) {
        self.texts = [time_text(self.from), time_text(self.to)];
    }

    /// Moves an end, no nearer to the other one than the shortest part.
    pub fn set(&mut self, end: End, at: f64) {
        let Some(length) = self.length else {
            return;
        };
        self.end = end;
        let at = (at * 100.0).round() / 100.0;
        match end {
            End::From => self.from = at.min(self.to - Trim::SHORTEST).max(0.0),
            End::To => self.to = at.max(self.from + Trim::SHORTEST).min(length),
        }
    }

    /// The time of the picture that belongs above the strip now.
    fn wanted(&self) -> f64 {
        match self.end {
            End::From => self.from,
            End::To => (self.to - LAST_PICTURE).max(0.0),
        }
    }

    /// The part, for the converter: `None` is the whole film.
    pub fn part(&self) -> Option<Trim> {
        Trim::new(self.from, self.to, self.length?)
    }

    /// Fixture pictures for QA runs: nothing is asked of ffmpeg.
    pub fn show_fixture(&mut self, ctx: &egui::Context, picture: &RgbaImage) {
        self.picture = Some(kit::texture(ctx, "trim-fixture", picture, false));
        self.shown = Some(self.wanted());
        self.strip = vec![self.picture.clone(); PICTURES];
        self.strip_asked = PICTURES;
    }

    /// Asks ffmpeg for what is still missing.
    fn work(&mut self, state: &AppState, preview: Vec2, pixels_per_point: f32) {
        let key = self.key;
        let (ffmpeg, input) = (self.ffmpeg.clone(), self.input.clone());
        let Some(length) = self.length else {
            if !std::mem::replace(&mut self.asked, true) {
                state.rt.spawn_blocking(move || {
                    let length =
                        film::length(&ffmpeg, &input).map_err(|e| messages::plain(&e.to_string()));
                    move |state: &mut AppState, _: &egui::Context| {
                        if let Some(window) = state.tools.window_mut::<TrimWindow>(key) {
                            window.measured(length);
                        }
                    }
                });
            }
            return;
        };
        let at = self.wanted();
        if !self.making && self.shown != Some(at) {
            self.making = true;
            let size = (preview * pixels_per_point).clamp(vec2(64.0, 64.0), vec2(1920.0, 1080.0));
            let (ffmpeg, input) = (ffmpeg.clone(), input.clone());
            state.rt.spawn_blocking(move || {
                let size = (size.x as u32, size.y as u32);
                let picture = film::picture(&ffmpeg, &input, at, size, false);
                move |state: &mut AppState, ctx: &egui::Context| {
                    if let Some(window) = state.tools.window_mut::<TrimWindow>(key) {
                        window.making = false;
                        window.shown = Some(at);
                        let problem = picture.as_ref().err();
                        window.problem = problem.map(|e| messages::plain(&e.to_string()));
                        window.picture = picture
                            .ok()
                            .map(|p| kit::texture(ctx, &format!("trim-{key}"), &p, false));
                    }
                }
            });
        }
        while self.strip_making < STRIP_JOBS && self.strip_asked < PICTURES {
            let i = self.strip_asked;
            self.strip_asked += 1;
            self.strip_making += 1;
            let at = (i as f64 + 0.5) / PICTURES as f64 * length;
            let height = (STRIP_HEIGHT * pixels_per_point) as u32;
            let (ffmpeg, input) = (ffmpeg.clone(), input.clone());
            state.rt.spawn_blocking(move || {
                let size = (height * 4, height);
                let picture = film::picture(&ffmpeg, &input, at, size, length > LONG_FILM);
                move |state: &mut AppState, ctx: &egui::Context| {
                    if let Some(window) = state.tools.window_mut::<TrimWindow>(key) {
                        window.strip_making -= 1;
                        window.strip[i] = picture
                            .ok()
                            .map(|p| kit::texture(ctx, &format!("trim-{key}-{i}"), &p, false));
                    }
                }
            });
        }
    }

    /// The strip and its handles.
    fn strip(&mut self, ui: &mut Ui, colors: &Colors, rect: Rect) {
        let film = rect.shrink2(vec2(HANDLE_WIDTH, 0.0));
        ui.painter()
            .rect_filled(rect, 6.0, colors.control_background());
        let cell = vec2(film.width() / PICTURES as f32, film.height());
        for (i, picture) in self.strip.iter().enumerate() {
            let Some(picture) = picture else {
                continue;
            };
            let at = Rect::from_min_size(film.min + vec2(cell.x * i as f32, 0.0), cell);
            let uv = cover(picture.size_vec2(), cell);
            ui.painter().image(picture.id(), at, uv, Color32::WHITE);
        }
        let Some(length) = self.length.filter(|l| *l > 0.0) else {
            return;
        };
        let x = |at: f64| film.left() + (at / length) as f32 * film.width();
        let time = |x: f32| ((x - film.left()) / film.width()) as f64 * length;

        // A click on the film: the nearer end goes there.
        let base = Id::new(("trim", self.key));
        let response = ui.interact(film, base, Sense::click());
        if let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.clicked())
        {
            let at = time(pointer.x);
            let nearer = (at - self.from).abs() < (at - self.to).abs();
            self.set(if nearer { End::From } else { End::To }, at);
            self.write_texts();
        }
        for end in [End::From, End::To] {
            let edge = match end {
                End::From => x(self.from),
                End::To => x(self.to),
            };
            let handle = handle_at(rect, end, edge);
            let response = ui
                .interact(handle.expand2(vec2(3.0, 0.0)), base.with(end as u8), {
                    Sense::click_and_drag()
                })
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
            let Some(pointer) = response.interact_pointer_pos() else {
                continue;
            };
            if response.clicked() {
                self.end = end;
            }
            if response.drag_started() {
                // It starts once the pointer has moved: where it went down counts.
                let down = ui.input(|i| i.pointer.press_origin()).unwrap_or(pointer);
                self.grab = down.x - edge;
            }
            if response.dragged() {
                self.set(end, time(pointer.x - self.grab));
                self.write_texts();
            }
        }

        let painter = ui.painter();
        let (from, to) = (x(self.from), x(self.to));
        let outside = Color32::from_black_alpha(150);
        let left = Rect::from_min_max(film.min, pos2(from, film.bottom()));
        let right = Rect::from_min_max(pos2(to, film.top()), film.max);
        painter.rect_filled(left, 0.0, outside);
        painter.rect_filled(right, 0.0, outside);
        let frame = colors.accent_start();
        for y in [film.top(), film.bottom() - 3.0] {
            let line = Rect::from_min_max(pos2(from, y), pos2(to, y + 3.0));
            painter.rect_filled(line, 0.0, frame);
        }
        for (end, edge) in [(End::From, from), (End::To, to)] {
            let handle = handle_at(rect, end, edge);
            painter.rect_filled(handle, 4.0, frame);
            // The grip; a longer one on the handle the keys move.
            let tall = if self.end == end { 26.0 } else { 12.0 };
            let grip = Rect::from_center_size(handle.center(), vec2(2.0, tall));
            painter.rect_filled(grip, 1.0, colors.accent_foreground());
        }
    }

    /// The keys: true when the window closes, with the answer given or not.
    fn keys(&mut self, ui: &Ui) -> Option<bool> {
        let (steps, shift, enter, escape) = ui.input(|i| {
            let presses = |key: Key| i.num_presses(key) as f64;
            (
                presses(Key::ArrowRight) - presses(Key::ArrowLeft),
                i.modifiers.shift,
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Escape),
            )
        });
        if steps != 0.0 && self.length.is_some() {
            let now = match self.end {
                End::From => self.from,
                End::To => self.to,
            };
            self.set(self.end, now + steps * if shift { 1.0 } else { 0.1 });
            self.write_texts();
        }
        if escape {
            return Some(false);
        }
        (enter && self.length.is_some()).then_some(true)
    }

    /// Gives the converter the part, if it still has this input.
    fn answer(&self, state: &mut AppState) {
        let part = self.part();
        if let Some(converter) = state.tools.window_mut::<VideoWindow>(self.parent) {
            converter.conversion.trim = part;
        }
    }
}

/// A handle outside the part it holds, `edge` being where that ends.
fn handle_at(strip: Rect, end: End, edge: f32) -> Rect {
    let left = match end {
        End::From => edge - HANDLE_WIDTH,
        End::To => edge,
    };
    Rect::from_min_size(pos2(left, strip.top()), vec2(HANDLE_WIDTH, strip.height()))
}

/// The middle part of a picture that fills `cell` without changing its shape.
fn cover(picture: Vec2, cell: Vec2) -> Rect {
    let scale = (cell.x / picture.x).max(cell.y / picture.y);
    let part = cell / (picture * scale);
    Rect::from_center_size(pos2(0.5, 0.5), part)
}

/// "0:07.25", "1:02:03.40".
pub fn time_text(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    let (minutes, rest) = (hundredths / 6000, hundredths % 6000);
    let seconds = std::format!("{:02}.{:02}", rest / 100, rest % 100);
    match minutes / 60 {
        0 => std::format!("{minutes}:{seconds}"),
        hours => std::format!("{hours}:{:02}:{seconds}", minutes % 60),
    }
}

/// What [`time_text`] writes, also with a comma and without the minutes.
fn time_of(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    parts.iter().try_fold(0.0, |total, part| {
        let value: f64 = part.trim().parse().ok()?;
        (value.is_finite() && value >= 0.0).then_some(total * 60.0 + value)
    })
}

impl ToolWindow for TrimWindow {
    fn spec(&self) -> WindowSpec {
        WindowSpec::resizable(t(port::TrimTitle), vec2(860.0, 600.0), vec2(700.0, 440.0))
    }

    fn ui(&mut self, ui: &mut Ui, state: &mut AppState) -> bool {
        // The converter is gone, or has another film now.
        if self.parent != 0 {
            let converter = state.tools.window_mut::<VideoWindow>(self.parent);
            if converter.is_none_or(|c| self.input != Path::new(&c.conversion.input)) {
                return true;
            }
        }
        let colors = state.colors.clone();
        kit::fill(ui, &colors);
        // The arrows, Enter and Escape are the window's unless somebody types.
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        let mut answer = if typing { None } else { self.keys(ui) };

        let full = kit::inset(ui.max_rect(), 16.0);
        let tracks = [
            Track::Star(1.0),
            Track::Px(STRIP_HEIGHT),
            Track::Px(40.0),
            Track::Px(40.0),
        ];
        let rows = kit::rows(full, &tracks, 12.0);

        // The picture.
        kit::panel(ui, &colors, rows[0]);
        let inner = rows[0].shrink(8.0);
        self.work(state, inner.size(), ui.ctx().pixels_per_point());
        if let Some(picture) = &self.picture {
            kit::image_uniform(ui, picture, inner, true);
            let name = match self.end {
                End::From => t(port::TrimFrom),
                End::To => t(port::TrimTo),
            };
            let at = match self.end {
                End::From => self.from,
                End::To => self.to,
            };
            let text = std::format!("{name}  {}", time_text(at));
            let w = kit::text_width(ui, &text, 13.0, Weight::SemiBold) + 20.0;
            let sign = Rect::from_min_size(
                pos2(inner.center().x - w / 2.0, inner.bottom() - 36.0),
                vec2(w, 26.0),
            );
            ui.painter()
                .rect_filled(sign, 13.0, Color32::from_black_alpha(170));
            kit::text_at(
                ui,
                sign,
                Align2::CENTER_CENTER,
                &text,
                13.0,
                Weight::SemiBold,
                Color32::WHITE,
            );
        } else {
            let (glyph, text) = match &self.problem {
                Some(problem) => (
                    icons::CIRCLE_ALERT,
                    format(t(port::TrimUnreadable), &[Arg::from(problem.as_str())]),
                ),
                None => (icons::FILM, t(port::TrimReading).to_string()),
            };
            kit::placeholder(ui, &colors, inner, glyph, &text, 40.0);
        }

        self.strip(ui, &colors, rows[1]);

        // The times.
        let known = self.length.is_some();
        let names = [t(port::TrimFrom), t(port::TrimTo)];
        let mut x = rows[2].left();
        for (i, end) in [End::From, End::To].into_iter().enumerate() {
            let w = kit::text_width(ui, names[i], 13.0, Weight::SemiBold);
            let name = Rect::from_min_size(pos2(x, rows[2].top()), vec2(w, 40.0));
            kit::text_at(
                ui,
                name,
                Align2::LEFT_CENTER,
                names[i],
                13.0,
                Weight::SemiBold,
                colors.text(),
            );
            let field = Rect::from_min_size(pos2(name.right() + 8.0, name.top()), vec2(96.0, 40.0));
            let id = Id::new(("trim-time", self.key, i));
            let text = &mut self.texts[i];
            let response = kit::text_box_at(ui, &colors, field, id, text, "", known, true);
            if response.changed()
                && let Some(at) = time_of(&self.texts[i])
            {
                self.set(end, at);
            }
            if response.gained_focus() {
                self.end = end;
            }
            if response.lost_focus() {
                self.write_texts();
            }
            x = field.right() + 20.0;
        }
        let rest = Rect::from_min_max(pos2(x, rows[2].top()), rows[2].max);
        if known {
            let length = format(
                t(port::TrimLength),
                &[Arg::from(time_text(self.to - self.from))],
            );
            kit::text_at(
                ui,
                rest,
                Align2::LEFT_CENTER,
                &length,
                13.0,
                Weight::Normal,
                colors.text_secondary(),
            );
        }
        let used = x + 150.0;
        let hint = Rect::from_min_max(pos2(used, rest.top()), rest.max);
        let galley = crate::widgets::layout(
            ui,
            crate::widgets::wrapped(
                t(port::TrimKeys),
                12.0,
                Weight::Normal,
                colors.text_secondary(),
                hint.width().max(1.0),
            ),
        );
        let pos = pos2(
            hint.right() - galley.size().x,
            hint.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, colors.text_secondary());

        // The buttons.
        let whole = [(Some(icons::FILM), Some(t(port::TrimWhole)))];
        let place = kit::left_aligned(ui, &colors, rows[3], &whole, 8.0)[0];
        let all = known && self.part().is_none();
        if kit::button_at(ui, &colors, place, whole[0].0, whole[0].1, known && !all).clicked() {
            self.from = 0.0;
            self.to = self.length.unwrap_or_default();
            self.write_texts();
        }
        let cancel = t(h::MyMessageBox_MyMessageBox_Cancel);
        let use_it = [
            (None, Some(cancel)),
            (Some(icons::SCISSORS), Some(t(port::TrimUse))),
        ];
        let places = kit::right_aligned(ui, &colors, rows[3], &use_it, 8.0);
        if kit::button_at(ui, &colors, places[0], None, Some(cancel), true).clicked() {
            answer = Some(false);
        }
        let (icon, label) = use_it[1];
        if kit::primary_at(ui, &colors, places[1], icon, label, known).clicked() {
            answer = Some(true);
        }
        if answer == Some(true) {
            self.answer(state);
        }
        answer.is_some()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(length: f64) -> TrimWindow {
        let mut window = TrimWindow::new(1, 0, "ffmpeg".into(), "a.mov".into(), None);
        window.measured(Ok(length));
        window
    }

    #[test]
    fn times_as_text_and_back() {
        for (seconds, text) in [
            (0.0, "0:00.00"),
            (7.25, "0:07.25"),
            (59.999, "1:00.00"),
            (3723.4, "1:02:03.40"),
        ] {
            assert_eq!(time_text(seconds), text);
            assert!((time_of(text).unwrap() - seconds).abs() < 0.006, "{text}");
        }
        assert_eq!(time_of(" 7,5 "), Some(7.5));
        assert_eq!(time_of("90"), Some(90.0));
        for wrong in ["", "x", "1:", "-3", "1:2:3:4", "inf", "NaN"] {
            assert_eq!(time_of(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_ends_do_not_cross() {
        let mut w = window(10.0);
        assert_eq!(w.part(), None);
        w.set(End::To, 4.0);
        w.set(End::From, 9.0);
        assert_eq!((w.from, w.to), (3.9, 4.0));
        w.set(End::From, 2.0);
        w.set(End::To, 0.5);
        assert_eq!((w.from, w.to), (2.0, 2.1));
        w.set(End::To, 99.0);
        w.set(End::From, -1.0);
        assert_eq!(w.part(), None);
        // A film shorter than the shortest part stays whole.
        let mut w = window(0.05);
        w.set(End::From, 0.03);
        w.set(End::To, 0.0);
        assert_eq!(w.part(), None);
    }

    /// From the converter's button to its arguments: the first end by the keys, the
    /// other one by the mouse, and Enter. The button pressed again brings back the window
    /// that is open.
    #[test]
    fn the_converter_gets_the_part() {
        let folder = tempfile::tempdir().unwrap();
        let film = folder.path().join("film.mov");
        std::fs::write(&film, "").unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        let input = Some(film.to_string_lossy().into_owned());
        let converter = state.tools.open_keyed(|key| {
            let ffmpeg = Some("no-ffmpeg-here".into());
            Box::new(VideoWindow::new(key, settings, ffmpeg, input))
        });
        for _ in 0..2 {
            crate::tools::with_window(&mut state, converter, |w: &mut VideoWindow, state| {
                w.choose_part(state);
            });
        }
        assert_eq!(state.tools.windows.len(), 2);
        let key = state.tools.windows[1].key;
        assert_eq!(std::mem::take(&mut state.tools.restore), [key]);
        let window = state.tools.window_mut::<TrimWindow>(key).unwrap();
        window.measured(Ok(10.0));
        window.show_fixture(&egui::Context::default(), &RgbaImage::new(4, 4));
        window.making = true;

        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(860.0, 600.0))
            .build_ui_state(
                move |ui, (state, closed): &mut (AppState, bool)| {
                    // The app's fonts take effect from the next pass on.
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    let draw = |w: &mut TrimWindow, state: &mut AppState| w.ui(ui, state);
                    *closed |= crate::tools::with_window(state, key, draw).unwrap();
                },
                (state, false),
            );
        harness.run_steps(2);
        for _ in 0..3 {
            harness.key_press(Key::ArrowRight);
            harness.run_steps(1);
        }
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // In the harness's margin of 8 the film is 788 wide from 36 on, and the last
        // handle 12 wide after that.
        let (taken, half_way) = (pos2(830.0, 440.0), pos2(436.0, 440.0));
        for event in [
            egui::Event::PointerMoved(taken),
            press(taken, true),
            egui::Event::PointerMoved(pos2(600.0, 440.0)),
            egui::Event::PointerMoved(half_way),
            press(half_way, false),
        ] {
            harness.event(event);
            harness.run_steps(1);
        }
        assert!(!harness.state().1);
        harness.key_press(Key::Enter);
        harness.run_steps(1);
        let (state, closed) = harness.state_mut();
        assert!(*closed);
        let converter = state.tools.window_mut::<VideoWindow>(converter).unwrap();
        assert_eq!(converter.conversion.trim, Trim::new(0.3, 5.0, 10.0));
        let args = converter.conversion.arguments();
        assert_eq!(args[..4], ["-ss", "0.300", "-to", "5.000"]);
    }

    /// Opened again, the window has the part chosen before.
    #[test]
    fn the_part_chosen_before_is_there_again() {
        let part = Trim::new(2.0, 5.0, 10.0);
        let w = TrimWindow::new(1, 0, "ffmpeg".into(), "a.mov".into(), part);
        assert_eq!((w.from, w.to, w.length), (2.0, 5.0, Some(10.0)));
        assert_eq!(w.texts, ["0:02.00", "0:05.00"]);
        assert_eq!(w.part(), part);
    }

    #[test]
    fn a_small_picture_fills_its_cell() {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        assert_eq!(cover(vec2(100.0, 50.0), vec2(20.0, 10.0)), whole);
        let middle = Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0));
        assert_eq!(cover(vec2(200.0, 50.0), vec2(20.0, 10.0)), middle);
    }
}
