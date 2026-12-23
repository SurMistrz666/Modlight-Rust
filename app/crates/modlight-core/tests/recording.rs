//! Screen recording end to end with a real ffmpeg and a fake screen: frames of a still
//! picture go through the pipe, ffmpeg writes an MP4, and a GIF through the lossless
//! first pass and the palette pass. Skipped when no ffmpeg is installed on this computer
//! (the app itself uses the one from the Components window): the one `MODLIGHT_TEST_FFMPEG`
//! names, or on a Mac Homebrew's and on Windows an `ffmpeg.exe` on the PATH.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use image::{Rgba, RgbaImage};
use modlight_core::capture::geometry::IRect;
use modlight_core::recording::args::FrameFormat;
use modlight_core::recording::encoders::encoders;
use modlight_core::recording::ffmpeg::is_recent;
use modlight_core::recording::options::{FFmpegOptions, FFmpegPaletteUseDither, FFmpegVideoCodec};
use modlight_core::recording::session::{
    FrameSource, FrameSourceFactory, RecorderControl, RecordingStatus, SessionParams, StillFrames,
    run_session,
};
#[cfg(unix)]
use modlight_core::recording::{mp4, recovery};

#[cfg(not(windows))]
fn ffmpeg() -> Option<PathBuf> {
    let homebrews = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"].map(PathBuf::from);
    let named = std::env::var_os("MODLIGHT_TEST_FFMPEG").map(PathBuf::from);
    named.into_iter().chain(homebrews).find(|p| p.is_file())
}

#[cfg(windows)]
fn ffmpeg() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MODLIGHT_TEST_FFMPEG").map(PathBuf::from) {
        return path.is_file().then_some(path);
    }
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("ffmpeg.exe"))
            .find(|p| p.is_file())
    })
}

fn frames() -> FrameSourceFactory {
    Arc::new(|rect: IRect, _cursor: bool| {
        let picture = RgbaImage::from_fn(rect.width as u32, rect.height as u32, |x, y| {
            Rgba([(x * 4) as u8, (y * 4) as u8, 160, 255])
        });
        Ok(Box::new(StillFrames::new(&picture)) as Box<dyn FrameSource>)
    })
}

fn params(dir: &std::path::Path, codec: FFmpegVideoCodec, two_pass: bool) -> SessionParams {
    params_with(dir, ffmpeg().unwrap(), codec, two_pass)
}

fn params_with(
    dir: &std::path::Path,
    ffmpeg_path: PathBuf,
    codec: FFmpegVideoCodec,
    two_pass: bool,
) -> SessionParams {
    let ffmpeg_options = FFmpegOptions {
        VideoCodec: codec,
        ..FFmpegOptions::default()
    };
    let extension = ffmpeg_options.extension();
    SessionParams {
        // (Not asked of the scripts that stand in for it.)
        recent_ffmpeg: ffmpeg().is_some_and(|real| real == ffmpeg_path && is_recent(&real)),
        ffmpeg_path,
        ffmpeg: ffmpeg_options,
        fps: 15,
        duration: 1.0,
        draw_cursor: false,
        two_pass,
        auto_start: true,
        start_delay: 0.0,
        path: dir.join(if two_pass {
            "clip.mp4".to_string()
        } else {
            format!("clip.{extension}")
        }),
        two_pass_output: dir.join(format!("clip.{extension}")),
        frames: frames(),
        notes: None,
    }
}

#[test]
fn a_fixed_length_recording_becomes_an_mp4() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let control = RecorderControl::new(IRect::new(0, 0, 64, 48), 1.0);
    let outcome = run_session(
        params(dir.path(), FFmpegVideoCodec::libx264, false),
        control.clone(),
    );
    assert_eq!(outcome.error, None);
    let path = outcome.path.expect("a file");
    assert_eq!(path.extension().unwrap(), "mp4");
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 500, "{} bytes", bytes.len());
    assert_eq!(&bytes[4..8], b"ftyp");
    assert!(control.snapshot().finished);
}

#[test]
fn a_gif_goes_through_the_lossless_first_pass() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let control = RecorderControl::new(IRect::new(0, 0, 40, 30), 1.0);
    let outcome = run_session(params(dir.path(), FFmpegVideoCodec::gif, true), control);
    let path = outcome.path.expect("a gif");
    assert_eq!(path.extension().unwrap(), "gif");
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..6], b"GIF89a");
    assert!(
        !dir.path().join("clip.mp4").exists(),
        "the first pass is removed"
    );
}

/// Every codec on the list, at once and in two passes. MPEG-4 / Xvid never recorded on a Mac:
/// neither Homebrew's ffmpeg nor the one the app installs has libxvid. And a 5K screen in two
/// passes, whose second one the hardware's H.264 refused.
#[test]
fn every_codec_on_the_list_records() {
    use FFmpegVideoCodec as C;
    let Some(ffmpeg) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let has = encoders(&ffmpeg).expect("the names of the encoders");
    assert!(has.contains("libx264"));
    let mut takes = Vec::new();
    for codec in [
        C::libx264,
        C::libx265,
        C::libvpx,
        C::libvpx_vp9,
        C::libxvid,
        C::apng,
        C::libwebp,
    ] {
        // (Nothing else writes these.)
        if codec == C::libwebp && !has.contains("libwebp") {
            continue;
        }
        takes.extend([(codec, false, (64, 48)), (codec, true, (64, 48))]);
    }
    takes.push((C::gif, true, (64, 48)));
    if cfg!(target_os = "macos") {
        takes.push((C::h264_nvenc, true, (640, 360)));
        takes.push((C::hevc_nvenc, true, (640, 360)));
        takes.push((C::h264_nvenc, true, (5120, 2880)));
    }
    for some in takes.chunks(4) {
        std::thread::scope(|scope| {
            for (codec, two_pass, (width, height)) in some.iter().copied() {
                scope.spawn(move || {
                    let what = format!("{codec:?}, two passes {two_pass}, {width} x {height}");
                    let dir = tempfile::tempdir().unwrap();
                    let mut params = params(dir.path(), codec, two_pass);
                    params.fps = 5;
                    // A busy computer takes the first frames of a large screen late, and
                    // then one after the other.
                    params.duration = if width > 1000 { 1.6 } else { 0.6 };
                    let region = IRect::new(0, 0, width, height);
                    let control = RecorderControl::new(region, params.duration);
                    let outcome = run_session(params, control);
                    assert_eq!(outcome.error, None, "{what}");
                    let path = outcome.path.expect(&what);
                    // Animated pictures do not say how long they are (and ffmpeg 8 does
                    // not read the WebP it wrote).
                    let bytes = std::fs::read(&path).unwrap();
                    if codec == C::apng {
                        assert!(contains(&bytes, b"fdAT"), "{what}: one picture");
                        assert!(bytes.ends_with(b"IEND\xae\x42\x60\x82"), "{what}");
                    } else if codec == C::libwebp {
                        assert!(contains(&bytes, b"ANMF"), "{what}: one picture");
                    } else {
                        assert!(length(&path) > 0.3, "{what}: {}", length(&path));
                    }
                });
            }
        });
    }
}

