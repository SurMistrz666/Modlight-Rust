//! Decoding pictures from bytes this app did not make: thumbnails, previews and the
//! account picture from the server, addresses the person pasted, the clipboard, files
//! opened in the editor or uploaded. Every decode runs under [`image::Limits`], so a
//! small file whose header claims an enormous picture (a PNG saying 30000 x 30000) is
//! refused before anything is allocated instead of taking gigabytes and the app with it.
//!
//! The limits are far above any real screenshot: three 6K displays side by side are
//! 18048 px wide and 240 MB as RGBA, a long scrolling capture 2880 px wide and 32768 px
//! tall is 380 MB.
//!
//! A photo comes back the way it was taken: turned by its orientation tag, while the
//! application setting asks for that. Files in a format the `image` crate has no decoder for
//! (an iPhone's HEIC) are read by the system, when the app has said how.

use std::io::{BufRead, Cursor, Seek};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, RgbaImage};

/// The widest or tallest picture decoded.
pub const MAX_SIDE: u32 = 32_768;

/// The most memory one still picture's decode may take (the `image` crate's own default).
pub const MAX_ALLOC: u64 = 512 * 1024 * 1024;

/// The most memory one frame of an animation may take while it is decoded: the canvas,
/// the frame and the previous canvas together. A 4K GIF takes about 100 MB.
pub const MAX_ANIMATION_ALLOC: u64 = 128 * 1024 * 1024;

/// The limits for a still picture.
pub fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

/// The limits for each frame of an animated GIF or WebP.
pub fn animation_limits() -> Limits {
    let mut limits = limits();
    limits.max_alloc = Some(MAX_ANIMATION_ALLOC);
    limits
}

/// `HelpersOptions.RotateImageByExifOrientationData` (`ApplicationConfig`, on by default).
/// The app sets it from its settings, as upstream's main form does.
static ROTATE_BY_EXIF: AtomicBool = AtomicBool::new(true);

/// Follow the application's `RotateImageByExifOrientationData`.
pub fn set_rotate_by_exif(rotate: bool) {
    ROTATE_BY_EXIF.store(rotate, Ordering::Relaxed);
}

/// Whether pictures are turned by their orientation tag now.
pub fn rotate_by_exif() -> bool {
    ROTATE_BY_EXIF.load(Ordering::Relaxed)
}

/// The formats the app opens besides upstream's picture files ([`is_image_file`]): the
/// `image` crate reads the first three, the system the others.
///
/// [`is_image_file`]: crate::names::file_helpers::is_image_file
const MORE_FORMATS: [&str; 7] = ["webp", "jpe", "jfif", "heic", "heif", "avif", "jxl"];

/// Whether the file can be opened as a picture, going by its name. Not upstream's
/// `IsImageFile`, which also says how a file is uploaded: there a photo from an iPhone is a
/// file like any other.
pub fn is_picture_file(path: &str) -> bool {
    use crate::names::file_helpers::{check_extension, is_image_file};
    is_image_file(path) || check_extension(path, &MORE_FORMATS)
}

/// How the system reads a picture file, turned by its orientation tag or as it is stored.
/// It keeps to [`fits`].
pub type SystemReader = fn(&Path, bool) -> Option<RgbaImage>;

static SYSTEM_READER: OnceLock<SystemReader> = OnceLock::new();

/// The real app's reader for formats the `image` crate does not know. Set once.
pub fn set_system_reader(reader: SystemReader) {
    let _ = SYSTEM_READER.set(reader);
}

/// A picture from encoded bytes, its format read from the bytes (`load_from_memory`).
pub fn from_bytes(bytes: &[u8]) -> image::ImageResult<DynamicImage> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    decode(reader, rotate_by_exif())
}

/// A picture from encoded bytes of a known format (`load_from_memory_with_format`).
pub fn from_bytes_as(bytes: &[u8], format: ImageFormat) -> image::ImageResult<DynamicImage> {
    decode(
        ImageReader::with_format(Cursor::new(bytes), format),
        rotate_by_exif(),
    )
}

/// A picture file, decoded as what its bytes are (`ImageHelpers.LoadImage` reads it with
/// `Image.FromStream`), the extension only when the bytes say nothing.
///
/// Every picture of the app comes through here. Upstream turns a phone's photo upright in
/// its tools (`ImageHelpers.LoadImage`) and leaves it on its side in the image editor and in
/// the background remover (`SKBitmap.Decode`).
pub fn open(path: &Path) -> image::ImageResult<DynamicImage> {
    open_turned(path, rotate_by_exif())
}

