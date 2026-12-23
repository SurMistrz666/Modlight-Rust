//! Shapes drawn together. An effect draws its shapes one after another, up to hundreds of
//! thousands of them (the dots of a halftone, the stitches of an embroidery, the letters of
//! a digital rain), and each used to be worked out and blended before the next one, on one
//! core. The canvas lets them wait instead: what every one of them covers is worked out on
//! all cores, then they are laid on the canvas in their order, each thread with rows of its
//! own. The arithmetic is that of tiny-skia's low precision pipeline, so every pixel comes
//! out as if they had been drawn one by one.

use std::sync::Arc;

use bytemuck::allocation::cast_vec;
use bytemuck::cast_slice_mut;
use tiny_skia::{
    BlendMode, FillRule, Mask, MaskType, Path, PathBuilder, Pixmap, Point, Rect, Stroke, Transform,
};

use super::blend::Blend;
use super::blur;
use super::canvas::{
    Cap, composite_line, device_bounds, is_axis_rect, line_outline, map_rect, oval_path,
    stroke_hairline,
};
use super::color::C;
use super::raster;
use super::rect_aa::{self, Coverage};
use crate::helpers::{BAND, change_pieces};

/// Shapes that wait at most, and the pixels of their masks: past either they are drawn.
const MANY: usize = 1 << 13;
const LARGE: usize = 1 << 25;

/// Shapes, and pixels of their masks, that are worth a thread.
const SHAPES_FOR_A_THREAD: usize = 1 << 5;
const PIXELS_FOR_A_THREAD: usize = 1 << 15;

/// What a pixel of a blurred layer costs, in pixels of a mask.
const BLURRED: usize = 8;

/// A blurred layer up to this size is one thread's work and waits with the other shapes. A
/// larger one is drawn at once, with every thread at its rows.
const SMALL_LAYER: usize = 1 << 17;

/// One colour as tiny-skia lays it on: premultiplied, in 16 bits.
#[derive(Clone, Copy, Debug)]
pub struct Ink {
    rgba: [u16; 4],
    mode: Mode,
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    /// An opaque hairline, which tiny-skia draws source-over as a mix of the two colours.
    Mix,
    SrcOver,
    Plus,
    Screen,
    Multiply,
}

impl Ink {
    /// `None` for a paint that has more than one colour or another way of blending.
    pub fn of(paint: &tiny_skia::Paint) -> Option<Ink> {
        match paint.shader {
            tiny_skia::Shader::SolidColor(color) => Ink::from(color, paint.blend_mode),
            _ => None,
        }
    }

    pub fn new(color: C, blend: Blend) -> Option<Ink> {
        Ink::from(color.to_skia(), blend.to_skia())
    }

    /// The colour of a hairline, whose width below a pixel is part of it as tiny-skia has
    /// it. Only for the blends that take coverage into the colour.
    pub fn of_hairline(paint: &tiny_skia::Paint, width: f32) -> Option<Ink> {
        let mut paint = paint.clone();
        if !paint.anti_alias || !matches!(paint.blend_mode, BlendMode::SourceOver | BlendMode::Plus)
        {
            return None;
        }
        if width > 0.0 && width != 1.0 {
            let scale = (width * 256.0) as i32;
            let alpha = (255 * scale) >> 8;
            paint.shader.apply_opacity(alpha as f32 / 255.0);
        }
        let ink = Ink::of(&paint)?;
        let mix = paint.shader.is_opaque() && matches!(ink.mode, Mode::SrcOver);
        Some(Ink {
            mode: if mix { Mode::Mix } else { ink.mode },
            ..ink
        })
    }

    fn from(color: tiny_skia::Color, blend: BlendMode) -> Option<Ink> {
        let mode = match blend {
            BlendMode::SourceOver => Mode::SrcOver,
            BlendMode::Plus => Mode::Plus,
            BlendMode::Screen => Mode::Screen,
            BlendMode::Multiply => Mode::Multiply,
            _ => return None,
        };
        let c = color.premultiply();
        let rgba = [c.red(), c.green(), c.blue(), c.alpha()].map(|v| (v * 255.0 + 0.5) as u16);
        Some(Ink { rgba, mode })
    }