#[test]
fn stopping_and_aborting_from_the_window() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    // Stop: an open-ended recording ends with a file when Stop is pressed.
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(600));
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert!(outcome.path.is_some(), "{outcome:?}");
    assert!(!outcome.aborted);

    // Abort: nothing is left behind.
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    control.abort();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.path, None);
    assert!(outcome.aborted);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_paused_recording_is_joined_into_one_file() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(500));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Paused);
    std::thread::sleep(Duration::from_millis(300));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(500));
    control.start_stop();
    let outcome = worker.join().unwrap();
    let path = outcome.path.expect("one joined file");
    assert!(!dir.path().join("clip-concat.mp4").exists());
    assert!(std::fs::metadata(path).unwrap().len() > 500);
}

fn wait_for(control: &RecorderControl, status: RecordingStatus) {
    for _ in 0..200 {
        if control.status() == status {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("never reached {status:?}, at {:?}", control.status());
}

/// A stand-in for ffmpeg: a shell script.
#[cfg(unix)]
fn script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The real ffmpeg behind a script that first sleeps when its arguments match `pattern`
/// (a `case` pattern over all of them), so a test can act while that run is going.
#[cfg(unix)]
fn slow_ffmpeg(dir: &std::path::Path, pattern: &str) -> PathBuf {
    let real = ffmpeg().unwrap();
    script(
        dir,
        "ffmpeg",
        &format!(
            "case \"$*\" in\n  {pattern}) sleep 1.5 ;;\nesac\nexec '{}' \"$@\"\n",
            real.display()
        ),
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// A camera or a microphone alone is ffmpeg's own avfoundation input, stopped by typing
/// `q`. ffmpeg then still has to finish the file (an MP4 has its index moved to the
/// front, which takes a while for a long recording): this stand-in needs 600 ms after
/// the `q`, and the recording must wait for it rather than kill it half way.
#[cfg(unix)]
#[test]
fn a_camera_recording_is_given_the_time_to_finish_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let ffmpeg = script(
        tools.path(),
        "ffmpeg",
        "echo 'Press [q] to stop, [?] for help' >&2\n\
         head -c 1 > /dev/null\n\
         sleep 0.6\n\
         for last; do :; done\n\
         printf finished > \"$last\"\n",
    );
    let mut p = params_with(dir.path(), ffmpeg, FFmpegVideoCodec::libx264, false);
    p.ffmpeg.VideoSource = "FaceTime HD Camera".into();
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.error, None);
    let path = outcome.path.expect("the finished file");
    assert_eq!(std::fs::read(path).unwrap(), b"finished");
}

/// An ffmpeg that does not answer `q` is not killed by it: it may be busy finishing the
/// file. An abort kills it at once: nothing of it is kept. (Upstream waited for a third
/// request there too.)
#[cfg(unix)]
#[test]
fn a_camera_recording_that_will_not_stop_is_killed_by_an_abort() {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    // `exec`: the process that is killed is the one holding the output pipe.
    let ffmpeg = script(
        tools.path(),
        "ffmpeg",
        "echo 'Press [q] to stop, [?] for help' >&2\nexec sleep 30\n",
    );
    let mut p = params_with(dir.path(), ffmpeg, FFmpegVideoCodec::libx264, false);
    p.ffmpeg.VideoSource = "FaceTime HD Camera".into();
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    let started = std::time::Instant::now();
    control.start_stop();
    std::thread::sleep(Duration::from_millis(400));
    assert!(!worker.is_finished(), "killed after one request to stop");
    control.abort();
    let outcome = worker.join().unwrap();
    assert!(outcome.aborted);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A second pass that fails says why, in the output box, as upstream's
/// `FFmpegCLIManager.ShowError`; the recording does not just disappear.
#[test]
fn a_second_pass_that_fails_says_why() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::gif, true);
    // A value from a settings file: the options window offers 0 to 5.
    p.ffmpeg.GIFDither = FFmpegPaletteUseDither::bayer;
    p.ffmpeg.GIFBayerScale = 99;
    let control = RecorderControl::new(IRect::new(0, 0, 40, 30), 1.0);
    let outcome = run_session(p, control);
    let error = outcome.error.expect("ffmpeg's output");
    assert!(error.contains("bayer_scale"), "{error}");
    assert_eq!(outcome.path, None);
    assert!(!outcome.aborted);
    // The recording itself is still there, and the message says where. Upstream deleted it.
    let kept = dir.path().join("clip-original.mp4");
    assert!(error.contains("clip-original.mp4"), "{error}");
    // However few frames a busy computer had for that second.
    assert!(length(&kept) > 0.0, "{} s long", length(&kept));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// The kept first pass is all there is of its recording. With a name pattern that repeats,
/// the next recording has the same name again: its own second pass failing took that one's
/// place, and aborting it deleted it.
#[test]
fn a_kept_first_pass_outlives_the_recordings_after_it() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::gif, true);
    p.duration = 0.4;
    p.ffmpeg.GIFDither = FFmpegPaletteUseDither::bayer;
    p.ffmpeg.GIFBayerScale = 99;
    let control = || RecorderControl::new(IRect::new(0, 0, 40, 30), 0.4);
    run_session(p.clone(), control()).error.expect("no GIF");
    let kept = dir.path().join("clip-original.mp4");
    let first = std::fs::read(&kept).unwrap();

    let error = run_session(p.clone(), control()).error.expect("no GIF");
    assert!(std::fs::read(&kept).unwrap() == first, "replaced");
    assert!(error.contains("clip-original (2).mp4"), "{error}");
    assert!(length(&dir.path().join("clip-original (2).mp4")) > 0.0);

    let aborted = control();
    aborted.abort();
    assert!(run_session(p, aborted).aborted);
    assert!(std::fs::read(&kept).unwrap() == first, "deleted");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// With a name pattern that gives the same name twice (no random part) and a codec whose
/// container is MP4, the first pass and the finished file have the same name. ffmpeg
/// cannot write over the file it reads, so the second pass must not be asked to: the
/// finished file is the encoded one (x264 writes its settings into the stream: CRF for
/// the second pass, lossless for the first), under the pattern's name.
#[test]
fn a_second_pass_never_writes_over_its_own_input() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let p = params(dir.path(), FFmpegVideoCodec::libx264, true);
    assert_eq!(p.path, p.two_pass_output);
    let control = RecorderControl::new(IRect::new(0, 0, 40, 30), 1.0);
    let outcome = run_session(p, control);
    assert_eq!(outcome.error, None);
    let path = outcome.path.expect("the encoded file");
    assert_eq!(path, dir.path().join("clip.mp4"));
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        contains(&bytes, b"crf=28.0"),
        "the lossless first pass was delivered"
    );
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

