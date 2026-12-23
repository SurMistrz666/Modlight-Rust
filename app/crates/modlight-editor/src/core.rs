//! `Core/Editor/EditorCore`: the document (source image and annotations), the selection
//! the core knows about, z-order, the destructive operations (crop, cut-out, resize,
//! rotate, flip, canvas size, auto crop, flatten) with their annotation transforms, and
//! the undo history.
//!
//! Like upstream, moving, resizing or restyling an annotation records nothing: only
//! adding, removing, reordering and clearing annotations and the image operations do.

use std::sync::Arc;

use image::{Rgba, RgbaImage};

use crate::color::Color;
use crate::effects::Place;
use crate::geom::{Point, Rect};
use crate::history::{EditKey, History, Memento};
use crate::model::{
    self, Annotation, AnnotationId, EditorTool, EffectKind, Kind, balloon_effective_tail_point,
    set_balloon_tail, set_number_tail,
};
use crate::ops;

/// The events `EditorCore` raises, collected for the view to drain once per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoreEvents {
    pub invalidate: bool,
    pub image_changed: bool,
    pub annotations_restored: bool,
    pub history_changed: bool,
    pub order_changed: bool,
}

impl CoreEvents {
    fn merge(&mut self, other: CoreEvents) {
        self.invalidate |= other.invalidate;
        self.image_changed |= other.image_changed;
        self.annotations_restored |= other.annotations_restored;
        self.history_changed |= other.history_changed;
        self.order_changed |= other.order_changed;
    }
}

#[derive(Default)]
pub struct EditorCore {
    source: Option<Arc<RgbaImage>>,
    /// Bumped whenever the source image changes, for caches keyed on it.
    generation: u64,
    canvas_size: (f32, f32),
    pub active_tool: EditorTool,
    annotations: Vec<Annotation>,
    selected: Option<AnnotationId>,
    history: History,
    events: CoreEvents,
}

impl EditorCore {
    pub fn new() -> EditorCore {
        EditorCore::default()
    }

    pub fn source(&self) -> Option<&Arc<RgbaImage>> {
        self.source.as_ref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn canvas_size(&self) -> (f32, f32) {
        self.canvas_size
    }

    pub fn annotations(&self) -> &[Annotation] {
        &self.annotations
    }

    pub fn annotations_mut(&mut self) -> &mut [Annotation] {
        &mut self.annotations
    }

    pub fn annotation(&self, id: AnnotationId) -> Option<&Annotation> {
        self.annotations.iter().find(|a| a.id == id)
    }

    pub fn annotation_mut(&mut self, id: AnnotationId) -> Option<&mut Annotation> {
        self.annotations.iter_mut().find(|a| a.id == id)
    }

    pub fn index_of(&self, id: AnnotationId) -> Option<usize> {
        self.annotations.iter().position(|a| a.id == id)
    }

    pub fn selected(&self) -> Option<AnnotationId> {
        self.selected
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn take_events(&mut self) -> CoreEvents {
        std::mem::take(&mut self.events)
    }

    fn raise(&mut self, events: CoreEvents) {
        self.events.merge(events);
    }

    fn set_source(&mut self, image: Arc<RgbaImage>) {
        self.canvas_size = (image.width() as f32, image.height() as f32);
        self.source = Some(image);
        self.generation += 1;
    }

    /// `LoadImage`: a new document; annotations and history are cleared. The picture
    /// changed (upstream's view model invalidates what it derived from the old one,
    /// such as smart padding, when the preview changes).
    pub fn load_image(&mut self, image: RgbaImage) {
        self.set_source(Arc::new(image));
        self.clear_all(true);
        self.raise(CoreEvents {
            invalidate: true,
            image_changed: true,
            ..CoreEvents::default()
        });
    }

    /// `UpdateSourceImage`: replace the image, keep history and annotations.
    pub fn update_source_image(&mut self, image: RgbaImage) {
        self.set_source(Arc::new(image));
        self.raise(CoreEvents {
            invalidate: true,
            image_changed: true,
            ..CoreEvents::default()
        });
    }

    fn memento(&self, with_canvas: bool, exclude: Option<AnnotationId>) -> Memento {
        Memento {
            annotations: self
                .annotations
                .iter()
                .filter(|a| Some(a.id) != exclude)
                .map(Annotation::clone_for_history)
                .collect(),
            canvas_size: self.canvas_size,
            canvas: if with_canvas {
                self.source.clone()
            } else {
                None
            },
            selected: self.selected,
            edit: false,
        }
    }

    /// Records the annotations as they are before one of them changes in place, unless
    /// the change goes on with the step recorded last (see [`History`]).
    pub fn record_edit(&mut self, key: EditKey) {
        let now = std::time::Instant::now();
        if !self.history.continues_edit(key, now) {
            let m = self.memento(false, None);
            self.history.add_edit(key, now, m);
        }
    }

    /// [`History::await_edit`].
    pub fn await_edit(&mut self, key: EditKey) {
        self.history.await_edit(key, std::time::Instant::now());
    }

    /// [`History::release_edit`].
    pub fn release_edit(&mut self) {
        self.history.release_edit();
    }

    /// [`History::close_edit`].
    pub fn close_edit(&mut self) {
        self.history.close_edit();
    }

    /// Puts back what the edit being made has changed, and leaves no step of it. False when
    /// it has not changed anything.
    pub fn cancel_edit(&mut self) -> bool {
        let Some(memento) = self.history.take_open_edit() else {
            return false;
        };
        self.restore_state(memento);
        true
    }

    /// `CreateCanvasMemento`.
    pub fn create_canvas_memento(&mut self) {
        let m = self.memento(true, None);
        self.history.add(m);
    }

    /// `CreateAnnotationsMemento`. Upstream skips it while the Crop tool is active
    /// (unless forced), for the crop annotation its core drew; the port's crop never
    /// enters the document, and the skip only lost the undo step of a picture, emoji or
    /// paste added with the Crop tool active.
    pub fn create_annotations_memento(&mut self, exclude: Option<AnnotationId>, _force: bool) {
        let m = self.memento(false, exclude);
        self.history.add(m);
    }

    /// `ApplyImageOperation`: record the canvas, replace the image, then either clear the
    /// annotations or transform them to follow the image.
    pub fn apply_image_operation(
        &mut self,
        operation: impl FnOnce(&RgbaImage) -> Option<RgbaImage>,
        clear_annotations: bool,
        transform: Option<&dyn Fn(&mut EditorCore)>,
    ) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        let Some(result) = operation(&source) else {
            return false;
        };
        if result.width() == 0 || result.height() == 0 {
            return false;
        }
        self.create_canvas_memento();
        self.set_source(Arc::new(result));
        if clear_annotations {
            self.clear_annotations_for_image_mutation();
        } else if let Some(transform) = transform {
            transform(self);
            self.raise(CoreEvents {
                annotations_restored: true,
                ..CoreEvents::default()
            });
        }
        self.refresh_spotlights();
        self.raise(CoreEvents {
            invalidate: true,
            image_changed: true,
            history_changed: true,
            ..CoreEvents::default()
        });
        true
    }

    /// `ApplyImageEffect`: what an effect made of the picture takes its place.
    ///
    /// Not upstream: what is drawn goes where the picture went. It stayed where it was, so
    /// a border or the frame of a window put every arrow beside its target and showed what
    /// a blur hid. An effect that changed nothing (a slider left at 0, no picture picked) is
    /// no step to undo, and neither is a dialog of the operations below left as it was.
    pub fn apply_image_effect(&mut self, made: RgbaImage, place: Place) -> bool {
        if place == Place::SAME && self.source.as_deref() == Some(&made) {
            return false;
        }
        let follow = move |core: &mut EditorCore| core.follow(place);
        let transform: Option<&dyn Fn(&mut EditorCore)> = match place {
            Place::SAME => None,
            _ => Some(&follow),
        };
        self.apply_image_operation(|_| Some(made), false, transform)
    }

    /// `annotations` where `place` puts what they are drawn on, a picture of this `size`.
    pub fn placed(
        annotations: Vec<Annotation>,
        place: Place,
        (w, h): (f32, f32),
    ) -> Vec<Annotation> {
        let mut core = EditorCore {
            annotations,
            ..EditorCore::default()
        };
        if place.turn != 0.0 {
            core.rotate_annotations_arbitrary(place.turn, w, h, w, h, false);
        }
        core.follow(place);
        core.annotations
    }

    fn follow(&mut self, place: Place) {
        let ((sx, sy), (dx, dy)) = (place.scale, place.by);
        if (sx, sy) != (1.0, 1.0) {
            self.scale_annotations(sx, sy);
        }
        self.transform_annotations(&|p| p.offset(dx, dy));
    }

    /// Resizes the image; a size past the pictures the app opens at all
    /// (`image_decode::fits`) is refused, as its memory would end the app.
    pub fn resize_image(&mut self, width: u32, height: u32) -> bool {
        if !modlight_core::image_decode::fits(width as u64, height as u64) {
            log::warn!("Modlight: the editor refused to resize the image to {width}x{height}");
            return false;
        }
        let Some(source) = &self.source else {
            return false;
        };
        if source.dimensions() == (width, height) {
            return false;
        }
        let sx = width as f32 / source.width() as f32;
        let sy = height as f32 / source.height() as f32;
        self.apply_image_operation(
            |img| Some(ops::resize(img, width, height)),
            false,
            Some(&move |core: &mut EditorCore| core.scale_annotations(sx, sy)),
        )
    }

    pub fn resize_canvas(
        &mut self,
        top: i32,
        right: i32,
        bottom: i32,
        left: i32,
        color: Color,
    ) -> bool {
        self.apply_image_operation(
            |img| {
                let made = ops::resize_canvas(img, left, top, right, bottom, color)?;
                // The colour also fills what a picture is see-through in.
                let same = (left, top) == (0, 0) && made == *img;
                (!same).then_some(made)
            },
            false,
            Some(&move |core: &mut EditorCore| {
                core.transform_annotations(&|p| Point::new(p.x + left as f32, p.y + top as f32))
            }),
        )
    }

    fn old_size(&self) -> (f32, f32) {
        self.source
            .as_ref()
            .map(|s| (s.width() as f32, s.height() as f32))
            .unwrap_or((0.0, 0.0))
    }

    pub fn rotate_90_clockwise(&mut self) -> bool {
        let (w, h) = self.old_size();
        self.apply_image_operation(
            |img| Some(ops::rotate_orthogonal(img, 90)),
            false,
            Some(&move |core: &mut EditorCore| core.rotate_annotations_orthogonal(90, w, h)),
        )
    }

    pub fn rotate_90_counter_clockwise(&mut self) -> bool {
        let (w, h) = self.old_size();
        self.apply_image_operation(
            |img| Some(ops::rotate_orthogonal(img, -90)),
            false,
            Some(&move |core: &mut EditorCore| core.rotate_annotations_orthogonal(270, w, h)),
        )
    }

    pub fn rotate_180(&mut self) -> bool {
        let (w, h) = self.old_size();
        self.apply_image_operation(
            |img| Some(ops::rotate_orthogonal(img, 180)),
            false,
            Some(&move |core: &mut EditorCore| core.rotate_annotations_orthogonal(180, w, h)),
        )
    }

    pub fn rotate_custom_angle(&mut self, angle: f32, auto_resize: bool) -> bool {
        let (w, h) = self.old_size();
        let Some(source) = self.source.clone().filter(|_| angle % 360.0 != 0.0) else {
            return false;
        };
        // A long scrolling capture turned by 45 degrees asks for gigabytes: refused, as a
        // resize to such a size is.
        let Some(rotated) = ops::rotate_custom(&source, angle, auto_resize) else {
            log::warn!("Modlight: the editor refused to turn the image by {angle} degrees");
            return false;
        };
        let (nw, nh) = (rotated.width() as f32, rotated.height() as f32);
        self.apply_image_operation(
            move |_| Some(rotated),
            false,
            Some(&move |core: &mut EditorCore| {
                core.rotate_annotations_arbitrary(angle, w, h, nw, nh, auto_resize)
            }),
        )
    }

    pub fn flip_horizontal(&mut self) -> bool {
        let (w, _) = self.old_size();
        self.apply_image_operation(
            |img| Some(ops::flip_horizontal(img)),
            false,
            Some(&move |core: &mut EditorCore| core.flip_annotations(true, false, w, 0.0)),
        )
    }

    pub fn flip_vertical(&mut self) -> bool {
        let (_, h) = self.old_size();
        self.apply_image_operation(
            |img| Some(ops::flip_vertical(img)),
            false,
            Some(&move |core: &mut EditorCore| core.flip_annotations(false, true, 0.0, h)),
        )
    }

    /// `FlattenImage`: the composite the view rendered replaces the image; the
    /// annotations are cleared.
    pub fn flatten_image(&mut self, composite: RgbaImage) -> bool {
        if self.annotations.is_empty() {
            return false;
        }
        self.apply_image_operation(move |_| Some(composite), true, None)
    }

    /// `AutoCrop(tolerance)`.
    pub fn auto_crop(&mut self, tolerance: i32) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        let top_left = *source.get_pixel(0, 0);
        // Not upstream, where a picture of one colour (or any at the greatest tolerance)
        // became one clear pixel: without an edge to find there is nothing to crop. Nor is
        // there when the content is all of it; upstream made a step of that.
        let found = ops::content_bounds(&source, top_left, tolerance);
        let whole = (0, 0, source.width() - 1, source.height() - 1);
        let Some((min_x, min_y, ..)) = found.filter(|bounds| *bounds != whole) else {
            return false;
        };
        let (min_x, min_y) = (min_x as f32, min_y as f32);
        self.apply_image_operation(
            move |img| Some(ops::auto_crop(img, top_left, tolerance)),
            false,
            Some(&move |core: &mut EditorCore| {
                core.transform_annotations(&|p| Point::new(p.x - min_x, p.y - min_y))
            }),
        )
    }