    /// Lays the colour on a line of pixels through what is covered of each (0 to 255).
    fn lay(self, line: &mut [[u8; 4]], cover: &[u8]) {
        match self.mode {
            Mode::Mix => {
                for (pixel, c) in line.iter_mut().zip(cover) {
                    let c = *c as u16;
                    let mix = |d: u8, s: u16| div255(d as u16 * (255 - c) + s * c) as u8;
                    let ([r, g, b, a], s) = (*pixel, self.rgba);
                    *pixel = [mix(r, s[0]), mix(g, s[1]), mix(b, s[2]), mix(a, s[3])];
                }
            }
            Mode::SrcOver => self.each(line, cover, |s, d, sa, _| s + div255(d * (255 - sa))),
            Mode::Plus => self.each(line, cover, |s, d, _, _| (s + d).min(255)),
            Mode::Screen => self.each(line, cover, |s, d, _, _| s + d - div255(s * d)),
            Mode::Multiply => self.each(line, cover, |s, d, sa, da| {
                // No more than 255 * 255 while no colour is above its alpha.
                div255(s * (255 - da) + d * (255 - sa) + s * d)
            }),
        }
    }

    #[inline(always)]
    fn each(
        self,
        line: &mut [[u8; 4]],
        cover: &[u8],
        blend: impl Fn(u16, u16, u16, u16) -> u16 + Copy,
    ) {
        for (pixel, cover) in line.iter_mut().zip(cover) {
            let s = self.rgba.map(|v| div255(v * *cover as u16));
            let d = pixel.map(u16::from);
            *pixel = [
                blend(s[0], d[0], s[3], d[3]) as u8,
                blend(s[1], d[1], s[3], d[3]) as u8,
                blend(s[2], d[2], s[3], d[3]) as u8,
                blend(s[3], d[3], s[3], d[3]) as u8,
            ];
        }
    }
}

/// tiny-skia's (and Skia's portable) `div255` of its low precision pipeline.
#[inline(always)]
fn div255(v: u16) -> u16 {
    (v + 255) >> 8
}

/// What a shape covers of the canvas, in a box inside it.
struct Cover {
    x: i32,
    y: i32,
    mask: Mask,
    /// The first covered column of each row and the one after the last.
    reach: Vec<(u32, u32)>,
}

impl Cover {
    /// The part of a coverage on a canvas of `canvas` pixels, through its clip.
    fn new(cov: Coverage, clip: Option<&Mask>, canvas: (i32, i32)) -> Option<Cover> {
        let (mw, mh) = (cov.mask.width() as i32, cov.mask.height() as i32);
        let (x, y) = (cov.x.max(0), cov.y.max(0));
        let (right, bottom) = ((cov.x + mw).min(canvas.0), (cov.y + mh).min(canvas.1));
        if right <= x || bottom <= y {
            return None;
        }
        let (w, h) = ((right - x) as usize, (bottom - y) as usize);
        let mut mask = if (x, y) == (cov.x, cov.y) && (w, h) == (mw as usize, mh as usize) {
            cov.mask
        } else {
            let mut part = Mask::new(w as u32, h as u32).unwrap();
            let first = ((y - cov.y) * mw + (x - cov.x)) as usize;
            for (row, line) in part.data_mut().chunks_exact_mut(w).enumerate() {
                line.copy_from_slice(&cov.mask.data()[first + row * mw as usize..][..w]);
            }
            part
        };
        if let Some(clip) = clip {
            let first = (y * canvas.0 + x) as usize;
            for (row, line) in mask.data_mut().chunks_exact_mut(w).enumerate() {
                let clip = &clip.data()[first + row * canvas.0 as usize..][..w];
                for (v, k) in line.iter_mut().zip(clip) {
                    *v = ((*v as u32 * *k as u32 + 127) / 255) as u8;
                }
            }
        }
        let reach = mask.data().chunks_exact(w).map(|line| {
            let (first, after) = covered(line).unwrap_or_default();
            (first as u32, after as u32)
        });
        Some(Cover {
            x,
            y,
            reach: reach.collect(),
            mask,
        })
    }

    fn lay(&self, ink: Ink, y: i32, line: &mut [[u8; 4]]) {
        let row = (y - self.y) as usize;
        let (first, after) = self.reach[row];
        if first < after {
            let (first, after) = (first as usize, after as usize);
            let cover = &self.mask.data()[row * self.mask.width() as usize..][first..after];
            ink.lay(&mut line[self.x as usize..][first..after], cover);
        }
    }
}

