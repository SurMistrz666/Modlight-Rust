//! The region capture overlay (`RegionCaptureWindow`, `RegionSelectionOverlay`,
//! `MagnifierPixelGrid`, and `RegionCaptureLightForm` for the light and transparent
//! kinds): the frozen desktop, the dim outside the selection, the marching rectangle and
//! its handles, the magnifier with the pointer's coordinates, the selection's size, and
//! the toolbar with the region tool.
//!
//! macOS keeps a window on one display, so the overlay is one borderless window per
//! display it covers, all drawing the same session (`modlight_core::capture::region`).
//! Geometry that upstream draws in image pixels (handles, the rectangle) stays in image
//! pixels; the HUD is in points, as upstream's is.

use std::sync::Arc;

use egui::{
    Color32, ColorImage, Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2,
};
use image::RgbaImage;
use modlight_core::capture::geometry::{IRect, Point};
use modlight_core::capture::region::{Button, Held, Interaction, Key, RegionKind, RegionSession};
use modlight_core::capture::source::ScreenInfo;
use modlight_core::icons;
use modlight_core::recording::ScreenRecordOutput;
use modlight_core::tasks::settings::TaskSettings;
use modlight_editor::editor::ColorTarget;

use crate::theme::{Colors, Weight};
use crate::widgets::{Content, Look, button_at, layout, trimmed};

/// What the chosen area is for.
#[derive(Clone, Debug)]
pub enum OverlayPurpose {
    /// A capture: the picture becomes a task.
    Capture,
    /// The area of a screen recording (`RegionCaptureTasks.GetRectangleRegion`).
    Recording(ScreenRecordOutput),
    /// The auto capture's area (`AutoCaptureWindow.SelectRegion`).
    AutoCaptureRegion,
    /// The scrolling capture's area.
    ScrollingRegion,
    /// The task settings' preconfigured region (`Select region...`).
    CustomRegion(crate::task_pages::TaskTarget),
    /// A picture for a tool (`RegionCaptureTasks.GetRegionImage`, phase 5).
    Tool(crate::tools::region::RegionFor),
}

/// The overlay and what it will do with its answer.
pub struct RegionOverlay {
    pub session: RegionSession,
    pub purpose: OverlayPurpose,
    pub settings: TaskSettings,
    /// UI seconds when it opened: keys count after `InputDelay`.
    pub opened_at: f64,
    /// Each display's part of the frozen desktop, made before its window draws.
    textures: std::collections::HashMap<u32, TextureHandle>,
    /// The first frame of each display was described in the debug log.
    logged: std::collections::HashSet<u32>,
    magnifier: Option<(TextureHandle, (i64, i64, i64))>,
    /// When each display drew its frames of the last second (`ShowFPS`).
    frames: std::collections::HashMap<u32, std::collections::VecDeque<f64>>,
    /// The press that opened a double click (UI seconds and image point).
    last_click: Option<(f64, Point)>,
    /// The button that went down on the toolbar.
    bar_press: Option<egui::PointerButton>,
    wheel: crate::controls::Wheel,
    /// The image editor under the overlay (`EditorWorkspace`) when annotations are on.
    pub workspace: Option<RegionWorkspace>,
    /// Cmd+V was pressed: whoever has the clipboard answers with [`RegionOverlay::paste`].
    paste: bool,
}

/// `RegionCaptureWindow`'s editor workspace: the frozen desktop in an editor without
/// its toolbars, drawn by one canvas per display.
pub struct RegionWorkspace {
    pub editor: modlight_editor::editor::Editor,
    canvases: std::collections::HashMap<u32, modlight_editor::ui::canvas::Canvas>,
    /// The sticker picker.
    dialogs: modlight_editor::ui::dialogs::Dialogs,
    /// "Pick color from screen" was pressed: the next click chooses a pixel of the frozen
    /// desktop for this colour.
    picking: Option<ColorTarget>,
    /// This frame's press ended the choosing; it is no press of the tool.
    picked: bool,
    /// One of the displays' windows had an edit held down in this frame.
    edit_held: bool,
}

impl RegionOverlay {
    pub fn new(
        session: RegionSession,
        purpose: OverlayPurpose,
        settings: TaskSettings,
        now: f64,
    ) -> RegionOverlay {
        RegionOverlay {
            session,
            purpose,
            settings,
            opened_at: now,
            textures: std::collections::HashMap::new(),
            logged: std::collections::HashSet::new(),
            magnifier: None,
            frames: std::collections::HashMap::new(),
            last_click: None,
            bar_press: None,
            wheel: Default::default(),
            workspace: None,
            paste: false,
        }
    }

    /// `InitializeCaptureWorkspace`: the editor under the overlay, for a region capture
    /// over a frozen desktop with annotations allowed.
    pub fn enable_workspace(&mut self, options: modlight_editor::options::ImageEditorOptions) {
        let request = &self.session.request;
        if !request.enable_annotations
            || !modlight_core::capture::ANNOTATION_TOOLS_AVAILABLE
            || request.kind != RegionKind::Default
        {
            return;
        }
        let Some(image) = request.image.clone() else {
            return;
        };
        let config = modlight_editor::editor::EditorConfig {
            show_file_menu: false,
            show_options_button: false,
            show_task_buttons: false,
            use_continue_workflow: false,
            show_bottom_toolbar: false,
            show_start_screen: false,
            open_background_panel: false,
            background_previews: false,
            // The words of a whole screen, most of them outside the region.
            reads_text: false,
        };
        let mut editor = modlight_editor::editor::Editor::new(options, config);
        editor.show_toolbars = false;
        editor.load_image((*image).clone(), None);
        let _ = editor.take_requests();
        // `SetHostToolbarFilter`: neither in the strip nor by their keys. Crop and Cut out
        // would change the frozen desktop itself; the Image tool's file dialog has no host.
        for item in &mut editor.toolbar_items {
            item.is_visible &= item.tool.is_some_and(|tool| {
                use modlight_editor::model::EditorTool::{Crop, CutOut, Image};
                !matches!(tool, Crop | CutOut | Image)
            });
        }
        self.workspace = Some(RegionWorkspace {
            editor,
            canvases: std::collections::HashMap::new(),
            dialogs: Default::default(),
            picking: None,
            picked: false,
            edit_held: false,
        });
    }

    /// The picture the capture hands on: the frozen desktop with the annotations when
    /// any were drawn (`GetSnapshot`).
    pub fn annotated_image(&mut self) -> Option<Arc<RgbaImage>> {
        let workspace = self.workspace.as_mut()?;
        // `IsDirty`: a flattened drawing is in the picture and no annotation any more.
        if !workspace.editor.has_annotations() && !workspace.editor.is_dirty {
            return None;
        }
        workspace.editor.snapshot().map(Arc::new)
    }

    /// `RunAnnotationRightClickAction`: the right button came up over the picture (the
    /// editor notes where it went down) while an annotation tool is in use.
    fn annotation_right_click(&mut self, ui: &Ui) {
        use modlight_core::capture::options::RegionCaptureAction as Action;
        use modlight_editor::editor::input;
        if ui.input(|i| i.pointer.secondary_down()) {
            return;
        }
        let Some(w) = self.workspace.as_mut() else {
            return;
        };
        let Some(point) = w.editor.input.context_menu.take() else {
            return;
        };
        let action = self
            .session
            .request
            .options
            .region_capture_action_right_click;
        match action {
            Action::RemoveShapeCancelCapture | Action::RemoveShape => {
                if let Some(hit) = input::hit_test_shape(&w.editor, point) {
                    input::set_selected_shape(&mut w.editor, hit);
                    w.editor.delete_selected();
                } else if action == Action::RemoveShapeCancelCapture {
                    self.session.cancel();
                }
            }
            Action::SwapToolType => self.activate_region_tool(),
            other => self.session.run_action(other),
        }
    }

