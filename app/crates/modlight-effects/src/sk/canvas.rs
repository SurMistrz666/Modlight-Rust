//! `SKCanvas` and `SKPaint` as the effects use them. Shapes, strokes and gradients are
//! rasterised with tiny-skia (a port of Skia's raster pipeline); bitmaps are sampled and
//! blended here in floats as Skia's highp pipeline does (nearest, linear and the cubic
//! resamplers with their B and C), so `SKSamplingOptions` behave as upstream asks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, Mask, Path, PathBuilder, Pixmap, Point, Rect,
    SpreadMode, Stroke, StrokeDash, Transform,
};

use super::bitmap::{Bitmap, premul, unpremul};
use super::blend::Blend;
use super::blur;
use super::color::C;
use super::filters::{F4, Tile, unorm};
use super::raster;
use super::rect_aa;
use crate::helpers::change_rows;

/// `SKPaintStyle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Fill,
    Stroke,
    StrokeAndFill,
}

/// `SKStrokeCap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}

/// `SKStrokeJoin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// `SKSamplingOptions`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Sampling {
    #[default]
    Nearest,
    Linear,
    /// `SKCubicResampler` (B, C): Mitchell is (1/3, 1/3), CatmullRom (0, 1/2).
    Cubic(f32, f32),
}

impl Sampling {
    pub const CATMULL_ROM: Sampling = Sampling::Cubic(0.0, 0.5);
    pub const MITCHELL: Sampling = Sampling::Cubic(1.0 / 3.0, 1.0 / 3.0);
}

/// `SKShader`.
#[derive(Clone, Debug)]
pub enum Shader {
    Linear {
        p0: (f32, f32),
        p1: (f32, f32),
        colors: Vec<C>,
        pos: Option<Vec<f32>>,
        tile: Tile,
    },
    Radial {
        center: (f32, f32),
        radius: f32,
        colors: Vec<C>,
        pos: Option<Vec<f32>>,
        tile: Tile,
    },
    Sweep {
        center: (f32, f32),
        colors: Vec<C>,
        pos: Option<Vec<f32>>,
    },
    /// `SKShader.CreateBitmap` / `CreateImage`.
    Image {
        bitmap: std::sync::Arc<Bitmap>,
        tile_x: Tile,
        tile_y: Tile,
        matrix: Transform,
        sampling: Sampling,
    },
}

/// `SKPaint`.
#[derive(Clone, Debug)]
pub struct Paint {
    pub color: C,
    pub style: Style,
    pub stroke_width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter: f32,
    pub aa: bool,
    pub blend: Blend,
    pub shader: Option<Shader>,
    /// `SKMaskFilter.CreateBlur(Normal, sigma)`.
    pub mask_blur: Option<f32>,
    /// `SKImageFilter.CreateBlur(sx, sy)`.
    pub image_blur: Option<(f32, f32)>,
    /// `SKPathEffect.CreateDash(intervals, phase)`.
    pub dash: Option<(Vec<f32>, f32)>,
    pub color_filter: Option<ColorFilter>,
}

impl Default for Paint {
    fn default() -> Self {
        Paint {
            color: C::BLACK,
            style: Style::Fill,
            stroke_width: 0.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter: 4.0,
            aa: false,
            blend: Blend::SrcOver,
            shader: None,
            mask_blur: None,
            image_blur: None,
            dash: None,
            color_filter: None,
        }
    }
}

impl Paint {
    pub fn fill(color: C) -> Paint {
        Paint {
            color,
            ..Paint::default()
        }
    }

    pub fn fill_aa(color: C) -> Paint {
        Paint {
            color,
            aa: true,
            ..Paint::default()
        }
    }

    pub fn stroke(color: C, width: f32) -> Paint {
        Paint {
            color,
            style: Style::Stroke,
            stroke_width: width,
            ..Paint::default()
        }
    }

    pub fn stroke_aa(color: C, width: f32) -> Paint {
        Paint {
            color,
            style: Style::Stroke,
            stroke_width: width,
            aa: true,
            ..Paint::default()
        }
    }

    pub fn aa(mut self, aa: bool) -> Paint {
        self.aa = aa;
        self
    }

    pub fn with_blend(mut self, blend: Blend) -> Paint {
        self.blend = blend;
        self
    }

    pub fn with_shader(mut self, shader: Shader) -> Paint {
        self.shader = Some(shader);
        self
    }

    pub fn with_cap(mut self, cap: Cap) -> Paint {
        self.cap = cap;
        self
    }

    pub fn with_join(mut self, join: Join) -> Paint {
        self.join = join;
        self
    }

    pub fn with_mask_blur(mut self, sigma: f32) -> Paint {
        self.mask_blur = Some(sigma);
        self
    }

    pub fn with_image_blur(mut self, sx: f32, sy: f32) -> Paint {
        self.image_blur = Some((sx, sy));
        self
    }

    /// The paint used for bitmap draws: only alpha, blend, filters matter.
    pub fn alpha(a: u8) -> Paint {
        Paint {
            color: C::new(255, 255, 255, a),
            ..Paint::default()
        }
    }
}

/// `SKColorFilter`.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ColorFilter {
    Matrix([f32; 20]),
    /// `CreateBlendMode(color, mode)`.
    Blend(C, Blend),
    /// `CreateCompose(outer, inner)`: inner first.
    Compose(Box<ColorFilter>, Box<ColorFilter>),
    Table([u8; 256], [u8; 256], [u8; 256]),
}

impl ColorFilter {
    /// Applies the filter to one premultiplied pixel.
    pub fn apply(&self, p: F4) -> F4 {
        match self {
            ColorFilter::Matrix(m) => super::filters::color_matrix_pixel(p, m),
            ColorFilter::Blend(c, mode) => super::filters::blend_filter_pixel(p, *c, *mode),
            ColorFilter::Compose(outer, inner) => outer.apply(inner.apply(p)),
            ColorFilter::Table(r, g, b) => {
                let u = p.unpremul();
                F4 {
                    r: r[unorm(u.r) as usize] as f32 / 255.0,
                    g: g[unorm(u.g) as usize] as f32 / 255.0,
                    b: b[unorm(u.b) as usize] as f32 / 255.0,
                    a: u.a,
                }
                .premul()
            }
        }
    }
}

/// `new SKRect(l, t, r, b)`.
pub fn rect(l: f32, t: f32, r: f32, b: f32) -> Rect {
    Rect::from_ltrb(l, t, r.max(l + f32::EPSILON), b.max(t + f32::EPSILON))
        .unwrap_or_else(|| Rect::from_ltrb(0.0, 0.0, 1.0, 1.0).unwrap())
}

/// `SKRect.Create(x, y, w, h)`.
pub fn rect_xywh(x: f32, y: f32, w: f32, h: f32) -> Rect {
    rect(x, y, x + w, y + h)
}

#[derive(Clone)]
struct State {
    matrix: Transform,
    /// Shared: every shape drawn through it and every `save` hold it too, and it is as
    /// large as the canvas (a chain-link border copied it for each of its links).
    clip: Option<Arc<Mask>>,
}

