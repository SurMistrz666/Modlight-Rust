//! Phase 5, the ShareX tools on the window's side: every tool window (one native window
//! each, as `ToolsIntegration.Show` opens them), the pinned pictures, the screen colour
//! picker's overlay, and `TaskHelpers.ExecuteJob` for the tool hotkeys. The logic of each
//! tool is in `modlight-tools`; the macOS calls are in `modlight-macos`.
//!
//! The main window calls [`viewports`] every frame (real and QA windows only) and the
//! hotkey dispatcher calls [`AppState::run_tool_job`] for every job it does not run itself.

use std::any::Any;

use egui::{Id, Rect, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};
use modlight_core::hotkeys::HotkeyType;
use modlight_core::tasks::settings::TaskSettings;

use crate::state::AppState;

pub mod analyze;
pub mod background;
pub mod boxes;
pub mod color_picker;
pub mod combiner;
pub mod editor_hooks;
pub mod files;
pub mod history;
pub mod history_list;
pub mod image_effects;
pub mod image_history;
pub mod image_viewer;
pub mod jobs;
pub mod kit;
pub mod metadata;
pub mod ocr;
// Not upstream.
pub mod picture_texts;
pub mod pin;
pub mod print;
// Not upstream.
pub mod private_data;
pub mod qa;
pub mod qr;
pub mod region;
pub mod screen_picker;
pub mod trim;
pub mod video;

/// How a tool window opens.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    pub title: String,
    pub size: Vec2,
    /// `MinWidth`/`MinHeight` of a resizable window; `None` for a fixed one.
    pub min_size: Option<Vec2>,
    pub topmost: bool,
    /// `SizeToContent="Height"`: the height follows what the window last drew.
    pub fit_height: bool,
    /// `WindowState="FullScreen" WindowDecorations="None"`: no frame, covering this
    /// display area (desktop points), above the menu bar.
    pub screen: Option<Rect>,
    /// Where the window opens (a remembered place); centred when `None`.
    pub position: Option<egui::Pos2>,
    /// Opens maximised (`WindowState = Maximized`, a remembered state).
    pub maximized: bool,
}

impl WindowSpec {
    pub fn resizable(title: &str, size: Vec2, min: Vec2) -> WindowSpec {
        WindowSpec {
            title: title.to_string(),
            size,
            min_size: Some(min),
            topmost: false,
            fit_height: false,
            screen: None,
            position: None,
            maximized: false,
        }
    }

    pub fn fixed(title: &str, size: Vec2) -> WindowSpec {
        WindowSpec {
            title: title.to_string(),
            size,
            min_size: None,
            topmost: false,
            fit_height: false,
            screen: None,
            position: None,
            maximized: false,
        }
    }
}

/// One tool window.
pub trait ToolWindow: Any {
    fn spec(&self) -> WindowSpec;
    /// Draw one frame into `ui` (the whole window). Returns true when the window closes
    /// itself.
    fn ui(&mut self, ui: &mut Ui, state: &mut AppState) -> bool;
    /// The window is going away (closed by its button, by the system or by itself).
    fn closed(&mut self, _state: &mut AppState) {}
    /// Whether something that takes long is under way, which closing the window ends.
    fn works(&self) -> bool {
        false
    }
    /// The height the content wanted last frame (`fit_height` windows).
    fn content_height(&self) -> Option<f32> {
        None
    }
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A window and its key.
pub struct Hosted {
    pub key: u64,
    pub window: Box<dyn ToolWindow>,
}

/// The tools' share of the app state.
#[derive(Default)]
pub struct Tools {
    pub next_key: u64,
    pub windows: Vec<Hosted>,
    /// The screen colour picker: waiting for its delay, taking the desktop, open.
    pub pending_pick: Option<screen_picker::PendingPick>,
    pub screen_pick_busy: bool,
    pub screen_picker: Option<screen_picker::ScreenPicker>,
    /// Tool windows to bring back after they stepped aside (hidden or minimised).
    pub restore: Vec<u64>,
    /// The pinned pictures (`PinToScreenManager.Windows`).
    pub pins: Vec<pin::Pin>,
    /// Input boxes that closed: their key and the text, when OK was pressed.
    pub input_answers: Vec<(u64, Option<String>)>,
    /// QA runs: the text the OCR stand-in "recognises".
    pub qa_ocr_text: Option<String>,
    /// QA runs: what the AI stand-in answers.
    pub qa_ai_text: Option<String>,
    /// What the open panels answer in QA and headless runs (tests queue paths here).
    pub qa_open: std::collections::VecDeque<std::path::PathBuf>,
    /// Not upstream: what can be read on the pictures of the history.
    pub texts: picture_texts::Reading,
}

impl Tools {
    /// Open a window; returns its key.
    pub fn open(&mut self, window: Box<dyn ToolWindow>) -> u64 {
        self.next_key += 1;
        let key = self.next_key;
        self.windows.push(Hosted { key, window });
        key
    }

