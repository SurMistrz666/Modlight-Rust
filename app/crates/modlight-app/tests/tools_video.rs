//! The video converter with a real ffmpeg (the one `MODLIGHT_TEST_FFMPEG` names, or
//! Homebrew's): a short clip converted with every encoder, a stop half way, and the reason
//! of a failure. Skipped when no ffmpeg is installed. No window opens.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use modlight_app::tools::video::{Control, run_conversion};
use modlight_tools::settings::{ConverterVideoCodecs, VideoConverterOptions};
use modlight_tools::video::Conversion;

fn ffmpeg() -> Option<PathBuf> {
    let homebrews = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"].map(PathBuf::from);
    let named = std::env::var_os("MODLIGHT_TEST_FFMPEG").map(PathBuf::from);
    named.into_iter().chain(homebrews).find(|p| p.is_file())
}

/// A test clip with a tone (`size` as ffmpeg writes it, "160x120").
fn clip(ffmpeg: &PathBuf, folder: &std::path::Path, seconds: u32, size: &str) -> PathBuf {
    let path = folder.join(format!("clip-{seconds}-{size}.mov"));
    let status = std::process::Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=duration={seconds}:size={size}:rate=15"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:duration={seconds}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-y",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success());
    path
}

fn conversion(input: &std::path::Path, codec: ConverterVideoCodecs) -> Conversion {
    let mut c = Conversion::from_options(
        &VideoConverterOptions::default(),
        Some(&input.to_string_lossy()),
    );
    c.set_codec(codec);
    c
}

#[test]
fn converts_stops_and_reports() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this Mac: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = clip(&ffmpeg, dir.path(), 2, "160x120");

    // H.264 with upstream's arguments, progress reported.
    let c = conversion(&input, ConverterVideoCodecs::X264);
    let control = Arc::new(Control::default());
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), control.clone());
    assert!(result.succeeded, "{result:?}");
    let output = PathBuf::from(c.output_path());
    assert!(output.is_file() && std::fs::metadata(&output).unwrap().len() > 1000);
    assert!(*control.progress.lock().unwrap() > 50.0);

    // H.265 tagged for Apple players, and a GIF from the clip.
    for codec in [ConverterVideoCodecs::X265, ConverterVideoCodecs::Gif] {
        let c = conversion(&input, codec);
        let result = run_conversion(&ffmpeg, &c, &c.output_path(), Arc::new(Control::default()));
        assert!(result.succeeded, "{codec:?}: {result:?}");
        assert!(PathBuf::from(c.output_path()).is_file());
    }

    // Stopped half way: `q`, then the result says so. The clip is long and large enough
    // that no AV1 encoder finishes it before the stop.
    let long = clip(&ffmpeg, dir.path(), 60, "1280x720");
    let mut c = conversion(&long, ConverterVideoCodecs::Av1);
    c.output_name = "stopped".into();
    let control = Arc::new(Control::default());
    let stopper = control.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        stopper.stop.store(true, Ordering::SeqCst);
    });
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), control);
    assert!(result.cancelled, "{result:?}");

    // A failure is reported with ffmpeg's reason, not with "Conversion failed!".
    let c = conversion(&dir.path().join("missing.mov"), ConverterVideoCodecs::X264);
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), Arc::new(Control::default()));
    let error = result.error.unwrap();
    assert!(error.contains("No such file or directory"), "{error}");
}

/// What ffmpeg makes of `args`, which end with the file to write.
fn made(ffmpeg: &PathBuf, args: &[&str], path: PathBuf) -> PathBuf {
    let status = std::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error"])
        .args(args)
        .arg(&path)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success());
    path
}

/// The encoders and inputs that failed with upstream's arguments: a GIF with an odd side
/// ("width not divisible by 2") or as WebM and H.265 (its transparency), WebM with sound and
/// Xvid where ffmpeg has no libvorbis and libxvid (Homebrew's, and the one the app
/// installs), a name with a dot in it (a Mac's own screen recordings), the 5.1 sound of a
/// film as Opus ("Invalid channel layout 5.1(side)"), and a 5K picture in hardware H.264.
#[test]
fn what_failed_with_upstreams_arguments() {
    use ConverterVideoCodecs as C;
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this Mac: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = "testsrc=duration=0.4:size=65x49:rate=10";
    let gif = made(
        &ffmpeg,
        &["-f", "lavfi", "-i", source],
        dir.path().join("Zrzut 2026-12-22 o 23.09.27.gif"),
    );
    let film = clip(&ffmpeg, dir.path(), 1, "64x48");
    let dotted = dir
        .path()
        .join("Screen Recording 2026-12-22 at 23.09.27.mov");
    std::fs::rename(film, &dotted).unwrap();
    let surround = made(
        &ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=0.4:size=64x48:rate=10",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=5.1(side):sample_rate=48000:duration=0.4",
            "-c:a",
            "ac3",
        ],
        dir.path().join("film.mkv"),
    );
    let mut all = vec![
        C::X264,
        C::X265,
        C::Vp8,
        C::Vp9,
        C::Av1,
        C::Xvid,
        C::Gif,
        C::Apng,
    ];
    // Nothing else writes it.
    let encoders = modlight_core::recording::encoders::encoders(&ffmpeg).unwrap();
    if encoders.contains("libwebp") {
        all.push(C::Webp);
    }
    for input in [&gif, &dotted, &surround] {
        for &codec in &all {
            let c = conversion(input, codec);
            let output = c.output_path();
            let control = Arc::new(Control::default());
            let result = run_conversion(&ffmpeg, &c, &output, control);
            assert!(result.succeeded, "{codec:?} {input:?}: {result:?}");
            if codec == C::Webp {
                // ffmpeg writes animated WebP and does not read it.
                assert!(std::fs::metadata(&output).unwrap().len() > 100);
                continue;
            }
            let length = modlight_tools::film::length(&ffmpeg, output.as_ref()).unwrap();
            assert!(length > 0.2, "{codec:?} {input:?}: {length}");
        }
    }
    // Xvid into something else than an AVI: "Tag xvid incompatible with output codec id".
    let mut c = conversion(&dotted, C::Xvid);
    c.output_name = "xvid.mp4".into();
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), Arc::new(Control::default()));
    assert!(result.succeeded, "{result:?}");
    let large = made(
        &ffmpeg,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:size=5120x2880:rate=5:duration=0.4",
            "-preset",
            "ultrafast",
        ],
        dir.path().join("5k.mp4"),
    );
    let c = conversion(&large, C::H264Nvenc);
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), Arc::new(Control::default()));
    assert!(result.succeeded, "{result:?}");
}

