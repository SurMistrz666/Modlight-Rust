//! Turning a picture into the bytes that are saved and uploaded
//! (`TaskHelpers.PrepareImage`, `SaveImageAsStream`, `CreateThumbnail`).

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::{DynamicImage, ExtendedColorType, ImageFormat as Codec, RgbImage, Rgba, RgbaImage};

use crate::tasks::settings::{GifQuality, ImageFormat, PngBitDepth, TaskSettings};

/// `ImageData`: the encoded bytes and the format they ended up in.
#[derive(Clone, Debug)]
pub struct PreparedImage {
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
}

/// The longest side a JPEG or a GIF can have.
const LONGEST_SIDE: u32 = 65_535;

/// Whether a picture is small enough for a format.
fn fits_in(image: &RgbaImage, format: ImageFormat) -> bool {
    !matches!(format, ImageFormat::JPEG | ImageFormat::GIF)
        || image.width().max(image.height()) <= LONGEST_SIDE
}

/// `PrepareImage`: the configured format, switching to JPEG when a lossless encoding is
/// over `ImageAutoUseJPEGSize` KB (decimal kilobytes, as upstream multiplies by 1000).
///
/// Not upstream: a picture too long for a JPEG or a GIF is a PNG. A long page captured by
/// scrolling became a file with nothing in it, which was saved and uploaded.
pub fn prepare_image(
    image: &RgbaImage,
    settings: &TaskSettings,
    strip_png_color_space: bool,
) -> PreparedImage {
    let images = &settings.image_settings;
    let format = match images.image_format {
        chosen if fits_in(image, chosen) => chosen,
        _ => ImageFormat::PNG,
    };
    let mut prepared = PreparedImage {
        bytes: save_image(
            image,
            format,
            images.image_png_bit_depth,
            images.image_jpeg_quality,
            images.image_gif_quality,
        ),
        format,
    };
    // `SaveImageAsStream` with `PNGStripColorSpaceInformation`: before the size is weighed.
    if strip_png_color_space && format == ImageFormat::PNG {
        prepared.bytes = strip_png_color_space_chunks(&prepared.bytes);
    }
    let limit = images.image_auto_use_jpeg_size.max(0) as usize * 1000;
    if images.image_auto_use_jpeg
        && format != ImageFormat::JPEG
        && prepared.bytes.len() > limit
        && fits_in(image, ImageFormat::JPEG)
    {
        let filled = fill_background(image, Rgba([255, 255, 255, 255]));
        prepared.bytes = if images.image_auto_jpeg_quality {
            jpeg_auto_quality(&filled, limit, 2, 70, 100)
        } else {
            jpeg(&filled, images.image_jpeg_quality)
        };
        prepared.format = ImageFormat::JPEG;
    }
    prepared
}

/// `ImageHelpers.PNGStripColorSpaceInformation` (`PNGStripChunks` of gAMA, cHRM, sRGB and
/// iCCP): the PNG without its colour space chunks, every other chunk as it was. The PNG
/// encoder used here writes none of them today, so this guards what a later encoder (an
/// embedded display profile) would add. Bytes that are not a whole PNG are kept as they
/// are.
pub fn strip_png_color_space_chunks(png: &[u8]) -> Vec<u8> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !png.starts_with(SIGNATURE) {
        return png.to_vec();
    }
    let mut out = SIGNATURE.to_vec();
    let mut at = SIGNATURE.len();
    while at < png.len() {
        // Length (4), type (4), data, CRC (4).
        let Some(head) = png.get(at..at + 8) else {
            return png.to_vec();
        };
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(end) = length.checked_add(at + 12).filter(|end| *end <= png.len()) else {
            return png.to_vec();
        };
        if !matches!(&head[4..8], b"gAMA" | b"cHRM" | b"sRGB" | b"iCCP") {
            out.extend_from_slice(&png[at..end]);
        }
        at = end;
    }
    out
}

/// `SaveImageAsStream`.
pub fn save_image(
    image: &RgbaImage,
    format: ImageFormat,
    png_bit_depth: PngBitDepth,
    jpeg_quality: i64,
    gif_quality: GifQuality,
) -> Vec<u8> {
    match format {
        ImageFormat::PNG => png(image, png_bit_depth),
        ImageFormat::JPEG => jpeg(
            &fill_background(image, Rgba([255, 255, 255, 255])),
            jpeg_quality,
        ),
        ImageFormat::GIF => gif(image, gif_quality),
        ImageFormat::BMP => encode(&DynamicImage::ImageRgba8(image.clone()), Codec::Bmp),
        ImageFormat::TIFF => encode(&DynamicImage::ImageRgba8(image.clone()), Codec::Tiff),
    }
}

