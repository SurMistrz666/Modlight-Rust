//! How dense a picture is: how many of its pixels make a point.
//!
//! A Mac's Retina screen has two to a point. A picture of it that does not say so opens in
//! Preview, and lands in a letter or on a slide, at twice the size it had on the screen;
//! the system's own screenshots say 144 pixels per inch for that reason.
//!
//! Not upstream, whose pictures all say 96, which is a PC's one to one. On a PC nothing is
//! written, and what a picture says is not looked at.

use std::io::Read;
use std::path::Path;

use crate::png::chunk;

const POINTS_PER_INCH: f64 = 72.0;
const METRES_PER_INCH: f64 = 0.0254;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Where the chunks after `IHDR` begin, the first one of every PNG.
const AFTER_IHDR: usize = 33;

/// The density of a picture that was `before` by its size and is `after` now.
///
/// Drawing on it, cutting and framing leave the pixels as they were. Only a picture made
/// smaller has fewer to a point: one of the same shape, to a pixel.
pub fn after_change(scale: Option<f64>, before: (u32, u32), after: (u32, u32)) -> Option<f64> {
    let (width, height) = (f64::from(before.0), f64::from(before.1));
    if before.0 == 0 || before.1 == 0 || after.0 >= before.0 || after.1 >= before.1 {
        return scale;
    }
    let ratio = f64::from(after.0) / width;
    if (height * ratio - f64::from(after.1)).abs() > 1.0 {
        return scale;
    }
    scale.map(|scale| scale * ratio)
}

/// Has a PNG or a JPEG made here say its density, on a Mac; one pixel to a point goes
/// without saying, and so does what nobody knows.
pub fn write(picture: &mut Vec<u8>, scale: Option<f64>) {
    if cfg!(target_os = "macos")
        && let Some(scale) = scale
        && scale.is_finite()
        && scale > 1.0
    {
        put(picture, scale);
    }
}

fn put(picture: &mut Vec<u8>, scale: f64) {
    let per_inch = POINTS_PER_INCH * scale;
    if picture.starts_with(PNG) && picture.get(12..16) == Some(b"IHDR") {
        let per_metre = ((per_inch / METRES_PER_INCH).round() as u32).to_be_bytes();
        let mut says = Vec::with_capacity(21);
        // The same both ways, in metres.
        chunk(&mut says, b"pHYs", &[&per_metre, &per_metre, &[1]]);
        if picture.len() > AFTER_IHDR {
            picture.splice(AFTER_IHDR..AFTER_IHDR, says);
        }
    } else if is_jfif(picture) && picture.len() > 18 {
        let per_inch = (per_inch.round() as u16).to_be_bytes();
        // The unit, then the density across and down.
        picture[13] = 1;
        picture[14..16].copy_from_slice(&per_inch);
        picture[16..18].copy_from_slice(&per_inch);
    }
}

/// A JPEG that begins with the header JFIF asks for, as the ones made here do.
fn is_jfif(picture: &[u8]) -> bool {
    picture.starts_with(&[0xFF, 0xD8, 0xFF, 0xE0]) && picture.get(6..11) == Some(b"JFIF\0")
}

/// The density a PNG or a JPEG says it has, on a Mac, when it is a screen's: two or three
/// pixels to a point. What a photo or a scan says is how large it is printed, and a PC's
/// programs say 96 to the inch of everything.
pub fn read(picture: &[u8]) -> Option<f64> {
    said(picture).filter(|scale| cfg!(target_os = "macos") && [2.0, 3.0].contains(scale))
}

fn said(picture: &[u8]) -> Option<f64> {
    let per_inch = if picture.starts_with(PNG) {
        png_density(picture)?
    } else if is_jfif(picture) && picture.len() > 18 {
        let across = f64::from(u16::from_be_bytes([picture[14], picture[15]]));
        match picture[13] {
            1 => across,
            2 => across * 2.54,
            _ => return None,
        }
    } else {
        return None;
    };
    // Whole metres do not hold 144 to the inch exactly.
    let scale = (per_inch / POINTS_PER_INCH * 100.0).round() / 100.0;
    (scale > 0.0).then_some(scale)
}

