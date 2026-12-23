//! PNG files, written on every core.
//!
//! A screenshot is a PNG before it is anything else, and everybody who waits for a link
//! waits for this first. One thread takes 57 ms to compress the screen of a MacBook Pro
//! well and 127 ms for a 5K one, so pictures were saved with the encoder's fastest
//! setting: 10 and 25 ms, and files 60% larger than they had to be. Those took longer to
//! send, filled the account sooner, and went over the size from which a PNG becomes a
//! JPEG when they were not large at all.
//!
//! The picture is cut into bands of rows that are filtered and compressed side by side;
//! what comes out is one ordinary zlib stream. 5 and 10 ms, and as small as one thread
//! makes it (within 1%).

use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use image::RgbaImage;

/// About how much of the picture is compressed in one piece. Every piece starts without
/// knowing what came before it, which costs less than 1% at this size.
const BAND: usize = 512 * 1024;

/// zlib's own default, which GDI+ uses too.
const LEVEL: u32 = 6;

/// The picture as a PNG, with its alpha channel or without. An empty picture is none.
pub fn encode(image: &RgbaImage, alpha: bool) -> Option<Vec<u8>> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let channels = if alpha { 4 } else { 3 };
    let stride = width as usize * 4;
    let rows = (BAND / (width as usize * channels + 1)).max(1);
    let pixels = image.as_raw();
    let bands: Vec<&[u8]> = pixels.chunks(rows * stride).collect();
    let last = bands.len() - 1;
    let parts = on_every_core(bands.len(), |n| {
        let above = n
            .checked_sub(1)
            .map(|above| &bands[above][bands[above].len() - stride..]);
        let filtered = filter(bands[n], above, stride, channels);
        Part {
            checksum: adler32(&filtered),
            length: filtered.len(),
            deflated: deflate(&filtered, n == last),
        }
    });

    let size: usize = parts.iter().map(|part| part.deflated.len() + 12).sum();
    let mut out = Vec::with_capacity(size + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let color_type = if alpha { 6 } else { 2 };
    let rest = [8, color_type, 0, 0, 0];
    chunk(
        &mut out,
        b"IHDR",
        &[&width.to_be_bytes(), &height.to_be_bytes(), &rest],
    );
    let mut checksum = 1;
    for (n, part) in parts.iter().enumerate() {
        checksum = adler32_of_both(checksum, part.checksum, part.length);
        // The zlib stream around the pieces: its header, and the checksum of it all.
        let header: &[u8] = if n == 0 { &[0x78, 0x9C] } else { &[] };
        let end = checksum.to_be_bytes();
        let end: &[u8] = if n == last { &end } else { &[] };
        chunk(&mut out, b"IDAT", &[header, &part.deflated, end]);
    }
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

/// One band, filtered and compressed.
struct Part {
    deflated: Vec<u8>,
    /// Of the filtered bytes, and how many they are.
    checksum: u32,
    length: usize,
}

/// `work` for every number below `count`, on as many threads as there are cores; the
/// results in order.
fn on_every_core<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |cores| cores.get())
        .min(count);
    if threads < 2 {
        return (0..count).map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let take = || {
        let mut done = Vec::new();
        loop {
            let n = next.fetch_add(1, Ordering::Relaxed);
            if n >= count {
                return done;
            }
            done.push((n, work(n)));
        }
    };
    let mut results = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(take)).collect();
        let mut results = take();
        for other in others {
            match other.join() {
                Ok(done) => results.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        results
    });
    results.sort_unstable_by_key(|(n, _)| *n);
    results.into_iter().map(|(_, result)| result).collect()
}