fn encode(image: &DynamicImage, codec: Codec) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    if let Err(error) = image.write_to(&mut out, codec) {
        log::warn!("Modlight: the image could not be encoded: {error}");
    }
    out.into_inner()
}

/// A lossless WebP; empty when the picture is past the format's 16384 pixels a side.
pub fn webp(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    match WebPEncoder::new_lossless(&mut out).encode(
        image.as_raw(),
        image.width(),
        image.height(),
        ExtendedColorType::Rgba8,
    ) {
        Ok(()) => out,
        Err(error) => {
            log::warn!("Modlight: the image could not be encoded: {error}");
            Vec::new()
        }
    }
}

/// `SavePNG`: 32-bit unless asked otherwise; Automatic drops the alpha channel when
/// no pixel uses it.
fn png(image: &RgbaImage, depth: PngBitDepth) -> Vec<u8> {
    let depth = match depth {
        PngBitDepth::Automatic => {
            if is_transparent(image) {
                PngBitDepth::Bit32
            } else {
                PngBitDepth::Bit24
            }
        }
        other => other,
    };
    crate::png::encode(image, depth != PngBitDepth::Bit24).unwrap_or_else(|| {
        log::warn!("Modlight: the image could not be encoded: it is empty");
        Vec::new()
    })
}

/// The picture as a PNG for the clipboard, which says how many of its pixels make a point.
pub fn png_at(image: &RgbaImage, scale: Option<f64>) -> Vec<u8> {
    let mut bytes = png(image, PngBitDepth::Automatic);
    crate::density::write(&mut bytes, scale);
    bytes
}

fn is_transparent(image: &RgbaImage) -> bool {
    // In blocks, which the compiler turns into vector instructions.
    image.as_raw().chunks(4096).any(|block| {
        let pixels = block.as_chunks::<4>().0;
        let alpha = pixels.iter().fold(255, |all, pixel| all & pixel[3]);
        alpha < 255
    })
}

/// `SaveJPEG`.
pub fn jpeg(image: &RgbaImage, quality: i64) -> Vec<u8> {
    jpeg_of(&without_alpha(image), quality)
}

fn without_alpha(image: &RgbaImage) -> RgbImage {
    DynamicImage::ImageRgba8(image.clone()).into_rgb8()
}

fn jpeg_of(rgb: &RgbImage, quality: i64) -> Vec<u8> {
    let mut out = Vec::new();
    let quality = quality.clamp(1, 100) as u8;
    if let Err(error) = JpegEncoder::new_with_quality(&mut out, quality).encode_image(rgb) {
        log::warn!("Modlight: the image could not be encoded as JPEG: {error}");
    }
    out
}

/// `SaveJPEGAutoQuality`: the best quality whose bytes fit, or else the lowest. Upstream
/// tries one after the other from the top, 16 times for a screen that fits in none; what is
/// better is larger, so 4 more after the best halve their way to the same one.
pub fn jpeg_auto_quality(
    image: &RgbaImage,
    size_limit: usize,
    decrement: i64,
    min: i64,
    max: i64,
) -> Vec<u8> {
    let decrement = decrement.clamp(1, 100);
    let min = min.clamp(0, 100);
    let max = max.clamp(0, 100);
    if min >= max {
        return jpeg(image, min);
    }
    let rgb = without_alpha(image);
    // Most pictures fit as they are.
    let mut best = jpeg_of(&rgb, max);
    if best.len() <= size_limit {
        return best;
    }
    // Steps down from the top.
    let (mut from, mut to) = (1, (max - min) / decrement);
    while from <= to {
        let step = (from + to) / 2;
        let bytes = jpeg_of(&rgb, max - step * decrement);
        let fits = bytes.len() <= size_limit;
        if fits {
            to = step - 1;
        } else {
            from = step + 1;
        }
        if fits || best.len() > size_limit {
            best = bytes;
        }
    }
    best
}

/// `SaveGIF`. The GIF encoder quantises to 256 colours (NeuQuant); Grayscale converts
/// first. `Bit4` (16 colours) has no counterpart in the encoder and is written as 256.
fn gif(image: &RgbaImage, quality: GifQuality) -> Vec<u8> {
    let source = match quality {
        GifQuality::Grayscale => {
            DynamicImage::ImageLumaA8(DynamicImage::ImageRgba8(image.clone()).to_luma_alpha8())
                .to_rgba8()
        }
        _ => image.clone(),
    };
    encode(&DynamicImage::ImageRgba8(source), Codec::Gif)
}