/// `SKCanvas` over an 8888 premultiplied surface.
pub struct Canvas {
    pub pm: Pixmap,
    state: State,
    stack: Vec<State>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas {
            pm: Pixmap::new(w.max(1) as u32, h.max(1) as u32).unwrap(),
            state: State {
                matrix: Transform::identity(),
                clip: None,
            },
            stack: Vec::new(),
        }
    }

    /// A canvas drawing into a copy of `bitmap` (`new SKCanvas(bitmap)` on a copy).
    pub fn from_bitmap(bitmap: &Bitmap) -> Canvas {
        Canvas {
            pm: bitmap.to_pixmap(),
            state: State {
                matrix: Transform::identity(),
                clip: None,
            },
            stack: Vec::new(),
        }
    }

    pub fn width(&self) -> i32 {
        self.pm.width() as i32
    }

    pub fn height(&self) -> i32 {
        self.pm.height() as i32
    }

    pub fn into_bitmap(self) -> Bitmap {
        Bitmap::from_pixmap(&self.pm)
    }

    pub fn to_bitmap(&self) -> Bitmap {
        Bitmap::from_pixmap(&self.pm)
    }

    /// `Clear(color)`: replaces every pixel (ignores the clip, as Skia's clear of the
    /// whole device does when nothing is clipped).
    pub fn clear(&mut self, c: C) {
        let p = premul(c);
        if let Some(mask) = &self.state.clip {
            let mask = mask.clone();
            let data = self.pm.data_mut();
            for (i, m) in mask.data().iter().enumerate() {
                if *m == 0 {
                    continue;
                }
                let t = *m as f32 / 255.0;
                for (k, v) in [p.r, p.g, p.b, p.a].iter().enumerate() {
                    let d = data[i * 4 + k] as f32;
                    data[i * 4 + k] = (d + (*v as f32 - d) * t).round() as u8;
                }
            }
            return;
        }
        for px in self.pm.data_mut().chunks_exact_mut(4) {
            px.copy_from_slice(&[p.r, p.g, p.b, p.a]);
        }
    }

    // ---------- matrix and clip ----------

    pub fn save(&mut self) {
        self.stack.push(self.state.clone());
    }

    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.state.matrix = self.state.matrix.pre_translate(dx, dy);
    }

    pub fn scale(&mut self, sx: f32, sy: f32) {
        self.state.matrix = self.state.matrix.pre_scale(sx, sy);
    }

    /// `Scale(sx, sy, px, py)`.
    pub fn scale_about(&mut self, sx: f32, sy: f32, px: f32, py: f32) {
        self.translate(px, py);
        self.scale(sx, sy);
        self.translate(-px, -py);
    }

    pub fn rotate_degrees(&mut self, deg: f32) {
        self.state.matrix = self.state.matrix.pre_concat(rotation(deg));
    }

    /// `RotateDegrees(deg, px, py)`.
    pub fn rotate_degrees_about(&mut self, deg: f32, px: f32, py: f32) {
        self.translate(px, py);
        self.rotate_degrees(deg);
        self.translate(-px, -py);
    }

    pub fn skew(&mut self, sx: f32, sy: f32) {
        self.state.matrix = self
            .state
            .matrix
            .pre_concat(Transform::from_row(1.0, sy, sx, 1.0, 0.0, 0.0));
    }

    pub fn concat(&mut self, m: Transform) {
        self.state.matrix = self.state.matrix.pre_concat(m);
    }

    pub fn set_matrix(&mut self, m: Transform) {
        self.state.matrix = m;
    }

    pub fn reset_matrix(&mut self) {
        self.state.matrix = Transform::identity();
    }

    pub fn total_matrix(&self) -> Transform {
        self.state.matrix
    }

    fn clip_with(&mut self, path: &Path, aa: bool) {
        let (w, h) = (self.pm.width(), self.pm.height());
        let mut mask = Mask::new(w, h).unwrap();
        let device = path.clone().transform(self.state.matrix);
        match device {
            Some(d) if aa => {
                mask = if raster::should_use_analytic(&d, is_axis_rect(&d)) {
                    raster::coverage(&raster::flatten_analytic(&d, Transform::identity()), w, h)
                } else {
                    raster::supersampled(&raster::flatten(&d, Transform::identity()), w, h)
                };
            }
            _ => mask.fill_path(path, FillRule::Winding, aa, self.state.matrix),
        }
        if let Some(old) = &self.state.clip {
            for (m, o) in mask.data_mut().iter_mut().zip(old.data()) {
                *m = ((*m as u32 * *o as u32 + 127) / 255) as u8;
            }
        }
        self.state.clip = Some(Arc::new(mask));
    }

    pub fn clip_rect(&mut self, r: Rect, aa: bool) {
        let path = PathBuilder::from_rect(r);
        self.clip_with(&path, aa);
    }

    pub fn clip_path(&mut self, path: &Path, aa: bool) {
        self.clip_with(path, aa);
    }

    pub fn clip_round_rect(&mut self, r: Rect, rx: f32, ry: f32, aa: bool) {
        if let Some(path) = round_rect_path(r, rx, ry) {
            self.clip_with(&path, aa);
        }
    }

    // ---------- shapes ----------

    pub fn draw_rect(&mut self, r: Rect, paint: &Paint) {
        let path = PathBuilder::from_rect(r);
        let m = self.state.matrix;
        // `SkDraw::ComputeRectType`: a plain stroked rect is framed (`AntiFrameRect`), never
        // turned into a hairline unless its width is zero. `easy_rect_join` refuses an
        // empty rect (a line): Skia strokes that one as a path.
        let empty = !(r.width() > 0.0 && r.height() > 0.0);
        let frame = paint.mask_blur.is_none()
            && paint.dash.is_none()
            && paint.join == Join::Miter
            && paint.miter >= std::f32::consts::SQRT_2
            && !(paint.style != Style::Fill && empty)
            && m.kx == 0.0
            && m.ky == 0.0;
        // `SkScan::AntiFillRect` / `AntiFrameRect`: plain anti-aliased rects get exact
        // 1/256 coverage, not the path rasteriser's quarter-pixel rows.
        let plain = paint.aa
            && frame
            && paint.image_blur.is_none()
            && paint.color_filter.is_none()
            && !matches!(paint.shader, Some(Shader::Image { .. }));
        if plain {
            let dev = map_rect(m, r);
            let cov = match paint.style {
                Style::Fill => Some(rect_aa::fill(dev)),
                Style::Stroke if paint.stroke_width > 0.0 => {
                    let sw = (
                        paint.stroke_width * m.sx.abs(),
                        paint.stroke_width * m.sy.abs(),
                    );
                    Some(rect_aa::frame(dev, sw))
                }
                _ => None,
            };
            if let Some(cov) = cov {
                if let Some(ts_paint) = self.ts_paint(paint, m, m) {
                    let clip = self.state.clip.clone();
                    self.fill_coverage(&cov, &ts_paint, m, clip.as_deref());
                }
                return;
            }
        }
        self.draw_path_impl(&path, paint, m, frame);
    }

    pub fn draw_rect_ltrb(&mut self, l: f32, t: f32, r: f32, b: f32, paint: &Paint) {
        if r <= l || b <= t {
            // Skia sorts the rect; an empty one draws nothing when filled.
            if paint.style == Style::Fill {
                return;
            }
        }
        let (l2, r2) = if l <= r { (l, r) } else { (r, l) };
        let (t2, b2) = if t <= b { (t, b) } else { (b, t) };
        if let Some(rc) = Rect::from_ltrb(l2, t2, r2, b2) {
            self.draw_rect(rc, paint);
        } else if paint.style != Style::Fill {
            let mut pb = PathBuilder::new();
            pb.move_to(l2, t2);
            pb.line_to(r2, t2);
            pb.line_to(r2, b2);
            pb.line_to(l2, b2);
            pb.close();
            if let Some(p) = pb.finish() {
                self.draw_path(&p, paint);
            }
        }
    }

    /// `DrawRect(x, y, w, h, paint)`.
    pub fn draw_rect_xywh(&mut self, x: f32, y: f32, w: f32, h: f32, paint: &Paint) {
        self.draw_rect_ltrb(x, y, x + w, y + h, paint);
    }

    pub fn draw_round_rect(&mut self, r: Rect, rx: f32, ry: f32, paint: &Paint) {
        // `SkCanvas::drawRoundRect` / `onDrawRRect`: without both radii it is a rect, and
        // a stroked rect is framed rather than stroked as a path.
        if !(rx > 0.0 && ry > 0.0) {
            self.draw_rect(r, paint);
            return;
        }
        if let Some(path) = round_rect_path(r, rx, ry) {
            self.draw_path(&path, paint);
        }
    }

    pub fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32, paint: &Paint) {
        if radius <= 0.0 {
            return;
        }
        if let Some(path) = oval_path(cx - radius, cy - radius, cx + radius, cy + radius) {
            self.draw_path(&path, paint);
        }
    }

    pub fn draw_oval(&mut self, r: Rect, paint: &Paint) {
        if let Some(path) = oval_path(r.left(), r.top(), r.right(), r.bottom()) {
            self.draw_path(&path, paint);
        }
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, paint: &Paint) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        if let Some(path) = pb.finish() {
            let mut p = paint.clone();
            if p.style == Style::Fill {
                // Lines are always stroked.
                p.style = Style::Stroke;
            }
            self.draw_path(&path, &p);
        }
    }

    /// `DrawPaint`: fills the whole canvas.
    pub fn draw_paint(&mut self, paint: &Paint) {
        let (w, h) = (self.pm.width() as f32, self.pm.height() as f32);
        let save = self.state.matrix;
        self.state.matrix = Transform::identity();
        let mut p = paint.clone();
        p.style = Style::Fill;
        if let Some(shader) = &mut p.shader {
            // The shader keeps the canvas matrix.
            let _ = shader;
        }
        let path = PathBuilder::from_rect(rect(0.0, 0.0, w, h));
        self.draw_path_with(&path, &p, save);
        self.state.matrix = save;
    }

    pub fn draw_path(&mut self, path: &Path, paint: &Paint) {
        let m = self.state.matrix;
        self.draw_path_with(path, paint, m);
    }

    fn draw_path_with(&mut self, path: &Path, paint: &Paint, shader_matrix: Transform) {
        self.draw_path_impl(path, paint, shader_matrix, false);
    }

    fn draw_path_impl(
        &mut self,
        path: &Path,
        paint: &Paint,
        shader_matrix: Transform,
        rect_frame: bool,
    ) {
        let matrix = self.state.matrix;
        let (w, h) = (self.pm.width(), self.pm.height());
        if let Some(Shader::Image {
            bitmap,
            tile_x,
            tile_y,
            matrix: local,
            sampling,
        }) = &paint.shader
        {
            self.fill_with_image(path, paint, bitmap, *tile_x, *tile_y, *local, *sampling);
            return;
        }
        let Some(ts_paint) = self.ts_paint(paint, shader_matrix, matrix) else {
            return;
        };
        let stroke = self.ts_stroke(paint);
        let needs_layer =
            paint.mask_blur.is_some() || paint.image_blur.is_some() || paint.color_filter.is_some();
        // The outlines Skia fills, in device space.
        let mut outlines: Vec<Path> = Vec::new();
        if paint.style != Style::Stroke {
            outlines.push(path.clone());
        }
        // `SkDrawTreatAsHairline`: zero-width strokes, and anti-aliased strokes at most one
        // device pixel wide (drawn as hairlines with their width as coverage). `SkDraw::
        // drawPath` takes a thin stroke as a hairline only when that coverage is one or the
        // blend mode can carry coverage as alpha; any other mode (Screen, Multiply...)
        // strokes it at its own width. An image filter draws into its layer with SrcOver.
        let layer_blend = if paint.image_blur.is_some() {
            Blend::SrcOver
        } else {
            paint.blend
        };
        let hairline = paint.style == Style::Stroke
            && (paint.stroke_width <= 0.0
                || (paint.aa
                    && !rect_frame
                    && thin_stroke(paint.stroke_width, matrix)
                    && (hairline_coverage(paint.stroke_width, matrix) == 1.0
                        || layer_blend.supports_coverage_as_alpha())));
        let stroked = paint.style != Style::Fill && !hairline && paint.stroke_width > 0.0;
        let single_line = if paint.dash.is_none() {
            single_segment(path)
        } else {
            None
        };
        if let (Some((a, b)), true) = (single_line, stroked) {
            if let Some(o) = line_outline(a, b, paint.stroke_width, paint.cap) {
                outlines.push(o);
            }
        } else if stroked {
            let res = matrix_scale(matrix);
            // A dash whose first interval is longer than the contour leaves the closed
            // contour whole in Skia (no butt-capped seam at its start).
            let whole = paint.dash.as_ref().is_some_and(|(i, phase)| {
                *phase == 0.0 && i.first().is_some_and(|f| *f >= path_length(path))
            });
            let dashed = match &stroke.dash {
                Some(d) if !whole => path.dash(d, res),
                _ => Some(path.clone()),
            };
            if let Some(o) = dashed.and_then(|p| {
                let mut st = stroke.clone();
                st.dash = None;
                p.stroke(&st, res)
            }) {
                outlines.push(o);
            }
        }
        if !needs_layer {
            let clip = self.state.clip.clone();
            for o in &outlines {
                self.fill_outline(o, &ts_paint, matrix, clip.as_deref(), paint.aa);
            }
            if hairline {
                stroke_hairline(
                    &mut self.pm,
                    path,
                    &ts_paint,
                    &stroke,
                    matrix,
                    clip.as_deref(),
                );
            }
            return;
        }
        // Draw into a layer, filter it, then composite through the clip. A blur reaches
        // past the canvas edge: Skia renders a mask filter's mask over the clip bounds
        // outset by the blur's margin (`compute_bounds`, at most 128 px), and an image
        // filter's layer over what the blur needs for the clip bounds, so a shape beyond
        // the edge still blurs in. The layer gets that margin on every side.
        let sigma_max = paint
            .mask_blur
            .unwrap_or(0.0)
            .max(paint.image_blur.map_or(0.0, |(sx, sy)| sx.max(sy)));
        let pad = blur::blur_outset(sigma_max).clamp(0, 128);
        let (w, h) = (w as i32, h as i32);
        let mut region = (-pad, -pad, w + pad, h + pad);
        // When the layer's transparent pixels leave the canvas as it is (no colour filter,
        // a blend that keeps the destination under a transparent source), only the part
        // the blurred shape reaches matters, as Skia blurs a mask the size of the shape.
        // Effects draw thousands of small glowing shapes (glyphs, stars, sparks): a
        // canvas-sized blur for each made them take minutes on a screenshot.
        if paint.color_filter.is_none()
            && matches!(paint.blend, Blend::SrcOver | Blend::Plus | Blend::Screen)
        {
            let Some((l, t, r, b)) = device_bounds(&outlines, hairline.then_some(path), matrix)
            else {
                return;
            };
            let reach = blur_reach(paint);
            region = (
                region.0.max(l.saturating_sub(reach)),
                region.1.max(t.saturating_sub(reach)),
                region.2.min(r.saturating_add(reach)),
                region.3.min(b.saturating_add(reach)),
            );
            if region.0.max(0) >= region.2.min(w) || region.1.max(0) >= region.3.min(h) {
                return;
            }
        }
        let (lw, lh) = (region.2 - region.0, region.3 - region.1);
        let lm = Transform::from_translate(-region.0 as f32, -region.1 as f32).pre_concat(matrix);
        let mut lp = ts_paint.clone();
        lp.blend_mode = tiny_skia::BlendMode::SourceOver;
        let saved = std::mem::replace(&mut self.pm, Pixmap::new(lw as u32, lh as u32).unwrap());
        for o in &outlines {
            self.fill_outline(o, &lp, lm, None, paint.aa);
        }
        if hairline {
            stroke_hairline(&mut self.pm, path, &lp, &stroke, lm, None);
        }
        let layer = std::mem::replace(&mut self.pm, saved);
        let mut px = pixmap_pixels(&layer);
        if let Some(sigma) = paint.mask_blur {
            px = blur::mask_blur_layer(&px, lw, lh, sigma);
        }
        if let Some((sx, sy)) = paint.image_blur {
            px = blur::blur_premul(&px, lw, lh, 0, 0, lw, lh, sx, sy);
        }
        // The part of the layer on the canvas.
        let (x0, y0) = (region.0.max(0), region.1.max(0));
        let (x1, y1) = (region.2.min(w), region.3.min(h));
        let px: Vec<[u8; 4]> = (y0..y1)
            .flat_map(|y| {
                let row = ((y - region.1) * lw + (x0 - region.0)) as usize;
                px[row..row + (x1 - x0) as usize].to_vec()
            })
            .collect();
        self.composite_rect(
            &px,
            (x0, y0, x1 - x0),
            paint.blend,
            paint.color_filter.as_ref(),
            1.0,
        );
    }

    /// Fills one outline (local coordinates, mapped by `matrix`) with a tiny-skia paint:
    /// analytic coverage where Skia would use it, tiny-skia's rasteriser otherwise.
    fn fill_outline(
        &mut self,
        outline: &Path,
        ts_paint: &tiny_skia::Paint<'static>,
        matrix: Transform,
        clip: Option<&Mask>,
        aa: bool,
    ) {
        let device = match outline.clone().transform(matrix) {
            Some(d) => d,
            None => return,
        };
        if !aa {
            self.pm
                .fill_path(outline, ts_paint, FillRule::Winding, matrix, clip);
            return;
        }
        let analytic = raster::should_use_analytic(&device, is_axis_rect(&device));
        let (cw, ch) = (self.pm.width() as i32, self.pm.height() as i32);
        let b = device.bounds();
        let bx = (b.left().floor() as i32).max(0);
        let by = (b.top().floor() as i32).max(0);
        let bx2 = (b.right().ceil() as i32 + 1).min(cw);
        let by2 = (b.bottom().ceil() as i32 + 1).min(ch);
        if bx2 <= bx || by2 <= by {
            return;
        }
        let (bw, bh) = ((bx2 - bx) as u32, (by2 - by) as u32);
        let shift = Transform::from_translate(-bx as f32, -by as f32);
        let cov = if analytic {
            raster::coverage(&raster::flatten_analytic(&device, shift), bw, bh)
        } else {
            raster::supersampled(&raster::flatten(&device, shift), bw, bh)
        };
        self.fill_coverage(
            &rect_aa::Coverage {
                x: bx,
                y: by,
                mask: cov,
            },
            ts_paint,
            matrix,
            clip,
        );
    }

    /// Fills the paint through a coverage mask placed on the canvas (and the clip).
    fn fill_coverage(
        &mut self,
        cov: &rect_aa::Coverage,
        ts_paint: &tiny_skia::Paint<'static>,
        matrix: Transform,
        clip: Option<&Mask>,
    ) {
        let (cw, ch) = (self.pm.width() as i32, self.pm.height() as i32);
        let (mw, mh) = (cov.mask.width() as i32, cov.mask.height() as i32);
        // The part of the mask on the canvas.
        let bx = cov.x.max(0);
        let by = cov.y.max(0);
        let bx2 = (cov.x + mw).min(cw);
        let by2 = (cov.y + mh).min(ch);
        if bx2 <= bx || by2 <= by {
            return;
        }
        let (bw, bh) = ((bx2 - bx) as u32, (by2 - by) as u32);
        let mut m = Mask::new(bw, bh).unwrap();
        {
            let src = cov.mask.data();
            let sx = (bx - cov.x) as usize;
            for (y, line) in m.data_mut().chunks_exact_mut(bw as usize).enumerate() {
                let sy = (by - cov.y) as usize + y;
                line.copy_from_slice(&src[sy * mw as usize + sx..][..bw as usize]);
            }
        }
        if let Some(c) = clip {
            let cd = c.data();
            let data = m.data_mut();
            for y in 0..bh as usize {
                for x in 0..bw as usize {
                    let k = cd[(by as usize + y) * cw as usize + bx as usize + x] as u32;
                    let v = &mut data[y * bw as usize + x];
                    *v = ((*v as u32 * k + 127) / 255) as u8;
                }
            }
        }
        if matches!(ts_paint.shader, tiny_skia::Shader::SolidColor(_)) {
            self.fill_covered(&m, (bx, by), ts_paint);
            return;
        }
        let mut sub = Pixmap::new(bw, bh).unwrap();
        {
            let src = self.pm.data();
            let dst = sub.data_mut();
            for y in 0..bh as usize {
                let so = ((by as usize + y) * cw as usize + bx as usize) * 4;
                let d0 = y * bw as usize * 4;
                dst[d0..d0 + bw as usize * 4].copy_from_slice(&src[so..so + bw as usize * 4]);
            }
        }
        let mut p = ts_paint.clone();
        p.shader
            .transform(Transform::from_translate(-bx as f32, -by as f32).pre_concat(matrix));
        if let Some(r) = Rect::from_xywh(0.0, 0.0, bw as f32, bh as f32) {
            sub.fill_rect(r, &p, Transform::identity(), Some(&m));
        }
        let src = sub.data();
        let dst = self.pm.data_mut();
        for y in 0..bh as usize {
            let d0 = ((by as usize + y) * cw as usize + bx as usize) * 4;
            let s0 = y * bw as usize * 4;
            dst[d0..d0 + bw as usize * 4].copy_from_slice(&src[s0..s0 + bw as usize * 4]);
        }
    }

    /// [`Canvas::fill_coverage`] with one colour: a band of rows at a time, and of those
    /// only the columns the shape reaches. A stripe across the picture has all of it for
    /// its box and fills next to nothing of it.
    fn fill_covered(&mut self, mask: &Mask, at: (i32, i32), paint: &tiny_skia::Paint<'static>) {
        const ROWS: usize = 64;
        let (mw, cw) = (mask.width() as usize, self.pm.width() as usize);
        for (band, lines) in mask.data().chunks(mw * ROWS).enumerate() {
            let reach = lines.chunks_exact(mw).filter_map(covered);
            let Some((left, right)) = reach.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else {
                continue;
            };
            let (w, h) = (right - left, lines.len() / mw);
            let mut part = Mask::new(w as u32, h as u32).unwrap();
            let mut sub = Pixmap::new(w as u32, h as u32).unwrap();
            let first = ((at.1 as usize + band * ROWS) * cw + at.0 as usize + left) * 4;
            for y in 0..h {
                part.data_mut()[y * w..][..w].copy_from_slice(&lines[y * mw + left..][..w]);
                let there = &self.pm.data()[first + y * cw * 4..][..w * 4];
                sub.data_mut()[y * w * 4..][..w * 4].copy_from_slice(there);
            }
            if let Some(whole) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                sub.fill_rect(whole, paint, Transform::identity(), Some(&part));
            }
            for y in 0..h {
                let there = &mut self.pm.data_mut()[first + y * cw * 4..][..w * 4];
                there.copy_from_slice(&sub.data()[y * w * 4..][..w * 4]);
            }
        }
    }

    /// A path filled (or stroked) with an image shader.
    #[allow(clippy::too_many_arguments)]
    fn fill_with_image(
        &mut self,
        path: &Path,
        paint: &Paint,
        bitmap: &Bitmap,
        tile_x: Tile,
        tile_y: Tile,
        local: Transform,
        sampling: Sampling,
    ) {
        let matrix = self.state.matrix;
        let (w, h) = (self.pm.width() as i32, self.pm.height() as i32);
        let mut cover = Mask::new(w as u32, h as u32).unwrap();
        if paint.style != Style::Stroke {
            cover.fill_path(path, FillRule::Winding, paint.aa, matrix);
        }
        if paint.style != Style::Fill {
            // Stroke coverage through a white layer.
            let mut layer = Pixmap::new(w as u32, h as u32).unwrap();
            let p = tiny_skia::Paint {
                anti_alias: paint.aa,
                ..Default::default()
            };
            layer.stroke_path(path, &p, &self.ts_stroke(paint), matrix, None);
            for (m, q) in cover
                .data_mut()
                .iter_mut()
                .zip(layer.data().chunks_exact(4))
            {
                *m = (*m).max(q[3]);
            }
        }
        let Some(inv) = matrix.pre_concat(local).invert() else {
            return;
        };
        let src: Vec<[u8; 4]> = bitmap
            .px
            .iter()
            .map(|c| {
                let p = premul(*c);
                [p.r, p.g, p.b, p.a]
            })
            .collect();
        let alpha = paint.color.a as f32 / 255.0;
        let mut layer = vec![[0u8; 4]; (w * h) as usize];
        change_rows(&mut layer, w, |y, layer| {
            for x in 0..w {
                let cov = cover.data()[(y * w + x) as usize];
                if cov == 0 {
                    continue;
                }
                let mut pt = Point::from_xy(x as f32 + 0.5, y as f32 + 0.5);
                inv.map_points(std::slice::from_mut(&mut pt));
                let s = sample_tiled(
                    &src, bitmap.w, bitmap.h, pt.x, pt.y, sampling, tile_x, tile_y,
                );
                let k = alpha * cov as f32 / 255.0;
                layer[x as usize] = [
                    unorm(s.r * k),
                    unorm(s.g * k),
                    unorm(s.b * k),
                    unorm(s.a * k),
                ];
            }
        });
        let mut layer_px = layer;
        if let Some(sigma) = paint.mask_blur {
            layer_px = blur::mask_blur_layer(&layer_px, w, h, sigma);
        }
        if let Some((sx, sy)) = paint.image_blur {
            layer_px = blur::blur_premul(&layer_px, w, h, 0, 0, w, h, sx, sy);
        }
        self.composite(&layer_px, paint.blend, paint.color_filter.as_ref(), 1.0);
    }

    fn ts_stroke(&self, paint: &Paint) -> Stroke {
        Stroke {
            width: paint.stroke_width,
            miter_limit: paint.miter,
            line_cap: match paint.cap {
                Cap::Butt => LineCap::Butt,
                Cap::Round => LineCap::Round,
                Cap::Square => LineCap::Square,
            },
            line_join: match paint.join {
                Join::Miter => LineJoin::Miter,
                Join::Round => LineJoin::Round,
                Join::Bevel => LineJoin::Bevel,
            },
            dash: paint
                .dash
                .as_ref()
                .and_then(|(i, phase)| StrokeDash::new(i.clone(), *phase)),
        }
    }

    fn ts_paint(
        &self,
        paint: &Paint,
        shader_matrix: Transform,
        _matrix: Transform,
    ) -> Option<tiny_skia::Paint<'static>> {
        let mut p = tiny_skia::Paint {
            anti_alias: paint.aa,
            blend_mode: paint.blend.to_skia(),
            ..Default::default()
        };
        // tiny-skia applies the paint's transform to the shader through `fill_path`'s
        // transform, so gradients are given in local coordinates.
        let _ = shader_matrix;
        match &paint.shader {
            None => p.shader = tiny_skia::Shader::SolidColor(paint.color.to_skia()),
            Some(shader) => {
                let mut s = make_shader(shader)?;
                if paint.color.a != 255 {
                    s.apply_opacity(paint.color.a as f32 / 255.0);
                }
                p.shader = s;
            }
        }
        Some(p)
    }

    /// Blends premultiplied pixels (canvas-sized) onto the canvas through the clip.
    pub fn composite(
        &mut self,
        src: &[[u8; 4]],
        mode: Blend,
        filter: Option<&ColorFilter>,
        alpha: f32,
    ) {
        let w = self.width();
        self.composite_rect(src, (0, 0, w), mode, filter, alpha);
    }

    /// [`Canvas::composite`] of the rows of `src`, `at.2` pixels wide, placed with their
    /// top-left corner at (`at.0`, `at.1`) inside the canvas.
    fn composite_rect(
        &mut self,
        src: &[[u8; 4]],
        at: (i32, i32, i32),
        mode: Blend,
        filter: Option<&ColorFilter>,
        alpha: f32,
    ) {
        let (x0, y0, sw) = (at.0 as usize, at.1 as usize, at.2.max(1) as usize);
        let cw = self.pm.width() as usize;
        let clip = self.state.clip.as_deref();
        let rows = src.len().div_ceil(sw);
        let data = &mut self.pm.data_mut()[y0 * cw * 4..][..rows * cw * 4];
        change_rows(data, cw as i32 * 4, |row, line| {
            let row = row as usize;
            let src = &src[row * sw..];
            for (x, s) in src[..sw.min(src.len())].iter().enumerate() {
                let x = x0 + x;
                let cov = clip.map_or(1.0, |m| m.data()[(y0 + row) * cw + x] as f32 / 255.0);
                if cov == 0.0 {
                    continue;
                }
                let mut sp = F4 {
                    r: s[0] as f32 / 255.0,
                    g: s[1] as f32 / 255.0,
                    b: s[2] as f32 / 255.0,
                    a: s[3] as f32 / 255.0,
                };
                if alpha != 1.0 {
                    sp = F4 {
                        r: sp.r * alpha,
                        g: sp.g * alpha,
                        b: sp.b * alpha,
                        a: sp.a * alpha,
                    };
                }
                if let Some(f) = filter {
                    sp = f.apply(sp);
                }
                if sp.a == 0.0 && matches!(mode, Blend::SrcOver | Blend::Plus | Blend::Screen) {
                    continue;
                }
                blend_into(&mut line[x * 4..x * 4 + 4], sp, mode, cov);
            }
        });
    }

    /// `DrawText(text, x, y, font, paint)`: `y` is the baseline.
    pub fn draw_text(&mut self, s: &str, x: f32, y: f32, font: &super::text::Font, paint: &Paint) {
        if let Some(p) = font.path(s, x, y) {
            self.draw_path(&p, paint);
        }
    }

    // ---------- bitmaps ----------

    /// `DrawBitmap(bitmap, x, y, paint)`.
    pub fn draw_bitmap(&mut self, bitmap: &Bitmap, x: f32, y: f32, paint: &Paint) {
        let m = Transform::from_translate(x, y);
        self.draw_image_matrix(bitmap, m, Sampling::Nearest, paint);
    }

    /// `DrawBitmap(bitmap, srcRect, dstRect, paint)` / `DrawImage(image, src, dst,
    /// sampling, paint)`.
    pub fn draw_bitmap_rect(
        &mut self,
        bitmap: &Bitmap,
        src: Rect,
        dst: Rect,
        sampling: Sampling,
        paint: &Paint,
    ) {
        let sx = dst.width() / src.width();
        let sy = dst.height() / src.height();
        let m = Transform::from_row(
            sx,
            0.0,
            0.0,
            sy,
            dst.left() - src.left() * sx,
            dst.top() - src.top() * sy,
        );
        // Skia's fast constraint: the whole image is sampled (clamped at its edges) and
        // the destination rectangle limits what is drawn.
        self.draw_image_clipped(bitmap, m, sampling, paint, Some(dst));
    }

    /// `DrawImage(image, dst, sampling, paint)`.
    pub fn draw_bitmap_to(
        &mut self,
        bitmap: &Bitmap,
        dst: Rect,
        sampling: Sampling,
        paint: &Paint,
    ) {
        let src = rect(0.0, 0.0, bitmap.w as f32, bitmap.h as f32);
        self.draw_bitmap_rect(bitmap, src, dst, sampling, paint);
    }

    /// Skia's sprite path (`SkDraw::drawBitmap` with `SkTreatAsSprite`, then
    /// `Sprite_D32_S32`): an unscaled, untransformed bitmap drawn source-over with a paint
    /// alpha below 255 is blended by the legacy row procs (`blit_row_s32a_blend`), which
    /// scale by `alpha + 1` and shift by 8 instead of rounding. Returns whether it drew.
    fn sprite_blend(
        &mut self,
        bitmap: &Bitmap,
        total: Transform,
        sampling: Sampling,
        paint: &Paint,
        dst_rect: Option<Rect>,
    ) -> bool {
        if paint.color.a == 255
            || dst_rect.is_some()
            || paint.blend != Blend::SrcOver
            || paint.color_filter.is_some()
            || paint.image_blur.is_some()
            || paint.mask_blur.is_some()
            || paint.shader.is_some()
            || matches!(sampling, Sampling::Cubic(..))
            || total.sx != 1.0
            || total.sy != 1.0
            || total.kx != 0.0
            || total.ky != 0.0
        {
            return false;
        }
        let (tx, ty) = (total.tx, total.ty);
        if paint.aa {
            // Anti-aliased: only when the translation is whole to 1/16 of a pixel.
            let q = |v: f32| ((v * 16.0) + 0.5).floor() == ((v + 0.5).floor() * 16.0);
            if !q(tx) || !q(ty) {
                return false;
            }
        }
        if matches!(sampling, Sampling::Linear) && (tx != tx.trunc() || ty != ty.trunc()) {
            return false;
        }
        if let Some(m) = &self.state.clip
            && m.data().iter().any(|&v| v != 0 && v != 255)
        {
            return false;
        }
        let (ix, iy) = ((tx + 0.5).floor() as i32, (ty + 0.5).floor() as i32);
        let (w, h) = (self.pm.width() as i32, self.pm.height() as i32);
        let a256 = paint.color.a as u32 + 1;
        let clip = self.state.clip.clone();
        change_rows(self.pm.data_mut(), w * 4, |y, data| {
            let sy = y - iy;
            if y >= h || sy < 0 || sy >= bitmap.h {
                return;
            }
            for sx in 0..bitmap.w {
                let x = sx + ix;
                if x < 0 || x >= w {
                    continue;
                }
                let i = (y * w + x) as usize;
                if clip.as_ref().is_some_and(|m| m.data()[i] == 0) {
                    continue;
                }
                let i = x as usize;
                let sp = premul(bitmap.px[(sy * bitmap.w + sx) as usize]);
                // SkAlphaMulInv256(srcA, alpha256).
                let prod = 0xFFFF - sp.a as u32 * a256;
                let ds = (prod + (prod >> 8)) >> 8;
                let d = &mut data[i * 4..i * 4 + 4];
                let s4 = [sp.r, sp.g, sp.b, sp.a];
                for k in 0..4 {
                    d[k] = ((s4[k] as u32 * a256 + d[k] as u32 * ds) >> 8) as u8;
                }
            }
        });
        true
    }

    /// Draws `bitmap` mapped by `local` (then the canvas matrix).
    pub fn draw_image_matrix(
        &mut self,
        bitmap: &Bitmap,
        local: Transform,
        sampling: Sampling,
        paint: &Paint,
    ) {
        self.draw_image_clipped(bitmap, local, sampling, paint, None);
    }

    fn draw_image_clipped(
        &mut self,
        bitmap: &Bitmap,
        local: Transform,
        sampling: Sampling,
        paint: &Paint,
        dst_rect: Option<Rect>,
    ) {
        if bitmap.is_empty() {
            return;
        }
        let total = self.state.matrix.pre_concat(local);
        if self.sprite_blend(bitmap, total, sampling, paint, dst_rect) {
            return;
        }
        let Some(inv) = total.invert() else {
            return;
        };
        let (w, h) = (self.pm.width() as i32, self.pm.height() as i32);
        let src: Vec<[u8; 4]> = bitmap
            .px
            .iter()
            .map(|c| {
                let p = premul(*c);
                [p.r, p.g, p.b, p.a]
            })
            .collect();
        // Device bounds of the image (or the destination rectangle).
        let bounds = {
            let r = dst_rect.unwrap_or_else(|| rect(0.0, 0.0, bitmap.w as f32, bitmap.h as f32));
            if dst_rect.is_some() {
                // dst_rect is in canvas-local space.
                map_rect(self.state.matrix, r)
            } else {
                map_rect(total, r)
            }
        };
        // Coverage of the image's area (anti-aliasing off: pixel centres inside).
        let area = if let Some(r) = dst_rect {
            let mut pb = PathBuilder::new();
            pb.push_rect(r);
            pb.finish().map(|p| (p, self.state.matrix))
        } else {
            let mut pb = PathBuilder::new();
            pb.push_rect(rect(0.0, 0.0, bitmap.w as f32, bitmap.h as f32));
            pb.finish().map(|p| (p, total))
        };
        let mut cover = Mask::new(w as u32, h as u32).unwrap();
        if let Some((p, m)) = area {
            cover.fill_path(&p, FillRule::Winding, paint.aa, m);
        }
        let x0 = (bounds.left().floor() as i32).max(0);
        let y0 = (bounds.top().floor() as i32).max(0);
        let x1 = (bounds.right().ceil() as i32).min(w);
        let y1 = (bounds.bottom().ceil() as i32).min(h);
        let mut layer = vec![[0u8; 4]; (w * h) as usize];
        let mut layer_f: Vec<F4> = Vec::new();
        let filtered = paint.color_filter.is_some() || paint.color.a != 255;
        if filtered {
            layer_f = vec![F4::default(); (w * h) as usize];
        }
        let alpha = paint.color.a as f32 / 255.0;
        let any = AtomicBool::new(false);
        // The image's pixels of row `y`, each given to `put` with its column.
        let pixels = |y: i32, put: &mut dyn FnMut(usize, F4)| {
            if !(y0..y1).contains(&y) {
                return;
            }
            let mut found = false;
            for x in x0..x1 {
                let cov = cover.data()[(y * w + x) as usize];
                if cov == 0 {
                    continue;
                }
                let mut pt = Point::from_xy(x as f32 + 0.5, y as f32 + 0.5);
                inv.map_points(std::slice::from_mut(&mut pt));
                let mut s = sample(&src, bitmap.w, bitmap.h, pt.x, pt.y, sampling, Tile::Clamp);
                if s.a == 0.0 && s.r == 0.0 && s.g == 0.0 && s.b == 0.0 && !filtered {
                    continue;
                }
                if alpha != 1.0 {
                    s = F4 {
                        r: s.r * alpha,
                        g: s.g * alpha,
                        b: s.b * alpha,
                        a: s.a * alpha,
                    };
                }
                if let Some(f) = &paint.color_filter {
                    s = f.apply(s);
                }
                if cov != 255 {
                    let c = cov as f32 / 255.0;
                    s = F4 {
                        r: s.r * c,
                        g: s.g * c,
                        b: s.b * c,
                        a: s.a * c,
                    };
                }
                found = true;
                put(x as usize, s);
            }
            if found {
                any.store(true, Ordering::Relaxed);
            }
        };
        if filtered {
            change_rows(&mut layer_f, w, |y, line| {
                pixels(y, &mut |x, s| line[x] = s);
            });
        } else {
            change_rows(&mut layer, w, |y, line| {
                pixels(y, &mut |x, s| {
                    line[x] = [unorm(s.r), unorm(s.g), unorm(s.b), unorm(s.a)];
                });
            });
        }
        if !any.into_inner() {
            return;
        }
        if let Some((sx, sy)) = paint.image_blur {
            if filtered {
                change_rows(&mut layer, w, |y, line| {
                    for (d, s) in line.iter_mut().zip(&layer_f[(y * w) as usize..]) {
                        *d = [unorm(s.r), unorm(s.g), unorm(s.b), unorm(s.a)];
                    }
                });
            }
            let blurred = blur::blur_premul(&layer, w, h, 0, 0, w, h, sx, sy);
            self.composite(&blurred, paint.blend, None, 1.0);
            return;
        }
        let clip = self.state.clip.clone();
        change_rows(self.pm.data_mut(), w * 4, |y, data| {
            if !(y0..y1).contains(&y) {
                return;
            }
            for x in x0..x1 {
                let i = (y * w + x) as usize;
                if cover.data()[i] == 0 {
                    continue;
                }
                let ccov = clip.as_ref().map_or(1.0, |m| m.data()[i] as f32 / 255.0);
                if ccov == 0.0 {
                    continue;
                }
                let s = if filtered {
                    layer_f[i]
                } else {
                    let p = layer[i];
                    if p == [0, 0, 0, 0] && paint.blend == Blend::SrcOver {
                        continue;
                    }
                    F4 {
                        r: p[0] as f32 / 255.0,
                        g: p[1] as f32 / 255.0,
                        b: p[2] as f32 / 255.0,
                        a: p[3] as f32 / 255.0,
                    }
                };
                let i = x as usize * 4;
                blend_into(&mut data[i..i + 4], s, paint.blend, ccov);
            }
        });
    }
}