    /// Open a window that needs to know its own key.
    pub fn open_keyed(&mut self, make: impl FnOnce(u64) -> Box<dyn ToolWindow>) -> u64 {
        self.next_key += 1;
        let key = self.next_key;
        self.windows.push(Hosted {
            key,
            window: make(key),
        });
        key
    }

    /// The window with `key`, as its own type.
    pub fn window_mut<T: ToolWindow>(&mut self, key: u64) -> Option<&mut T> {
        self.windows
            .iter_mut()
            .find(|h| h.key == key)
            .and_then(|h| h.window.as_any_mut().downcast_mut::<T>())
    }

    /// The first window of a type.
    pub fn first_mut<T: ToolWindow>(&mut self) -> Option<&mut T> {
        self.windows
            .iter_mut()
            .find_map(|h| h.window.as_any_mut().downcast_mut::<T>())
    }

    /// Whether a window would cut something short by closing.
    pub fn work(&self) -> bool {
        self.windows.iter().any(|h| h.window.works())
    }

    /// Whether a window of a type is open.
    pub fn has<T: ToolWindow>(&mut self) -> bool {
        self.first_mut::<T>().is_some()
    }
}

/// Run `f` on the window with `key` (taken out of the list for the call, so `f` may use
/// the whole state); nothing when it is gone.
pub fn with_window<T: ToolWindow, R>(
    state: &mut AppState,
    key: u64,
    f: impl FnOnce(&mut T, &mut AppState) -> R,
) -> Option<R> {
    let index = state.tools.windows.iter().position(|h| h.key == key)?;
    let mut hosted = state.tools.windows.remove(index);
    let result = hosted
        .window
        .as_any_mut()
        .downcast_mut::<T>()
        .map(|window| f(window, state));
    let index = index.min(state.tools.windows.len());
    state.tools.windows.insert(index, hosted);
    result
}

/// A window centred on the screen (`WindowStartupLocation="CenterScreen"`), or at its
/// remembered place, as it opens.
fn builder(
    ctx: &egui::Context,
    viewport: ViewportId,
    spec: &WindowSpec,
    size: Vec2,
) -> ViewportBuilder {
    if let Some(screen) = spec.screen {
        let mut builder = ViewportBuilder::default()
            .with_title(spec.title.clone())
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_position(screen.min)
            .with_inner_size(screen.size());
        if spec.topmost {
            builder = builder.with_always_on_top();
        }
        return builder;
    }
    let resizable = spec.min_size.is_some();
    let mut builder = ViewportBuilder::default()
        .with_title(spec.title.clone())
        .with_inner_size(size)
        .with_resizable(resizable)
        .with_minimize_button(true)
        .with_maximize_button(resizable);
    if let Some(min) = spec.min_size {
        builder = builder.with_min_inner_size(min);
    }
    if spec.topmost {
        builder = builder.with_always_on_top();
    }
    if spec.maximized {
        builder = builder.with_maximized(true);
    }
    // Placed only as it opens, as `app::builder` places the dialogs (UI-07): egui moves a
    // window whenever the position its builder gives changes, and `visible_frame` is the
    // screen of the key window on a Mac, so a tool window dragged to another screen
    // jumped to the middle of it.
    if crate::app::is_open(ctx, viewport) {
        return builder;
    }
    if let Some(position) = spec.position {
        return builder.with_position(position);
    }
    if let Some((x, y, w, h)) = crate::platform::system::visible_frame() {
        let area = Rect::from_min_size(pos2(x, y), vec2(w, h));
        builder = builder.with_position(pos2(
            area.center().x - size.x / 2.0,
            (area.center().y - size.y / 2.0).max(area.top()),
        ));
    }
    builder
}

/// Every tool window, each its own native window; called every frame.
pub fn viewports(ctx: &egui::Context, state: &mut AppState) {
    jobs::tick(state, ctx);
    screen_picker::viewports(ctx, state);
    pin::viewports(ctx, state);
    for key in std::mem::take(&mut state.tools.restore) {
        let id = ViewportId::from_hash_of(("tool-window", key));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
    }
    draw_windows(ctx, state);
}

/// The tool windows, each its own native window. A window is out of the list only while
/// it draws or hears that it closed, so what it does then reaches the other windows (a
/// dialog's answer to the window that opened it). Windows opened meanwhile are drawn
/// from the next frame.
fn draw_windows(ctx: &egui::Context, state: &mut AppState) {
    let keys: Vec<u64> = state.tools.windows.iter().map(|h| h.key).collect();
    let mut closed = Vec::new();
    for key in keys {
        let Some(index) = state.tools.windows.iter().position(|h| h.key == key) else {
            continue;
        };
        let mut hosted = state.tools.windows.remove(index);
        let spec = hosted.window.spec();
        let height = if spec.fit_height {
            hosted.window.content_height().unwrap_or(spec.size.y)
        } else {
            spec.size.y
        };
        let size = match spec.screen {
            Some(screen) => screen.size(),
            None => vec2(spec.size.x, height.max(80.0).round()),
        };
        let id = ViewportId::from_hash_of(("tool-window", key));
        let (close_asked, closes_itself) =
            ctx.show_viewport_immediate(id, builder(ctx, id, &spec, size), |ui, _| {
                let close = ui.ctx().input(|i| i.viewport().close_requested());
                if spec.fit_height {
                    let current = ui
                        .ctx()
                        .input(|i| i.viewport().inner_rect.map(|r| r.size()));
                    if current.is_some_and(|c| (c.y - size.y).abs() > 0.5) {
                        ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
                    }
                }
                if spec.screen.is_some() {
                    let raised = Id::new(("tool-window-raised", key));
                    if !ui
                        .ctx()
                        .data(|d| d.get_temp::<bool>(raised).unwrap_or(false))
                        && crate::platform::windows::raise_overlay(&spec.title)
                    {
                        ui.ctx().data_mut(|d| d.insert_temp(raised, true));
                        ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                    }
                }
                let title = ui.ctx().input(|i| i.viewport().title.clone());
                if title.as_deref() != Some(spec.title.as_str()) {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Title(spec.title.clone()));
                }
                let done = hosted.window.ui(ui, state);
                (close, done)
            });
        let index = index.min(state.tools.windows.len());
        state.tools.windows.insert(index, hosted);
        if close_asked || closes_itself {
            closed.push(key);
        }
    }
    for key in closed {
        close(state, key);
    }
}

