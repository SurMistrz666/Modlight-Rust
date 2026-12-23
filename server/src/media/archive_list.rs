//! Not upstream, whose page of an archive says no more than its size: what is in a ZIP, and
//! one file of it.
//!
//! The list comes from the archive's directory, which stands at its end: some kilobytes of a
//! file of gigabytes, and nothing is unpacked. It is the word of whoever made the archive. The
//! page shows it as text and nothing here opens a path by it, so a wrong size or a name like
//! `../../etc/passwd` is no more than that; what has to be bounded is how much of it is read
//! and shown.
//!
//! A file is taken out as it is asked for ([`unpack`]): its part of the archive is read and
//! unpacked piece by piece, as fast as the visitor takes it. It ends where the directory says,
//! and one that is not what the directory says does not arrive whole.

use std::future::Future;
use std::io;

use bytes::{Buf, Bytes};
use flate2::{Decompress, FlushDecompress, Status};
use futures_util::{Stream, StreamExt};
use serde::Serialize;

use crate::storage::{ByteRange, ByteStream};

/// So many files are listed.
pub const LISTED: usize = 1000;
/// A path longer than this has lost its beginning.
const LONGEST: usize = 1000;
/// So much of the directory is read: about ten thousand entries.
const DIRECTORY: u64 = 1 << 20;
/// The end of an archive: its last record with the longest comment, and what an archive over
/// 4 GiB has before it.
const TAIL: u64 = 22 + 0xffff + LOCATOR + RECORD64;
const LOCATOR: u64 = 20;
const RECORD64: u64 = 56;

const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const END64_LOCATOR: u32 = 0x0706_4b50;
const ENTRY: u32 = 0x0201_4b50;
const FILE: u32 = 0x0403_4b50;
/// What stands before the name of a file at its place in the archive.
const FILE_HEAD: u64 = 30;
/// So much is unpacked at once.
const PIECE: usize = 64 * 1024;

/// The upper half of code page 852, in which the ZIPs of Windows and of older programs name
/// files here; most letters of Western Europe are where 437 and 850 have them.
const CP852: &str = "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×č\
    áíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐\
    └┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀\
    ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveFile {
    /// Folders and all, with "/" between them.
    pub path: String,
    /// As the archive says, unpacked.
    pub size: u64,
    /// It cannot be taken out here: it needs a password, or is packed in a way of its own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sealed: bool,
}

/// One file of an archive, to be taken out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    path: String,
    flags: usize,
    /// 0: as it is; 8: deflated.
    method: usize,
    crc: u32,
    packed: u64,
    size: u64,
    /// Where the archive has it, by its own count.
    at: u64,
}

impl Entry {
    fn sealed(&self) -> bool {
        self.flags & 1 != 0 || !matches!(self.method, 0 | 8)
    }

    /// Without its folders.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveList {
    /// The first [`LISTED`], in the order of the archive.
    pub files: Vec<ArchiveFile>,
    /// How many there are.
    pub count: u64,
    /// All of them unpacked. None for an archive too large to be read to the end; `count` is
    /// then what the archive says, folders among them.
    pub size: Option<u64>,
    /// Some need a password.
    pub locked: bool,
}

/// Whether a file is a ZIP people pack files into. (A Word document is one too, but nobody
/// asks for the XML in it.)
pub fn is_archive(mime: &str, ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match ext.as_str() {
        "zip" | "jar" | "war" | "apk" | "ipa" | "cbz" | "xpi" | "vsix" | "nupkg" | "whl" | "mcpack" => true,
        "" => matches!(mime.as_str(), "application/zip" | "application/x-zip-compressed"),
        _ => false,
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes) as usize)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// Where the directory is in the file, and how many entries it is said to have.
struct Directory {
    start: u64,
    size: u64,
    entries: u64,
    /// Where the archive says it is. In a program that unpacks itself everything is further on.
    said: u64,
}

