//! `Core/ImageEffects/Helpers`: `ProceduralEffectHelper`, `AnalogEffectHelper` and
//! `DistortionEffectHelper`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::Zeroable;
use bytemuck::allocation::zeroed_vec;

use crate::sk::{Bitmap, C, Canvas, Paint, Sampling, Tile, round};

// ---------- Rows on every core ----------

/// The pixels of an effect's own loop that are worth a thread, and those of a plain pass
/// over a layer: starting one takes as long as working out so many. (Effects also draw
/// thousands of small glowing shapes, each with a layer of its own.)
const WORTH_A_THREAD: usize = 1 << 12;
const LAYER_WORTH_A_THREAD: usize = 1 << 16;

/// Rows a thread takes at a time: few enough that no thread is left with the slow part of
/// a picture alone.
pub const BAND: i32 = 8;

/// How many threads work together on `pieces` pieces with work for `worth` threads in them.
fn threads(worth: usize, pieces: usize) -> usize {
    if worth < 2 {
        return 1;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    pieces.min(cores).min(worth).max(1)
}

/// Upstream's `for y in 0..rows { for x in .. { pixels.push(..) } }`, with the rows shared
/// out to every core and put together in their order: `row(y, pixels)` pushes the pixels of
/// row `y`. It cannot change anything outside, so what it gives does not depend on who
/// works out which row when. (An effect runs on the UI thread at every step of a slider: on
/// one core the window stood still for up to four seconds on a 2560 x 1600 picture.)
pub fn rows<T: Copy + Send + Zeroable>(
    pixels: &mut Vec<T>,
    rows: i32,
    row: impl Fn(i32, &mut Vec<T>) + Sync,
) {
    let rows = rows.max(0);
    let in_turn = |pixels: &mut Vec<T>| {
        for y in 0..rows {
            row(y, pixels);
        }
    };
    // Every caller makes room for the whole picture first.
    let size = pixels.capacity() - pixels.len();
    let worth = size / WORTH_A_THREAD;
    if threads(worth, (rows as usize).div_ceil(BAND as usize)) == 1 {
        return in_turn(pixels);
    }
    // A band is worked out in the thread's own small buffer and put in its place from
    // there. Nobody has touched the place before: its memory is made by the threads too.
    // (One thread used to put all of them together, which took as long as a simple effect.)
    let width = size / rows as usize;
    let mut all: Vec<T> = zeroed_vec(width * rows as usize);
    let uneven = AtomicBool::new(false);
    let room = width * BAND as usize;
    let own = || Vec::with_capacity(room);
    change_pieces(&mut all, room, worth, own, |band, i, place| {
        let first = i as i32 * BAND;
        band.clear();
        for y in first..(first + BAND).min(rows) {
            row(y, band);
        }
        if band.len() == place.len() {
            place.copy_from_slice(band);
        } else {
            uneven.store(true, Ordering::Relaxed);
        }
    });
    let uneven = uneven.into_inner();
    debug_assert!(!uneven, "a row is not as long as the room made for it");
    if uneven {
        in_turn(pixels);
    } else if pixels.is_empty() {
        *pixels = all;
    } else {
        pixels.extend_from_slice(&all);
    }
}

/// `change(own, i, piece)` for the pieces of `size` that `things` fall into, on as many
/// threads as `worth` says there is work for. Each has an `own` to itself (buffers it uses
/// again).
pub fn change_pieces<T: Send, Own>(
    things: &mut [T],
    size: usize,
    worth: usize,
    own: impl Fn() -> Own + Sync,
    change: impl Fn(&mut Own, usize, &mut [T]) + Sync,
) {
    let size = size.max(1);
    let threads = threads(worth, things.len().div_ceil(size));
    let pieces = Mutex::new(things.chunks_mut(size).enumerate());
    let work = || {
        let mut own = own();
        loop {
            // Taken before the work, so the others do not wait for it.
            let next = pieces.lock().unwrap_or_else(|e| e.into_inner()).next();
            let Some((i, piece)) = next else {
                return;
            };
            change(&mut own, i, piece);
        }
    };
    if threads == 1 {
        return work();
    }
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(work);
        }
        work();
    });
}

