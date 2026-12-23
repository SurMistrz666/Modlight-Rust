//! `EditorInputController` and `EditorSelectionController`: drawing each tool, selecting,
//! moving, resizing and rotating, the handles, hover outlines, crop and cut-out, text
//! boxes, and the editor's keys (`EditorView.OnKeyDown/OnKeyUp`).
//!
//! Points are image pixels. `ctrl` is the Command key on a Mac (`MACOS.md`: Cmd stands
//! for Ctrl).

use std::sync::Arc;

use image::RgbaImage;

use crate::geom::{Point, Rect};
use crate::model::{
    self, Annotation, AnnotationId, EditorTool, EffectKind, Kind, balloon_effective_tail_point,
    set_balloon_tail, set_number_tail,
};

use super::{Editor, EmojiTarget, Modal, Request};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    /// Ctrl on Windows, Cmd here.
    pub ctrl: bool,
    pub alt: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
    };

    pub fn from_egui(m: egui::Modifiers) -> Modifiers {
        Modifiers {
            shift: m.shift,
            ctrl: m.command,
            alt: m.alt,
        }
    }

    pub fn is_none(&self) -> bool {
        !self.shift && !self.ctrl && !self.alt
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// The tags of the selection handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleTag {
    TopLeft,
    TopCenter,
    TopRight,
    RightCenter,
    BottomRight,
    BottomCenter,
    BottomLeft,
    LeftCenter,
    Rotate,
    SegmentStart,
    SegmentEnd,
    SegmentCenter,
    BalloonTail,
    StepTail,
}

impl HandleTag {
    /// `TryGetHandleDirection`.
    pub fn direction(self) -> (i32, i32) {
        use HandleTag::*;
        let h = match self {
            TopLeft | BottomLeft | LeftCenter => -1,
            TopRight | BottomRight | RightCenter => 1,
            _ => 0,
        };
        let v = match self {
            TopLeft | TopCenter | TopRight => -1,
            BottomLeft | BottomCenter | BottomRight => 1,
            _ => 0,
        };
        (h, v)
    }

    fn contains_right(self) -> bool {
        self.direction().0 == 1
    }
    fn contains_left(self) -> bool {
        self.direction().0 == -1
    }
    fn contains_top(self) -> bool {
        self.direction().1 == -1
    }
    fn contains_bottom(self) -> bool {
        self.direction().1 == 1
    }
}

/// The 15-point handle (`CreateHandle`).
pub const HANDLE_SIZE: f32 = 15.0;
const MIN_SHAPE_SIZE: f32 = 5.0;
const MIN_CROP_SIZE: f32 = 16.0;

/// `EditorSelectionController`'s state.
#[derive(Clone, Debug, Default)]
pub struct SelectionState {
    pub selected: Option<AnnotationId>,
    pub dragging_handle: Option<HandleTag>,
    pub dragging_shape: bool,
    last_drag_point: Point,
    start_point: Point,
    pub hovered: Option<AnnotationId>,
    pending_emoji_exact: bool,
    pub modifiers: Modifiers,
    last_pointer: Option<Point>,
}

/// The crop handles (`Crop_*` tags).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropHandle {
    TopLeft,
    TopCenter,
    TopRight,
    RightCenter,
    BottomRight,
    BottomCenter,
    BottomLeft,
    LeftCenter,
    Move,
}

impl CropHandle {
    pub const HANDLES: [CropHandle; 8] = [
        CropHandle::TopLeft,
        CropHandle::TopCenter,
        CropHandle::TopRight,
        CropHandle::RightCenter,
        CropHandle::BottomRight,
        CropHandle::BottomCenter,
        CropHandle::BottomLeft,
        CropHandle::LeftCenter,
    ];

    pub fn is_corner(self) -> bool {
        matches!(
            self,
            CropHandle::TopLeft
                | CropHandle::TopRight
                | CropHandle::BottomRight
                | CropHandle::BottomLeft
        )
    }

    pub fn is_horizontal_edge(self) -> bool {
        matches!(
            self,
            CropHandle::TopLeft
                | CropHandle::TopCenter
                | CropHandle::TopRight
                | CropHandle::BottomRight
                | CropHandle::BottomCenter
                | CropHandle::BottomLeft
        )
    }

    /// Where the handle sits on the crop rectangle.
    pub fn position(self, r: &Rect) -> Point {
        let cx = r.left + r.width() / 2.0;
        let cy = r.top + r.height() / 2.0;
        match self {
            CropHandle::TopLeft => Point::new(r.left, r.top),
            CropHandle::TopCenter => Point::new(cx, r.top),
            CropHandle::TopRight => Point::new(r.right, r.top),
            CropHandle::RightCenter => Point::new(r.right, cy),
            CropHandle::BottomRight => Point::new(r.right, r.bottom),
            CropHandle::BottomCenter => Point::new(cx, r.bottom),
            CropHandle::BottomLeft => Point::new(r.left, r.bottom),
            CropHandle::LeftCenter => Point::new(r.left, cy),
            CropHandle::Move => r.center(),
        }
    }

    /// The hit area (`CropHandleCornerHitSize` 40, edges 40 by 28).
    pub fn hit_size(self) -> (f32, f32) {
        if self.is_corner() {
            (40.0, 40.0)
        } else if self.is_horizontal_edge() {
            (40.0, 28.0)
        } else {
            (28.0, 40.0)
        }
    }
}

/// The crop overlay and its chrome.
#[derive(Clone, Debug, Default)]
pub struct CropState {
    /// `_cropActive`: a rectangle with handles waiting for confirmation.
    pub active: bool,
    /// The visible overlay rectangle (image pixels).
    pub rect: Option<Rect>,
    /// Quick crop draws a dashed 2-point outline while dragging.
    pub quick: bool,
    dragging: Option<(CropHandle, Point, Rect)>,
    /// The size of the picture it was made for.
    canvas: (f32, f32),
}

impl CropState {
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }
}

/// The cut-out preview (`CutOutOverlay`).
#[derive(Clone, Debug, Default)]
pub struct CutOutState {
    pub rect: Option<Rect>,
    pub direction: Option<bool>,
}

/// `EditorInputController`'s state.
#[derive(Default)]
pub struct InputState {
    pub sel: SelectionState,
    pub crop: CropState,
    pub cut_out: Option<CutOutState>,
    drawing: bool,
    start_point: Point,
    last_draw_point: Point,
    /// The annotation being drawn (`_currentShape`), not yet in the core.
    pub pending: Option<Annotation>,
    /// Where it will go in the list (highlights go under vector shapes).
    pending_index: Option<usize>,
    is_creating_effect: bool,
    moving_during_creation: bool,
    ctrl_held_during_draw: bool,
    /// The context menu opened by a right click (over an annotation or the canvas).
    pub context_menu: Option<Point>,
    pub(crate) suppress_dirty: bool,
    pub(crate) visible_center: Option<Point>,
    pub(crate) visible_area: Option<Rect>,
    pub(crate) pending_insert: Option<Arc<RgbaImage>>,
    pub file_menu_requested: bool,
    pub center_on_zoom: bool,
}

impl InputState {
    pub fn is_drawing(&self) -> bool {
        self.drawing
    }

    /// Where the annotation being drawn goes in the list.
    pub fn pending_index(&self) -> Option<usize> {
        self.pending_index
    }

    pub fn is_interacting(&self) -> bool {
        self.sel.dragging_handle.is_some() || self.sel.dragging_shape || self.crop.is_dragging()
    }
}

// ---------------------------------------------------------------------------- selection

/// `ClearSelection`.
pub fn clear_selection(e: &mut Editor) {
    let was = e.input.sel.selected.is_some();
    finalize_emoji_render(e);
    e.input.sel.selected = None;
    e.input.sel.dragging_handle = None;
    e.input.sel.dragging_shape = false;
    e.input.sel.hovered = None;
    if was {
        selection_changed(e, false);
    }
    e.invalidate();
}

/// `SetSelectedShape`: also opens a balloon's text box.
pub fn set_selected_shape(e: &mut Editor, id: AnnotationId) {
    let before = e.input.sel.selected.replace(id);
    e.input.sel.hovered = Some(id);
    // Upstream tells the view only when nothing was selected before.
    if before != Some(id) {
        selection_changed(e, true);
    }
    if matches!(
        e.annotation(id).map(|a| &a.kind),
        Some(Kind::SpeechBalloon(_))
    ) {
        show_balloon_text_editor(e, id);
    }
    e.invalidate();
}

/// `OnSelectionChanged` of the view.
fn selection_changed(e: &mut Editor, has: bool) {
    let selected = if has { e.input.sel.selected } else { None };
    e.vm_selected = selected;
    e.core.select(selected);
    if selected.is_some() {
        e.sync_options_from_selection();
    }
}

/// `ShouldIgnoreSelection`: with a drawing tool, Cmd draws over existing shapes.
fn should_ignore_selection(e: &Editor, m: Modifiers) -> bool {
    e.tools.active_tool != EditorTool::Select && m.ctrl
}

/// The bounds `GetLogicalRect` gives a shape.
pub fn logical_rect(a: &Annotation) -> Rect {
    match &a.kind {
        Kind::SpeechBalloon(_) | Kind::Spotlight(_) => a.bounds(),
        _ => a.bounds(),
    }
}

/// Avalonia's visual hit test of stroked paths, which reaches half the pen width.
fn stroke_hit(a: &Annotation, p: Point) -> bool {
    let reach = a.stroke_width / 2.0;
    match &a.kind {
        Kind::Line { .. } | Kind::Arrow { .. } => model::distance_to_path(a, p) <= reach.max(0.0),
        Kind::Freehand { points, .. } => model::distance_to_drawing(points, p) <= reach,
        _ => false,
    }
}

/// `HitTestShape`: the topmost annotation under the point.
pub fn hit_test_shape(e: &Editor, p: Point) -> Option<AnnotationId> {
    for a in e.core.annotations().iter().rev() {
        if matches!(a.kind, Kind::Crop | Kind::CutOut { .. }) {
            continue;
        }
        if let Kind::Spotlight(_) = a.kind {
            if a.hit_test(p) {
                return Some(a.id);
            }
            continue;
        }
        let bounds = match &a.kind {
            Kind::Line { .. } | Kind::Arrow { .. } => a.bounds().inflate(10.0, 10.0),
            Kind::Freehand { .. } => a.bounds().inflate(5.0, 5.0),
            Kind::SpeechBalloon(_) | Kind::Number(_) => model::interaction_bounds(a, 5.0),
            _ => logical_rect(a),
        };
        if (a.rotation != 0.0 || bounds.contains_inclusive(p) || stroke_hit(a, p))
            && (a.hit_test(p) || stroke_hit(a, p))
        {
            return Some(a.id);
        }
    }
    None
}

/// `TryGetRotatableAnnotation`.
pub fn is_rotatable(a: &Annotation) -> bool {
    matches!(
        &a.kind,
        Kind::SpeechBalloon(_)
            | Kind::Effect(_)
            | Kind::Ellipse { .. }
            | Kind::Text(_)
            | Kind::Rectangle { .. }
            | Kind::Emoji { .. }
            | Kind::Image { .. }
    )
}

/// `UpdateSelectionHandles`: the handles of the selected annotation.
pub fn selection_handles(e: &Editor) -> Vec<(HandleTag, Point)> {
    let Some(a) = e.input.sel.selected.and_then(|id| e.annotation(id)) else {
        return Vec::new();
    };
    if suppress_handles(e) {
        return Vec::new();
    }
    handles_for(a)
}

pub fn handles_for(a: &Annotation) -> Vec<(HandleTag, Point)> {
    use HandleTag::*;
    let mut out = Vec::new();
    match &a.kind {
        Kind::Line { .. } | Kind::Arrow { .. } => {
            out.push((SegmentStart, a.start));
            out.push((SegmentEnd, a.end));
            if model::supports_curve(a) {
                out.push((SegmentCenter, model::effective_curve_point(a)));
            }
            return out;
        }
        Kind::SpeechBalloon(b) => {
            out.extend(rotatable_handles(a));
            if b.tail_enabled {
                let tail = balloon_effective_tail_point(a);
                let p = if a.rotation == 0.0 {
                    tail
                } else {
                    tail.rotate_around(a.bounds().center(), a.rotation)
                };
                out.push((BalloonTail, p));
            }
            return out;
        }
        Kind::Number(n) => {
            if n.tail_enabled {
                out.push((StepTail, model::number_tail_handle(a)));
            }
            return out;
        }
        Kind::Cursor { .. } | Kind::Freehand { .. } => return out,
        _ => {}
    }
    if is_rotatable(a) && !a.is_smart_eraser() {
        return rotatable_handles(a);
    }
    let b = if let Kind::Spotlight(_) = a.kind {
        a.bounds()
    } else {
        logical_rect(a)
    };
    if b.width() <= 0.0 || b.height() <= 0.0 {
        return out;
    }
    let (l, t, w, h) = (b.left, b.top, b.width(), b.height());
    out.push((TopLeft, Point::new(l, t)));
    out.push((TopCenter, Point::new(l + w / 2.0, t)));
    out.push((TopRight, Point::new(l + w, t)));
    out.push((RightCenter, Point::new(l + w, t + h / 2.0)));
    out.push((BottomRight, Point::new(l + w, t + h)));
    out.push((BottomCenter, Point::new(l + w / 2.0, t + h)));
    out.push((BottomLeft, Point::new(l, t + h)));
    out.push((LeftCenter, Point::new(l, t + h / 2.0)));
    out
}