    /// An annotation tool is in use, and no text, list or dialog of it has the keys.
    fn tools_have_the_keys(&self) -> bool {
        self.workspace.as_ref().is_some_and(|w| {
            !self.session.region_tool_active
                && w.picking.is_none()
                && w.editor.modal.is_none()
                && w.editor.text_editing.is_none()
        })
    }

    /// Cmd+V, seen by the app rather than by one of the overlay's windows (a window hears
    /// of it only when there is a text on the clipboard).
    pub fn paste_pressed(&mut self) {
        self.paste |= self.tools_have_the_keys();
    }

    pub fn take_paste(&mut self) -> bool {
        std::mem::take(&mut self.paste)
    }

    /// The clipboard's picture into the middle of the display under the pointer, or, when
    /// it has none, the annotation copied last. Never by way of the editor's question
    /// where to put it: a canvas made larger would no longer be the desktop.
    pub fn paste(&mut self, picture: Option<RgbaImage>) {
        let Some(w) = self.workspace.as_mut() else {
            return;
        };
        match picture {
            Some(picture) => w
                .editor
                .insert_image_annotation(Arc::new(picture), None, false),
            None => w.editor.paste_annotation(),
        }
    }

    /// Where the pointer is while a colour is chosen, and the click that chooses it.
    fn pick_color(&mut self, event: &egui::Event, point: impl Fn(Pos2) -> Point) {
        let Some(target) = self.workspace.as_ref().and_then(|w| w.picking) else {
            return;
        };
        let (at, chosen) = match event {
            egui::Event::PointerMoved(pos) => (point(*pos), false),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } => (point(*pos), true),
            egui::Event::PointerButton { pressed: true, .. }
            | egui::Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } => {
                if let Some(w) = self.workspace.as_mut() {
                    w.picking = None;
                    w.picked = true;
                }
                return;
            }
            _ => return,
        };
        self.session.last_point = at;
        let pixel = self.pixel_at(at);
        if chosen && let Some(w) = self.workspace.as_mut() {
            w.picking = None;
            w.picked = true;
            if let Some(color) = pixel {
                crate::tools::editor_hooks::apply_screen_color(&mut w.editor, target, color);
            }
        }
    }

    /// The colour of the frozen desktop there.
    fn pixel_at(&self, point: Point) -> Option<modlight_tools::color::Color> {
        let image = self.session.request.image.as_ref()?;
        let pixel = image.get_pixel(
            (point.x.max(0.0) as u32).min(image.width().checked_sub(1)?),
            (point.y.max(0.0) as u32).min(image.height().checked_sub(1)?),
        );
        let [r, g, b, _] = pixel.0;
        Some(modlight_tools::color::Color::rgb(r, g, b))
    }

    /// Back to the region tool (`ActivateRegionTool`): the editor's selection goes.
    fn activate_region_tool(&mut self) {
        self.session.region_tool_active = true;
        if let Some(w) = self.workspace.as_mut() {
            modlight_editor::editor::input::clear_selection(&mut w.editor);
            modlight_editor::editor::input::commit_text_edit(&mut w.editor);
        }
    }

    /// The displays the overlay covers, each getting its own window.
    pub fn screens(&self) -> Vec<ScreenInfo> {
        let bounds = self.session.request.screen_bounds;
        let mut screens: Vec<ScreenInfo> = self
            .session
            .request
            .screens
            .iter()
            .filter(|s| s.bounds.intersect(&bounds).has_area())
            .cloned()
            .collect();
        if screens.is_empty() {
            screens.push(ScreenInfo {
                id: 0,
                bounds,
                working_area: bounds,
                scale: self.session.request.scale,
                primary: true,
                name: String::new(),
                pixel_size: None,
            });
        }
        screens
    }

    /// `InputDelay`: keys are taken this long after the overlay opened.
    pub fn tick(&mut self, now: f64) {
        let delay = self.session.request.options.input_delay.max(0) as f64 / 1000.0;
        if !self.session.keyboard_enabled && now - self.opened_at >= delay {
            self.session.keyboard_enabled = true;
        }
        // As the editor's own view does, but once for all the displays: only the window
        // with the pointer or the keys knows what is held.
        if let Some(w) = self.workspace.as_mut()
            && !std::mem::take(&mut w.edit_held)
        {
            w.editor.settle_edit();
        }
    }

    /// A point of a display's window (points, from its top left) in image pixels.
    fn to_image(&self, screen: &ScreenInfo, local: Pos2) -> Point {
        let bounds = self.session.request.screen_bounds;
        let scale = self.session.request.scale;
        Point::new(
            ((screen.bounds.x - bounds.x) as f64 + local.x as f64) * scale,
            ((screen.bounds.y - bounds.y) as f64 + local.y as f64) * scale,
        )
    }

    /// An image point in a display window's points.
    fn to_local(&self, screen: &ScreenInfo, origin: Pos2, point: Point) -> Pos2 {
        let bounds = self.session.request.screen_bounds;
        let scale = self.session.request.scale;
        pos2(
            origin.x + (point.x / scale - (screen.bounds.x - bounds.x) as f64) as f32,
            origin.y + (point.y / scale - (screen.bounds.y - bounds.y) as f64) as f32,
        )
    }

    /// Whether the live desktop shows through the overlay's windows: the transparent
    /// capture, where the platform can ([`see_through_overlay`]).
    ///
    /// [`see_through_overlay`]: modlight_core::capture::source::CaptureSource::see_through_overlay
    pub fn see_through(&self) -> bool {
        self.session.request.kind == RegionKind::Transparent && self.session.request.image.is_none()
    }

    /// Each display's part of the frozen desktop as a texture, cut to the display and
    /// no larger than the renderer takes, as the screen colour picker does. Called from
    /// the main window before the displays' windows draw, so the pictures are uploaded
    /// with the main window's frame and every display window finds them ready.
    pub fn prepare_textures(&mut self, ctx: &egui::Context) {
        let Some(image) = self.session.request.image.clone() else {
            return;
        };
        let max = ctx.input(|i| i.max_texture_side).max(256) as u32;
        for screen in self.screens() {
            if self.textures.contains_key(&screen.id) {
                continue;
            }
            let top_left = self.to_image(&screen, pos2(0.0, 0.0));
            let size = vec2(screen.bounds.width as f32, screen.bounds.height as f32);
            let bottom_right = self.to_image(&screen, size.to_pos2());
            let x = (top_left.x.round().max(0.0) as u32).min(image.width().saturating_sub(1));
            let y = (top_left.y.round().max(0.0) as u32).min(image.height().saturating_sub(1));
            let w =
                ((bottom_right.x.round() as i64 - x as i64).max(1) as u32).min(image.width() - x);
            let h =
                ((bottom_right.y.round() as i64 - y as i64).max(1) as u32).min(image.height() - y);
            let mut crop = image::imageops::crop_imm(image.as_ref(), x, y, w, h).to_image();
            if crop.width() > max || crop.height() > max {
                let f = (max as f64 / crop.width() as f64).min(max as f64 / crop.height() as f64);
                crop = image::imageops::resize(
                    &crop,
                    ((crop.width() as f64 * f) as u32).max(1),
                    ((crop.height() as f64 * f) as u32).max(1),
                    image::imageops::FilterType::Triangle,
                );
            }
            // Opaque: the desktop has no holes, whatever alpha the system handed over.
            for p in crop.pixels_mut() {
                p.0[3] = 255;
            }
            let color = ColorImage::from_rgba_unmultiplied(
                [crop.width() as usize, crop.height() as usize],
                crop.as_raw(),
            );
            let texture = ctx.load_texture(
                format!("region-overlay-{}", screen.id),
                color,
                egui::TextureOptions::NEAREST,
            );
            self.textures.insert(screen.id, texture);
        }
    }

    /// Hear the window's pointer, wheel and keys.
    pub fn input(&mut self, ui: &Ui, screen: &ScreenInfo, now: f64) {
        let origin = ui.max_rect().min;
        let events = ui.input(|i| i.events.clone());
        let modifiers = ui.input(|i| i.modifiers);
        if let Some(w) = self.workspace.as_mut() {
            w.edit_held |= modlight_editor::ui::view::edit_is_held(ui);
        }
        // One window per display, and only the one in use knows what is held.
        let in_use = ui.input(|i| i.focused)
            || events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. }
                )
            });
        if in_use {
            self.session.hold(held_keys(ui));
        }
        // With an annotation tool the pointer belongs to the editor (its canvas reads the
        // events while drawing); keys go to the editor first.
        let annotating = self.workspace.is_some() && !self.session.region_tool_active;
        // The toolbar lies over the desktop, and a click on it is none on what is there: with a
        // window under it, choosing a tool captured that window, and the tool never came into
        // use. An area drawn as far as there goes on.
        let on_the_bar = |pos: Pos2| {
            ["capture-region-tool", "capture-tool-strip"]
                .iter()
                .filter_map(|bar| ui.ctx().read_response(egui::Id::new(*bar)))
                .any(|bar| bar.rect.contains(pos))
        };
        // A colour's or a list's drop-down and a text field in it have the keys themselves.
        let in_popup = egui::Popup::is_any_open(ui.ctx()) || ui.ctx().text_edit_focused();
        for event in events {
            if self.workspace.as_ref().is_some_and(|w| w.picking.is_some()) {
                let scale = self.session.request.scale;
                let first = self.to_image(screen, Pos2::ZERO);
                self.pick_color(&event, |pos| {
                    let pos = pos - origin;
                    Point::new(
                        first.x + pos.x as f64 * scale,
                        first.y + pos.y as f64 * scale,
                    )
                });
                continue;
            }
            if annotating {
                if let (
                    Some(w),
                    egui::Event::Key {
                        key,
                        pressed,
                        repeat,
                        modifiers: m,
                        ..
                    },
                ) = (self.workspace.as_mut(), &event)
                {
                    if w.editor.modal.is_some() {
                        if *key == egui::Key::Escape && *pressed && !*repeat {
                            w.editor.close_modal();
                        }
                        continue;
                    }
                    if in_popup
                        || w.editor.text_editing.is_some()
                        || *repeat && *key == egui::Key::Escape
                    {
                        continue;
                    }
                    if *key == egui::Key::Escape && *pressed && w.editor.has_selection() {
                        modlight_editor::editor::input::clear_selection(&mut w.editor);
                        continue;
                    }
                    let handled = if *pressed {
                        modlight_editor::editor::input::key_down(&mut w.editor, *key, *m)
                    } else {
                        false
                    };
                    if handled {
                        continue;
                    }
                }
                // Cmd+X, Cmd+V and Cmd+Shift+C come without a key press.
                let clipboard = match &event {
                    egui::Event::Copy if modifiers.shift => Some(egui::Key::C),
                    egui::Event::Cut => Some(egui::Key::X),
                    egui::Event::Paste(_) => {
                        if !in_popup && !crate::platform::keys::monitoring() {
                            self.paste_pressed();
                        }
                        continue;
                    }
                    _ => None,
                };
                if let Some(key) = clipboard {
                    let ours = !in_popup && self.tools_have_the_keys();
                    if let Some(w) = self.workspace.as_mut().filter(|_| ours) {
                        let mut m = egui::Modifiers::COMMAND;
                        m.shift = key == egui::Key::C;
                        modlight_editor::editor::input::key_down(&mut w.editor, key, m);
                    }
                    continue;
                }
                if matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                ) {
                    continue;
                }
            }
            match event {
                egui::Event::PointerMoved(pos) => {
                    let point = self.to_image(screen, pos - origin.to_vec2());
                    self.session.pointer_moved(point);
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    if pressed {
                        let idle = self.session.interaction == Interaction::None;
                        self.bar_press = (idle && on_the_bar(pos)).then_some(button);
                    }
                    if self.bar_press == Some(button) {
                        self.bar_press = self.bar_press.filter(|_| pressed);
                        continue;
                    }
                    let point = self.to_image(screen, pos - origin.to_vec2());
                    let button = match button {
                        egui::PointerButton::Primary => Button::Left,
                        egui::PointerButton::Secondary => Button::Right,
                        egui::PointerButton::Middle => Button::Middle,
                        egui::PointerButton::Extra1 => Button::X1,
                        egui::PointerButton::Extra2 => Button::X2,
                    };
                    if pressed {
                        let mut clicks = 1;
                        if button == Button::Left {
                            if let Some((at, p)) = self.last_click
                                && now - at < 0.5
                                && p.distance(point) < 4.0
                            {
                                clicks = 2;
                            }
                            self.last_click = Some((now, point));
                        }
                        self.session.pointer_pressed(button, point, clicks);
                    } else {
                        self.session.pointer_released(button, point);
                    }
                }
                egui::Event::MouseWheel { .. } => {
                    let steps = self.wheel.steps(std::slice::from_ref(&event), 40.0);
                    for _ in 0..steps.abs() {
                        self.session.wheel(steps as f64);
                    }
                }
                egui::Event::Key {
                    key, pressed: true, ..
                } => {
                    let mapped = match key {
                        egui::Key::Enter => Some(Key::Enter),
                        egui::Key::Space => Some(Key::Space),
                        egui::Key::Backtick => Some(Key::Tilde),
                        egui::Key::ArrowLeft => Some(Key::Left),
                        egui::Key::ArrowRight => Some(Key::Right),
                        egui::Key::ArrowUp => Some(Key::Up),
                        egui::Key::ArrowDown => Some(Key::Down),
                        egui::Key::Delete | egui::Key::Backspace => Some(Key::Delete),
                        egui::Key::Escape => Some(Key::Escape),
                        // Ctrl+H upstream; Cmd+H hides the app on a Mac, so Control+H.
                        egui::Key::H if modifiers.ctrl && !modifiers.command => {
                            Some(Key::ToggleToolbar)
                        }
                        _ => None,
                    };
                    if let Some(key) = mapped {
                        self.session.key(key, modifiers.shift);
                    }
                }
                _ => {}
            }
        }
        // `SwapToolType` with nothing to swap to keeps the region tool.
        if self.workspace.is_none() {
            self.session.region_tool_active = true;
        }
    }

    /// Draw this display's part of the overlay, and the toolbar on the display under
    /// the pointer. Returns whether the region tool button was clicked.
    pub fn ui(&mut self, ui: &mut Ui, colors: &Colors, screen: &ScreenInfo) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        let scale = self.session.request.scale as f32;
        let see_through = self.see_through();
        if !see_through && !self.textures.contains_key(&screen.id) {
            self.prepare_textures(&ctx);
        }
        let texture = self.textures.get(&screen.id).cloned();
        if self.logged.insert(screen.id) {
            let image = self.session.request.image.as_deref();
            let mean = image.map(|i| {
                let n = (i.width() as u64 * i.height() as u64).max(1);
                i.pixels()
                    .map(|p| p.0[0] as u64 + p.0[1] as u64 + p.0[2] as u64)
                    .sum::<u64>() as f64
                    / (3 * n) as f64
            });
            log::info!(
                "Region overlay on display {}: window {:?} at {:.2} pt/px, desktop {:?} (mean {:.0?}), texture {:?}, largest texture {}",
                screen.id,
                full,
                ctx.pixels_per_point(),
                image.map(|i| i.dimensions()),
                mean,
                texture.as_ref().map(|t| t.size()),
                ctx.input(|i| i.max_texture_side),
            );
        }

        // The frozen desktop (or, for the transparent kind, almost nothing: a window
        // with alpha 1/255, which still receives the pointer as upstream's layered one).
        if see_through {
            painter.rect_filled(full, 0.0, Color32::from_black_alpha(1));
        } else if let Some(texture) = texture {
            // The texture is this display's part already.
            let rect = Rect::from_min_size(
                full.min,
                vec2(screen.bounds.width as f32, screen.bounds.height as f32),
            );
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id(), rect, uv, Color32::WHITE);
        } else {
            painter.rect_filled(full, 0.0, Color32::BLACK);
        }
        let session = &self.session;

        if session.is_light() {
            // `RegionCaptureLightForm`: only the dotted rectangle while dragging.
            if session.light_dragging()
                && session.selection.width > 5.0
                && session.selection.height > 5.0
            {
                let r = self.image_rect_local(screen, full.min, session.selection);
                dotted_rect(&painter, r, Color32::WHITE);
            }
            return;
        }

        // The pointer, when the capture shows it, is in the frozen desktop itself
        // (`capture::region_request`), as upstream inserts its picture into the workspace.
        // The editor workspace's annotations (under the region's dim, as upstream's
        // `EditorWorkspace` lies under `RegionTransform`).
        let origin = self.to_local(screen, full.min, Point::new(0.0, 0.0));
        let picking = self
            .workspace
            .as_mut()
            .is_some_and(|w| std::mem::take(&mut w.picked) || w.picking.is_some());
        let annotating = !self.session.region_tool_active && !picking;
        if let Some(w) = self.workspace.as_mut() {
            use modlight_editor::editor::Request;
            let canvas = w.canvases.entry(screen.id).or_default();
            canvas.show_fixed(ui, &mut w.editor, full, origin, 1.0 / scale, annotating);
            for request in w.editor.take_requests() {
                match request {
                    Request::Paste => self.paste = true,
                    Request::PickScreenColor(target) => w.picking = Some(target),
                    _ => {}
                }
            }
        }
        if !picking {
            self.annotation_right_click(ui);
        }
        let session = &self.session;

        // `RegionSelectionOverlay.Render`.
        let dim = Color32::from_black_alpha(session.request.options.dim_alpha());
        let active = session
            .active_rect()
            .intersect(&modlight_core::capture::geometry::Rect::new(
                0.0,
                0.0,
                session.image_size.0,
                session.image_size.1,
            ));
        if session.region_tool_active {
            if dim.a() > 0 {
                if active.is_valid() {
                    let clear = self.image_rect_local(screen, full.min, active);
                    for part in outside(full, clear) {
                        painter.rect_filled(part, 0.0, dim);
                    }
                } else {
                    painter.rect_filled(full, 0.0, dim);
                }
            }
            if active.is_valid() {
                let r = self.image_rect_local(screen, full.min, active);
                // Half a pixel in, one pixel narrower: the accent line, then the ants.
                let px = 1.0 / scale;
                let ant = Rect::from_min_max(
                    r.min + vec2(px * 0.5, px * 0.5),
                    r.max - vec2(px * 0.5, px * 0.5),
                );
                painter.rect_stroke(
                    ant,
                    0.0,
                    Stroke::new(px, colors.accent_start()),
                    StrokeKind::Middle,
                );
                ants(&painter, ant, px);
                if session.show_handles && session.selection.is_valid() {
                    for p in session.selection.handle_points() {
                        let c = self.to_local(screen, full.min, p);
                        let size = 8.0 / scale;
                        let handle = Rect::from_center_size(c, vec2(size, size));
                        painter.rect_filled(handle, 0.0, Color32::WHITE);
                        painter.rect_stroke(
                            handle,
                            0.0,
                            Stroke::new(px, Color32::BLACK),
                            StrokeKind::Inside,
                        );
                    }
                }
            }
        }

        // The HUD, in points.
        let pointer_local = self.to_local(screen, full.min, session.last_point);
        if session.region_tool_active {
            let px = 1.0 / scale;
            // Both are settings that upstream's new overlay no longer reads; drawn as its
            // older one (`RegionCaptureForm`) did.
            if session.request.options.show_center_crosshair && session.selection.is_valid() {
                let center = self.to_local(screen, full.min, session.selection.center());
                center_crosshair(&painter, center, px);
            }
            if session.request.options.show_crosshair {
                for line in crosshair(full, pointer_local) {
                    painter.line_segment(line, Stroke::new(px, Color32::BLACK));
                    let dash = 5.0 * px;
                    painter.extend(Shape::dashed_line(
                        &line,
                        Stroke::new(px, Color32::WHITE),
                        dash,
                        dash,
                    ));
                }
            }
        }
        let pointer_here = full.contains(pointer_local);
        // A pixel is chosen under the magnifier, whatever the region tool shows.
        let show_magnifier = session.show_magnifier && session.region_tool_active || picking;
        let show_info = session.request.options.show_info && session.region_tool_active || picking;
        if (show_magnifier || show_info) && pointer_here {
            let info_text = self.info_text();
            let lines = info_text.lines().count().max(1);
            let info = layout(
                ui,
                trimmed(
                    &info_text,
                    12.0,
                    Weight::SemiBold,
                    colors.text(),
                    400.0,
                    lines,
                ),
            );
            let info_size = vec2(info.size().x + 14.0 + 2.0, info.size().y + 8.0 + 2.0);
            // The magnifier and the point of white around it.
            let side = self.session.request.options.magnifier_side() as f32;
            let outer = side + 2.0;
            let width = if show_magnifier { outer } else { info_size.x };
            let height = if show_magnifier {
                outer + if show_info { 10.0 + info_size.y } else { 0.0 }
            } else {
                info_size.y
            };
            let panel = position_near(full, pointer_local, vec2(width, height), 18.0);
            let mut y = panel.top();
            if show_magnifier {
                let square = self.session.request.options.use_square_magnifier;
                let around = Rect::from_min_size(pos2(panel.left(), y), vec2(outer, outer));
                let center = around.center();
                if square {
                    painter.rect_filled(around, 0.0, Color32::WHITE);
                } else {
                    painter.circle_filled(center, outer / 2.0, Color32::WHITE);
                }
                if let Some(texture) = self.magnifier_texture(&ctx, scale) {
                    painter.image(
                        texture.id(),
                        Rect::from_center_size(center, vec2(side, side)),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                let line = Stroke::new(1.0, Color32::BLACK);
                if square {
                    painter.rect_stroke(around.shrink(1.0), 0.0, line, StrokeKind::Inside);
                } else {
                    painter.circle_stroke(center, side / 2.0 - 0.5, line);
                }
                y += outer + 10.0;
            }
            if show_info {
                let x = if show_magnifier {
                    panel.center().x - info_size.x / 2.0
                } else {
                    panel.left()
                };
                let r = Rect::from_min_size(pos2(x, y), info_size);
                panel_frame(&painter, colors, r);
                painter.galley(
                    pos2(r.center().x - info.size().x / 2.0, r.top() + 1.0 + 4.0),
                    info,
                    colors.text(),
                );
            }
        }
        if self.session.request.options.show_fps && pointer_here {
            let now = ui.input(|i| i.time);
            let frames = self.frames.entry(screen.id).or_default();
            frames.push_back(now);
            while frames.front().is_some_and(|at| now - at > 1.0) {
                frames.pop_front();
            }
            let text = format!("FPS: {}", frames.len());
            let galley = layout(
                ui,
                trimmed(&text, 12.0, Weight::SemiBold, colors.text(), 400.0, 1),
            );
            let r = Rect::from_min_size(
                full.min + vec2(10.0, 10.0),
                galley.size() + vec2(16.0, 10.0),
            );
            panel_frame(&painter, colors, r);
            painter.galley(r.min + vec2(8.0, 5.0), galley, colors.text());
        }
        let session = &self.session;
        if let Some(text) = session.selection_info() {
            // `UpdateSelectionInfo`: under the selection, or above it near the bottom.
            let galley = layout(
                ui,
                trimmed(&text, 12.0, Weight::SemiBold, colors.text(), 400.0, 1),
            );
            let size = vec2(galley.size().x + 16.0, galley.size().y + 10.0);
            let sel = self.image_rect_local(screen, full.min, session.selection);
            let x = sel
                .left()
                .clamp(full.left(), (full.right() - 100.0).max(full.left()));
            let mut y = sel.bottom() + 8.0;
            if y + 36.0 > full.bottom() {
                y = (sel.top() - 36.0).max(full.top());
            }
            if full.contains(pos2(x, y)) || full.contains(pos2(x + size.x, y + size.y)) {
                let r = Rect::from_min_size(pos2(x, y), size);
                panel_frame(&painter, colors, r);
                painter.galley(r.min + vec2(8.0, 5.0), galley, colors.text());
            }
        }
    }

    /// The toolbar, top centre of the display under the pointer (`UpdateToolbarPosition`).
    /// Returns true when the region tool was clicked.
    pub fn toolbar(
        &mut self,
        ui: &mut Ui,
        colors: &Colors,
        screen: &ScreenInfo,
        pointer_screen: bool,
    ) -> bool {
        let picking = self.workspace.as_ref().is_some_and(|w| w.picking.is_some());
        if !pointer_screen || self.session.toolbar_hidden || self.session.is_light() || picking {
            return false;
        }
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        // `Border Padding="4,4,0,4" BorderThickness="1,1,0,1" CornerRadius="0,0,0,4"`, a
        // 40 by 40 toolbar button inside, and the annotation toolbar beside it.
        let size = vec2(1.0 + 4.0 + 40.0, 1.0 + 4.0 + 40.0 + 4.0 + 1.0);
        let strip_width = self
            .workspace
            .as_ref()
            .map(|w| strip_width(&w.editor))
            .unwrap_or(0.0);
        let total = size.x + strip_width;
        let r = Rect::from_min_size(pos2(full.center().x - total / 2.0, full.top()), size);
        ui.interact(
            r,
            egui::Id::new("capture-region-tool"),
            modlight_editor::ui::style::BAR,
        );
        painter.rect_filled(
            r,
            egui::CornerRadius {
                nw: 0,
                ne: 0,
                sw: 4,
                se: 0,
            },
            colors.background_toolbar(),
        );
        let stroke = Stroke::new(1.0, colors.border());
        painter.line_segment(
            [
                r.left_top() + vec2(0.5, 0.0),
                r.left_bottom() + vec2(0.5, -4.0),
            ],
            stroke,
        );
        painter.line_segment(
            [
                r.left_top() + vec2(0.0, 0.5),
                r.right_top() + vec2(0.0, 0.5),
            ],
            stroke,
        );
        painter.line_segment(
            [
                r.left_bottom() + vec2(4.0, -0.5),
                r.right_bottom() + vec2(0.0, -0.5),
            ],
            stroke,
        );
        let look = Look::primary(colors)
            .width(40.0)
            .padding(0.0)
            .icon(18.0, None);
        let button = Rect::from_min_size(r.min + vec2(1.0 + 4.0, 1.0 + 4.0), vec2(40.0, 40.0));
        let _ = screen;
        let region_active = self.session.region_tool_active;
        let look = if region_active {
            look
        } else {
            Look::button(colors)
                .width(40.0)
                .padding(0.0)
                .icon(18.0, Some(colors.text()))
        };
        let clicked = button_at(ui, colors, &look, Content::icon(icons::SCAN), true, button)
            .on_hover_text(modlight_core::l10n::enum_text(
                "ShapeType",
                "RegionRectangle",
                None,
            ))
            .clicked();
        if clicked {
            self.activate_region_tool();
        }
        let middle = self.to_image(screen, (full.size() / 2.0).to_pos2());
        if let Some(w) = self.workspace.as_mut() {
            let editor_colors = modlight_editor::ui::Colors {
                dark: colors.dark,
                palette: colors.palette,
                graphite: colors.graphite,
            };
            let (strip, tool) = modlight_editor::ui::toolbars::tool_strip(
                ui,
                &editor_colors,
                &w.editor,
                pos2(r.right(), r.top()),
                !region_active,
            );
            if let Some(tool) = tool {
                // `ToolSelectionRequested` → `ActivateAnnotationTool`.
                w.editor.select_tool(tool);
                self.session.region_tool_active = false;
            } else if !region_active && w.editor.visibility().any() {
                // `ShowToolOptions` while an annotation tool is in use.
                let view = Rect::from_center_size(
                    pos2(strip.center().x, strip.bottom()),
                    vec2(full.width(), 1.0),
                );
                modlight_editor::ui::toolbars::options_row(
                    ui,
                    &editor_colors,
                    &mut w.editor,
                    view,
                    strip.bottom() - 1.0,
                );
            }
            // A sticker goes to the middle of this display.
            w.editor
                .set_visible_center(Some(modlight_editor::geom::Point::new(
                    middle.x as f32,
                    middle.y as f32,
                )));
            w.dialogs.show(ui, &editor_colors, &mut w.editor, full);
        }
        clicked
    }

    fn image_rect_local(
        &self,
        screen: &ScreenInfo,
        origin: Pos2,
        rect: modlight_core::capture::geometry::Rect,
    ) -> Rect {
        let min = self.to_local(screen, origin, Point::new(rect.left(), rect.top()));
        let max = self.to_local(screen, origin, Point::new(rect.right(), rect.bottom()));
        Rect::from_min_max(min, max)
    }

    /// The magnifier's picture: the pixels around the pointer, nearest neighbour, the
    /// grid, the centre cell's outline, round (`UpdateMagnifier`, `MagnifierPixelGrid`).
    fn magnifier_texture(
        &mut self,
        ctx: &egui::Context,
        render_scale: f32,
    ) -> Option<TextureHandle> {
        let image = self.session.request.image.clone()?;
        let count = self.session.magnifier_pixel_count.max(1);
        let cx = self.session.last_point.x.round() as i64;
        let cy = self.session.last_point.y.round() as i64;
        let key = (cx, cy, count);
        if let Some((texture, at)) = &self.magnifier
            && *at == key
        {
            return Some(texture.clone());
        }
        let options = &self.session.request.options;
        let look = MagnifierLook {
            side: (options.magnifier_side() as f32 * render_scale.max(1.0)).round() as u32,
            square: options.use_square_magnifier,
        };
        let picture = magnifier_picture(&image, cx, cy, count, look);
        let color = ColorImage::from_rgba_unmultiplied(
            [picture.width() as usize, picture.height() as usize],
            picture.as_raw(),
        );
        let texture = ctx.load_texture("region-magnifier", color, egui::TextureOptions::NEAREST);
        self.magnifier = Some((texture.clone(), key));
        Some(texture)
    }

    /// What the panel at the pointer says: the position, or the person's own text about the
    /// pixel under the pointer (`GetInfoText`; upstream's new overlay kept the setting and
    /// shows the position whatever it says). The transparent capture has no pixels to
    /// read.
    fn info_text(&self) -> String {
        let session = &self.session;
        let options = &session.request.options;
        let own = options.custom_info_text.trim();
        let point = session.last_point;
        if self.workspace.as_ref().is_some_and(|w| w.picking.is_some())
            && let Some(color) = self.pixel_at(point)
        {
            return format!("#{:02X}{:02X}{:02X}", color.r, color.g, color.b);
        }
        if options.use_custom_info_text
            && !own.is_empty()
            && let Some(color) = self.pixel_at(point)
        {
            let (x, y) = session.to_screen(point);
            return modlight_tools::color_format::pixel_info(own, color, x.into(), y.into())
                .replace("\r\n", "\n");
        }
        session.pointer_info()
    }

    /// The area chosen, in desktop points, when the overlay completed.
    pub fn completed_screen_rect(&self) -> Option<IRect> {
        match &self.session.outcome {
            Some(modlight_core::capture::region::RegionOutcome::Completed {
                screen_rect, ..
            }) => Some(*screen_rect),
            _ => None,
        }
    }
}

