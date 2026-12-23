//! `EditorView.EffectsHost` and `MainViewModel.EffectPreview`: running an effect from the
//! browser, the dialog's live preview, applying (one undoable step) and cancelling, and
//! the Edit operations that go through the core.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use image::RgbaImage;

use crate::color::Color;
use crate::core::EditorCore;
use crate::effects::{
    self, DialogState, EffectContext, ExecutionMode, Operation, ParamValue, Place, PreviewState,
};
use crate::model::Annotation;
use crate::ui::icons;

use super::{Editor, SidePanel, toolbar};

/// A preview being made on a thread of its own. Not upstream, whose window stands still
/// with every step of a slider until the picture is ready: over a tenth of a second for a
/// third of the effects on a full screen, a second for some.
pub(super) struct PreviewWork {
    made: Receiver<Result<Made, String>>,
    /// Since when the picture does not show the values.
    since: Instant,
    /// When the values changed again: once more, with the newest, as soon as this is done.
    changed: Option<Instant>,
}

/// What an effect made of the picture, and where in it the picture is.
struct Made {
    image: RgbaImage,
    place: Place,
}

impl Made {
    fn by(
        effect: &dyn effects::ImageEffect,
        source: &RgbaImage,
        values: &effects::ParamValues,
        context: &EffectContext,
    ) -> Result<Made, String> {
        let image = effect.apply(source, values, context)?;
        let place = Place::find(effect, values, context, source, &image);
        Ok(Made { image, place })
    }
}

const GAVE_UP: &str = "the effect gave up";

/// Most effects on most pictures are ready within a frame: none is drawn without them.
const AT_ONCE: Duration = Duration::from_millis(12);
/// The panel says that it is at work when it takes longer than this.
const LONG: Duration = Duration::from_millis(300);

impl Editor {
    /// The effect browser's list of recent effects (newest first).
    pub fn recent_effects(&self) -> Vec<String> {
        effects::resolve_ids(&effects::registry(), &self.options.recent_effects)
    }

    pub fn favorite_effects(&self) -> Vec<String> {
        effects::resolve_ids(&effects::registry(), &self.options.favorite_effects)
    }

    /// `RegisterRecentEffect`.
    fn register_recent(&mut self, id: &str) {
        let mut list = self.recent_effects();
        list.retain(|e| !e.eq_ignore_ascii_case(id));
        list.insert(0, id.to_string());
        list.truncate(effects::MAX_RECENT_EFFECTS);
        self.options.recent_effects = list;
    }

    /// Right click on an effect: off the recent list, or in/out of the favourites.
    pub fn effect_right_clicked(&mut self, id: &str, in_recent: bool) {
        if in_recent {
            let mut list = self.recent_effects();
            list.retain(|e| !e.eq_ignore_ascii_case(id));
            self.options.recent_effects = list;
            return;
        }
        let mut favorites = self.favorite_effects();
        if favorites.iter().any(|f| f.eq_ignore_ascii_case(id)) {
            favorites.retain(|f| !f.eq_ignore_ascii_case(id));
        } else {
            favorites.push(id.to_string());
        }
        self.options.favorite_effects = favorites;
    }

    /// An effect chosen in the browser (`EffectItem.Execute` → `OnEffectDialogRequested`).
    pub fn run_effect(&mut self, id: &str) {
        let registry = effects::registry();
        let Some(effect) = registry.get(id) else {
            return;
        };
        self.register_recent(effect.id());
        if let Some(op) = effects::operation_for(effect.id()) {
            if effect.parameters().is_empty() {
                self.run_operation(op, &effects::ParamValues::default());
                self.close_effects_panel();
            } else {
                self.open_effect_dialog(effect.as_ref(), Some(op));
            }
            return;
        }
        if effect.execution_mode() == ExecutionMode::Immediate {
            if !self.has_image() {
                return;
            }
            self.start_effect_preview();
            let status = format!("Applied {}", effect.name());
            let applied = self.apply_effect_with(effect.as_ref(), &Default::default());
            if applied {
                self.effect_applied_notification(&status);
            }
            self.close_effects_panel();
            return;
        }
        self.open_effect_dialog(effect.as_ref(), None);
    }