/// `TryCreateRotatableSelectionHandles`: the eight handles turned with the annotation
/// and the rotation handle 30 points above the top centre.
fn rotatable_handles(a: &Annotation) -> Vec<(HandleTag, Point)> {
    use HandleTag::*;
    let b = logical_rect(a);
    let (l, t) = (b.left, b.top);
    let w = if b.width() > 0.0 { b.width() } else { 20.0 };
    let h = if b.height() > 0.0 { b.height() } else { 20.0 };
    let c = Point::new(l + w / 2.0, t + h / 2.0);
    let r = |p: Point| p.rotate_around(c, a.rotation);
    vec![
        (TopLeft, r(Point::new(l, t))),
        (TopCenter, r(Point::new(l + w / 2.0, t))),
        (TopRight, r(Point::new(l + w, t))),
        (RightCenter, r(Point::new(l + w, t + h / 2.0))),
        (BottomRight, r(Point::new(l + w, t + h))),
        (BottomCenter, r(Point::new(l + w / 2.0, t + h))),
        (BottomLeft, r(Point::new(l, t + h))),
        (LeftCenter, r(Point::new(l, t + h / 2.0))),
        (Rotate, r(Point::new(l + w / 2.0, t - 30.0))),
    ]
}

/// `ShouldSuppressSelectionHandles`.
fn suppress_handles(e: &Editor) -> bool {
    !e.input.is_interacting()
        && e.input.sel.selected.is_some()
        && should_ignore_selection(e, e.input.sel.modifiers)
}

fn hit_handle(e: &Editor, p: Point) -> Option<HandleTag> {
    // Handles are drawn in image space, scaled with the zoom.
    let half = HANDLE_SIZE / 2.0;
    selection_handles(e)
        .into_iter()
        .rev()
        .find(|(_, h)| (p.x - h.x).abs() <= half && (p.y - h.y).abs() <= half)
        .map(|(tag, _)| tag)
}

/// The tool that made an annotation (`GetControlToolType`).
fn tool_of(e: &Editor, id: AnnotationId) -> Option<EditorTool> {
    e.annotation(id).map(|a| a.tool)
}

/// `EditorSelectionController.OnPointerPressed`: true when it took the click.
fn selection_pressed(e: &mut Editor, p: Point, m: Modifiers, clicks: u32) -> bool {
    e.input.sel.modifiers = m;
    if should_ignore_selection(e, m) {
        return false;
    }
    if let Some(tag) = hit_handle(e, p) {
        if tag == HandleTag::SegmentCenter
            && let Some(id) = e.input.sel.selected
            && let Some(a) = e.core.annotation_mut(id)
            && model::supports_curve(a)
        {
            model::ensure_curve_activated(a);
        }
        e.input.sel.dragging_handle = Some(tag);
        e.input.sel.start_point = p;
        e.core.close_edit();
        return true;
    }
    let tool = e.tools.active_tool;
    if tool != EditorTool::Select
        && tool != EditorTool::Spotlight
        && tool != EditorTool::Freehand
        && let Some(hit) = hit_test_shape(e, p)
        && tool_of(e, hit) == Some(tool)
    {
        if clicks == 2 && double_click_edit(e, hit) {
            return true;
        }
        begin_drag(e, hit, p);
        return true;
    }
    if tool == EditorTool::Select || tool == EditorTool::Spotlight {
        let mut hit = hit_test_shape(e, p);
        if tool == EditorTool::Spotlight
            && !hit.is_some_and(|id| {
                matches!(e.annotation(id).map(|a| &a.kind), Some(Kind::Spotlight(_)))
            })
        {
            hit = None;
        }
        match hit {
            Some(id) => {
                if clicks == 2 && double_click_edit(e, id) {
                    return true;
                }
                begin_drag(e, id, p);
                return true;
            }
            None => {
                clear_selection(e);
                return false;
            }
        }
    }
    false
}

fn begin_drag(e: &mut Editor, id: AnnotationId, p: Point) {
    e.input.sel.selected = Some(id);
    e.input.sel.dragging_shape = true;
    e.input.sel.last_drag_point = p;
    e.core.close_edit();
    selection_changed(e, true);
    e.invalidate();
}

/// `TryHandleDoubleClickEdit`.
fn double_click_edit(e: &mut Editor, id: AnnotationId) -> bool {
    let Some(kind) = e.annotation(id).map(|a| a.kind.clone()) else {
        return false;
    };
    match kind {
        Kind::Text(_) => {
            show_text_editor(e, id);
            true
        }
        Kind::SpeechBalloon(_) => {
            show_balloon_text_editor(e, id);
            true
        }
        Kind::Emoji { .. } => {
            select_quietly(e, id);
            e.show_emoji_picker(EmojiTarget::Replace(id));
            true
        }
        Kind::Image { .. } => {
            select_quietly(e, id);
            e.request(Request::ReplaceImage(id));
            true
        }
        _ => false,
    }
}

pub(super) fn select_quietly(e: &mut Editor, id: AnnotationId) {
    e.input.sel.selected = Some(id);
    selection_changed(e, true);
}

/// `EditorSelectionController.OnPointerMoved`: true when it used the move.
fn selection_moved(e: &mut Editor, p: Point, m: Modifiers) -> bool {
    e.input.sel.modifiers = m;
    e.input.sel.last_pointer = Some(p);
    if let Some(tag) = e.input.sel.dragging_handle
        && e.input.sel.selected.is_some()
    {
        handle_resize(e, tag, p, m.shift);
        return true;
    }
    if e.input.sel.dragging_shape && e.input.sel.selected.is_some() {
        handle_move(e, p);
        return true;
    }
    if should_ignore_selection(e, m) {
        e.input.sel.hovered = None;
        return false;
    }
    update_hover(e, p);
    false
}

/// `EditorSelectionController.OnPointerReleased`.
fn selection_released(e: &mut Editor) -> bool {
    if e.input.sel.dragging_handle.is_some() {
        finalize_emoji_render(e);
        e.input.sel.dragging_handle = None;
        e.core.close_edit();
        e.refresh_selected_effect();
        return true;
    }
    if e.input.sel.dragging_shape {
        e.input.sel.pending_emoji_exact = false;
        e.input.sel.dragging_shape = false;
        e.core.close_edit();
        e.refresh_selected_effect();
        return true;
    }
    false
}

fn finalize_emoji_render(e: &mut Editor) {
    if !e.input.sel.pending_emoji_exact {
        return;
    }
    e.input.sel.pending_emoji_exact = false;
    if let Some(a) = e
        .input
        .sel
        .selected
        .and_then(|id| e.core.annotation_mut(id))
        && let Kind::Emoji { bitmap, .. } = &mut a.kind
    {
        *bitmap = None;
    }
    e.invalidate();
}

/// `UpdateHoverState`: the ant lines follow the shape under the pointer.
fn update_hover(e: &mut Editor, p: Point) {
    let tool = e.tools.active_tool;
    if matches!(
        tool,
        EditorTool::Crop | EditorTool::CutOut | EditorTool::Freehand
    ) {
        e.input.sel.hovered = None;
        return;
    }
    let mut hit = hit_test_shape(e, p);
    if tool == EditorTool::Spotlight
        && !hit
            .is_some_and(|id| matches!(e.annotation(id).map(|a| &a.kind), Some(Kind::Spotlight(_))))
    {
        hit = None;
    }
    if tool != EditorTool::Select
        && tool != EditorTool::Spotlight
        && hit.is_some_and(|id| tool_of(e, id) != Some(tool))
    {
        hit = None;
    }
    if hit.is_some() && hit == e.input.sel.selected {
        e.input.sel.hovered = e.input.sel.selected;
    } else {
        e.input.sel.hovered = hit;
    }
}

/// `RefreshHoverFeedback` after a modifier change.
pub fn refresh_hover(e: &mut Editor, m: Modifiers) {
    e.input.sel.modifiers = m;
    if e.input.is_interacting() {
        return;
    }
    if should_ignore_selection(e, m) {
        e.input.sel.hovered = None;
        return;
    }
    if let Some(p) = e.input.sel.last_pointer {
        update_hover(e, p);
    }
    e.invalidate();
}

/// `UnrotatePoint`/`RotatePoint` about the origin, in doubles as the controller does.
fn rotate_d(p: (f64, f64), angle: f64) -> (f64, f64) {
    if angle == 0.0 {
        return p;
    }
    let rad = angle.to_radians();
    let (s, c) = rad.sin_cos();
    (p.0 * c - p.1 * s, p.0 * s + p.1 * c)
}

/// `HandleResize`.
fn handle_resize(e: &mut Editor, tag: HandleTag, current: Point, shift: bool) {
    let Some(id) = e.input.sel.selected else {
        return;
    };
    let dx = current.x - e.input.sel.start_point.x;
    let dy = current.y - e.input.sel.start_point.y;
    let Some(a) = e.core.annotation(id).cloned() else {
        return;
    };
    let mut a = a;
    let mut refresh_effect = false;
    let mut grabbed = current;
    match tag {
        HandleTag::SegmentStart | HandleTag::SegmentEnd | HandleTag::SegmentCenter
            if a.is_curved_segment() =>
        {
            let start = a.start;
            let end = a.end;
            match tag {
                HandleTag::SegmentStart => {
                    let s = if shift {
                        snap_45(end, current)
                    } else {
                        current
                    };
                    model::set_endpoints(&mut a, s, end);
                }
                HandleTag::SegmentEnd => {
                    let en = if shift {
                        snap_45(start, current)
                    } else {
                        current
                    };
                    model::set_endpoints(&mut a, start, en);
                }
                _ => model::set_curve_point(&mut a, current),
            }
        }
        HandleTag::BalloonTail => {
            if let Kind::SpeechBalloon(b) = &a.kind
                && b.tail_enabled
            {
                let point = if a.rotation != 0.0 {
                    current.rotate_around(a.bounds().center(), -a.rotation)
                } else {
                    current
                };
                set_balloon_tail(&mut a, point);
            }
        }
        HandleTag::StepTail => {
            if let Kind::Number(n) = &a.kind
                && n.tail_enabled
            {
                set_number_tail(&mut a, current);
            }
        }
        HandleTag::Rotate if is_rotatable(&a) => {
            let b = logical_rect(&a);
            let cx = (b.left + b.width() / 2.0) as f64;
            let cy = (b.top + b.height() / 2.0) as f64;
            let mut angle = (current.x as f64 - cx)
                .atan2(-(current.y as f64 - cy))
                .to_degrees();
            if shift {
                angle = (angle / 45.0).round() * 45.0;
            }
            a.rotation = angle as f32;
            refresh_effect = a.is_effect();
        }
        _ => {
            let rotated_resize =
                is_rotatable(&a) && !matches!(a.kind, Kind::Emoji { .. }) && a.rotation != 0.0;
            if rotated_resize {
                resize_rotated(&mut a, tag, current);
                refresh_effect = a.is_effect();
            } else if let Kind::Emoji { .. } = a.kind {
                if let Some(r) = rotated_square_resize(&a, tag, current, 16.0) {
                    a.start = Point::new(r.left, r.top);
                    a.end = Point::new(r.right, r.bottom);
                    // `GetInteractiveStickerSize`: a few sizes to draw while the pointer
                    // moves instead of every one, the exact one when it is let go.
                    let size = r.width().max(r.height()).ceil().max(1.0) as u32;
                    if let Kind::Emoji {
                        unicode, bitmap, ..
                    } = &mut a.kind
                    {
                        let size = crate::emoji::interactive_sticker_size(size);
                        *bitmap = crate::emoji::sticker(unicode, size);
                    }
                    e.input.sel.pending_emoji_exact = true;
                }
            } else {
                let rect = logical_rect(&a);
                let (left, top, width, height) = (rect.left, rect.top, rect.width(), rect.height());
                match &a.kind {
                    Kind::SpeechBalloon(_) => {
                        let (mut nl, mut nt, mut nw, mut nh) = (left, top, width, height);
                        if tag.contains_right() {
                            nw = (width + dx).max(20.0);
                        } else if tag.contains_left() {
                            let change = (width - 20.0).min(dx);
                            nl += change;
                            nw -= change;
                        }
                        if tag.contains_bottom() {
                            nh = (height + dy).max(20.0);
                        } else if tag.contains_top() {
                            let change = (height - 20.0).min(dy);
                            nt += change;
                            nh -= change;
                        }
                        apply_resized_bounds(&mut a, nl, nt, nw, nh);
                    }
                    Kind::Spotlight(_) => {
                        let b = a.bounds();
                        let (mut nl, mut nt, mut nw, mut nh) =
                            (b.left, b.top, b.width(), b.height());
                        if tag.contains_right() {
                            nw = (nw + dx).max(10.0);
                        } else if tag.contains_left() {
                            let change = (nw - 10.0).min(dx);
                            nl += change;
                            nw -= change;
                        }
                        if tag.contains_bottom() {
                            nh = (nh + dy).max(10.0);
                        } else if tag.contains_top() {
                            let change = (nh - 10.0).min(dy);
                            nt += change;
                            nh -= change;
                        }
                        a.start = Point::new(nl, nt);
                        a.end = Point::new(nl + nw, nt + nh);
                    }
                    Kind::Rectangle { .. }
                    | Kind::SmartEraser { .. }
                    | Kind::Ellipse { .. }
                    | Kind::Effect(_)
                    | Kind::Image { .. }
                    | Kind::Cursor { .. }
                    | Kind::Text(_) => {
                        let (mut nl, mut nt, mut nw, mut nh) = (left, top, width, height);
                        let least = least_size(&a);
                        if tag.contains_right() {
                            nw = (width + dx).max(least);
                        } else if tag.contains_left() {
                            let change = (width - least).min(dx);
                            nl += change;
                            nw -= change;
                        }
                        if tag.contains_bottom() {
                            nh = (height + dy).max(least);
                        } else if tag.contains_top() {
                            let change = (height - least).min(dy);
                            nt += change;
                            nh -= change;
                        }
                        a.start = Point::new(nl, nt);
                        a.end = Point::new(nl + nw, nt + nh);
                        refresh_effect = a.is_effect();
                    }
                    _ => {}
                }
                // Not upstream: the smallest size holds the side back, not the pointer, so
                // the side is under the pointer again when it comes back. It was off by as
                // much as the pointer had gone past the opposite one.
                let (h_dir, v_dir) = tag.direction();
                let (start, now) = (e.input.sel.start_point, logical_rect(&a));
                match h_dir {
                    0 => {}
                    ..0 => grabbed.x = start.x + (now.left - left),
                    _ => grabbed.x = start.x + (now.right - rect.right),
                }
                match v_dir {
                    0 => {}
                    ..0 => grabbed.y = start.y + (now.top - top),
                    _ => grabbed.y = start.y + (now.bottom - rect.bottom),
                }
            }
        }
    }
    e.edit_annotation("resize", a);
    e.input.sel.start_point = grabbed;
    if refresh_effect {
        e.refresh_effect(id);
    }
    e.invalidate();
}