/// Abort pressed while the paused parts are being joined: nothing is delivered.
#[cfg(unix)]
#[test]
fn an_abort_while_the_parts_are_joined_leaves_nothing() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let slow = slow_ffmpeg(tools.path(), "*\"-f concat\"*");
    let mut p = params_with(dir.path(), slow, FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(300));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Paused);
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(300));
    control.start_stop();
    // The parts are being joined now (the stand-in waits 1.5 s before ffmpeg runs).
    std::thread::sleep(Duration::from_millis(600));
    control.abort();
    let outcome = worker.join().unwrap();
    assert!(outcome.aborted, "{outcome:?}");
    assert_eq!(outcome.path, None);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Abort (its hotkey: the window hides while encoding) during a GIF's second pass:
/// nothing is delivered.
#[cfg(unix)]
#[test]
fn an_abort_during_the_second_pass_leaves_nothing() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let slow = slow_ffmpeg(tools.path(), "*palettegen*");
    let p = params_with(dir.path(), slow, FFmpegVideoCodec::gif, true);
    let control = RecorderControl::new(IRect::new(0, 0, 40, 30), 1.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    for _ in 0..400 {
        if control.snapshot().state == modlight_core::recording::RecordState::Encoding {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        control.snapshot().state,
        modlight_core::recording::RecordState::Encoding
    );
    control.abort();
    let outcome = worker.join().unwrap();
    assert!(outcome.aborted, "{outcome:?}");
    assert_eq!(outcome.path, None);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// A frame source that counts how often it was started and stopped.
#[cfg(unix)]
struct Counted {
    inner: StillFrames,
    started: Arc<std::sync::atomic::AtomicUsize>,
    stopped: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(unix)]
impl FrameSource for Counted {
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn start(&mut self) -> Result<(), String> {
        self.started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.start()
    }
    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        self.inner.latest()
    }
    fn stop(&mut self) {
        self.stopped
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.stop()
    }
}

/// An ffmpeg that cannot be started (a custom path to a file that is not a program):
/// the screen capture that was started for it is stopped again (ScreenCaptureKit's
/// stream is not stopped by dropping it), and the reason is reported.
#[cfg(unix)]
#[test]
fn the_screen_is_let_go_when_ffmpeg_cannot_start() {
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let not_a_program = tools.path().join("ffmpeg");
    std::fs::write(&not_a_program, b"not a program").unwrap();
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stopped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (s, t) = (started.clone(), stopped.clone());
    let mut p = params_with(dir.path(), not_a_program, FFmpegVideoCodec::libx264, false);
    p.frames = Arc::new(move |rect: IRect, _cursor: bool| {
        let picture = RgbaImage::new(rect.width as u32, rect.height as u32);
        Ok(Box::new(Counted {
            inner: StillFrames::new(&picture),
            started: s.clone(),
            stopped: t.clone(),
        }) as Box<dyn FrameSource>)
    });
    let control = RecorderControl::new(IRect::new(0, 0, 16, 16), 1.0);
    let outcome = run_session(p, control);
    assert!(outcome.error.is_some(), "{outcome:?}");
    assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(stopped.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A start delay or a fixed length too large for a timer (a settings file can hold any
/// number) is no reason to panic: upstream counts the delay in milliseconds as an `int`
/// and starts at once when it does not fit.
#[test]
fn an_impossible_start_delay_starts_at_once() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.start_delay = 1e300;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 1.0);
    let outcome = std::thread::spawn(move || run_session(p, control))
        .join()
        .expect("no panic");
    assert_eq!(outcome.error, None);
    assert!(outcome.path.is_some());
}

/// The screen delivered no frame at all: that is a failure, not an empty video to
/// upload.
#[test]
fn a_recording_without_a_single_frame_is_a_failure() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    struct Silent(StillFrames);
    impl FrameSource for Silent {
        fn size(&self) -> (u32, u32) {
            self.0.size()
        }
        fn start(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn stop(&mut self) {}
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.frames = Arc::new(|rect: IRect, _cursor: bool| {
        let picture = RgbaImage::new(rect.width as u32, rect.height as u32);
        Ok(Box::new(Silent(StillFrames::new(&picture))) as Box<dyn FrameSource>)
    });
    let control = RecorderControl::new(IRect::new(0, 0, 16, 16), 1.0);
    let outcome = run_session(p, control);
    assert_eq!(outcome.path, None, "{outcome:?}");
    assert!(outcome.error.is_some());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Upstream plays "action completed" each time a pass of its recording loop ends: at a
/// pause, at the stop (before a second pass, not after it), even at an abort during
/// the start delay. The session counts them for the window, which plays the sound.
#[test]
fn every_part_that_ends_is_counted_for_the_sound() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(300));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Paused);
    for _ in 0..100 {
        if control.snapshot().parts_ended == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(control.snapshot().parts_ended, 1, "the pause");
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(300));
    control.start_stop();
    worker.join().unwrap();
    assert_eq!(control.snapshot().parts_ended, 2, "the pause and the stop");

    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.start_delay = 5.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 1.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    std::thread::sleep(Duration::from_millis(300));
    control.abort();
    let outcome = worker.join().unwrap();
    assert!(outcome.aborted);
    assert_eq!(control.snapshot().parts_ended, 1, "the aborted wait");
}

/// Records a part, pauses, and lets `then` resume it.
#[cfg(unix)]
fn paused(
    p: SessionParams,
    area: IRect,
) -> (
    Arc<RecorderControl>,
    std::thread::JoinHandle<modlight_core::recording::session::SessionOutcome>,
) {
    let control = RecorderControl::new(area, 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(400));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Paused);
    while control.snapshot().parts_ended == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    (control, worker)
}

/// The screen goes away while a recording is paused: what was recorded before the pause
/// is delivered with the error. Upstream deleted it.
#[cfg(unix)]
#[test]
fn a_part_that_fails_after_a_pause_keeps_what_came_before() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    for (codec, two_pass) in [
        (FFmpegVideoCodec::libx264, false),
        (FFmpegVideoCodec::gif, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut p = params(dir.path(), codec, two_pass);
        p.duration = 0.0;
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (screen, lost) = (p.frames.clone(), gone.clone());
        p.frames = Arc::new(move |rect, cursor| {
            if lost.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("display gone".into());
            }
            screen(rect, cursor)
        });
        let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
        gone.store(true, std::sync::atomic::Ordering::SeqCst);
        control.pause_resume();
        let outcome = worker.join().unwrap();
        assert_eq!(outcome.error.as_deref(), Some("display gone"));
        assert!(!outcome.aborted);
        let path = outcome.path.expect("the first part");
        assert!(std::fs::metadata(&path).unwrap().len() > 100);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// A screen whose first frame takes a while to arrive.
#[cfg(unix)]
struct LateScreen {
    inner: StillFrames,
    from: std::time::Instant,
}

#[cfg(unix)]
impl FrameSource for LateScreen {
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn start(&mut self) -> Result<(), String> {
        self.inner.start()
    }
    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        (std::time::Instant::now() >= self.from)
            .then(|| self.inner.latest())
            .flatten()
    }
    fn stop(&mut self) {
        self.inner.stop()
    }
}

