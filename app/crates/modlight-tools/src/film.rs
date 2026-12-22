//! What ffmpeg says and shows of a video or an animation: how long it is, and the picture
//! at a time. For the video converter's trimming window (not upstream).

use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, bail};
use image::RgbaImage;
use modlight_core::components::process::no_window;
use modlight_core::recording::ffmpeg::parse_time;

/// ffmpeg to its end: whether it succeeded, what it wrote and what it said.
fn run(ffmpeg: &Path, args: &[&str]) -> anyhow::Result<(bool, Vec<u8>, String)> {
    let mut command = std::process::Command::new(ffmpeg);
    let output = no_window(&mut command)
        .args(["-hide_banner", "-nostdin"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("{} does not start", ffmpeg.display()))?;
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((output.status.success(), output.stdout, said))
}

/// The length ffmpeg gives when it opens a file: "  Duration: 00:00:15.32, start: ...".
/// `None` where it says "N/A" (an animated PNG, a video a browser recorded).
fn stated_length(said: &str) -> Option<f64> {
    let line = said
        .lines()
        .find_map(|l| l.trim_start().strip_prefix("Duration:"))?;
    let time = line.split(',').next()?;
    parse_time(time).map(|t| t.as_secs_f64())
}

/// The time of the last progress line ("... time=00:00:02.00 bitrate=...").
fn last_time(said: &str) -> Option<f64> {
    let (_, rest) = said.rsplit_once("time=")?;
    let time = rest.split_whitespace().next()?;
    parse_time(time).map(|t| t.as_secs_f64())
}

/// How many seconds `input` is long.
pub fn length(ffmpeg: &Path, input: &Path) -> anyhow::Result<f64> {
    let input = input.to_string_lossy();
    // Without an output ffmpeg describes the file and ends with an error.
    let (_, _, said) = run(ffmpeg, &["-i", &input])?;
    if let Some(length) = stated_length(&said).filter(|l| *l > 0.0) {
        return Ok(length);
    }
    // Not written in the file: read through it (nothing is decoded).
    let through = [
        "-i", &input, "-map", "0:v:0", "-c", "copy", "-f", "null", "-",
    ];
    let (ok, _, said) = run(ffmpeg, &through)?;
    match last_time(&said).filter(|l| ok && *l > 0.0) {
        Some(length) => Ok(length),
        None => bail!(crate::video::last_line(&said).unwrap_or_default()),
    }
}

/// The picture `at` so many seconds, made to fit `width` x `height` (never enlarged).
/// `rough` takes the nearest one before it that ffmpeg can show at once (a keyframe):
/// for an overview of a long film, where the exact one takes seconds to get to.
pub fn picture(
    ffmpeg: &Path,
    input: &Path,
    at: f64,
    (width, height): (u32, u32),
    rough: bool,
) -> anyhow::Result<RgbaImage> {
    let input = input.to_string_lossy();
    let fit = format!(
        "scale=w='min({width},iw)':h='min({height},ih)':force_original_aspect_ratio=decrease"
    );
    let mut said = String::new();
    // The end of the last picture is the end of the film: there is nothing "at" it, and
    // the length is that of the sound when it is the longer one.
    for earlier in [0.0, 0.1, 0.5, 2.0, 10.0] {
        let time = format!("{:.3}", (at - earlier).max(0.0));
        let mut args = vec!["-loglevel", "error"];
        if rough {
            args.extend(["-noaccurate_seek", "-skip_frame", "nokey"]);
        }
        args.extend(["-ss", &time, "-i", &input, "-map", "0:v:0"]);
        args.extend(["-frames:v", "1", "-vf", &fit]);
        args.extend(["-f", "image2pipe", "-c:v", "png", "-"]);
        let (_, png, error) = run(ffmpeg, &args)?;
        if !png.is_empty() {
            return crate::images::load_bytes(&png);
        }
        said = error;
        if at <= earlier {
            break;
        }
    }
    bail!(crate::video::last_line(&said).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_is_read_from_what_ffmpeg_says() {
        let said = "Input #0, mov,mp4, from 'a.mov':\n  Metadata:\n    title : Duration: no\n  Duration: 00:01:06.50, start: 0.000000, bitrate: 126 kb/s\n";
        assert_eq!(stated_length(said), Some(66.5));
        assert_eq!(stated_length("  Duration: N/A, bitrate: N/A\n"), None);
        assert_eq!(stated_length("a.mov: No such file or directory\n"), None);
    }

    #[test]
    fn the_last_progress_line_counts() {
        let said = "frame= 3 time=00:00:00.30 bitrate=N/A speed=1x\rframe= 20 time=00:00:02.00 bitrate=N/A speed=9x\n";
        assert_eq!(last_time(said), Some(2.0));
        assert_eq!(last_time("time=N/A bitrate=N/A"), None);
        assert_eq!(last_time(""), None);
    }
}