    fn transform_annotations(&mut self, f: &dyn Fn(Point) -> Point) {
        for a in &mut self.annotations {
            transform_points(a, f);
        }
    }

    fn scale_annotations(&mut self, sx: f32, sy: f32) {
        let scale = |p: Point| Point::new(p.x * sx, p.y * sy);
        for a in &mut self.annotations {
            let before = matches!(a.kind, Kind::Text(_)).then(|| a.clone());
            // How much the text's height grows: the box's own upright direction.
            let mut upright = sy;
            if is_turned(a) {
                // Its width and height do not lie along the image's: upstream scaled
                // them as if they did, so a blur turned with the image no longer
                // covered what it hid once the image was made narrower.
                let (sin, cos) = a.rotation.to_radians().sin_cos();
                upright = (sin * sx).hypot(cos * sy);
                let (kx, ky) = if matches!(a.kind, Kind::Effect(_)) {
                    covering_scale(a, &scale)
                } else {
                    ((cos * sx).hypot(sin * sy), upright)
                };
                reshape_turned(a, &scale, kx, ky);
            } else {
                transform_points(a, &scale);
            }
            a.stroke_width *= sx.min(sy);
            match &mut a.kind {
                Kind::Text(t) => t.font_size *= upright,
                // Upstream kept these two: in a picture made half as large a balloon's
                // text ran out of it and the steps covered twice as much.
                Kind::SpeechBalloon(b) => b.text.font_size *= upright,
                Kind::Number(n) => n.font_size *= sx.min(sy),
                // What these hide grows with the picture. At the strength they had
                // (upstream), text under a blur could be read again in a picture made
                // three times as large.
                Kind::Effect(e)
                    if matches!(e.effect, Some(EffectKind::Blur | EffectKind::Pixelate)) =>
                {
                    e.amount *= sx.max(sy).max(1.0);
                }
                _ => {}
            }
            // The space round a text does not scale: in a smaller picture its last word
            // no longer fitted and was cut off. The words start where they did.
            if let Some(before) = before {
                let turned = is_turned(a);
                model::fit_text(&before, a, turned);
                if !turned {
                    let (old, new) = (model::text_padding(&before), model::text_padding(a));
                    let (dx, dy) = (old * sx - new, old * sy - new);
                    a.start = Point::new(a.start.x + dx, a.start.y + dy);
                    a.end = Point::new(a.end.x + dx, a.end.y + dy);
                }
            }
        }
    }

    fn rotate_annotations_orthogonal(&mut self, angle: i32, old_w: f32, old_h: f32) {
        self.rotate_annotations(
            &|p| match angle {
                90 => Point::new(old_h - p.y, p.x),
                180 => Point::new(old_w - p.x, old_h - p.y),
                270 => Point::new(p.y, old_w - p.x),
                _ => p,
            },
            angle as f32,
        );
    }