/// `ApplyResizedBounds` (the balloon's tail scales with its body).
fn apply_resized_bounds(a: &mut Annotation, left: f32, top: f32, width: f32, height: f32) {
    let previous = a.bounds();
    a.start = Point::new(left, top);
    a.end = Point::new(left + width, top + height);
    if matches!(a.kind, Kind::SpeechBalloon(_))
        && model::balloon_has_tail_point(a)
        && previous.width() > 0.0
        && previous.height() > 0.0
    {
        let new = a.bounds();
        let tail = balloon_effective_tail_point(a);
        let sx = new.width() / previous.width();
        let sy = new.height() / previous.height();
        set_balloon_tail(
            a,
            Point::new(
                new.left + (tail.x - previous.left) * sx,
                new.top + (tail.y - previous.top) * sy,
            ),
        );
    }
}

/// How small a side may be made. A text's bounds are never under 10, and with less than
/// that in its points the side that is not dragged moved (upstream's does, unturned).
fn least_size(a: &Annotation) -> f32 {
    if matches!(a.kind, Kind::Text(_)) {
        10.0
    } else {
        1.0
    }
}

/// `TryResizeRotatedAnnotation`: resize along the annotation's own axes.
fn resize_rotated(a: &mut Annotation, tag: HandleTag, current: Point) {
    let (h_dir, v_dir) = tag.direction();
    if h_dir == 0 && v_dir == 0 {
        return;
    }
    let b = logical_rect(a);
    if b.width() <= 0.0 || b.height() <= 0.0 {
        return;
    }
    let min = least_size(a) as f64;
    let angle = a.rotation as f64;
    let center = (b.mid_x() as f64, b.mid_y() as f64);
    let local_center = rotate_d(center, -angle);
    let local_pointer = rotate_d((current.x as f64, current.y as f64), -angle);
    let half_w = b.width() as f64 / 2.0;
    let half_h = b.height() as f64 / 2.0;
    let anchor_x = local_center.0 - h_dir as f64 * half_w;
    let anchor_y = local_center.1 - v_dir as f64 * half_h;
    let (mut cx, mut cy) = local_center;
    let (mut w, mut h) = (b.width() as f64, b.height() as f64);
    if h_dir != 0 {
        let px = if h_dir < 0 {
            local_pointer.0.min(anchor_x - min)
        } else {
            local_pointer.0.max(anchor_x + min)
        };
        w = (anchor_x - px).abs();
        cx = (anchor_x + px) / 2.0;
    }
    if v_dir != 0 {
        let py = if v_dir < 0 {
            local_pointer.1.min(anchor_y - min)
        } else {
            local_pointer.1.max(anchor_y + min)
        };
        h = (anchor_y - py).abs();
        cy = (anchor_y + py) / 2.0;
    }
    let world = rotate_d((cx, cy), angle);
    apply_resized_bounds(
        a,
        (world.0 - w / 2.0) as f32,
        (world.1 - h / 2.0) as f32,
        w as f32,
        h as f32,
    );
}

/// `TryGetRotatedSquareResizeBounds`: emoji stay square.
fn rotated_square_resize(a: &Annotation, tag: HandleTag, current: Point, min: f64) -> Option<Rect> {
    let (h_dir, v_dir) = tag.direction();
    let b = logical_rect(a);
    let size = b.width().max(b.height()) as f64;
    if size <= 0.0 || (h_dir == 0 && v_dir == 0) {
        return None;
    }
    let angle = a.rotation as f64;
    let lc = rotate_d((b.mid_x() as f64, b.mid_y() as f64), -angle);
    let lp = rotate_d((current.x as f64, current.y as f64), -angle);
    let half = size / 2.0;
    let (mut ncx, mut ncy) = lc;
    let new_size;
    if h_dir != 0 && v_dir != 0 {
        let ax = lc.0 - h_dir as f64 * half;
        let ay = lc.1 - v_dir as f64 * half;
        let sx = if h_dir < 0 { ax - lp.0 } else { lp.0 - ax };
        let sy = if v_dir < 0 { ay - lp.1 } else { lp.1 - ay };
        new_size = min.max(sx.max(sy));
        ncx = (ax + ax + h_dir as f64 * new_size) / 2.0;
        ncy = (ay + ay + v_dir as f64 * new_size) / 2.0;
    } else if h_dir != 0 {
        let ax = lc.0 - h_dir as f64 * half;
        let sx = if h_dir < 0 { ax - lp.0 } else { lp.0 - ax };
        new_size = min.max(sx);
        ncx = (ax + ax + h_dir as f64 * new_size) / 2.0;
    } else {
        let ay = lc.1 - v_dir as f64 * half;
        let sy = if v_dir < 0 { ay - lp.1 } else { lp.1 - ay };
        new_size = min.max(sy);
        ncy = (ay + ay + v_dir as f64 * new_size) / 2.0;
    }
    let world = rotate_d((ncx, ncy), angle);
    Some(Rect::from_xywh(
        (world.0 - new_size / 2.0) as f32,
        (world.1 - new_size / 2.0) as f32,
        new_size as f32,
        new_size as f32,
    ))
}

/// `HandleMove`.
fn handle_move(e: &mut Editor, current: Point) {
    let Some(id) = e.input.sel.selected else {
        return;
    };
    let dx = current.x - e.input.sel.last_drag_point.x;
    let dy = current.y - e.input.sel.last_drag_point.y;
    e.input.sel.last_drag_point = current;
    move_annotation(e, id, dx, dy, "move");
}

fn move_annotation(e: &mut Editor, id: AnnotationId, dx: f32, dy: f32, what: &'static str) {
    if (dx != 0.0 || dy != 0.0) && e.core.annotation(id).is_some() {
        e.record_edit(id, what);
        let mut is_effect = false;
        if let Some(a) = e.core.annotation_mut(id) {
            a.translate(dx, dy);
            is_effect = a.is_effect();
        }
        if is_effect {
            e.refresh_effect(id);
        }
    }
    e.invalidate();
}

/// `MoveSelectedShape` (arrow keys).
pub fn move_selected(e: &mut Editor, dx: f32, dy: f32) {
    if let Some(id) = e.input.sel.selected {
        move_annotation(e, id, dx, dy, "nudge");
    }
}

/// `SnapTo45Degrees`.
pub fn snap_45(start: Point, end: Point) -> Point {
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let distance = (dx * dx + dy * dy).sqrt();
    if distance < 0.001 {
        return end;
    }
    let angle = dy.atan2(dx);
    let snapped = (angle / (std::f64::consts::PI / 4.0)).round() * (std::f64::consts::PI / 4.0);
    Point::new(
        (start.x as f64 + distance * snapped.cos()) as f32,
        (start.y as f64 + distance * snapped.sin()) as f32,
    )
}

// ---------------------------------------------------------------------------- text boxes

/// `ShowTextEditor`: edit an existing text annotation in place (it is hidden meanwhile).
pub fn show_text_editor(e: &mut Editor, id: AnnotationId) {
    let Some(text) = e
        .annotation(id)
        .and_then(|a| a.text_data())
        .map(|t| t.text.clone())
    else {
        return;
    };
    e.text_editing = Some(super::TextEditing {
        id,
        text,
        creating: false,
        balloon: false,
        drawn: false,
    });
}

/// An empty balloon too small to write in grows to 200 by 100. One with words in it stays
/// (not upstream, where it grew each time it was clicked with the right button, pasted or
/// duplicated).
fn grow_to_write(a: &mut Annotation) {
    let b = a.bounds();
    let empty = a.text_data().is_none_or(|t| t.text.is_empty());
    if !empty || (b.width() >= 50.0 && b.height() >= 30.0) {
        return;
    }
    a.start = b.top_left();
    a.end = a.start.offset(b.width().max(200.0), b.height().max(100.0));
    let tail_enabled = matches!(&a.kind, Kind::SpeechBalloon(d) if d.tail_enabled);
    let near_start = matches!(&a.kind, Kind::SpeechBalloon(d)
        if (d.tail_point.x - a.start.x).abs() < 1.0 && (d.tail_point.y - a.start.y).abs() < 1.0);
    if tail_enabled && (!model::balloon_has_tail_point(a) || near_start) {
        let p = model::balloon_default_tail_point(a);
        set_balloon_tail(a, p);
    }
}

/// `ShowSpeechBalloonTextEditor`.
pub fn show_balloon_text_editor(e: &mut Editor, id: AnnotationId) {
    let Some(mut a) = e.annotation(id).cloned() else {
        return;
    };
    grow_to_write(&mut a);
    e.edit_annotation("size", a);
    let text = e.annotation(id).and_then(|a| a.text_data());
    let text = text.map(|t| t.text.clone()).unwrap_or_default();
    e.text_editing = Some(super::TextEditing {
        id,
        text,
        creating: false,
        balloon: true,
        drawn: false,
    });
    e.invalidate();
}

/// The text box lost focus (or Enter/Escape): `OnCreationLostFocus`, `CompleteEditing`,
/// the balloon editor's `LostFocus`.
pub fn commit_text_edit(e: &mut Editor) {
    let Some(edit) = e.text_editing.take() else {
        return;
    };
    if edit.creating {
        let Some(mut a) = e.input.pending.take().filter(|p| p.id == edit.id) else {
            return;
        };
        if edit.text.trim().is_empty() {
            e.invalidate();
            return;
        }
        if let Some(t) = a.text_data_mut() {
            t.text = edit.text.clone();
        }
        // `MeasureNaturalSize`, then the control's desired size (at least the bounds).
        let (w, h) = model::natural_text_size(&a);
        a.end = Point::new(a.start.x + w, a.start.y + h);
        let id = a.id;
        e.core.add_annotation(a);
        set_selected_shape(e, id);
        e.pump();
        return;
    }
    // Not upstream, where a text without a word stayed: nobody saw it, and clicks on what
    // is under it took hold of it.
    if !edit.balloon && edit.text.trim().is_empty() {
        e.core.remove_annotation(edit.id);
        if e.input.sel.selected == Some(edit.id) {
            clear_selection(e);
        }
        e.pump();
        e.invalidate();
        return;
    }
    if let Some(mut a) = e.core.annotation(edit.id).cloned()
        && let Some(t) = a.text_data_mut()
        && t.text != edit.text
    {
        t.text = edit.text;
        if !edit.drawn {
            e.core.close_edit();
        }
        e.edit_annotation("text", a);
        e.core.close_edit();
    }
    e.invalidate();
}

// ---------------------------------------------------------------------------- crop

/// `ComputeAutoCropRect`: the content bounds when they are smaller than the image.
fn auto_crop_rect(e: &Editor) -> Rect {
    let full = e.canvas_rect();
    let Some(source) = e.core.source() else {
        return full;
    };
    let corner = *source.get_pixel(0, 0);
    match crate::ops::content_bounds(source, corner, 10) {
        Some((min_x, min_y, max_x, max_y)) => {
            let w = max_x - min_x + 1;
            let h = max_y - min_y + 1;
            if w >= source.width() && h >= source.height() {
                full
            } else {
                Rect::from_xywh(min_x as f32, min_y as f32, w as f32, h as f32)
            }
        }
        None => full,
    }
}

/// `ActivateCropToFullImage`.
pub fn activate_crop_to_full_image(e: &mut Editor) {
    if !e.has_image() {
        return;
    }
    let rect = auto_crop_rect(e);
    e.input.crop = CropState {
        active: true,
        rect: Some(rect),
        quick: false,
        dragging: None,
        canvas: e.core.canvas_size(),
    };
    e.invalidate();
}

/// The picture changed while its area to crop was on the canvas: one of another size gets
/// an area of its own, as when the tool was picked. Not upstream, where the area of the old
/// one stayed: Enter after "Rotate 90" cut off what stood out past it.
pub(super) fn refresh_crop(e: &mut Editor) {
    if e.input.crop.active && e.input.crop.canvas != e.core.canvas_size() {
        activate_crop_to_full_image(e);
    }
}

/// `CancelCrop`: true when a crop was showing.
pub fn cancel_crop(e: &mut Editor) -> bool {
    let showing = e.input.crop.active || e.input.crop.rect.is_some();
    e.input.crop = CropState::default();
    if showing {
        e.invalidate();
    }
    showing
}