fn close(state: &mut AppState, key: u64) {
    // Out of the list before it hears it: a closing window is no longer one of the
    // others (one that another closing window took away is gone already).
    if let Some(index) = state.tools.windows.iter().position(|h| h.key == key) {
        let mut hosted = state.tools.windows.remove(index);
        hosted.window.closed(state);
    }
}

/// The app is closing: every window hears that it goes away (Avalonia closes them all).
pub fn close_all(state: &mut AppState) {
    let keys: Vec<u64> = state.tools.windows.iter().map(|h| h.key).collect();
    for key in keys {
        close(state, key);
    }
}

impl AppState {
    /// `TaskHelpers.ExecuteJob` for the tools, the history windows and whatever the
    /// capture dispatcher does not run itself.
    pub fn run_tool_job(&mut self, job: HotkeyType, settings: TaskSettings) {
        jobs::run(self, job, settings, None);
    }

    /// The same, for a file (`ExecuteJob(job, filePath)`: the Finder service, the
    /// history windows' and the notices' actions).
    pub fn run_tool_job_on_file(
        &mut self,
        job: HotkeyType,
        settings: TaskSettings,
        file: std::path::PathBuf,
    ) {
        jobs::run(self, job, settings, Some(file));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tool window, the state it is drawn with, and whether it asked to be closed.
    pub type Drawn<W> = egui_kittest::Harness<'static, (W, AppState, bool)>;

    /// `window`, drawn a few times at this size.
    pub fn drawn<W: ToolWindow + 'static>(window: W, state: AppState, size: Vec2) -> Drawn<W> {
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(size)
            .build_ui_state(
                move |ui, (window, state, closed): &mut (W, AppState, bool)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    *closed |= window.ui(ui, state);
                },
                (window, state, false),
            );
        harness.run_steps(4);
        harness
    }

    /// Click where `text` stands in the window.
    pub fn click_on<S>(harness: &mut egui_kittest::Harness<'static, S>, text: &str) {
        click_with(harness, egui::PointerButton::Primary, text);
    }

    pub fn click_with<S>(
        harness: &mut egui_kittest::Harness<'static, S>,
        button: egui::PointerButton,
        text: &str,
    ) {
        let at = harness.output().shapes.iter().find_map(|clipped| {
            let egui::Shape::Text(shape) = &clipped.shape else {
                return None;
            };
            let area = shape.galley.rect.translate(shape.pos.to_vec2());
            (shape.galley.text() == text && clipped.clip_rect.contains(area.center()))
                .then(|| area.center())
        });
        let at = at.unwrap_or_else(|| panic!("{text:?} is not in the window"));
        harness.hover_at(at);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run_steps(3);
    }

    /// A tool window is placed as it opens, not in every frame: a builder that gave its
    /// position every frame moved it back whenever that position changed (on a Mac, to
    /// the middle of the screen it was dragged to, the screen of the key window).
    #[test]
    fn a_tool_window_is_placed_once_as_it_opens() {
        let ctx = egui::Context::default();
        let id = ViewportId::from_hash_of(("tool-window", 7_u64));
        let mut spec = WindowSpec::fixed("Tool", vec2(400.0, 300.0));
        spec.position = Some(pos2(120.0, 80.0));
        let position = |raw: egui::RawInput| {
            let mut placed = None;
            ctx.run_ui(raw, |ui| {
                placed = builder(ui.ctx(), id, &spec, spec.size).position;
            })
            .textures_delta
            .clear();
            placed
        };
        assert_eq!(
            position(egui::RawInput::default()),
            Some(pos2(120.0, 80.0)),
            "at its place as it opens"
        );
        // Open (eframe lists every window it has in the frame's input): left where it is.
        let mut open = egui::RawInput::default();
        open.viewports.insert(id, egui::ViewportInfo::default());
        assert_eq!(position(open), None);
    }

    /// A window that, while it draws, answers another window by key (as a dialog answers
    /// the window that opened it: the analyze options' Save, the image effects' "clear
    /// all" confirmation).
    struct Dialog {
        parent: u64,
        reached: Option<bool>,
        close: bool,
    }

    struct Parent {
        answered: bool,
        closed_dialog_seen: Option<bool>,
    }

    impl ToolWindow for Dialog {
        fn spec(&self) -> WindowSpec {
            WindowSpec::fixed("dialog", vec2(200.0, 100.0))
        }

        fn ui(&mut self, _ui: &mut Ui, state: &mut AppState) -> bool {
            self.reached = Some(
                with_window::<Parent, _>(state, self.parent, |parent, _| parent.answered = true)
                    .is_some(),
            );
            self.close
        }

        fn closed(&mut self, state: &mut AppState) {
            let parent = self.parent;
            with_window::<Parent, _>(state, parent, |p, _| p.closed_dialog_seen = Some(true));
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    impl ToolWindow for Parent {
        fn spec(&self) -> WindowSpec {
            WindowSpec::fixed("parent", vec2(200.0, 100.0))
        }

        fn ui(&mut self, _ui: &mut Ui, _state: &mut AppState) -> bool {
            false
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    fn frame(state: &mut AppState) {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts());
        ctx.run_ui(egui::RawInput::default(), |ui| {
            draw_windows(ui.ctx(), state)
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn a_window_reaches_the_others_while_it_draws_and_closes() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let parent = state.tools.open(Box::new(Parent {
            answered: false,
            closed_dialog_seen: None,
        }));
        let dialog = state.tools.open(Box::new(Dialog {
            parent,
            reached: None,
            close: false,
        }));
        frame(&mut state);
        assert_eq!(
            state.tools.window_mut::<Dialog>(dialog).unwrap().reached,
            Some(true)
        );
        assert!(state.tools.window_mut::<Parent>(parent).unwrap().answered);

        state.tools.window_mut::<Dialog>(dialog).unwrap().close = true;
        frame(&mut state);
        assert!(state.tools.window_mut::<Dialog>(dialog).is_none());
        assert_eq!(
            state
                .tools
                .window_mut::<Parent>(parent)
                .unwrap()
                .closed_dialog_seen,
            Some(true)
        );
    }
}
