//! Pixel work shared by the core, the effect annotations and the renderer: conversions
//! between `image::RgbaImage` (straight alpha, the document's form) and tiny-skia's
//! premultiplied `Pixmap`, Skia-like resampling and Skia's Gaussian blur.

use image::{Rgba, RgbaImage};
use tiny_skia::{IntSize, Pixmap, PremultipliedColorU8};

use crate::geom::RectI;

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
    fn from_image(image: &RgbaImage) -> Planes {
        let data = image
            .pixels()
            .map(|p| {
                let a = p.0[3] as f32 / 255.0;
                [
                    p.0[0] as f32 * a,
                    p.0[1] as f32 * a,
                    p.0[2] as f32 * a,
                    p.0[3] as f32,
                ]
            })
            .collect();
        Planes {
            width: image.width() as usize,
            height: image.height() as usize,
            data,
        }
    }

    fn to_image(&self) -> RgbaImage {
        let mut out = RgbaImage::new(self.width as u32, self.height as u32);
        for (i, p) in out.pixels_mut().enumerate() {
            let [r, g, b, a] = self.data[i];
            let a = a.clamp(0.0, 255.0);
            *p = if a <= 0.0 {
                Rgba([0, 0, 0, 0])
            } else {
                let k = 255.0 / a;
                Rgba([
                    (r * k).round().clamp(0.0, 255.0) as u8,
                    (g * k).round().clamp(0.0, 255.0) as u8,
                    (b * k).round().clamp(0.0, 255.0) as u8,
                    a.round() as u8,
                ])
            };
        }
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
    let mut out = Planes {
        width: width as usize,
        height: height as usize,
        data: vec![[0.0; 4]; width as usize * height as usize],
    };
    for y in 0..height as usize {
        let v = (y as f32 + 0.5) * sy;
        for x in 0..width as usize {
            let u = (x as f32 + 0.5) * sx;
            out.data[y * width as usize + x] = sample(&src, u, v, filter);
        }
    }
    out.to_image()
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
pub fn shrink(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (width, height) = (width.max(1) as usize, height.max(1) as usize);
    let (sw, sh) = (image.width() as usize, image.height() as usize);
    let columns = triangle(sw, width);
    let rows = triangle(sh, height);
    let source = image.as_raw();
    let mut out = vec![0u8; width * height * 4];
    let threads = if sw * sh < PARALLEL_FROM {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    let band = height.div_ceil(threads);
    let make = |first: usize, part: &mut [u8]| {
        let mut line = vec![0f32; sw * 4];
        for (row, out) in part.chunks_exact_mut(width * 4).enumerate() {
            line.fill(0.0);
            let (top, weights) = &rows[first + row];
            for (n, weight) in weights.iter().enumerate() {
                let from = &source[(top + n) * sw * 4..][..sw * 4];
                for (sum, v) in line.iter_mut().zip(from) {
                    *sum += *v as f32 * weight;
                }
            }
            for (pixel, (left, weights)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                let mut sum = [0f32; 4];
                for (from, weight) in line[left * 4..].as_chunks::<4>().0.iter().zip(weights) {
                    for c in 0..4 {
                        sum[c] += from[c] * weight;
                    }
                }
                for c in 0..4 {
                    pixel[c] = sum[c].round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    };
    if threads == 1 {
        make(0, &mut out);
    } else {
        std::thread::scope(|scope| {
            for (n, part) in out.chunks_mut(band * width * 4).enumerate() {
                let make = &make;
                scope.spawn(move || make(n * band, part));
            }
        });
    }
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

/// The same blur on a premultiplied pixmap, in place (used for drop shadows).
pub fn gaussian_blur_pixmap(pixmap: &mut Pixmap, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let mut planes = Planes {
        width: pixmap.width() as usize,
        height: pixmap.height() as usize,
        data: pixmap
            .pixels()
            .iter()
            .map(|p| {
                [
                    p.red() as f32,
                    p.green() as f32,
                    p.blue() as f32,
                    p.alpha() as f32,
                ]
            })
            .collect(),
    };
    blur_planes(&mut planes, sigma);
    for (dst, src) in pixmap.pixels_mut().iter_mut().zip(&planes.data) {
        let a = src[3].round().clamp(0.0, 255.0) as u8;
        let c = |v: f32| (v.round().clamp(0.0, a as f32)) as u8;
        *dst = PremultipliedColorU8::from_rgba(c(src[0]), c(src[1]), c(src[2]), a)
            .unwrap_or(PremultipliedColorU8::TRANSPARENT);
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

/// From this many pixels on the rows and the columns are shared between threads.
const PARALLEL_FROM: usize = 1 << 18;

/// Every line is independent of the others, so the order they are done in, and by which
/// thread, does not show in the result.
fn blur_planes(planes: &mut Planes, sigma: f32) {
    let passes = box_passes(sigma);
    let (w, h) = (planes.width, planes.height);
    if w == 0 || h == 0 {
        return;
    }
    let threads = if w * h < PARALLEL_FROM {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    let passes = &passes;

    let blur_rows = |rows: &mut [[f32; 4]]| {
        let (mut line, mut out) = (Vec::new(), Vec::new());
        for row in rows.chunks_mut(w) {
            line.clear();
            line.extend_from_slice(row);
            for &(size, left) in passes {
                box_line(&line, &mut out, size, left);
                std::mem::swap(&mut line, &mut out);
            }
            row.copy_from_slice(&line);
        }
    };
    let rows = h.div_ceil(threads) * w;
    if threads == 1 {
        blur_rows(&mut planes.data);
    } else {
        std::thread::scope(|scope| {
            for part in planes.data.chunks_mut(rows) {
                scope.spawn(|| blur_rows(part));
            }
        });
    }

    // Each thread's share of the columns, as its piece of every row.
    let columns = w.div_ceil(threads).next_multiple_of(COLUMNS);
    let mut shares: Vec<Vec<&mut [[f32; 4]]>> = Vec::new();
    shares.resize_with(w.div_ceil(columns), || Vec::with_capacity(h));
    for row in planes.data.chunks_mut(w) {
        for (share, piece) in shares.iter_mut().zip(row.chunks_mut(columns)) {
            share.push(piece);
        }
    }
    let blur_columns = |mut share: Vec<&mut [[f32; 4]]>| {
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
                for &(size, left) in passes {
                    box_line(line, &mut out, size, left);
                    std::mem::swap(line, &mut out);
                }
            }
            for (y, piece) in share.iter_mut().enumerate() {
                for (line, pixel) in lines.iter().zip(&mut piece[x..end]) {
                    *pixel = line[y];
                }
            }
        }
    };
    if threads == 1 {
        shares.into_iter().for_each(blur_columns);
    } else {
        std::thread::scope(|scope| {
            for share in shares {
                scope.spawn(|| blur_columns(share));
            }
        });
    }
}

/// One box pass over a line with transparent outside: `out[i]` is the mean of
/// `input[i - left .. i - left + size]`.
fn box_line(input: &[[f32; 4]], out: &mut Vec<[f32; 4]>, size: usize, left: isize) {
    let n = input.len() as isize;
    out.clear();
    out.resize(input.len(), [0.0; 4]);
    let mut sum = [0.0f32; 4];
    let first = -left;
    for k in first..first + size as isize {
        if (0..n).contains(&k) {
            for c in 0..4 {
                sum[c] += input[k as usize][c];
            }
        }
    }
    let inv = 1.0 / size as f32;
    for i in 0..n {
        for c in 0..4 {
            out[i as usize][c] = sum[c] * inv;
        }
        let leaving = i - left;
        let entering = i - left + size as isize;
        if (0..n).contains(&leaving) {
            for c in 0..4 {
                sum[c] -= input[leaving as usize][c];
            }
        }
        if (0..n).contains(&entering) {
            for c in 0..4 {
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
    let (w, h) = (image.width(), image.height());
    let mut out = RgbaImage::new(w + left + right, h + top + bottom);
    for y in 0..out.height() {
        let sy = (y as i64 - top as i64).clamp(0, h as i64 - 1) as u32;
        for x in 0..out.width() {
            let sx = (x as i64 - left as i64).clamp(0, w as i64 - 1) as u32;
            out.put_pixel(x, y, *image.get_pixel(sx, sy));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The threads change no pixel, and it is the picture the canvas showed before.
    #[test]
    fn shrinking_is_the_triangle_of_the_image_crate() {
        use image::imageops::{FilterType, resize};
        let mut seed = 7u32;
        let image = RgbaImage::from_fn(1300, 900, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Rgba(seed.to_be_bytes())
        });
        for (w, h) in [(1299, 899), (1000, 692), (650, 450), (91, 63), (1, 1)] {
            let (ours, theirs) = (
                shrink(&image, w, h),
                resize(&image, w, h, FilterType::Triangle),
            );
            let pairs = ours.as_raw().iter().zip(theirs.as_raw());
            let most = pairs.map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most <= Some(1), "{w} by {h}: {most:?}");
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