/// `TryConfirmCrop`.
pub fn confirm_crop(e: &mut Editor) -> bool {
    if !e.input.crop.active {
        return false;
    }
    perform_crop(e);
    true
}

fn perform_crop(e: &mut Editor) {
    let Some(r) = e.input.crop.rect else {
        return;
    };
    e.input.crop = CropState::default();
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let x = r.left.round();
    let y = r.top.round();
    let w = r.width().round();
    let h = r.height().round();
    if w > 0.0 && h > 0.0 && e.core.crop(Rect::from_xywh(x, y, w, h)) {
        e.pump();
        e.image_cropped_notification();
    }
    e.invalidate();
}

/// `ComputeCropHandleResizedRect`.
fn crop_resized(
    handle: CropHandle,
    start: Point,
    current: Point,
    original: Rect,
    w: f32,
    h: f32,
) -> Rect {
    let clamp = |v: f32, lo: f32, hi: f32| if hi < lo { lo } else { v.clamp(lo, hi) };
    let (mut left, mut top, mut right, mut bottom) =
        (original.left, original.top, original.right, original.bottom);
    let cx = clamp(current.x, 0.0, w);
    let cy = clamp(current.y, 0.0, h);
    match handle {
        CropHandle::TopLeft => {
            left = clamp(cx, 0.0, right - MIN_CROP_SIZE);
            top = clamp(cy, 0.0, bottom - MIN_CROP_SIZE);
        }
        CropHandle::TopCenter => top = clamp(cy, 0.0, bottom - MIN_CROP_SIZE),
        CropHandle::TopRight => {
            right = clamp(cx, left + MIN_CROP_SIZE, w);
            top = clamp(cy, 0.0, bottom - MIN_CROP_SIZE);
        }
        CropHandle::RightCenter => right = clamp(cx, left + MIN_CROP_SIZE, w),
        CropHandle::BottomRight => {
            right = clamp(cx, left + MIN_CROP_SIZE, w);
            bottom = clamp(cy, top + MIN_CROP_SIZE, h);
        }
        CropHandle::BottomCenter => bottom = clamp(cy, top + MIN_CROP_SIZE, h),
        CropHandle::BottomLeft => {
            left = clamp(cx, 0.0, right - MIN_CROP_SIZE);
            bottom = clamp(cy, top + MIN_CROP_SIZE, h);
        }
        CropHandle::LeftCenter => left = clamp(cx, 0.0, right - MIN_CROP_SIZE),
        CropHandle::Move => {
            let dx = current.x - start.x;
            let dy = current.y - start.y;
            let nl = clamp(original.left + dx, 0.0, (w - original.width()).max(0.0));
            let nt = clamp(original.top + dy, 0.0, (h - original.height()).max(0.0));
            return Rect::from_xywh(nl, nt, original.width(), original.height());
        }
    }
    left = clamp(left, 0.0, w - MIN_CROP_SIZE);
    top = clamp(top, 0.0, h - MIN_CROP_SIZE);
    right = clamp(right, left + MIN_CROP_SIZE, w);
    bottom = clamp(bottom, top + MIN_CROP_SIZE, h);
    Rect::from_xywh(
        left,
        top,
        MIN_CROP_SIZE.max(right - left),
        MIN_CROP_SIZE.max(bottom - top),
    )
}

/// The crop handle under the point (`Crop_*` hit areas, scaled to `scale` points per
/// image pixel since they keep their size on screen... they are drawn in image space).
pub fn hit_crop_handle(e: &Editor, p: Point) -> Option<CropHandle> {
    let r = e.input.crop.rect?;
    CropHandle::HANDLES.into_iter().rev().find(|h| {
        let c = h.position(&r);
        let (w, hh) = h.hit_size();
        (p.x - c.x).abs() <= w / 2.0 && (p.y - c.y).abs() <= hh / 2.0
    })
}

/// The "Crop" button's rectangle under the crop area (above it when there is no room).
pub fn crop_button_rect(e: &Editor, size: (f32, f32)) -> Option<Rect> {
    let r = e.input.crop.rect?;
    if !e.input.crop.active {
        return None;
    }
    let (bw, bh) = size;
    let x = r.left + (r.width() - bw) / 2.0;
    let canvas_h = e.core.canvas_size().1;
    let below = r.bottom + 10.0;
    let above = r.top - 10.0 - bh;
    let y = if below + bh <= canvas_h { below } else { above };
    Some(Rect::from_xywh(x, y, bw, bh))
}

// ---------------------------------------------------------------------------- input

fn clamp_to_canvas(e: &Editor, p: Point) -> Point {
    let (w, h) = e.core.canvas_size();
    Point::new(p.x.clamp(0.0, w), p.y.clamp(0.0, h))
}

/// `ShouldClearSelectionOnMouseDrawStart`.
fn clears_selection_on_draw(tool: EditorTool) -> bool {
    !matches!(
        tool,
        EditorTool::Select | EditorTool::Image | EditorTool::Emoji
    )
}

/// `ApplyShadowOptions`.
fn apply_shadow(e: &Editor, a: &mut Annotation) {
    a.shadow.enabled = e.tools.shadow_enabled;
    a.shadow.color = e.options.shadow_color_hex.clone();
    a.shadow.blur_radius = e.options.shadow_blur_radius;
    a.shadow.opacity = e.options.shadow_opacity;
    a.shadow.offset_x = e.options.shadow_offset_x;
    a.shadow.offset_y = e.options.shadow_offset_y;
}

/// `OnCanvasPointerPressed`.
pub fn pointer_pressed(e: &mut Editor, p: Point, button: Button, m: Modifiers, clicks: u32) {
    if !e.has_image() || e.modal.is_some() {
        return;
    }
    if button == Button::Middle {
        return; // panning is the view's
    }
    let tool = e.tools.active_tool;
    if e.input.drawing
        && button == Button::Right
        && matches!(tool, EditorTool::Crop | EditorTool::CutOut)
    {
        cancel_drawing(e);
        return;
    }
    if e.input.crop.active && button == Button::Right && tool == EditorTool::Crop {
        cancel_crop(e);
        return;
    }
    if button == Button::Right {
        if let Some(hit) = hit_test_shape(e, p)
            && e.input.sel.selected != Some(hit)
        {
            set_selected_shape(e, hit);
        }
        e.input.context_menu = Some(p);
        return;
    }
    if e.input.crop.active {
        if let Some(handle) = hit_crop_handle(e, p) {
            let rect = e.input.crop.rect.unwrap_or_default();
            e.input.crop.dragging = Some((handle, p, rect));
            return;
        }
        if let Some(rect) = e.input.crop.rect {
            if clicks == 2 && rect.contains_inclusive(p) {
                confirm_crop(e);
                return;
            }
            if rect.contains_inclusive(p) {
                e.input.crop.dragging = Some((CropHandle::Move, p, rect));
                return;
            }
        }
        cancel_crop(e);
    }
    if selection_pressed(e, p, m, clicks) {
        return;
    }
    if clears_selection_on_draw(tool) {
        clear_selection(e);
    } else {
        e.input.sel.hovered = None;
    }
    let point = if matches!(
        tool,
        EditorTool::Crop | EditorTool::CutOut | EditorTool::SmartEraser
    ) {
        clamp_to_canvas(e, p)
    } else {
        p
    };
    e.input.start_point = point;
    e.input.last_draw_point = point;
    e.input.moving_during_creation = false;
    e.input.ctrl_held_during_draw = m.ctrl;
    e.input.drawing = true;
    e.input.pending_index = None;
    let start = point;
    let t = e.tools.clone();
    match tool {
        EditorTool::Crop => {
            if e.options.quick_crop {
                e.input.crop = CropState {
                    active: false,
                    rect: Some(Rect::from_xywh(start.x, start.y, 0.0, 0.0)),
                    quick: true,
                    ..CropState::default()
                };
            } else if !e.input.crop.active {
                activate_crop_to_full_image(e);
            }
            return;
        }
        EditorTool::CutOut => {
            e.input.cut_out = Some(CutOutState::default());
            return;
        }
        EditorTool::Image => {
            e.input.drawing = false;
            e.request(Request::InsertImage);
            return;
        }
        _ => {}
    }
    let pending = match tool {
        EditorTool::Rectangle => {
            let mut a = Annotation::rectangle();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.set_border_style(t.border_style);
            a.fill_color = t.fill_color.clone();
            if let Kind::Rectangle { corner_radius, .. } = &mut a.kind {
                *corner_radius = t.corner_radius;
            }
            a.start = start;
            a.end = start;
            apply_shadow(e, &mut a);
            Some(a)
        }
        EditorTool::Ellipse => {
            let mut a = Annotation::ellipse();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.set_border_style(t.border_style);
            a.fill_color = t.fill_color.clone();
            a.start = start;
            a.end = start;
            apply_shadow(e, &mut a);
            Some(a)
        }
        EditorTool::Line => {
            let mut a = Annotation::line();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.set_border_style(t.border_style);
            a.start = start;
            a.end = start;
            apply_shadow(e, &mut a);
            Some(a)
        }
        EditorTool::Arrow => {
            let mut a = Annotation::arrow();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            model::set_arrow_style(&mut a, t.arrow_style);
            a.start = start;
            a.end = start;
            apply_shadow(e, &mut a);
            Some(a)
        }
        EditorTool::Cursor => {
            let Some(bitmap) = crate::cursor::annotation_bitmap(t.cursor_type) else {
                e.input.drawing = false;
                return;
            };
            let mut a = Annotation::cursor(t.cursor_type);
            a.start = start;
            a.end = Point::new(
                start.x + bitmap.width() as f32,
                start.y + bitmap.height() as f32,
            );
            a.set_image(Some(bitmap));
            Some(a)
        }
        EditorTool::Text => {
            begin_text(e, start);
            return;
        }
        EditorTool::Spotlight => {
            let mut a = Annotation::spotlight();
            let opacity = (t.effect_strength / tools_max(EditorTool::Spotlight) * 255.0)
                .clamp(0.0, 255.0) as u8;
            a.start = start;
            a.end = start;
            if let Kind::Spotlight(s) = &mut a.kind {
                s.canvas_size = e.core.canvas_size();
                s.darken_opacity = opacity;
                s.blur_amount = t.spotlight_blur;
                s.is_ellipse = t.effect_ellipse;
            }
            Some(a)
        }
        EditorTool::Blur | EditorTool::Pixelate | EditorTool::Magnify | EditorTool::Highlight => {
            let kind = match tool {
                EditorTool::Blur => EffectKind::Blur,
                EditorTool::Pixelate => EffectKind::Pixelate,
                EditorTool::Magnify => EffectKind::Magnify,
                _ => EffectKind::Highlight,
            };
            let mut a = Annotation::effect(kind);
            a.start = start;
            a.end = start;
            if let Some(d) = a.effect_data_mut() {
                if kind != EffectKind::Highlight {
                    d.amount = t.effect_strength;
                }
                if kind == EffectKind::Magnify {
                    d.is_ellipse = t.effect_ellipse;
                }
            }
            if kind == EffectKind::Highlight {
                a.fill_color = t.fill_color.clone();
                e.input.pending_index = Some(e.place_in_list(&a));
            }
            e.input.is_creating_effect = true;
            Some(a)
        }
        EditorTool::SpeechBalloon => {
            let mut fill = t.fill_color.clone();
            if fill.is_empty() || fill == "#00000000" || fill == "Transparent" {
                let stroke = crate::color::Color::parse(&t.selected_color);
                let light = stroke.map(|c| c.luminance() > 0.5).unwrap_or(true);
                fill = if light { "#FF000000" } else { "#FFFFFFFF" }.to_string();
            }
            let mut a = Annotation::speech_balloon();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.fill_color = fill;
            if let Kind::SpeechBalloon(b) = &mut a.kind {
                b.text.text_color = t.text_color.clone();
                b.text.font_size = t.font_size;
                b.text.font_family = t.font_family.clone();
                b.text.bold = t.text_bold;
                b.text.italic = t.text_italic;
                b.text.align = t.text_align;
                b.corner_radius = t.corner_radius;
                b.tail_enabled = t.speech_balloon_tail;
            }
            a.start = start;
            a.end = start;
            apply_shadow(e, &mut a);
            Some(a)
        }
        EditorTool::Step => {
            let mut a = Annotation::number();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.fill_color = t.fill_color.clone();
            if let Kind::Number(n) = &mut a.kind {
                n.text_color = t.text_color.clone();
                n.font_size = t.font_size;
                n.bold = t.text_bold;
                n.step_type = t.step_type;
                n.tail_enabled = t.speech_balloon_tail;
                n.number = t.number_counter;
            }
            a.start = start;
            apply_shadow(e, &mut a);
            e.tools.number_counter += 1;
            Some(a)
        }
        EditorTool::SmartEraser => {
            let mut a = Annotation::smart_eraser();
            a.start = start;
            a.end = start;
            if let Some(source) = e.core.source() {
                model::configure_smart_eraser(&mut a, source);
            }
            Some(a)
        }
        EditorTool::Freehand => {
            let mut a = Annotation::freehand();
            a.stroke_color = t.selected_color.clone();
            a.stroke_width = t.stroke_width as f32;
            a.set_border_style(t.border_style);
            if let Some(points) = a.freehand_points_mut() {
                points.push(start);
            }
            apply_shadow(e, &mut a);
            Some(a)
        }
        _ => None,
    };
    e.input.pending = pending;
    e.invalidate();
}

fn tools_max(tool: EditorTool) -> f32 {
    super::tools::max_effect_strength(tool)
}