/// The panel behind a text of the HUD.
fn panel_frame(painter: &egui::Painter, colors: &Colors, r: Rect) {
    painter.rect_filled(r, 5.0, colors.background_main());
    painter.rect_stroke(
        r,
        5.0,
        Stroke::new(1.0, colors.border()),
        StrokeKind::Inside,
    );
}

/// The keys held in this window, as the region session names them.
fn held_keys(ui: &Ui) -> Held {
    ui.input(|i| Held {
        square: i.modifiers.shift,
        snap: i.modifiers.alt,
        carry: i.key_down(egui::Key::Space) || (cfg!(windows) && i.modifiers.ctrl),
    })
}

/// `DrawCrosshair`: from the pointer to the desktop's edges, with a gap around it. A
/// display the pointer is not on shows the line that crosses it.
fn crosshair(full: Rect, pointer: Pos2) -> Vec<[Pos2; 2]> {
    const GAP: f32 = 5.0;
    let mut lines = Vec::new();
    if full.y_range().contains(pointer.y) {
        lines.push([
            pos2((pointer.x - GAP).min(full.right()), pointer.y),
            pos2(full.left(), pointer.y),
        ]);
        lines.push([
            pos2((pointer.x + GAP).max(full.left()), pointer.y),
            pos2(full.right(), pointer.y),
        ]);
    }
    if full.x_range().contains(pointer.x) {
        lines.push([
            pos2(pointer.x, (pointer.y - GAP).min(full.bottom())),
            pos2(pointer.x, full.top()),
        ]);
        lines.push([
            pos2(pointer.x, (pointer.y + GAP).max(full.top())),
            pos2(pointer.x, full.bottom()),
        ]);
    }
    // Outwards from the pointer, and long enough to be a line (`left.X - left2.X > 10`).
    lines.retain(|[from, to]| {
        let away = *to - *from;
        away.length() > 10.0 && away.dot(*from - pointer) > 0.0
    });
    lines
}