/// Stop (or Exit) pressed right after Resume, before the next part has begun, ends the
/// recording and keeps it. It counted as an abort, which deleted all that was recorded
/// before the pause. After Restart there is nothing to keep, and it is an abort again.
#[cfg(unix)]
#[test]
fn stopping_right_after_a_pause_keeps_the_recording() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    for restart in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
        p.duration = 0.0;
        let late = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slow = late.clone();
        p.frames = Arc::new(move |rect: IRect, _cursor: bool| {
            let picture =
                RgbaImage::from_pixel(rect.width as u32, rect.height as u32, Rgba([9, 9, 9, 255]));
            let wait = u64::from(slow.load(std::sync::atomic::Ordering::SeqCst)) * 700;
            Ok(Box::new(LateScreen {
                inner: StillFrames::new(&picture),
                from: std::time::Instant::now() + Duration::from_millis(wait),
            }) as Box<dyn FrameSource>)
        });
        let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
        late.store(true, std::sync::atomic::Ordering::SeqCst);
        if restart {
            control.restart();
        } else {
            control.pause_resume();
        }
        wait_for(&control, RecordingStatus::Working);
        control.start_stop();
        let outcome = worker.join().unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.aborted, restart);
        assert_eq!(outcome.path.is_some(), !restart);
        if let Some(path) = outcome.path {
            assert!(length(&path) > 0.1, "{} s long", length(&path));
        }
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, usize::from(!restart));
    }
}

/// Windows ends the session over a recording: it is stopped, and its file is whole when
/// the wait for it is over. One that will not end in time is not waited for any longer.
#[cfg(unix)]
#[test]
fn a_recording_is_finished_before_the_session_ends() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    assert!(control.finish_within(Duration::from_secs(5)));
    let file = dir.path().join("clip.mp4");
    // (On a busy computer the two parts have a frame or two each.)
    assert!(length(&file) > 0.1, "{} s long", length(&file));
    assert_eq!(worker.join().unwrap().path, Some(file));

    let waiting = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let from = std::time::Instant::now();
    assert!(!waiting.finish_within(Duration::from_millis(100)));
    assert!(from.elapsed() < Duration::from_secs(1));
}

/// Parts that cannot be joined are both kept and the error names them. Upstream handed
/// over the last one as the whole recording.
#[cfg(unix)]
#[test]
fn parts_that_cannot_be_joined_are_both_kept() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let tool = script(
        tools.path(),
        "ffmpeg",
        &format!(
            "case \"$*\" in *\"-f concat\"*) echo 'No space left on device' >&2; exit 1;; esac\n\
             exec \"{}\" \"$@\"\n",
            real.display()
        ),
    );
    let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(400));
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.path, None);
    let error = outcome.error.expect("why");
    assert!(error.contains("No space left on device"), "{error}");
    for part in ["clip-part1.mp4", "clip-part2.mp4"] {
        assert!(error.contains(part), "{error}");
        assert!(std::fs::metadata(dir.path().join(part)).unwrap().len() > 100);
    }
}

/// The joined file cannot take its place (another program has the last part open; here it
/// is locked itself): the parts are both there. They were deleted before that was known, and
/// then the joined file was too.
#[cfg(target_os = "macos")]
#[test]
fn a_joined_file_that_cannot_take_its_place_costs_no_part() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let tool = script(
        tools.path(),
        "ffmpeg",
        &format!(
            "case \"$*\" in *\"-f concat\"*)\n\
             \"{0}\" \"$@\" || exit 1\n\
             for last; do :; done; exec chflags uchg \"$last\";; esac\n\
             exec \"{0}\" \"$@\"\n",
            real.display()
        ),
    );
    let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(400));
    control.start_stop();
    let outcome = worker.join().unwrap();
    let unlocked = std::process::Command::new("chflags")
        .args(["-R", "nouchg"])
        .arg(dir.path())
        .status();
    assert!(unlocked.unwrap().success());
    assert_eq!(outcome.path, None);
    let error = outcome.error.expect("why");
    for part in ["clip-part1.mp4", "clip-part2.mp4"] {
        assert!(error.contains(part), "{error}");
        assert!(length(&dir.path().join(part)) > 0.1);
    }
}

/// A second Modlight (`-multi`) starts during a recording that had a pause. It has the same
/// profile, and took the recording for one a crash had left behind: it joined what there was
/// and deleted the part before the pause, which was then missing from the recording.
#[cfg(unix)]
#[test]
fn a_running_recording_is_not_one_left_behind() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    p.notes = Some(notes.path().to_path_buf());
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    std::thread::sleep(Duration::from_millis(1000));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    let before = dir.path().join("clip-concat.mp4");
    let first = length(&before);
    let found = recovery::recover(Some(&real), &recovery::left_behind(notes.path()));
    assert_eq!(found, Vec::<PathBuf>::new());
    assert!(before.exists());
    std::thread::sleep(Duration::from_millis(500));
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.error, None);
    let whole = length(&outcome.path.expect("the recording"));
    assert!(whole > first + 0.3, "{whole} s, of which {first} s before");
    // It is let go with the recording: the next start may follow what is left of it.
    assert_eq!(recovery::left_behind(notes.path()), [outcome.note.unwrap()]);
    let found = recovery::recover(Some(&real), &recovery::left_behind(notes.path()));
    assert_eq!(found, [dir.path().join("clip.mp4")]);
}

/// The area moves to a screen of another scale during a pause: the next part keeps the
/// first one's frame size, which joining them without encoding again needs.
#[cfg(unix)]
#[test]
fn a_part_from_a_screen_of_another_scale_keeps_the_frame_size() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    struct Scaled(StillFrames);
    impl FrameSource for Scaled {
        fn size(&self) -> (u32, u32) {
            self.0.size()
        }
        fn start(&mut self) -> Result<(), String> {
            self.0.start()
        }
        fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
            self.0.latest()
        }
        fn stop(&mut self) {
            self.0.stop();
        }
        fn scale_to(&mut self, size: (u32, u32)) {
            self.0 = StillFrames::new(&RgbaImage::new(size.0, size.1));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 0.0;
    let started = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = started.clone();
    p.frames = Arc::new(move |rect: IRect, _cursor: bool| {
        // The screen on the left has two pixels a point.
        let scale = if rect.x < 100 { 2 } else { 1 };
        let size = (rect.width as u32 * scale, rect.height as u32 * scale);
        log.lock().unwrap().push(size);
        Ok(Box::new(Scaled(StillFrames::new(&RgbaImage::new(size.0, size.1)))) as _)
    });
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    control.move_region(IRect::new(200, 0, 32, 32));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(400));
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.error, None);
    let sizes = started.lock().unwrap().clone();
    assert!(sizes.contains(&(64, 64)) && sizes.contains(&(32, 32)));
    // Every frame of the joined file decodes at the one size.
    let check = std::process::Command::new(ffmpeg().unwrap())
        .args(["-v", "error", "-i"])
        .arg(outcome.path.unwrap())
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        check.status.success() && check.stderr.is_empty(),
        "{check:?}"
    );
}