pub(crate) fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], content: &[&[u8]]) {
    let length: usize = content.iter().map(|part| part.len()).sum();
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(kind);
    let mut crc = Crc::new();
    crc.update(kind);
    for part in content {
        out.extend_from_slice(part);
        crc.update(part);
    }
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

/// A piece of a deflate stream. All but the last one end on a whole byte with the stream
/// still open, so that the next one simply follows.
fn deflate(data: &[u8], last: bool) -> Vec<u8> {
    let mut encoder = Compress::new(Compression::new(LEVEL), false);
    let mut out = Vec::with_capacity(data.len() / 4 + 1024);
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    loop {
        let rest = &data[encoder.total_in() as usize..];
        // Room is left when it has said all it had to say.
        let finished = match encoder.compress_vec(rest, &mut out, flush) {
            Ok(Status::StreamEnd) => true,
            Ok(_) => {
                !last && encoder.total_in() as usize == data.len() && out.len() < out.capacity()
            }
            Err(error) => unreachable!("deflate takes any bytes: {error}"),
        };
        if finished {
            return out;
        }
        out.reserve(out.capacity());
    }
}

/// The rows of a band as PNG stores them, each with the filter that leaves the smallest
/// numbers (libpng's rule). `above` is the row before the band; `band` is RGBA.
fn filter(band: &[u8], above: Option<&[u8]>, stride: usize, channels: usize) -> Vec<u8> {
    let length = stride / 4 * channels;
    let mut row = vec![0; length];
    let mut before = vec![0; length];
    if let Some(above) = above {
        take_channels(above, &mut before);
    }
    let mut out = Vec::with_capacity(band.len() / stride * (length + 1));
    let mut tries: [Vec<u8>; 4] = std::array::from_fn(|_| vec![0; length]);
    for source in band.chunks_exact(stride) {
        take_channels(source, &mut row);
        // Beside the first pixel there is nothing.
        let (first, rest) = row.split_at(channels);
        let left = &row[..length - channels];
        let up = &before[..];
        let [sub, vertical, average, paeth] = &mut tries;
        sub[..channels].copy_from_slice(first);
        for ((out, x), a) in sub[channels..].iter_mut().zip(rest).zip(left) {
            *out = x.wrapping_sub(*a);
        }
        for ((out, x), b) in vertical.iter_mut().zip(&row).zip(up) {
            *out = x.wrapping_sub(*b);
        }
        for i in 0..channels {
            average[i] = first[i].wrapping_sub(up[i] / 2);
            paeth[i] = first[i].wrapping_sub(up[i]);
        }
        let neighbours = left.iter().zip(&up[channels..]);
        for ((out, x), (a, b)) in average[channels..].iter_mut().zip(rest).zip(neighbours) {
            *out = x.wrapping_sub(((u16::from(*a) + u16::from(*b)) / 2) as u8);
        }
        let neighbours = left.iter().zip(&up[channels..]).zip(up);
        for ((out, x), ((a, b), c)) in paeth[channels..].iter_mut().zip(rest).zip(neighbours) {
            *out = x.wrapping_sub(paeth_predictor(*a, *b, *c));
        }
        let (mut best, mut least) = (0, weight(&row));
        for (n, filtered) in tries.iter().enumerate() {
            let weight = weight(filtered);
            if weight < least {
                (best, least) = (n + 1, weight);
            }
        }
        out.push(best as u8);
        out.extend_from_slice(if best == 0 { &row } else { &tries[best - 1] });
        std::mem::swap(&mut row, &mut before);
    }
    out
}

fn take_channels(rgba: &[u8], out: &mut [u8]) {
    if out.len() == rgba.len() {
        out.copy_from_slice(rgba);
    } else {
        for (out, pixel) in out
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0)
        {
            out.copy_from_slice(&pixel[..3]);
        }
    }
}

/// The neighbour (left, above, above left) nearest to left + above - above left.
#[inline(always)]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let (left, up, corner) = (i16::from(a), i16::from(b), i16::from(c));
    let to_left = (up - corner).abs();
    let to_up = (left - corner).abs();
    let to_corner = (left + up - 2 * corner).abs();
    let other = if to_up <= to_corner { b } else { c };
    if to_left <= to_up && to_left <= to_corner {
        a
    } else {
        other
    }
}

/// The sum of the bytes as signed numbers without their signs.
fn weight(row: &[u8]) -> u64 {
    row.chunks(4096)
        .map(|part| {
            let sum: u32 = part
                .iter()
                .map(|v| u32::from((*v as i8).unsigned_abs()))
                .sum();
            u64::from(sum)
        })
        .sum()
}

const ADLER: u32 = 65521;

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // As many as fit before `b` overflows.
    for part in data.chunks(5552) {
        for byte in part {
            a += u32::from(*byte);
            b += a;
        }
        a %= ADLER;
        b %= ADLER;
    }
    b << 16 | a
}