/// The AV1 encoder of the ffmpeg the app installs never comes back from so small a picture,
/// and Stop did not end it. (Homebrew's converts it.)
#[test]
fn a_picture_too_small_for_av1_can_be_stopped() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this Mac: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source = "testsrc=duration=0.4:size=16x16:rate=10";
    let tiny = dir.path().join("tiny.gif");
    let tiny = made(&ffmpeg, &["-f", "lavfi", "-i", source], tiny);
    let c = conversion(&tiny, ConverterVideoCodecs::Av1);
    let mut control = Control::of(&c);
    control.patience = std::time::Duration::from_secs(2);
    let control = Arc::new(control);
    let stopper = control.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        stopper.stop.store(true, Ordering::SeqCst);
    });
    let result = run_conversion(&ffmpeg, &c, &c.output_path(), control);
    assert!(result.succeeded || result.cancelled, "{result:?}");
    let output = PathBuf::from(c.output_path());
    assert_eq!(output.is_file(), result.succeeded);
}

/// The picture of a file at a time, small and as plain pixels.
fn pixels_at(ffmpeg: &std::path::Path, input: &std::path::Path, at: f64) -> Vec<u8> {
    let picture = modlight_tools::film::picture(ffmpeg, input, at, (160, 120), false);
    picture.expect("a picture").into_raw()
}

fn difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: u64 = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u64).sum();
    sum as f64 / a.len() as f64
}

/// Not upstream: a part of the film. The result starts with the picture at the start, has
/// the length of the part, and the progress goes to the end of the part, not of the film.
#[test]
fn a_part_of_a_film_is_converted() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this Mac: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = clip(&ffmpeg, dir.path(), 10, "160x120");
    let length = modlight_tools::film::length(&ffmpeg, &input).unwrap();
    assert!((length - 10.0).abs() < 0.1, "{length}");
    for codec in [ConverterVideoCodecs::X264, ConverterVideoCodecs::Gif] {
        let mut c = conversion(&input, codec);
        c.trim = modlight_tools::video::Trim::new(3.4, 5.4, length);
        let control = Arc::new(Control::of(&c));
        let result = run_conversion(&ffmpeg, &c, &c.output_path(), control.clone());
        assert!(result.succeeded, "{codec:?}: {result:?}");
        let output = PathBuf::from(c.output_path());
        let part = modlight_tools::film::length(&ffmpeg, &output).unwrap();
        assert!((part - 2.0).abs() < 0.15, "{codec:?}: {part}");
        let progress = *control.progress.lock().unwrap();
        assert!(progress > 80.0, "{codec:?}: {progress}");
        // The test clip's bars and counter change with every picture.
        let first = pixels_at(&ffmpeg, &output, 0.0);
        let at_start = difference(&first, &pixels_at(&ffmpeg, &input, 3.4));
        let a_second_off = difference(&first, &pixels_at(&ffmpeg, &input, 4.4));
        assert!(
            at_start * 2.0 < a_second_off,
            "{codec:?}: {at_start} {a_second_off}"
        );
    }
}

/// The pictures of the trimming window: also at the very end of the film, where no picture
/// begins any more, and of files that do not say how long they are.
#[test]
fn pictures_of_a_film() {
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this Mac: skipped");
        return;
    };
    use modlight_tools::film;
    let dir = tempfile::tempdir().unwrap();
    let input = clip(&ffmpeg, dir.path(), 4, "320x240");
    for at in [0.0, 2.0, 3.99, 4.0, 4.05] {
        let picture = film::picture(&ffmpeg, &input, at, (100, 100), false).expect("a picture");
        assert_eq!(picture.dimensions(), (100, 75), "at {at}");
    }
    // Never enlarged.
    let whole = film::picture(&ffmpeg, &input, 1.0, (4000, 4000), true).unwrap();
    assert_eq!(whole.dimensions(), (320, 240));
    let animation = dir.path().join("animation.apng");
    let status = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&input)
        .args(["-t", "2", "-f", "apng"])
        .arg(&animation)
        .status()
        .unwrap();
    assert!(status.success());
    let length = film::length(&ffmpeg, &animation).unwrap();
    assert!((length - 2.0).abs() < 0.1, "{length}");

    let text = dir.path().join("notes.mov");
    std::fs::write(&text, "not a film").unwrap();
    let error = film::length(&ffmpeg, &text).unwrap_err().to_string();
    assert!(
        error.contains("Invalid data") || error.contains("Error"),
        "{error}"
    );
}
