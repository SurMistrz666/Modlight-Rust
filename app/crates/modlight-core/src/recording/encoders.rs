//! Not upstream, which installs one ffmpeg for Windows with every encoder in it. Here the
//! ffmpeg is whichever the Mac has: the one the Components window installs was built without
//! libxvid, and Homebrew's without that, libvorbis and libwebp. "MPEG-4 / Xvid" was on the
//! lists of the recorder and the converter and never worked; a WebM with sound failed as well.
//!
//! What this ffmpeg lacks is written with what it has, where the file stays the kind that was
//! asked for: MPEG-4 by ffmpeg's own encoder, marked as Xvid's in an AVI, and Opus for Vorbis,
//! or MP3 in an AVI, which holds no Opus. For WebP there is no other encoder; ffmpeg says so.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// The names of the encoders this ffmpeg was built with. It is asked once.
pub fn encoders(ffmpeg: &Path) -> Option<Arc<HashSet<String>>> {
    type Mark = (PathBuf, Option<SystemTime>, u64);
    static KNOWN: Mutex<Vec<(Mark, Arc<HashSet<String>>)>> = Mutex::new(Vec::new());
    let file = std::fs::metadata(ffmpeg).ok()?;
    let mark = (ffmpeg.to_path_buf(), file.modified().ok(), file.len());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, names)) = known.iter().find(|(of, _)| *of == mark) {
        return Some(names.clone());
    }
    let names = listed(&super::ffmpeg::answer(
        ffmpeg,
        &["-hide_banner", "-encoders"],
    )?);
    if names.is_empty() {
        return None;
    }
    let names = Arc::new(names);
    known.retain(|(of, _)| of.0 != mark.0);
    known.push((mark, names.clone()));
    Some(names)
}

/// The second word of the lines below the legend: " V....D libx264    libx264 H.264 ...".
fn listed(text: &str) -> HashSet<String> {
    text.lines()
        .skip_while(|line| !line.trim_start().starts_with("---"))
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(str::to_string)
        .collect()
}

/// The arguments as this ffmpeg can carry them out.
pub fn for_this_one(ffmpeg: &Path, args: &[String]) -> Vec<String> {
    // Nothing is asked for the encoders every build has.
    if !args.iter().any(|a| a == "libxvid" || a == "libvorbis") {
        return args.to_vec();
    }
    match encoders(ffmpeg) {
        Some(has) => replaced(args, &has),
        None => args.to_vec(),
    }
}

fn replaced(args: &[String], has: &HashSet<String>) -> Vec<String> {
    let instead = |lacking: &str, other: &str| !has.contains(lacking) && has.contains(other);
    let names_encoder = |option: &str| {
        let options = ["-c", "-vcodec", "-acodec"];
        options.iter().any(|o| option.starts_with(o))
    };
    let avi = args
        .last()
        .is_some_and(|output| output.to_ascii_lowercase().ends_with(".avi"));
    let mpeg4 = instead("libxvid", "mpeg4");
    let sound = if avi { "libmp3lame" } else { "libopus" };
    // Its quality may stand before its name, in commands of one's own.
    let no_vorbis = instead("libvorbis", sound)
        && args
            .windows(2)
            .any(|pair| names_encoder(&pair[0]) && pair[1] == "libvorbis");
    let mut out: Vec<String> = Vec::with_capacity(args.len() + 2);
    for (i, arg) in args.iter().enumerate() {
        let option = i.checked_sub(1).map_or("", |i| args[i].as_str());
        match arg.as_str() {
            "libxvid" if mpeg4 && names_encoder(option) => {
                out.push("mpeg4".into());
                if avi {
                    // Without its mark some players do not know what it is. Other files say
                    // it in a way of their own, and an MP4 refuses the mark.
                    out.extend(["-vtag", "xvid"].map(String::from));
                }
            }
            "libvorbis" if no_vorbis && names_encoder(option) => out.push(sound.into()),
            "-q:a" | "-qscale:a" | "-aq" if no_vorbis => out.push("-b:a".into()),
            quality if no_vorbis && matches!(option, "-q:a" | "-qscale:a" | "-aq") => {
                out.push(format!("{}k", bitrate_of(quality)));
            }
            _ => out.push(arg.clone()),
        }
    }
    out
}