/// An outline as the effect gave it. Making the path of it, a stroke's above all, is work
/// for the threads too.
#[derive(Clone)]
pub enum Outline {
    Path(Path),
    /// A path moved to its place: the letters of a text.
    Moved(Arc<Path>, f32, f32),
    /// The ellipse in left, top, right, bottom.
    Oval([f32; 4]),
    /// A line of that width.
    Line(Point, Point, f32, Cap),
    /// The stroke of a path that is drawn at that scale.
    Stroke(Path, Stroke, f32),
}

impl Outline {
    pub fn path(self) -> Option<Path> {
        match self {
            Outline::Path(path) => Some(path),
            Outline::Moved(path, x, y) => moved(&path, x, y),
            Outline::Oval([l, t, r, b]) => oval_path(l, t, r, b),
            Outline::Line(a, b, width, cap) => line_outline(a, b, width, cap),
            Outline::Stroke(path, mut stroke, scale) => {
                let path = match stroke.dash.take() {
                    Some(dash) => path.dash(&dash, scale)?,
                    None => path,
                };
                path.stroke(&stroke, scale)
            }
        }
    }

    /// A box it does not leave.
    fn bounds(&self) -> Option<Rect> {
        match self {
            Outline::Path(path) => Some(path.bounds()),
            Outline::Moved(path, x, y) => {
                let b = path.bounds();
                Rect::from_ltrb(b.left() + x, b.top() + y, b.right() + x, b.bottom() + y)
            }
            Outline::Oval([l, t, r, b]) => Rect::from_ltrb(*l, *t, *r, *b),
            Outline::Line(a, b, width, _) => {
                let (left, right) = (a.x.min(b.x), a.x.max(b.x));
                let (top, bottom) = (a.y.min(b.y), a.y.max(b.y));
                Rect::from_ltrb(left, top, right, bottom)?.outset(*width, *width)
            }
            Outline::Stroke(path, stroke, _) => {
                // As far as a sharp corner's tip or a square cap's may be.
                let reach = stroke.width * stroke.miter_limit.max(1.5);
                path.bounds().outset(reach, reach)
            }
        }
    }
}

pub fn moved(path: &Path, x: f32, y: f32) -> Option<Path> {
    path.clone().transform(Transform::from_translate(x, y))
}

/// A shape as the effect gave it.
pub enum Shape {
    /// An outline and the matrix it is drawn through.
    Outline(Outline, Transform),
    /// A rectangle in device space, framed by a stroke or filled.
    Rect(Rect, Option<(f32, f32)>),
    /// A hairline in device space, well inside the canvas ([`hairline_waits`]).
    Hairline(Point, Point),
}

impl Shape {
    /// The pixels of the canvas it may reach, `None` when it is beside it.
    fn size_on(&self, canvas: (i32, i32)) -> Option<usize> {
        let b = match self {
            Shape::Outline(outline, m) => map_rect(*m, outline.bounds()?),
            Shape::Rect(r, None) => *r,
            Shape::Rect(r, Some((sx, sy))) => r.outset(*sx, *sy)?,
            Shape::Hairline(a, b) => {
                return Some(((a.x - b.x).abs() as usize + 6) * ((a.y - b.y).abs() as usize + 6));
            }
        };
        size_on(b, canvas)
    }

    fn coverage(self, canvas: (i32, i32)) -> Option<Coverage> {
        match self {
            Shape::Outline(outline, m) => outline_coverage(outline.path()?, m, canvas),
            Shape::Rect(r, None) => Some(rect_aa::fill(r)),
            Shape::Rect(r, Some(stroke)) => Some(rect_aa::frame(r, stroke)),
            Shape::Hairline(a, b) => hairline_coverage(a, b),
        }
    }
}

/// The pixels of the canvas in a box, `None` when it is beside it.
fn size_on(b: Rect, canvas: (i32, i32)) -> Option<usize> {
    let side = |from: f32, to: f32, side: i32| {
        // Room for rounding outwards; `as` keeps what is off any scale at its end.
        let (from, to) = ((from - 2.0).max(0.0), (to + 2.0).min(side as f32));
        (from < to).then(|| (to - from) as usize + 1)
    };
    Some(side(b.left(), b.right(), canvas.0)? * side(b.top(), b.bottom(), canvas.1)?)
}

