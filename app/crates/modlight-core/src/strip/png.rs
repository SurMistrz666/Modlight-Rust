//! PNG and APNG: a walk over the chunks. What affects the picture stays
//! byte for byte (with its CRC); text, the time stamp, EXIF and every ancillary
//! chunk this file does not know are left out, and so is whatever follows IEND.
//!
//! A chunk that is critical (upper-case first letter) and unknown makes the file
//! unknown: dropping it could break the picture, so the file is refused.

use std::io::{Read, Write};

use super::{RewriteError, pass, read_all};

pub const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Chunks that stay. `bKGD` and the HDR chunks (`cICP`, `mDCV`, `cLLI` and their
/// spellings from before the third edition) say how to show the picture; a
/// chunk for the camera's clock does not.
const KEPT: [&[u8; 4]; 20] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT", b"pHYs", b"acTL",
    b"fcTL", b"fdAT", b"bKGD", b"cICP", b"mDCV", b"mDCv", b"cLLI", b"cLLi",
];

/// Keywords of the text that is the work itself: a diagram saved as `.drawio.png` or an
/// Excalidraw scene is opened and edited again from there, and the picture is its preview.
const SOURCES: [&[u8]; 3] = [b"mxfile", b"mxGraphModel", b"application/vnd.excalidraw+json"];

/// Length of one chunk's data, by the specification's own limit.
const MAX_CHUNK: u32 = 0x7FFF_FFFF;

/// Rewrite a PNG. `Ok(false)` means there was nothing to remove. Constant
/// memory: chunks are streamed, a length field is never allocated.
pub fn strip<R: Read, W: Write>(input: &mut R, output: &mut W) -> Result<bool, RewriteError> {
    let mut signature = [0u8; 8];
    read_all(input, &mut signature, "PNG: too short")?;
    if &signature != SIGNATURE {
        return Err(RewriteError::Malformed("not a PNG"));
    }
    output.write_all(&signature)?;

    let mut changed = false;
    let mut first = true;
    loop {
        let mut header = [0u8; 8];
        read_all(input, &mut header, "PNG: the file ends before IEND")?;
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let name: [u8; 4] = [header[4], header[5], header[6], header[7]];
        if length > MAX_CHUNK || !name.iter().all(u8::is_ascii_alphabetic) {
            return Err(RewriteError::Malformed("PNG: not a chunk"));
        }
        if first && &name != b"IHDR" {
            return Err(RewriteError::Malformed("PNG: IHDR must come first"));
        }
        first = false;
        // The data and the four bytes of its CRC.
        let span = u64::from(length) + 4;
        if KEPT.contains(&&name) {
            output.write_all(&header)?;
            pass(input, Some(&mut *output), span, "PNG: a chunk is cut off")?;
        } else if name[0].is_ascii_uppercase() {
            return Err(RewriteError::Malformed("PNG: an unknown critical chunk"));
        } else {
            let mut keyword = Vec::new();
            if matches!(&name, b"tEXt" | b"zTXt" | b"iTXt") {
                // At most 79 bytes, and a NUL.
                (&mut *input).take(u64::from(length.min(80))).read_to_end(&mut keyword)?;
                if keyword.split(|b| *b == 0).next().is_some_and(|k| SOURCES.contains(&k)) {
                    return Err(RewriteError::Content("PNG: a diagram that can be edited"));
                }
            }
            pass(input, None::<&mut W>, span - keyword.len() as u64, "PNG: a chunk is cut off")?;
            changed = true;
        }
        if &name == b"IEND" {
            let mut one = [0u8; 1];
            return Ok(changed || input.read(&mut one)? != 0);
        }
    }
}