    /// Turns every annotation with the image: `f` moves a point of the image, `angle` is
    /// the turn. A box drawn turned about its centre keeps its size, its centre goes
    /// where `f` puts it and it turns by `angle`. Upstream moved two corners of the box
    /// (which swaps its width and height at 90 degrees) and turned it as well, so a blur
    /// or a frame lay across what it covered and a picture shrank.
    fn rotate_annotations(&mut self, f: &dyn Fn(Point) -> Point, angle: f32) {
        for a in &mut self.annotations {
            if a.is_smart_eraser() {
                // Always drawn upright: its box goes on covering what it hid and its fill
                // turns. Upstream moved two corners (at 45 degrees most of what it hid
                // came out), kept the fill's direction and turned only its hit test.
                let corners = drawn_corners(a).map(f);
                a.start = corners.into_iter().reduce(Point::min).unwrap_or(a.start);
                a.end = corners.into_iter().reduce(Point::max).unwrap_or(a.end);
                model::turn_smart_eraser(a, angle);
                continue;
            }
            if let Kind::Spotlight(s) = &a.kind {
                // Drawn upright too: the box round what it lit. Of two corners (upstream) a
                // square one had no width left at 45 degrees, and everything was dark.
                let (b, (sin, cos)) = (a.bounds(), angle.to_radians().sin_cos());
                let half = |w: f32, h: f32| {
                    let (w, h) = (w.abs() / 2.0, h.abs() / 2.0);
                    if s.is_ellipse { w.hypot(h) } else { w + h }
                };
                let (w, h) = (
                    half(b.width() * cos, b.height() * sin),
                    half(b.width() * sin, b.height() * cos),
                );
                let c = f(b.center());
                (a.start, a.end) = (c.offset(-w, -h), c.offset(w, h));
                continue;
            }
            if turns_about_its_centre(a) {
                let c = a.bounds().center();
                let to = f(c);
                a.translate(to.x - c.x, to.y - c.y);
                a.rotation = normalize_angle(a.rotation + angle);
            } else {
                // Its points have turned. With an angle as well (upstream) the shadow of a
                // line was turned once more and its picture cut off where its box had been.
                transform_points(a, f);
            }
        }
    }

    fn rotate_annotations_arbitrary(
        &mut self,
        angle: f32,
        old_w: f32,
        old_h: f32,
        new_w: f32,
        new_h: f32,
        auto_resize: bool,
    ) {
        let rad = angle * std::f32::consts::PI / 180.0;
        let (sin, cos) = rad.sin_cos();
        let (cx, cy) = (old_w / 2.0, old_h / 2.0);
        let (tx, ty) = (new_w / 2.0, new_h / 2.0);
        self.rotate_annotations(
            &|p| {
                let nx = cx + (p.x - cx) * cos - (p.y - cy) * sin;
                let ny = cy + (p.x - cx) * sin + (p.y - cy) * cos;
                if auto_resize {
                    Point::new(nx - cx + tx, ny - cy + ty)
                } else {
                    Point::new(nx, ny)
                }
            },
            angle,
        );
    }

    fn flip_annotations(&mut self, flip_h: bool, flip_v: bool, width: f32, height: f32) {
        self.transform_annotations(&|p| {
            Point::new(
                if flip_h { width - p.x } else { p.x },
                if flip_v { height - p.y } else { p.y },
            )
        });
        for a in &mut self.annotations {
            model::flip_smart_eraser(a, flip_h, flip_v);
            if flip_h {
                a.rotation = 360.0 - a.rotation;
            }
            if flip_v {
                a.rotation = 360.0 - a.rotation;
            }
            a.rotation = normalize_angle(a.rotation);
        }
    }