/// A screen that is slow to read: how long each frame takes, by its number.
struct SlowScreen {
    inner: StillFrames,
    frames: u32,
    pause: fn(u32) -> Duration,
}

impl FrameSource for SlowScreen {
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn start(&mut self) -> Result<(), String> {
        self.inner.start()
    }
    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        self.frames += 1;
        std::thread::sleep((self.pause)(self.frames));
        self.inner.latest()
    }
    fn stop(&mut self) {
        self.inner.stop()
    }
}

/// A screen of one colour, as whichever kind of frame is asked for.
struct PlainScreen {
    size: (u32, u32),
    format: FrameFormat,
    offers_nv12: bool,
}

/// Orange, and what the graphics card makes of it: BT.709, video range.
const ORANGE: [u8; 3] = [255, 102, 0];
const ORANGE_YUV: [u8; 3] = [125, 68, 199];

impl FrameSource for PlainScreen {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn prefer(&mut self, format: FrameFormat) {
        if self.offers_nv12 {
            self.format = format;
        }
    }
    fn format(&self) -> FrameFormat {
        self.format
    }
    fn start(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        let pixels = (self.size.0 * self.size.1) as usize;
        let ([r, g, b], [y, u, v]) = (ORANGE, ORANGE_YUV);
        Some(Arc::new(match self.format {
            FrameFormat::Bgra => [b, g, r, 255].repeat(pixels),
            FrameFormat::Nv12 => [vec![y; pixels], [u, v].repeat(pixels / 4)].concat(),
        }))
    }
    fn stop(&mut self) {}
}

/// A recording plays in the colours of the screen, whichever way the frames come, in one
/// pass or two. ffmpeg counted an HD video by the rule for SD and did not say so: orange
/// (255, 102, 0) played as (255, 111, 0), pure green as (0, 216, 0).
#[test]
fn a_recording_has_the_colours_of_the_screen() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let (h264, animation) = (FFmpegVideoCodec::libx264, FFmpegVideoCodec::gif);
    for (offers_nv12, codec, two_pass) in [
        (false, h264, false),
        (true, h264, false),
        (false, h264, true),
        (true, h264, true),
        (true, animation, true),
    ] {
        let what = format!("nv12 {offers_nv12}, {codec:?}, two passes {two_pass}");
        let dir = tempfile::tempdir().unwrap();
        let mut params = params(dir.path(), codec, two_pass);
        params.ffmpeg.x264_CRF = 10;
        params.duration = 0.4;
        params.frames = Arc::new(move |rect: IRect, _cursor: bool| {
            Ok(Box::new(PlainScreen {
                size: (rect.width as u32, rect.height as u32),
                format: FrameFormat::Bgra,
                offers_nv12,
            }) as Box<dyn FrameSource>)
        });
        let control = RecorderControl::new(IRect::new(0, 0, 1280, 720), 0.4);
        let outcome = run_session(params, control);
        assert_eq!(outcome.error, None, "{what}");
        let path = outcome.path.expect("a file");
        // As a player shows an HD video.
        let output = std::process::Command::new(ffmpeg().unwrap())
            .arg("-i")
            .arg(&path)
            .args(["-frames:v", "1", "-vf", "scale=in_color_matrix=bt709"])
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        let about = String::from_utf8_lossy(&output.stderr);
        let says = about.contains("(tv, bt709/bt709/iec61966-2-1");
        assert!(says || codec == animation, "{what}: {about}");
        let middle = (360 * 1280 + 640) * 3;
        let shown = &output.stdout[middle..middle + 3];
        let off = shown.iter().zip(ORANGE).map(|(a, b)| a.abs_diff(b)).max();
        assert!(off.unwrap() <= 2, "{what}: {shown:?}");
    }
}

/// The length ffmpeg reads in a file, in seconds.
fn length(path: &std::path::Path) -> f64 {
    let output = std::process::Command::new(ffmpeg().unwrap())
        .args(["-hide_banner", "-i"])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    let rest = text.split("Duration: ").nth(1).expect(&text);
    let time = modlight_core::recording::ffmpeg::parse_time(rest.split(',').next().unwrap());
    time.expect(&text).as_secs_f64()
}

/// A computer that cannot take every frame in time leaves some out; the video is as long
/// as the recording was. Its frames were counted instead, so it was shorter, played too
/// fast and ran ahead of the sound. A set length is kept as well: it used to go on until
/// it had all its frames.
#[test]
fn a_recording_that_falls_behind_is_as_long_as_it_took() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    for duration in [0.0, 2.0] {
        let dir = tempfile::tempdir().unwrap();
        let mut params = params(dir.path(), FFmpegVideoCodec::libx264, false);
        params.fps = 30;
        params.duration = duration;
        // A third of the frames it should take.
        params.frames = Arc::new(|rect: IRect, _cursor: bool| {
            let picture = RgbaImage::from_pixel(
                rect.width as u32,
                rect.height as u32,
                Rgba([90, 120, 160, 255]),
            );
            Ok(Box::new(SlowScreen {
                inner: StillFrames::new(&picture),
                frames: 0,
                pause: |_| Duration::from_millis(100),
            }) as Box<dyn FrameSource>)
        });
        let control = RecorderControl::new(IRect::new(0, 0, 64, 48), duration);
        let running = {
            let control = control.clone();
            std::thread::spawn(move || run_session(params, control))
        };
        wait_for(&control, RecordingStatus::Recording);
        let started = std::time::Instant::now();
        if duration == 0.0 {
            std::thread::sleep(Duration::from_secs(2));
            control.start_stop();
        }
        let outcome = running.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        let seconds = length(&outcome.path.expect("a file"));
        assert!((1.7..2.5).contains(&seconds), "{seconds} s long");
    }
}