/// The first column of a mask's line that is covered, and the one after the last.
fn covered(line: &[u8]) -> Option<(usize, usize)> {
    // Eight at a time: most of a large mask is empty.
    let empty = |eight: &[u8]| eight.iter().fold(0, |any, v| any | v) == 0;
    let skipped = line.chunks_exact(8).take_while(|c| empty(c)).count() * 8;
    let first = skipped + line[skipped..].iter().position(|v| *v != 0)?;
    let after = line.rchunks_exact(8).take_while(|c| empty(c)).count() * 8;
    let last = line[..line.len() - after].iter().rposition(|v| *v != 0)?;
    Some((first, last + 1))
}

/// Blends a premultiplied float source into one stored pixel with clip coverage.
#[inline]
pub fn blend_into(dst: &mut [u8], s: F4, mode: Blend, cov: f32) {
    let d = F4 {
        r: dst[0] as f32 / 255.0,
        g: dst[1] as f32 / 255.0,
        b: dst[2] as f32 / 255.0,
        a: dst[3] as f32 / 255.0,
    };
    let mut o = mode.apply(s, d);
    if cov < 1.0 {
        o = F4 {
            r: d.r + (o.r - d.r) * cov,
            g: d.g + (o.g - d.g) * cov,
            b: d.b + (o.b - d.b) * cov,
            a: d.a + (o.a - d.a) * cov,
        };
    }
    let a = unorm(o.a);
    dst[0] = unorm(o.r).min(a);
    dst[1] = unorm(o.g).min(a);
    dst[2] = unorm(o.b).min(a);
    dst[3] = a;
}