    fn open_effect_dialog(&mut self, effect: &dyn effects::ImageEffect, op: Option<Operation>) {
        let mut dialog = DialogState::new(effect);
        if matches!(op, Some(Operation::CropImage | Operation::ResizeImage)) {
            let (w, h) = self.image_size();
            // Runtime defaults: the image's size (set before the dialog shows, so they do
            // not count as edits for the resize anchor).
            dialog.values.set("width", ParamValue::Number(w as f64));
            dialog.values.set("height", ParamValue::Number(h as f64));
        }
        self.start_effect_preview();
        self.effects_panel = Some(SidePanel::Effect(dialog));
        self.is_effects_panel_open = true;
        toolbar::update_active_states(self);
        self.preview_effect_dialog();
    }

    /// `StartEffectPreview`.
    pub fn start_effect_preview(&mut self) {
        if let Some(source) = self.core.source().cloned() {
            self.end_effect_preview();
            self.preview = Some(PreviewState {
                original: source,
                latest: None,
                place: Place::SAME,
                saved: false,
            });
            self.invalidate();
        }
    }

    /// The dialog's values changed (`RequestPreview` → `PreviewEffect`).
    pub fn preview_effect_dialog(&mut self) {
        let Some(SidePanel::Effect(dialog)) = &self.effects_panel else {
            return;
        };
        let Some(preview) = &self.preview else {
            return;
        };
        let Some(effect) = effects::registry().get(&dialog.effect_id) else {
            return;
        };
        // The resize the core would refuse is not previewed either: with the aspect
        // ratio kept, one box typed in can ask for a side in the millions, whichever
        // library implements the effect.
        if effects::operation_for(effect.id()) == Some(Operation::ResizeImage) {
            let (w, h) =
                effects::builtin::resize_target(preview.original.dimensions(), &dialog.values);
            if !modlight_core::image_decode::fits(w as u64, h as u64) {
                log::warn!("Modlight: the editor did not preview a resize to {w}x{h}");
                return;
            }
        }
        if self.config.background_previews {
            let now = Instant::now();
            match &mut self.preview_work {
                Some(work) => work.changed = work.changed.or(Some(now)),
                None => {
                    let (original, values) = (preview.original.clone(), dialog.values.clone());
                    self.start_preview_work(effect, original, values, now);
                }
            }
            return;
        }
        let context = EffectContext { is_preview: true };
        let made = Made::by(effect.as_ref(), &preview.original, &dialog.values, &context);
        self.preview_made(made);
    }

    fn start_preview_work(
        &mut self,
        effect: Arc<dyn effects::ImageEffect>,
        original: Arc<RgbaImage>,
        values: effects::ParamValues,
        since: Instant,
    ) {
        let (sender, made) = channel();
        let context = self.context.clone();
        std::thread::spawn(move || {
            let preview = EffectContext { is_preview: true };
            // Nobody waits for it when the dialog was closed.
            if sender
                .send(Made::by(effect.as_ref(), &original, &values, &preview))
                .is_ok()
                && let Some(context) = context
            {
                context.request_repaint();
            }
        });
        match made.recv_timeout(AT_ONCE) {
            Ok(made) => self.preview_made(made),
            Err(RecvTimeoutError::Disconnected) => self.preview_made(Err(GAVE_UP.into())),
            Err(RecvTimeoutError::Timeout) => {
                self.preview_work = Some(PreviewWork {
                    made,
                    since,
                    changed: None,
                });
            }
        }
    }

    /// Takes over a preview that is ready, and starts the next one when the values changed
    /// meanwhile. The view calls this in every frame.
    pub fn poll_preview(&mut self, context: &egui::Context) {
        if self.context.is_none() {
            self.context = Some(context.clone());
        }
        let Some(work) = &self.preview_work else {
            return;
        };
        let made = match work.made.try_recv() {
            Ok(made) => made,
            Err(TryRecvError::Disconnected) => Err(GAVE_UP.into()),
            Err(TryRecvError::Empty) => {
                context.request_repaint_after(LONG);
                return;
            }
        };
        let changed = work.changed;
        self.preview_work = None;
        self.preview_made(made);
        if let Some(changed) = changed {
            self.preview_effect_dialog();
            if let Some(next) = &mut self.preview_work {
                next.since = changed;
            }
        }
    }

    /// The preview has been behind the values for a moment.
    pub fn preview_is_late(&self) -> bool {
        let work = self.preview_work.as_ref();
        work.is_some_and(|work| work.since.elapsed() >= LONG)
    }