/// zlib's `adler32_combine`: the checksum of two pieces one after the other, from the
/// checksum of each and the length of the second.
fn adler32_of_both(first: u32, second: u32, length: usize) -> u32 {
    let length = (length % ADLER as usize) as u32;
    let (a1, b1) = (first & 0xFFFF, first >> 16);
    let (a2, b2) = (second & 0xFFFF, second >> 16);
    let a = (a1 + a2 + ADLER - 1) % ADLER;
    let moved = (u64::from(length) * u64::from(a1) % u64::from(ADLER)) as u32;
    let b = (moved + b1 + b2 + ADLER - length) % ADLER;
    b << 16 | a
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use image::{ImageEncoder, Rgba};

    use super::*;

    /// Windows with lines of text, a photo with its noise, and see-through edges.
    fn desktop(width: u32, height: u32) -> RgbaImage {
        let mut noise = 7u32;
        RgbaImage::from_fn(width, height, |x, y| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if x % 700 > 400 && y % 500 > 250 {
                let shade = (f64::from(x + 2 * y) / 90.0).sin() * 100.0 + 120.0;
                let grain = (noise >> 29) as u8;
                let v = shade as u8 + grain;
                Rgba([v, v / 2, 255 - v, 255])
            } else if y % 20 < 11 && (x * 7 + y / 20 * 13) % 9 < 4 {
                Rgba([30, 32, (x % 3) as u8 * 40, 255])
            } else {
                Rgba([
                    246,
                    246,
                    248,
                    if x % 700 == 0 { (y % 256) as u8 } else { 255 },
                ])
            }
        })
    }

    /// Reads the file as strictly as anything does: every chunk's checksum, and the one of
    /// the whole stream, which most decoders do not look at.
    fn raw_rows(png: &[u8]) -> Vec<u8> {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let (mut at, mut stream, mut kinds) = (8, Vec::new(), Vec::new());
        while at < png.len() {
            let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let (kind, data) = png[at + 4..at + 8 + length].split_at(4);
            let mut crc = Crc::new();
            crc.update(&png[at + 4..at + 8 + length]);
            assert_eq!(
                crc.sum().to_be_bytes(),
                png[at + 8 + length..at + 12 + length]
            );
            if kind == b"IDAT" {
                assert!(!data.is_empty());
                stream.extend_from_slice(data);
            }
            kinds.push(kind.to_vec());
            at += 12 + length;
        }
        assert_eq!(kinds[0], b"IHDR");
        assert_eq!(kinds.last().unwrap(), b"IEND");
        let mut rows = Vec::new();
        let mut decoder = flate2::read::ZlibDecoder::new(&stream[..]);
        decoder.read_to_end(&mut rows).expect("a sound zlib stream");
        assert_eq!(
            decoder.total_in() as usize,
            stream.len(),
            "something follows"
        );
        rows
    }

    #[test]
    fn a_picture_reads_back_the_same() {
        // One band and many, one pixel, one row, one column, and rows of a band each.
        for (width, height) in [
            (1, 1),
            (1, 900),
            (900, 1),
            (3, 5),
            (1500, 900),
            (180_000, 4),
        ] {
            let image = desktop(width, height);
            for alpha in [true, false] {
                let png = encode(&image, alpha).unwrap();
                let channels = if alpha { 4 } else { 3 };
                let rows = raw_rows(&png);
                let stride = width as usize * channels + 1;
                assert_eq!(rows.len(), stride * height as usize, "{width}x{height}");
                let back = image::load_from_memory(&png).unwrap();
                assert_eq!(back.color().channel_count() as usize, channels);
                let mut wanted = image.clone();
                if !alpha {
                    wanted.pixels_mut().for_each(|p| p.0[3] = 255);
                }
                assert!(back.to_rgba8() == wanted, "{width}x{height} {alpha}");
            }
        }
        assert!(encode(&RgbaImage::new(0, 4), true).is_none());
        assert!(encode(&RgbaImage::new(4, 0), true).is_none());
    }

    /// The files were those of the encoder's fastest setting, 60% larger on real screens.
    #[test]
    fn a_file_is_as_small_as_one_thread_makes_it() {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        let image = desktop(2560, 1440);
        let size = |compression| {
            let mut out = Vec::new();
            PngEncoder::new_with_quality(&mut out, compression, FilterType::Adaptive)
                .write_image(&image, 2560, 1440, image::ExtendedColorType::Rgba8)
                .unwrap();
            out.len()
        };
        let ours = encode(&image, true).unwrap().len();
        let best = size(CompressionType::Default);
        assert!(ours * 100 <= best * 102, "{ours} bytes and {best}");
        let fast = size(CompressionType::Fast);
        assert!(ours * 100 <= fast * 90, "{ours} bytes and {fast}");
    }

    /// Bytes that do not compress at all come out longer than they went in, and in several
    /// steps.
    #[test]
    fn noise_is_kept_whole() {
        let mut state = 1u64;
        let image = RgbaImage::from_fn(700, 700, |_, _| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            Rgba((state as u32).to_le_bytes())
        });
        let png = encode(&image, true).unwrap();
        assert!(png.len() > image.len());
        raw_rows(&png);
        assert!(image::load_from_memory(&png).unwrap().to_rgba8() == image);
    }

    #[test]
    fn checksums_add_up() {
        let bytes: Vec<u8> = (0..200_000u32)
            .map(|n| (n.wrapping_mul(n) >> 3) as u8)
            .collect();
        for cut in [0, 1, 5_552, 65_521, 65_522, 199_999, 200_000] {
            let (first, second) = bytes.split_at(cut);
            assert_eq!(
                adler32_of_both(adler32(first), adler32(second), second.len()),
                adler32(&bytes),
                "{cut}"
            );
        }
        // The example of the specification's article: "Wikipedia".
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