/// `ImageHelpers.FillBackground`: the picture over a solid colour.
pub fn fill_background(image: &RgbaImage, color: Rgba<u8>) -> RgbaImage {
    let mut out = image.clone();
    let back = color.0;
    let bytes: &mut [u8] = &mut out;
    for pixel in bytes.as_chunks_mut::<4>().0 {
        let a = pixel[3] as u32;
        if a == 255 {
            continue;
        }
        let mix = |f: u8, b: u8| ((f as u32 * a + b as u32 * (255 - a)) / 255) as u8;
        *pixel = match a {
            0 => back,
            _ => [
                mix(pixel[0], back[0]),
                mix(pixel[1], back[1]),
                mix(pixel[2], back[2]),
                255,
            ],
        };
    }
    out
}

/// `CreateThumbnail`'s picture: resized by `Resize(width, height)` (a zero side keeps
/// the aspect ratio), over white, as JPEG quality 90.
pub fn thumbnail_jpeg(image: &RgbaImage, width: i64, height: i64) -> Option<Vec<u8>> {
    let (w, h) = (image.width() as f64, image.height() as f64);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (tw, th) = match (width.max(0) as f64, height.max(0) as f64) {
        (0.0, 0.0) => return None,
        (tw, 0.0) => (tw, (h * tw / w).round()),
        (0.0, th) => ((w * th / h).round(), th),
        (tw, th) => (tw, th),
    };
    if tw.max(th) > f64::from(LONGEST_SIDE) {
        return None;
    }
    let resized = image::imageops::resize(
        image,
        tw.max(1.0) as u32,
        th.max(1.0) as u32,
        image::imageops::FilterType::Lanczos3,
    );
    Some(jpeg(
        &fill_background(&resized, Rgba([255, 255, 255, 255])),
        90,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, alpha: u8) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            Rgba([(x * 7) as u8, (y * 13) as u8, 90, alpha])
        })
    }

    /// `PNGStripColorSpaceInformation`: a PNG loses its gAMA, cHRM, sRGB and iCCP chunks
    /// and keeps everything else (the picture reads back the same).
    #[test]
    fn a_png_loses_its_colour_space_chunks_when_asked() {
        use image::ImageEncoder;
        let image = picture(6, 4, 255);
        let mut with_profile = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut with_profile);
        encoder.set_icc_profile(vec![0; 132]).unwrap();
        encoder
            .write_image(image.as_raw(), 6, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        // An sRGB chunk (rendering intent 0) after the header, as GDI+ writes one.
        let header_end = 8 + 4 + 4 + 13 + 4;
        let mut png = with_profile[..header_end].to_vec();
        png.extend_from_slice(&[0, 0, 0, 1]);
        png.extend_from_slice(b"sRGB");
        png.extend_from_slice(&[0, 0xAE, 0xCE, 0x1C, 0xE9]);
        png.extend_from_slice(&with_profile[header_end..]);
        let has = |bytes: &[u8], kind: &[u8]| bytes.windows(4).any(|w| w == kind);
        assert!(has(&png, b"iCCP") && has(&png, b"sRGB"));

        let stripped = strip_png_color_space_chunks(&png);
        assert!(!has(&stripped, b"iCCP") && !has(&stripped, b"sRGB"));
        let back = image::load_from_memory(&stripped).unwrap().to_rgba8();
        assert_eq!(back, image);
        // Not a PNG, or cut short: kept as it is.
        assert_eq!(strip_png_color_space_chunks(b"GIF89a"), b"GIF89a");
        assert_eq!(strip_png_color_space_chunks(&png[..40]), &png[..40]);

        let mut settings = TaskSettings::default();
        settings.image_settings.image_auto_use_jpeg = false;
        let prepared = prepare_image(&image, &settings, true);
        assert_eq!(prepared.format, ImageFormat::PNG);
        assert_eq!(
            image::load_from_memory(&prepared.bytes).unwrap().to_rgba8(),
            image
        );
    }

    #[test]
    fn png_by_default_and_jpeg_when_too_big() {
        let mut settings = TaskSettings::default();
        let small = prepare_image(&picture(20, 10, 255), &settings, false);
        assert_eq!(small.format, ImageFormat::PNG);
        assert_eq!(&small.bytes[1..4], b"PNG");

        settings.image_settings.image_auto_use_jpeg_size = 0;
        let big = prepare_image(&picture(64, 64, 255), &settings, false);
        assert_eq!(big.format, ImageFormat::JPEG);
        assert_eq!(&big.bytes[..2], &[0xFF, 0xD8]);

        settings.image_settings.image_auto_use_jpeg = false;
        let kept = prepare_image(&picture(64, 64, 255), &settings, false);
        assert_eq!(kept.format, ImageFormat::PNG);
    }

    #[test]
    fn every_format_encodes_and_reads_back() {
        let image = picture(16, 8, 200);
        for format in ImageFormat::ALL {
            let bytes = save_image(
                &image,
                *format,
                PngBitDepth::Automatic,
                80,
                GifQuality::Default,
            );
            let back =
                image::load_from_memory(&bytes).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert_eq!((back.width(), back.height()), (16, 8), "{format:?}");
        }
        assert_eq!(ImageFormat::TIFF.extension(), "tif");
    }

    #[test]
    fn automatic_png_drops_an_unused_alpha_channel() {
        let opaque = png(&picture(4, 4, 255), PngBitDepth::Automatic);
        assert_eq!(
            image::load_from_memory(&opaque).unwrap().color(),
            image::ColorType::Rgb8
        );
        let clear = png(&picture(4, 4, 10), PngBitDepth::Automatic);
        assert_eq!(
            image::load_from_memory(&clear).unwrap().color(),
            image::ColorType::Rgba8
        );
    }

    #[test]
    fn background_fill_blends_over_white() {
        let image = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0]));
        assert_eq!(
            fill_background(&image, Rgba([255, 255, 255, 255]))
                .get_pixel(0, 0)
                .0,
            [255, 255, 255, 255]
        );
        let half = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 128]));
        let p = fill_background(&half, Rgba([255, 255, 255, 255]))
            .get_pixel(0, 0)
            .0;
        assert!((126..=128).contains(&p[0]), "{p:?}");
    }

    /// A long page captured by scrolling. No side of a JPEG or a GIF is longer than 65,535
    /// pixels, and what the encoder's refusal left was saved and uploaded: a file with nothing
    /// in it. For a JPEG nothing had to be chosen, a PNG over 2 MB becomes one.
    #[test]
    fn a_picture_too_long_for_its_format_is_a_png() {
        let long = picture(4, 70_000, 255);
        let mut settings = TaskSettings::default();
        assert!(settings.image_settings.image_auto_use_jpeg);
        settings.image_settings.image_auto_use_jpeg_size = 1;
        for (chosen, auto_quality) in [
            (ImageFormat::PNG, false),
            (ImageFormat::PNG, true),
            (ImageFormat::JPEG, false),
            (ImageFormat::GIF, false),
        ] {
            settings.image_settings.image_format = chosen;
            settings.image_settings.image_auto_jpeg_quality = auto_quality;
            let prepared = prepare_image(&long, &settings, false);
            assert_eq!(prepared.format, ImageFormat::PNG, "{chosen:?}");
            let back = image::load_from_memory(&prepared.bytes).unwrap();
            assert_eq!((back.width(), back.height()), (4, 70_000), "{chosen:?}");
        }
        // One pixel wide and long: its thumbnail would be longer than a JPEG can be.
        assert!(thumbnail_jpeg(&picture(1, 700, 255), 100, 0).is_none());
    }

    #[test]
    fn thumbnails_keep_the_aspect_ratio() {
        let bytes = thumbnail_jpeg(&picture(400, 200, 255), 200, 0).unwrap();
        let thumb = image::load_from_memory(&bytes).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (200, 100));
        assert!(thumbnail_jpeg(&picture(4, 4, 255), 0, 0).is_none());
    }

    #[test]
    fn auto_quality_steps_down_until_it_fits() {
        let image = picture(64, 64, 255);
        let best = jpeg(&image, 100).len();
        let fitted = jpeg_auto_quality(&image, best - 1, 2, 70, 100);
        assert!(fitted.len() < best);
        // The one upstream's walk down from the top ends at, whatever has to fit.
        let steps: Vec<Vec<u8>> = (0..=15).map(|i| jpeg(&image, 100 - 2 * i)).collect();
        assert!(steps.is_sorted_by(|a, b| a.len() >= b.len()));
        let limits = steps
            .iter()
            .flat_map(|s| [s.len() - 1, s.len(), s.len() + 1]);
        for limit in limits.chain([0, usize::MAX]) {
            let walked = steps.iter().find(|s| s.len() <= limit);
            let walked = walked.unwrap_or(&steps[15]);
            let found = jpeg_auto_quality(&image, limit, 2, 70, 100);
            assert_eq!(found.len(), walked.len(), "{limit}");
        }
    }
}