/// The two points of a path that is one open line segment.
fn single_segment(path: &Path) -> Option<(Point, Point)> {
    let pts = path.points();
    let verbs = path.verbs();
    if pts.len() == 2 && verbs.len() == 2 {
        Some((pts[0], pts[1]))
    } else {
        None
    }
}

/// `SkStroke` of one line segment: the offset sides and the caps (round caps as two
/// quarter conics, as `RoundCapper` makes them).
pub fn line_outline(a: Point, b: Point, width: f32, cap: Cap) -> Option<Path> {
    let r = width / 2.0;
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len <= f32::EPSILON {
        return match cap {
            Cap::Round => oval_path(a.x - r, a.y - r, a.x + r, a.y + r),
            Cap::Square => Some(PathBuilder::from_rect(rect(
                a.x - r,
                a.y - r,
                a.x + r,
                a.y + r,
            ))),
            Cap::Butt => None,
        };
    }
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy * r, ux * r);
    let (px, py) = (ux * r, uy * r);
    let w = std::f32::consts::FRAC_1_SQRT_2;
    let mut pb = PathBuilder::new();
    pb.move_to(a.x + nx, a.y + ny);
    pb.line_to(b.x + nx, b.y + ny);
    match cap {
        Cap::Butt => pb.line_to(b.x - nx, b.y - ny),
        Cap::Square => {
            pb.line_to(b.x + nx + px, b.y + ny + py);
            pb.line_to(b.x - nx + px, b.y - ny + py);
            pb.line_to(b.x - nx, b.y - ny);
        }
        Cap::Round => {
            conic_to(
                &mut pb,
                (b.x + nx, b.y + ny),
                (b.x + nx + px, b.y + ny + py),
                (b.x + px, b.y + py),
                w,
            );
            conic_to(
                &mut pb,
                (b.x + px, b.y + py),
                (b.x - nx + px, b.y - ny + py),
                (b.x - nx, b.y - ny),
                w,
            );
        }
    }
    pb.line_to(a.x - nx, a.y - ny);
    match cap {
        Cap::Butt => {}
        Cap::Square => {
            pb.line_to(a.x - nx - px, a.y - ny - py);
            pb.line_to(a.x + nx - px, a.y + ny - py);
        }
        Cap::Round => {
            conic_to(
                &mut pb,
                (a.x - nx, a.y - ny),
                (a.x - nx - px, a.y - ny - py),
                (a.x - px, a.y - py),
                w,
            );
            conic_to(
                &mut pb,
                (a.x - px, a.y - py),
                (a.x + nx - px, a.y + ny - py),
                (a.x + nx, a.y + ny),
                w,
            );
        }
    }
    pb.close();
    pb.finish()
}