/// The last record of the archive, found in its last bytes, which begin at `from`.
fn directory(tail: &[u8], from: u64) -> Option<Directory> {
    let end = (0..=tail.len().checked_sub(22)?).rev().find(|&at| {
        // A comment can hold anything, also this signature; the real one ends within the file.
        u32_at(tail, at) == Some(END) && u16_at(tail, at + 20).is_some_and(|comment| at + 22 + comment <= tail.len())
    })?;
    let mut found = Directory {
        start: 0,
        size: u32_at(tail, end + 12)? as u64,
        entries: u16_at(tail, end + 10)? as u64,
        said: u32_at(tail, end + 16)? as u64,
    };
    let mut ends = end;
    let locator = end.checked_sub(LOCATOR as usize).filter(|&at| u32_at(tail, at) == Some(END64_LOCATOR));
    if let Some(record) = locator.and_then(|at| at.checked_sub(RECORD64 as usize))
        && u32_at(tail, record) == Some(END64)
    {
        found.entries = u64_at(tail, record + 32)?;
        found.size = u64_at(tail, record + 40)?;
        found.said = u64_at(tail, record + 48)?;
        ends = record;
    }
    // Counted back from its end, not by the offset the record gives, which is wrong in a program
    // that unpacks itself: there the archive follows the program.
    found.start = (from + ends as u64).checked_sub(found.size)?;
    found.entries = found.entries.min(found.size / 46);
    Some(found)
}

/// The name of an entry, as text that cannot pretend to be another one.
fn name(raw: &[u8], extra: &[u8], utf8: bool) -> String {
    let name = match std::str::from_utf8(raw) {
        Ok(name) => name.to_string(),
        Err(_) if utf8 => String::from_utf8_lossy(raw).into_owned(),
        Err(_) => unicode_path(raw, extra).unwrap_or_else(|| {
            let high: Vec<char> = CP852.chars().collect();
            raw.iter().map(|&b| if b < 0x80 { b as char } else { high[b as usize - 0x80] }).collect()
        }),
    };
    let shown = name.chars().map(|c| match c {
        '\\' => '/',
        // "exe.\u{202E}gpj" reads as a picture.
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '\u{FFFD}',
        c if c.is_control() => '\u{FFFD}',
        c => c,
    });
    shown.collect()
}

/// Info-ZIP's field with the name in UTF-8, which counts while the name beside it is the one
/// it was made for.
fn unicode_path(raw: &[u8], mut extra: &[u8]) -> Option<String> {
    loop {
        let (id, size) = (u16_at(extra, 0)?, u16_at(extra, 2)?);
        let field = extra.get(4..4 + size)?;
        if id == 0x7075 && field.first() == Some(&1) && u32_at(field, 1) == Some(crc32fast::hash(raw)) {
            return String::from_utf8(field[5..].to_vec()).ok();
        }
        extra = &extra[4 + size..];
    }
}

/// The ZIP64 field: those of the size, the packed size and the place, in this order, that did
/// not fit in 32 bits.
fn large(mut extra: &[u8]) -> Option<&[u8]> {
    loop {
        let (id, size) = (u16_at(extra, 0)?, u16_at(extra, 2)?);
        let field = extra.get(4..4 + size)?;
        if id == 0x0001 {
            return Some(field);
        }
        extra = &extra[4 + size..];
    }
}