/// The computer slept while it recorded, and the video goes on where it was: every frame
/// carries the time it came at, and ffmpeg filled the hours of a closed lid with the last
/// picture before them. (The script makes the longest gap one second; a minute is too long
/// for a test.)
#[cfg(unix)]
#[test]
fn a_computer_that_slept_leaves_no_still_picture() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = script(
        dir.path(),
        "ffmpeg",
        &format!(
            "for arg do\n  shift\n  [ \"$last\" = -dts_error_threshold ] && arg=1\n  \
             last=$arg\n  set -- \"$@\" \"$arg\"\ndone\nexec '{}' \"$@\"\n",
            real.display()
        ),
    );
    let mut params = params_with(dir.path(), ffmpeg, FFmpegVideoCodec::libx264, false);
    params.duration = 0.0;
    params.frames = Arc::new(|rect: IRect, _cursor: bool| {
        let size = (rect.width as u32, rect.height as u32);
        let picture = RgbaImage::from_pixel(size.0, size.1, Rgba([90, 120, 160, 255]));
        Ok(Box::new(SlowScreen {
            inner: StillFrames::new(&picture),
            frames: 0,
            pause: |frame| Duration::from_secs(if frame == 15 { 3 } else { 0 }),
        }) as Box<dyn FrameSource>)
    });
    let control = RecorderControl::new(IRect::new(0, 0, 64, 48), 0.0);
    let running = {
        let control = control.clone();
        std::thread::spawn(move || run_session(params, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_secs(5));
    control.start_stop();
    let outcome = running.join().unwrap();
    assert_eq!(outcome.error, None);
    // Half a second before the gap, and what came after it: less on a busy computer.
    let seconds = length(&outcome.path.expect("a file"));
    assert!((0.7..3.0).contains(&seconds), "{seconds} s long");
}

/// The real ffmpeg behind a script that puts something else in the place of the
/// microphone called "Test microphone": `microphone` is shell that sets `$input` to
/// arguments of ffmpeg (without spaces in them).
#[cfg(unix)]
fn ffmpeg_with_a_microphone(dir: &std::path::Path, microphone: &str) -> PathBuf {
    script(
        dir,
        "ffmpeg",
        &format!(
            "input=''\n\
             case \"$*\" in *':Test microphone'*)\n{microphone}\n;; esac\n\
             left=$#\n\
             while [ $left -gt 0 ]; do\n\
               arg=$1; shift; left=$((left - 1))\n\
               case \"$arg\" in\n\
                 -f) if [ \"$1\" = avfoundation ] || [ \"$1\" = dshow ]; then\n\
                       shift 4; left=$((left - 4)); set -- \"$@\" $input\n\
                     else set -- \"$@\" \"$arg\"; fi ;;\n\
                 ':Test microphone') ;;\n\
                 *) set -- \"$@\" \"$arg\" ;;\n\
               esac\n\
             done\n\
             exec '{}' \"$@\"\n",
            ffmpeg().unwrap().display()
        ),
    )
}

/// What kinds of streams a file has, by ffprobe.
#[cfg(unix)]
fn streams(path: &std::path::Path) -> Vec<String> {
    // (The component is one file, without it.)
    let probe = ["/opt/homebrew/bin/ffprobe", "/usr/local/bin/ffprobe"]
        .map(PathBuf::from)
        .into_iter()
        .chain(ffmpeg().map(|ffmpeg| ffmpeg.with_file_name("ffprobe")))
        .find(|probe| probe.is_file())
        .expect("ffprobe");
    let output = std::process::Command::new(probe)
        .args(["-v", "error", "-show_entries", "stream=codec_type"])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.lines().map(str::to_owned).collect()
}

/// Stop ends a recording of the screen with a microphone, and both are in it, equally
/// long. The microphone never ends, and ffmpeg waited for that: the recording was never
/// finished, and with the app closed ffmpeg went on listening.
#[cfg(target_os = "macos")]
#[test]
fn a_recording_with_a_microphone_ends_when_it_is_stopped() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    for recent in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let tool = ffmpeg_with_a_microphone(tools.path(), "input='-f lavfi -re -i sine=440'");
        let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
        p.recent_ffmpeg = recent && is_recent(&ffmpeg().unwrap());
        p.ffmpeg.AudioSource = "Test microphone".into();
        p.duration = 0.0;
        let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
        let worker = {
            let control = control.clone();
            std::thread::spawn(move || run_session(p, control))
        };
        wait_for(&control, RecordingStatus::Recording);
        std::thread::sleep(Duration::from_millis(1500));
        let asked = std::time::Instant::now();
        control.start_stop();
        let outcome = worker.join().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(4), "{asked:?}");
        assert_eq!(outcome.error, None);
        let path = outcome.path.expect("the recording");
        assert_eq!(streams(&path), ["video", "audio"]);
        assert!(length(&path) >= 1.0, "{} s long", length(&path));
        assert!(mp4::layout(&path).unwrap().is_in_order());
        assert!(!control.snapshot().microphone_gone);
    }
}

/// A WebM or an AVI with the sound of a microphone, whichever codec is chosen for it. ffmpeg
/// refused these ("Only VP8 or VP9 or AV1 video and Vorbis or Opus audio ... are supported
/// for WebM"), the first two of them with nothing chosen but the video's codec.
#[cfg(target_os = "macos")]
#[test]
fn a_recording_has_sound_its_file_can_hold() {
    use FFmpegVideoCodec::{libvpx, libvpx_vp9, libxvid};
    use modlight_core::recording::options::FFmpegAudioCodec::{
        libmp3lame, libopus, libvoaacenc, libvorbis,
    };
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    assert_eq!(FFmpegOptions::default().AudioCodec, libvoaacenc);
    let takes = [
        (libvpx, libvoaacenc),
        (libvpx_vp9, libvoaacenc),
        (libvpx_vp9, libmp3lame),
        (libvpx_vp9, libvorbis),
        (libxvid, libvoaacenc),
        (libxvid, libopus),
        (libxvid, libvorbis),
    ];
    for two_pass in [false, true] {
        std::thread::scope(|scope| {
            for (codec, sound) in takes {
                scope.spawn(move || {
                    let what = format!("{codec:?}, {sound:?}, two passes {two_pass}");
                    let dir = tempfile::tempdir().unwrap();
                    let tools = tempfile::tempdir().unwrap();
                    let microphone = "input='-f lavfi -re -i sine=440'";
                    let tool = ffmpeg_with_a_microphone(tools.path(), microphone);
                    let mut p = params_with(dir.path(), tool, codec, two_pass);
                    p.recent_ffmpeg = is_recent(&ffmpeg().unwrap());
                    p.ffmpeg.AudioSource = "Test microphone".into();
                    p.ffmpeg.AudioCodec = sound;
                    let control = RecorderControl::new(IRect::new(0, 0, 64, 48), p.duration);
                    let outcome = run_session(p, control);
                    assert_eq!(outcome.error, None, "{what}");
                    let path = outcome.path.expect(&what);
                    assert_eq!(streams(&path), ["video", "audio"], "{what}");
                });
            }
        });
    }
}