/// `source.Select((c, i) => ..)` on every core: a pixel, or a number, for each one of
/// `source`.
pub fn map_pixels<T: Send + Zeroable>(
    source: &[C],
    pixel: impl Fn(usize, &C) -> T + Sync,
) -> Vec<T> {
    let mut pixels: Vec<T> = zeroed_vec(source.len());
    let worth = source.len() / WORTH_A_THREAD;
    change_runs(&mut pixels, worth, |first, run| {
        let run = run.iter_mut().zip(&source[first..]);
        for (i, (new, c)) in (first..).zip(run) {
            *new = pixel(i, c);
        }
    });
    pixels
}

/// `change(first, run)` for all of `pixels` on every core, a run at a time; `first` is the
/// place of the run's first pixel. For what does not ask which row a pixel is in.
pub fn change_all<T: Send>(pixels: &mut [T], change: impl Fn(usize, &mut [T]) + Sync) {
    let worth = pixels.len() / LAYER_WORTH_A_THREAD;
    change_runs(pixels, worth, change);
}

/// The picture with its columns as rows (`width` is that of `pixels`), for what goes down
/// the columns one by one.
pub fn transposed(pixels: &[C], width: i32) -> Vec<C> {
    let width = width.max(1) as usize;
    let height = pixels.len() / width;
    let mut turned: Vec<C> = zeroed_vec(pixels.len());
    change_bands(
        &mut turned,
        height as i32,
        || (),
        |(), first, lines| {
            let first = first as usize;
            for (y, row) in pixels.chunks_exact(width).enumerate() {
                let row = &row[first..];
                for (line, c) in lines.chunks_exact_mut(height).zip(row) {
                    line[y] = *c;
                }
            }
        },
    );
    turned
}

fn change_runs<T: Send>(pixels: &mut [T], worth: usize, change: impl Fn(usize, &mut [T]) + Sync) {
    const RUN: usize = 1 << 13;
    let nothing = || ();
    change_pieces(pixels, RUN, worth, nothing, |(), i, run| {
        change(i * RUN, run);
    });
}

/// The same for a picture that is there already: `row(y, line)` changes the pixels of row
/// `y` of `pixels`, which has `width` in a row.
pub fn change_rows<T: Send>(pixels: &mut [T], width: i32, row: impl Fn(i32, &mut [T]) + Sync) {
    let nothing = || ();
    change_bands(pixels, width, nothing, |(), first, lines| {
        let lines = lines.chunks_exact_mut(width.max(1) as usize);
        for (y, line) in (first..).zip(lines) {
            row(y, line);
        }
    });
}

/// [`change_rows`] by several rows: `band(own, first, lines)` changes up to [`BAND`] of
/// them from row `first` on. Each thread has an `own` to itself (buffers it uses again).
pub fn change_bands<T: Send, Own>(
    pixels: &mut [T],
    width: i32,
    own: impl Fn() -> Own + Sync,
    band: impl Fn(&mut Own, i32, &mut [T]) + Sync,
) {
    let size = width.max(1) as usize * BAND as usize;
    let worth = size_of_val(pixels) / 4 / LAYER_WORTH_A_THREAD;
    change_pieces(pixels, size, worth, own, |own, i, lines| {
        band(own, i as i32 * BAND, lines);
    });
}

// ---------- ProceduralEffectHelper ----------

pub fn clamp_int(v: i32, min: i32, max: i32) -> i32 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