/// `HandleTextTool`: a text box at the click; the annotation is made when it closes.
fn begin_text(e: &mut Editor, start: Point) {
    let t = e.tools.clone();
    let mut text_color = t.text_color.clone();
    if crate::color::Color::parse(&text_color).is_some_and(|c| c.a == 0) {
        let fallback = e.options.text_text_color();
        text_color = fallback.to_hex_argb();
        e.set_text_color(&text_color.clone());
    }
    let mut a = Annotation::text();
    a.stroke_color = t.selected_color.clone();
    a.fill_color = t.fill_color.clone();
    a.stroke_width = t.stroke_width as f32;
    if let Some(d) = a.text_data_mut() {
        d.text_color = text_color;
        d.font_size = t.font_size;
        d.font_family = t.font_family.clone();
        d.align = t.text_align;
        d.bold = t.text_bold;
        d.italic = t.text_italic;
    }
    a.start = start;
    a.end = start;
    apply_shadow(e, &mut a);
    let id = a.id;
    e.input.pending = Some(a);
    e.input.drawing = false;
    e.text_editing = Some(super::TextEditing {
        id,
        text: String::new(),
        creating: true,
        balloon: false,
        drawn: false,
    });
    e.invalidate();
}

/// `CancelActiveRegionDrawing`: what is being drawn is dropped.
pub(super) fn cancel_drawing(e: &mut Editor) {
    if e.input.crop.active {
        cancel_crop(e);
    }
    if e.input.crop.quick {
        e.input.crop = CropState::default();
    }
    e.input.cut_out = None;
    e.input.pending = None;
    e.input.pending_index = None;
    e.input.is_creating_effect = false;
    e.input.drawing = false;
    e.input.moving_during_creation = false;
    e.input.ctrl_held_during_draw = false;
    // A step takes its number at the press.
    e.recalculate_number_counter();
    e.invalidate();
}

/// Escape in the middle of a drag: as if the button had not been pressed. False when there
/// is none. Not upstream, where Escape left the drag to go on and closed the editor under
/// the shape being drawn, or only dropped the selection of the one being moved.
pub fn cancel_drag(e: &mut Editor) -> bool {
    if e.input.drawing {
        cancel_drawing(e);
        return true;
    }
    if let Some((_, _, rect)) = e.input.crop.dragging.take() {
        e.input.crop.rect = Some(rect);
        e.invalidate();
        return true;
    }
    if e.input.sel.dragging_handle.is_none() && !e.input.sel.dragging_shape {
        return false;
    }
    e.input.sel.dragging_handle = None;
    e.input.sel.dragging_shape = false;
    // The press closed the edit before, so an open one is the drag's.
    if e.core.cancel_edit() {
        let selected = e.input.sel.selected;
        e.pump();
        e.keep_selected(selected);
    }
    true
}

/// The release will not get here: a dialog came up in the middle of the drag. A shape half
/// drawn is dropped, one that was moved or resized stays where it is; the drag went on
/// without a button held once the dialog was closed.
pub(crate) fn abandon_drag(e: &mut Editor) {
    if e.input.drawing {
        cancel_drawing(e);
    }
    e.input.crop.dragging = None;
    selection_released(e);
}

/// `CanMoveShapeDuringCreation`.
fn can_move_during_creation(a: &Annotation) -> bool {
    matches!(
        a.kind,
        Kind::Rectangle { .. }
            | Kind::SmartEraser { .. }
            | Kind::Ellipse { .. }
            | Kind::Effect(_)
            | Kind::SpeechBalloon(_)
            | Kind::Spotlight(_)
            | Kind::Freehand { .. }
            | Kind::Line { .. }
            | Kind::Arrow { .. }
    )
}

/// `OnCanvasPointerMoved`. `left_down`/`right_down` are the buttons held.
pub fn pointer_moved(e: &mut Editor, p: Point, right_down: bool, m: Modifiers) {
    if !e.has_image() {
        return;
    }
    if !e.input.drawing && selection_moved(e, p, m) {
        return;
    }
    if let Some((handle, start, rect)) = e.input.crop.dragging {
        let (w, h) = e.core.canvas_size();
        e.input.crop.rect = Some(crop_resized(handle, start, p, rect, w, h));
        e.invalidate();
        return;
    }
    if !e.input.drawing {
        return;
    }
    let tool = e.tools.active_tool;
    let mut current = p;
    if matches!(
        tool,
        EditorTool::Crop | EditorTool::CutOut | EditorTool::SmartEraser
    ) {
        if matches!(tool, EditorTool::Crop | EditorTool::CutOut) && right_down {
            cancel_drawing(e);
            return;
        }
        current = clamp_to_canvas(e, current);
    }
    if tool == EditorTool::CutOut {
        move_cut_out(e, current);
        return;
    }
    if tool == EditorTool::Crop {
        if e.input.crop.quick {
            let start = e.input.start_point;
            let mut left = start.x.min(current.x);
            let mut top = start.y.min(current.y);
            let mut w = (current.x - start.x).abs();
            let mut h = (current.y - start.y).abs();
            if m.shift {
                w = w.max(h);
                h = w;
                if current.x < start.x {
                    left = start.x - w;
                }
                if current.y < start.y {
                    top = start.y - h;
                }
            }
            e.input.crop.rect = Some(Rect::from_xywh(left, top, w, h));
            e.invalidate();
        }
        return;
    }
    if e.input.pending.is_none() {
        return;
    }
    if !m.ctrl {
        e.input.moving_during_creation = false;
    } else if e
        .input
        .pending
        .as_ref()
        .is_some_and(can_move_during_creation)
        && (e.input.moving_during_creation || !e.input.ctrl_held_during_draw)
    {
        move_during_creation(e, current);
        e.input.moving_during_creation = true;
        e.input.last_draw_point = current;
        e.input.ctrl_held_during_draw = true;
        return;
    }
    let start = e.input.start_point;
    let mut left = start.x.min(current.x);
    let mut top = start.y.min(current.y);
    let mut width = (current.x - start.x).abs();
    let mut height = (current.y - start.y).abs();
    if m.shift {
        width = width.max(height);
        height = width;
        if current.x < start.x {
            left = start.x - width;
        }
        if current.y < start.y {
            top = start.y - height;
        }
    }
    let Some(mut a) = e.input.pending.take() else {
        return;
    };
    let mut refresh = false;
    match &mut a.kind {
        Kind::Freehand { points, .. } => points.push(current),
        Kind::Rectangle { .. }
        | Kind::Ellipse { .. }
        | Kind::Effect(_)
        | Kind::SmartEraser { .. }
        | Kind::Spotlight(_)
        | Kind::SpeechBalloon(_) => {
            a.start = Point::new(left, top);
            a.end = Point::new(left + width, top + height);
            refresh = a.is_effect() && e.input.is_creating_effect;
            if a.is_smart_eraser() {
                // `UpdateSmartEraserFill`: clamped to the image, then sampled.
                let b = a.bounds();
                let tl = clamp_to_canvas(e, b.top_left());
                let br = clamp_to_canvas(e, b.bottom_right());
                a.start = tl;
                a.end = br;
                if let Some(source) = e.core.source() {
                    model::configure_smart_eraser(&mut a, source);
                }
            }
        }
        Kind::Line { .. } | Kind::Arrow { .. } => {
            a.end = if m.shift {
                snap_45(start, current)
            } else {
                current
            };
        }
        Kind::Cursor { .. } => {
            let w = a.end.x - a.start.x;
            let h = a.end.y - a.start.y;
            a.start = current;
            a.end = Point::new(current.x + w.max(1.0), current.y + h.max(1.0));
        }
        Kind::Number(_) => a.start = current,
        _ => {}
    }
    let id = a.id;
    e.input.pending = Some(a);
    if refresh {
        e.refresh_effect(id);
    }
    e.input.last_draw_point = current;
    e.input.ctrl_held_during_draw = m.ctrl;
    e.invalidate();
}

/// `MoveShapeDuringCreation`.
fn move_during_creation(e: &mut Editor, current: Point) {
    let dx = current.x - e.input.last_draw_point.x;
    let dy = current.y - e.input.last_draw_point.y;
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    e.input.start_point = e.input.start_point.offset(dx, dy);
    let Some(a) = e.input.pending.as_mut() else {
        return;
    };
    a.start = a.start.offset(dx, dy);
    a.end = a.end.offset(dx, dy);
    match &mut a.kind {
        Kind::Freehand { points, .. } => {
            for p in points.iter_mut() {
                *p = p.offset(dx, dy);
            }
        }
        Kind::SpeechBalloon(b) if b.tail_initialized || b.tail_point != Point::default() => {
            b.tail_point = b.tail_point.offset(dx, dy);
            b.tail_initialized = true;
        }
        _ => {}
    }
    let id = a.id;
    if a.is_effect() {
        e.refresh_effect(id);
    }
    e.invalidate();
}

/// The cut-out preview while dragging (direction fixed after 15 pixels).
fn move_cut_out(e: &mut Editor, current: Point) {
    const THRESHOLD: f32 = 15.0;
    const PREVIEW: f32 = 30.0;
    let start = e.input.start_point;
    let (w, h) = e.core.canvas_size();
    let dx = (current.x - start.x).abs();
    let dy = (current.y - start.y).abs();
    let Some(cut) = e.input.cut_out.as_mut() else {
        return;
    };
    if dx < THRESHOLD && dy < THRESHOLD {
        cut.direction = None;
        cut.rect = Some(Rect::from_xywh(
            start.x - PREVIEW / 2.0,
            start.y - PREVIEW / 2.0,
            PREVIEW,
            PREVIEW,
        ));
        e.invalidate();
        return;
    }
    if dx > THRESHOLD || dy > THRESHOLD {
        cut.direction = Some(dx > dy);
    }
    if let Some(vertical) = cut.direction {
        cut.rect = Some(if vertical {
            Rect::from_xywh(start.x.min(current.x), 0.0, dx, h)
        } else {
            Rect::from_xywh(0.0, start.y.min(current.y), w, dy)
        });
    }
    e.invalidate();
}

/// `OnCanvasPointerReleased`.
pub fn pointer_released(e: &mut Editor, p: Point, button: Button, _m: Modifiers) {
    if button == Button::Middle || !e.has_image() {
        return;
    }
    if selection_released(e) {
        return;
    }
    if e.input.crop.dragging.take().is_some() {
        e.invalidate();
        return;
    }
    if !e.input.drawing {
        return;
    }
    e.input.drawing = false;
    e.input.moving_during_creation = false;
    e.input.ctrl_held_during_draw = false;
    let tool = e.tools.active_tool;
    if tool == EditorTool::Crop {
        let rect = e.input.crop.rect;
        match rect {
            Some(r) if r.width() >= MIN_SHAPE_SIZE && r.height() >= MIN_SHAPE_SIZE => {
                if e.options.quick_crop && e.input.crop.quick {
                    perform_crop(e);
                } else {
                    e.input.crop.active = true;
                    e.input.crop.quick = false;
                }
            }
            Some(_) => {
                cancel_crop(e);
            }
            None => {}
        }
        e.invalidate();
        return;
    }
    if tool == EditorTool::CutOut {
        perform_cut_out(e);
        return;
    }
    let Some(mut a) = e.input.pending.take() else {
        e.input.is_creating_effect = false;
        return;
    };
    if a.is_smart_eraser() {
        let b = a.bounds();
        a.start = clamp_to_canvas(e, b.top_left());
        a.end = clamp_to_canvas(e, b.bottom_right());
        if let Some(source) = e.core.source() {
            model::configure_smart_eraser(&mut a, source);
        }
    }
    let size_based = !matches!(
        tool,
        EditorTool::Step | EditorTool::Freehand | EditorTool::Text | EditorTool::Cursor
    );
    if size_based {
        let (w, h) = if a.is_smart_eraser() {
            let b = a.bounds();
            (b.width(), b.height())
        } else {
            (
                (p.x - e.input.start_point.x).abs(),
                (p.y - e.input.start_point.y).abs(),
            )
        };
        if w < MIN_SHAPE_SIZE && h < MIN_SHAPE_SIZE {
            e.input.is_creating_effect = false;
            e.invalidate();
            return;
        }
    }
    let id = a.id;
    let freehand = matches!(a.kind, Kind::Freehand { .. });
    let index = e.input.pending_index.take();
    e.input.is_creating_effect = false;
    // The shape is selected first, then added to the core (and its history).
    e.input.pending = Some(a);
    if !freehand {
        if e.input.pending.as_ref().is_some_and(|a| a.is_effect()) {
            e.refresh_effect(id);
        }
        let was_none = e.input.sel.selected.is_none();
        e.input.sel.selected = Some(id);
        e.input.sel.hovered = Some(id);
        if was_none {
            selection_changed(e, true);
        }
    }
    let mut a = e.input.pending.take().unwrap();
    let is_balloon = matches!(a.kind, Kind::SpeechBalloon(_));
    if is_balloon {
        grow_to_write(&mut a);
    }
    match index {
        Some(i) => e.core.insert_annotation(i, a),
        None => e.core.add_annotation(a),
    }
    if is_balloon && !freehand {
        show_balloon_text_editor(e, id);
        // Not upstream, where one undo left the balloon standing empty.
        if let Some(edit) = &mut e.text_editing {
            edit.drawn = true;
        }
        e.core.await_edit(crate::history::EditKey {
            annotation: id,
            what: "text",
        });
    }
    e.pump();
}