/// The length of a path's outline (curves flattened).
fn path_length(path: &Path) -> f32 {
    let lines = raster::flatten(path, Transform::identity());
    lines
        .iter()
        .map(|(a, b)| ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt())
        .sum()
}

/// The scale a matrix applies (the stroker's resolution scale).
/// `SkScan::AntiHairPath` and friends: a stroke drawn as a hairline, segment by segment,
/// the way Skia's `hair_path` walks the device-space path. Round and square caps push the
/// open ends out (`extend_pts`), and a closing segment runs between the pushed-out points
/// (tiny-skia closes to the original ones). Each segment goes through tiny-skia's hairline
/// rasteriser on its own. Its anti-aliased blitters clamp rows and columns above or left of
/// the pixmap to zero (Skia keeps them negative and clips them away), so a hairline
/// reaching the top or left edge is drawn on a padded copy of that corner of the canvas.
fn stroke_hairline(
    pm: &mut Pixmap,
    path: &Path,
    paint: &tiny_skia::Paint,
    stroke: &Stroke,
    m: Transform,
    clip: Option<&Mask>,
) {
    let local = match &stroke.dash {
        Some(d) => match path.dash(d, matrix_scale(m)) {
            Some(p) => p,
            None => return,
        },
        None => path.clone(),
    };
    let Some(dev) = local.transform(m) else {
        return;
    };
    // The shader keeps the canvas matrix; the segments are already in device space.
    let mut paint = paint.clone();
    paint.shader.transform(m);
    // `SkDrawTreatAsHairline`'s coverage, handed to tiny-skia as the width of an
    // untransformed hairline (it scales the paint the same way).
    let coverage_width = if stroke.width <= 0.0 {
        0.0
    } else {
        hairline_coverage(stroke.width, m)
    };
    let b = dev.bounds();
    const PAD: i32 = 3;
    if b.left() >= 2.0 && b.top() >= 2.0 {
        hair_segments(
            pm,
            &dev,
            &paint,
            stroke.line_cap,
            coverage_width,
            (0.0, 0.0),
            clip,
        );
        return;
    }
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let rw = (b.right().ceil() as i32 + PAD).clamp(0, w);
    let rh = (b.bottom().ceil() as i32 + PAD).clamp(0, h);
    if rw <= 0 || rh <= 0 {
        return;
    }
    let (tw, th) = (rw + PAD, rh + PAD);
    let Some(mut tmp) = Pixmap::new(tw as u32, th as u32) else {
        return;
    };
    let mut tmp_mask = clip.and_then(|_| Mask::new(tw as u32, th as u32));
    {
        let src = pm.data();
        let dst = tmp.data_mut();
        for y in 0..rh {
            let s0 = ((y * w) * 4) as usize;
            let d0 = (((y + PAD) * tw + PAD) * 4) as usize;
            dst[d0..d0 + (rw * 4) as usize].copy_from_slice(&src[s0..s0 + (rw * 4) as usize]);
        }
        if let (Some(c), Some(tm)) = (clip, tmp_mask.as_mut()) {
            let (cs, ds) = (c.data(), tm.data_mut());
            for y in 0..rh {
                let s0 = (y * w) as usize;
                let d0 = ((y + PAD) * tw + PAD) as usize;
                ds[d0..d0 + rw as usize].copy_from_slice(&cs[s0..s0 + rw as usize]);
            }
        }
    }
    let shift = PAD as f32;
    paint
        .shader
        .transform(Transform::from_translate(shift, shift));
    hair_segments(
        &mut tmp,
        &dev,
        &paint,
        stroke.line_cap,
        coverage_width,
        (shift, shift),
        tmp_mask.as_ref(),
    );
    let src = tmp.data();
    let dst = pm.data_mut();
    for y in 0..rh {
        let d0 = ((y * w) * 4) as usize;
        let s0 = (((y + PAD) * tw + PAD) * 4) as usize;
        dst[d0..d0 + (rw * 4) as usize].copy_from_slice(&src[s0..s0 + (rw * 4) as usize]);
    }
}