/// The same, turned by the orientation tag only when `rotate` is set.
pub fn open_turned(path: &Path, rotate: bool) -> image::ImageResult<DynamicImage> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    match decode(reader, rotate) {
        // What the limits refuse is not handed to the system.
        Err(error @ (ImageError::Unsupported(_) | ImageError::Decoding(_))) => SYSTEM_READER
            .get()
            .and_then(|read| read(path, rotate))
            .map(DynamicImage::ImageRgba8)
            .ok_or(error),
        read => read,
    }
}

fn decode<R: BufRead + Seek>(
    mut reader: ImageReader<R>,
    rotate: bool,
) -> image::ImageResult<DynamicImage> {
    let mut left = limits();
    reader.limits(left.clone());
    let mut decoder = reader.into_decoder()?;
    // What `ImageReader::decode` does: the whole picture counts before memory is taken for
    // it. A decoder that is asked itself does not look.
    left.reserve(decoder.total_bytes())?;
    decoder.set_limits(left)?;
    let orientation = decoder.orientation().ok().filter(|_| rotate);
    let mut picture = DynamicImage::from_decoder(decoder)?;
    if let Some(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    Ok(picture)
}

/// Whether a picture of this size may be decoded at all: for decoders that cannot take
/// [`Limits`] (the system's), asked before they are.
pub fn fits(width: u64, height: u64) -> bool {
    width > 0
        && height > 0
        && width <= MAX_SIDE as u64
        && height <= MAX_SIDE as u64
        && width.saturating_mul(height).saturating_mul(4) <= MAX_ALLOC
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(format: ImageFormat) -> Vec<u8> {
        let picture = image::RgbImage::from_pixel(16, 16, image::Rgb([200, 30, 30]));
        let mut bytes = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    /// A real 16 x 16 PNG whose header now says `width` x `height` (CRC fixed): what a
    /// hostile server would send as a thumbnail, a few hundred bytes long.
    pub(crate) fn png_claiming(width: u32, height: u32) -> Vec<u8> {
        let mut png = encoded(ImageFormat::Png);
        // Signature (8), length (4), "IHDR" (4), then width and height.
        assert_eq!(&png[12..16], b"IHDR");
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in bytes {
            crc ^= *byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// A real 16 x 16 JPEG whose frame header (SOF0) now says `width` x `height`.
    fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
        let mut jpeg = encoded(ImageFormat::Jpeg);
        let sof = jpeg
            .windows(2)
            .position(|w| w == [0xff, 0xc0])
            .expect("a baseline frame header");
        // Marker (2), length (2), precision (1), then height and width.
        jpeg[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        jpeg
    }

    fn is_limit(error: &image::ImageError) -> bool {
        matches!(error, image::ImageError::Limits(_))
    }

    #[test]
    fn a_header_claiming_an_enormous_picture_is_refused_by_its_size() {
        // 30000 x 30000 RGBA would be 3.6 GB.
        let error = from_bytes(&png_claiming(30_000, 30_000)).unwrap_err();
        assert!(is_limit(&error), "{error:?}");
        // One side past the limit, however few pixels.
        let error = from_bytes(&png_claiming(MAX_SIDE + 1, 1)).unwrap_err();
        assert!(is_limit(&error), "{error:?}");
        let error = from_bytes_as(&png_claiming(30_000, 30_000), ImageFormat::Png).unwrap_err();
        assert!(is_limit(&error), "{error:?}");

        // 65535 x 65535 is a JPEG's largest: 12.9 GB as RGB.
        let error = from_bytes(&jpeg_claiming(65_535, 65_535)).unwrap_err();
        assert!(is_limit(&error), "{error:?}");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.png");
        std::fs::write(&path, png_claiming(30_000, 30_000)).unwrap();
        assert!(is_limit(&open(&path).unwrap_err()));
        let path = dir.path().join("huge.jpg");
        std::fs::write(&path, jpeg_claiming(40_000, 40_000)).unwrap();
        assert!(is_limit(&open(&path).unwrap_err()));
    }

    /// `ImageHelpers.LoadImage` decodes what the bytes are (`Image.FromStream`): a PNG
    /// named `.jpg` (renamed by hand, saved by a browser) still opens.
    #[test]
    fn a_file_decodes_by_its_content_not_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("actually-a-png.jpg");
        std::fs::write(&path, encoded(ImageFormat::Png)).unwrap();
        let decoded = open(&path).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (16, 16));
        let path = dir.path().join("actually-a-jpeg.png");
        std::fs::write(&path, encoded(ImageFormat::Jpeg)).unwrap();
        assert_eq!(open(&path).unwrap().width(), 16);
        // The limits hold whatever the name says.
        let path = dir.path().join("huge.gif");
        std::fs::write(&path, png_claiming(30_000, 30_000)).unwrap();
        assert!(is_limit(&open(&path).unwrap_err()));
    }

    /// A 4 x 2 picture whose EXIF says "turn it a quarter clockwise" (orientation 6), as a
    /// phone held upright writes it. Red on the left, blue on the right.
    fn photo_held_upright() -> Vec<u8> {
        let picture = image::RgbImage::from_fn(32, 16, |x, _| {
            image::Rgb(if x < 16 { [220, 30, 30] } else { [30, 30, 220] })
        });
        let mut jpeg = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        // One EXIF entry after the start marker: Orientation (0x0112), a SHORT, 6.
        let mut body = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        body.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let mut out = jpeg[..2].to_vec();
        out.extend([0xff, 0xe1]);
        out.extend((body.len() as u16 + 2).to_be_bytes());
        out.extend(body);
        out.extend(&jpeg[2..]);
        out
    }

    /// The image editor and the background remover opened a phone's photo on its side: only
    /// the tools turned it. Whoever decodes a file or a download gets it upright now.
    #[test]
    fn a_photo_opens_the_way_it_was_taken() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("photo.jpg");
        std::fs::write(&path, photo_held_upright()).unwrap();
        for picture in [
            open(&path).unwrap(),
            from_bytes(&photo_held_upright()).unwrap(),
            from_bytes_as(&photo_held_upright(), ImageFormat::Jpeg).unwrap(),
        ] {
            assert_eq!((picture.width(), picture.height()), (16, 32));
            // What was on the left is on top.
            let (top, bottom) = (picture.to_rgb8()[(8, 6)], picture.to_rgb8()[(8, 26)]);
            assert!(top.0[0] > 180 && top.0[2] < 80, "{top:?}");
            assert!(bottom.0[2] > 180 && bottom.0[0] < 80, "{bottom:?}");
        }
        assert_eq!(open_turned(&path, false).unwrap().width(), 32);
    }

    /// A format without a decoder here is the system's to read, and only then: a picture the
    /// limits refuse is not handed on.
    #[test]
    fn the_system_reads_what_the_decoders_do_not_know() {
        set_system_reader(|path, turned| {
            let name = path.file_name()?.to_str()?;
            assert!(!name.starts_with("huge"), "past the limits");
            (name == "IMG_0412.HEIC").then(|| {
                RgbaImage::from_pixel(if turned { 3 } else { 4 }, 2, image::Rgba([1, 2, 3, 255]))
            })
        });
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("IMG_0412.HEIC");
        std::fs::write(&photo, b"\0\0\0\x18ftypheic").unwrap();
        assert_eq!(open(&photo).unwrap().width(), 3);
        assert_eq!(open_turned(&photo, false).unwrap().width(), 4);
        // The system does not know it either: the first error stands.
        let other = folder.path().join("notes.heic");
        std::fs::write(&other, b"not a picture").unwrap();
        assert!(matches!(open(&other), Err(ImageError::Unsupported(_))));
        let huge = folder.path().join("huge.png");
        std::fs::write(&huge, png_claiming(30_000, 30_000)).unwrap();
        assert!(is_limit(&open(&huge).unwrap_err()));
        assert!(matches!(
            open(&folder.path().join("huge and nowhere.png")),
            Err(ImageError::IoError(_))
        ));
    }

    #[test]
    fn an_iphone_photo_is_a_picture_and_uploads_as_a_file() {
        use crate::names::file_helpers::is_image_file;
        for name in ["/x/IMG_0412.HEIC", "a.webp", "a.avif", "b.jfif", "c.jxl"] {
            assert!(is_picture_file(name), "{name}");
            assert!(!is_image_file(name), "{name}");
        }
        for name in ["a.png", "b.JPG", "c.ico", "d.tiff"] {
            assert!(is_picture_file(name), "{name}");
        }
        for name in ["a.pdf", "heic", "b.mp4", ""] {
            assert!(!is_picture_file(name), "{name}");
        }
    }

    #[test]
    fn real_pictures_still_decode() {
        let picture = image::RgbaImage::from_pixel(1920, 1080, image::Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let decoded = from_bytes(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1920, 1080));
        let mut jpeg = Vec::new();
        DynamicImage::ImageRgba8(picture)
            .to_rgb8()
            .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(from_bytes(&jpeg).unwrap().width(), 1920);
        // A long scrolling capture is under the limits.
        assert!(fits(2880, 32_768));
        assert!(fits(18_048, 3_384));
        assert!(!fits(30_000, 30_000));
        assert!(!fits(MAX_SIDE as u64 + 1, 1));
        assert!(!fits(0, 10));
    }
}