    /// `CutOut(startPos, endPos, isVertical)`: removes a strip and joins the rest.
    pub fn cut_out(&mut self, start: i32, end: i32, vertical: bool) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        let (start, end) = if start > end {
            (end, start)
        } else {
            (start, end)
        };
        let limit = if vertical {
            source.width() as i32
        } else {
            source.height() as i32
        };
        if start < 0 || end > limit || start >= end {
            return false;
        }
        let cut = end - start;
        if limit - cut <= 0 {
            return false;
        }
        self.create_canvas_memento();
        let (w, h) = (source.width(), source.height());
        let result = if vertical {
            let new_w = w - cut as u32;
            let mut out = RgbaImage::new(new_w, h);
            for y in 0..h {
                for x in 0..new_w {
                    let sx = if (x as i32) < start {
                        x
                    } else {
                        x + cut as u32
                    };
                    out.put_pixel(x, y, *source.get_pixel(sx, y));
                }
            }
            out
        } else {
            let new_h = h - cut as u32;
            let mut out = RgbaImage::new(w, new_h);
            for y in 0..new_h {
                let sy = if (y as i32) < start {
                    y
                } else {
                    y + cut as u32
                };
                for x in 0..w {
                    out.put_pixel(x, y, *source.get_pixel(x, sy));
                }
            }
            out
        };
        self.set_source(Arc::new(result));
        if vertical {
            self.adjust_for_cut(start, cut, true);
        } else {
            self.adjust_for_cut(start, cut, false);
        }
        self.refresh_spotlights();
        self.raise(CoreEvents {
            invalidate: true,
            image_changed: true,
            annotations_restored: true,
            history_changed: true,
            ..CoreEvents::default()
        });
        true
    }

    /// `AdjustAnnotationsForVerticalCut` / `...HorizontalCut`.
    fn adjust_for_cut(&mut self, cut_start: i32, cut_size: i32, vertical: bool) {
        let cut_end = (cut_start + cut_size) as f32;
        let cut_start = cut_start as f32;
        let cut_size = cut_size as f32;
        let axis = |p: Point| if vertical { p.x } else { p.y };
        let with_axis = |p: Point, v: f32| {
            if vertical {
                Point::new(v, p.y)
            } else {
                Point::new(p.x, v)
            }
        };
        let mut index = self.annotations.len();
        while index > 0 {
            index -= 1;
            let bounds = drawn_bounds(&self.annotations[index]);
            let (lo, hi) = if vertical {
                (bounds.left, bounds.right)
            } else {
                (bounds.top, bounds.bottom)
            };
            if lo >= cut_start && hi <= cut_end {
                self.annotations.remove(index);
                continue;
            }
            let a = &mut self.annotations[index];
            // Where a coordinate goes: past the strip back by its size, inside it to the
            // seam, before it unchanged (upstream moved both ends of what lay across it).
            let shift = |v: f32| {
                if v >= cut_end {
                    v - cut_size
                } else if v > cut_start {
                    cut_start
                } else {
                    v
                }
            };
            let moved = |p: Point| with_axis(p, shift(axis(p)));
            let across = lo < cut_end && hi > cut_start;
            // Nothing is taken out of what has something in it: narrower by the strip, a
            // text lost its last words and a picture shrank.
            let whole = matches!(
                a.kind,
                Kind::Text(_)
                    | Kind::SpeechBalloon(_)
                    | Kind::Image { .. }
                    | Kind::Cursor { .. }
                    | Kind::Emoji { .. }
            );
            if turns_about_its_centre(a) && (whole || !across) {
                let by = shift(lo) - lo;
                let tail = drawn_tail(a);
                if by != 0.0 || tail.is_some_and(|t| moved(t) != t) {
                    let back = |p: Point| with_axis(p, axis(p) + by);
                    reshape_turned_to(a, &moved, back, 1.0, 1.0);
                }
                continue;
            }
            if is_turned(a) {
                let middle = (shift(lo) + shift(hi)) / 2.0;
                let centre = |p: Point| with_axis(p, middle);
                let left = (shift(hi) - shift(lo)) / (hi - lo).max(f32::EPSILON);
                let quarter = (a.rotation % 180.0 - 90.0).abs() < 0.01;
                if quarter {
                    // Its width lies along the image's height.
                    let (kx, ky) = if vertical { (1.0, left) } else { (left, 1.0) };
                    reshape_turned_to(a, &moved, centre, kx, ky);
                } else if hi <= cut_end {
                    // It ends inside the strip: what is left of it is where it was.
                } else if matches!(a.kind, Kind::Effect(_)) {
                    // No turned box has the shape that is left: one that covers it.
                    let (sin, cos) = a.rotation.to_radians().sin_cos();
                    let b = a.bounds();
                    let (along, across) = if vertical { (cos, sin) } else { (sin, cos) };
                    let grown = |size: f32, part: f32| {
                        (size + (cut_size * part).abs()) / size.max(f32::EPSILON)
                    };
                    let (kx, ky) = (grown(b.width(), along), grown(b.height(), across));
                    let back = |p: Point| with_axis(p, axis(p) - cut_size / 2.0);
                    reshape_turned_to(a, &moved, back, kx, ky);
                } else {
                    reshape_turned_to(a, &moved, centre, 1.0, 1.0);
                }
                continue;
            }
            (a.start, a.end) = (moved(a.start), moved(a.end));
            match &mut a.kind {
                Kind::Freehand { points, .. } => {
                    for p in points.iter_mut() {
                        *p = moved(*p);
                    }
                }
                Kind::Number(n) if n.tail_initialized => n.tail_point = moved(n.tail_point),
                Kind::Line { curve, .. } | Kind::Arrow { curve, .. } if curve.activated => {
                    curve.point = moved(curve.point);
                }
                _ => {}
            }
        }
    }

    /// `Crop(bounds)`.
    pub fn crop(&mut self, bounds: Rect) -> bool {
        let Some(source) = self.source.clone() else {
            return false;
        };
        let x = bounds.left.max(0.0) as i32;
        let y = bounds.top.max(0.0) as i32;
        // The part of the area left of or above the image is not in the picture.
        let visible_w = bounds.width() - (-bounds.left).max(0.0);
        let visible_h = bounds.height() - (-bounds.top).max(0.0);
        let width = ((source.width() as i32 - x) as f32).min(visible_w) as i32;
        let height = ((source.height() as i32 - y) as f32).min(visible_h) as i32;
        if width <= 0 || height <= 0 {
            return false;
        }
        if x == 0 && y == 0 && width == source.width() as i32 && height == source.height() as i32 {
            return false;
        }
        self.create_canvas_memento();
        let cropped =
            image::imageops::crop_imm(&*source, x as u32, y as u32, width as u32, height as u32)
                .to_image();
        let (xf, yf, wf, hf) = (x as f32, y as f32, width as f32, height as f32);
        let mut index = self.annotations.len();
        while index > 0 {
            index -= 1;
            if matches!(self.annotations[index].kind, Kind::Crop) {
                continue;
            }
            let b = drawn_bounds(&self.annotations[index]);
            if b.right < xf || b.left > xf + wf || b.bottom < yf || b.top > yf + hf {
                self.annotations.remove(index);
                continue;
            }
            let a = &mut self.annotations[index];
            // The balloon's tail before the body moves (a default tail follows the body).
            let balloon_tail =
                matches!(a.kind, Kind::SpeechBalloon(_)).then(|| balloon_effective_tail_point(a));
            a.start = a.start.offset(-xf, -yf);
            a.end = a.end.offset(-xf, -yf);
            match &mut a.kind {
                Kind::Freehand { points, .. } => {
                    for p in points.iter_mut() {
                        *p = p.offset(-xf, -yf);
                    }
                }
                Kind::Line { curve, .. } | Kind::Arrow { curve, .. } if curve.activated => {
                    curve.point = curve.point.offset(-xf, -yf);
                }
                _ => {}
            }
            if let Some(t) = balloon_tail {
                set_balloon_tail(a, t.offset(-xf, -yf));
            } else if let Kind::Number(n) = &a.kind
                && n.tail_initialized
            {
                let t = n.tail_point;
                set_number_tail(a, t.offset(-xf, -yf));
            }
        }
        self.set_source(Arc::new(cropped));
        self.refresh_spotlights();
        self.raise(CoreEvents {
            invalidate: true,
            image_changed: true,
            annotations_restored: true,
            history_changed: true,
            ..CoreEvents::default()
        });
        true
    }

    /// `ClearAll(resetHistory)`.
    pub fn clear_all(&mut self, reset_history: bool) {
        if !reset_history {
            self.create_annotations_memento(None, true);
        }
        self.annotations.clear();
        if reset_history {
            self.history.clear();
        }
        self.selected = None;
        self.raise(CoreEvents {
            invalidate: true,
            history_changed: true,
            ..CoreEvents::default()
        });
    }

    fn clear_annotations_for_image_mutation(&mut self) {
        if self.annotations.is_empty() {
            return;
        }
        self.annotations.clear();
        self.selected = None;
        self.raise(CoreEvents {
            annotations_restored: true,
            ..CoreEvents::default()
        });
    }

    /// Spotlights cover the whole canvas (`RefreshAnnotationsForCurrentImage`). Effect
    /// bitmaps are regenerated by the view, which owns the effect caches.
    fn refresh_spotlights(&mut self) {
        let size = self.canvas_size;
        for a in &mut self.annotations {
            if let Kind::Spotlight(s) = &mut a.kind {
                s.canvas_size = size;
            }
        }
    }

    pub fn select(&mut self, id: Option<AnnotationId>) {
        self.selected = id;
        self.raise(CoreEvents {
            invalidate: true,
            ..CoreEvents::default()
        });
    }

    /// `DeleteSelected`.
    pub fn delete_selected(&mut self) {
        if let Some(id) = self.selected {
            self.remove_annotation(id);
        }
    }

    fn reorder(&mut self, f: impl FnOnce(&mut Vec<Annotation>, usize) -> bool) {
        let Some(id) = self.selected else {
            return;
        };
        let Some(index) = self.index_of(id) else {
            return;
        };
        // The memento is only made when the order actually changes.
        let snapshot = self.memento(false, None);
        if f(&mut self.annotations, index) {
            self.history.add(snapshot);
            self.raise(CoreEvents {
                order_changed: true,
                history_changed: true,
                invalidate: true,
                ..CoreEvents::default()
            });
        }
    }

    pub fn bring_to_front(&mut self) {
        self.reorder(|list, i| {
            if i == list.len() - 1 {
                return false;
            }
            let a = list.remove(i);
            list.push(a);
            true
        });
    }

    pub fn send_to_back(&mut self) {
        self.reorder(|list, i| {
            if i == 0 {
                return false;
            }
            let a = list.remove(i);
            list.insert(0, a);
            true
        });
    }

    pub fn bring_forward(&mut self) {
        self.reorder(|list, i| {
            if i == list.len() - 1 {
                return false;
            }
            let a = list.remove(i);
            list.insert(i + 1, a);
            true
        });
    }

    pub fn send_backward(&mut self) {
        self.reorder(|list, i| {
            if i == 0 {
                return false;
            }
            let a = list.remove(i);
            list.insert(i - 1, a);
            true
        });
    }

    /// `RemoveAnnotation`: records the state first; removing a step renumbers the later
    /// steps.
    pub fn remove_annotation(&mut self, id: AnnotationId) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        self.create_annotations_memento(None, false);
        let mut renumbered = false;
        if let Kind::Number(n) = &self.annotations[index].kind {
            let deleted = n.number;
            for a in &mut self.annotations {
                if let Kind::Number(other) = &mut a.kind
                    && other.number > deleted
                {
                    other.number -= 1;
                }
            }
            renumbered = true;
        }
        self.annotations.remove(index);
        if self.selected == Some(id) {
            self.selected = None;
        }
        self.raise(CoreEvents {
            history_changed: true,
            invalidate: true,
            annotations_restored: renumbered,
            ..CoreEvents::default()
        });
    }

    /// `AddAnnotation`: records the state before adding.
    pub fn add_annotation(&mut self, annotation: Annotation) {
        let index = self.annotations.len();
        self.insert_annotation(index, annotation);
    }

    /// `AddAnnotation` at a position in the list. The view inserts highlights below the
    /// first non-effect annotation, where upstream's canvas puts their visuals.
    pub fn insert_annotation(&mut self, index: usize, annotation: Annotation) {
        self.insert_annotations(index, vec![annotation]);
    }

    /// One that came with the step before it (a picture the canvas was made larger for):
    /// undone and redone together.
    pub fn add_to_last_step(&mut self, annotation: Annotation) {
        self.annotations.push(annotation);
        self.raise(CoreEvents {
            history_changed: true,
            invalidate: true,
            ..CoreEvents::default()
        });
    }

    /// Several of them in one step.
    pub fn insert_annotations(&mut self, index: usize, annotations: Vec<Annotation>) {
        self.create_annotations_memento(None, false);
        let index = index.min(self.annotations.len());
        self.annotations.splice(index..index, annotations);
        self.raise(CoreEvents {
            history_changed: true,
            invalidate: true,
            ..CoreEvents::default()
        });
    }

    pub fn undo(&mut self) {
        let Some(memento) = self.history.pop_undo() else {
            return;
        };
        let mut current = self.memento(memento.canvas.is_some(), None);
        current.edit = memento.edit;
        self.history.push_redo(current);
        self.restore_state(memento);
        self.raise(CoreEvents {
            history_changed: true,
            ..CoreEvents::default()
        });
    }

    pub fn redo(&mut self) {
        let Some(memento) = self.history.pop_redo() else {
            return;
        };
        let mut current = self.memento(memento.canvas.is_some(), None);
        current.edit = memento.edit;
        self.history.push_undo_raw(current);
        self.restore_state(memento);
        self.raise(CoreEvents {
            history_changed: true,
            ..CoreEvents::default()
        });
    }

    /// `RestoreState`.
    fn restore_state(&mut self, memento: Memento) {
        self.annotations = memento.annotations;
        if let Some(canvas) = memento.canvas {
            self.canvas_size = memento.canvas_size;
            self.source = Some(canvas);
            self.generation += 1;
            self.raise(CoreEvents {
                image_changed: true,
                ..CoreEvents::default()
            });
        }
        self.selected = memento
            .selected
            .filter(|id| self.annotations.iter().any(|a| a.id == *id));
        self.raise(CoreEvents {
            invalidate: true,
            annotations_restored: true,
            ..CoreEvents::default()
        });
    }

    /// `GetSnapshot` of the core: the source image only.
    pub fn snapshot(&self) -> Option<RgbaImage> {
        self.source.as_deref().cloned()
    }

    /// `SampleCanvasColor`: `#RRGGBB` of the source at a point (out of range samples 0,0).
    pub fn sample_canvas_color(&self, point: Point) -> Option<String> {
        let source = self.source.as_ref()?;
        let mut x = point.x.round() as i64;
        let mut y = point.y.round() as i64;
        if x < 0 || y < 0 || x >= source.width() as i64 || y >= source.height() as i64 {
            x = 0;
            y = 0;
        }
        let p = source.get_pixel(x as u32, y as u32).0;
        Some(Color::rgba(p[0], p[1], p[2], p[3]).to_hex_rgb())
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgba<u8>> {
        self.source
            .as_ref()
            .filter(|s| x < s.width() && y < s.height())
            .map(|s| *s.get_pixel(x, y))
    }

    /// Mutating access used by the view for annotations it edits in place.
    pub fn with_annotation(&mut self, id: AnnotationId, f: impl FnOnce(&mut Annotation)) {
        if let Some(a) = self.annotation_mut(id) {
            f(a);
            self.raise(CoreEvents {
                invalidate: true,
                ..CoreEvents::default()
            });
        }
    }
}