/// `extend_pts<capStyle>`: moves a segment's open ends outward along their tangents.
fn extend_pts(cap: LineCap, prev_move: bool, next_ends: bool, pts: &mut [Point]) {
    let outset = if cap == LineCap::Square {
        0.5
    } else {
        std::f32::consts::PI / 8.0
    };
    let n = pts.len();
    let normalize = |v: Point| -> Point {
        let (xx, yy) = (v.x as f64, v.y as f64);
        let scale = 1.0 / (xx * xx + yy * yy).sqrt();
        let (x, y) = ((v.x as f64 * scale) as f32, (v.y as f64 * scale) as f32);
        if !x.is_finite() || !y.is_finite() {
            Point::zero()
        } else {
            Point::from_xy(x, y)
        }
    };
    if prev_move {
        let mut ctrl = 0;
        let mut controls = n - 1;
        let mut tangent;
        loop {
            ctrl += 1;
            tangent = pts[0] - pts[ctrl];
            if !(tangent.x == 0.0 && tangent.y == 0.0) {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if tangent.x == 0.0 && tangent.y == 0.0 {
            tangent = Point::from_xy(1.0, 0.0);
            controls = n - 1;
        } else {
            tangent = normalize(tangent);
        }
        let mut i = 0;
        loop {
            pts[i].x += tangent.x * outset;
            pts[i].y += tangent.y * outset;
            i += 1;
            controls += 1;
            if controls >= n {
                break;
            }
        }
    }
    if next_ends {
        let last = n - 1;
        let mut ctrl = last;
        let mut controls = n - 1;
        let mut tangent;
        loop {
            ctrl -= 1;
            tangent = pts[last] - pts[ctrl];
            if !(tangent.x == 0.0 && tangent.y == 0.0) {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if tangent.x == 0.0 && tangent.y == 0.0 {
            tangent = Point::from_xy(-1.0, 0.0);
            controls = n - 1;
        } else {
            tangent = normalize(tangent);
        }
        let mut i = last as isize;
        loop {
            pts[i as usize].x += tangent.x * outset;
            pts[i as usize].y += tangent.y * outset;
            i -= 1;
            controls += 1;
            if controls >= n {
                break;
            }
        }
    }
}

/// `hair_path<capStyle>`: each segment of the device-space path as its own hairline.
fn hair_segments(
    pm: &mut Pixmap,
    dev: &Path,
    paint: &tiny_skia::Paint,
    cap: LineCap,
    width: f32,
    shift: (f32, f32),
    clip: Option<&Mask>,
) {
    use tiny_skia::PathSegment as S;
    let segs: Vec<S> = dev.segments().collect();
    let butt = Stroke {
        width,
        line_cap: LineCap::Butt,
        ..Stroke::default()
    };
    let ts = Transform::from_translate(shift.0, shift.1);
    let mut draw = |pts: &[Point]| {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].x, pts[0].y);
        match pts.len() {
            2 => pb.line_to(pts[1].x, pts[1].y),
            3 => pb.quad_to(pts[1].x, pts[1].y, pts[2].x, pts[2].y),
            _ => pb.cubic_to(pts[1].x, pts[1].y, pts[2].x, pts[2].y, pts[3].x, pts[3].y),
        }
        if let Some(p) = pb.finish() {
            pm.stroke_path(&p, paint, &butt, ts, clip);
        }
    };
    let mut first = Point::zero();
    let mut last = Point::zero();
    let mut cur = Point::zero();
    // 0 move, 1 line/quad/cubic, 2 close.
    let mut prev_move = true;
    for (i, seg) in segs.iter().enumerate() {
        let next_ends = matches!(segs.get(i + 1), None | Some(S::MoveTo(_)) | Some(S::Close));
        let mut pts: Vec<Point> = Vec::new();
        let curve = !matches!(seg, S::MoveTo(_) | S::Close);
        match *seg {
            S::MoveTo(p) => {
                cur = p;
                first = p;
                last = p;
            }
            S::LineTo(p) => pts.extend([cur, p]),
            S::QuadTo(a, p) => pts.extend([cur, a, p]),
            S::CubicTo(a, b, p) => pts.extend([cur, a, b, p]),
            S::Close => {
                let mut c = [last, first];
                if cap != LineCap::Butt && prev_move {
                    extend_pts(cap, true, next_ends, &mut c);
                }
                draw(&c);
                cur = first;
            }
        }
        if curve {
            let k = pts.len() - 1;
            cur = pts[k];
            if cap != LineCap::Butt {
                extend_pts(cap, prev_move, next_ends, &mut pts);
            }
            draw(&pts);
            last = pts[k];
        }
        if cap != LineCap::Butt {
            if prev_move && curve {
                // The segment moved the initial point, so close to it instead.
                first = pts[0];
            }
            prev_move = matches!(seg, S::MoveTo(_));
        }
    }
}

/// `SkDrawTreatAAStrokeAsHairline`: both mapped width vectors at most one pixel long
/// (Skia's fast length: the longer side plus half the shorter).
fn thin_stroke(width: f32, m: Transform) -> bool {
    let fast_len = |x: f32, y: f32| {
        let (mut a, mut b) = (x.abs(), y.abs());
        if a < b {
            std::mem::swap(&mut a, &mut b);
        }
        a + b * 0.5
    };
    let l0 = fast_len(m.sx * width, m.ky * width);
    let l1 = fast_len(m.kx * width, m.sy * width);
    l0 <= 1.0 && l1 <= 1.0
}

/// `SkDrawTreatAsHairline`'s coverage of a thin stroke: the mean of the two mapped
/// width vectors' fast lengths.
fn hairline_coverage(width: f32, m: Transform) -> f32 {
    let fast_len = |x: f32, y: f32| {
        let (mut a, mut b) = (x.abs(), y.abs());
        if a < b {
            std::mem::swap(&mut a, &mut b);
        }
        a + b * 0.5
    };
    let l0 = fast_len(m.sx * width, m.ky * width);
    let l1 = fast_len(m.kx * width, m.sy * width);
    (l0 + l1) * 0.5
}

fn matrix_scale(m: Transform) -> f32 {
    let sx = (m.sx * m.sx + m.ky * m.ky).sqrt();
    let sy = (m.kx * m.kx + m.sy * m.sy).sqrt();
    sx.max(sy).max(1e-6)
}

/// `SkPath::isRect` for the simple case: one closed axis-aligned quadrilateral.
fn is_axis_rect(path: &Path) -> bool {
    let pts = path.points();
    if pts.len() != 4 && pts.len() != 5 {
        return false;
    }
    let b = path.bounds();
    pts.iter()
        .all(|p| (p.x == b.left() || p.x == b.right()) && (p.y == b.top() || p.y == b.bottom()))
}

/// The device pixels (left, top, right, bottom; right and bottom exclusive) that the
/// outlines and a hairline stroke of `hairline` cover, after `m`.
fn device_bounds(
    outlines: &[Path],
    hairline: Option<&Path>,
    m: Transform,
) -> Option<(i32, i32, i32, i32)> {
    let mut bounds: Option<(f32, f32, f32, f32)> = None;
    let mut add = |path: &Path, outset: f32| {
        let Some(device) = path.clone().transform(m) else {
            return;
        };
        let b = device.bounds();
        let (l, t, r, bt) = (
            b.left() - outset,
            b.top() - outset,
            b.right() + outset,
            b.bottom() + outset,
        );
        bounds = Some(match bounds {
            Some(u) => (u.0.min(l), u.1.min(t), u.2.max(r), u.3.max(bt)),
            None => (l, t, r, bt),
        });
    };
    for o in outlines {
        add(o, 0.0);
    }
    if let Some(path) = hairline {
        // A hairline covers up to a pixel on each side, and its caps reach a little further.
        add(path, 2.0);
    }
    bounds.map(|(l, t, r, b)| {
        (
            l.floor() as i32,
            t.floor() as i32,
            (r.ceil() as i32).saturating_add(1),
            (b.ceil() as i32).saturating_add(1),
        )
    })
}

/// How far the paint's blurs spread a shape, in pixels (at least the reach of the box
/// passes, about 2.8 sigma, and of the small-sigma Gaussian kernel, 7 taps).
fn blur_reach(paint: &Paint) -> i32 {
    let mask = paint.mask_blur.map_or(0.0, |s| s.clamp(0.0, 135.0));
    let image = paint
        .image_blur
        .map_or(0.0, |(sx, sy)| sx.max(sy).clamp(0.0, 532.0));
    (blur::blur_outset(mask.max(image)) + 2).max(9)
}

fn pixmap_pixels(pm: &Pixmap) -> Vec<[u8; 4]> {
    pm.data()
        .chunks_exact(4)
        .map(|q| [q[0], q[1], q[2], q[3]])
        .collect()
}

fn map_rect(m: Transform, r: Rect) -> Rect {
    let mut pts = [
        Point::from_xy(r.left(), r.top()),
        Point::from_xy(r.right(), r.top()),
        Point::from_xy(r.right(), r.bottom()),
        Point::from_xy(r.left(), r.bottom()),
    ];
    m.map_points(&mut pts);
    let l = pts.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let t = pts.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let rr = pts.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let b = pts.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    rect(l, t, rr, b)
}

/// `SKMatrix.CreateRotationDegrees`.
pub fn rotation(deg: f32) -> Transform {
    let rad = deg.to_radians();
    let (s, c) = sin_cos_snap(rad);
    Transform::from_row(c, s, -s, c, 0.0, 0.0)
}

/// Skia's `SkScalarSinSnapToZero` / `CosSnapToZero`.
fn sin_cos_snap(rad: f32) -> (f32, f32) {
    let s = rad.sin();
    let c = rad.cos();
    let snap = |v: f32| {
        if v.abs() <= 1.0 / 4096.0 { 0.0 } else { v }
    };
    (snap(s), snap(c))
}

/// `AddRoundRect` / `DrawRoundRect`: straight edges and quarter conics (weight
/// sqrt(2)/2), as `SkPath::addRRect` builds them.
pub fn round_rect_path(r: Rect, rx: f32, ry: f32) -> Option<Path> {
    // SkRRect::setRectXY: radii too large for the rect shrink together.
    let (mut rx, mut ry) = (rx.max(0.0), ry.max(0.0));
    if rx <= 0.0 || ry <= 0.0 {
        return Some(PathBuilder::from_rect(r));
    }
    if r.width() < rx + rx || r.height() < ry + ry {
        let scale = (r.width() / (rx + rx)).min(r.height() / (ry + ry));
        rx *= scale;
        ry *= scale;
    }
    let w = std::f32::consts::FRAC_1_SQRT_2;
    let (l, t, rr, b) = (r.left(), r.top(), r.right(), r.bottom());
    let mut pb = PathBuilder::new();
    pb.move_to(l + rx, t);
    pb.line_to(rr - rx, t);
    conic_to(&mut pb, (rr - rx, t), (rr, t), (rr, t + ry), w);
    pb.line_to(rr, b - ry);
    conic_to(&mut pb, (rr, b - ry), (rr, b), (rr - rx, b), w);
    pb.line_to(l + rx, b);
    conic_to(&mut pb, (l + rx, b), (l, b), (l, b - ry), w);
    pb.line_to(l, t + ry);
    conic_to(&mut pb, (l, t + ry), (l, t), (l + rx, t), w);
    pb.close();
    pb.finish()
}

/// `SKPath.AddOval` (clockwise from the right-hand point) in quarter conics, which the
/// edge builder turns into quads the way Skia does (so small circles are as round, and as
/// slightly bulging, as upstream's).
pub fn oval_path(l: f32, t: f32, r: f32, b: f32) -> Option<Path> {
    if !(r > l && b > t) {
        return None;
    }
    let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
    let w = std::f32::consts::FRAC_1_SQRT_2;
    let mut pb = PathBuilder::new();
    pb.move_to(r, cy);
    conic_to(&mut pb, (r, cy), (r, b), (cx, b), w);
    conic_to(&mut pb, (cx, b), (l, b), (l, cy), w);
    conic_to(&mut pb, (l, cy), (l, t), (cx, t), w);
    conic_to(&mut pb, (cx, t), (r, t), (r, cy), w);
    pb.close();
    pb.finish()
}

/// A conic from `p0` (the current point) through control `p1` to `p2`, as the quads
/// `SkAutoConicToQuads` makes of it (tolerance 0.25).
pub fn conic_to(pb: &mut PathBuilder, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), w: f32) {
    let a = w - 1.0;
    let k = a / (4.0 * (2.0 + a));
    let x = k * (p0.0 - 2.0 * p1.0 + p2.0);
    let y = k * (p0.1 - 2.0 * p1.1 + p2.1);
    let mut error = (x * x + y * y).sqrt();
    let mut pow2 = 0;
    while pow2 < 5 {
        if error <= 0.25 {
            break;
        }
        error *= 0.25;
        pow2 += 1;
    }
    fn chop(
        p0: (f32, f32),
        p1: (f32, f32),
        p2: (f32, f32),
        w: f32,
        level: i32,
        out: &mut Vec<((f32, f32), (f32, f32))>,
    ) {
        if level == 0 {
            out.push((p1, p2));
            return;
        }
        let scale = 1.0 / (1.0 + w);
        let nw = (0.5 + w * 0.5).sqrt();
        let m = (
            (p0.0 + 2.0 * w * p1.0 + p2.0) * scale * 0.5,
            (p0.1 + 2.0 * w * p1.1 + p2.1) * scale * 0.5,
        );
        let a1 = ((p0.0 + w * p1.0) * scale, (p0.1 + w * p1.1) * scale);
        let b1 = ((w * p1.0 + p2.0) * scale, (w * p1.1 + p2.1) * scale);
        chop(p0, a1, m, nw, level - 1, out);
        chop(m, b1, p2, nw, level - 1, out);
    }
    let mut quads = Vec::new();
    chop(p0, p1, p2, w, pow2, &mut quads);
    for (c, e) in quads {
        pb.quad_to(c.0, c.1, e.0, e.1);
    }
}

/// `SKPath.AddArc(oval, startAngle, sweepAngle)`: a new contour along the ellipse, in
/// conic segments of at most 90 degrees.
pub fn add_arc(pb: &mut PathBuilder, oval: (f32, f32, f32, f32), start: f32, sweep: f32) {
    let (l, t, r, b) = oval;
    if r <= l || b <= t || sweep == 0.0 {
        return;
    }
    let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
    let (rx, ry) = ((r - l) / 2.0, (b - t) / 2.0);
    let sweep = sweep.clamp(-360.0, 360.0);
    let n = (sweep.abs() / 90.0).ceil().max(1.0) as i32;
    let step = sweep / n as f32;
    let pt = |deg: f32| {
        let a = deg.to_radians();
        (cx + rx * a.cos(), cy + ry * a.sin())
    };
    let mut cur = pt(start);
    pb.move_to(cur.0, cur.1);
    let mut a = start;
    for _ in 0..n {
        let a1 = a + step;
        let mid = ((a + a1) / 2.0).to_radians();
        let half = (step / 2.0).to_radians();
        let k = 1.0 / half.cos();
        let c = (cx + rx * mid.cos() * k, cy + ry * mid.sin() * k);
        let e = pt(a1);
        conic_to(pb, cur, c, e, half.cos());
        cur = e;
        a = a1;
    }
}

/// `SKBitmap.Resize(info, sampling)` (`SkPixmap::scalePixels`): the image scaled onto the
/// new size with a clamped image shader and `Src` blending.
pub fn scale_pixels(bitmap: &Bitmap, w: i32, h: i32, sampling: Sampling) -> Bitmap {
    if w == bitmap.w && h == bitmap.h {
        return bitmap.clone();
    }
    let src: Vec<[u8; 4]> = bitmap
        .px
        .iter()
        .map(|c| {
            let p = premul(*c);
            [p.r, p.g, p.b, p.a]
        })
        .collect();
    let sx = bitmap.w as f32 / w as f32;
    let sy = bitmap.h as f32 / h as f32;
    let mut px = Vec::with_capacity((w.max(0) * h.max(0)) as usize);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) * sx;
            let v = (y as f32 + 0.5) * sy;
            let s = sample(&src, bitmap.w, bitmap.h, u, v, sampling, Tile::Clamp);
            px.push(unpremul(C::new(
                unorm(s.r),
                unorm(s.g),
                unorm(s.b),
                unorm(s.a),
            )));
        }
    }
    Bitmap { w, h, px }
}