/// What Vorbis takes for a quality, nominally, in kbit/s: Opus wants a bitrate, and takes
/// no more than 256 for one channel. (MP3 has a quality, which counts the other way.)
fn bitrate_of(quality: &str) -> u32 {
    const NOMINAL: [u32; 11] = [64, 80, 96, 112, 128, 160, 192, 224, 256, 256, 256];
    let quality = quality.parse::<f64>().unwrap_or(3.0).clamp(0.0, 10.0);
    NOMINAL[quality.round() as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Encoders:\n V..... = Video\n A..... = Audio\n .....D = Supports direct rendering method 1\n ------\n V....D libx264              libx264 H.264 / AVC (codec h264)\n V.S..D mpeg4                MPEG-4 part 2\n A....D libopus              libopus Opus (codec opus)\n A....D libmp3lame           libmp3lame MP3 (codec mp3)\n";

    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn what_is_listed() {
        let names = listed(LIST);
        assert_eq!(names.len(), 4);
        assert!(names.contains("libx264") && names.contains("mpeg4") && names.contains("libopus"));
        assert!(listed("ffmpeg: command not found").is_empty());
    }

    /// What Homebrew's ffmpeg 9 lacks.
    #[test]
    fn what_is_missing_is_written_by_another() {
        let has = listed(LIST);
        let avi = args("-i a.mp4 -c:v libxvid -q:v 5 -c:a libmp3lame -q:a 4 -y a.avi");
        assert_eq!(
            replaced(&avi, &has).join(" "),
            "-i a.mp4 -c:v mpeg4 -vtag xvid -q:v 5 -c:a libmp3lame -q:a 4 -y a.avi"
        );
        let webm = args("-i a.mp4 -c:v libvpx-vp9 -c:a libvorbis -q:a 3 -y a.webm");
        assert_eq!(
            replaced(&webm, &has).join(" "),
            "-i a.mp4 -c:v libvpx-vp9 -c:a libopus -b:a 112k -y a.webm"
        );
        let recorded = args("-c:a libvorbis -qscale:a 10 -y a.ogg");
        assert_eq!(
            replaced(&recorded, &has).join(" "),
            "-c:a libopus -b:a 256k -y a.ogg"
        );
        // "Tag xvid incompatible with output codec id" was all that came of an MP4.
        let mp4 = args("-i a.mov -c:v libxvid -q:v 5 -y a.mp4");
        assert_eq!(
            replaced(&mp4, &has).join(" "),
            "-i a.mov -c:v mpeg4 -q:v 5 -y a.mp4"
        );
        // Opus has no quality to be told ("Quality-based encoding not supported").
        let quality_first = args("-i a.mov -q:a 5 -acodec libvorbis -y a.ogg");
        assert_eq!(
            replaced(&quality_first, &has).join(" "),
            "-i a.mov -b:a 160k -acodec libopus -y a.ogg"
        );
        // An AVI refuses Opus.
        let avi = args("-c:v libxvid -c:a libvorbis -qscale:a 3 -y A.AVI");
        assert_eq!(
            replaced(&avi, &has).join(" "),
            "-c:v mpeg4 -vtag xvid -c:a libmp3lame -b:a 112k -y A.AVI"
        );
        // A file of that name is not an encoder.
        let file = args("-i libxvid -c:v libx264 -y libvorbis");
        assert_eq!(replaced(&file, &has), file);
    }

    #[test]
    fn an_ffmpeg_with_everything_gets_what_was_asked_for() {
        let mut has = listed(LIST);
        has.extend(["libxvid", "libvorbis"].map(String::from));
        let all = args("-c:v libxvid -q:v 5 -c:a libvorbis -q:a 3");
        assert_eq!(replaced(&all, &has), all);
        // Nothing to write it with instead: ffmpeg says what is wrong.
        let none = HashSet::from(["libx264".to_string()]);
        assert_eq!(replaced(&all, &none), all);
    }
}