/// Moves every point of an annotation through `f` (an image operation's mapping).
fn transform_points(a: &mut Annotation, f: &dyn Fn(Point) -> Point) {
    // `SetTailPoint(transform(GetEffectiveTailPoint()))`, with the tail taken before the
    // body moves: a default tail follows the body, so taking it after (upstream's order)
    // would move it twice.
    let balloon_tail =
        matches!(a.kind, Kind::SpeechBalloon(_)).then(|| balloon_effective_tail_point(a));
    a.start = f(a.start);
    a.end = f(a.end);
    match &mut a.kind {
        Kind::Freehand { points, .. } => {
            for p in points.iter_mut() {
                *p = f(*p);
            }
        }
        Kind::Number(n) if n.tail_initialized => {
            n.tail_point = f(n.tail_point);
        }
        // A bent line keeps its shape (upstream left the curve point behind).
        Kind::Line { curve, .. } | Kind::Arrow { curve, .. } if curve.activated => {
            curve.point = f(curve.point);
        }
        _ => {}
    }
    if let Some(tail) = balloon_tail {
        set_balloon_tail(a, f(tail));
    }
}

/// The annotations drawn as a box turned by `rotation` about its centre (their visuals'
/// `RotateTransform`): a turn of the image moves them whole.
fn turns_about_its_centre(a: &Annotation) -> bool {
    matches!(
        a.kind,
        Kind::Rectangle { .. }
            | Kind::Ellipse { .. }
            | Kind::Text(_)
            | Kind::SpeechBalloon(_)
            | Kind::Image { .. }
            | Kind::Cursor { .. }
            | Kind::Emoji { .. }
            | Kind::Effect(_)
    )
}

/// Drawn at an angle, so that its `bounds` are not where it is on the image.
fn is_turned(a: &Annotation) -> bool {
    turns_about_its_centre(a) && a.rotation != 0.0
}

/// The corners of an annotation as drawn, turned about its centre.
fn drawn_corners(a: &Annotation) -> [Point; 4] {
    let b = a.bounds();
    let angle = if turns_about_its_centre(a) {
        a.rotation
    } else {
        0.0
    };
    [
        Point::new(b.left, b.top),
        Point::new(b.right, b.top),
        Point::new(b.left, b.bottom),
        Point::new(b.right, b.bottom),
    ]
    .map(|p| p.rotate_around(b.center(), angle))
}

/// The part of the image an annotation lies on. Its `bounds` leave the turn out, so
/// after Rotate 90 they lie across what is drawn: a crop judged by them (upstream)
/// removed a blur that was still in the picture and showed what it hid.
fn drawn_bounds(a: &Annotation) -> Rect {
    if !is_turned(a) {
        return a.bounds();
    }
    let corners = drawn_corners(a);
    let mut r = Rect::new(corners[0].x, corners[0].y, corners[0].x, corners[0].y);
    for p in corners {
        r.left = r.left.min(p.x);
        r.top = r.top.min(p.y);
        r.right = r.right.max(p.x);
        r.bottom = r.bottom.max(p.y);
    }
    r
}

/// How much a turned box has to grow, along its own width and height, to cover its
/// drawn corners once `f` has moved them.
fn covering_scale(a: &Annotation, f: &dyn Fn(Point) -> Point) -> (f32, f32) {
    let b = a.bounds();
    let centre = f(b.center());
    let (mut w, mut h) = (0.0f32, 0.0f32);
    for corner in drawn_corners(a) {
        let p = f(corner).rotate_around(centre, -a.rotation);
        w = w.max((p.x - centre.x).abs() * 2.0);
        h = h.max((p.y - centre.y).abs() * 2.0);
    }
    (
        w / b.width().max(f32::EPSILON),
        h / b.height().max(f32::EPSILON),
    )
}

/// Where a balloon's tail is drawn, turned as the body is.
fn drawn_tail(a: &Annotation) -> Option<Point> {
    matches!(a.kind, Kind::SpeechBalloon(_))
        .then(|| balloon_effective_tail_point(a).rotate_around(a.bounds().center(), a.rotation))
}

/// Moves a turned box as `f` moves the image, its width and height scaled by `kx` and
/// `ky`; its angle stays.
fn reshape_turned(a: &mut Annotation, f: &dyn Fn(Point) -> Point, kx: f32, ky: f32) {
    reshape_turned_to(a, f, f, kx, ky);
}

/// The same, with the box's centre moved by a function of its own.
fn reshape_turned_to(
    a: &mut Annotation,
    f: &dyn Fn(Point) -> Point,
    centre: impl Fn(Point) -> Point,
    kx: f32,
    ky: f32,
) {
    let old = a.bounds().center();
    let new = centre(old);
    let tail = drawn_tail(a);
    let place = |p: Point| Point::new(new.x + (p.x - old.x) * kx, new.y + (p.y - old.y) * ky);
    a.start = place(a.start);
    a.end = place(a.end);
    if let Some(tail) = tail {
        let new = a.bounds().center();
        set_balloon_tail(a, f(tail).rotate_around(new, -a.rotation));
    }
}