fn stops(colors: &[C], pos: &Option<Vec<f32>>) -> Vec<GradientStop> {
    let n = colors.len();
    colors
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let p = match pos {
                Some(p) => p.get(i).copied().unwrap_or(1.0),
                None => {
                    if n <= 1 {
                        0.0
                    } else {
                        i as f32 / (n - 1) as f32
                    }
                }
            };
            GradientStop::new(p, c.to_skia())
        })
        .collect()
}

fn spread(t: Tile) -> SpreadMode {
    match t {
        Tile::Clamp | Tile::Decal => SpreadMode::Pad,
        Tile::Repeat => SpreadMode::Repeat,
        Tile::Mirror => SpreadMode::Reflect,
    }
}

fn make_shader(shader: &Shader) -> Option<tiny_skia::Shader<'static>> {
    match shader {
        Shader::Linear {
            p0,
            p1,
            colors,
            pos,
            tile,
        } => {
            if (p0.0 - p1.0).abs() < 1e-6 && (p0.1 - p1.1).abs() < 1e-6 {
                // Degenerate: Skia draws the last colour (clamp) or nothing.
                return Some(tiny_skia::Shader::SolidColor(
                    colors.last().copied().unwrap_or(C::TRANSPARENT).to_skia(),
                ));
            }
            tiny_skia::LinearGradient::new(
                Point::from_xy(p0.0, p0.1),
                Point::from_xy(p1.0, p1.1),
                stops(colors, pos),
                spread(*tile),
                Transform::identity(),
            )
        }
        Shader::Radial {
            center,
            radius,
            colors,
            pos,
            tile,
        } => {
            if *radius <= 0.0 {
                return Some(tiny_skia::Shader::SolidColor(
                    colors.last().copied().unwrap_or(C::TRANSPARENT).to_skia(),
                ));
            }
            tiny_skia::RadialGradient::new(
                Point::from_xy(center.0, center.1),
                0.0,
                Point::from_xy(center.0, center.1),
                *radius,
                stops(colors, pos),
                spread(*tile),
                Transform::identity(),
            )
        }
        Shader::Sweep {
            center,
            colors,
            pos,
        } => tiny_skia::SweepGradient::new(
            Point::from_xy(center.0, center.1),
            0.0,
            360.0,
            stops(colors, pos),
            SpreadMode::Pad,
            Transform::identity(),
        ),
        Shader::Image { .. } => None,
    }
}