/// Whether tiny-skia's hairline from `a` to `b` can be drawn in a box of its own and laid
/// on the canvas from there. It touches every pixel once while the line is shorter than
/// 511 (it halves longer ones, and the halves meet in a pixel), and gives the same
/// coverage at any whole-pixel distance as long as the line is not cut at an edge.
pub fn hairline_waits(a: Point, b: Point, canvas: (i32, i32)) -> bool {
    let inside = |p: Point| {
        (2.0..=canvas.0 as f32 - 2.0).contains(&p.x) && (2.0..=canvas.1 as f32 - 2.0).contains(&p.y)
    };
    inside(a) && inside(b) && (a.x - b.x).abs() < 500.0 && (a.y - b.y).abs() < 500.0
}

/// What a hairline covers: opaque white on nothing leaves its coverage in the alpha.
fn hairline_coverage(a: Point, b: Point) -> Option<Coverage> {
    let x = ((a.x.min(b.x) as i32) - 3).max(0);
    let y = ((a.y.min(b.y) as i32) - 3).max(0);
    let right = a.x.max(b.x).ceil() as i32 + 3;
    let bottom = a.y.max(b.y).ceil() as i32 + 3;
    let (w, h) = ((right - x) as u32, (bottom - y) as u32);
    let mut line = PathBuilder::new();
    line.move_to(a.x - x as f32, a.y - y as f32);
    line.line_to(b.x - x as f32, b.y - y as f32);
    let white = tiny_skia::Paint {
        shader: tiny_skia::Shader::SolidColor(tiny_skia::Color::WHITE),
        anti_alias: true,
        ..Default::default()
    };
    let hairline = Stroke {
        width: 0.0,
        ..Stroke::default()
    };
    let mut layer = Pixmap::new(w, h)?;
    layer.stroke_path(
        &line.finish()?,
        &white,
        &hairline,
        Transform::identity(),
        None,
    );
    let mask = Mask::from_pixmap(layer.as_ref(), MaskType::Alpha);
    Some(Coverage { x, y, mask })
}

/// What an anti-aliased outline covers: analytic coverage where Skia would use it, its
/// supersampling otherwise.
fn outline_coverage(outline: Path, matrix: Transform, canvas: (i32, i32)) -> Option<Coverage> {
    let device = outline.transform(matrix)?;
    let analytic = raster::should_use_analytic(&device, is_axis_rect(&device));
    let b = device.bounds();
    let x = (b.left().floor() as i32).max(0);
    let y = (b.top().floor() as i32).max(0);
    let right = (b.right().ceil() as i32).saturating_add(1).min(canvas.0);
    let bottom = (b.bottom().ceil() as i32).saturating_add(1).min(canvas.1);
    if right <= x || bottom <= y {
        return None;
    }
    let (w, h) = ((right - x) as u32, (bottom - y) as u32);
    let shift = Transform::from_translate(-x as f32, -y as f32);
    let mask = if analytic {
        raster::coverage(&raster::flatten_analytic(&device, shift), w, h)
    } else {
        raster::supersampled(&raster::flatten(&device, shift), w, h)
    };
    Some(Coverage { x, y, mask })
}

/// Fills a shape with any paint, now: through its coverage, or as tiny-skia does it when
/// it is not anti-aliased. `matrix` is the shader's.
pub fn fill_now(
    pm: &mut Pixmap,
    shape: Shape,
    paint: &tiny_skia::Paint<'static>,
    matrix: Transform,
    clip: Option<&Mask>,
) {
    let shape = match shape {
        Shape::Outline(outline, matrix) if !paint.anti_alias => {
            if let Some(path) = outline.path() {
                pm.fill_path(&path, paint, FillRule::Winding, matrix, clip);
            }
            return;
        }
        shape => shape,
    };
    let canvas = (pm.width() as i32, pm.height() as i32);
    let cov = shape.coverage(canvas);
    let Some(cover) = cov.and_then(|cov| Cover::new(cov, clip, canvas)) else {
        return;
    };
    let wide = canvas.0 as usize;
    if let Some(ink) = Ink::of(paint) {
        let lines = cast_slice_mut(pm.data_mut()).chunks_exact_mut(wide);
        let rows = cover.y..cover.y + cover.mask.height() as i32;
        for (y, line) in rows.clone().zip(lines.skip(rows.start as usize)) {
            cover.lay(ink, y, line);
        }
        return;
    }
    // Any other paint goes through tiny-skia on a copy of the box, whose corner the
    // shader's coordinates are moved to.
    let (x, y) = (cover.x as usize, cover.y as usize);
    let (w, h) = (cover.mask.width() as usize, cover.mask.height() as usize);
    let mut sub = Pixmap::new(w as u32, h as u32).unwrap();
    for (row, line) in sub.data_mut().chunks_exact_mut(w * 4).enumerate() {
        line.copy_from_slice(&pm.data()[((y + row) * wide + x) * 4..][..w * 4]);
    }
    let mut paint = paint.clone();
    paint
        .shader
        .transform(Transform::from_translate(-(x as f32), -(y as f32)).pre_concat(matrix));
    if let Some(all) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
        sub.fill_rect(all, &paint, Transform::identity(), Some(&cover.mask));
    }
    for (row, line) in sub.data().chunks_exact(w * 4).enumerate() {
        pm.data_mut()[((y + row) * wide + x) * 4..][..w * 4].copy_from_slice(line);
    }
}

