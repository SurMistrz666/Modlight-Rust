//! Recordings nobody finished: the app, or the whole computer, went down while one was
//! being made. (Not upstream.)
//!
//! What had been recorded is on the disk and plays ([`super::args`]), but nobody was told
//! where: under the name it was to have, in two files after a pause, and as no player and
//! no editor likes it best. So a note lies in the profile for as long as a recording is on
//! its way into the history, and the next start of the app follows the ones it finds.

use std::fs::{File, TryLockError};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::ffmpeg::put_in_order;
use super::mp4::layout;
use super::session::{
    append_to_file_name, concat_path, has_index_of_its_own, join_parts, plays, set_aside, temp_path,
};

/// The folder of the notes in the profile.
pub const FOLDER: &str = "Recordings";

/// How long a file that is still being written is waited for. After that it is another
/// matter, and is looked at again later.
const PATIENCE: Duration = Duration::from_secs(60);

/// What a note says.
#[derive(Debug, Serialize, Deserialize)]
struct Note {
    /// The file being recorded.
    path: PathBuf,
    /// What a second pass makes of it, if there is one.
    second_pass: Option<PathBuf>,
}

/// What became of the recording a note names.
#[derive(Debug)]
enum Found {
    /// It can be played, in this one file.
    File(PathBuf),
    Nothing,
    /// It cannot be told yet: the note stays.
    Later,
}

/// Notes down that `path` is being recorded; the note, which [`forget`] takes back.
pub fn note(folder: &Path, path: &Path, second_pass: Option<&Path>) -> Option<PathBuf> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let note = folder.join(format!("{}.json", now.as_millis()));
    let content = Note {
        path: path.to_path_buf(),
        second_pass: second_pass.map(Path::to_path_buf),
    };
    let bytes = serde_json::to_vec(&content).ok()?;
    match crate::config::write_atomically(&note, &bytes) {
        Ok(()) => Some(note),
        Err(error) => {
            // The recording is worth more than its note.
            log::warn!("{}: {error}", note.display());
            None
        }
    }
}

/// Holds a note for as long as the file is open: whoever does is at work on its recording. A
/// second Modlight (`-multi`) has the same profile, and took the recording of the first for
/// one left behind. `None`: somebody else holds it. On a disk that knows no locks nobody can
/// tell, and everybody gets it.
pub(super) fn hold(note: &Path) -> std::io::Result<Option<File>> {
    let file = File::options().read(true).write(true).open(note)?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(None),
        Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(file)),
    }
}

/// The recording is where it belongs, or there is none.
pub fn forget(note: &Path) {
    if let Err(error) = std::fs::remove_file(note) {
        log::warn!("{}: {error}", note.display());
    }
}

/// The notes the last run of the app left behind, and those of recordings being made.
pub fn left_behind(folder: &Path) -> Vec<PathBuf> {
    let mut notes: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    notes.sort();
    notes
}

/// Follows notes: the recordings that can be played, each in one file and in order. Takes
/// as long as copying them does. A note is gone once it was followed; it stays while its
/// recording is still being made, is written to, or lies on a drive that is not there.
pub fn recover(ffmpeg: Option<&Path>, notes: &[PathBuf]) -> Vec<PathBuf> {
    recover_within(ffmpeg, notes, PATIENCE)
}

fn recover_within(ffmpeg: Option<&Path>, notes: &[PathBuf], patience: Duration) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for note in notes {
        let mut held = match hold(note) {
            Ok(Some(held)) => held,
            Ok(None) => continue,
            Err(error) => {
                log::warn!("{}: {error}", note.display());
                continue;
            }
        };
        let mut bytes = Vec::new();
        let content = held
            .read_to_end(&mut bytes)
            .ok()
            .and_then(|_| serde_json::from_slice::<Note>(&bytes).ok());
        if let Some(content) = content {
            match bring_in(ffmpeg, &content, patience) {
                Found::File(path) => found.push(path),
                Found::Nothing => log::warn!("Nothing left of {}", content.path.display()),
                Found::Later => {
                    log::info!("{} is looked at again later", content.path.display());
                    continue;
                }
            }
        }
        forget(note);
    }
    found
}