/// The files that `bytes`, the beginning of a directory, name.
struct Entries<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Entries<'_> {
    /// The entry that begins at `at`, a folder or not, and where the next one does.
    fn read(&self) -> Option<(Entry, usize)> {
        let (bytes, at) = (self.bytes, self.at);
        if u32_at(bytes, at)? != ENTRY {
            return None;
        }
        let names = at + 46;
        let extras = names + u16_at(bytes, at + 28)?;
        let ends = extras + u16_at(bytes, at + 30)?;
        let next = ends + u16_at(bytes, at + 32)?;
        if next > bytes.len() {
            return None;
        }
        let (raw, extra) = (&bytes[names..extras], &bytes[extras..ends]);
        let flags = u16_at(bytes, at + 8)?;
        let mut large = large(extra).unwrap_or_default();
        let mut number = |at| match u32_at(bytes, at)? {
            u32::MAX => {
                let number = u64_at(large, 0);
                large = large.get(8..).unwrap_or_default();
                Some(number.unwrap_or(u32::MAX as u64))
            }
            number => Some(number as u64),
        };
        let (size, packed, place) = (number(at + 24)?, number(at + 20)?, number(at + 42)?);
        let path = name(raw, extra, flags & (1 << 11) != 0);
        let cut = path.char_indices().rev().nth(LONGEST).map(|(at, _)| at);
        let entry = Entry {
            path: cut.map_or(path.clone(), |at| format!("…{}", &path[at..])),
            flags,
            method: u16_at(bytes, at + 10)?,
            crc: u32_at(bytes, at + 16)?,
            packed,
            size,
            at: place,
        };
        Some((entry, next))
    }
}

impl Iterator for Entries<'_> {
    type Item = Entry;

    fn next(&mut self) -> Option<Entry> {
        loop {
            let (entry, next) = self.read()?;
            self.at = next;
            // What the Finder adds for itself beside every file is none of them.
            if !entry.path.ends_with('/') && !entry.path.starts_with("__MACOSX/") {
                return Some(entry);
            }
        }
    }
}

/// What `bytes`, the beginning of a directory of `of`, name.
fn entries(bytes: &[u8], of: &Directory) -> Option<ArchiveList> {
    let mut list = ArchiveList { files: Vec::new(), count: 0, size: Some(0), locked: false };
    let mut all = Entries { bytes, at: 0 };
    for entry in &mut all {
        list.locked |= entry.flags & 1 != 0;
        list.count += 1;
        list.size = list.size.map(|all| all.saturating_add(entry.size));
        if list.files.len() < LISTED {
            let sealed = entry.sealed();
            list.files.push(ArchiveFile { path: entry.path, size: entry.size, sealed });
        }
    }
    let at = all.at;
    if at as u64 != of.size {
        // Not a directory at all, or one read only in part.
        if at == 0 {
            return None;
        }
        list.count = list.count.max(of.entries);
        list.size = None;
    }
    Some(list)
}

/// The directory of the archive of `size` bytes that `read` gives parts of, and its beginning.
async fn read_directory<F, R>(size: u64, read: F) -> Option<(Directory, Bytes)>
where
    F: Fn(ByteRange) -> R,
    R: Future<Output = Option<Bytes>>,
{
    let from = size.saturating_sub(TAIL);
    let tail = read(ByteRange { start: from, end: size.checked_sub(1)? }).await?;
    let found = directory(&tail, from)?;
    let wanted = found.size.min(DIRECTORY);
    let bytes = if wanted == 0 {
        Bytes::new()
    } else if found.start >= from {
        let start = (found.start - from) as usize;
        tail.slice(start..(start + wanted as usize).min(tail.len()))
    } else {
        read(ByteRange { start: found.start, end: found.start + wanted - 1 }).await?
    };
    Some((found, bytes))
}

/// What is in the archive of `size` bytes that `read` gives parts of. None when it is no ZIP,
/// or one that cannot be read.
pub async fn list<F, R>(size: u64, read: F) -> Option<ArchiveList>
where
    F: Fn(ByteRange) -> R,
    R: Future<Output = Option<Bytes>>,
{
    let (found, bytes) = read_directory(size, read).await?;
    if bytes.is_empty() {
        return Some(ArchiveList { files: Vec::new(), count: 0, size: Some(0), locked: false });
    }
    entries(&bytes, &found)
}