    /// Waits for the preview of the values as they are now: what is applied, copied or saved
    /// is what the sliders say.
    pub(super) fn finish_preview(&mut self) {
        let Some(work) = self.preview_work.take() else {
            return;
        };
        if work.changed.is_none() {
            let made = work.made.recv();
            self.preview_made(made.unwrap_or_else(|_| Err(GAVE_UP.into())));
            return;
        }
        let background = std::mem::replace(&mut self.config.background_previews, false);
        self.preview_effect_dialog();
        self.config.background_previews = background;
    }

    fn preview_made(&mut self, made: Result<Made, String>) {
        match made {
            // An empty picture (a crop outside the image) is no preview: the canvas
            // cannot show it (a texture of nothing is a GPU validation error) and Apply
            // refuses it anyway.
            Ok(Made { image, .. }) if image.width() == 0 || image.height() == 0 => {
                log::warn!("effect preview failed: the effect gave an empty picture");
            }
            Ok(Made { image, place }) => {
                if let Some(p) = &mut self.preview {
                    (p.latest, p.place) = (Some(Arc::new(image)), place);
                }
            }
            Err(message) => log::warn!("effect preview failed: {message}"),
        }
        self.invalidate();
    }

    /// Changes one value of the open dialog and refreshes the preview.
    pub fn set_effect_value(&mut self, key: &str, value: ParamValue) {
        if let Some(SidePanel::Effect(dialog)) = &mut self.effects_panel {
            dialog.set(key, value);
        }
        self.preview_effect_dialog();
    }

    /// The dialog's Apply.
    pub fn apply_effect_dialog(&mut self) {
        let Some(SidePanel::Effect(dialog)) = self.effects_panel.clone() else {
            return;
        };
        let Some(effect) = effects::registry().get(&dialog.effect_id) else {
            return;
        };
        if let Some(op) = effects::operation_for(effect.id()) {
            // `RestorePreEffectSourceImage`, the operation through the core, `EndEffectPreview`.
            self.end_effect_preview();
            self.run_operation(op, &dialog.values);
            self.close_effects_panel();
            return;
        }
        let status = format!("Applied {}", effect.name());
        if self.apply_effect_with(effect.as_ref(), &dialog.values) {
            self.effect_applied_notification(&status);
        }
        self.close_effects_panel();
    }

    /// Whether the picture shows what the dialog's values make of it (tests).
    pub fn preview_is_ready(&self) -> bool {
        self.preview_work.is_none()
    }

    /// `ApplyEffect(Func)`: the latest preview, or the effect on the original, becomes
    /// the image in one undoable step.
    fn apply_effect_with(
        &mut self,
        effect: &dyn effects::ImageEffect,
        values: &effects::ParamValues,
    ) -> bool {
        self.finish_preview();
        let Some(preview) = self.end_effect_preview() else {
            return false;
        };
        let Made { image, place } = match preview.latest {
            Some(latest) => Made {
                image: (*latest).clone(),
                place: preview.place,
            },
            None => match Made::by(effect, &preview.original, values, &EffectContext::default()) {
                Ok(made) => made,
                Err(message) => {
                    log::warn!("effect failed: {message}");
                    self.invalidate();
                    return false;
                }
            },
        };
        let applied = self.core.apply_image_effect(image, place);
        self.pump();
        applied
    }

    /// `CancelEffectPreview`.
    pub fn cancel_effect_preview(&mut self) {
        if self.end_effect_preview().is_some() {
            self.invalidate();
        }
    }

    /// Takes the preview down. A picture saved with it is then not the one in the file any
    /// more, and closing asks about it (not upstream).
    fn end_effect_preview(&mut self) -> Option<PreviewState> {
        // What is still at work on it finds nobody to give it to.
        self.preview_work = None;
        let preview = self.preview.take()?;
        self.is_dirty |= preview.saved;
        Some(preview)
    }

    /// The image the view shows: the live preview while an effect dialog is open.
    pub fn display_image(&self) -> Option<Arc<image::RgbaImage>> {
        if let Some(p) = &self.preview {
            return Some(p.latest.clone().unwrap_or_else(|| p.original.clone()));
        }
        self.core.source().cloned()
    }