/// What a recording leaves behind says how far it had got: a part before a pause (`-concat`)
/// is there until it is joined with the next one; a first pass lies aside (`-temp`) while a
/// second one is written under its name; under the other names there is one of each. The
/// best that plays is kept, and nothing is deleted before that is known.
fn bring_in(ffmpeg: Option<&Path>, note: &Note, patience: Duration) -> Found {
    let path = note.path.as_path();
    if !path.parent().is_some_and(Path::is_dir) {
        // On a drive that is not there, or not yet.
        return Found::Later;
    }
    let (first, scratch) = (&concat_path(path), &temp_path(path));
    let same_name = note.second_pass.as_deref() == Some(path);
    let second_pass = note.second_pass.as_deref().filter(|_| !same_name);
    let files = [Some(path), Some(first), Some(scratch), second_pass];
    if !is_left_alone(&files, patience) {
        return Found::Later;
    }
    let recorded_at = changed(path);

    if first.exists() {
        // A part before a pause, and perhaps one after it.
        let rest = path.exists() && plays(path);
        let joined = rest && ffmpeg.is_some_and(|f| join_parts(f, first, path, scratch).is_ok());
        if !joined {
            // Both stay, as when parts cannot be joined at the end of a recording.
            if rest && set_aside(path, &append_to_file_name(path, "-part2")) == path {
                return Found::Later;
            }
            if let Err(error) = std::fs::rename(first, path) {
                log::warn!("{}: {error}", first.display());
                return Found::Later;
            }
        }
    } else if scratch.exists() {
        // Under the recording's own name there may be half of the second pass.
        let sound = match same_name {
            true => is_finished(path).unwrap_or(false),
            false => plays(path),
        };
        if !sound
            && plays(scratch)
            && let Err(error) = std::fs::rename(scratch, path)
        {
            log::warn!("{}: {error}", scratch.display());
            return Found::Later;
        }
    }

    let recording = plays(path);
    // A file older than the recording was not made of it.
    let second_pass = second_pass.filter(|f| f.exists() && changed(f) >= recorded_at);
    if let Some(second) = second_pass {
        // The ffmpeg of a second pass reads a file, and gets to its end without the app: then
        // the first one goes, as it does after a recording.
        if is_finished(second).unwrap_or(false) || (!recording && plays(second)) {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(scratch);
            return Found::File(second.to_path_buf());
        }
        if recording {
            // Half of a GIF, while the whole recording is there.
            let _ = std::fs::remove_file(second);
        }
    }
    if !recording {
        return Found::Nothing;
    }
    let _ = std::fs::remove_file(scratch);
    if has_index_of_its_own(path)
        && !layout(path).is_ok_and(|layout| layout.is_in_order())
        && let Some(ffmpeg) = ffmpeg
        && let Err(reason) = put_in_order(ffmpeg, path, scratch)
    {
        log::warn!("{} stays as it is: {reason}", path.display());
    }
    Found::File(path.to_path_buf())
}

fn changed(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Whether ffmpeg got to the end of a file, by what it writes last: the index of an MP4, the
/// trailer of a GIF or an APNG, and the length that the others have at their beginning.
fn is_finished(path: &Path) -> std::io::Result<bool> {
    let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut ends_with = |trailer: &[u8]| -> std::io::Result<bool> {
        let Some(at) = length.checked_sub(trailer.len() as u64) else {
            return Ok(false);
        };
        let mut last = vec![0; trailer.len()];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut last)?;
        Ok(last == trailer)
    };
    match extension.to_str().unwrap_or_default() {
        "mp4" | "m4a" => super::mp4::is_finished(path),
        // The end of the last picture, and that of the file.
        "gif" => ends_with(&[0x00, 0x3b]),
        "apng" => ends_with(b"IEND\xae\x42\x60\x82"),
        "webp" | "avi" => {
            // A large AVI is several of these, one behind the other.
            let mut at = 0u64;
            while at < length {
                let mut head = [0u8; 8];
                file.seek(SeekFrom::Start(at))?;
                if file.read_exact(&mut head).is_err() || &head[..4] != b"RIFF" {
                    return Ok(false);
                }
                at += 8 + u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
            }
            Ok(length > 8 && at == length)
        }
        "webm" => {
            let mut head = Vec::new();
            file.take(128).read_to_end(&mut head)?;
            let segment = head
                .windows(12)
                .find(|w| w[..4] == [0x18, 0x53, 0x80, 0x67]);
            Ok(segment.is_some_and(|w| w[4] == 1 && w[5..] != [0xff; 7]))
        }
        _ => Ok(false),
    }
}