/// The file the list calls `path`, and the part of the archive with what it was packed into
/// (None for an empty one). None when there is no such file, or it is a sealed one.
///
/// Of two with one name it is the later one, as when the archive is unpacked.
pub async fn find<F, R>(size: u64, read: F, path: &str) -> Option<(Entry, Option<ByteRange>)>
where
    F: Fn(ByteRange) -> R,
    R: Future<Output = Option<Bytes>>,
{
    let (found, bytes) = read_directory(size, &read).await?;
    let entry = Entries { bytes: &bytes, at: 0 }.filter(|entry| entry.path == path).last()?;
    if entry.sealed() {
        return None;
    }
    let head = found.start.checked_sub(found.said)?.checked_add(entry.at)?;
    let names = head.checked_add(FILE_HEAD).filter(|&names| names <= found.start)?;
    let bytes = read(ByteRange { start: head, end: names - 1 }).await?;
    if u32_at(&bytes, 0)? != FILE {
        return None;
    }
    let start = names + (u16_at(&bytes, 26)? + u16_at(&bytes, 28)?) as u64;
    let end = start.checked_add(entry.packed).filter(|&end| end <= found.start)?;
    let part = (entry.packed > 0).then(|| ByteRange { start, end: end - 1 });
    Some((entry, part))
}

/// A file on its way out of an archive.
struct Unpacking {
    packed: ByteStream,
    /// Read, and not unpacked yet.
    input: Bytes,
    inflate: Option<Decompress>,
    crc: crc32fast::Hasher,
    left: u64,
    entry: Entry,
}

/// `entry` as it was before it was packed into `packed`.
///
/// What does not come to the size and the sum the directory has for it ends as an error before
/// its last piece: whoever downloads it is told so by the browser, and has no damaged file that
/// looks whole.
pub fn unpack(entry: Entry, packed: ByteStream) -> impl Stream<Item = io::Result<Bytes>> + Send {
    let state = Unpacking {
        packed,
        input: Bytes::new(),
        inflate: (entry.method == 8).then(|| Decompress::new(false)),
        crc: crc32fast::Hasher::new(),
        left: entry.size,
        entry,
    };
    futures_util::stream::try_unfold(state, |mut state| async move {
        let piece = state.piece().await?;
        Ok(piece.map(|piece| (piece, state)))
    })
}