/// The same of the picture in a file.
pub fn of_file(path: &Path) -> Option<f64> {
    // It is said before the pixels; a colour profile may stand between.
    let mut start = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(1 << 20).read_to_end(&mut start).ok()?;
    read(&start)
}

/// Dots per inch, by the chunk that has to stand before the pixels.
fn png_density(png: &[u8]) -> Option<f64> {
    let mut at = PNG.len();
    loop {
        let head = png.get(at..at + 8)?;
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        match &head[4..8] {
            b"pHYs" => {
                let said = png.get(at + 8..at + 17)?;
                let across = u32::from_be_bytes([said[0], said[1], said[2], said[3]]);
                return (said[8] == 1).then_some(f64::from(across) * METRES_PER_INCH);
            }
            b"IDAT" | b"IEND" => return None,
            _ => at = at.checked_add(length)?.checked_add(12)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::image::{jpeg, save_image};
    use crate::tasks::settings::{GifQuality, ImageFormat, PngBitDepth};
    use image::{Rgba, RgbaImage};

    fn picture() -> RgbaImage {
        RgbaImage::from_fn(40, 20, |x, y| Rgba([x as u8, y as u8, 7, 255]))
    }

    fn png() -> Vec<u8> {
        save_image(
            &picture(),
            ImageFormat::PNG,
            PngBitDepth::Automatic,
            90,
            GifQuality::Default,
        )
    }

    /// A capture of a Retina screen opened in Preview at twice the size it had there.
    #[test]
    fn a_picture_says_how_dense_it_is_and_stays_the_same_picture() {
        for (before, name) in [(png(), "PNG"), (jpeg(&picture(), 90), "JPEG")] {
            assert_eq!(said(&before), None, "{name}");
            let mut after = before.clone();
            put(&mut after, 2.0);
            assert_eq!(said(&after), Some(2.0), "{name}");
            let decoded = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().into_rgba8();
            assert_eq!(decoded(&after), decoded(&before), "{name}");
        }
        // A scan's 300 to the inch are no screen's.
        let mut scan = png();
        put(&mut scan, 300.0 / 72.0);
        assert_eq!((said(&scan), read(&scan)), (Some(4.17), None));
        // What the system's own screenshots say: 5669 to the metre.
        let mut retina = png();
        put(&mut retina, 2.0);
        assert_eq!(retina[33..41], *b"\0\0\0\x09pHYs");
        assert_eq!(
            retina[41..50],
            [0, 0, 0x16, 0x25, 0, 0, 0x16, 0x25, 1],
            "pixels per metre"
        );
    }

    #[test]
    fn nothing_is_said_of_what_nobody_knows() {
        for scale in [None, Some(1.0), Some(0.5), Some(f64::NAN)] {
            let mut bytes = png();
            write(&mut bytes, scale);
            assert_eq!(bytes, png(), "{scale:?}");
        }
        // Not a picture, and pieces of one.
        for bytes in [Vec::new(), b"GIF89a".to_vec(), png()[..20].to_vec()] {
            let mut same = bytes.clone();
            put(&mut same, 2.0);
            assert_eq!(same, bytes);
            assert_eq!(said(&bytes), None);
        }
    }

    #[test]
    fn a_picture_made_smaller_is_less_dense() {
        let retina = Some(2.0);
        let half = after_change(retina, (3000, 2001), (1500, 1000));
        assert_eq!(half, Some(1.0));
        // Cut, framed, turned, or only drawn on.
        for after in [
            (2980, 1981),
            (3000, 1000),
            (3040, 2041),
            (2001, 3000),
            (3000, 2001),
        ] {
            assert_eq!(
                after_change(retina, (3000, 2001), after),
                retina,
                "{after:?}"
            );
        }
        assert_eq!(after_change(None, (3000, 2000), (1500, 1000)), None);
        assert_eq!(after_change(retina, (0, 0), (1500, 1000)), retina);
    }
}
