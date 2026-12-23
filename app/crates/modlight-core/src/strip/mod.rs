//! Not upstream: the metadata of a picture (where, when and with what it was taken),
//! removed on its way to a custom uploader when the person asked for it. Modlight's own
//! server does this itself for an account that wants it; any other host gets the file as
//! it is sent.
//!
//! The rewriters are the server's (`server/src/media/strip/`), copied word for word: they
//! copy or leave out segments, chunks and blocks, so not one pixel changes, and the turn
//! of a phone's photo and its colour profile stay. A test compares the copies.

use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Write};

use crate::tasks::worker::TaskData;

#[rustfmt::skip]
mod gif;
#[rustfmt::skip]
mod heif;
#[rustfmt::skip]
mod jpeg;
#[rustfmt::skip]
mod png;
#[rustfmt::skip]
mod webp;

/// A picture is read whole once it is cleaned: no larger one is taken.
const MAX_BYTES: u64 = 1 << 30;

/// Why a picture could not be cleaned. Nothing of it is used then.
#[derive(Debug)]
pub enum RewriteError {
    Malformed(&'static str),
    /// What would go is not about the picture: it is the work itself (a diagram).
    Content(&'static str),
    Io(std::io::Error),
}

impl From<std::io::Error> for RewriteError {
    fn from(error: std::io::Error) -> Self {
        RewriteError::Io(error)
    }
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RewriteError::Malformed(what) | RewriteError::Content(what) => f.write_str(what),
            RewriteError::Io(error) => error.fmt(f),
        }
    }
}

/// `read_exact`, with a file that ends too soon being a malformed file.
fn read_all<R: Read>(
    input: &mut R,
    buf: &mut [u8],
    what: &'static str,
) -> Result<(), RewriteError> {
    input.read_exact(buf).map_err(|error| match error.kind() {
        std::io::ErrorKind::UnexpectedEof => RewriteError::Malformed(what),
        _ => error.into(),
    })
}

/// Move exactly `count` bytes along, into `output` when one is given.
fn pass<R: Read, W: Write>(
    input: &mut R,
    output: Option<&mut W>,
    count: u64,
    what: &'static str,
) -> Result<(), RewriteError> {
    let mut limited = input.take(count);
    let moved = match output {
        Some(out) => std::io::copy(&mut limited, out)?,
        None => std::io::copy(&mut limited, &mut std::io::sink())?,
    };
    if moved == count {
        Ok(())
    } else {
        Err(RewriteError::Malformed(what))
    }
}

/// Write a little-endian word at `at`, and come back to the end.
fn patch_u32_le<W: Write + Seek>(output: &mut W, at: u64, value: u32) -> std::io::Result<()> {
    let end = output.stream_position()?;
    output.seek(SeekFrom::Start(at))?;
    output.write_all(&value.to_le_bytes())?;
    output.seek(SeekFrom::Start(end))?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Jpeg,
    Png,
    Webp,
    Gif,
    Heif,
}

/// The major brands of HEIC and AVIF files. HEIF's own (the first two) name no codec.
const HEIF_BRANDS: [&[u8]; 12] = [
    b"mif1", b"msf1", b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs",
    b"avif", b"avis",
];

/// What the first bytes say the file is, never its name; `None` for everything that is
/// left alone.
fn kind_of(head: &[u8]) -> Option<Kind> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(Kind::Gif)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Some(Kind::Webp)
    } else if head.get(4..8) == Some(b"ftyp")
        && head.get(8..12).is_some_and(|b| HEIF_BRANDS.contains(&b))
    {
        Some(Kind::Heif)
    } else {
        None
    }
}

/// `data` without its metadata. `None` when it goes as it is: it is no picture of these
/// kinds, or there is nothing in it to remove. An error when it is such a picture and
/// cannot be followed to its end.
pub fn strip(data: &TaskData) -> Result<Option<Vec<u8>>, RewriteError> {
    match data {
        TaskData::Bytes(bytes) => rewrite(Cursor::new(bytes.as_slice())),
        TaskData::File(path) => rewrite(BufReader::with_capacity(256 * 1024, File::open(path)?)),
    }
}

