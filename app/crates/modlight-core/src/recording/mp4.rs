//! What an MP4 on the disk looks like from outside: whether it can be played, and whether
//! it still has to be put in order. Only the names and sizes of its outermost boxes are read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The outermost boxes of an MP4, as far as they matter here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// It has an index (`moov`): without one nothing plays it.
    pub has_index: bool,
    /// The index comes before the pictures: a video on a page starts before it is all there.
    pub index_first: bool,
    /// It was still being written, one second after the other (`moof`): it plays, but some
    /// players and most editors take only finished ones.
    pub unfinished: bool,
}

impl Layout {
    /// Nothing is left to do to it.
    pub fn is_in_order(self) -> bool {
        self.has_index && self.index_first && !self.unfinished
    }
}

/// Looks through a file. One that ends in the middle of a box, as after a power cut, is
/// read up to there; one that is no MP4 has nothing.
pub fn layout(path: &Path) -> std::io::Result<Layout> {
    Ok(walk(path)?.0)
}

/// Cuts off what was being written when the writing stopped: half a box at the end, or a
/// second whose pictures never came. ffmpeg opens no file with such an end.
pub fn cut_off_the_rest(path: &Path) -> std::io::Result<()> {
    let (layout, whole) = walk(path)?;
    let length = std::fs::metadata(path)?.len();
    if layout.has_index && whole > 0 && whole < length {
        File::options().write(true).open(path)?.set_len(whole)?;
    }
    Ok(())
}

/// Whether whoever wrote it got to its end: the index is written then, and what comes after
/// it is all there.
pub fn is_finished(path: &Path) -> std::io::Result<bool> {
    let (layout, whole) = walk(path)?;
    let length = std::fs::metadata(path)?.len();
    Ok(layout.has_index && !layout.unfinished && whole == length)
}

/// The layout, and up to where the file is whole.
fn walk(path: &Path) -> std::io::Result<(Layout, u64)> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut found = Layout::default();
    let mut sound = 0u64;
    let mut media = false;
    let mut at = 0u64;
    while at.saturating_add(8) <= length {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head[..8])?;
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // To the end of the file.
            0 => length - at,
            1 => {
                if at.saturating_add(16) > length {
                    break;
                }
                file.read_exact(&mut head[8..])?;
                u64::from_be_bytes([
                    head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
                ])
            }
            size => u64::from(size),
        };
        // A part of a box that never got to the disk is not one.
        let whole = at.checked_add(size).is_some_and(|end| end <= length);
        match &head[4..8] {
            b"ftyp" | b"free" | b"skip" | b"wide" => {}
            b"moov" if whole => {
                found.has_index = true;
                found.index_first |= !media;
            }
            b"moof" => found.unfinished = true,
            b"mdat" => media = true,
            _ if at == 0 => return Ok((Layout::default(), 0)),
            _ => {}
        }
        if size < 8 || !whole {
            break;
        }
        at += size;
        // The index of a second says nothing without its pictures, which come after it.
        if &head[4..8] != b"moof" {
            sound = at;
        }
    }
    Ok((found, sound))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(name: &[u8; 4], content: usize) -> Vec<u8> {
        let mut bytes = ((content + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(name);
        bytes.resize(content + 8, 0);
        bytes
    }

    fn look(parts: &[Vec<u8>]) -> Layout {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, parts.concat()).unwrap();
        layout(&path).unwrap()
    }

    #[test]
    fn the_order_of_the_boxes_says_what_is_left_to_do() {
        let (ftyp, free) = (boxed(b"ftyp", 24), boxed(b"free", 0));
        let (moov, moof, mdat) = (boxed(b"moov", 90), boxed(b"moof", 40), boxed(b"mdat", 500));
        let finished = look(&[ftyp.clone(), moov.clone(), free.clone(), mdat.clone()]);
        assert!(finished.is_in_order());
        let index_last = look(&[ftyp.clone(), free.clone(), mdat.clone(), moov.clone()]);
        assert!(index_last.has_index && !index_last.index_first && !index_last.unfinished);
        // As it is on the disk while ffmpeg writes it, and cut in the middle of a second.
        let mut cut = mdat.clone();
        cut.truncate(100);
        let parts = [&ftyp, &free, &moov, &mdat, &moof, &mdat, &moof, &cut].map(Clone::clone);
        let broken_off = look(&parts);
        assert!(broken_off.has_index && broken_off.unfinished && !broken_off.is_in_order());
        // Upstream's file after the same: nothing says what is in it.
        let lost = look(&[ftyp.clone(), free.clone(), cut]);
        assert_eq!(lost, Layout::default());
        let mut half = moov.clone();
        half.truncate(50);
        assert!(!look(&[ftyp.clone(), half]).has_index);
        assert_eq!(look(&[b"RIFF, not an MP4".to_vec()]), Layout::default());
        assert_eq!(look(&[]), Layout::default());
    }

    /// The end is cut back to the last second that is all there, wherever the writing stopped.
    #[test]
    fn what_was_being_written_is_cut_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let (ftyp, moov) = (boxed(b"ftyp", 24), boxed(b"moov", 90));
        let (moof, mdat) = (boxed(b"moof", 40), boxed(b"mdat", 500));
        let whole = [ftyp, moov, mdat.clone(), moof.clone(), mdat.clone()].concat();
        let more = [whole.clone(), moof.clone(), mdat].concat();
        for cut in [1, 7, 8, 30, moof.len(), moof.len() + 5, moof.len() + 400] {
            std::fs::write(&path, &more[..whole.len() + cut]).unwrap();
            cut_off_the_rest(&path).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), whole, "cut after {cut}");
        }
        std::fs::write(&path, &more).unwrap();
        cut_off_the_rest(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), more, "nothing to cut");
        // Without an index there is nothing to save, and what is no MP4 is let alone.
        for other in [&more[..60], b"RIFF, not an MP4 at all"] {
            std::fs::write(&path, other).unwrap();
            cut_off_the_rest(&path).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), other);
        }
    }

    /// Media of 4 GB and more has its size in eight bytes more, and a box may reach to the
    /// end of the file without saying how long it is.
    #[test]
    fn long_and_open_boxes_are_stepped_over() {
        let mut long = 1u32.to_be_bytes().to_vec();
        long.extend_from_slice(b"mdat");
        long.extend_from_slice(&(16u64 + 300).to_be_bytes());
        long.resize(16 + 300, 7);
        let after = look(&[boxed(b"ftyp", 8), long, boxed(b"moov", 30)]);
        assert!(after.has_index && !after.index_first);
        let mut open = boxed(b"mdat", 60);
        open[..4].fill(0);
        let first = look(&[boxed(b"ftyp", 8), boxed(b"moov", 30), open]);
        assert!(first.is_in_order());
        // A size no file has does not send it round in circles.
        let mut bad = boxed(b"free", 0);
        bad[3] = 4;
        assert_eq!(look(&[bad, boxed(b"moov", 30)]), Layout::default());
    }
}