fn perform_cut_out(e: &mut Editor) {
    let Some(cut) = e.input.cut_out.take() else {
        return;
    };
    let (Some(rect), Some(vertical)) = (cut.rect, cut.direction) else {
        e.invalidate();
        return;
    };
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ok = if vertical {
        e.core.cut_out(
            rect.left.round() as i32,
            (rect.left + rect.width()).round() as i32,
            true,
        )
    } else {
        e.core.cut_out(
            rect.top.round() as i32,
            (rect.top + rect.height()).round() as i32,
            false,
        )
    };
    e.pump();
    if ok {
        e.image_cut_out_notification();
    }
}

/// `OnKeyUp` of the input controller: releasing Cmd stops moving the shape being drawn.
pub fn ctrl_released(e: &mut Editor) {
    if e.input.drawing {
        e.input.moving_during_creation = false;
        e.input.ctrl_held_during_draw = false;
    }
}

// ---------------------------------------------------------------------------- keys

/// `EditorView.OnKeyDown`: true when the key was used.
pub fn key_down(e: &mut Editor, key: egui::Key, m: egui::Modifiers) -> bool {
    use egui::Key;
    if e.text_editing.is_some() || e.modal.is_some() {
        return false;
    }
    let mods = Modifiers::from_egui(m);
    if mods.ctrl && !e.input.drawing {
        refresh_hover(e, mods);
    }
    let ctrl = m.command;
    if key == Key::Delete || (key == Key::Backspace && !ctrl && !m.shift) {
        if m.shift {
            if e.has_annotations() {
                e.clear_annotations();
                return true;
            }
            return false;
        }
        e.delete_selected();
        return true;
    }
    if key == Key::Backspace && m.shift && e.has_annotations() {
        e.clear_annotations();
        return true;
    }
    if ctrl && m.shift {
        if e.try_toolbar_hotkey(key, m) {
            return true;
        }
        match key {
            Key::Z => e.redo(),
            Key::C => {
                if !e.has_selection() {
                    return false;
                }
                e.copy_annotation();
            }
            Key::F => e.flatten(),
            Key::P => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::Print);
            }
            Key::S => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::SaveAs);
            }
            _ => return false,
        }
        return true;
    }
    if ctrl && !m.shift {
        if e.try_toolbar_hotkey(key, m) {
            return true;
        }
        match key {
            Key::Z => e.undo(),
            Key::Y => e.redo(),
            Key::H => e.show_toolbars = !e.show_toolbars,
            Key::X => e.cut_annotation(),
            Key::C => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::CopyImage);
            }
            Key::V => e.request(Request::Paste),
            Key::D => e.duplicate_selected(),
            Key::S => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::Save);
            }
            Key::N => e.modal_new_image(),
            Key::O => e.request(Request::OpenImage),
            Key::P => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::PinToScreen);
            }
            Key::U => {
                if !e.has_image() {
                    return false;
                }
                e.request(Request::Upload);
            }
            _ => return false,
        }
        return true;
    }
    if !m.alt && !ctrl {
        let step = if m.shift { 10.0 } else { 1.0 };
        let arrow = match key {
            Key::ArrowLeft => Some((-step, 0.0)),
            Key::ArrowRight => Some((step, 0.0)),
            Key::ArrowUp => Some((0.0, -step)),
            Key::ArrowDown => Some((0.0, step)),
            _ => None,
        };
        if let Some((dx, dy)) = arrow
            && e.has_selection()
        {
            move_selected(e, dx, dy);
            return true;
        }
        if m.shift {
            return e.try_toolbar_hotkey(key, m);
        }
        if e.try_toolbar_hotkey(key, m) {
            return true;
        }
        match key {
            Key::Home => e.bring_to_front(),
            Key::End => e.send_to_back(),
            Key::PageUp => e.bring_forward(),
            Key::PageDown => e.send_backward(),
            Key::Enter => {
                if confirm_crop(e) {
                    return true;
                }
                if e.config.show_task_buttons {
                    e.continue_task();
                    return true;
                }
                return false;
            }
            _ => return false,
        }
        return true;
    }
    false
}

/// `EditorView.OnKeyUp`: Escape closes a dialog, the effects panel, a crop, the
/// selection, or the editor, in that order.
pub fn key_up(e: &mut Editor, key: egui::Key, m: egui::Modifiers) -> bool {
    if key == egui::Key::Escape && !m.command && !m.shift && !m.alt {
        if e.modal.is_some() {
            e.close_modal();
            return true;
        }
        if e.is_effects_panel_open {
            e.close_effects_panel();
            return true;
        }
        if e.text_editing.is_some() {
            commit_text_edit(e);
            return true;
        }
        if cancel_crop(e) {
            return true;
        }
        if e.has_selection() {
            clear_selection(e);
            return true;
        }
        // `CancelCommand` in the task workflow, `ExitEditorCommand` otherwise: both close.
        e.request_close(false);
        return true;
    }
    false
}

impl Editor {
    /// `CloseModalCommand` (and the insert dialog's implicit cancel).
    pub fn close_modal(&mut self) {
        if matches!(self.modal, Some(Modal::InsertImage { .. })) {
            self.input.pending_insert = None;
        }
        self.modal = None;
    }

    /// `NewImageCommand`.
    pub fn modal_new_image(&mut self) {
        if self.asks_about_changes() {
            self.request(Request::NewImage);
        } else {
            self.show_new_image_dialog();
        }
    }

    pub fn show_new_image_dialog(&mut self) {
        self.modal = Some(Modal::NewImage(super::NewImageState::default()));
    }

    /// `RequestStartScreen`.
    pub fn show_start_screen(&mut self) {
        if matches!(self.modal, Some(Modal::StartScreen(_))) {
            return;
        }
        self.modal = Some(Modal::StartScreen(super::StartScreenState {
            recent_files: self.options.recent_image_files.clone(),
            ..super::StartScreenState::default()
        }));
    }

    /// `RemoveRecentImageFile`: off the remembered list and the open start screen's.
    pub fn remove_recent_image_file(&mut self, path: &str) {
        self.options.remove_recent_image_file(path);
        if let Some(Modal::StartScreen(s)) = &mut self.modal {
            s.recent_files.retain(|p| p != path);
        }
    }

    /// Shows a status line on the start screen (opening it when needed).
    pub fn start_screen_status(&mut self, message: &str) {
        self.show_start_screen();
        if let Some(Modal::StartScreen(s)) = &mut self.modal {
            s.status = Some(message.to_string());
            s.url_loading = false;
        }
    }