    /// Where in it the picture is.
    pub fn preview_place(&self) -> Place {
        self.preview.as_ref().map_or(Place::SAME, |p| p.place)
    }

    /// `annotations` where Apply will put them.
    pub(super) fn on_the_preview<'a>(
        &self,
        annotations: Cow<'a, [Annotation]>,
    ) -> Cow<'a, [Annotation]> {
        match self.preview_place() {
            Place::SAME => annotations,
            place => {
                let size = self.core.canvas_size();
                EditorCore::placed(annotations.into_owned(), place, size).into()
            }
        }
    }

    fn effect_applied_notification(&mut self, status: &str) {
        let message = if status.trim().is_empty() {
            modlight_core::l10n::t(modlight_core::l10n::editor::MainViewModel_ImageEffectApplied)
                .to_string()
        } else if status.ends_with(['.', '!', '?']) {
            status.to_string()
        } else {
            format!("{status}.")
        };
        self.show_notification(&message, Some(icons::PANEL_EFFECTS));
    }

    /// The Edit operations (`EditorOperationKind`) with their notifications.
    pub fn run_operation(&mut self, op: Operation, v: &effects::ParamValues) {
        use modlight_core::l10n::{editor as s, t, tf};
        let ok;
        let (message, icon) = match op {
            Operation::AutoCropImage => {
                ok = self.core.auto_crop(v.int("tolerance"));
                (
                    t(s::MainViewModel_ImageAutoCropped).to_string(),
                    icons::TOOL_CROP,
                )
            }
            Operation::CropImage => {
                let (x, y, w, h) = (v.int("x"), v.int("y"), v.int("width"), v.int("height"));
                ok = w > 0
                    && h > 0
                    && self.core.crop(crate::geom::Rect::from_xywh(
                        x as f32, y as f32, w as f32, h as f32,
                    ));
                if ok {
                    self.pump();
                    self.image_cropped_notification();
                }
                return;
            }
            Operation::ResizeImage => {
                let (w, h) = effects::builtin::resize_target(self.image_size(), v);
                ok = self.core.resize_image(w, h);
                (
                    t(s::MainViewModel_ImageResized).to_string(),
                    icons::TOOL_IMAGE,
                )
            }
            Operation::ResizeCanvas => {
                let color: Color = v.color("background_color");
                ok = self.core.resize_canvas(
                    v.int("top"),
                    v.int("right"),
                    v.int("bottom"),
                    v.int("left"),
                    color,
                );
                (
                    t(s::MainViewModel_CanvasResized).to_string(),
                    icons::PANEL_BACKGROUND,
                )
            }
            Operation::Rotate90Clockwise => {
                ok = self.core.rotate_90_clockwise();
                (
                    t(s::MainViewModel_ImageRotated90Clockwise).to_string(),
                    icons::ACTION_ROTATE_RIGHT,
                )
            }
            Operation::Rotate90CounterClockwise => {
                ok = self.core.rotate_90_counter_clockwise();
                (
                    t(s::MainViewModel_ImageRotated90CounterClockwise).to_string(),
                    icons::ACTION_ROTATE_LEFT,
                )
            }
            Operation::Rotate180 => {
                ok = self.core.rotate_180();
                (
                    t(s::MainViewModel_ImageRotated180).to_string(),
                    icons::ACTION_ROTATE_RIGHT,
                )
            }
            Operation::RotateCustomAngle => {
                let angle = v.number("angle").clamp(-360.0, 360.0) as f32;
                ok = self
                    .core
                    .rotate_custom_angle(angle, v.boolean("auto_resize"));
                let rounded = (angle as f64 * 100.0).round() / 100.0;
                let formatted = format_angle(rounded);
                (
                    tf(s::MainViewModel_ImageRotatedByDegrees, &[formatted.into()]),
                    icons::ACTION_ROTATE_RIGHT,
                )
            }
            Operation::FlipHorizontal => {
                ok = self.core.flip_horizontal();
                (
                    t(s::MainViewModel_ImageFlippedHorizontally).to_string(),
                    icons::PANEL_EFFECTS,
                )
            }
            Operation::FlipVertical => {
                ok = self.core.flip_vertical();
                (
                    t(s::MainViewModel_ImageFlippedVertically).to_string(),
                    icons::PANEL_EFFECTS,
                )
            }
        };
        self.pump();
        if ok {
            self.show_notification(&message, Some(icon));
        }
    }
}

