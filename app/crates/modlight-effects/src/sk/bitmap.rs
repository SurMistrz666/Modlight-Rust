//! `SKBitmap` as the effects use it: a Bgra8888 premultiplied bitmap whose `Pixels` reads
//! and writes straight colours. The port keeps the straight colours (`Bitmap::px`) and
//! applies Skia's premultiply / unpremultiply rounding wherever upstream's bitmap would
//! store or read them, so semi-transparent pixels come out as they do on Windows.

use std::borrow::Cow;

use bytemuck::allocation::{cast_vec, try_cast_vec, zeroed_vec};
use bytemuck::cast_slice;
use image::RgbaImage;
use tiny_skia::{IntSize, Pixmap};

use super::color::C;
use crate::helpers::{change_all, map_pixels};

#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    pub w: i32,
    pub h: i32,
    pub px: Vec<C>,
}

/// `SkPremultiplyARGBInline` / the `RGBA_to_rgbA` swizzle: `(c * a + 127) / 255`.
#[inline]
pub fn premul(c: C) -> C {
    if c.a == 255 {
        return c;
    }
    let a = c.a as u32;
    let m = |v: u8| ((v as u32 * a + 127) / 255) as u8;
    C::new(m(c.r), m(c.g), m(c.b), c.a)
}

/// Premultiplied memory read back as straight colour, as `SKBitmap.Pixels` reads it
/// (`SkUnPreMultiply`'s scale table: `((255 << 24) + a / 2) / a`, then `(s * c + 2^23) >> 24`;
/// checked against SkiaSharp for every alpha and value). Components above alpha (an
/// invalid premultiplied value an effect wrote directly into memory) clamp to 255.
#[inline]
pub fn unpremul(p: C) -> C {
    if p.a == 255 {
        return p;
    }
    if p.a == 0 {
        return C::ZERO;
    }
    let a = p.a as u32;
    let scale = ((255u32 << 24) + (a >> 1)) / a;
    let u = |v: u8| (((scale as u64 * v as u64 + (1u64 << 23)) >> 24).min(255)) as u8;
    C::new(u(p.r), u(p.g), u(p.b), p.a)
}

/// A straight colour as it reads back after being stored in a premultiplied bitmap.
#[inline]
pub fn store(c: C) -> C {
    if c.a == 255 { c } else { unpremul(premul(c)) }
}

/// Whether an effect may make a picture of `w` by `h`: one the app could open as a
/// picture ([`modlight_core::image_decode::fits`]: 32768 px a side, 512 MiB). Effects
/// whose size grows with their values ask before they allocate, and a larger result is
/// refused with this error (the editor keeps its last preview, Apply does nothing).
/// Upstream computes the same sizes and lets `new SKBitmap` try: Skew at 89 by 89 degrees
/// on a 1920 x 1080 screenshot asks for about 7 gigapixels (28 GB), in the editor's
/// preview on the UI thread.
pub fn check_size(w: i64, h: i64) -> Result<(), String> {
    if w > 0 && h > 0 && modlight_core::image_decode::fits(w as u64, h as u64) {
        Ok(())
    } else {
        Err(format!(
            "The result would be {w} x {h} pixels, larger than a picture may be."
        ))
    }
}

/// `f` of every pixel, where `f` (premultiplying, reading back) leaves an opaque one alone.
/// Nearly every picture of a screen is opaque, so it is asked of a whole run at once.
fn converted(px: &[C], f: impl Fn(C) -> C + Sync) -> Vec<C> {
    let mut out = zeroed_vec(px.len());
    change_all(&mut out, |first, out| {
        let px = &px[first..][..out.len()];
        if opaque(px) {
            out.copy_from_slice(px);
        } else {
            for (new, c) in out.iter_mut().zip(px) {
                *new = f(*c);
            }
        }
    });
    out
}

/// [`converted`] in place.
fn convert(px: &mut [C], f: impl Fn(C) -> C + Sync) {
    change_all(px, |_, px| {
        if !opaque(px) {
            for c in px {
                *c = f(*c);
            }
        }
    });
}

fn opaque(px: &[C]) -> bool {
    px.iter().fold(255, |all, c| all & c.a) == 255
}