/// A shape drawn into a layer of its own and blurred there.
pub struct Glow {
    pub outlines: Vec<Outline>,
    pub hairline: Option<(Path, Stroke)>,
    pub paint: tiny_skia::Paint<'static>,
    pub matrix: Transform,
    pub mask_blur: Option<f32>,
    pub image_blur: Option<(f32, f32)>,
    /// How far around the canvas the layer goes.
    pub margin: i32,
    /// How far the blur spreads the shape, when only what it reaches matters: the layer
    /// then has just that part.
    pub reach: Option<i32>,
}

impl Glow {
    /// The pixels of the layer at most, `None` when it is beside the canvas.
    fn size_on(&self, canvas: (i32, i32)) -> Option<usize> {
        let all = (canvas.0 + 2 * self.margin) as usize * (canvas.1 + 2 * self.margin) as usize;
        let Some(reach) = self.reach else {
            return Some(all);
        };
        let hairline = self.hairline.iter().map(|(path, _)| path.bounds());
        let bounds = self
            .outlines
            .iter()
            .filter_map(Outline::bounds)
            .chain(hairline);
        let sizes = bounds.filter_map(|b| {
            let b = map_rect(self.matrix, b).outset(reach as f32, reach as f32)?;
            // The layer's margin around the canvas counts little for a small one.
            size_on(b, canvas)
        });
        sizes.reduce(|a, b| a + b).map(|size| size.min(all))
    }

    /// The blurred layer's part on the canvas, premultiplied.
    pub fn layer(self, canvas: (i32, i32)) -> Option<Layer> {
        let pad = self.margin;
        let (mut left, mut top) = (-pad, -pad);
        let (mut right, mut bottom) = (canvas.0 + pad, canvas.1 + pad);
        let outlines: Vec<Path> = self
            .outlines
            .into_iter()
            .filter_map(Outline::path)
            .collect();
        if let Some(reach) = self.reach {
            let hairline = self.hairline.as_ref().map(|(path, _)| path);
            let (l, t, r, b) = device_bounds(&outlines, hairline, self.matrix)?;
            left = left.max(l.saturating_sub(reach));
            top = top.max(t.saturating_sub(reach));
            right = right.min(r.saturating_add(reach));
            bottom = bottom.min(b.saturating_add(reach));
        }
        let (x, y) = (left.max(0), top.max(0));
        let (x1, y1) = (right.min(canvas.0), bottom.min(canvas.1));
        if x >= x1 || y >= y1 {
            return None;
        }
        let (w, h) = (right - left, bottom - top);
        let matrix = Transform::from_translate(-left as f32, -top as f32).pre_concat(self.matrix);
        let mut layer = Pixmap::new(w as u32, h as u32)?;
        for outline in outlines {
            let shape = Shape::Outline(Outline::Path(outline), matrix);
            fill_now(&mut layer, shape, &self.paint, matrix, None);
        }
        if let Some((path, stroke)) = &self.hairline {
            stroke_hairline(&mut layer, path, &self.paint, stroke, matrix, None);
        }
        let mut px: Vec<[u8; 4]> = cast_vec(layer.take());
        if let Some(sigma) = self.mask_blur {
            px = blur::mask_blur_layer(&px, w, h, sigma);
        }
        if let Some((sx, sy)) = self.image_blur {
            px = blur::blur_premul(&px, w, h, 0, 0, w, h, sx, sy);
        }
        let wide = (x1 - x) as usize;
        if (x, y, x1, y1) != (left, top, right, bottom) {
            let first = ((y - top) * w + (x - left)) as usize;
            let lines = (0..(y1 - y) as usize).map(|row| &px[first + row * w as usize..][..wide]);
            px = lines.collect::<Vec<_>>().concat();
        }
        Some(Layer { x, y, w: wide, px })
    }
}