/// `ToString("0.##", InvariantCulture)`.
fn format_angle(value: f64) -> String {
    let s = format!("{value:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Editor, EditorConfig};
    use crate::options::ImageEditorOptions;
    use image::{Rgba, RgbaImage};

    fn editor() -> Editor {
        let mut e = Editor::new(ImageEditorOptions::default(), EditorConfig::default());
        e.load_image(
            RgbaImage::from_pixel(40, 20, Rgba([200, 100, 50, 255])),
            None,
        );
        e
    }

    #[test]
    fn immediate_effect_applies_in_one_undo_step() {
        let mut e = editor();
        e.run_effect("invert");
        assert_eq!(
            e.core.source().unwrap().get_pixel(0, 0).0,
            [55, 155, 205, 255]
        );
        assert_eq!(e.recent_effects()[0], "invert");
        e.undo();
        assert_eq!(
            e.core.source().unwrap().get_pixel(0, 0).0,
            [200, 100, 50, 255]
        );
    }

    /// Copy, save and upload take what the canvas shows, an effect still in its dialog
    /// included. They took the picture without it.
    /// Sets every red to its slider's value, once the test lets it.
    struct Slow {
        id: &'static str,
        open: std::sync::Mutex<bool>,
        opened: std::sync::Condvar,
        runs: std::sync::atomic::AtomicUsize,
    }

    impl Slow {
        fn new(id: &'static str) -> Arc<Slow> {
            let slow = Arc::new(Slow {
                id,
                open: false.into(),
                opened: Default::default(),
                runs: Default::default(),
            });
            effects::register_effects([slow.clone() as Arc<dyn effects::ImageEffect>]);
            slow
        }

        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }

        fn runs(&self) -> usize {
            self.runs.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl effects::ImageEffect for Slow {
        fn id(&self) -> &str {
            self.id
        }
        fn name(&self) -> &str {
            self.id
        }
        fn category(&self) -> effects::Category {
            effects::Category::Adjustments
        }
        fn icon(&self) -> char {
            icons::PANEL_EFFECTS
        }
        fn parameters(&self) -> Vec<effects::ParamDef> {
            vec![effects::ParamDef {
                key: "red".into(),
                label: "Red".into(),
                description: None,
                kind: effects::ParamKind::Slider {
                    min: 0.0,
                    max: 255.0,
                    default: 1.0,
                    tick: 1.0,
                    snap: true,
                    format: String::new(),
                    integer: true,
                },
            }]
        }
        fn apply(
            &self,
            source: &RgbaImage,
            values: &effects::ParamValues,
            _: &EffectContext,
        ) -> Result<RgbaImage, String> {
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let open = self.open.lock().unwrap();
            drop(self.opened.wait_while(open, |open| !*open).unwrap());
            let mut out = source.clone();
            out.pixels_mut()
                .for_each(|p| p.0[0] = values.int("red") as u8);
            Ok(out)
        }
    }

    fn red(image: &RgbaImage) -> u8 {
        image.get_pixel(5, 5).0[0]
    }

    /// The window stood still with every step of a slider until the picture was ready.
    #[test]
    fn a_slow_effect_does_not_hold_the_window() {
        let slow = Slow::new("slow_window");
        let context = egui::Context::default();
        let mut e = editor();
        e.config.background_previews = true;
        let before = red(&e.display_image().unwrap());
        e.run_effect("slow_window");
        // It is at work: the window goes on, with the picture as it was.
        for value in 2..=90 {
            e.set_effect_value("red", ParamValue::Number(value as f64));
            e.poll_preview(&context);
        }
        assert_eq!(red(&e.display_image().unwrap()), before);
        assert!(!e.preview_is_ready());
        slow.open();
        while !e.preview_is_ready() {
            e.poll_preview(&context);
            std::thread::yield_now();
        }
        // The first and the newest; not the 88 between.
        assert_eq!((red(&e.display_image().unwrap()), slow.runs()), (90, 2));
        e.set_effect_value("red", ParamValue::Number(91.0));
        e.cancel_effect_preview();
        e.poll_preview(&context);
        assert_eq!(red(&e.display_image().unwrap()), before);
    }

    /// What is copied, saved or applied is what the sliders say, ready or not.
    #[test]
    fn an_unfinished_preview_is_waited_for() {
        let slow = Slow::new("slow_export");
        let mut e = editor();
        e.config.background_previews = true;
        e.run_effect("slow_export");
        let opens = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            slow.open();
        });
        assert_eq!(red(&e.snapshot().unwrap()), 1);
        opens.join().unwrap();
        e.set_effect_value("red", ParamValue::Number(40.0));
        e.set_effect_value("red", ParamValue::Number(41.0));
        assert_eq!(red(&e.snapshot().unwrap()), 41);
        e.set_effect_value("red", ParamValue::Number(42.0));
        e.set_effect_value("red", ParamValue::Number(43.0));
        e.apply_effect_dialog();
        assert_eq!(red(e.core.source().unwrap()), 43);
        assert!(e.config.background_previews);
    }

    #[test]
    fn an_export_has_the_previewed_effect() {
        let mut e = editor();
        e.run_effect("brightness");
        e.set_effect_value("amount", ParamValue::Number(20.0));
        assert_eq!(e.snapshot().unwrap().get_pixel(0, 0).0[0], 251);
        e.cancel_effect_preview();
        e.close_effects_panel();
        assert_eq!(e.snapshot().unwrap().get_pixel(0, 0).0[0], 200);
    }

    /// A picture that changes under an open effect is what the effect is applied to.
    /// Apply used to put back the one from when the dialog opened: an undone step came
    /// back, and annotations flattened meanwhile were gone.
    #[test]
    fn an_open_effect_follows_the_picture() {
        let red = |e: &Editor| e.core.source().unwrap().get_pixel(0, 0).0[0];
        let mut e = editor();
        e.run_effect("invert");
        assert_eq!(red(&e), 55);
        e.run_effect("brightness");
        e.set_effect_value("amount", ParamValue::Number(20.0));
        e.undo();
        assert_eq!(e.display_image().unwrap().get_pixel(0, 0).0[0], 251);
        e.apply_effect_dialog();
        assert_eq!(red(&e), 251);

        let mut e = editor();
        let mut a = crate::model::Annotation::rectangle();
        (a.start, a.end) = (
            crate::geom::Point::new(0.0, 0.0),
            crate::geom::Point::new(10.0, 10.0),
        );
        (a.fill_color, a.stroke_color) = ("#FF000000".into(), "#FF000000".into());
        e.core.add_annotation(a);
        e.pump();
        e.run_effect("brightness");
        e.set_effect_value("amount", ParamValue::Number(20.0));
        e.flatten();
        assert_eq!(red(&e), 0, "without the effect");
        e.apply_effect_dialog();
        assert_eq!(red(&e), 51, "the rectangle, brighter");
    }

    #[test]
    fn dialog_previews_then_applies_or_cancels() {
        let mut e = editor();
        e.run_effect("brightness");
        assert!(e.preview.is_some());
        e.set_effect_value("amount", ParamValue::Number(20.0));
        let shown = e.display_image().unwrap();
        assert_eq!(shown.get_pixel(0, 0).0[0], 251);
        assert_eq!(e.core.source().unwrap().get_pixel(0, 0).0[0], 200);
        e.cancel_effect_preview();
        e.close_effects_panel();
        assert_eq!(e.display_image().unwrap().get_pixel(0, 0).0[0], 200);
        e.run_effect("brightness");
        e.set_effect_value("amount", ParamValue::Number(20.0));
        e.apply_effect_dialog();
        assert_eq!(e.core.source().unwrap().get_pixel(0, 0).0[0], 251);
        assert!(e.preview.is_none());
        assert!(!e.is_effects_panel_open);
    }

    /// Resize image with "Maintain aspect ratio" works out the other side from the box
    /// typed in: on a long narrow picture (a scrolling capture) a large width gives a
    /// height in the millions. The preview and Apply went ahead and crashed (an overflow
    /// in the resampler, or the allocation); now the picture stays as it is.
    #[test]
    fn a_resize_far_past_the_picture_limits_is_refused() {
        let mut e = Editor::new(ImageEditorOptions::default(), EditorConfig::default());
        e.load_image(RgbaImage::from_pixel(10, 4000, Rgba([1, 2, 3, 255])), None);
        e.run_effect("resize_image");
        e.set_effect_value("maintain_aspect_ratio", ParamValue::Bool(true));
        e.set_effect_value("width", ParamValue::Number(10000.0));
        e.apply_effect_dialog();
        assert_eq!(e.image_size(), (10, 4000));
        assert!(!e.core.can_undo());
        // A size within the limits still resizes, keeping the ratio.
        e.run_effect("resize_image");
        e.set_effect_value("maintain_aspect_ratio", ParamValue::Bool(true));
        e.set_effect_value("width", ParamValue::Number(20.0));
        e.apply_effect_dialog();
        assert_eq!(e.image_size(), (20, 8000));
    }

    /// An effect over a band of the picture stays over that band when the picture is
    /// turned. Upstream (and the port) turned the band's corners, which swaps its width
    /// and height, and then turned the band by the angle as well: a blur over a line of
    /// text ended up across it, the text in the clear.
    #[test]
    fn an_effect_stays_on_its_band_when_the_image_turns() {
        let mut e = Editor::new(ImageEditorOptions::default(), EditorConfig::default());
        e.load_image(
            RgbaImage::from_pixel(100, 60, Rgba([255, 255, 255, 255])),
            None,
        );
        let mut band = crate::model::Annotation::effect(crate::model::EffectKind::Highlight);
        band.start = crate::geom::Point::new(10.0, 10.0);
        band.end = crate::geom::Point::new(90.0, 20.0);
        let id = band.id;
        e.core.add_annotation(band);
        e.refresh_effect(id);
        e.pump();
        let yellow = |img: &RgbaImage, x: u32, y: u32| img.get_pixel(x, y).0 == [255, 255, 0, 255];
        let before = e.snapshot().unwrap();
        assert!(yellow(&before, 50, 15) && !yellow(&before, 50, 40));

        e.run_operation(
            Operation::Rotate90Clockwise,
            &effects::ParamValues::default(),
        );
        // The band now runs down the picture: x 40 to 50, y 10 to 90.
        let after = e.snapshot().unwrap();
        assert_eq!(after.dimensions(), (60, 100));
        for (x, y) in [(45, 15), (45, 50), (45, 85)] {
            assert!(yellow(&after, x, y), "({x}, {y}) is not highlighted");
        }
        for (x, y) in [(15, 50), (30, 50), (55, 50)] {
            assert!(!yellow(&after, x, y), "({x}, {y}) is highlighted");
        }

        // The same with a custom angle of 90 (the arbitrary rotation's path).
        e.undo();
        e.run_operation(Operation::RotateCustomAngle, &{
            let mut v = effects::ParamValues::defaults(
                &effects::registry()
                    .get("rotate_custom_angle")
                    .unwrap()
                    .parameters(),
            );
            v.set("angle", ParamValue::Number(90.0));
            v
        });
        let turned = e.snapshot().unwrap();
        assert_eq!(turned.dimensions(), (60, 100));
        assert!(yellow(&turned, 45, 85) && !yellow(&turned, 15, 50));
    }

    /// Another picture (opened, pasted, received) while an effect's dialog is open: the
    /// dialog stayed, about the picture before, its sliders and its Apply did nothing.
    #[test]
    fn another_picture_closes_the_effects_dialog() {
        let mut e = editor();
        e.run_effect("brightness");
        assert!(matches!(e.effects_panel, Some(SidePanel::Effect(_))));
        let next = RgbaImage::from_pixel(8, 8, Rgba([10, 20, 30, 255]));
        e.load_image(next.clone(), None);
        assert!(e.effects_panel.is_none() && !e.is_effects_panel_open);
        assert!(e.preview.is_none());
        assert_eq!(*e.display_image().unwrap(), next);
        // A dialog opened from here on is about the new picture.
        e.run_effect("brightness");
        e.set_effect_value("amount", ParamValue::Number(20.0));
        e.apply_effect_dialog();
        assert_eq!(e.core.source().unwrap().get_pixel(0, 0).0[0], 61);
    }

    #[test]
    fn operations_go_through_the_core() {
        let mut e = editor();
        e.run_effect("rotate_90_clockwise");
        assert_eq!(e.image_size(), (20, 40));
        e.run_effect("resize_image");
        e.set_effect_value("width", ParamValue::Number(10.0));
        e.apply_effect_dialog();
        assert_eq!(e.image_size(), (10, 40));
        assert_eq!(format_angle(45.0), "45");
        assert_eq!(format_angle(12.345), "12.35");
    }
}
