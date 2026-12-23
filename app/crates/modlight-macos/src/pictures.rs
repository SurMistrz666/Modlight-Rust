//! Pictures the `image` crate cannot read (an iPhone's HEIC, AVIF, JPEG XL, camera RAW, icons)
//! through ImageIO, which reads whatever Preview does and may be asked from any thread.

use std::path::Path;

use image::RgbaImage;

/// The picture in a file, in sRGB; the largest one when there are several (an icon).
/// `turned`: upright, the way its orientation tag says. `None` when the system cannot read
/// it, or it is larger than the app opens.
pub fn read(path: &Path, turned: bool) -> Option<RgbaImage> {
    #[cfg(target_os = "macos")]
    {
        mac::read(path, turned)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, turned);
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use image::RgbaImage;
    use objc2_core_foundation::{
        CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect,
        CGSize,
    };
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo, kCGColorSpaceSRGB,
    };
    use objc2_image_io::{
        CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
        kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
        kCGImageSourceShouldCache, kCGImageSourceThumbnailMaxPixelSize,
    };

    pub fn read(path: &Path, turned: bool) -> Option<RgbaImage> {
        let url = CFURL::from_file_path(path)?;
        // SAFETY: a URL and no options.
        let source = unsafe { CGImageSource::with_url(&url, None) }?;
        let (index, width, height) = largest(&source)?;
        if !modlight_core::image_decode::fits(width, height) {
            log::warn!("Modlight: {} is larger than the app opens.", path.display());
            return None;
        }
        let picture = decoded(&source, index, width.max(height), turned)?;
        in_srgb(&picture)
    }

    /// The picture's place and its size as stored: the one the file calls its first unless
    /// another is larger.
    fn largest(source: &CGImageSource) -> Option<(usize, u64, u64)> {
        // SAFETY: plain questions to a source that exists.
        let (first, count) = unsafe { (source.primary_image_index(), source.count()) };
        std::iter::once(first)
            .chain(0..count.min(64))
            .filter_map(|index| size_of(source, index).map(|(w, h)| (index, w, h)))
            .fold(None, |best, one| match best {
                Some((_, w, h)) if one.1 * one.2 <= w * h => best,
                _ => Some(one),
            })
    }

    fn size_of(source: &CGImageSource, index: usize) -> Option<(u64, u64)> {
        // SAFETY: no options; the keys are the system's constants.
        let (properties, width, height) = unsafe {
            (
                source.properties_at_index(index, None)?,
                kCGImagePropertyPixelWidth,
                kCGImagePropertyPixelHeight,
            )
        };
        // SAFETY: a dictionary of properties has strings for keys.
        let properties: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(properties) };
        let number = |key: &CFString| {
            let value = properties.get(key)?;
            let value = value.downcast_ref::<CFNumber>()?.as_i64()?;
            u64::try_from(value).ok().filter(|v| *v > 0 && *v < 1 << 31)
        };
        Some((number(width)?, number(height)?))
    }

    /// Decoded at its own size. The system's "thumbnail" as large as the picture is the
    /// picture, and the only way to have it turned.
    fn decoded(
        source: &CGImageSource,
        index: usize,
        side: u64,
        turned: bool,
    ) -> Option<CFRetained<CGImage>> {
        let side = CFNumber::new_i64(i64::try_from(side).ok()?);
        // SAFETY: the system's constants.
        let keys: [&CFString; 4] = unsafe {
            [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
                kCGImageSourceShouldCache,
            ]
        };
        let values: [&CFType; 4] = [
            CFBoolean::new(true),
            CFBoolean::new(turned),
            &side,
            CFBoolean::new(false),
        ];
        let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        // SAFETY: options with the types the keys ask for.
        unsafe { source.thumbnail_at_index(index, Some(options.as_opaque())) }
    }

    /// The pixels as straight RGBA, in sRGB whatever space the picture came in (an iPhone's
    /// is Display P3, a camera's may be wider).
    fn in_srgb(picture: &CGImage) -> Option<RgbaImage> {
        let (width, height) = (
            CGImage::width(Some(picture)),
            CGImage::height(Some(picture)),
        );
        if !modlight_core::image_decode::fits(width as u64, height as u64) {
            return None;
        }
        // SAFETY: a constant of the system's.
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        let mut pixels = vec![0u8; width * height * 4];
        let layout = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
        // SAFETY: the memory is as large as the size and the row say, and outlives the context.
        let context = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                Some(&srgb),
                layout,
            )
        }?;
        let whole = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width as f64, height as f64),
        );
        CGContext::draw_image(Some(&context), whole, Some(picture));
        CGContext::flush(Some(&context));
        drop(context);
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = pixel[3] as u32;
            if alpha != 0 && alpha != 255 {
                for c in &mut pixel[..3] {
                    *c = ((*c as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        RgbaImage::from_raw(width as u32, height as u32, pixels)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A picture as the system's own `sips` writes it: `format`, turned by `tag`.
        fn written(folder: &Path, format: &str) -> std::path::PathBuf {
            // Left half red, right half blue, wider than tall.
            let picture = image::RgbImage::from_fn(120, 80, |x, _| {
                image::Rgb(if x < 60 { [220, 30, 30] } else { [30, 30, 220] })
            });
            let png = folder.join("source.png");
            picture.save(&png).unwrap();
            let out = folder.join(format!("photo.{format}"));
            let done = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", format])
                .arg(&png)
                .arg("--out")
                .arg(&out)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
            out
        }

        fn near(pixel: &image::Rgba<u8>, wanted: [u8; 3]) -> bool {
            let pairs = pixel.0.iter().zip(wanted);
            pixel.0[3] == 255 && pairs.take(3).all(|(a, b)| a.abs_diff(b) < 12)
        }

        /// A photo from an iPhone: the `image` crate has no decoder for it.
        #[test]
        fn a_heic_photo_is_read() {
            let folder = tempfile::tempdir().unwrap();
            let path = written(folder.path(), "heic");
            let error = image::ImageReader::open(&path)
                .unwrap()
                .with_guessed_format()
                .unwrap()
                .decode();
            assert!(error.is_err());
            let picture = read(&path, true).expect("ImageIO reads HEIC");
            assert_eq!(picture.dimensions(), (120, 80));
            assert!(near(picture.get_pixel(20, 40), [220, 30, 30]));
            assert!(near(picture.get_pixel(100, 40), [30, 30, 220]));
        }

        /// The orientation tag turns it, unless asked not to.
        #[test]
        fn a_photo_is_turned_the_way_it_was_taken() {
            let folder = tempfile::tempdir().unwrap();
            let path = written(folder.path(), "jpeg");
            // An EXIF block of one entry after the start marker: Orientation 6, a phone held
            // upright.
            let jpeg = std::fs::read(&path).unwrap();
            let mut body = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
            body.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
            let mut out = jpeg[..2].to_vec();
            out.extend([0xff, 0xe1]);
            out.extend((body.len() as u16 + 2).to_be_bytes());
            out.extend(body);
            out.extend(&jpeg[2..]);
            std::fs::write(&path, out).unwrap();
            let picture = read(&path, true).unwrap();
            assert_eq!(picture.dimensions(), (80, 120));
            // Turned clockwise: what was on the left is on top.
            assert!(near(picture.get_pixel(40, 20), [220, 30, 30]));
            assert!(near(picture.get_pixel(40, 100), [30, 30, 220]));
            assert_eq!(read(&path, false).unwrap().dimensions(), (120, 80));
        }

        #[test]
        fn what_is_no_picture_is_none() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("photo.heic");
            std::fs::write(&path, b"\0\0\0\x18ftypheic").unwrap();
            assert!(read(&path, true).is_none());
            assert!(read(&folder.path().join("nowhere.heic"), true).is_none());
        }
    }
}