// ---------- sampling ----------

fn cubic_weights(t: f32, b: f32, c: f32) -> [f32; 4] {
    // Mitchell-Netravali for the four taps at distances 1+t, t, 1-t, 2-t.
    let k = |x: f32| -> f32 {
        let x = x.abs();
        if x < 1.0 {
            ((12.0 - 9.0 * b - 6.0 * c) * x * x * x
                + (-18.0 + 12.0 * b + 6.0 * c) * x * x
                + (6.0 - 2.0 * b))
                / 6.0
        } else if x < 2.0 {
            ((-b - 6.0 * c) * x * x * x
                + (6.0 * b + 30.0 * c) * x * x
                + (-12.0 * b - 48.0 * c) * x
                + (8.0 * b + 24.0 * c))
                / 6.0
        } else {
            0.0
        }
    };
    [k(1.0 + t), k(t), k(1.0 - t), k(2.0 - t)]
}

fn tile_coord(v: i32, n: i32, tile: Tile) -> Option<i32> {
    match tile {
        Tile::Clamp => Some(v.clamp(0, n - 1)),
        Tile::Repeat => Some(v.rem_euclid(n)),
        Tile::Mirror => {
            let period = 2 * n;
            let m = v.rem_euclid(period);
            Some(if m < n { m } else { period - 1 - m })
        }
        Tile::Decal => {
            if v < 0 || v >= n {
                None
            } else {
                Some(v)
            }
        }
    }
}

/// Samples premultiplied pixels at `(u, v)` (pixel-centre convention), clamping texel
/// reads to the edge for filtering and treating points outside as transparent when
/// `outside` is `Decal`.
pub fn sample(
    src: &[[u8; 4]],
    w: i32,
    h: i32,
    u: f32,
    v: f32,
    sampling: Sampling,
    outside: Tile,
) -> F4 {
    sample_tiled(src, w, h, u, v, sampling, outside, outside)
}

#[allow(clippy::too_many_arguments)]
pub fn sample_tiled(
    src: &[[u8; 4]],
    w: i32,
    h: i32,
    u: f32,
    v: f32,
    sampling: Sampling,
    tile_x: Tile,
    tile_y: Tile,
) -> F4 {
    let texel = |x: i32, y: i32| -> F4 {
        let (Some(x), Some(y)) = (tile_coord(x, w, tile_x), tile_coord(y, h, tile_y)) else {
            return F4::default();
        };
        let p = src[(y * w + x) as usize];
        F4 {
            r: p[0] as f32 / 255.0,
            g: p[1] as f32 / 255.0,
            b: p[2] as f32 / 255.0,
            a: p[3] as f32 / 255.0,
        }
    };
    match sampling {
        Sampling::Nearest => {
            // SkBitmapProcState's nearest mapper biases by one 16.16 step so that exact
            // integer sample points (a scaled image's pixel centres) round down.
            let x = (u - 1.0 / 65536.0).floor() as i32;
            let y = (v - 1.0 / 65536.0).floor() as i32;
            texel(x, y)
        }
        Sampling::Linear => {
            let sx = u - 0.5;
            let sy = v - 0.5;
            let x0 = sx.floor();
            let y0 = sy.floor();
            let fx = sx - x0;
            let fy = sy - y0;
            let (x0, y0) = (x0 as i32, y0 as i32);
            let c00 = texel(x0, y0);
            let c10 = texel(x0 + 1, y0);
            let c01 = texel(x0, y0 + 1);
            let c11 = texel(x0 + 1, y0 + 1);
            let l = |a: f32, b: f32, c: f32, d: f32| {
                (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
            };
            F4 {
                r: l(c00.r, c10.r, c01.r, c11.r),
                g: l(c00.g, c10.g, c01.g, c11.g),
                b: l(c00.b, c10.b, c01.b, c11.b),
                a: l(c00.a, c10.a, c01.a, c11.a),
            }
        }
        Sampling::Cubic(b, c) => {
            let sx = u - 0.5;
            let sy = v - 0.5;
            let x0 = sx.floor();
            let y0 = sy.floor();
            let wx = cubic_weights(sx - x0, b, c);
            let wy = cubic_weights(sy - y0, b, c);
            let (x0, y0) = (x0 as i32, y0 as i32);
            let mut acc = F4::default();
            for (j, wyj) in wy.iter().enumerate() {
                for (i, wxi) in wx.iter().enumerate() {
                    let t = texel(x0 - 1 + i as i32, y0 - 1 + j as i32);
                    let k = wxi * wyj;
                    acc.r += t.r * k;
                    acc.g += t.g * k;
                    acc.b += t.b * k;
                    acc.a += t.a * k;
                }
            }
            let a = acc.a.clamp(0.0, 1.0);
            F4 {
                r: acc.r.clamp(0.0, a),
                g: acc.g.clamp(0.0, a),
                b: acc.b.clamp(0.0, a),
                a,
            }
        }
    }
}

/// A straight-colour helper over [`sample`] for effects that resample whole bitmaps.
pub fn sample_bitmap(bitmap: &Bitmap, u: f32, v: f32, sampling: Sampling, tile: Tile) -> C {
    let src: Vec<[u8; 4]> = bitmap
        .px
        .iter()
        .map(|c| {
            let p = premul(*c);
            [p.r, p.g, p.b, p.a]
        })
        .collect();
    let s = sample(&src, bitmap.w, bitmap.h, u, v, sampling, tile);
    unpremul(C::new(unorm(s.r), unorm(s.g), unorm(s.b), unorm(s.a)))
}

/// `SKBitmap.Resize(info, sampling)` / scaling a bitmap onto a new canvas of `w` x `h`.
pub fn resize(bitmap: &Bitmap, w: i32, h: i32, sampling: Sampling) -> Bitmap {
    let mut canvas = Canvas::new(w, h);
    canvas.draw_bitmap_to(
        bitmap,
        rect(0.0, 0.0, w as f32, h as f32),
        sampling,
        &Paint::default(),
    );
    canvas.into_bitmap()
}