/// `DrawCross`: ten pixels each way from the middle of the region, white on black.
fn center_crosshair(painter: &egui::Painter, center: Pos2, px: f32) {
    let arm = 10.0 * px;
    for (offset, color) in [(-px, Color32::BLACK), (0.0, Color32::WHITE)] {
        let c = center + vec2(offset, offset);
        let stroke = Stroke::new(px, color);
        painter.line_segment([c - vec2(arm, 0.0), c + vec2(arm, 0.0)], stroke);
        painter.line_segment([c - vec2(0.0, arm), c + vec2(0.0, arm)], stroke);
    }
}

/// What the magnifier's picture is to be.
#[derive(Clone, Copy, Debug)]
pub struct MagnifierLook {
    /// Display pixels each way.
    pub side: u32,
    /// `UseSquareMagnifier`; round otherwise.
    pub square: bool,
}

/// The magnifier's pixels.
pub fn magnifier_picture(
    image: &RgbaImage,
    cx: i64,
    cy: i64,
    count: i64,
    look: MagnifierLook,
) -> RgbaImage {
    let size = look.side.max(1);
    let radius = count / 2;
    let cell = size as f32 / count as f32;
    let (w, h) = (image.width() as i64, image.height() as i64);
    let mut out = RgbaImage::new(size, size);
    let snap = |v: f32| v.round() as i64;
    for py in 0..size {
        for px in 0..size {
            let ix = ((px as f32 / cell) as i64).min(count - 1);
            let iy = ((py as f32 / cell) as i64).min(count - 1);
            let sx = (cx + ix - radius).clamp(0, w - 1);
            let sy = (cy + iy - radius).clamp(0, h - 1);
            let mut p = *image.get_pixel(sx as u32, sy as u32);
            p.0[3] = 255;
            out.put_pixel(px, py, p);
        }
    }
    // Grid lines: the physical pixel before each cell boundary, black at 75/255.
    let blend = |out: &mut RgbaImage, x: u32, y: u32, color: [u8; 3], alpha: f32| {
        if x < size && y < size {
            let p = out.get_pixel_mut(x, y);
            for (channel, target) in p.0.iter_mut().zip(color) {
                *channel = (*channel as f32 * (1.0 - alpha) + target as f32 * alpha).round() as u8;
            }
        }
    };
    for index in 1..count {
        let x = snap(index as f32 * cell) - 1;
        for y in 0..size {
            blend(&mut out, x.max(0) as u32, y, [0, 0, 0], 75.0 / 255.0);
        }
        let y = snap(index as f32 * cell) - 1;
        for x in 0..size {
            blend(&mut out, x, y.max(0) as u32, [0, 0, 0], 75.0 / 255.0);
        }
    }
    // The centre cell: a black outline one pixel early, a white one inside it.
    let c = radius;
    let left = snap(c as f32 * cell) - 1;
    let top = snap(c as f32 * cell) - 1;
    let right = snap((c + 1) as f32 * cell);
    let bottom = snap((c + 1) as f32 * cell);
    let mut outline = |l: i64, t: i64, r: i64, b: i64, color: [u8; 3]| {
        for x in l..r {
            blend(&mut out, x.max(0) as u32, t.max(0) as u32, color, 1.0);
            blend(&mut out, x.max(0) as u32, (b - 1).max(0) as u32, color, 1.0);
        }
        for y in t..b {
            blend(&mut out, l.max(0) as u32, y.max(0) as u32, color, 1.0);
            blend(&mut out, (r - 1).max(0) as u32, y.max(0) as u32, color, 1.0);
        }
    };
    outline(left, top, right, bottom, [0, 0, 0]);
    outline(left + 1, top + 1, right - 1, bottom - 1, [255, 255, 255]);
    if look.square {
        return out;
    }
    // Round: transparent outside the circle, with a soft edge.
    let r = size as f32 / 2.0;
    for py in 0..size {
        for px in 0..size {
            let dx = px as f32 + 0.5 - r;
            let dy = py as f32 + 0.5 - r;
            let d = (dx * dx + dy * dy).sqrt();
            let alpha = (r - d + 0.5).clamp(0.0, 1.0);
            let p = out.get_pixel_mut(px, py);
            p.0[3] = (alpha * 255.0) as u8;
        }
    }
    out
}

