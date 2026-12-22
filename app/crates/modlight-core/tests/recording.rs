//! Screen recording end to end with a real ffmpeg and a fake screen: frames of a still
//! picture go through the pipe, ffmpeg writes an MP4, and a GIF through the lossless
//! first pass and the palette pass. Skipped when no ffmpeg is installed on this computer
//! (the app itself uses the one from the Components window): on a Mac Homebrew's, on
//! Windows the one `MODLIGHT_TEST_FFMPEG` names or an `ffmpeg.exe` on the PATH.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use image::{Rgba, RgbaImage};
use modlight_core::capture::geometry::IRect;
use modlight_core::recording::options::{FFmpegOptions, FFmpegPaletteUseDither, FFmpegVideoCodec};
use modlight_core::recording::session::{
    FrameSource, FrameSourceFactory, RecorderControl, RecordingStatus, SessionParams, StillFrames,
    run_session,
};

#[cfg(not(windows))]
fn ffmpeg() -> Option<PathBuf> {
    ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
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

/// An ffmpeg that does not answer `q` is killed on the third request to stop, as
/// upstream's `FFmpegCLIManager.Close` does, and never before.
#[cfg(unix)]
#[test]
fn a_camera_recording_that_will_not_stop_is_killed_on_the_third_request() {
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
    std::thread::sleep(Duration::from_millis(400));
    assert!(!worker.is_finished(), "killed after two requests to stop");
    control.abort();
    let outcome = worker.join().unwrap();
    assert!(outcome.aborted);
    assert!(started.elapsed() < Duration::from_secs(10));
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