impl Bitmap {
    /// `new SKBitmap(w, h)`: transparent.
    pub fn new(w: i32, h: i32) -> Bitmap {
        let w = w.max(0);
        let h = h.max(0);
        Bitmap {
            w,
            h,
            px: zeroed_vec((w * h) as usize),
        }
    }

    pub fn filled(w: i32, h: i32, c: C) -> Bitmap {
        let c = store(c);
        let mut px = zeroed_vec((w.max(0) * h.max(0)) as usize);
        change_all(&mut px, |_, px| px.fill(c));
        Bitmap { w, h, px }
    }

    /// `new SKBitmap(...) { Pixels = px }`: the colours as they read back.
    pub fn from_pixels(w: i32, h: i32, mut px: Vec<C>) -> Bitmap {
        debug_assert_eq!(px.len(), (w * h) as usize);
        convert(&mut px, store);
        Bitmap { w, h, px }
    }

    /// A raw premultiplied buffer (what `ApplyPixelOperation` writes through its pointer).
    pub fn from_premul_raw(w: i32, h: i32, mut raw: Vec<C>) -> Bitmap {
        convert(&mut raw, unpremul);
        Bitmap { w, h, px: raw }
    }

    pub fn premul_raw(&self) -> Vec<C> {
        converted(&self.px, premul)
    }

    /// The premultiplied pixels as the canvas samples them; an opaque bitmap's own.
    pub fn premultiplied(&self) -> Cow<'_, [[u8; 4]]> {
        if opaque(&self.px) {
            Cow::Borrowed(cast_slice(&self.px))
        } else {
            Cow::Owned(cast_vec(self.premul_raw()))
        }
    }

    pub fn from_image(image: &RgbaImage) -> Bitmap {
        Bitmap {
            w: image.width() as i32,
            h: image.height() as i32,
            px: converted(cast_slice(image.as_raw()), |c| c),
        }
    }

    /// A picture as an effect gets it: upstream's source is a premultiplied bitmap, whose
    /// semi-transparent colours read back through that storage.
    pub fn stored(image: &RgbaImage) -> Bitmap {
        Bitmap {
            w: image.width() as i32,
            h: image.height() as i32,
            px: converted(cast_slice(image.as_raw()), store),
        }
    }

    pub fn into_image(self) -> RgbaImage {
        let size = (self.w.max(0) as u32, self.h.max(0) as u32);
        RgbaImage::from_raw(size.0, size.1, cast_vec(self.px))
            .unwrap_or_else(|| RgbaImage::new(0, 0))
    }

    #[inline]
    pub fn idx(&self, x: i32, y: i32) -> usize {
        (y * self.w + x) as usize
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> C {
        self.px[(y * self.w + x) as usize]
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, c: C) {
        let i = (y * self.w + x) as usize;
        self.px[i] = store(c);
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// The premultiplied pixmap Skia would draw from (`None` for an empty bitmap).
    pub fn to_pixmap(&self) -> Pixmap {
        if self.is_empty() {
            return Pixmap::new(1, 1).unwrap();
        }
        let size = IntSize::from_wh(self.w as u32, self.h as u32).unwrap();
        Pixmap::from_vec(cast_vec(self.premul_raw()), size).unwrap()
    }

    pub fn from_pixmap(pixmap: Pixmap) -> Bitmap {
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        let raw = match try_cast_vec(pixmap.take()) {
            Ok(raw) => raw,
            Err((_, bytes)) => bytemuck::pod_collect_to_vec(&bytes),
        };
        Bitmap::from_premul_raw(w, h, raw)
    }
}

/// `AdjustmentImageEffectBase.ApplyPixelOperation` on a Bgra8888 bitmap: the operation
/// sees the premultiplied memory as an `SKColor` and its result is written back raw.
pub fn pixel_op(source: &Bitmap, op: impl Fn(C) -> C + Sync) -> Bitmap {
    let px = map_pixels(&source.px, |_, c| unpremul(op(premul(*c))));
    Bitmap {
        w: source.w,
        h: source.h,
        px,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premul_round_trip_is_lossless_for_stored_values() {
        for a in 1..=255u8 {
            for v in 0..=255u8 {
                let p = premul(C::new(v, v, v, a));
                assert_eq!(premul(unpremul(p)), p, "{v} {a}");
            }
        }
    }
}