/// The four rectangles around `clear` (`DrawDimmedOutside`).
fn outside(surface: Rect, clear: Rect) -> Vec<Rect> {
    let mut parts = Vec::new();
    let clear = clear.intersect(surface);
    let push = |parts: &mut Vec<Rect>, r: Rect| {
        if r.width() > 0.0 && r.height() > 0.0 {
            parts.push(r);
        }
    };
    push(
        &mut parts,
        Rect::from_min_max(surface.min, pos2(surface.right(), clear.top())),
    );
    push(
        &mut parts,
        Rect::from_min_max(
            pos2(surface.left(), clear.top()),
            pos2(clear.left(), clear.bottom()),
        ),
    );
    push(
        &mut parts,
        Rect::from_min_max(
            pos2(clear.right(), clear.top()),
            pos2(surface.right(), clear.bottom()),
        ),
    );
    push(
        &mut parts,
        Rect::from_min_max(pos2(surface.left(), clear.bottom()), surface.max),
    );
    parts
}

/// The dashed black pen of the marching rectangle: 5 on, 5 off, alpha 230.
fn ants(painter: &egui::Painter, r: Rect, px: f32) {
    let stroke = Stroke::new(px, Color32::from_rgba_unmultiplied(0, 0, 0, 230));
    let dash = 5.0 * px;
    for (a, b) in [
        (r.left_top(), r.right_top()),
        (r.left_top(), r.left_bottom()),
        (r.right_top(), r.right_bottom()),
        (r.left_bottom(), r.right_bottom()),
    ] {
        painter.extend(Shape::dashed_line(&[a, b], stroke, dash, dash));
    }
}