    /// The point where the pending text box sits, for the view.
    pub fn text_box_anchor(&self) -> Option<Point> {
        let edit = self.text_editing.as_ref()?;
        self.annotation(edit.id).map(|a| a.bounds().top_left())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorConfig;
    use crate::model::StepType;
    use crate::options::ImageEditorOptions;

    fn editor() -> Editor {
        crate::text::set_system_fonts_enabled(false);
        let mut e = Editor::new(ImageEditorOptions::default(), EditorConfig::default());
        e.load_image(
            RgbaImage::from_pixel(400, 300, image::Rgba([255, 255, 255, 255])),
            None,
        );
        e
    }

    fn drag(e: &mut Editor, from: Point, to: Point, m: Modifiers) {
        pointer_pressed(e, from, Button::Left, m, 1);
        let steps = 5;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            pointer_moved(
                e,
                Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t),
                false,
                m,
            );
        }
        pointer_released(e, to, Button::Left, m);
    }

    #[test]
    fn drawing_a_rectangle_adds_selects_and_records_it() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        assert_eq!(e.core.annotations().len(), 1);
        let a = &e.core.annotations()[0];
        assert_eq!(a.bounds(), Rect::new(10.0, 10.0, 110.0, 60.0));
        assert_eq!(e.selected(), Some(a.id));
        assert!(e.core.can_undo());
        assert!(e.is_dirty);
        e.undo();
        assert!(e.core.annotations().is_empty());
    }

    #[test]
    fn tiny_drags_are_discarded() {
        let mut e = editor();
        e.select_tool(EditorTool::Ellipse);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(12.0, 13.0),
            Modifiers::NONE,
        );
        assert!(e.core.annotations().is_empty());
    }

    /// A notch of the wheel goes to the next level, from whatever a picture fitted to the
    /// window is shown at. 100 % was passed over from 90 % and from 110 %.
    #[test]
    fn a_step_of_the_zoom_passes_no_level() {
        let mut e = editor();
        for (from, direction, to) in [
            (0.9, 1, 1.0),
            (1.1, -1, 1.0),
            (0.87, -1, 0.75),
            (0.3, -1, 0.25),
            (1.0, 1, 1.25),
            (1.0, -1, 0.75),
        ] {
            e.set_zoom(from);
            assert!(e.zoom_step(direction));
            assert_eq!(e.zoom, to, "from {from}");
        }
        e.set_zoom(4.0);
        assert!(!e.zoom_step(1));
    }

    /// A picture put below the image and the room made for it are one step. The first undo
    /// took the picture away and left the empty room.
    #[test]
    fn an_inserted_picture_and_its_room_are_undone_together() {
        use crate::editor::InsertPlacement;
        let mut e = editor();
        let red = RgbaImage::from_pixel(50, 60, image::Rgba([255, 0, 0, 255]));
        e.insert_external_image(red, None);
        e.insert_image_choice(Some(InsertPlacement::CanvasExpandDown));
        assert_eq!(e.image_size(), (400, 360));
        let id = e.core.annotations()[0].id;
        assert_eq!(e.selected(), Some(id));
        e.undo();
        assert_eq!(e.image_size(), (400, 300));
        assert!(e.core.annotations().is_empty());
        assert!(!e.core.can_undo());
        e.redo();
        assert_eq!(e.image_size(), (400, 360));
        assert_eq!(
            e.core.annotations()[0].bounds(),
            Rect::new(0.0, 300.0, 50.0, 360.0)
        );
    }

    /// Under a capture as long as a picture may be there is no more room: the inserted one
    /// goes to the middle. It went below the edge, where nobody could see or select it, and
    /// the notice said it was inserted.
    #[test]
    fn a_picture_there_is_no_room_for_is_put_where_it_is_seen() {
        use crate::editor::InsertPlacement;
        let most = modlight_core::image_decode::MAX_SIDE;
        let mut e = editor();
        e.load_image(RgbaImage::new(20, most - 5), None);
        e.insert_external_image(RgbaImage::new(10, 10), None);
        e.insert_image_choice(Some(InsertPlacement::CanvasExpandDown));
        assert_eq!(e.image_size(), (20, most - 5));
        let place = e.core.annotations()[0].bounds();
        assert!(place.bottom <= (most - 5) as f32, "{place:?}");
    }

    /// A picture turned, made larger or brought back while the crop tool has its area on it
    /// gets an area of its own. That of the old one stayed, and Enter cut off the rest.
    #[test]
    fn a_picture_turned_while_cropping_is_cropped_whole() {
        let mut e = editor();
        let area = |e: &Editor| e.input.crop.rect.map(|r| (r.width(), r.height()));
        e.options.quick_crop = false;
        e.select_tool(EditorTool::Crop);
        assert_eq!(area(&e), Some((400.0, 300.0)));
        e.run_effect("rotate_90_clockwise");
        assert_eq!(area(&e), Some((300.0, 400.0)));
        e.undo();
        assert_eq!(area(&e), Some((400.0, 300.0)));
        e.redo();
        assert!(confirm_crop(&mut e));
        assert_eq!(e.image_size(), (300, 400));
        // One set by hand stays on a picture of the same size.
        activate_crop_to_full_image(&mut e);
        let set = Rect::new(20.0, 30.0, 120.0, 90.0);
        e.input.crop.rect = Some(set);
        e.run_effect("invert");
        assert_eq!(e.input.crop.rect, Some(set));
    }

    /// A click of the pen leaves a dot, solid or dashed. It left a drawing of one point:
    /// an undo step and unsaved changes, with nothing to see and nothing to select.
    #[test]
    fn a_click_of_the_pen_is_a_dot() {
        use crate::model::BorderStyle;
        for style in [BorderStyle::Solid, BorderStyle::Dash] {
            let mut e = editor();
            e.select_tool(EditorTool::Freehand);
            e.set_selected_color("#FFFF0000");
            e.set_stroke_width(20);
            e.set_border_style(style, true);
            let place = Point::new(100.0, 100.0);
            pointer_pressed(&mut e, place, Button::Left, Modifiers::NONE, 1);
            pointer_released(&mut e, place, Button::Left, Modifiers::NONE);
            let picture = e.snapshot().unwrap();
            let red = image::Rgba([255, 0, 0, 255]);
            assert_eq!(*picture.get_pixel(100, 100), red, "{style:?}");
            assert_eq!(*picture.get_pixel(108, 100), red, "{style:?}");
            assert_eq!(picture.get_pixel(112, 100)[1], 255, "{style:?}");
            assert_eq!(picture.get_pixel(109, 109)[1], 255, "round, {style:?}");
            // And it can be taken hold of, over the whole of it.
            let id = e.core.annotations()[0].id;
            assert_eq!(hit_test_shape(&e, Point::new(108.0, 100.0)), Some(id));
            assert_eq!(hit_test_shape(&e, Point::new(130.0, 100.0)), None);
        }
    }

    #[test]
    fn shift_makes_squares_and_snaps_lines() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 40.0),
            shift,
        );
        assert_eq!(
            e.core.annotations()[0].bounds(),
            Rect::new(10.0, 10.0, 110.0, 110.0)
        );
        e.select_tool(EditorTool::Line);
        drag(
            &mut e,
            Point::new(200.0, 200.0),
            Point::new(300.0, 210.0),
            shift,
        );
        let line = e.core.annotations().last().unwrap();
        assert!((line.end.y - 200.0).abs() < 0.01);
    }

    #[test]
    fn select_drag_and_resize_with_handles() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        e.select_tool(EditorTool::Select);
        drag(
            &mut e,
            Point::new(50.0, 30.0),
            Point::new(70.0, 40.0),
            Modifiers::NONE,
        );
        let id = e.core.annotations()[0].id;
        assert_eq!(
            e.core.annotations()[0].bounds(),
            Rect::new(30.0, 20.0, 130.0, 70.0)
        );
        assert_eq!(e.selected(), Some(id));
        // The bottom-right handle stretches it.
        drag(
            &mut e,
            Point::new(130.0, 70.0),
            Point::new(150.0, 100.0),
            Modifiers::NONE,
        );
        assert_eq!(
            e.core.annotations()[0].bounds(),
            Rect::new(30.0, 20.0, 150.0, 100.0)
        );
        // A rotation handle 30 points above the top centre.
        let handles = selection_handles(&e);
        let rotate = handles
            .iter()
            .find(|(t, _)| *t == HandleTag::Rotate)
            .unwrap()
            .1;
        assert_eq!(rotate, Point::new(90.0, -10.0));
    }

    #[test]
    fn quick_crop_crops_on_release() {
        let mut e = editor();
        e.select_tool(EditorTool::Crop);
        drag(
            &mut e,
            Point::new(50.0, 40.0),
            Point::new(250.0, 140.0),
            Modifiers::NONE,
        );
        assert_eq!(e.image_size(), (200, 100));
        assert!(e.notification.is_some());
        e.undo();
        assert_eq!(e.image_size(), (400, 300));
    }

    #[test]
    fn cut_out_removes_a_strip() {
        let mut e = editor();
        e.select_tool(EditorTool::CutOut);
        drag(
            &mut e,
            Point::new(100.0, 50.0),
            Point::new(160.0, 55.0),
            Modifiers::NONE,
        );
        assert_eq!(e.image_size(), (340, 300));
    }

    #[test]
    fn steps_count_up_and_renumber_after_delete() {
        let mut e = editor();
        e.select_tool(EditorTool::Step);
        for x in [50.0, 120.0, 190.0] {
            pointer_pressed(
                &mut e,
                Point::new(x, 50.0),
                Button::Left,
                Modifiers::NONE,
                1,
            );
            pointer_released(&mut e, Point::new(x, 50.0), Button::Left, Modifiers::NONE);
        }
        let numbers: Vec<i32> = e
            .core
            .annotations()
            .iter()
            .map(|a| match &a.kind {
                Kind::Number(n) => n.number,
                _ => 0,
            })
            .collect();
        assert_eq!(numbers, vec![1, 2, 3]);
        assert_eq!(e.tools.number_counter, 4);
        let first = e.core.annotations()[0].id;
        set_selected_shape(&mut e, first);
        e.delete_selected();
        assert_eq!(e.tools.number_counter, 3);
    }

    /// Undoing a change of the steps' type puts the tool's back with them. It stayed, so
    /// picking the Step tool again gave the undone type to every step (and no Redo was
    /// left), and the next step was of another type than the rest.
    #[test]
    fn an_undone_step_type_stays_undone() {
        let mut e = editor();
        e.select_tool(EditorTool::Step);
        let step = |e: &mut Editor, x: f32| {
            let at = Point::new(x, 50.0);
            pointer_pressed(e, at, Button::Left, Modifiers::NONE, 1);
            pointer_released(e, at, Button::Left, Modifiers::NONE);
        };
        let types = |e: &Editor| -> Vec<StepType> {
            let steps = e.core.annotations().iter();
            steps
                .filter_map(|a| match &a.kind {
                    Kind::Number(n) => Some(n.step_type),
                    _ => None,
                })
                .collect()
        };
        step(&mut e, 50.0);
        step(&mut e, 120.0);
        let (before, after) = (e.tools.step_type, StepType::UppercaseLetter);
        assert_ne!(before, after);
        e.set_step_type(after);
        assert_eq!(types(&e), [after; 2]);
        e.undo();
        assert_eq!(types(&e), [before; 2]);
        e.select_tool(EditorTool::Select);
        e.select_tool(EditorTool::Step);
        assert_eq!(types(&e), [before; 2], "the undone type came back");
        assert_eq!((e.tools.step_type, e.options.step_type), (before, before));
        e.redo();
        assert_eq!(types(&e), [after; 2], "nothing left to redo");
        step(&mut e, 190.0);
        assert_eq!(types(&e), [after; 3]);
    }

    #[test]
    fn text_is_created_when_its_box_closes() {
        let mut e = editor();
        e.select_tool(EditorTool::Text);
        pointer_pressed(
            &mut e,
            Point::new(30.0, 30.0),
            Button::Left,
            Modifiers::NONE,
            1,
        );
        assert!(e.text_editing.is_some());
        assert!(e.core.annotations().is_empty());
        e.text_editing.as_mut().unwrap().text = "Hello".into();
        commit_text_edit(&mut e);
        assert_eq!(e.core.annotations().len(), 1);
        let a = &e.core.annotations()[0];
        assert!(a.bounds().width() > 100.0);
        assert_eq!(e.selected(), Some(a.id));
    }

    /// A small balloon with words in it stays as it is when it is clicked with the right
    /// button, duplicated or opened. It grew to 200 by 100 each time, and Undo did not know
    /// of it.
    #[test]
    fn a_small_balloon_does_not_grow_by_itself() {
        let mut e = editor();
        let mut balloon = Annotation::speech_balloon();
        (balloon.start, balloon.end) = (Point::new(50.0, 50.0), Point::new(90.0, 75.0));
        balloon.text_data_mut().unwrap().text = "1".into();
        let (id, size) = (balloon.id, balloon.bounds());
        e.core.add_annotation(balloon);
        e.pump();
        let p = Point::new(70.0, 60.0);
        pointer_pressed(&mut e, p, Button::Right, Modifiers::NONE, 1);
        assert_eq!(e.selected(), Some(id));
        commit_text_edit(&mut e);
        assert_eq!(e.annotation(id).unwrap().bounds(), size);
        e.duplicate_selected();
        commit_text_edit(&mut e);
        let copy = e.core.annotations()[1].bounds();
        assert_eq!((copy.width(), copy.height()), (40.0, 25.0));
        // An empty one still gets room to write in, and that is a step.
        e.clear_annotations();
        let mut empty = Annotation::speech_balloon();
        (empty.start, empty.end) = (Point::new(90.0, 75.0), Point::new(50.0, 50.0));
        let id = empty.id;
        e.core.add_annotation(empty);
        e.pump();
        set_selected_shape(&mut e, id);
        let grown = e.annotation(id).unwrap().bounds();
        assert_eq!(grown, Rect::new(50.0, 50.0, 250.0, 150.0));
        e.undo();
        assert_eq!(e.annotation(id).unwrap().bounds(), size);
    }

    /// A text all of whose words were deleted is deleted: it stayed, to be seen by nobody
    /// and in the way of clicks.
    #[test]
    fn a_text_emptied_is_gone() {
        let mut e = editor();
        let mut text = Annotation::text();
        (text.start, text.end) = (Point::new(50.0, 50.0), Point::new(150.0, 90.0));
        text.text_data_mut().unwrap().text = "Hello".into();
        let id = text.id;
        e.core.add_annotation(text);
        e.pump();
        set_selected_shape(&mut e, id);
        show_text_editor(&mut e, id);
        e.text_editing.as_mut().unwrap().text = " ".into();
        commit_text_edit(&mut e);
        assert!(e.core.annotations().is_empty());
        assert!(!e.has_selection());
        e.undo();
        let text = e.annotation(id).and_then(|a| a.text_data()).unwrap();
        assert_eq!(text.text, "Hello");
    }

    /// Undo takes back the last thing done to an annotation, one at a time, and leaves it
    /// selected. It used to take the annotation itself away, every move with it.
    #[test]
    fn moves_sizes_colours_and_texts_are_undone_one_by_one() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        let id = e.core.annotations()[0].id;
        let drawn = e.core.annotations()[0].clone();
        e.select_tool(EditorTool::Select);
        drag(
            &mut e,
            Point::new(50.0, 30.0),
            Point::new(70.0, 40.0),
            Modifiers::NONE,
        );
        let moved = e.core.annotations()[0].clone();
        // A second drag right after the first is a step of its own.
        drag(
            &mut e,
            Point::new(70.0, 40.0),
            Point::new(80.0, 40.0),
            Modifiers::NONE,
        );
        let moved_again = e.core.annotations()[0].clone();
        drag(
            &mut e,
            Point::new(140.0, 70.0),
            Point::new(150.0, 100.0),
            Modifiers::NONE,
        );
        let resized = e.core.annotations()[0].clone();
        assert_eq!(resized.bounds(), Rect::new(40.0, 20.0, 150.0, 100.0));
        e.set_selected_color("#FF00FF00");
        // A click without a move, and a value set to what it is, are no steps.
        drag(
            &mut e,
            Point::new(80.0, 40.0),
            Point::new(80.0, 40.0),
            Modifiers::NONE,
        );
        e.set_selected_color("#FF00FF00");
        for before in [&resized, &moved_again, &moved, &drawn] {
            e.undo();
            assert_eq!(&e.core.annotations()[0], before);
            assert_eq!(e.selected(), Some(id));
        }
        e.undo();
        assert!(e.core.annotations().is_empty());
        assert!(!e.core.can_undo());
        e.redo();
        assert_eq!(e.core.annotations(), std::slice::from_ref(&drawn));
        set_selected_shape(&mut e, id);
        for after in [&moved, &moved_again, &resized] {
            e.redo();
            assert_eq!(&e.core.annotations()[0], after);
            assert_eq!(e.selected(), Some(id));
        }
        e.redo();
        assert_eq!(e.core.annotations()[0].stroke_color, "#FF00FF00");
        // The toolbar shows what is selected now.
        e.undo();
        assert_eq!(e.tools.selected_color, resized.stroke_color);

        e.select_tool(EditorTool::Text);
        pointer_pressed(
            &mut e,
            Point::new(200.0, 200.0),
            Button::Left,
            Modifiers::NONE,
            1,
        );
        e.text_editing.as_mut().unwrap().text = "Hello".into();
        commit_text_edit(&mut e);
        let text = e.core.annotations().last().unwrap().id;
        show_text_editor(&mut e, text);
        e.text_editing.as_mut().unwrap().text = "Hello world".into();
        commit_text_edit(&mut e);
        e.undo();
        let now = e.annotation(text).unwrap().text_data().unwrap();
        assert_eq!(now.text, "Hello");
    }

    /// Arrow keys and a colour picked by dragging are one step, not one for each pixel or
    /// frame; changing another setting starts the next one.
    #[test]
    fn a_run_of_nudges_and_a_picked_colour_are_one_step_each() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        e.select_tool(EditorTool::Select);
        let id = e.core.annotations()[0].id;
        set_selected_shape(&mut e, id);
        let steps = e.core.history().undo_len();
        for _ in 0..30 {
            move_selected(&mut e, 1.0, 0.0);
        }
        assert_eq!(e.core.history().undo_len(), steps + 1);
        for green in 10..40 {
            e.set_selected_color(&format!("#FF00{green}00"));
        }
        e.set_stroke_width(9);
        assert_eq!(e.core.history().undo_len(), steps + 3);
        e.undo();
        e.undo();
        assert_eq!(e.core.annotations()[0].start, Point::new(40.0, 10.0));
        e.undo();
        assert_eq!(e.core.annotations()[0].start, Point::new(10.0, 10.0));
    }

    /// Clicking an annotation only reads its settings. The outline of a picture made
    /// smaller is not a whole number of pixels wide, and the click cut it down to one.
    #[test]
    fn selecting_changes_nothing_about_the_annotation() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        e.deselect();
        let (w, h) = e.image_size();
        assert!(e.core.resize_image(w * 7 / 10, h * 7 / 10));
        e.pump();
        let before = e.core.annotations()[0].clone();
        assert_ne!(before.stroke_width.fract(), 0.0);
        let steps = e.core.history().undo_len();
        e.is_dirty = false;
        set_selected_shape(&mut e, before.id);
        assert_eq!(e.core.annotations()[0], before);
        assert_eq!(e.core.history().undo_len(), steps);
        assert!(!e.is_dirty);
    }

    /// Edits (moving, resizing, restyling, retyping) are unsaved changes too: after a
    /// save, closing asks again instead of dropping them. Selecting an annotation changes
    /// nothing.
    #[test]
    fn edits_ask_before_closing() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        let id = e.core.annotations()[0].id;
        let saved = |e: &mut Editor| {
            e.is_dirty = false;
        };
        e.select_tool(EditorTool::Select);
        saved(&mut e);
        set_selected_shape(&mut e, id);
        assert!(!e.is_dirty, "selecting is not an edit");
        drag(
            &mut e,
            Point::new(50.0, 30.0),
            Point::new(70.0, 40.0),
            Modifiers::NONE,
        );
        assert!(e.is_dirty, "moved");

        saved(&mut e);
        drag(
            &mut e,
            Point::new(130.0, 70.0),
            Point::new(150.0, 90.0),
            Modifiers::NONE,
        );
        assert!(e.is_dirty, "resized");

        saved(&mut e);
        move_selected(&mut e, 1.0, 0.0);
        assert!(e.is_dirty, "nudged");

        saved(&mut e);
        e.set_selected_color("#FF00FF00");
        assert!(e.is_dirty, "recoloured");

        saved(&mut e);
        e.request_close(false);
        assert!(e.take_requests().contains(&Request::Close));

        e.select_tool(EditorTool::Text);
        pointer_pressed(
            &mut e,
            Point::new(200.0, 200.0),
            Button::Left,
            Modifiers::NONE,
            1,
        );
        e.text_editing.as_mut().unwrap().text = "Hello".into();
        commit_text_edit(&mut e);
        let text = e.core.annotations().last().unwrap().id;
        saved(&mut e);
        show_text_editor(&mut e, text);
        commit_text_edit(&mut e);
        assert!(!e.is_dirty, "opened and closed unchanged");
        show_text_editor(&mut e, text);
        e.text_editing.as_mut().unwrap().text = "Hello world".into();
        commit_text_edit(&mut e);
        assert!(e.is_dirty, "retyped");
        e.request_close(false);
        assert_eq!(e.modal, Some(Modal::Confirmation));
    }

    /// Closing the window asks about text that is still in its box, new or retyped, and the
    /// picture has it by then. Nothing took the focus from the box, so closing asked
    /// nothing and the text was gone.
    #[test]
    fn closing_asks_about_text_still_in_its_box() {
        let mut e = editor();
        let type_in = |e: &mut Editor, text: &str| {
            e.text_editing.as_mut().expect("a text box").text = text.into();
        };
        let in_picture = |e: &Editor| {
            let last = e.core.annotations().last();
            last.and_then(|a| a.text_data()).map(|t| t.text.clone())
        };
        e.select_tool(EditorTool::Text);
        let at = Point::new(30.0, 30.0);
        pointer_pressed(&mut e, at, Button::Left, Modifiers::NONE, 1);
        type_in(&mut e, " ");
        assert!(!e.asks_about_changes(), "nothing is lost");
        type_in(&mut e, "Hello");
        assert!(e.asks_about_changes());
        e.request_close(true);
        assert_eq!(e.modal, Some(Modal::Confirmation));
        assert_eq!(in_picture(&e).as_deref(), Some("Hello"));

        e.confirmation_answer(None);
        e.is_dirty = false;
        let id = e.core.annotations()[0].id;
        show_text_editor(&mut e, id);
        assert!(!e.asks_about_changes(), "opened, and nothing typed");
        type_in(&mut e, "Hello world");
        // Another picture in its place asks as well.
        e.request(Request::OpenImage);
        assert!(e.confirms_another_picture());
        assert_eq!(in_picture(&e).as_deref(), Some("Hello world"));
    }

    /// A duplicate or a pasted copy is the same shape 20 pixels away: a bent line's
    /// curve point and a step's or balloon's tail move with it.
    #[test]
    fn duplicates_and_pastes_keep_curves_and_tails() {
        let mut e = editor();
        let mut line = Annotation::line();
        line.start = Point::new(10.0, 100.0);
        line.end = Point::new(200.0, 100.0);
        model::set_curve_point(&mut line, Point::new(105.0, 150.0));
        let id = line.id;
        e.core.add_annotation(line);
        set_selected_shape(&mut e, id);
        e.duplicate_selected();
        let copy = e.core.annotations().last().unwrap();
        assert_ne!(copy.id, id);
        assert_eq!(copy.curve().unwrap().point, Point::new(125.0, 170.0));

        let mut step = Annotation::number();
        step.start = Point::new(50.0, 50.0);
        set_number_tail(&mut step, Point::new(90.0, 120.0));
        let id = step.id;
        e.core.add_annotation(step);
        set_selected_shape(&mut e, id);
        e.copy_annotation();
        e.paste_annotation();
        let pasted = e.core.annotations().last().unwrap();
        assert_eq!(pasted.start, Point::new(70.0, 70.0));
        assert_eq!(model::number_tail_handle(pasted), Point::new(110.0, 140.0));

        let mut balloon = Annotation::speech_balloon();
        balloon.start = Point::new(100.0, 100.0);
        balloon.end = Point::new(200.0, 150.0);
        set_balloon_tail(&mut balloon, Point::new(60.0, 220.0));
        let id = balloon.id;
        e.core.add_annotation(balloon);
        set_selected_shape(&mut e, id);
        commit_text_edit(&mut e);
        e.duplicate_selected();
        let copy = e.core.annotations().last().unwrap();
        assert_eq!(balloon_effective_tail_point(copy), Point::new(80.0, 240.0));
    }

    /// A copy of a highlight goes where a drawn one does, under the shapes: on top of them
    /// it hid the frame it was drawn in.
    #[test]
    fn a_copied_highlight_does_not_hide_the_shapes() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(20.0, 20.0),
            Point::new(200.0, 120.0),
            Modifiers::NONE,
        );
        e.select_tool(EditorTool::Highlight);
        drag(
            &mut e,
            Point::new(40.0, 40.0),
            Point::new(260.0, 90.0),
            Modifiers::NONE,
        );
        let order = |e: &Editor| -> Vec<EditorTool> {
            e.core.annotations().iter().map(|a| a.tool).collect()
        };
        assert_eq!(order(&e), [EditorTool::Highlight, EditorTool::Rectangle]);
        e.duplicate_selected();
        e.copy_annotation();
        e.paste_annotation();
        let highlights = [EditorTool::Highlight; 3];
        assert_eq!(order(&e)[..3], highlights);
        assert_eq!(order(&e)[3], EditorTool::Rectangle);
        // Each copy over the one it was made from.
        let left: Vec<f32> = e.core.annotations()[..3]
            .iter()
            .map(|a| a.start.x)
            .collect();
        assert_eq!(left, [40.0, 60.0, 80.0]);
    }

    /// The options of the tool in hand stay its own when something another tool drew is
    /// clicked with the right button or pasted. The highlighter took the clear fill of a
    /// frame and drew nothing from then on; the blur took the strength of a magnifier.
    #[test]
    fn another_kinds_options_are_not_the_tools() {
        let mut e = editor();
        let mut draw = |tool: EditorTool, from: Point, to: Point| {
            e.select_tool(tool);
            drag(&mut e, from, to, Modifiers::NONE);
        };
        draw(
            EditorTool::Rectangle,
            Point::new(20.0, 20.0),
            Point::new(120.0, 80.0),
        );
        draw(
            EditorTool::Magnify,
            Point::new(200.0, 20.0),
            Point::new(280.0, 80.0),
        );
        let on_the_frame = Point::new(20.0, 50.0);
        let on_the_magnifier = Point::new(240.0, 50.0);

        e.select_tool(EditorTool::Highlight);
        let yellow = e.tools.fill_color.clone();
        let right = |e: &mut Editor, p: Point| {
            pointer_pressed(e, p, Button::Right, Modifiers::NONE, 1);
            pointer_released(e, p, Button::Right, Modifiers::NONE);
        };
        right(&mut e, on_the_frame);
        assert_eq!(
            e.vm_selected_annotation().unwrap().tool,
            EditorTool::Rectangle
        );
        assert_eq!(e.tools.fill_color, yellow);
        e.copy_annotation();
        e.paste_annotation();
        assert_eq!(e.tools.fill_color, yellow);
        assert_eq!(e.options.highlight_fill_color_hex, yellow);

        e.select_tool(EditorTool::Blur);
        let strength = e.tools.effect_strength;
        right(&mut e, on_the_magnifier);
        assert_eq!(
            e.vm_selected_annotation().unwrap().tool,
            EditorTool::Magnify
        );
        assert_eq!(e.tools.effect_strength, strength);
        assert_eq!(e.options.blur_strength, strength);

        // With the Select tool the options are those of what is selected.
        e.select_tool(EditorTool::Select);
        right(&mut e, on_the_magnifier);
        assert_ne!(e.tools.effect_strength, strength);
    }

    /// What is added while the Crop tool is active (an inserted picture or emoji, a
    /// paste, a duplicate) is one undo step like anywhere else.
    #[test]
    fn additions_with_the_crop_tool_active_can_be_undone() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(60.0, 60.0),
            Modifiers::NONE,
        );
        let rectangle = e.core.annotations()[0].id;
        set_selected_shape(&mut e, rectangle);
        e.copy_annotation();
        e.select_tool(EditorTool::Crop);
        e.paste_annotation();
        assert_eq!(e.core.annotations().len(), 2);
        e.undo();
        assert_eq!(
            e.core.annotations().len(),
            1,
            "the paste was not undone alone"
        );

        e.select_tool(EditorTool::Crop);
        e.insert_image_annotation(Arc::new(RgbaImage::new(10, 10)), None, false);
        assert_eq!(e.core.annotations().len(), 2);
        e.undo();
        assert_eq!(e.core.annotations().len(), 1, "the inserted picture stayed");
        assert_eq!(e.core.annotations()[0].id, rectangle);
    }

    /// Home, End, Page Up and Page Down move the selected annotation only. After an
    /// undo the core still remembered the annotation selected when its memento was
    /// made, while nothing showed as selected; the keys reordered that one.
    #[test]
    fn z_order_keys_need_a_selection() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(60.0, 60.0),
            Modifiers::NONE,
        );
        drag(
            &mut e,
            Point::new(100.0, 10.0),
            Point::new(160.0, 60.0),
            Modifiers::NONE,
        );
        let order: Vec<AnnotationId> = e.core.annotations().iter().map(|a| a.id).collect();
        set_selected_shape(&mut e, order[0]);
        e.delete_selected();
        e.undo();
        assert_eq!(e.selected(), None);
        for key in [
            egui::Key::Home,
            egui::Key::End,
            egui::Key::PageUp,
            egui::Key::PageDown,
        ] {
            key_down(&mut e, key, egui::Modifiers::NONE);
            let now: Vec<AnnotationId> = e.core.annotations().iter().map(|a| a.id).collect();
            assert_eq!(now, order, "{key:?} reordered an unselected annotation");
        }
        assert!(e.core.can_redo(), "the undo was replaced by a reorder");
    }

    #[test]
    fn auto_copy_asks_for_one_plain_copy_per_change() {
        let mut e = editor();
        e.options.auto_copy_image_to_clipboard = true;
        e.load_image(
            RgbaImage::from_pixel(50, 40, image::Rgba([9, 9, 9, 255])),
            None,
        );
        assert_eq!(e.take_requests(), vec![Request::AutoCopyImage]);
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(5.0, 5.0),
            Point::new(30.0, 30.0),
            Modifiers::NONE,
        );
        assert_eq!(e.take_requests(), vec![Request::AutoCopyImage]);
        // A move is copied once, when it is over; upstream left the clipboard with the
        // picture from before it.
        e.select_tool(EditorTool::Select);
        pointer_pressed(
            &mut e,
            Point::new(15.0, 15.0),
            Button::Left,
            Modifiers::NONE,
            1,
        );
        for x in 16..20 {
            pointer_moved(&mut e, Point::new(x as f32, 15.0), false, Modifiers::NONE);
        }
        assert_eq!(e.take_requests(), vec![]);
        pointer_released(
            &mut e,
            Point::new(19.0, 15.0),
            Button::Left,
            Modifiers::NONE,
        );
        e.settle_edit();
        assert_eq!(e.take_requests(), vec![Request::AutoCopyImage]);
        e.settle_edit();
        assert_eq!(e.take_requests(), vec![]);
    }

    #[test]
    fn keys_undo_redo_and_delete() {
        let mut e = editor();
        e.select_tool(EditorTool::Rectangle);
        drag(
            &mut e,
            Point::new(10.0, 10.0),
            Point::new(110.0, 60.0),
            Modifiers::NONE,
        );
        let cmd = egui::Modifiers::COMMAND;
        assert!(key_down(&mut e, egui::Key::Z, cmd));
        assert!(e.core.annotations().is_empty());
        assert!(key_down(&mut e, egui::Key::Z, cmd | egui::Modifiers::SHIFT));
        assert_eq!(e.core.annotations().len(), 1);
        let id = e.core.annotations()[0].id;
        set_selected_shape(&mut e, id);
        assert!(key_down(&mut e, egui::Key::Delete, egui::Modifiers::NONE));
        assert!(e.core.annotations().is_empty());
        // Tool hotkeys.
        assert!(key_down(&mut e, egui::Key::E, egui::Modifiers::NONE));
        assert_eq!(e.tools.active_tool, EditorTool::Ellipse);
    }

    /// Another picture over unsaved edits asks first; upstream only did so on closing.
    #[test]
    fn another_picture_over_unsaved_edits_asks_first() {
        let recent = || Request::OpenRecent("/x/a.png".into());
        let mut e = editor();
        let _ = e.take_requests();
        e.is_dirty = false;
        e.request(recent());
        assert_eq!(e.take_requests(), vec![recent()], "nothing to lose");

        e.is_dirty = true;
        for (answer, expected) in [
            (None, vec![]),
            (Some(false), vec![recent()]),
            (Some(true), vec![Request::Save, recent()]),
        ] {
            e.request(recent());
            assert_eq!(e.modal, Some(Modal::Confirmation));
            assert!(e.take_requests().is_empty());
            e.confirmation_answer(answer);
            assert_eq!(e.take_requests(), expected);
            assert_eq!(e.modal, None);
        }
        e.modal_new_image();
        assert_eq!(e.modal, Some(Modal::Confirmation));
        // Dismissed, then the window is closed: the answer is about closing.
        e.close_modal();
        e.request_close(false);
        e.confirmation_answer(Some(false));
        assert_eq!(e.take_requests(), vec![Request::Close]);
        // The question can be turned off.
        e.options.show_exit_confirmation = false;
        e.modal_new_image();
        assert!(matches!(e.modal, Some(Modal::NewImage(_))));
    }
}