/// Headphones go back into their case during a recording: the picture goes on without
/// the sound, and all of it is one file. ffmpeg waits for a silent microphone with the
/// picture as well: whatever came after was lost, and Stop did nothing.
#[cfg(target_os = "macos")]
#[test]
fn a_recording_goes_on_without_a_microphone_that_is_gone() {
    if !ffmpeg().is_some_and(|ffmpeg| is_recent(&ffmpeg)) {
        eprintln!("no recent ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    // A second of sound and then nothing more, though it stays open; the second time there
    // is no such device.
    let once = tools.path().join("once");
    let sound = tools.path().join("sound");
    let tool = ffmpeg_with_a_microphone(
        tools.path(),
        &format!(
            "if [ -e '{once}' ]; then echo 'Audio device not found' >&2; exit 1; fi\n\
             touch '{once}'; mkfifo '{sound}'\n\
             (head -c 96000 /dev/zero; exec sleep 20) > '{sound}' 2> /dev/null &\n\
             input='-f s16le -ar 48000 -ac 1 -i {sound}'",
            once = once.display(),
            sound = sound.display(),
        ),
    );
    let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
    p.recent_ffmpeg = true;
    p.ffmpeg.AudioSource = "Test microphone".into();
    p.duration = 0.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    for _ in 0..600 {
        let now = control.snapshot();
        if now.microphone_gone && now.status == RecordingStatus::Recording {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(control.snapshot().microphone_gone);
    assert_eq!(control.status(), RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(2500));
    control.start_stop();
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.error, None);
    let path = outcome.path.expect("the recording");
    // The second that had its sound (less what was not on the disk yet), and the rest.
    assert!(length(&path) >= 1.5, "{} s long", length(&path));
    assert_eq!(streams(&path)[0], "video");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(
        control.parts_ended(),
        1,
        "one recording, however many files"
    );
}

/// ffmpeg dies in the middle of a recording (killed here; a full disk does the same): what
/// had been recorded plays, and is delivered with the reason. Upstream deleted it, and
/// could not have played it.
#[cfg(unix)]
#[test]
fn a_recording_that_breaks_off_is_kept() {
    if !ffmpeg().is_some_and(|ffmpeg| is_recent(&ffmpeg)) {
        eprintln!("no recent ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let pid = tools.path().join("pid");
    let tool = script(
        tools.path(),
        "ffmpeg",
        &format!(
            "case \"$*\" in *pipe:0*) echo $$ > '{}' ;; esac\nexec '{}' \"$@\"\n",
            pid.display(),
            ffmpeg().unwrap().display()
        ),
    );
    let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
    p.recent_ffmpeg = true;
    p.duration = 0.0;
    let (control, worker) = paused(p, IRect::new(0, 0, 32, 32));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(3200));
    let pid = std::fs::read_to_string(&pid).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", pid.trim()])
        .status()
        .unwrap();
    assert!(killed.success());
    let outcome = worker.join().unwrap();
    assert!(outcome.error.is_some());
    assert!(!outcome.aborted);
    let path = outcome.path.expect("what was recorded");
    // The part before the pause and the one that broke off, less its last second.
    assert!(length(&path) >= 1.8, "{} s long", length(&path));
    assert!(mp4::layout(&path).unwrap().is_in_order());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// The disk fills up under a WebM, or sound alone: what is there plays as far as it goes and
/// is kept, with the reason. Only an MP4 was; an hour of the others was deleted. With nothing
/// but the head of a file there is no recording.
#[cfg(unix)]
#[test]
fn what_needs_no_index_is_kept_when_it_breaks_off() {
    for (size, kept) in [(5000, true), (400, false)] {
        let dir = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let tool = script(
            tools.path(),
            "ffmpeg",
            &format!(
                "for last; do :; done\nhead -c 9000 > /dev/null\n\
                 head -c {size} /dev/zero > \"$last\"\n\
                 echo 'No space left on device' >&2\nexit 1\n"
            ),
        );
        let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libvpx_vp9, false);
        p.duration = 0.0;
        let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
        let outcome = run_session(p, control);
        let error = outcome.error.expect("why it ended");
        assert!(error.contains("No space left on device"), "{error}");
        let file = dir.path().join("clip.webm");
        assert_eq!(outcome.path, kept.then(|| file.clone()));
        assert_eq!(file.exists(), kept);
    }
}

/// ffmpeg fails over the end of the file, after Stop. What plays is made sound and is the
/// recording. What does not is no recording to upload: the reason is shown, and the file
/// stays where it is. Both were handed on as they lay there, and nothing was said.
#[cfg(unix)]
#[test]
fn a_recording_that_fails_at_its_end_is_repaired_or_reported() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let tools = tempfile::tempdir().unwrap();
    let sample = tools.path().join("sample.mp4");
    let made = std::process::Command::new(&real)
        .args(["-v", "error", "-f", "lavfi", "-i", "color=red:s=32x32:r=15"])
        .args(["-t", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .args(["-movflags", "+frag_keyframe+delay_moov", "-frag_duration"])
        .args(["1000000", "-y"])
        .arg(&sample)
        .status()
        .unwrap();
    assert!(made.success());
    let bytes = std::fs::read(&sample).unwrap();
    let last = bytes.windows(4).rposition(|w| w == b"moof").unwrap();
    let index = bytes.windows(4).position(|w| w == b"moov").unwrap();
    for (cut, plays) in [(last + 60, true), (index + 60, false)] {
        std::fs::write(&sample, &bytes[..cut]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let tool = script(
            tools.path(),
            "ffmpeg",
            &format!(
                "for last; do :; done\ncat > /dev/null\ncp '{}' \"$last\"\n\
                 echo 'No space left on device' >&2\nexit 1\n",
                sample.display()
            ),
        );
        let mut p = params_with(dir.path(), tool, FFmpegVideoCodec::libx264, false);
        p.duration = 0.0;
        let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 0.0);
        let worker = {
            let control = control.clone();
            std::thread::spawn(move || run_session(p, control))
        };
        wait_for(&control, RecordingStatus::Recording);
        control.start_stop();
        let outcome = worker.join().unwrap();
        let file = dir.path().join("clip.mp4");
        assert!(!outcome.aborted);
        if plays {
            assert_eq!(outcome.error, None);
            assert_eq!(outcome.path, Some(file.clone()));
            assert!(length(&file) > 1.0, "{} s long", length(&file));
        } else {
            let error = outcome.error.expect("why there is no recording");
            assert!(error.contains("No space left on device"), "{error}");
            assert!(error.contains(&file.display().to_string()), "{error}");
            assert_eq!(outcome.path, None);
            assert_eq!(std::fs::metadata(&file).unwrap().len(), cut as u64);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// What an ffmpeg that got to its end leaves of a second pass is taken for finished, in every
/// format there is an encoder for here; the same file with its end missing is not.
#[cfg(unix)]
#[test]
fn a_second_pass_finished_without_the_app_is_the_recording() {
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let make = |to: &std::path::Path| {
        std::process::Command::new(&real)
            .args(["-v", "quiet", "-nostdin", "-f", "lavfi"])
            .args(["-i", "testsrc2=s=64x48:r=15:d=0.5", "-y"])
            .arg(to)
            .status()
            .unwrap()
            .success()
    };
    let check = |extension: &str, finished: bool| {
        let dir = tempfile::tempdir().unwrap();
        let notes = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.mp4");
        let second = dir.path().join(format!("second.{extension}"));
        if !(make(&first) && make(&second)) {
            eprintln!("no encoder for {extension}: skipped");
            return;
        }
        if !finished {
            // A length that is not known yet, where the format begins with it.
            let mut bytes = std::fs::read(&second).unwrap();
            match bytes.windows(4).position(|w| w == [0x18, 0x53, 0x80, 0x67]) {
                Some(segment) => bytes[segment + 5..segment + 12].fill(0xff),
                None => bytes.truncate(bytes.len() - 6),
            }
            std::fs::write(&second, bytes).unwrap();
        }
        // As after a restart: nobody waits for whoever may still write them.
        for file in [&first, &second] {
            let before = std::time::SystemTime::now() - Duration::from_secs(3600);
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(before).unwrap();
        }
        recovery::note(notes.path(), &first, Some(&second)).unwrap();
        let found = recovery::recover(None, &recovery::left_behind(notes.path()));
        let kept = if finished { &second } else { &first };
        assert_eq!(found, std::slice::from_ref(kept), "finished: {finished}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    };
    // Each asks which files are being written to, which can take the system seconds.
    for finished in [true, false] {
        std::thread::scope(|scope| {
            for extension in ["gif", "mp4", "webm", "avi", "apng", "webp"] {
                scope.spawn(move || check(extension, finished));
            }
        });
    }
}

/// The power goes in the middle of a recording that had a pause: ffmpeg is killed, and so is
/// whatever would have put its files together. The next start finds them by the note, and
/// makes one file of them that needs nothing more. A recording that ends well takes
/// its note along.
#[cfg(unix)]
#[test]
fn a_recording_a_power_cut_broke_off_is_brought_in() {
    let Some(real) = ffmpeg().filter(|ffmpeg| is_recent(ffmpeg)) else {
        eprintln!("no recent ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let notes = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.notes = Some(notes.path().to_path_buf());
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 1.0);
    let outcome = run_session(p, control);
    let whole = outcome.path.expect("a recording");
    let before = length(&whole);
    assert_eq!(recovery::left_behind(notes.path()), [outcome.note.unwrap()]);
    // As they lie there after the cut: the part before the pause, whole, and the one after
    // it with its last box half written.
    let first = dir.path().join("clip-concat.mp4");
    std::fs::rename(&whole, &first).unwrap();
    let broken = std::process::Command::new(&real)
        .args(["-v", "error", "-f", "lavfi", "-i", "color=red:s=32x32:r=15"])
        .args(["-t", "4", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .args(["-movflags", "+frag_keyframe+delay_moov", "-frag_duration"])
        .args(["1000000", "-y"])
        .arg(&whole)
        .status()
        .unwrap();
    assert!(broken.success());
    let bytes = std::fs::read(&whole).unwrap();
    let last = bytes.windows(4).rposition(|w| w == b"moof").unwrap();
    std::fs::write(&whole, &bytes[..last + 100]).unwrap();
    assert!(mp4::layout(&whole).unwrap().unfinished);
    std::fs::write(dir.path().join("clip-temp.mp4"), b"half of something").unwrap();

    let found = recovery::recover(Some(&real), &recovery::left_behind(notes.path()));
    assert_eq!(found, std::slice::from_ref(&whole));
    assert!(mp4::layout(&whole).unwrap().is_in_order());
    let both = length(&whole);
    assert!(both >= before + 2.5, "{before} s, then {both} s long");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(recovery::left_behind(notes.path()), Vec::<PathBuf>::new());

    // An aborted recording leaves no note either.
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.notes = Some(notes.path().to_path_buf());
    p.start_delay = 5.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 1.0);
    control.abort();
    assert!(run_session(p, control).aborted);
    assert_eq!(recovery::left_behind(notes.path()), Vec::<PathBuf>::new());
}

/// Once a GIF is being made of what was recorded, the recording is over, and its frame, clock
/// and buttons are gone from the screen. ffmpeg says "started" of its second run as well, and
/// that was taken for a recording that had started: they came back, with the clock at zero and
/// running, and with buttons that did nothing (Stop, Pause) or threw the recording away.
#[cfg(unix)]
#[test]
fn a_recording_does_not_start_again_while_it_is_encoded() {
    use modlight_core::recording::session::RecordState;
    let Some(real) = ffmpeg() else {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    // The second run does its work and stays a while, as it does with a longer recording.
    let real = real.display();
    let slow = script(
        tools.path(),
        "ffmpeg",
        &format!(
            "case \"$*\" in\n  *palette*) '{real}' \"$@\"; ended=$?; sleep 0.8; exit $ended ;;\nesac\n\
             exec '{real}' \"$@\"\n"
        ),
    );
    let params = params_with(dir.path(), slow, FFmpegVideoCodec::gif, true);
    let control = RecorderControl::new(IRect::new(0, 0, 40, 30), 1.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(params, control))
    };
    let mut seen = Vec::new();
    while !worker.is_finished() {
        let now = control.snapshot();
        if !now.finished && seen.last() != Some(&now.state) {
            seen.push(now.state);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let outcome = worker.join().unwrap();
    assert_eq!(outcome.error, None);
    assert!(outcome.path.is_some());
    assert_eq!(seen.last(), Some(&RecordState::Encoding), "{seen:?}");
    let recordings = seen
        .iter()
        .filter(|state| **state == RecordState::AfterRecordingStart);
    assert_eq!(recordings.count(), 1, "{seen:?}");
}

/// A recording of a set length has that length, paused or not: after a pause it goes on for
/// what is left. It began to count anew there, on the clock and in ffmpeg: ten seconds with a
/// pause after four of them became fourteen. (Upstream's do.)
#[test]
fn a_set_length_counts_on_after_a_pause() {
    if ffmpeg().is_none() {
        eprintln!("no ffmpeg on this computer: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut p = params(dir.path(), FFmpegVideoCodec::libx264, false);
    p.duration = 3.0;
    let control = RecorderControl::new(IRect::new(0, 0, 32, 32), 3.0);
    let worker = {
        let control = control.clone();
        std::thread::spawn(move || run_session(p, control))
    };
    wait_for(&control, RecordingStatus::Recording);
    std::thread::sleep(Duration::from_millis(2000));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Paused);
    std::thread::sleep(Duration::from_millis(300));
    control.pause_resume();
    wait_for(&control, RecordingStatus::Recording);
    let text = RecorderControl::timer_text(&control.snapshot());
    assert!(text.as_str() < "00:01:50", "the clock shows {text}");
    let outcome = worker.join().unwrap();
    let path = outcome.path.expect("one joined file");
    let length = length(&path);
    assert!((2.5..3.6).contains(&length), "{length} seconds");
}
