//! Not upstream, whose page of an archive says no more than its size: what is in a ZIP.
//!
//! The list comes from the archive's directory, which stands at its end: some kilobytes of a
//! file of gigabytes, and nothing is unpacked. It is the word of whoever made the archive. The
//! page shows it as text and opens nothing by it, so a wrong size or a name like
//! `../../etc/passwd` is no more than that; what has to be bounded is how much of it is read
//! and shown.

use std::future::Future;

use bytes::Bytes;
use serde::Serialize;

use crate::storage::ByteRange;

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
}

/// The last record of the archive, found in its last bytes, which begin at `from`.
fn directory(tail: &[u8], from: u64) -> Option<Directory> {
    let end = (0..=tail.len().checked_sub(22)?).rev().find(|&at| {
        // A comment can hold anything, also this signature; the real one ends within the file.
        u32_at(tail, at) == Some(END) && u16_at(tail, at + 20).is_some_and(|comment| at + 22 + comment <= tail.len())
    })?;
    let mut found =
        Directory { start: 0, size: u32_at(tail, end + 12)? as u64, entries: u16_at(tail, end + 10)? as u64 };
    let mut ends = end;
    let locator = end.checked_sub(LOCATOR as usize).filter(|&at| u32_at(tail, at) == Some(END64_LOCATOR));
    if let Some(record) = locator.and_then(|at| at.checked_sub(RECORD64 as usize))
        && u32_at(tail, record) == Some(END64)
    {
        found.entries = u64_at(tail, record + 32)?;
        found.size = u64_at(tail, record + 40)?;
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

/// The size in the ZIP64 field, first of those that did not fit in 32 bits.
fn large_size(mut extra: &[u8]) -> Option<u64> {
    loop {
        let (id, size) = (u16_at(extra, 0)?, u16_at(extra, 2)?);
        let field = extra.get(4..4 + size)?;
        if id == 0x0001 {
            return u64_at(field, 0);
        }
        extra = &extra[4 + size..];
    }
}

/// What `bytes`, the beginning of a directory of `of`, name.
fn entries(bytes: &[u8], of: &Directory) -> Option<ArchiveList> {
    let mut list = ArchiveList { files: Vec::new(), count: 0, size: Some(0), locked: false };
    let mut at = 0;
    while u32_at(bytes, at) == Some(ENTRY) {
        let lengths = (u16_at(bytes, at + 28), u16_at(bytes, at + 30), u16_at(bytes, at + 32));
        let (Some(name_length), Some(extra_length), Some(comment)) = lengths else { break };
        let names = at + 46;
        let next = names + name_length + extra_length + comment;
        if next > bytes.len() {
            break;
        }
        let flags = u16_at(bytes, at + 8)?;
        let raw = &bytes[names..names + name_length];
        let extra = &bytes[names + name_length..names + name_length + extra_length];
        let size = match u32_at(bytes, at + 24)? {
            u32::MAX => large_size(extra).unwrap_or(u32::MAX as u64),
            size => size as u64,
        };
        at = next;
        let path = name(raw, extra, flags & (1 << 11) != 0);
        // What the Finder adds for itself beside every file is none of them.
        if path.ends_with('/') || path.starts_with("__MACOSX/") {
            continue;
        }
        list.locked |= flags & 1 != 0;
        list.count += 1;
        list.size = list.size.map(|all| all.saturating_add(size));
        if list.files.len() < LISTED {
            let cut = path.char_indices().rev().nth(LONGEST).map(|(at, _)| at);
            let path = cut.map_or(path.clone(), |at| format!("…{}", &path[at..]));
            list.files.push(ArchiveFile { path, size });
        }
    }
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

/// What is in the archive of `size` bytes that `read` gives parts of. None when it is no ZIP,
/// or one that cannot be read.
pub async fn list<F, R>(size: u64, read: F) -> Option<ArchiveList>
where
    F: Fn(ByteRange) -> R,
    R: Future<Output = Option<Bytes>>,
{
    let from = size.saturating_sub(TAIL);
    let tail = read(ByteRange { start: from, end: size.checked_sub(1)? }).await?;
    let found = directory(&tail, from)?;
    let wanted = found.size.min(DIRECTORY);
    if wanted == 0 {
        return Some(ArchiveList { files: Vec::new(), count: 0, size: Some(0), locked: false });
    }
    let bytes = if found.start >= from {
        let start = (found.start - from) as usize;
        tail.slice(start..(start + wanted as usize).min(tail.len()))
    } else {
        read(ByteRange { start: found.start, end: found.start + wanted - 1 }).await?
    };
    entries(&bytes, &found)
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
        let file = |path: &str, size| ArchiveFile { path: path.to_string(), size };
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
        assert_eq!((list.size, list.locked), (Some(7 << 32), true));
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