/// `DrawDottedRectangle`: a white line, black dashes over it.
fn dotted_rect(painter: &egui::Painter, r: Rect, color: Color32) {
    painter.rect_stroke(r, 0.0, Stroke::new(1.0, color), StrokeKind::Inside);
    ants(painter, r.shrink(0.5), 1.0);
}

/// `PositionPanelNearPointer`.
fn position_near(bounds: Rect, pointer: Pos2, size: egui::Vec2, offset: f32) -> Rect {
    let mut x = pointer.x + offset;
    let mut y = pointer.y + offset;
    if x + size.x > bounds.right() {
        x = pointer.x - size.x - offset;
    }
    if y + size.y > bounds.bottom() {
        y = pointer.y - size.y - offset;
    }
    let x = x.clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left()));
    let y = y.clamp(bounds.top(), (bounds.bottom() - size.y).max(bounds.top()));
    Rect::from_min_size(pos2(x.round(), y.round()), size)
}

/// A frozen picture for the overlay from an image the size of a display.
pub fn shared(image: RgbaImage) -> Arc<RgbaImage> {
    Arc::new(image)
}

/// The annotation strip's width, for centring the whole capture toolbar.
fn strip_width(editor: &modlight_editor::editor::Editor) -> f32 {
    let items: Vec<_> = editor
        .visible_toolbar_items()
        .filter(|i| {
            i.tool.is_some_and(|t| {
                !matches!(
                    t,
                    modlight_editor::model::EditorTool::Crop
                        | modlight_editor::model::EditorTool::CutOut
                )
            })
        })
        .collect();
    let separators = items
        .iter()
        .skip(1)
        .filter(|i| i.separator_visible())
        .count() as f32;
    let n = items.len() as f32;
    40.0 * n + 4.0 * (n - 1.0).max(0.0) + separators * 5.0 + 8.0 + 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_magnifier_is_round_with_a_marked_centre() {
        let image = RgbaImage::from_fn(40, 40, |x, y| {
            image::Rgba([(x * 6) as u8, (y * 6) as u8, 0, 255])
        });
        let look = MagnifierLook {
            side: 150,
            square: false,
        };
        let picture = magnifier_picture(&image, 20, 20, 15, look);
        assert_eq!(picture.dimensions(), (150, 150));
        assert_eq!(picture.get_pixel(0, 0).0[3], 0, "outside the circle");
        let square = MagnifierLook {
            side: 300,
            square: true,
        };
        let square = magnifier_picture(&image, 20, 20, 15, square);
        assert_eq!(square.dimensions(), (300, 300));
        assert_eq!(square.get_pixel(0, 0).0, [78, 78, 0, 255]);
        assert_eq!(picture.get_pixel(75, 75).0[3], 255);
        // The centre cell (index 7 of 15, 10 px each) has a black outline at 69.
        assert_eq!(picture.get_pixel(69, 75).0[..3], [0, 0, 0]);
        assert_eq!(picture.get_pixel(70, 75).0[..3], [255, 255, 255]);
    }

    /// The crosshair reaches the edges of every display it crosses, leaves the pointer
    /// free, and is nothing on a display it does not cross.
    #[test]
    fn a_crosshair_crosses_the_displays() {
        let here = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let lines = crosshair(here, pos2(300.0, 200.0));
        assert_eq!(
            lines,
            vec![
                [pos2(295.0, 200.0), pos2(0.0, 200.0)],
                [pos2(305.0, 200.0), pos2(800.0, 200.0)],
                [pos2(300.0, 195.0), pos2(300.0, 0.0)],
                [pos2(300.0, 205.0), pos2(300.0, 600.0)],
            ]
        );
        // Too short to be a line at the edge.
        assert_eq!(crosshair(here, pos2(8.0, 200.0)).len(), 3);
        // The pointer is on the display to the left of this one.
        assert_eq!(
            crosshair(here, pos2(-100.0, 200.0)),
            vec![[pos2(0.0, 200.0), pos2(800.0, 200.0)]]
        );
        assert!(crosshair(here, pos2(-100.0, -50.0)).is_empty());
    }

    /// The text of the settings, about the pixel under the pointer.
    #[test]
    fn the_panel_shows_the_text_from_the_settings() {
        use modlight_core::capture::source::{CaptureSource, FakeSource};
        let source = FakeSource::sample();
        let bounds = source.screen_bounds();
        let image = source.capture_rect(bounds, false).unwrap();
        let mut settings = TaskSettings::default();
        let options = &mut settings.capture_settings.surface_options;
        options.use_custom_info_text = true;
        let mut request = modlight_core::capture::region::RegionRequest {
            kind: RegionKind::Default,
            screen_bounds: bounds,
            scale: 1.0,
            image: Some(Arc::new(image)),
            options: options.clone(),
            enable_annotations: false,
            windows: Vec::new(),
            screens: source.screens(),
            show_cursor: false,
            leave_out: Default::default(),
            last_region: IRect::default(),
            pointer: (bounds.x + 30, bounds.y + 40),
        };
        let overlay = |request: &modlight_core::capture::region::RegionRequest| {
            RegionOverlay::new(
                RegionSession::new(request.clone()),
                OverlayPurpose::Capture,
                settings.clone(),
                0.0,
            )
        };
        let [r, g, b, _] = request.image.as_ref().unwrap().get_pixel(30, 40).0;
        let (x, y) = (bounds.x + 30, bounds.y + 40);
        assert_eq!(
            overlay(&request).info_text(),
            format!("X: {x}, Y: {y}\nR: {r}, G: {g}, B: {b}\nHex: {r:02x}{g:02x}{b:02x}")
        );
        request.options.custom_info_text = "  ".into();
        assert_eq!(overlay(&request).info_text(), format!("X: {x} Y: {y}"));
        request.options.custom_info_text = "$x".into();
        request.image = None;
        assert_eq!(overlay(&request).info_text(), format!("X: {x} Y: {y}"));
    }

    #[test]
    fn panels_flip_away_from_the_edges() {
        let bounds = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let r = position_near(bounds, pos2(100.0, 100.0), vec2(152.0, 188.0), 18.0);
        assert_eq!(r.min, pos2(118.0, 118.0));
        let r = position_near(bounds, pos2(780.0, 590.0), vec2(152.0, 188.0), 18.0);
        assert_eq!(r.min, pos2(610.0, 384.0));
        assert_eq!(
            outside(
                bounds,
                Rect::from_min_size(pos2(100.0, 100.0), vec2(50.0, 50.0))
            )
            .len(),
            4
        );
        assert_eq!(outside(bounds, bounds).len(), 0);
    }

    /// An annotation nudged again after a pause is another step to undo. Nothing ended the
    /// step in the overlay, so one Undo took back every nudge (or every colour tried) since
    /// it opened. A key held down goes on with its step, though the other display's window
    /// has nothing held.
    #[test]
    fn nudges_after_a_pause_are_another_step() {
        use modlight_core::capture::region::RegionRequest;
        use modlight_editor::model::Annotation;
        let screen = |id: u32| ScreenInfo {
            id,
            bounds: IRect::new(200 * (id as i32 - 1), 0, 200, 100),
            working_area: IRect::new(200 * (id as i32 - 1), 0, 200, 100),
            scale: 1.0,
            primary: id == 1,
            name: String::new(),
            pixel_size: None,
        };
        let annotating = || {
            let request = RegionRequest {
                kind: RegionKind::Default,
                screen_bounds: IRect::new(0, 0, 400, 100),
                scale: 1.0,
                image: Some(Arc::new(RgbaImage::new(400, 100))),
                options: Default::default(),
                enable_annotations: true,
                windows: Vec::new(),
                screens: vec![screen(1), screen(2)],
                show_cursor: false,
                leave_out: Default::default(),
                last_region: IRect::default(),
                pointer: (10, 10),
            };
            let settings = TaskSettings::default();
            let session = RegionSession::new(request);
            let mut overlay = RegionOverlay::new(session, OverlayPurpose::Capture, settings, 0.0);
            overlay.enable_workspace(Default::default());
            overlay.session.region_tool_active = false;
            let editor = &mut overlay.workspace.as_mut().unwrap().editor;
            let shape = Annotation::rectangle();
            let id = shape.id;
            editor.core.add_annotation(shape);
            modlight_editor::editor::input::set_selected_shape(editor, id);
            (overlay, egui::Context::default())
        };
        // One frame of both displays' windows; the first has the keys.
        let frame = |(overlay, ctx): &mut (RegionOverlay, egui::Context), arrow: Option<bool>| {
            overlay.tick(1.0);
            for screen in overlay.screens() {
                let events = arrow
                    .filter(|_| screen.id == 1)
                    .map(|pressed| egui::Event::Key {
                        key: egui::Key::ArrowRight,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                let window = egui::ViewportId::from_hash_of(screen.id);
                let input = egui::RawInput {
                    viewport_id: window,
                    viewports: [(window, Default::default())].into_iter().collect(),
                    events: events.into_iter().collect(),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| overlay.input(ui, &screen, 1.0));
                output.textures_delta.clear();
            }
        };
        let (mut let_go, mut held) = (annotating(), annotating());
        frame(&mut let_go, Some(true));
        frame(&mut let_go, Some(false));
        frame(&mut let_go, None);
        frame(&mut held, Some(true));
        frame(&mut held, None);
        // Changes less than a second apart are one step in any case.
        std::thread::sleep(std::time::Duration::from_millis(1050));
        for (overlay, left) in [(&mut let_go, 1.0), (&mut held, 0.0)] {
            frame(overlay, None);
            frame(overlay, Some(true));
            let editor = &mut overlay.0.workspace.as_mut().unwrap().editor;
            assert_eq!(editor.core.annotations()[0].start.x, 2.0);
            editor.undo();
            assert_eq!(editor.core.annotations()[0].start.x, left);
        }
    }

    #[test]
    fn annotations_drawn_on_the_desktop_go_with_the_picture() {
        use modlight_core::capture::region::{RegionKind, RegionRequest};
        use modlight_core::capture::source::{CaptureSource, FakeSource};
        use modlight_editor::editor::input as ei;
        let source = FakeSource::sample();
        let bounds = source.screen_bounds();
        let request = RegionRequest {
            kind: RegionKind::Default,
            screen_bounds: bounds,
            scale: 1.0,
            image: Some(Arc::new(source.capture_rect(bounds, false).unwrap())),
            options: Default::default(),
            enable_annotations: true,
            windows: source.windows(),
            screens: source.screens(),
            show_cursor: false,
            leave_out: Default::default(),
            last_region: IRect::default(),
            pointer: (10, 10),
        };
        let session = RegionSession::new(request);
        let mut overlay = RegionOverlay::new(
            session,
            OverlayPurpose::Capture,
            TaskSettings::default(),
            0.0,
        );
        overlay.enable_workspace(modlight_editor::options::ImageEditorOptions::default());
        assert!(overlay.annotated_image().is_none(), "nothing drawn yet");
        let w = overlay
            .workspace
            .as_mut()
            .expect("a workspace over a frozen desktop");
        w.editor
            .select_tool(modlight_editor::model::EditorTool::Rectangle);
        let m = ei::Modifiers::NONE;
        let p = modlight_editor::geom::Point::new;
        ei::pointer_pressed(&mut w.editor, p(20.0, 20.0), ei::Button::Left, m, 1);
        ei::pointer_moved(&mut w.editor, p(120.0, 90.0), false, m);
        ei::pointer_released(&mut w.editor, p(120.0, 90.0), ei::Button::Left, m);
        let image = overlay.annotated_image().expect("the annotated desktop");
        // The rectangle's red border is in the picture now.
        let px = image.get_pixel(20, 50).0;
        assert!(px[0] > 200 && px[1] < 90 && px[2] < 90, "{px:?}");
        // A light capture has no workspace.
        let mut light = overlay.session.request.clone();
        light.kind = RegionKind::Light;
        let mut other = RegionOverlay::new(
            RegionSession::new(light),
            OverlayPurpose::Capture,
            TaskSettings::default(),
            0.0,
        );
        other.enable_workspace(modlight_editor::options::ImageEditorOptions::default());
        assert!(other.workspace.is_none());
    }
}