impl Unpacking {
    /// The next piece, None after the last one.
    async fn piece(&mut self) -> io::Result<Option<Bytes>> {
        let damaged = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("a damaged archive: {what}"));
        let whole = |crc: &crc32fast::Hasher| match crc.clone().finalize() == self.entry.crc {
            true => Ok(()),
            false => Err(damaged("the sum of a file in it is another one")),
        };
        if self.left == 0 {
            return whole(&self.crc).map(|()| None);
        }
        loop {
            if self.input.is_empty() {
                let Some(input) = self.packed.next().await else {
                    return Err(damaged("a file in it ends too early"));
                };
                self.input = input?;
                continue;
            }
            let piece = match &mut self.inflate {
                None => self.input.split_to(self.input.len().min(PIECE)),
                Some(inflate) => {
                    let mut out = Vec::with_capacity(PIECE);
                    let before = inflate.total_in();
                    let status = inflate
                        .decompress_vec(&self.input, &mut out, FlushDecompress::None)
                        .map_err(|error| damaged(&error.to_string()))?;
                    let read = (inflate.total_in() - before) as usize;
                    self.input.advance(read);
                    let ended = status == Status::StreamEnd || (read == 0 && out.is_empty());
                    if ended && (out.len() as u64) < self.left {
                        return Err(damaged("a file in it is smaller than it says"));
                    }
                    Bytes::from(out)
                }
            };
            if piece.is_empty() {
                continue;
            }
            self.left = self
                .left
                .checked_sub(piece.len() as u64)
                .ok_or_else(|| damaged("a file in it is larger than it says"))?;
            self.crc.update(&piece);
            if self.left == 0 {
                whole(&self.crc)?;
            }
            return Ok(Some(piece));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use chrono::DateTime;

    use super::*;
    use crate::archiver::ZipWriter;

    /// The list of an archive, and the parts of it that were read.
    fn listed(archive: &[u8]) -> (Option<ArchiveList>, Vec<u64>) {
        let whole = Bytes::copy_from_slice(archive);
        let read = RefCell::new(Vec::new());
        let list = list(whole.len() as u64, |part| {
            read.borrow_mut().push(part.end + 1 - part.start);
            let part = whole.slice(part.start as usize..=part.end as usize);
            async move { Some(part) }
        });
        let list = futures_util::FutureExt::now_or_never(list).expect("nothing to wait for");
        (list, read.into_inner())
    }

    fn zip(files: impl IntoIterator<Item = (String, usize)>) -> Vec<u8> {
        let mut zip = ZipWriter::new(6);
        let mut out = Vec::new();
        for (name, size) in files {
            out.extend(zip.begin_file(&name, DateTime::UNIX_EPOCH, true, size as u64));
            out.extend(zip.write(&vec![7; size]).unwrap());
            out.extend(zip.end_entry().unwrap());
        }
        out.extend(zip.finish());
        out
    }

    /// A directory of one entry, as other programs write them.
    fn entry(name: &[u8], extra: &[u8], flags: u16, size: u32) -> Vec<u8> {
        let mut out = ENTRY.to_le_bytes().to_vec();
        out.extend([20, 0, 20, 0]);
        out.extend(flags.to_le_bytes());
        out.extend([0; 14]);
        out.extend(size.to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend((extra.len() as u16).to_le_bytes());
        out.extend([0; 14]);
        out.extend(name);
        out.extend(extra);
        out
    }

    fn ended(mut directory: Vec<u8>, entries: u16, comment: &str) -> Vec<u8> {
        let size = directory.len() as u32;
        directory.extend(END.to_le_bytes());
        directory.extend([0; 4]);
        directory.extend(entries.to_le_bytes());
        directory.extend(entries.to_le_bytes());
        directory.extend(size.to_le_bytes());
        directory.extend([0; 4]);
        directory.extend((comment.len() as u16).to_le_bytes());
        directory.extend(comment.as_bytes());
        directory
    }

    #[test]
    fn the_files_of_an_archive_and_their_sizes() {
        let archive = zip([("Zdjęcia/morze.jpg".to_string(), 300_000), ("opis.txt".to_string(), 12)]);
        let (list, read) = listed(&archive);
        let list = list.unwrap();
        let file = |path: &str, size| ArchiveFile { path: path.to_string(), size, sealed: false };
        assert_eq!(list.files, [file("Zdjęcia/morze.jpg", 300_000), file("opis.txt", 12)]);
        assert_eq!((list.count, list.size, list.locked), (2, Some(300_012), false));
        assert_eq!(read, [TAIL], "the end of it alone");

        // Behind the program that unpacks it, and with a comment at its end.
        let mut itself = vec![0x4d; 5000];
        itself.extend(ended(entry(b"a.txt", &[], 0, 5), 1, "PK\u{5}\u{6} made by hand"));
        assert_eq!(listed(&itself).0.unwrap().files, [file("a.txt", 5)]);
        assert_eq!(listed(&ended(Vec::new(), 0, "")).0.unwrap().count, 0);
    }

    #[test]
    fn a_large_archive_is_not_read_whole() {
        let many = |count: usize| {
            zip((0..count).map(|at| (format!("a folder with a name of some length/file number {at:06}.txt"), 1)))
        };
        let archive = many(3000);
        let (list, read) = listed(&archive);
        let list = list.unwrap();
        assert_eq!((list.files.len(), list.count, list.size), (LISTED, 3000, Some(3000)));
        assert_eq!(read.len(), 2, "its end, then its directory");

        // More entries than the old record can count, and a directory over the limit.
        let (list, read) = listed(&many(70_000));
        let list = list.unwrap();
        assert_eq!((list.files.len(), list.count, list.size), (LISTED, 70_000, None));
        assert_eq!(read, [TAIL, DIRECTORY]);
    }

    #[test]
    fn names_are_read_as_they_were_meant() {
        let named = |name: &[u8], extra: &[u8], flags| {
            let list = listed(&ended(entry(name, extra, flags, 1), 1, "")).0.unwrap();
            list.files.into_iter().map(|file| file.path).collect::<Vec<_>>()
        };
        assert_eq!(named("zażółć.txt".as_bytes(), &[], 1 << 11), ["zażółć.txt"]);
        // Windows Explorer and old programs: code page 852.
        assert_eq!(named(b"za\xbe\xa2\x88\x86.txt", &[], 0), ["zażółć.txt"]);
        // With the name in UTF-8 beside it, which another tool may have left behind.
        let beside = |of: &[u8]| {
            let mut field = vec![0x75, 0x70, 0, 0, 1];
            field.extend(crc32fast::hash(of).to_le_bytes());
            field.extend("łódź".as_bytes());
            field[2] = field.len() as u8 - 4;
            field
        };
        assert_eq!(named(b"l\xa2d\xab", &beside(b"l\xa2d\xab"), 0), ["łódź"]);
        assert_eq!(named(b"l\xa2d\xab", &beside(b"other"), 0), ["lódź"]);
        assert_eq!(named(b"folder\\file.txt", &[], 0), ["folder/file.txt"]);
        // Shown backwards it would be a picture.
        assert_eq!(named("a\u{202e}gpj.exe\n".as_bytes(), &[], 0), ["a\u{fffd}gpj.exe\u{fffd}"]);
        let long = named(format!("{}.txt", "ł".repeat(3000)).as_bytes(), &[], 0).remove(0);
        assert!(long.starts_with("…łł") && long.ends_with("ł.txt") && long.chars().count() < 1010, "{long}");
        assert!(named(b"__MACOSX/._a.txt", &[], 0).is_empty());
        assert!(named(b"folder/", &[], 0).is_empty());
    }

    #[test]
    fn sizes_over_4_gib_and_passwords() {
        let mut large = vec![1, 0, 8, 0];
        large.extend((7u64 << 32).to_le_bytes());
        let list = listed(&ended(entry(b"film.mkv", &large, 1, u32::MAX), 1, "")).0.unwrap();
        assert_eq!((list.size, list.locked, list.files[0].sealed), (Some(7 << 32), true, true));
    }

    /// One file of an archive, or why it did not come whole.
    fn taken(archive: &[u8], path: &str) -> Option<io::Result<Vec<u8>>> {
        let whole = Bytes::copy_from_slice(archive);
        let part = |part: ByteRange| whole.slice(part.start as usize..=part.end as usize);
        let read = |range| {
            let part = part(range);
            async move { Some(part) }
        };
        let found = futures_util::FutureExt::now_or_never(find(whole.len() as u64, read, path));
        let (entry, range) = found.expect("nothing to wait for")?;
        let packed = range.map(part).unwrap_or_default();
        // As the storage gives it: in pieces.
        let pieces: Vec<_> = packed.chunks(1000).map(|piece| Ok(Bytes::copy_from_slice(piece))).collect();
        let pieces = unpack(entry, futures_util::stream::iter(pieces).boxed()).collect::<Vec<_>>();
        let pieces = futures_util::FutureExt::now_or_never(pieces).expect("nothing to wait for");
        let mut out = Vec::new();
        for piece in pieces {
            match piece {
                Ok(piece) => out.extend(piece),
                Err(error) => return Some(Err(error)),
            }
        }
        Some(Ok(out))
    }

    #[test]
    fn one_file_is_taken_out() {
        let film: Vec<u8> = (0..700_000u32).map(|at| (at.wrapping_mul(at) >> 7) as u8).collect();
        let mut zip = ZipWriter::new(6);
        let mut archive = Vec::new();
        let files = [("Zdjęcia/film.mp4", &film[..]), ("a.bin", &film[..90_000]), ("empty", b"")];
        for (name, bytes) in files.into_iter().chain([("a.bin", &b"the later one"[..])]) {
            archive.extend(zip.begin_file(name, DateTime::UNIX_EPOCH, name.starts_with('a'), bytes.len() as u64));
            archive.extend(zip.write(bytes).unwrap());
            archive.extend(zip.end_entry().unwrap());
        }
        archive.extend(zip.finish());
        assert_eq!(taken(&archive, "Zdjęcia/film.mp4").unwrap().unwrap(), film);
        assert_eq!(taken(&archive, "empty").unwrap().unwrap(), b"");
        assert_eq!(taken(&archive, "a.bin").unwrap().unwrap(), b"the later one", "as when all is unpacked");
        assert!(taken(&archive, "Zdjęcia/").is_none() && taken(&archive, "film.mp4").is_none());

        // Behind the program that unpacks it: its places are counted from where it begins.
        let mut itself = vec![0x4d; 5000];
        itself.extend(&archive);
        assert_eq!(taken(&itself, "Zdjęcia/film.mp4").unwrap().unwrap(), film);

        // Not packed at all, as in a comic book.
        let mut comic = FILE.to_le_bytes().to_vec();
        comic.extend([0; 22]);
        comic.extend([5, 0, 0, 0]);
        comic.extend(b"1.jpg");
        comic.extend(&film);
        let place = comic.len() as u32;
        let mut page = entry(b"1.jpg", &[], 0, film.len() as u32);
        page[16..20].copy_from_slice(&crc32fast::hash(&film).to_le_bytes());
        page[20..24].copy_from_slice(&(film.len() as u32).to_le_bytes());
        let mut end = ended(page, 1, "");
        let said = end.len() - 6;
        end[said..said + 4].copy_from_slice(&place.to_le_bytes());
        comic.extend(end);
        assert_eq!(taken(&comic, "1.jpg").unwrap().unwrap(), film);
    }

    /// The browser says that a download failed only when it does not come to its end.
    #[test]
    fn a_file_that_is_not_what_the_archive_says_does_not_come_whole() {
        let archive = zip([("b.txt".to_string(), 200_000)]);
        assert_eq!(taken(&archive, "b.txt").unwrap().unwrap(), vec![7; 200_000]);
        let directory = u32_at(&archive, archive.len() - 6).unwrap() as usize;
        assert_eq!(u32_at(&archive, directory), Some(ENTRY));
        // It is said to be shorter, longer, and to have another sum.
        for (at, value) in [(24, 100_000u32), (24, 300_000), (16, 12345)] {
            let mut lies = archive.clone();
            lies[directory + at..directory + at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(taken(&lies, "b.txt").unwrap().is_err(), "{at} {value}");
        }
        // It is somewhere else, or its bytes go past the end.
        for (at, value) in [(42, 7u32), (42, u32::MAX), (20, 1 << 30)] {
            let mut lies = archive.clone();
            lies[directory + at..directory + at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(taken(&lies, "b.txt").is_none(), "{at} {value}");
        }
        // With a password, and packed by a method of its own.
        for (at, value) in [(8, 1), (10, 14)] {
            let mut sealed = archive.clone();
            sealed[directory + at] |= value;
            assert!(taken(&sealed, "b.txt").is_none());
            assert!(listed(&sealed).0.unwrap().files[0].sealed);
        }
    }

    /// Any bytes at all: a list or none, and no more than that.
    #[test]
    fn broken_archives_do_no_harm() {
        let archive = zip([("a/b.txt".to_string(), 40), ("c.txt".to_string(), 3)]);
        for end in 0..archive.len() {
            let _ = listed(&archive[..end]);
        }
        for at in 0..archive.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut broken = archive.clone();
                broken[at] = value;
                let _ = listed(&broken);
                if let Some(Ok(file)) = taken(&broken, "a/b.txt") {
                    assert_eq!(file, [7; 40], "{at} {value}: damaged, and nobody was told");
                }
            }
        }
        assert_eq!(listed(b"").0, None);
        assert_eq!(listed(&[0; 5000]).0, None);
    }

    #[test]
    fn documents_are_no_archives() {
        assert!(is_archive("application/octet-stream", ".ZIP"));
        assert!(is_archive("application/zip; charset=x", ""));
        assert!(!is_archive("application/zip", "docx"));
        assert!(!is_archive("text/plain", ""));
    }
}