fn rewrite<R: BufRead + Seek>(mut input: R) -> Result<Option<Vec<u8>>, RewriteError> {
    let mut head = Vec::new();
    input.by_ref().take(12).read_to_end(&mut head)?;
    let Some(kind) = kind_of(&head) else {
        return Ok(None);
    };
    if input.seek(SeekFrom::End(0))? > MAX_BYTES {
        return Err(RewriteError::Malformed("larger than a picture is"));
    }
    input.rewind()?;
    let mut output = Cursor::new(Vec::new());
    let changed = match kind {
        Kind::Jpeg => jpeg::strip(&mut input, &mut output)?,
        Kind::Png => png::strip(&mut input, &mut output)?,
        Kind::Webp => webp::strip(&mut input, &mut output)?,
        Kind::Gif => gif::strip(&mut input, &mut output)?,
        Kind::Heif => heif::strip(&mut input, &mut output)?,
    };
    Ok(changed.then(|| output.into_inner()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use image::{ImageDecoder, ImageEncoder};

    use super::*;

    /// A big-endian EXIF block: a turn, a camera and a place.
    pub(crate) fn exif(orientation: u8) -> Vec<u8> {
        let mut tiff = b"MM\0*\0\0\0\x08\0\x03".to_vec();
        tiff.extend([0x01, 0x0F, 0, 2, 0, 0, 0, 10, 0, 0, 0, 50]); // Make, at 50
        tiff.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0]);
        tiff.extend([0x88, 0x25, 0, 4, 0, 0, 0, 1, 0, 0, 0, 60]); // the GPS block, at 60
        tiff.extend([0, 0, 0, 0]);
        assert_eq!(tiff.len(), 50);
        tiff.extend(b"PhoneMaker");
        tiff.extend([0, 1, 0, 1, 0, 2, 0, 0, 0, 2, b'N', 0, 0, 0, 0, 0, 0, 0]);
        tiff
    }

    fn picture() -> image::RgbImage {
        image::RgbImage::from_fn(40, 24, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 90]))
    }

    fn jpeg(orientation: u8) -> Vec<u8> {
        let mut plain = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut plain)
            .encode_image(&picture())
            .unwrap();
        let body = [b"Exif\0\0".as_slice(), &exif(orientation)].concat();
        let mut file = plain[..2].to_vec();
        file.extend([0xFF, 0xE1]);
        file.extend((body.len() as u16 + 2).to_be_bytes());
        file.extend(body);
        file.extend(&plain[2..]);
        file
    }

    fn has(bytes: &[u8], what: &[u8]) -> bool {
        bytes.windows(what.len()).any(|w| w == what)
    }

    fn cleaned(bytes: &[u8]) -> Option<Vec<u8>> {
        strip(&TaskData::Bytes(Arc::new(bytes.to_vec()))).unwrap()
    }

    /// The server's rewriters are the ones tested against every damaged file; these are
    /// the same, word for word.
    #[test]
    fn the_rewriters_are_the_servers() {
        let own = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/strip");
        let server = own.join("../../../../../server/src/media/strip");
        if !server.is_dir() {
            return; // the app's folder on its own
        }
        for name in ["gif.rs", "heif.rs", "jpeg.rs", "png.rs", "webp.rs"] {
            let text = |folder: &std::path::Path| {
                let text = std::fs::read_to_string(folder.join(name)).unwrap();
                let code = text.split("#[cfg(test)]").next().unwrap_or_default();
                code.trim_end().replace("\r\n", "\n")
            };
            assert_eq!(text(&own), text(&server), "{name}: copy the server's again");
        }
    }

    /// A `.drawio.png` is opened and edited again from a text in it. It was sent as a
    /// picture of the diagram, without a word; it is not sent now, as whatever cannot be
    /// cleaned is not.
    #[test]
    fn a_diagram_in_a_picture_is_not_taken_out_of_it() {
        let mut plain = Vec::new();
        image::codecs::png::PngEncoder::new(&mut plain)
            .write_image(&picture(), 40, 24, image::ExtendedColorType::Rgb8)
            .unwrap();
        let with = |text: &[u8]| {
            let mut file = plain[..33].to_vec();
            file.extend((text.len() as u32).to_be_bytes());
            file.extend(b"tEXt");
            file.extend(text);
            file.extend([0; 4]);
            file.extend(&plain[33..]);
            strip(&TaskData::Bytes(Arc::new(file)))
        };
        assert_eq!(with(b"Author\0Jan").unwrap().unwrap(), plain);
        for diagram in [
            &b"mxfile\0%3Cmxfile%3E"[..],
            b"application/vnd.excalidraw+json\0{}",
        ] {
            assert!(matches!(with(diagram), Err(RewriteError::Content(_))));
        }
    }

    #[test]
    fn a_photo_loses_its_place_and_keeps_its_turn() {
        for orientation in [1, 6] {
            let photo = jpeg(orientation);
            assert!(has(&photo, b"PhoneMaker"));
            let clean = cleaned(&photo).unwrap();
            assert!(!has(&clean, b"PhoneMaker") && clean.len() < photo.len());
            let decoded = |bytes: &[u8]| {
                image::load_from_memory(bytes)
                    .unwrap()
                    .into_rgb8()
                    .into_raw()
            };
            assert_eq!(decoded(&clean), decoded(&photo), "not one pixel changes");
            let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(&clean)).unwrap();
            assert_eq!(decoder.orientation().unwrap().to_exif(), orientation);
            // Nothing is left to remove.
            assert_eq!(cleaned(&clean), None);
        }
    }

    #[test]
    fn a_png_loses_its_metadata() {
        let mut png = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder.set_exif_metadata(exif(1)).unwrap();
        encoder
            .write_image(&picture(), 40, 24, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert!(has(&png, b"PhoneMaker"));
        let clean = cleaned(&png).unwrap();
        assert!(!has(&clean, b"PhoneMaker") && !has(&clean, b"eXIf"));
        assert_eq!(
            image::load_from_memory(&clean).unwrap().into_rgb8(),
            picture()
        );
    }

    /// From a file as from memory; what is no picture is left alone, whatever its name.
    #[test]
    fn files_and_other_kinds() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("holiday.txt");
        std::fs::write(&path, jpeg(6)).unwrap();
        let from_file = strip(&TaskData::File(path)).unwrap();
        assert_eq!(from_file, cleaned(&jpeg(6)));
        for other in [
            b"PK\x03\x04 a document".as_slice(),
            b"\0\0\0\x18ftypmp42 a film",
            b"RIFF\0\0\0\0WAVE",
            b"text",
            b"",
        ] {
            assert_eq!(cleaned(other), None);
        }
        for (head, kind) in [
            (b"GIF89a".as_slice(), Kind::Gif),
            (b"RIFF\0\0\0\0WEBP", Kind::Webp),
            (b"\0\0\0\x18ftypheic", Kind::Heif),
            (b"\0\0\0\x18ftypavif", Kind::Heif),
        ] {
            assert_eq!(kind_of(head), Some(kind));
        }
        let missing = TaskData::File(folder.path().join("gone.jpg"));
        assert!(matches!(strip(&missing), Err(RewriteError::Io(_))));
    }

    /// A photo that is cut off is refused, not passed on with what it still holds.
    #[test]
    fn a_damaged_photo_is_an_error() {
        let photo = jpeg(1);
        let cut = TaskData::Bytes(Arc::new(photo[..60].to_vec()));
        assert!(matches!(strip(&cut), Err(RewriteError::Malformed(_))));
    }
}