/// The shapes a canvas has not drawn yet, in their order.
#[derive(Default)]
pub struct Waiting {
    pieces: Vec<Piece>,
    pixels: usize,
}

struct Piece {
    what: What,
    clip: Option<Arc<Mask>>,
}

enum What {
    Shape(Shape, Ink),
    Glow(Box<Glow>, Blend),
    /// The two above when they are worked out.
    Cover(Cover, Ink),
    Layer(Layer, Blend),
    Nothing,
}

/// The part of a blurred layer that is on the canvas.
pub struct Layer {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub px: Vec<[u8; 4]>,
}

impl Waiting {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// Has a shape of one colour wait, and draws them all when there are enough.
    pub fn add(&mut self, pm: &mut Pixmap, shape: Shape, ink: Ink, clip: &Option<Arc<Mask>>) {
        if let Some(pixels) = shape.size_on((pm.width() as i32, pm.height() as i32)) {
            self.push(pm, What::Shape(shape, ink), pixels, clip);
        }
    }

    /// The same for a blurred shape whose blend leaves alone what it does not reach.
    pub fn add_glow(
        &mut self,
        pm: &mut Pixmap,
        glow: Glow,
        blend: Blend,
        clip: &Option<Arc<Mask>>,
    ) {
        let Some(pixels) = glow.size_on((pm.width() as i32, pm.height() as i32)) else {
            return;
        };
        let alone = pixels > SMALL_LAYER;
        if alone {
            self.draw(pm);
        }
        self.push(
            pm,
            What::Glow(Box::new(glow), blend),
            pixels * BLURRED,
            clip,
        );
        if alone {
            self.draw(pm);
        }
    }

    fn push(&mut self, pm: &mut Pixmap, what: What, pixels: usize, clip: &Option<Arc<Mask>>) {
        if self.pieces.len() >= MANY || self.pixels >= LARGE {
            self.draw(pm);
        }
        self.pixels += pixels;
        self.pieces.push(Piece {
            what,
            clip: clip.clone(),
        });
    }

    /// Draws them all.
    pub fn draw(&mut self, pm: &mut Pixmap) {
        if self.pieces.is_empty() {
            return;
        }
        let mut pieces = std::mem::take(&mut self.pieces);
        let pixels = std::mem::take(&mut self.pixels);
        let canvas = (pm.width() as i32, pm.height() as i32);
        let worth = pieces.len() / SHAPES_FOR_A_THREAD + pixels / PIXELS_FOR_A_THREAD;
        let nothing = || ();
        change_pieces(&mut pieces, 4, worth, nothing, |(), _, some| {
            for piece in some {
                piece.work_out(canvas);
            }
        });
        // Which of them each band of rows has to do with.
        let (wide, high) = (canvas.0 as usize, BAND as usize);
        let mut bands = vec![Vec::new(); (canvas.1 as usize).div_ceil(high)];
        for (i, piece) in pieces.iter().enumerate() {
            let rows = piece.rows();
            if !rows.is_empty() {
                let (first, last) = (rows.start / BAND, (rows.end - 1) / BAND);
                for band in &mut bands[first as usize..=last as usize] {
                    band.push(i as u32);
                }
            }
        }
        let used = |band: &Vec<u32>| !band.is_empty();
        let first = bands.iter().position(used).unwrap_or(0);
        let after = bands.iter().rposition(used).map_or(first, |i| i + 1);
        let size = wide * high;
        let lines: &mut [[u8; 4]] = cast_slice_mut(pm.data_mut());
        let end = (after * size).min(lines.len());
        change_pieces(
            &mut lines[first * size..end],
            size,
            worth,
            nothing,
            |(), i, lines| {
                let band = first + i;
                let top = band as i32 * BAND;
                for piece in bands[band].iter().map(|i| &pieces[*i as usize]) {
                    let rows = piece.rows();
                    for (y, line) in (top..).zip(lines.chunks_exact_mut(wide)) {
                        if rows.contains(&y) {
                            piece.lay(y, line);
                        }
                    }
                }
            },
        );
    }
}

