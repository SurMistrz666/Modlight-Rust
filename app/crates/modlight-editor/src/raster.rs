//! Pixel work shared by the core, the effect annotations and the renderer: conversions
//! between `image::RgbaImage` (straight alpha, the document's form) and tiny-skia's
//! premultiplied `Pixmap`, Skia-like resampling and Skia's Gaussian blur.

use image::RgbaImage;
use tiny_skia::{IntSize, Mask, Pixmap, PixmapMut, Transform};

use crate::color::Color;
use crate::geom::{Rect, RectI};

/// The document image as a premultiplied pixmap.
pub fn to_pixmap(image: &RgbaImage) -> Pixmap {
    let mut data = Vec::with_capacity(image.as_raw().len());
    for p in image.pixels() {
        let [r, g, b, a] = p.0;
        if a == 255 {
            data.extend_from_slice(&[r, g, b, a]);
        } else {
            data.extend_from_slice(&[mul(r, a), mul(g, a), mul(b, a), a]);
        }
    }
    let size = IntSize::from_wh(image.width().max(1), image.height().max(1)).unwrap();
    Pixmap::from_vec(data, size).unwrap_or_else(|| Pixmap::new(1, 1).unwrap())
}

/// A premultiplied pixmap back to straight alpha.
pub fn from_pixmap(pixmap: &Pixmap) -> RgbaImage {
    let mut out = Vec::with_capacity(pixmap.data().len());
    for p in pixmap.pixels() {
        let c = p.demultiply();
        out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    RgbaImage::from_raw(pixmap.width(), pixmap.height(), out).unwrap()
}

fn mul(c: u8, a: u8) -> u8 {
    let v = c as u32 * a as u32 + 128;
    ((v + (v >> 8)) >> 8) as u8
}

/// From this many pixels on, work on them is shared between threads.
const PARALLEL_FROM: usize = 1 << 18;

fn threads_for(pixels: usize) -> usize {
    if pixels < PARALLEL_FROM {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// Hands every thread its share of the rows of `data` and the number of the first one. No
/// row may need another one's result.
fn share_rows<T: Send>(
    data: &mut [T],
    height: usize,
    threads: usize,
    work: impl Fn(usize, &mut [T]) + Sync,
) {
    if threads <= 1 || height <= 1 {
        return work(0, data);
    }
    let row = data.len() / height;
    let rows = height.div_ceil(threads);
    std::thread::scope(|scope| {
        for (n, part) in data.chunks_mut((rows * row).max(1)).enumerate() {
            let work = &work;
            scope.spawn(move || work(n * rows, part));
        }
    });
}

/// Draws one thing in bands of rows, every thread its own; `area` is what it covers of the
/// target. tiny-skia uses one thread, and a gradient or a picture as large as the display
/// takes it 20 to 40 ms.
pub fn in_bands(
    target: &mut Pixmap,
    area: Rect,
    transform: Transform,
    draw: impl Fn(&mut PixmapMut, Transform) + Sync,
) {
    let (width, height) = (target.width(), target.height());
    let across = area.right.ceil().min(width as f32) - area.left.floor().max(0.0);
    let top = area.top.floor().clamp(0.0, height as f32) as usize;
    let bottom = area.bottom.ceil().clamp(0.0, height as f32) as usize;
    if across <= 0.0 || top >= bottom {
        return;
    }
    let row = width as usize * 4;
    let threads = threads_for(across as usize * (bottom - top));
    let rows = &mut target.data_mut()[top * row..bottom * row];
    share_rows(rows, bottom - top, threads, |first, part| {
        let rows = (part.len() / row) as u32;
        if let Some(mut band) = PixmapMut::from_bytes(part, width, rows) {
            draw(
                &mut band,
                transform.post_translate(0.0, -((top + first) as f32)),
            );
        }
    });
}

/// Lays `layer` over the target with its corner at `at`, through the mask: what
/// `Pixmap::draw_pixmap` does (its arithmetic too), the rows shared between threads and
/// nothing calculated where the layer covers all or nothing.
pub fn lay_over(target: &mut Pixmap, layer: &Pixmap, at: (i32, i32), mask: Option<&Mask>) {
    let (width, height) = (target.width() as usize, target.height() as usize);
    let across = layer.width() as usize;
    let (x, y) = (at.0 as i64, at.1 as i64);
    let inside = |v: i64, end: usize| v.clamp(0, end as i64) as usize;
    let (left, right) = (inside(x, width), inside(x + across as i64, width));
    let (top, bottom) = (inside(y, height), inside(y + layer.height() as i64, height));
    if left >= right || top >= bottom {
        return;
    }
    let shares = mask.map(Mask::data).filter(|m| m.len() == width * height);
    let from = layer.data().as_chunks::<4>().0;
    let threads = threads_for((right - left) * (bottom - top));
    let rows = &mut target.data_mut()[top * width * 4..bottom * width * 4];
    share_rows(rows, bottom - top, threads, |first, part| {
        let part = part.as_chunks_mut::<4>().0;
        for (n, row) in (top + first..).zip(part.chunks_exact_mut(width)) {
            let start = (n as i64 - y) as usize * across + (left as i64 - x) as usize;
            let pixels = row[left..right].iter_mut().zip(&from[start..]);
            match shares {
                Some(shares) => pixels
                    .zip(&shares[n * width + left..])
                    .for_each(|((to, from), share)| lay(to, from, *share)),
                None => pixels.for_each(|(to, from)| lay(to, from, 255)),
            }
        }
    });
}

#[inline(always)]
fn lay(to: &mut [u8; 4], from: &[u8; 4], share: u8) {
    if share == 0 || from[3] == 0 {
        return;
    }
    if share & from[3] == 255 {
        *to = *from;
        return;
    }
    let share = share as f32 / 255.0;
    let left = 1.0 - from[3] as f32 / 255.0 * share;
    *to = std::array::from_fn(|c| (from[c] as f32 * share + to[c] as f32 * left + 0.5) as u8);
}

/// `SKBitmap.ExtractSubset` (the part of `rect` inside the image).
pub fn crop(image: &RgbaImage, rect: RectI) -> RgbaImage {
    let bounds = RectI::new(0, 0, image.width() as i32, image.height() as i32);
    let r = rect.intersect(&bounds);
    if r.width() <= 0 || r.height() <= 0 {
        return RgbaImage::new(1, 1);
    }
    image::imageops::crop_imm(
        image,
        r.left as u32,
        r.top as u32,
        r.width() as u32,
        r.height() as u32,
    )
    .to_image()
}

/// Sampling as Skia's `SKSamplingOptions` does it when a bitmap is drawn scaled: each
/// destination pixel samples the source at its mapped centre (no prefiltering).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Nearest,
    Linear,
    /// `SKCubicResampler.Mitchell` (B = C = 1/3).
    Mitchell,
    /// `SKCubicResampler.CatmullRom` (B = 0, C = 1/2).
    CatmullRom,
}

fn cubic_weight(x: f32, b: f32, c: f32) -> f32 {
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
}

/// Premultiplied float pixels, for resampling and blurring.
struct Planes {
    width: usize,
    height: usize,
    data: Vec<[f32; 4]>,
}

impl Planes {
    /// What `pixel` says of each column and row, the rows shared between threads. A blur or
    /// a mosaic of a full screen (2880 by 1800) stopped the window at every step of its
    /// strength, a blur for twice as long as now, most of it to bring the pixels here and
    /// back.
    fn make(
        (width, height): (usize, usize),
        pixel: impl Fn(usize, usize) -> [f32; 4] + Sync,
    ) -> Planes {
        let mut data = vec![[0.0; 4]; width * height];
        share_rows(
            &mut data,
            height,
            threads_for(width * height),
            |first, part| {
                for (row, line) in part.chunks_mut(width.max(1)).enumerate() {
                    for (x, out) in line.iter_mut().enumerate() {
                        *out = pixel(x, first + row);
                    }
                }
            },
        );
        Planes {
            width,
            height,
            data,
        }
    }

    fn from_image(image: &RgbaImage) -> Planes {
        let size = (image.width() as usize, image.height() as usize);
        let pixels = image.as_raw().as_chunks::<4>().0;
        Planes::make(size, |x, y| {
            let [r, g, b, a] = pixels[y * size.0 + x].map(f32::from);
            let share = a / 255.0;
            [r * share, g * share, b * share, a]
        })
    }

    fn to_image(&self) -> RgbaImage {
        let mut out = RgbaImage::new(self.width as u32, self.height as u32);
        let threads = threads_for(self.data.len());
        share_rows(&mut out, self.height, threads, |first, part| {
            let planes = &self.data[first * self.width..];
            for (p, [r, g, b, a]) in part.as_chunks_mut::<4>().0.iter_mut().zip(planes) {
                let a = a.clamp(0.0, 255.0);
                if a <= 0.0 {
                    continue;
                }
                let k = 255.0 / a;
                *p = [
                    (r * k).round().clamp(0.0, 255.0) as u8,
                    (g * k).round().clamp(0.0, 255.0) as u8,
                    (b * k).round().clamp(0.0, 255.0) as u8,
                    a.round() as u8,
                ];
            }
        });
        out
    }

    fn get(&self, x: isize, y: isize) -> [f32; 4] {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.data[y * self.width + x]
    }
}

/// `SKBitmap.Resize(info, sampling)`.
pub fn resize(image: &RgbaImage, width: u32, height: u32, filter: Filter) -> RgbaImage {
    let width = width.max(1);
    let height = height.max(1);
    if image.width() == 0 || image.height() == 0 {
        return RgbaImage::new(width, height);
    }
    let src = Planes::from_image(image);
    let sx = image.width() as f32 / width as f32;
    let sy = image.height() as f32 / height as f32;
    Planes::make((width as usize, height as usize), |x, y| {
        let (u, v) = ((x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy);
        sample(&src, u, v, filter)
    })
    .to_image()
}

fn sample(src: &Planes, u: f32, v: f32, filter: Filter) -> [f32; 4] {
    match filter {
        Filter::Nearest => src.get(u.floor() as isize, v.floor() as isize),
        Filter::Linear => {
            let fx = u - 0.5;
            let fy = v - 0.5;
            let x0 = fx.floor();
            let y0 = fy.floor();
            let tx = fx - x0;
            let ty = fy - y0;
            let (x0, y0) = (x0 as isize, y0 as isize);
            let p00 = src.get(x0, y0);
            let p10 = src.get(x0 + 1, y0);
            let p01 = src.get(x0, y0 + 1);
            let p11 = src.get(x0 + 1, y0 + 1);
            let mut out = [0.0; 4];
            for c in 0..4 {
                let top = p00[c] + (p10[c] - p00[c]) * tx;
                let bottom = p01[c] + (p11[c] - p01[c]) * tx;
                out[c] = top + (bottom - top) * ty;
            }
            out
        }
        Filter::Mitchell | Filter::CatmullRom => {
            let (b, c) = if filter == Filter::Mitchell {
                (1.0 / 3.0, 1.0 / 3.0)
            } else {
                (0.0, 0.5)
            };
            let fx = u - 0.5;
            let fy = v - 0.5;
            let x0 = fx.floor();
            let y0 = fy.floor();
            let tx = fx - x0;
            let ty = fy - y0;
            let mut out = [0.0f32; 4];
            for j in -1..=2isize {
                let wy = cubic_weight(j as f32 - ty, b, c);
                if wy == 0.0 {
                    continue;
                }
                for i in -1..=2isize {
                    let wx = cubic_weight(i as f32 - tx, b, c);
                    if wx == 0.0 {
                        continue;
                    }
                    let p = src.get(x0 as isize + i, y0 as isize + j);
                    for k in 0..4 {
                        out[k] += p[k] * wx * wy;
                    }
                }
            }
            // Cubic overshoot is clamped like Skia clamps premultiplied channels.
            out[3] = out[3].clamp(0.0, 255.0);
            for k in 0..3 {
                out[k] = out[k].clamp(0.0, out[3]);
            }
            out
        }
    }
}

/// The picture made smaller for the screen: what `image::imageops::resize` makes with
/// its triangle, the rows shared between threads. That took 55 ms of every zoom step and
/// every step of an effect's slider for a full screen (2880 by 1800) shown at 94 %.
/// A see-through pixel's colour counts as much as there is of it, as it does for Skia:
/// what is not there at all is black, and would darken every edge beside it.
pub fn shrink(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (width, height) = (width.max(1) as usize, height.max(1) as usize);
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let columns = triangle(sw, width);
    let rows = triangle(sh, height);
    let source = image.as_raw();
    let solid = source.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let mut out = vec![0u8; width * height * 4];
    share_rows(&mut out, height, threads_for(sw * sh), |first, part| {
        let mut line = vec![0f32; sw * 4];
        for (row, out) in part.chunks_exact_mut(width * 4).enumerate() {
            line.fill(0.0);
            let (top, weights) = &rows[first + row];
            for (n, weight) in weights.iter().enumerate() {
                let from = &source[(top + n) * sw * 4..][..sw * 4];
                if solid {
                    for (sum, v) in line.iter_mut().zip(from) {
                        *sum += *v as f32 * weight;
                    }
                    continue;
                }
                let pixels = from.as_chunks::<4>().0;
                for (sum, v) in line.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
                    let share = v[3] as f32 / 255.0 * weight;
                    for c in 0..3 {
                        sum[c] += v[c] as f32 * share;
                    }
                    sum[3] += v[3] as f32 * weight;
                }
            }
            for (pixel, (left, weights)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                let mut sum = [0f32; 4];
                for (from, weight) in line[left * 4..].as_chunks::<4>().0.iter().zip(weights) {
                    for c in 0..4 {
                        sum[c] += from[c] * weight;
                    }
                }
                if !solid && sum[3] > 0.0 {
                    let there = sum[3] / 255.0;
                    sum[..3].iter_mut().for_each(|c| *c /= there);
                }
                for c in 0..4 {
                    pixel[c] = sum[c].round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    });
    RgbaImage::from_raw(width as u32, height as u32, out).unwrap()
}

/// For each of `to` places the first of the `from` places it is made of and their shares.
fn triangle(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let reach = ratio.max(1.0);
    (0..to)
        .map(|n| {
            let middle = (n as f32 + 0.5) * ratio;
            let first = ((middle - reach).floor().max(0.0) as usize).min(from - 1);
            let last = ((middle + reach).ceil() as usize).clamp(first + 1, from);
            let mut shares: Vec<f32> = (first..last)
                .map(|x| (1.0 - ((x as f32 + 0.5 - middle) / reach).abs()).max(0.0))
                .collect();
            let sum: f32 = shares.iter().sum();
            shares.iter_mut().for_each(|s| *s /= sum);
            (first, shares)
        })
        .collect()
}

/// `SKImageFilter.CreateBlur(sigma, sigma)` on a premultiplied image with transparent
/// edges (Skia's decal tiling): three box passes per axis, the SVG/Skia approximation of
/// a Gaussian (`window = floor(sigma * 3 * sqrt(2 * pi) / 4 + 0.5)`).
pub fn gaussian_blur(image: &RgbaImage, sigma: f32) -> RgbaImage {
    if sigma <= 0.0 || image.width() == 0 || image.height() == 0 {
        return image.clone();
    }
    let mut planes = Planes::from_image(image);
    blur_planes(&mut planes, sigma);
    planes.to_image()
}

/// The same blur of a shape in one colour: a shadow, of which `alpha` is each pixel's. One
/// channel instead of four, sixteen lines at a time, takes a sixth of the time.
pub fn shadow(
    width: u32,
    height: u32,
    mut alpha: Vec<f32>,
    color: Color,
    sigma: f32,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let (w, h) = (width as usize, height as usize);
    if sigma > 0.0 {
        blur_alpha(&mut alpha, w, h, sigma);
    }
    let shades: Vec<[u8; 4]> = (0..=255u8)
        .map(|a| [mul(color.r, a), mul(color.g, a), mul(color.b, a), a])
        .collect();
    share_rows(pixmap.data_mut(), h, threads_for(w * h), |first, part| {
        let part = part.as_chunks_mut::<4>().0;
        for (pixel, alpha) in part.iter_mut().zip(&alpha[first * w..]) {
            *pixel = shades[(alpha + 0.5) as u8 as usize];
        }
    });
    Some(pixmap)
}

/// [`blur_planes`] of one channel.
fn blur_alpha(alpha: &mut [f32], w: usize, h: usize, sigma: f32) {
    let passes = &box_passes(sigma);
    let threads = threads_for(w * h);
    share_rows(alpha, h, threads, |_, rows| {
        let (mut line, mut out) = (Vec::new(), Vec::new());
        for rows in rows.chunks_mut(w * COLUMNS) {
            line.clear();
            line.resize(w, [0.0; COLUMNS]);
            for (n, row) in rows.chunks(w).enumerate() {
                line.iter_mut().zip(row).for_each(|(line, a)| line[n] = *a);
            }
            blur_line(&mut line, &mut out, passes);
            for (n, row) in rows.chunks_mut(w).enumerate() {
                row.iter_mut().zip(&line).for_each(|(a, line)| *a = line[n]);
            }
        }
    });
    share_columns(alpha, w, h, threads, |mut share| {
        let (mut line, mut out) = (Vec::with_capacity(h), Vec::new());
        for x in (0..share[0].len()).step_by(COLUMNS) {
            let end = (x + COLUMNS).min(share[0].len());
            line.clear();
            line.extend(share.iter().map(|piece| {
                let mut lanes = [0.0; COLUMNS];
                lanes[..end - x].copy_from_slice(&piece[x..end]);
                lanes
            }));
            blur_line(&mut line, &mut out, passes);
            for (piece, lanes) in share.iter_mut().zip(&line) {
                piece[x..end].copy_from_slice(&lanes[..end - x]);
            }
        }
    });
}

fn blur_line<const N: usize>(
    line: &mut Vec<[f32; N]>,
    out: &mut Vec<[f32; N]>,
    passes: &[(usize, isize)],
) {
    for &(size, left) in passes {
        box_line(line, out, size, left);
        std::mem::swap(line, out);
    }
}

/// Hands every thread its share of the columns, as its piece of every row.
fn share_columns<T: Send>(
    data: &mut [T],
    w: usize,
    h: usize,
    threads: usize,
    work: impl Fn(Vec<&mut [T]>) + Sync,
) {
    let columns = w.div_ceil(threads).next_multiple_of(COLUMNS);
    let mut shares: Vec<Vec<&mut [T]>> = Vec::new();
    shares.resize_with(w.div_ceil(columns), || Vec::with_capacity(h));
    for row in data.chunks_mut(w) {
        for (share, piece) in shares.iter_mut().zip(row.chunks_mut(columns)) {
            share.push(piece);
        }
    }
    if threads == 1 {
        shares.into_iter().for_each(work);
    } else {
        std::thread::scope(|scope| {
            for share in shares {
                let work = &work;
                scope.spawn(move || work(share));
            }
        });
    }
}

fn box_passes(sigma: f32) -> Vec<(usize, isize)> {
    let factor = 3.0 * (2.0 * std::f64::consts::PI).sqrt() / 4.0;
    let window = ((sigma as f64 * factor + 0.5).floor() as usize).max(1);
    if window % 2 == 1 {
        let half = (window / 2) as isize;
        vec![(window, half), (window, half), (window, half)]
    } else {
        // Two boxes of `window` centred on the left and right pixel boundaries, then one
        // of `window + 1` centred on the pixel.
        let half = (window / 2) as isize;
        vec![(window, half), (window, half - 1), (window + 1, half)]
    }
}

/// Columns taken in one sweep down the image: read one at a time, every pixel of a tall
/// image is a cache miss.
const COLUMNS: usize = 16;

/// Every line is independent of the others, so the order they are done in, and by which
/// thread, does not show in the result.
fn blur_planes(planes: &mut Planes, sigma: f32) {
    let passes = &box_passes(sigma);
    let (w, h) = (planes.width, planes.height);
    if w == 0 || h == 0 {
        return;
    }
    let threads = threads_for(w * h);
    share_rows(&mut planes.data, h, threads, |_, rows| {
        let (mut line, mut out) = (Vec::new(), Vec::new());
        for row in rows.chunks_mut(w) {
            line.clear();
            line.extend_from_slice(row);
            blur_line(&mut line, &mut out, passes);
            row.copy_from_slice(&line);
        }
    });
    share_columns(&mut planes.data, w, h, threads, |mut share| {
        let width = share[0].len();
        let mut lines: [Vec<[f32; 4]>; COLUMNS] = std::array::from_fn(|_| Vec::with_capacity(h));
        let mut out = Vec::new();
        for x in (0..width).step_by(COLUMNS) {
            let end = (x + COLUMNS).min(width);
            let lines = &mut lines[..end - x];
            lines.iter_mut().for_each(Vec::clear);
            for piece in &share {
                for (line, pixel) in lines.iter_mut().zip(&piece[x..end]) {
                    line.push(*pixel);
                }
            }
            for line in lines.iter_mut() {
                blur_line(line, &mut out, passes);
            }
            for (y, piece) in share.iter_mut().enumerate() {
                for (line, pixel) in lines.iter().zip(&mut piece[x..end]) {
                    *pixel = line[y];
                }
            }
        }
    });
}

/// One box pass over a line with transparent outside: `out[i]` is the mean of
/// `input[i - left .. i - left + size]`.
fn box_line<const N: usize>(input: &[[f32; N]], out: &mut Vec<[f32; N]>, size: usize, left: isize) {
    let n = input.len() as isize;
    out.clear();
    out.resize(input.len(), [0.0; N]);
    let mut sum = [0.0f32; N];
    let first = -left;
    for k in first..first + size as isize {
        if (0..n).contains(&k) {
            for c in 0..N {
                sum[c] += input[k as usize][c];
            }
        }
    }
    let inv = 1.0 / size as f32;
    for i in 0..n {
        for c in 0..N {
            out[i as usize][c] = sum[c] * inv;
        }
        let leaving = i - left;
        let entering = i - left + size as isize;
        if (0..n).contains(&leaving) {
            for c in 0..N {
                sum[c] -= input[leaving as usize][c];
            }
        }
        if (0..n).contains(&entering) {
            for c in 0..N {
                sum[c] += input[entering as usize][c];
            }
        }
    }
}

/// Pads an image by `pad` pixels on every side with its edge pixels (a clamp shader).
pub fn extend_clamped(
    image: &RgbaImage,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
) -> RgbaImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut out = RgbaImage::new(image.width() + left + right, image.height() + top + bottom);
    let (width, height) = (out.width() as usize, out.height() as usize);
    let (left, top) = (left as usize, top as usize);
    let pixels = image.as_raw().as_chunks::<4>().0;
    share_rows(
        &mut out,
        height,
        threads_for(width * height),
        |first, part| {
            let lines = part.as_chunks_mut::<4>().0.chunks_mut(width);
            for (row, line) in lines.enumerate() {
                let y = (first + row).saturating_sub(top).min(h - 1);
                let from = &pixels[y * w..][..w];
                line[..left].fill(from[0]);
                line[left..left + w].copy_from_slice(from);
                line[left + w..].fill(from[w - 1]);
            }
        },
    );
    out
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    /// The threads change no pixel of a picture that is resized or made larger by its edges.
    #[test]
    fn a_picture_worked_on_in_parts_is_whole() {
        let image = RgbaImage::from_fn(700, 500, |x, y| {
            Rgba([(x * 3) as u8, (y * 5) as u8, (x ^ y) as u8, 255])
        });
        for filter in [Filter::Nearest, Filter::Linear, Filter::CatmullRom] {
            assert!(resize(&image, 700, 500, filter) == image, "{filter:?}");
        }
        let twice = resize(&image, 1400, 1000, Filter::Nearest);
        for (x, y, p) in twice.enumerate_pixels() {
            assert_eq!(p, image.get_pixel(x / 2, y / 2), "{x}, {y}");
        }
        let larger = extend_clamped(&image, 3, 5, 7, 11);
        assert_eq!(larger.dimensions(), (710, 516));
        for (x, y, p) in larger.enumerate_pixels() {
            let (x, y) = (x.saturating_sub(3).min(699), y.saturating_sub(5).min(499));
            assert_eq!(p, image.get_pixel(x, y), "{x}, {y}");
        }
    }

    /// The blur as it was first written, one line after another.
    fn blur_planes_plainly(planes: &mut Planes, sigma: f32) {
        let passes = box_passes(sigma);
        let (w, h) = (planes.width, planes.height);
        let mut line = Vec::new();
        let mut out = Vec::new();
        for &(size, left) in &passes {
            for y in 0..h {
                line.clear();
                line.extend_from_slice(&planes.data[y * w..(y + 1) * w]);
                box_line(&line, &mut out, size, left);
                planes.data[y * w..(y + 1) * w].copy_from_slice(&out);
            }
        }
        for &(size, left) in &passes {
            for x in 0..w {
                line.clear();
                line.extend((0..h).map(|y| planes.data[y * w + x]));
                box_line(&line, &mut out, size, left);
                for (y, v) in out.iter().enumerate() {
                    planes.data[y * w + x] = *v;
                }
            }
        }
    }

    fn noise(seed: u32) -> impl FnMut() -> u32 {
        let mut seed = seed;
        move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        }
    }

    /// A pixmap of random pixels, many of them wholly opaque or empty.
    fn random(width: u32, height: u32, seed: u32) -> Pixmap {
        let mut next = noise(seed);
        to_pixmap(&RgbaImage::from_fn(width, height, |_, _| {
            let [r, g, b, a] = next().to_le_bytes();
            let a = [0, 255, 255, a ^ r][(next() % 4) as usize];
            Rgba([r, g, b, a])
        }))
    }

    fn most_apart(a: &Pixmap, b: &Pixmap) -> u8 {
        let pairs = a.data().iter().zip(b.data());
        pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    }

    /// Its own arithmetic and its threads, but tiny-skia's pixels.
    #[test]
    fn laying_over_is_what_tiny_skia_draws() {
        let paint = tiny_skia::PixmapPaint::default();
        for (w, h, x, y) in [
            (900, 700, 0, 0),
            (300, 200, -70, 650),
            (1300, 900, -200, -100),
        ] {
            let (under, layer) = (random(900, 700, 3), random(w, h, 5));
            let mut mask = Mask::new(900, 700).unwrap();
            let mut next = noise(9);
            for share in mask.data_mut() {
                *share = [0, 255, 255, next() as u8][(next() % 4) as usize];
            }
            for mask in [None, Some(&mask)] {
                let (mut ours, mut theirs) = (under.clone(), under.clone());
                lay_over(&mut ours, &layer, (x, y), mask);
                let place = Transform::identity();
                theirs.draw_pixmap(x, y, layer.as_ref(), &paint, place, mask);
                assert!(most_apart(&ours, &theirs) <= 1, "{w} by {h} at {x}, {y}");
                assert!(ours.data() != under.data());
            }
        }
    }

    /// One channel blurred for four: the same shadow, whatever its colour.
    #[test]
    fn a_shadow_is_the_blur_of_its_shape() {
        for (w, h, sigma) in [(7, 5, 2.0), (701, 523, 9.7), (33, 700, 0.8)] {
            let mut next = noise(7);
            let alpha: Vec<f32> = (0..w * h)
                .map(|_| [0.0, 90.0][(next() % 2) as usize])
                .collect();
            for color in [Color::BLACK, Color::rgb(200, 40, 250)] {
                let mut planes = Planes {
                    width: w,
                    height: h,
                    data: alpha
                        .iter()
                        .map(|a| [color.r, color.g, color.b, 255].map(|c| c as f32 * a / 255.0))
                        .collect(),
                };
                blur_planes_plainly(&mut planes, sigma);
                let ours = shadow(w as u32, h as u32, alpha.clone(), color, sigma).unwrap();
                for (ours, blurred) in ours.data().as_chunks::<4>().0.iter().zip(&planes.data) {
                    for (ours, blurred) in ours.iter().zip(blurred) {
                        assert!((*ours as f32 - blurred).abs() < 1.01, "{w} by {h}");
                    }
                }
            }
        }
    }

    /// A picture drawn by several threads has no seams.
    #[test]
    fn bands_are_the_picture_drawn_at_once() {
        let picture = random(500, 400, 11);
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        };
        let transform = Transform::from_row(2.3, 0.0, 0.0, 2.3, -100.4, 77.7);
        let (mut ours, mut theirs) = (random(900, 700, 3), random(900, 700, 3));
        let area = Rect::from_xywh(-100.4, 77.7, 1150.0, 920.0);
        in_bands(&mut ours, area, transform, |band, transform| {
            band.draw_pixmap(0, 0, picture.as_ref(), &paint, transform, None);
        });
        theirs.draw_pixmap(0, 0, picture.as_ref(), &paint, transform, None);
        assert!(most_apart(&ours, &theirs) <= 1);
        // Nothing of it on the target, nothing to do.
        let before = ours.clone();
        let beside = Rect::from_xywh(2000.0, 0.0, 10.0, 10.0);
        in_bands(&mut ours, beside, transform, |_, _| panic!("drawn"));
        assert_eq!(ours, before);
    }

    /// The threads change no pixel, and it is the picture the canvas showed before; of a
    /// see-through one, that of its premultiplied pixels.
    #[test]
    fn shrinking_is_the_triangle_of_the_image_crate() {
        use image::imageops::{FilterType, resize};
        let mut seed = 7u32;
        let see_through = RgbaImage::from_fn(1300, 900, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgba(seed.to_be_bytes())
        });
        let mut solid = see_through.clone();
        solid.pixels_mut().for_each(|p| p[3] = 255);
        for image in [&solid, &see_through] {
            let premultiplied = image::Rgba32FImage::from_fn(1300, 900, |x, y| {
                let [r, g, b, a] = image.get_pixel(x, y).0.map(|v| v as f32 / 255.0);
                Rgba([r * a, g * a, b * a, a])
            });
            for (w, h) in [(1299, 899), (1000, 692), (650, 450), (91, 63), (1, 1)] {
                let ours = shrink(image, w, h);
                let theirs = resize(&premultiplied, w, h, FilterType::Triangle);
                let most = ours
                    .pixels()
                    .zip(theirs.pixels())
                    .flat_map(|(ours, theirs)| {
                        let [r, g, b, a] = theirs.0;
                        let theirs = [r / a, g / a, b / a, a].map(|v| (v * 255.0).round() as u8);
                        std::array::from_fn::<u8, 4, _>(|c| ours[c].abs_diff(theirs[c]))
                    });
                let most = most.max();
                assert!(most <= Some(1), "{w} by {h}: {most:?}");
            }
        }
    }

    /// White beside nothing is white that fades: what is not there has no colour to give.
    /// The rim of a round window corner went grey as soon as the picture was zoomed out.
    #[test]
    fn a_shrunk_edge_keeps_its_colour() {
        let half = RgbaImage::from_fn(64, 8, |x, _| {
            Rgba(if x < 31 { [255; 4] } else { [0, 0, 0, 0] })
        });
        let small = shrink(&half, 20, 3);
        let edge: Vec<_> = (0..20).map(|x| small.get_pixel(x, 1).0).collect();
        assert!(edge.iter().any(|p| p[3] > 0 && p[3] < 255), "{edge:?}");
        for p in edge {
            assert!(p[3] == 0 || p[0] >= 254, "{p:?}");
        }
    }

    /// The sweeps of columns and the threads change no pixel.
    #[test]
    fn a_blur_in_parts_is_the_same_blur() {
        // The last one is large enough for threads; none is a multiple of the sweep.
        for (w, h, sigma) in [(1, 1, 2.0), (37, 5, 0.6), (5, 61, 7.3), (701, 523, 11.0)] {
            let mut seed = 7u32;
            let data: Vec<[f32; 4]> = (0..w * h)
                .map(|_| {
                    std::array::from_fn(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 24) as f32
                    })
                })
                .collect();
            let planes = || Planes {
                width: w,
                height: h,
                data: data.clone(),
            };
            let (mut a, mut b) = (planes(), planes());
            blur_planes(&mut a, sigma);
            blur_planes_plainly(&mut b, sigma);
            assert!(a.data == b.data, "{w}x{h}, sigma {sigma}");
        }
    }

    #[test]
    fn premultiply_round_trip_keeps_opaque_pixels() {
        let img = RgbaImage::from_pixel(3, 2, Rgba([10, 200, 30, 255]));
        assert_eq!(from_pixmap(&to_pixmap(&img)), img);
    }

    #[test]
    fn blur_spreads_and_keeps_energy_inside_large_image() {
        let mut img = RgbaImage::from_pixel(41, 41, Rgba([0, 0, 0, 0]));
        img.put_pixel(20, 20, Rgba([255, 255, 255, 255]));
        let out = gaussian_blur(&img, 3.0);
        let total: u32 = out.pixels().map(|p| p.0[3] as u32).sum();
        assert!(total > 200 && total < 300, "{total}");
        assert!(out.get_pixel(20, 20).0[3] < 50);
        assert!(out.get_pixel(23, 20).0[3] > 0);
    }

    #[test]
    fn nearest_upscale_repeats_pixels() {
        let mut img = RgbaImage::new(2, 1);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, Rgba([0, 0, 255, 255]));
        let out = resize(&img, 4, 2, Filter::Nearest);
        assert_eq!(out.get_pixel(1, 1).0, [255, 0, 0, 255]);
        assert_eq!(out.get_pixel(2, 0).0, [0, 0, 255, 255]);
    }
}