/// With only the app gone, its ffmpeg sees the end of the frames and finishes the file by
/// itself: it is left to it, for as long as `patience`. Whether nobody writes any more. That
/// a file does not grow says little: ffmpeg keeps up to 256 KB to itself, a minute and more
/// of a screen on which nothing moves.
fn is_left_alone(files: &[Option<&Path>], patience: Duration) -> bool {
    const QUIET: Duration = Duration::from_secs(2);
    let look = || -> Vec<Option<(u64, SystemTime)>> {
        files
            .iter()
            .map(|file| {
                let file = std::fs::metadata((*file)?).ok()?;
                Some((file.len(), file.modified().ok()?))
            })
            .collect()
    };
    let there: Vec<&Path> = files.iter().flatten().copied().collect();
    let is_open = || crate::watch::is_any_written(&there);
    let from = Instant::now();
    let mut seen = look();
    // Nothing was written for a while already: the computer has been started since.
    let old = |file: &Option<(u64, SystemTime)>| {
        file.is_none_or(|(_, at)| at.elapsed().is_ok_and(|age| age > 5 * QUIET))
    };
    if seen.iter().all(old) && !is_open() {
        return true;
    }
    let mut since = Instant::now();
    while since.elapsed() < QUIET {
        if from.elapsed() >= patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
        let now = look();
        if now != seen || is_open() {
            seen = now;
            since = Instant::now();
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_lies_there_until_it_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        assert_eq!(left_behind(&folder), Vec::<PathBuf>::new());
        let video = dir.path().join("clip.webm");
        let first = note(&folder, &video, None).unwrap();
        assert_eq!(left_behind(&folder), std::slice::from_ref(&first));
        forget(&first);
        assert_eq!(left_behind(&folder), Vec::<PathBuf>::new());
    }

    /// A note of a recording that never began, one nobody can read, and one of a file
    /// that needs nothing done to it.
    #[test]
    fn only_what_plays_is_brought_in() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let video = dir.path().join("clip.webm");
        note(&folder, &dir.path().join("never.mp4"), None).unwrap();
        std::fs::write(folder.join("1.json"), b"{").unwrap();
        assert_eq!(recover(None, &left_behind(&folder)), Vec::<PathBuf>::new());
        assert_eq!(left_behind(&folder), Vec::<PathBuf>::new());
        std::fs::write(&video, vec![7; 5000]).unwrap();
        note(&folder, &video, None).unwrap();
        assert_eq!(
            recover(None, &left_behind(&folder)),
            std::slice::from_ref(&video)
        );
        assert_eq!(std::fs::read(&video).unwrap().len(), 5000);
    }

    /// A GIF that was being made of a finished first pass: half of it goes, and the
    /// recording stays. With the first pass gone the GIF had been finished.
    #[test]
    fn half_a_second_pass_gives_way_to_the_recording() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let (first, gif) = (dir.path().join("clip.webm"), dir.path().join("clip.gif"));
        std::fs::write(&first, vec![1; 3000]).unwrap();
        std::fs::write(&gif, vec![2; 2000]).unwrap();
        note(&folder, &first, Some(&gif)).unwrap();
        assert_eq!(
            recover(None, &left_behind(&folder)),
            std::slice::from_ref(&first)
        );
        assert!(!gif.exists());
        std::fs::remove_file(&first).unwrap();
        std::fs::write(&gif, vec![2; 2000]).unwrap();
        note(&folder, &first, Some(&gif)).unwrap();
        assert_eq!(
            recover(None, &left_behind(&folder)),
            std::slice::from_ref(&gif)
        );
    }

    fn boxed(name: &[u8; 4], content: usize) -> Vec<u8> {
        let mut bytes = ((content + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(name);
        bytes.resize(content + 8, 0);
        bytes
    }

    /// An MP4 as it is looked at here, and what there is of one before its index is written.
    fn mp4(pictures: usize) -> Vec<u8> {
        [
            boxed(b"ftyp", 24),
            boxed(b"moov", 90),
            boxed(b"mdat", pictures),
        ]
        .concat()
    }
    fn half_an_mp4() -> Vec<u8> {
        [boxed(b"ftyp", 24), boxed(b"free", 0), boxed(b"mdat", 700)].concat()
    }

    /// Writes files that look as if the computer had been started since.
    fn put(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        let before = SystemTime::now() - Duration::from_secs(3600);
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(before).unwrap();
    }

    /// The power goes during a second pass that has the name of the first (an MP4, and a name
    /// pattern without a random part): the whole recording lies aside, and half of the new
    /// file under its name. The recording was deleted first of all, and then nothing played.
    #[test]
    fn a_first_pass_that_lay_aside_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let (path, aside) = (
            dir.path().join("clip.mp4"),
            dir.path().join("clip-temp.mp4"),
        );
        for (under_its_name, kept) in [
            (Some(half_an_mp4()), mp4(3000)),
            // It had not begun yet, and it had got to its end.
            (None, mp4(3000)),
            (Some(mp4(400)), mp4(400)),
        ] {
            let _ = std::fs::remove_file(&path);
            if let Some(bytes) = under_its_name {
                put(&path, &bytes);
            }
            put(&aside, &mp4(3000));
            note(&folder, &path, Some(&path)).unwrap();
            let found = recover(None, &left_behind(&folder));
            assert_eq!(found, std::slice::from_ref(&path));
            assert!(std::fs::read(&path).unwrap() == kept);
            assert!(!aside.exists());
        }
        // Without a second pass it is half of a copy of what is there.
        put(&path, &mp4(400));
        put(&aside, &half_an_mp4());
        note(&folder, &path, None).unwrap();
        assert_eq!(
            recover(None, &left_behind(&folder)),
            std::slice::from_ref(&path)
        );
        assert!(std::fs::read(&path).unwrap() == mp4(400) && !aside.exists());
    }

    /// The app is closed over a second pass, whose ffmpeg gets to the end without it: that
    /// file is the recording. It was deleted as half of one, whatever was in it.
    #[test]
    fn a_second_pass_that_got_to_its_end_is_kept() {
        let riff = |size: u32| [b"RIFF".as_slice(), &size.to_le_bytes(), &[5; 2000]].concat();
        let webm = |size: [u8; 8]| {
            let head = [0x1a, 0x45, 0xdf, 0xa3, 0x84, 0x42, 0x86, 0x81, 1];
            [&head[..], &[0x18, 0x53, 0x80, 0x67], &size, &[5; 2000]].concat()
        };
        let ends = |end: &[u8]| [&[5; 2000], end].concat();
        let (gif, png) = (ends(&[0, 0x3b]), ends(b"IEND\xae\x42\x60\x82"));
        let unknown = [1, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        let cases = [
            ("gif", gif, ends(&[5, 0x3b])),
            ("apng", png, ends(b"IDAT")),
            ("webp", riff(2000), riff(0)),
            ("avi", [riff(2000), riff(2000)].concat(), riff(u32::MAX)),
            ("webm", webm([1, 0, 0, 0, 0, 0, 7, 0xd0]), webm(unknown)),
            ("mp4", mp4(900), half_an_mp4()),
        ];
        // At once: each waits to see whether its file is still being written.
        std::thread::scope(|scope| {
            for (extension, whole, half) in &cases {
                for (finished, written) in [(false, half), (true, whole)] {
                    scope.spawn(move || {
                        let dir = tempfile::tempdir().unwrap();
                        let folder = dir.path().join(FOLDER);
                        let first = dir.path().join("first.mp4");
                        let second = dir.path().join(format!("second.{extension}"));
                        put(&first, &mp4(3000));
                        put(&second, written);
                        note(&folder, &first, Some(&second)).unwrap();
                        let found = recover(None, &left_behind(&folder));
                        let (kept, gone) = match finished {
                            true => (&second, &first),
                            false => (&first, &second),
                        };
                        let only = std::slice::from_ref(kept);
                        assert_eq!(found, only, "{extension}, finished: {finished}");
                        assert!(kept.exists() && !gone.exists(), "{extension}");
                    });
                }
            }
        });
    }

    /// Under the name of the second pass there is a file from before the recording's end:
    /// somebody else's, which is neither the recording nor to be deleted.
    #[test]
    fn a_file_that_was_there_before_is_nobodys_second_pass() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let (first, other) = (dir.path().join("clip.mp4"), dir.path().join("clip.gif"));
        std::fs::write(&first, mp4(3000)).unwrap();
        put(&other, &[&[5; 2000][..], &[0, 0x3b]].concat());
        note(&folder, &first, Some(&other)).unwrap();
        assert_eq!(recover(None, &left_behind(&folder)), [first]);
        assert!(other.exists());
    }

    /// The drive with the recording is not there yet when the app starts with the computer:
    /// its note waits. It was taken for a recording there is nothing left of, and forgotten.
    #[test]
    fn a_note_waits_for_its_drive() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let drive = dir.path().join("drive");
        let video = drive.join("clip.webm");
        let note = note(&folder, &video, None).unwrap();
        assert_eq!(recover(None, &left_behind(&folder)), Vec::<PathBuf>::new());
        assert_eq!(left_behind(&folder), [note]);
        std::fs::create_dir(&drive).unwrap();
        put(&video, &[7; 5000]);
        assert_eq!(recover(None, &left_behind(&folder)), [video]);
        assert_eq!(left_behind(&folder), Vec::<PathBuf>::new());
    }

    /// The app crashed over a microphone, whose ffmpeg never ends: the file it writes is not
    /// touched, however long nothing has come out of it. It was replaced under its hands,
    /// and what was recorded from then on had no name any more.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_file_that_is_still_written_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let sound = dir.path().join("clip.m4a");
        let half = [mp4(3000), boxed(b"moof", 40), vec![0; 30]].concat();
        put(&sound, &half);
        let written = File::options().append(true).open(&sound).unwrap();
        let note = note(&folder, &sound, None).unwrap();
        let soon = Duration::from_millis(300);
        let found = recover_within(None, &left_behind(&folder), soon);
        assert_eq!(found, Vec::<PathBuf>::new());
        assert!(std::fs::read(&sound).unwrap() == half);
        assert_eq!(left_behind(&folder), [note]);
        drop(written);
        let found = recover_within(None, &left_behind(&folder), soon);
        assert_eq!(found, [sound]);
    }

    /// Whoever holds a note is still at its recording: another Modlight does not follow it.
    #[test]
    fn a_note_somebody_holds_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let video = dir.path().join("clip.webm");
        put(&video, &[7; 5000]);
        let note = note(&folder, &video, None).unwrap();
        let held = hold(&note).unwrap().expect("nobody has it yet");
        assert!(hold(&note).unwrap().is_none());
        assert_eq!(recover(None, &left_behind(&folder)), Vec::<PathBuf>::new());
        assert_eq!(left_behind(&folder), [note]);
        drop(held);
        assert_eq!(recover(None, &left_behind(&folder)), [video]);
    }
}