#[inline]
pub fn clamp01(v: f32) -> f32 {
    if v <= 0.0 {
        0.0
    } else if v >= 1.0 {
        1.0
    } else {
        v
    }
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn smooth_step(edge0: f32, edge1: f32, value: f32) -> f32 {
    if (edge1 - edge0).abs() < 0.000001 {
        return if value >= edge1 { 1.0 } else { 0.0 };
    }
    let t = clamp01((value - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

/// `ProceduralEffectHelper.Hash01`.
pub fn hash01(x: i32, y: i32, seed: i32) -> f32 {
    let mut h: u32 = 2166136261;
    h = (h ^ x as u32).wrapping_mul(16777619);
    h = (h ^ y as u32).wrapping_mul(16777619);
    h = (h ^ seed as u32).wrapping_mul(16777619);
    h ^= h >> 13;
    h = h.wrapping_mul(1274126177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16777215.0
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

pub fn value_noise(x: f32, y: f32, seed: i32) -> f32 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let x1 = x0.wrapping_add(1);
    let y1 = y0.wrapping_add(1);
    let tx = fade(x - x0 as f32);
    let ty = fade(y - y0 as f32);
    let v00 = hash01(x0, y0, seed);
    let v10 = hash01(x1, y0, seed);
    let v01 = hash01(x0, y1, seed);
    let v11 = hash01(x1, y1, seed);
    let vx0 = lerp(v00, v10, tx);
    let vx1 = lerp(v01, v11, tx);
    lerp(vx0, vx1, ty)
}

pub fn fractal_noise(x: f32, y: f32, octaves: i32, lacunarity: f32, gain: f32, seed: i32) -> f32 {
    let mut value = 0.0;
    let mut amplitude = 1.0;
    let mut frequency = 1.0;
    let mut normalization = 0.0;
    for i in 0..octaves {
        value += value_noise(x * frequency, y * frequency, seed.wrapping_add(i * 1619)) * amplitude;
        normalization += amplitude;
        frequency *= lacunarity;
        amplitude *= gain;
    }
    if normalization > 0.0 {
        value / normalization
    } else {
        0.0
    }
}

/// `ProceduralEffectHelper.BilinearSample` (clamped to the edges).
#[inline]
pub fn bilinear_sample(pixels: &[C], width: i32, height: i32, x: f32, y: f32) -> C {
    let right = width - 1;
    let bottom = height - 1;
    let x = x.clamp(0.0, right as f32);
    let y = y.clamp(0.0, bottom as f32);
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let x1 = if x0 < right { x0 + 1 } else { right };
    let y1 = if y0 < bottom { y0 + 1 } else { bottom };
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let c00 = pixels[(y0 * width + x0) as usize];
    let c10 = pixels[(y0 * width + x1) as usize];
    let c01 = pixels[(y1 * width + x0) as usize];
    let c11 = pixels[(y1 * width + x1) as usize];
    // One colour all around, as most of a screenshot is: every mix of it is that colour.
    let bits = |c: C| -> u32 { bytemuck::cast(c) };
    if (bits(c00) ^ bits(c10)) | (bits(c00) ^ bits(c01)) | (bits(c00) ^ bits(c11)) == 0
        && !(tx + ty).is_nan()
    {
        return c00;
    }
    let of = |c: C| bytemuck::cast::<C, [u8; 4]>(c).map(f32::from);
    let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] {
        std::array::from_fn(|i| lerp(a[i], b[i], t))
    };
    let top = mix(of(c00), of(c10), tx);
    let low = mix(of(c01), of(c11), tx);
    bytemuck::cast(mix(top, low, ty).map(clamp_to_byte))
}

/// What `light` gives for [`bilinear_sample`] at any place of a picture. For an effect that
/// looks for highlights around every pixel, over a hundred times each: most places are
/// between four pixels of one colour, or four too dark to shine, and what those give is
/// known before.
pub struct Glints<'a, F> {
    picture: &'a Bitmap,
    light: F,
    /// For the place between a pixel and the next ones to the right and below, or [`MIXED`].
    known: Vec<f32>,
}

const MIXED: f32 = -1.0;

impl<'a, F: Fn(C) -> f32 + Sync> Glints<'a, F> {
    /// `light` is never below 0, and never less for a colour none of whose channels is less.
    pub fn of(picture: &'a Bitmap, light: F) -> Glints<'a, F> {
        let (w, h) = (picture.w, picture.h);
        let mut known = Vec::with_capacity(picture.px.len());
        rows(&mut known, h, |y, known| {
            let row = |y: i32| &picture.px[(y * w) as usize..][..w as usize];
            let (row, below) = (row(y), row((y + 1).min(h - 1)));
            for x in 0..w as usize {
                let next = (x + 1).min(w as usize - 1);
                let four = [row[x], row[next], below[x], below[next]];
                if four.iter().all(|c| *c == four[0]) {
                    known.push(light(four[0]));
                    continue;
                }
                // No channel of a mix is above the highest of the four.
                let most = |f: fn(&C) -> u8| four.iter().map(f).max().unwrap_or(0);
                let most = C::rgb(most(|c| c.r), most(|c| c.g), most(|c| c.b));
                known.push(if light(most) == 0.0 { 0.0 } else { MIXED });
            }
        });
        Glints {
            picture,
            light,
            known,
        }
    }

    #[inline]
    pub fn at(&self, x: f32, y: f32) -> f32 {
        let (w, h) = (self.picture.w, self.picture.h);
        // The first of the four pixels `bilinear_sample` mixes.
        let left = x.clamp(0.0, (w - 1) as f32) as i32;
        let top = y.clamp(0.0, (h - 1) as f32) as i32;
        let known = self.known[(top * w + left) as usize];
        if known == MIXED {
            (self.light)(bilinear_sample(&self.picture.px, w, h, x, y))
        } else {
            known
        }
    }
}

pub use crate::sk::clamp_to_byte;

// ---------- AnalogEffectHelper ----------

/// `AnalogEffectHelper.CreateBlurredClamp`: blur with the edges extended (clamp), not
/// faded.
pub fn blurred_clamp(source: &Bitmap, radius: f32) -> Bitmap {
    if radius <= 0.01 {
        return source.clone();
    }
    let padding = 2.max((radius * 2.0).ceil() as i32);
    let ew = source.w + padding * 2;
    let eh = source.h + padding * 2;
    // Clamp shader translated by the padding.
    let mut expanded = Bitmap::new(ew, eh);
    for y in 0..eh {
        let sy = (y - padding).clamp(0, source.h - 1);
        for x in 0..ew {
            let sx = (x - padding).clamp(0, source.w - 1);
            expanded.px[(y * ew + x) as usize] = source.get(sx, sy);
        }
    }
    let sigma = 0.001f32.max(radius / 3.0);
    let blurred = blur_bitmap(&expanded, sigma, sigma);
    let mut out = Bitmap::new(source.w, source.h);
    for y in 0..source.h {
        for x in 0..source.w {
            out.px[(y * source.w + x) as usize] = blurred.get(x + padding, y + padding);
        }
    }
    out
}

/// `canvas.DrawBitmap(source, 0, 0, new SKPaint { ImageFilter = CreateBlur(sx, sy) })` on
/// a transparent canvas of the same size.
pub fn blur_bitmap(source: &Bitmap, sx: f32, sy: f32) -> Bitmap {
    let mut canvas = Canvas::new(source.w, source.h);
    canvas.draw_bitmap(source, 0.0, 0.0, &Paint::default().with_image_blur(sx, sy));
    canvas.into_bitmap()
}

pub fn luminance(c: C) -> f32 {
    0.2126 * c.r as f32 + 0.7152 * c.g as f32 + 0.0722 * c.b as f32
}

pub fn luminance01(c: C) -> f32 {
    luminance(c) / 255.0
}

/// `source` on white paper, for the effects that print or stitch it anew. Not upstream,
/// where what is clear counted as black: the margin round a window became a frame of ink.
pub fn on_paper(source: &Bitmap) -> Bitmap {
    let px = map_pixels(&source.px, |_, c| {
        lerp_color(C::WHITE, c.with_alpha(255), c.a as f32 / 255.0)
    });
    Bitmap::from_pixels(source.w, source.h, px)
}

pub fn lerp_color(from: C, to: C, t: f32) -> C {
    let a = clamp01(t);
    C::new(
        clamp_to_byte(lerp(from.r as f32, to.r as f32, a)),
        clamp_to_byte(lerp(from.g as f32, to.g as f32, a)),
        clamp_to_byte(lerp(from.b as f32, to.b as f32, a)),
        clamp_to_byte(lerp(from.a as f32, to.a as f32, a)),
    )
}

pub fn apply_contrast(value: f32, contrast: f32) -> f32 {
    clamp01((value - 0.5) * contrast + 0.5)
}

pub fn screen(base: f32, blend: f32) -> f32 {
    let b = clamp01(base);
    let s = clamp01(blend);
    1.0 - (1.0 - b) * (1.0 - s)
}

pub fn overlay(base: f32, blend: f32) -> f32 {
    let b = clamp01(base);
    let s = clamp01(blend);
    if b < 0.5 {
        2.0 * b * s
    } else {
        1.0 - 2.0 * (1.0 - b) * (1.0 - s)
    }
}

/// `AnalogEffectHelper.FromHsl`: hue wrapped, saturation and lightness clamped.
pub fn from_hsl(mut h: f32, s: f32, l: f32, alpha: u8) -> C {
    while h < 0.0 {
        h += 360.0;
    }
    while h >= 360.0 {
        h -= 360.0;
    }
    C::from_hsl(h, s.clamp(0.0, 100.0), l.clamp(0.0, 100.0), alpha)
}

// ---------- DistortionEffectHelper ----------

pub fn percentage_to_x(width: i32, percentage: f32) -> f32 {
    (percentage.clamp(0.0, 100.0) / 100.0) * 0.max(width - 1) as f32
}

pub fn percentage_to_y(height: i32, percentage: f32) -> f32 {
    (percentage.clamp(0.0, 100.0) / 100.0) * 0.max(height - 1) as f32
}

pub fn sample_transparent(pixels: &[C], width: i32, height: i32, x: f32, y: f32) -> C {
    if x < 0.0 || x > (width - 1) as f32 || y < 0.0 || y > (height - 1) as f32 {
        return C::TRANSPARENT;
    }
    bilinear_sample(pixels, width, height, x, y)
}

pub fn blend(from: C, to: C, amount: f32) -> C {
    lerp_color(from, to, amount)
}

pub fn multiply_rgb(c: C, factor: f32) -> C {
    let v = factor.max(0.0);
    C::new(
        clamp_to_byte(c.r as f32 * v),
        clamp_to_byte(c.g as f32 * v),
        clamp_to_byte(c.b as f32 * v),
        c.a,
    )
}

pub fn wrap_angle(radians: f32) -> f32 {
    let two_pi = std::f32::consts::PI * 2.0;
    let mut r = radians % two_pi;
    if r < 0.0 {
        r += two_pi;
    }
    r
}

/// `MathF.Round` re-exported for effect code.
pub fn mround(v: f32) -> f32 {
    round(v)
}

/// `SKBitmap.Resize(info, sampling)`.
pub fn resize(source: &Bitmap, w: i32, h: i32, sampling: Sampling) -> Bitmap {
    crate::sk::canvas::resize(source, w, h, sampling)
}

/// Bilinear sample of a whole bitmap with a tile mode (`SKShader` sampling).
pub fn sample(source: &Bitmap, u: f32, v: f32, sampling: Sampling, tile: Tile) -> C {
    crate::sk::canvas::sample_bitmap(source, u, v, sampling, tile)
}

/// The `HsvToRgb(h, s, v)` many effects carry privately: `h` in 0..1, no wrapping.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    if s <= 0.0001 {
        return (v, v, v);
    }
    let scaled = h * 6.0;
    let sector = scaled.floor() as i32;
    let f = scaled - sector as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match sector {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sizes under and over what is worth threads, also with rows that make no whole band.
    const SIZES: [(i32, i32); 5] = [(1, 1), (7, 3), (5, 4001), (613, 409), (1024, 1000)];

    #[test]
    fn rows_come_back_in_their_order() {
        for (w, h) in SIZES {
            let mut pixels = Vec::with_capacity((w * h) as usize);
            rows(&mut pixels, h, |y, row| {
                for x in 0..w {
                    row.push((x, y));
                }
            });
            let one_by_one: Vec<_> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).collect();
            assert!(pixels == one_by_one, "{w} x {h}");
        }
    }

    #[test]
    fn every_row_is_changed_once() {
        for (w, h) in SIZES {
            let mut pixels = vec![[0i32; 4]; (w * h) as usize];
            change_rows(&mut pixels, w, |y, line| {
                assert_eq!(line.len(), w as usize);
                for (x, p) in line.iter_mut().enumerate() {
                    *p = [p[0] + 1, x as i32, y, 0];
                }
            });
            for (i, p) in pixels.iter().enumerate() {
                assert_eq!(*p, [1, i as i32 % w, i as i32 / w, 0], "{w} x {h}");
            }
        }
    }

    #[test]
    fn every_pixel_is_mapped_with_its_own_index() {
        for (w, h) in SIZES {
            let source: Vec<C> = (0..w * h).map(|i| C::rgb(i as u8, 7, 9)).collect();
            let mapped = map_pixels(&source, |i, c| C::new(c.r, (i >> 8) as u8, i as u8, 1));
            assert_eq!(mapped.len(), source.len());
            for (i, c) in mapped.iter().enumerate() {
                assert_eq!(*c, C::new(i as u8, (i >> 8) as u8, i as u8, 1), "{w} x {h}");
            }
        }
    }

    #[test]
    fn a_turned_picture_has_its_columns_as_rows() {
        for (w, h) in SIZES {
            let at = |x: i32, y: i32| C::new(x as u8, (x >> 8) as u8, y as u8, (y >> 8) as u8);
            let picture: Vec<C> = (0..w * h).map(|i| at(i % w, i / w)).collect();
            let turned = transposed(&picture, w);
            for (i, c) in (0..).zip(&turned) {
                assert_eq!(*c, at(i / h, i % h), "{w} x {h}");
            }
            assert!(transposed(&turned, h) == picture);
        }
    }

    /// A picture as screenshots are: areas of one colour, dark ones, and noise between.
    fn screenshot(w: i32, h: i32) -> Bitmap {
        let pixel = |i: i32| {
            let (x, y) = (i % w, i / w);
            let noise = (i as u32).wrapping_mul(2_654_435_761) >> 8;
            match (x / 9 + y / 7) % 4 {
                0 => C::rgb(250, 240, 255),
                1 => C::rgb(noise as u8 % 40, 20, 30),
                2 => C::argb(noise.rotate_left(9)),
                _ => C::new(255, 90, 10, 128),
            }
        };
        Bitmap::from_pixels(w, h, (0..w * h).map(pixel).collect())
    }

    /// Mixing the four pixels around a place has two shortcuts: one for four equal pixels,
    /// and one that keeps what an effect wants to know of them. Both give what the mix
    /// itself gives, on the edges and beyond them too.
    #[test]
    fn sampling_with_its_shortcuts_is_the_mix_of_four_pixels() {
        let picture = screenshot(83, 59);
        let (w, h) = (picture.w, picture.h);
        let mix = |x: f32, y: f32| {
            let (x, y) = (x.clamp(0.0, 82.0), y.clamp(0.0, 58.0));
            let (x0, y0) = (x.floor() as i32, y.floor() as i32);
            let (x1, y1) = ((x0 + 1).min(82), (y0 + 1).min(58));
            let (tx, ty) = (x - x0 as f32, y - y0 as f32);
            let four = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| picture.get(x, y));
            let of = |f: fn(C) -> u8| {
                let [a, b, c, d] = four.map(|c| f(c) as f32);
                clamp_to_byte(lerp(lerp(a, b, tx), lerp(c, d, tx), ty))
            };
            C::new(of(|c| c.r), of(|c| c.g), of(|c| c.b), of(|c| c.a))
        };
        let light = |c: C| (luminance01(c) - 0.6).max(0.0) / 0.4;
        let glints = Glints::of(&picture, light);
        let (mut mixed, mut dark) = (0, 0);
        for i in 0..60_000 {
            let x = (i % 311) as f32 * 0.31 - 6.0;
            let y = (i / 311) as f32 * 0.37 - 5.0;
            let c = bilinear_sample(&picture.px, w, h, x, y);
            assert_eq!(c, mix(x, y), "{x}, {y}");
            assert_eq!(glints.at(x, y), light(c), "{x}, {y}");
            mixed += (light(c) != 0.0) as i32;
            dark += (light(c) == 0.0) as i32;
        }
        assert!(mixed > 10_000 && dark > 10_000, "{mixed} {dark}");
        // A place that is no number is no colour either, as before the shortcut.
        assert_eq!(
            bilinear_sample(&[C::WHITE; 4], 2, 2, f32::NAN, 0.5),
            C::ZERO
        );
    }

    /// A panic of any thread is the caller's: the editor takes it for a failed effect and
    /// keeps the picture, half of which would otherwise be missing.
    #[test]
    fn a_panic_in_a_row_comes_through() {
        let boom = std::panic::catch_unwind(|| {
            let mut pixels = Vec::with_capacity(1024 * 1024);
            rows(&mut pixels, 1024, |y, row| {
                assert!(y != 700, "row 700");
                row.extend([0u8; 1024]);
            });
        });
        assert!(boom.is_err());
        let boom = std::panic::catch_unwind(|| {
            let mut pixels = vec![0u32; 1024 * 1024];
            change_rows(&mut pixels, 1024, |y, _| assert!(y != 700, "row 700"));
        });
        assert!(boom.is_err());
    }
}