impl Piece {
    /// What it covers, or its blurred layer: the part that needs nothing of the canvas.
    fn work_out(&mut self, canvas: (i32, i32)) {
        self.what = match std::mem::replace(&mut self.what, What::Nothing) {
            What::Shape(shape, ink) => shape
                .coverage(canvas)
                .and_then(|cov| Cover::new(cov, self.clip.as_deref(), canvas))
                .map_or(What::Nothing, |cover| What::Cover(cover, ink)),
            What::Glow(glow, blend) => glow
                .layer(canvas)
                .map_or(What::Nothing, |layer| What::Layer(layer, blend)),
            done => done,
        };
    }

    fn rows(&self) -> std::ops::Range<i32> {
        match &self.what {
            What::Cover(cover, _) => cover.y..cover.y + cover.mask.height() as i32,
            What::Layer(layer, _) => layer.y..layer.y + (layer.px.len() / layer.w) as i32,
            _ => 0..0,
        }
    }

    /// Lays row `y` of it on the canvas's.
    fn lay(&self, y: i32, line: &mut [[u8; 4]]) {
        match &self.what {
            What::Cover(cover, ink) => cover.lay(*ink, y, line),
            What::Layer(layer, blend) => {
                let (x, w) = (layer.x as usize, layer.w);
                let px = &layer.px[(y - layer.y) as usize * w..][..w];
                let clip = self.clip.as_ref();
                let clip = clip.map(|m| &m.data()[y as usize * line.len() + x..][..w]);
                composite_line(&mut line[x..][..w], px, clip, *blend, None, 1.0);
            }
            _ => {}
        }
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

#[cfg(test)]
mod tests {
    use tiny_skia::{Color, Paint, Shader};

    use super::*;

    /// The four ways of blending that shapes wait for, against tiny-skia's own: every
    /// coverage, over opaque and see-through pixels.
    #[test]
    fn ink_is_laid_as_tiny_skia_lays_it() {
        let modes = [
            BlendMode::SourceOver,
            BlendMode::Plus,
            BlendMode::Screen,
            BlendMode::Multiply,
        ];
        let (w, h) = (256, 64);
        let mut mask = Mask::new(w, h).unwrap();
        for (i, v) in mask.data_mut().iter_mut().enumerate() {
            *v = i as u8;
        }
        for (n, mode) in (0..80u32).flat_map(|n| modes.map(|mode| (n, mode))) {
            let mix = |i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8;
            let alpha = if n % 4 == 0 { 255 } else { mix(n * 4 + 3) };
            let color = Color::from_rgba8(mix(n * 4), mix(n * 4 + 1), mix(n * 4 + 2), alpha);
            let paint = Paint {
                shader: Shader::SolidColor(color),
                blend_mode: mode,
                anti_alias: true,
                ..Default::default()
            };
            let mut theirs = Pixmap::new(w, h).unwrap();
            let pixels: &mut [[u8; 4]] = cast_slice_mut(theirs.data_mut());
            for (i, p) in (0..).zip(pixels) {
                let a = if i / w % 2 == 0 { 255 } else { mix(i ^ n) };
                let part = |k: u32| (mix(i * 3 + k + n) as u16 * a as u16 / 255) as u8;
                *p = [part(0), part(1), part(2), a];
            }
            let mut ours = theirs.clone();
            let all = Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap();
            theirs.fill_rect(all, &paint, Transform::identity(), Some(&mask));
            let ink = Ink::of(&paint).unwrap();
            ink.lay(cast_slice_mut(ours.data_mut()), mask.data());
            assert!(ours == theirs, "{mode:?} with {color:?}");
        }
    }

    #[test]
    fn a_line_of_a_mask_is_covered_from_its_first_to_its_last_pixel() {
        assert_eq!(covered(&[0; 40]), None);
        assert_eq!(covered(&[]), None);
        for len in [1, 7, 8, 9, 40] {
            for first in 0..len {
                for last in first..len {
                    let mut line = vec![0u8; len];
                    line[first] = 1;
                    line[last] = 255;
                    assert_eq!(covered(&line), Some((first, last + 1)));
                }
            }
        }
    }
}