fn normalize_angle(mut angle: f32) -> f32 {
    while angle >= 360.0 {
        angle -= 360.0;
    }
    while angle < 0.0 {
        angle += 360.0;
    }
    angle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core_with(width: u32, height: u32) -> EditorCore {
        let mut core = EditorCore::new();
        core.load_image(RgbaImage::from_pixel(
            width,
            height,
            Rgba([255, 255, 255, 255]),
        ));
        core.active_tool = EditorTool::Rectangle;
        core
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Annotation {
        let mut r = Annotation::rectangle();
        r.start = Point::new(x, y);
        r.end = Point::new(x + w, y + h);
        r
    }

    #[test]
    fn add_undo_redo_follow_the_memento_rules() {
        let mut core = core_with(100, 100);
        let a = rect(10.0, 10.0, 20.0, 20.0);
        let a_id = a.id;
        core.add_annotation(a);
        core.add_annotation(rect(50.0, 50.0, 10.0, 10.0));
        assert_eq!(core.annotations().len(), 2);
        // A move is not recorded on its own: undoing the second add goes back to the
        // copies taken when it was added, so the move is undone with it.
        core.with_annotation(a_id, |a| a.translate(5.0, 0.0));
        core.undo();
        assert_eq!(core.annotations().len(), 1);
        assert_eq!(core.annotations()[0].start.x, 10.0);
        core.undo();
        assert!(core.annotations().is_empty());
        assert!(!core.can_undo());
        core.redo();
        assert_eq!(core.annotations().len(), 1);
        core.redo();
        assert_eq!(core.annotations().len(), 2);
        assert_eq!(core.annotations()[0].start.x, 15.0);
        assert!(!core.can_redo());
    }

    #[test]
    fn removing_a_step_renumbers_the_later_ones() {
        let mut core = core_with(100, 100);
        let mut ids = Vec::new();
        for n in 1..=3 {
            let mut s = Annotation::number();
            if let Kind::Number(d) = &mut s.kind {
                d.number = n;
            }
            ids.push(s.id);
            core.add_annotation(s);
        }
        core.remove_annotation(ids[0]);
        let numbers: Vec<i32> = core
            .annotations()
            .iter()
            .map(|a| match &a.kind {
                Kind::Number(n) => n.number,
                _ => 0,
            })
            .collect();
        assert_eq!(numbers, vec![1, 2]);
        core.undo();
        assert_eq!(core.annotations().len(), 3);
    }

    #[test]
    fn crop_moves_and_drops_annotations_and_undo_restores_the_image() {
        let mut core = core_with(200, 100);
        core.add_annotation(rect(60.0, 20.0, 10.0, 10.0));
        core.add_annotation(rect(150.0, 80.0, 10.0, 10.0));
        assert!(core.crop(Rect::new(50.0, 10.0, 120.0, 60.0)));
        assert_eq!(core.source().unwrap().dimensions(), (70, 50));
        assert_eq!(core.annotations().len(), 1);
        assert_eq!(core.annotations()[0].start, Point::new(10.0, 10.0));
        core.undo();
        assert_eq!(core.source().unwrap().dimensions(), (200, 100));
        assert_eq!(core.annotations().len(), 2);
        core.redo();
        assert_eq!(core.source().unwrap().dimensions(), (70, 50));
    }

    /// A crop area that starts left of or above the image (a Shift-square quick crop
    /// dragged towards the corner) crops what it covers of the image; upstream kept the
    /// area's full size from the edge and took pixels the area never covered.
    #[test]
    fn a_crop_area_over_the_edge_crops_what_it_covers() {
        let mut core = core_with(200, 100);
        core.add_annotation(rect(60.0, 20.0, 10.0, 10.0));
        assert!(core.crop(Rect::new(-20.0, -10.0, 80.0, 60.0)));
        assert_eq!(core.source().unwrap().dimensions(), (80, 60));
        assert_eq!(core.annotations()[0].start, Point::new(60.0, 20.0));
    }

    #[test]
    fn full_image_crop_is_refused() {
        let mut core = core_with(50, 50);
        assert!(!core.crop(Rect::new(0.0, 0.0, 50.0, 50.0)));
        assert!(!core.can_undo());
    }

    #[test]
    fn vertical_cut_out_shifts_annotations_on_the_right() {
        let mut core = core_with(100, 40);
        core.add_annotation(rect(70.0, 5.0, 10.0, 10.0));
        core.add_annotation(rect(32.0, 5.0, 5.0, 5.0));
        assert!(core.cut_out(30, 50, true));
        assert_eq!(core.source().unwrap().dimensions(), (80, 40));
        assert_eq!(core.annotations().len(), 1);
        assert_eq!(core.annotations()[0].start.x, 50.0);
    }

    /// The corners of an annotation as drawn (turned about its centre), as a box.
    fn drawn_box(a: &Annotation) -> Rect {
        let b = a.bounds();
        let corners = [
            Point::new(b.left, b.top),
            Point::new(b.right, b.top),
            Point::new(b.left, b.bottom),
            Point::new(b.right, b.bottom),
        ]
        .map(|p| p.rotate_around(b.center(), a.rotation));
        let r = |v: f32| (v * 100.0).round() / 100.0;
        Rect::new(
            r(corners.iter().map(|p| p.x).fold(f32::MAX, f32::min)),
            r(corners.iter().map(|p| p.y).fold(f32::MAX, f32::min)),
            r(corners.iter().map(|p| p.x).fold(f32::MIN, f32::max)),
            r(corners.iter().map(|p| p.y).fold(f32::MIN, f32::max)),
        )
    }

    /// A box turns with the image as a whole: same size, turned by the angle, over the
    /// pixels it covered. Upstream moved two of its corners (swapping its width and
    /// height) and then turned it too, so it lay across what it covered.
    #[test]
    fn rotation_moves_annotations_with_the_image() {
        let mut core = core_with(100, 50);
        core.add_annotation(rect(10.0, 5.0, 20.0, 10.0));
        assert!(core.rotate_90_clockwise());
        assert_eq!(core.source().unwrap().dimensions(), (50, 100));
        let a = &core.annotations()[0];
        assert_eq!(a.rotation, 90.0);
        assert_eq!((a.bounds().width(), a.bounds().height()), (20.0, 10.0));
        // x 10..30, y 5..15 of the old image is x 35..45, y 10..30 of the turned one.
        assert_eq!(drawn_box(a), Rect::new(35.0, 10.0, 45.0, 30.0));

        let mut core = core_with(100, 50);
        core.add_annotation(rect(10.0, 5.0, 20.0, 10.0));
        assert!(core.rotate_90_counter_clockwise());
        assert_eq!(
            drawn_box(&core.annotations()[0]),
            Rect::new(5.0, 70.0, 15.0, 90.0)
        );
    }

    #[test]
    fn z_order_changes_are_undoable() {
        let mut core = core_with(100, 100);
        let a = rect(0.0, 0.0, 5.0, 5.0);
        let a_id = a.id;
        core.add_annotation(a);
        core.add_annotation(rect(10.0, 0.0, 5.0, 5.0));
        core.select(Some(a_id));
        core.bring_to_front();
        assert_eq!(core.annotations()[1].id, a_id);
        core.undo();
        assert_eq!(core.annotations()[0].id, a_id);
        assert_eq!(core.selected(), Some(a_id));
    }

    fn balloon(x: f32, y: f32, w: f32, h: f32) -> Annotation {
        let mut b = Annotation::speech_balloon();
        b.start = Point::new(x, y);
        b.end = Point::new(x + w, y + h);
        b
    }

    /// A balloon whose tail was never dragged has its default tail under the body (as
    /// every balloon drawn large enough has); the image operations move that tail once,
    /// with the body, instead of moving the body and then the new default again.
    #[test]
    fn a_default_balloon_tail_moves_once_with_the_image() {
        // Where the tail's tip is drawn (the balloon turned about its centre).
        let tail = |core: &EditorCore| {
            let a = &core.annotations()[0];
            let p = balloon_effective_tail_point(a).rotate_around(a.bounds().center(), a.rotation);
            Point::new((p.x * 100.0).round() / 100.0, (p.y * 100.0).round() / 100.0)
        };
        // The default tail of a 200 x 100 balloon at (100, 100) is (200, 230).
        let mut core = core_with(400, 300);
        core.add_annotation(balloon(100.0, 100.0, 200.0, 100.0));
        assert!(core.crop(Rect::new(50.0, 50.0, 350.0, 250.0)));
        assert_eq!(tail(&core), Point::new(150.0, 180.0));

        let mut core = core_with(400, 300);
        core.add_annotation(balloon(100.0, 100.0, 200.0, 100.0));
        assert!(core.rotate_90_clockwise());
        assert_eq!(tail(&core), Point::new(70.0, 200.0));

        let mut core = core_with(400, 300);
        core.add_annotation(balloon(100.0, 100.0, 200.0, 100.0));
        assert!(core.flip_vertical());
        assert_eq!(tail(&core), Point::new(200.0, 70.0));

        let mut core = core_with(400, 300);
        core.add_annotation(balloon(100.0, 100.0, 200.0, 100.0));
        assert!(core.cut_out(20, 40, false));
        assert_eq!(tail(&core), Point::new(200.0, 210.0));
    }

    fn curved_line() -> Annotation {
        let mut l = Annotation::line();
        l.start = Point::new(10.0, 100.0);
        l.end = Point::new(200.0, 100.0);
        crate::model::set_curve_point(&mut l, Point::new(105.0, 150.0));
        l
    }

    /// A line or arrow bent by its middle handle keeps its shape: the curve point moves
    /// with the image like the end points.
    #[test]
    fn a_curved_line_keeps_its_shape_through_image_operations() {
        let curve = |core: &EditorCore| core.annotations()[0].curve().unwrap().point;
        let mut core = core_with(400, 300);
        core.add_annotation(curved_line());
        assert!(core.crop(Rect::new(5.0, 5.0, 305.0, 205.0)));
        assert_eq!(curve(&core), Point::new(100.0, 145.0));

        let mut core = core_with(400, 300);
        core.add_annotation(curved_line());
        assert!(core.rotate_90_clockwise());
        assert_eq!(curve(&core), Point::new(150.0, 105.0));

        let mut core = core_with(400, 300);
        core.add_annotation(curved_line());
        assert!(core.resize_image(200, 150));
        assert_eq!(curve(&core), Point::new(52.5, 75.0));

        let mut core = core_with(400, 300);
        core.add_annotation(curved_line());
        assert!(core.cut_out(50, 70, true));
        let a = &core.annotations()[0];
        assert_eq!((a.start.x, a.end.x), (10.0, 180.0));
        assert_eq!(curve(&core), Point::new(85.0, 150.0));
    }

    /// An annotation across the removed strip keeps the part before the strip where it
    /// was and loses the strip's width; upstream moved its whole body back by the width.
    #[test]
    fn a_cut_through_an_annotation_shortens_it() {
        let mut core = core_with(100, 100);
        core.add_annotation(rect(20.0, 5.0, 60.0, 10.0));
        assert!(core.cut_out(30, 50, true));
        let a = &core.annotations()[0];
        assert_eq!((a.start.x, a.end.x), (20.0, 60.0));

        let mut core = core_with(100, 100);
        core.add_annotation(rect(5.0, 20.0, 10.0, 60.0));
        assert!(core.cut_out(30, 50, false));
        let a = &core.annotations()[0];
        assert_eq!((a.start.y, a.end.y), (20.0, 60.0));

        // One that ends inside the strip ends at the seam; it stood out over what is behind
        // it by the part of the strip it had been on.
        let mut core = core_with(100, 100);
        core.add_annotation(rect(20.0, 5.0, 25.0, 10.0));
        assert!(core.cut_out(30, 50, true));
        let a = &core.annotations()[0];
        assert_eq!((a.start.x, a.end.x), (20.0, 30.0));

        // Drawn right to left, with an end inside the strip.
        let mut core = core_with(100, 100);
        let mut r = Annotation::rectangle();
        r.start = Point::new(80.0, 5.0);
        r.end = Point::new(40.0, 15.0);
        core.add_annotation(r);
        assert!(core.cut_out(30, 50, true));
        let a = &core.annotations()[0];
        assert_eq!((a.start.x, a.end.x), (60.0, 30.0));
    }

    #[test]
    fn additions_with_the_crop_tool_active_are_recorded() {
        let mut core = core_with(10, 10);
        core.active_tool = EditorTool::Crop;
        core.add_annotation(rect(0.0, 0.0, 2.0, 2.0));
        assert!(core.can_undo());
    }

    fn blur(x: f32, y: f32, w: f32, h: f32) -> Annotation {
        let mut b = Annotation::effect(crate::model::EffectKind::Pixelate);
        b.start = Point::new(x, y);
        b.end = Point::new(x + w, y + h);
        b
    }

    /// A blur over a line of text, turned with the image, stays over the text through
    /// a crop, a cut and a resize. Judged by its box before the turn, it was removed
    /// or shrunk and what it hid was in the picture that was sent.
    #[test]
    fn a_blur_turned_with_the_image_still_covers_what_it_hid() {
        let turned = |w, h| {
            let mut core = core_with(w, h);
            core.add_annotation(blur(100.0, 190.0, 200.0, 20.0));
            assert!(core.rotate_90_clockwise());
            core
        };
        // Drawn over x 190..210, y 100..300 of the turned image.
        let mut core = turned(400, 400);
        assert!(core.crop(Rect::new(0.0, 0.0, 400.0, 150.0)));
        assert_eq!(
            drawn_box(&core.annotations()[0]),
            Rect::new(190.0, 100.0, 210.0, 300.0)
        );
        // Outside the crop it goes, though its box before the turn is inside.
        let mut core = turned(400, 400);
        assert!(core.crop(Rect::new(100.0, 0.0, 180.0, 400.0)));
        assert!(core.annotations().is_empty());

        let mut core = turned(400, 400);
        assert!(core.cut_out(180, 220, false));
        assert_eq!(
            drawn_box(&core.annotations()[0]),
            Rect::new(190.0, 100.0, 210.0, 260.0)
        );
        let mut core = turned(400, 400);
        assert!(core.cut_out(50, 100, true));
        assert_eq!(
            drawn_box(&core.annotations()[0]),
            Rect::new(140.0, 100.0, 160.0, 300.0)
        );

        let mut core = turned(400, 400);
        assert!(core.resize_image(200, 400));
        assert_eq!(
            drawn_box(&core.annotations()[0]),
            Rect::new(95.0, 100.0, 105.0, 300.0)
        );
    }

    /// Rows of colour with a red note to hide, and the picture as it is exported once a
    /// smart eraser covers the note (it stretches the left edge over it).
    fn erased_note() -> EditorCore {
        let mut core = EditorCore::new();
        core.load_image(RgbaImage::from_fn(120, 80, |x, y| {
            if (40..80).contains(&x) && (30..40).contains(&y) {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([10, (y * 3) as u8, 200, 255])
            }
        }));
        let mut a = Annotation::smart_eraser();
        a.start = Point::new(30.0, 25.0);
        a.end = Point::new(90.0, 45.0);
        model::configure_smart_eraser(&mut a, core.source().unwrap());
        core.add_annotation(a);
        core
    }

    fn exported(core: &EditorCore) -> RgbaImage {
        crate::frame::snapshot(
            &crate::frame::BackgroundState::default(),
            core.source().unwrap(),
            core.annotations(),
            None,
        )
    }

    /// Turning or mirroring the picture takes a smart eraser's patch along exactly. Its
    /// stripes kept their direction and stood across the picture's.
    #[test]
    fn a_smart_eraser_turns_with_the_image() {
        type Turn = fn(&mut EditorCore) -> bool;
        type Expected = fn(&RgbaImage) -> RgbaImage;
        let before = exported(&erased_note());
        assert!(before.pixels().all(|p| p.0[0] == 10), "the note is hidden");
        let cases: [(Turn, Expected); 5] = [
            (EditorCore::rotate_90_clockwise, |i| {
                ops::rotate_orthogonal(i, 90)
            }),
            (EditorCore::rotate_90_counter_clockwise, |i| {
                ops::rotate_orthogonal(i, -90)
            }),
            (EditorCore::rotate_180, |i| ops::rotate_orthogonal(i, 180)),
            (EditorCore::flip_horizontal, ops::flip_horizontal),
            (EditorCore::flip_vertical, ops::flip_vertical),
        ];
        for (i, (turn, expected)) in cases.iter().enumerate() {
            // Once from the stripes as drawn, once more from them turned.
            let mut core = erased_note();
            assert!(turn(&mut core));
            assert!(exported(&core) == expected(&before), "case {i}");
            assert!(turn(&mut core));
            assert!(
                exported(&core) == expected(&expected(&before)),
                "case {i} twice"
            );
            assert_eq!(core.annotations()[0].rotation, 0.0);
        }
    }

    /// At any other angle nothing of what it hid comes out from under it.
    #[test]
    fn a_smart_eraser_goes_on_hiding_at_an_angle() {
        for angle in [10.0, 45.0, 100.0, -30.0] {
            let mut core = erased_note();
            assert!(core.rotate_custom_angle(angle, true));
            let note = exported(&core)
                .pixels()
                .filter(|p| p.0[0] > 60 && p.0[3] > 200)
                .count();
            assert_eq!(note, 0, "{angle} degrees");
        }
    }

    /// A resized picture has the same look: the text of a balloon and the steps change
    /// with it as plain text does, and what a blur hides stays as hard to read.
    #[test]
    fn annotations_keep_their_look_in_a_resized_picture() {
        let resized = |w, h| {
            let mut core = core_with(400, 400);
            for mut a in [
                Annotation::text(),
                Annotation::speech_balloon(),
                Annotation::number(),
                Annotation::effect(EffectKind::Blur),
                Annotation::effect(EffectKind::Magnify),
            ] {
                a.start = Point::new(100.0, 100.0);
                a.end = Point::new(200.0, 160.0);
                core.add_annotation(a);
            }
            let sizes = |core: &EditorCore| -> Vec<f32> {
                let size = |a: &Annotation| match &a.kind {
                    Kind::Text(t) => t.font_size,
                    Kind::SpeechBalloon(b) => b.text.font_size,
                    Kind::Number(n) => n.font_size,
                    Kind::Effect(e) => e.amount,
                    _ => unreachable!(),
                };
                core.annotations().iter().map(size).collect()
            };
            let before = sizes(&core);
            assert!(core.resize_image(w, h));
            let after = sizes(&core);
            let scales = after.iter().zip(before).map(|(a, b)| a / b);
            scales.collect::<Vec<f32>>()
        };
        assert_eq!(resized(200, 200), [0.5, 0.5, 0.5, 1.0, 1.0]);
        assert_eq!(resized(1200, 1200), [3.0, 3.0, 3.0, 3.0, 1.0]);
        assert_eq!(resized(800, 200), [0.5, 0.5, 0.5, 2.0, 1.0]);
    }

    /// At any other angle too: every point the blur covered is covered afterwards.
    #[test]
    fn a_blur_at_an_angle_covers_it_all_after_a_resize_and_a_cut() {
        let make = || {
            let mut core = core_with(400, 400);
            let mut b = blur(100.0, 180.0, 200.0, 40.0);
            b.rotation = 30.0;
            core.add_annotation(b);
            core
        };
        let points: Vec<Point> = (0..=20)
            .flat_map(|i| (0..=4).map(move |j| (i, j)))
            .map(|(i, j)| {
                Point::new(100.0 + i as f32 * 10.0, 180.0 + j as f32 * 10.0)
                    .rotate_around(Point::new(200.0, 200.0), 30.0)
            })
            .collect();
        let covers = |core: &EditorCore, p: Point| {
            let a = &core.annotations()[0];
            let b = a.bounds();
            let p = p.rotate_around(b.center(), -a.rotation);
            let e = 0.01;
            p.x >= b.left - e && p.x <= b.right + e && p.y >= b.top - e && p.y <= b.bottom + e
        };
        let mut core = make();
        assert!(core.resize_image(150, 400));
        for p in &points {
            assert!(covers(&core, Point::new(p.x * 0.375, p.y)), "{p:?}");
        }
        for vertical in [true, false] {
            let mut core = make();
            assert!(core.cut_out(190, 230, vertical));
            for p in &points {
                let v = if vertical { p.x } else { p.y };
                if v > 190.0 && v < 230.0 {
                    continue;
                }
                let v = if v >= 230.0 { v - 40.0 } else { v };
                let q = if vertical {
                    Point::new(v, p.y)
                } else {
                    Point::new(p.x, v)
                };
                assert!(covers(&core, q), "{p:?} {vertical}");
            }
        }
    }

    /// A line, an arrow or a drawing with a shadow is all there after the image is turned:
    /// of a level line that stands upright now, only the middle was left.
    #[test]
    fn a_line_with_a_shadow_is_whole_in_a_turned_image() {
        let ink = |core: &EditorCore| {
            let dark = |p: &&Rgba<u8>| p.0[0] > 180 && p.0[1] < 90;
            exported(core).pixels().filter(dark).count() as f32
        };
        for make in [Annotation::line, Annotation::arrow, Annotation::freehand] {
            let mut core = core_with(400, 300);
            let mut a = make();
            a.stroke_color = "#FFFF0000".into();
            a.shadow.enabled = true;
            a.start = Point::new(50.0, 150.0);
            a.end = Point::new(350.0, 150.0);
            if let Some(points) = a.freehand_points_mut() {
                points.extend((50..=350).step_by(10).map(|x| Point::new(x as f32, 150.0)));
            }
            core.add_annotation(a);
            let before = ink(&core);
            assert!(before > 600.0, "{before}");
            assert!(core.rotate_90_clockwise());
            let after = ink(&core);
            assert!((after / before - 1.0).abs() < 0.1, "{before} -> {after}");
        }
    }

    /// What a spotlight lit is lit in the turned image. At 45 degrees a square one had no
    /// width left, and the whole picture was dark.
    #[test]
    fn a_spotlight_lights_its_place_in_a_turned_image() {
        for angle in [45.0, 90.0, -30.0] {
            let mut core = core_with(200, 200);
            let mut a = Annotation::spotlight();
            a.start = Point::new(120.0, 60.0);
            a.end = Point::new(160.0, 100.0);
            core.add_annotation(a);
            assert!(core.rotate_custom_angle(angle, true));
            let (w, h) = core.canvas_size();
            let middle = Point::new(140.0, 80.0).rotate_around(Point::new(100.0, 100.0), angle);
            let at = |dx: f32, dy: f32| {
                let turned = Point::new(dx, dy).rotate_around(Point::default(), angle);
                let x = middle.x - 100.0 + w / 2.0 + turned.x;
                let y = middle.y - 100.0 + h / 2.0 + turned.y;
                exported(&core).get_pixel(x as u32, y as u32).0
            };
            for (dx, dy) in [(0.0, 0.0), (-17.0, -17.0), (17.0, -17.0), (17.0, 17.0)] {
                assert_eq!(at(dx, dy), [255, 255, 255, 255], "{angle}: {dx}, {dy}");
            }
            assert!(at(-60.0, 0.0)[0] < 200, "{angle}: the rest is dark");
        }
    }

    /// An effect or a dialog that changed nothing is no step: the next undo did nothing
    /// that could be seen, and closing asked about changes there were none of.
    #[test]
    fn what_changes_nothing_is_no_step_to_undo() {
        let mut core = core_with(60, 40);
        core.add_annotation(rect(10.0, 2.0, 5.0, 5.0));
        core.take_events();
        let (steps, white) = (core.history().undo_len(), Color::WHITE);
        let same = (**core.source().unwrap()).clone();
        assert!(!core.apply_image_effect(same.clone(), Place::SAME));
        assert!(!core.resize_image(60, 40));
        assert!(!core.resize_canvas(0, 0, 0, 0, white));
        assert!(!core.rotate_custom_angle(0.0, true));
        assert!(!core.rotate_custom_angle(-360.0, false));
        assert_eq!(core.history().undo_len(), steps);
        assert_eq!(core.take_events(), CoreEvents::default());
        // What is drawn moves on a picture that looks the same.
        assert!(core.resize_canvas(0, -5, 0, 5, white));
        assert_eq!(core.annotations()[0].start.x, 15.0);
        let by = (3.0, 0.0);
        assert!(core.apply_image_effect(same, Place { by, ..Place::SAME }));
        assert_eq!(core.annotations()[0].start.x, 18.0);
        // The colour fills a see-through picture that stays as large as it is.
        core.load_image(RgbaImage::new(8, 8));
        assert!(core.resize_canvas(0, 0, 0, 0, white));
        assert_eq!(core.source().unwrap().get_pixel(4, 4).0, [255; 4]);
    }

    /// A long scrolling capture turned by 45 degrees would take gigabytes. It is refused
    /// before anything is allocated, and the annotations stay with the picture.
    #[test]
    fn a_picture_too_large_once_turned_stays() {
        let mut core = core_with(30_000, 8);
        core.add_annotation(rect(10.0, 2.0, 5.0, 5.0));
        assert!(!core.rotate_custom_angle(45.0, true));
        assert_eq!(core.source().unwrap().dimensions(), (30_000, 8));
        assert_eq!(core.annotations()[0].rotation, 0.0);
        // Within its own canvas there is room.
        assert!(core.rotate_custom_angle(45.0, false));
        assert_eq!(core.source().unwrap().dimensions(), (30_000, 8));
        assert_eq!(core.annotations()[0].rotation, 45.0);
    }

    /// A cut across a text, a balloon or a picture leaves it as large as it was: narrower by
    /// the strip, the text lost its last words and the picture shrank.
    #[test]
    fn a_cut_through_a_text_or_a_picture_leaves_it_whole() {
        crate::text::set_system_fonts_enabled(false);
        let mut text = Annotation::text();
        text.text_data_mut().unwrap().text = "What was here before".into();
        let (w, h) = model::natural_text_size(&text);
        let picture = Annotation::image(Some(Arc::new(RgbaImage::new(100, 40))));
        for (a, (w, h)) in [
            (text, (w, h)),
            (picture, (100.0, 40.0)),
            (Annotation::speech_balloon(), (200.0, 100.0)),
        ] {
            for vertical in [true, false] {
                for turned in [0.0, 90.0, 30.0] {
                    let mut core = core_with(600, 600);
                    let mut a = a.clone();
                    a.start = Point::new(200.0, 200.0);
                    a.end = Point::new(200.0 + w, 200.0 + h);
                    a.rotation = turned;
                    let size = a.bounds();
                    let before = drawn_box(&a);
                    core.add_annotation(a);
                    // Through its middle, from a point well inside.
                    let from = if vertical {
                        before.center().x
                    } else {
                        before.center().y
                    } as i32;
                    assert!(core.cut_out(from, from + 5, vertical));
                    let a = &core.annotations()[0];
                    let now = a.bounds();
                    let close = |a: f32, b: f32| (a - b).abs() < 0.01;
                    assert!(
                        close(now.width(), size.width()) && close(now.height(), size.height()),
                        "{:?} {vertical} {turned}: {size:?} -> {now:?}",
                        a.tool
                    );
                    // It begins where it did.
                    let after = drawn_box(a);
                    assert!(
                        close(after.left, before.left) && close(after.top, before.top),
                        "{:?} {vertical} {turned}: {before:?} -> {after:?}",
                        a.tool
                    );
                }
            }
        }
    }

    /// The tail of a step or a balloon that stands before the strip points at the same thing
    /// behind it: it stayed, and pointed past it by the width of the strip.
    #[test]
    fn a_tail_across_a_cut_goes_on_pointing_at_its_target() {
        let mut core = core_with(400, 200);
        let mut step = Annotation::number();
        step.start = Point::new(50.0, 50.0);
        crate::model::set_number_tail(&mut step, Point::new(300.0, 60.0));
        core.add_annotation(step);
        let mut b = balloon(20.0, 100.0, 80.0, 40.0);
        set_balloon_tail(&mut b, Point::new(300.0, 160.0));
        core.add_annotation(b);
        assert!(core.cut_out(150, 250, true));
        let [step, b] = core.annotations() else {
            panic!("both are there");
        };
        assert_eq!(step.start, Point::new(50.0, 50.0));
        assert_eq!(model::number_tail_handle(step), Point::new(200.0, 60.0));
        assert_eq!(b.bounds(), Rect::new(20.0, 100.0, 100.0, 140.0));
        assert_eq!(balloon_effective_tail_point(b), Point::new(200.0, 160.0));
    }

    /// Auto crop of a picture of one colour made one clear pixel of it; of one with
    /// nothing round its content it made an empty step and said "cropped".
    #[test]
    fn auto_crop_finds_nothing_to_cut_in_a_plain_picture() {
        let mut full = RgbaImage::from_pixel(120, 80, Rgba([20, 30, 40, 255]));
        full.put_pixel(0, 0, Rgba([255; 4]));
        for picture in [RgbaImage::from_pixel(120, 80, Rgba([255; 4])), full] {
            let mut core = EditorCore::new();
            core.load_image(picture);
            core.add_annotation(rect(20.0, 20.0, 30.0, 30.0));
            assert!(!core.auto_crop(10));
            assert_eq!(core.source().unwrap().dimensions(), (120, 80));
            core.undo();
            assert!(!core.can_undo(), "only the rectangle was a step");
        }
    }
}
