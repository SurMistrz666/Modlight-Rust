//! One screen recording from start to file (`ScreenRecordManager.StartRecording`'s
//! background half and `ScreenRecorder`), with the controls the recording window and the
//! hotkeys work (`ScreenRecordWindow`: start/stop, pause/resume, restart, abort).
//!
//! The window never touches ffmpeg: it flips [`RecorderControl`], and the session thread
//! reads it, exactly as upstream's form and its `RecordResetEvent` do.

use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use super::args::{FrameFormat, RecordingInput, ScreenRecordingOptions, gif_encode_args};
use super::ffmpeg::{FFmpegListener, FFmpegRun, concatenate, put_in_order, run};
use super::options::{FFmpegOptions, FFmpegVideoCodec};
use crate::capture::geometry::IRect;
use crate::l10n::{Arg, format, port, t};
use crate::tasks::naming::unique_file_path;

/// `ScreenRecordingStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingStatus {
    Waiting,
    Working,
    Recording,
    Paused,
    Stopped,
    Aborted,
}

/// `ScreenRecordState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordState {
    Waiting,
    BeforeStart,
    AfterStart,
    AfterRecordingStart,
    RecordingEnd,
    Encoding,
}

/// A stopwatch that can be paused (`Stopwatch`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Stopwatch {
    started: Option<Instant>,
    elapsed: Duration,
}

impl Stopwatch {
    pub fn start(&mut self) {
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
    }

    pub fn stop(&mut self) {
        if let Some(started) = self.started.take() {
            self.elapsed += started.elapsed();
        }
    }

    pub fn reset(&mut self) {
        self.started = None;
        self.elapsed = Duration::ZERO;
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed + self.started.map(|s| s.elapsed()).unwrap_or_default()
    }

    pub fn is_running(&self) -> bool {
        self.started.is_some()
    }
}

/// What the window shows and the session reads.
#[derive(Clone, Debug)]
pub struct ControlState {
    pub status: RecordingStatus,
    pub state: RecordState,
    pub timer: Stopwatch,
    pub is_countdown: bool,
    pub countdown: Duration,
    /// The recording's fixed length, seconds (zero: until stopped).
    pub duration: f64,
    /// Encoding progress, 0 to 100.
    pub progress: Option<i32>,
    pub restart_requested: bool,
    /// The recorded area, which the timer handle may move before recording starts.
    pub region: IRect,
    /// The session is over (the window closes).
    pub finished: bool,
    /// Abort was asked for. Final: a status the session sets afterwards (ffmpeg saying it
    /// has started) does not undo it.
    pub aborted: bool,
    /// How many passes of the recording loop have ended (a pause, the stop, an abort):
    /// upstream plays "action completed" at each, and the window does.
    pub parts_ended: u32,
    /// The part that is starting or running follows a pause.
    pub resumed: bool,
    /// Stop was pressed while such a part was starting: it ends as soon as it has begun.
    pub stop_on_start: bool,
    /// The microphone stopped delivering sound, and the recording goes on without it.
    pub microphone_gone: bool,
}

/// The switches between the recording window and the session thread.
pub struct RecorderControl {
    state: Mutex<ControlState>,
    /// `RecordResetEvent`.
    reset: Mutex<bool>,
    signal: Condvar,
    /// How often ffmpeg has been asked to finish (`StopRequested`) since the current part
    /// began: each request is one `FFmpegCLIManager.Close`, and the third kills it.
    stop: AtomicU32,
}

/// Seconds from a settings file as a `Duration`: one too large for a timer is the
/// longest there is, and anything that is not a positive number is none.
fn seconds(value: f64) -> Duration {
    if value > 0.0 {
        Duration::try_from_secs_f64(value).unwrap_or(Duration::MAX)
    } else {
        Duration::ZERO
    }
}

/// The start delay as upstream waits it: `(int)(ScreenRecordStartDelay * 1000)`
/// milliseconds, and none when that is not a positive `int`.
fn start_delay(value: f64) -> Duration {
    let milliseconds = value * 1000.0;
    if milliseconds >= 1.0 && milliseconds <= i32::MAX as f64 {
        Duration::from_millis(milliseconds as u64)
    } else {
        Duration::ZERO
    }
}

impl RecorderControl {
    pub fn new(region: IRect, duration: f64) -> Arc<RecorderControl> {
        Arc::new(RecorderControl {
            state: Mutex::new(ControlState {
                status: RecordingStatus::Waiting,
                state: RecordState::Waiting,
                timer: Stopwatch::default(),
                is_countdown: false,
                countdown: Duration::ZERO,
                duration,
                progress: None,
                restart_requested: false,
                region,
                finished: false,
                aborted: false,
                parts_ended: 0,
                resumed: false,
                stop_on_start: false,
                microphone_gone: false,
            }),
            reset: Mutex::new(false),
            signal: Condvar::new(),
            stop: AtomicU32::new(0),
        })
    }

    pub fn snapshot(&self) -> ControlState {
        self.state.lock().unwrap().clone()
    }

    /// The clock stands still at `at`: for a picture of the toolbar that is to look the same
    /// however long a busy computer takes to draw it.
    pub fn hold_timer(&self, at: Duration) {
        self.state.lock().unwrap().timer = Stopwatch {
            started: None,
            elapsed: at,
        };
    }

    pub fn status(&self) -> RecordingStatus {
        self.state.lock().unwrap().status
    }

    fn set_status(&self, status: RecordingStatus) {
        self.state.lock().unwrap().status = status;
    }

    fn set_event(&self) {
        *self.reset.lock().unwrap() = true;
        self.signal.notify_all();
    }

    fn reset_event(&self) {
        *self.reset.lock().unwrap() = false;
    }

    /// Wait for the event; with a timeout, false when it ran out.
    fn wait_event(&self, timeout: Option<Duration>) -> bool {
        let mut set = self.reset.lock().unwrap();
        match timeout {
            None => {
                while !*set {
                    set = self.signal.wait(set).unwrap();
                }
                true
            }
            Some(timeout) => {
                let deadline = Instant::now() + timeout;
                while !*set {
                    let now = Instant::now();
                    if now >= deadline {
                        return false;
                    }
                    set = self.signal.wait_timeout(set, deadline - now).unwrap().0;
                }
                true
            }
        }
    }

    fn request_stop(&self) {
        self.stop.fetch_add(1, Ordering::SeqCst);
    }

    pub fn stop_requested(&self) -> bool {
        self.stop_requests() > 0
    }

    /// How often ffmpeg was asked to finish since the current part began.
    pub fn stop_requests(&self) -> u32 {
        self.stop.load(Ordering::SeqCst)
    }

    /// Whether Abort was pressed (or its hotkey), whatever the status says now.
    pub fn is_aborted(&self) -> bool {
        self.state.lock().unwrap().aborted
    }

    /// The part the session is about to record begins, when the status still allows
    /// it (`Waiting` or `Paused`, and no abort): `ChangeState(AfterStart)` and a fresh
    /// count of stop requests, in one step, so an abort pressed at that very moment is
    /// not undone by it. Returns the status the part began from.
    fn begin_part(&self) -> Option<RecordingStatus> {
        let mut state = self.state.lock().unwrap();
        let from = state.status;
        if state.aborted || !matches!(from, RecordingStatus::Waiting | RecordingStatus::Paused) {
            return None;
        }
        state.state = RecordState::AfterStart;
        state.status = RecordingStatus::Working;
        state.resumed = from == RecordingStatus::Paused;
        state.stop_on_start = false;
        self.stop.store(0, Ordering::SeqCst);
        Some(from)
    }

    /// `StartStopRecording`. Not upstream: pressed right after Resume, before the next
    /// part has begun, it was an abort like at the very start, and everything recorded
    /// before the pause was deleted. It ends the recording there instead.
    pub fn start_stop(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if state.status == RecordingStatus::Working && state.resumed {
                state.stop_on_start = true;
                return;
            }
        }
        match self.status() {
            RecordingStatus::Working => self.abort(),
            RecordingStatus::Recording => {
                self.set_status(RecordingStatus::Stopped);
                self.request_stop();
            }
            RecordingStatus::Paused => {
                self.set_status(RecordingStatus::Stopped);
                self.set_event();
            }
            _ => self.set_event(),
        }
    }

    /// End the recording now and keep it, waiting no longer than `limit` for its file: for
    /// an app that is being closed from outside. Whether nothing is left to wait for.
    pub fn finish_within(&self, limit: Duration) -> bool {
        if matches!(
            self.status(),
            RecordingStatus::Recording | RecordingStatus::Paused | RecordingStatus::Working
        ) {
            self.start_stop();
        }
        let from = Instant::now();
        while !self.snapshot().finished {
            if from.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// `PauseResumeRecording`.
    pub fn pause_resume(&self) {
        if self.status() == RecordingStatus::Recording {
            self.set_status(RecordingStatus::Paused);
            self.reset_event();
            self.request_stop();
        } else {
            self.set_event();
        }
    }

    /// The recording goes on in a new part, as after a pause nobody made, unless a button
    /// was pressed meanwhile. `duration`: what is left of a fixed length.
    fn go_on(&self, microphone_gone: bool, duration: f64) {
        {
            let mut state = self.state.lock().unwrap();
            state.microphone_gone |= microphone_gone;
            state.duration = duration;
            match state.status {
                // Stop was pressed while the part had not begun: nothing more is to come.
                RecordingStatus::Working if state.stop_on_start => {
                    state.status = RecordingStatus::Stopped;
                    return;
                }
                RecordingStatus::Recording | RecordingStatus::Working => {
                    state.status = RecordingStatus::Paused;
                }
                _ => return,
            }
        }
        self.set_event();
    }

    /// `AbortRecording`.
    pub fn abort(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.status = RecordingStatus::Aborted;
            state.aborted = true;
        }
        self.request_stop();
        self.set_event();
    }

    /// `RestartRecording`.
    pub fn restart(&self) {
        let stop_active = {
            let mut state = self.state.lock().unwrap();
            if !matches!(
                state.status,
                RecordingStatus::Recording | RecordingStatus::Paused
            ) {
                return;
            }
            let active = state.status == RecordingStatus::Recording;
            state.restart_requested = true;
            state.status = RecordingStatus::Waiting;
            state.timer.reset();
            state.is_countdown = false;
            active
        };
        if stop_active {
            self.request_stop();
        }
        self.set_event();
    }

    /// Whether Restart was pressed: then everything is as at the beginning, a fixed length
    /// (`duration`) too.
    fn consume_restart(&self, duration: f64) -> bool {
        let mut state = self.state.lock().unwrap();
        let restart = std::mem::take(&mut state.restart_requested);
        if restart {
            state.duration = duration;
            state.microphone_gone = false;
        }
        restart
    }

    /// Whether Stop waits for the part to begin.
    fn stops_on_start(&self) -> bool {
        self.state.lock().unwrap().stop_on_start
    }

    fn restart_requested(&self) -> bool {
        self.state.lock().unwrap().restart_requested
    }

    /// Move the recorded area (the window's timer handle, before recording starts).
    pub fn move_region(&self, region: IRect) {
        let mut state = self.state.lock().unwrap();
        if matches!(
            state.status,
            RecordingStatus::Waiting | RecordingStatus::Paused
        ) {
            state.region = region;
        }
    }

    /// `StartCountdown`.
    fn start_countdown(&self, delay: Duration) {
        let mut state = self.state.lock().unwrap();
        state.is_countdown = true;
        state.countdown = delay;
        state.timer.start();
    }

    /// `ChangeState`.
    pub fn change_state(&self, new_state: RecordState) {
        let mut state = self.state.lock().unwrap();
        state.state = new_state;
        match new_state {
            RecordState::AfterStart => state.status = RecordingStatus::Working,
            RecordState::AfterRecordingStart => {
                state.status = RecordingStatus::Recording;
                // `StartRecordingTimer`.
                if state.is_countdown {
                    state.timer.reset();
                    state.is_countdown = false;
                }
                if state.duration > 0.0 {
                    state.is_countdown = true;
                    state.countdown = seconds(state.duration);
                }
                state.timer.start();
                if std::mem::take(&mut state.stop_on_start) {
                    state.status = RecordingStatus::Stopped;
                    self.request_stop();
                }
            }
            RecordState::RecordingEnd => state.timer.stop(),
            _ => {}
        }
    }

    fn set_progress(&self, progress: i32) {
        self.state.lock().unwrap().progress = Some(progress);
    }

    fn finish(&self) {
        self.state.lock().unwrap().finished = true;
    }

    /// A pass of the recording loop ended (where upstream plays "action completed").
    fn part_ended(&self) {
        self.state.lock().unwrap().parts_ended += 1;
    }

    /// How many passes of the recording loop have ended so far.
    pub fn parts_ended(&self) -> u32 {
        self.state.lock().unwrap().parts_ended
    }

    /// What is left of a set length, for the part after a pause.
    fn set_duration(&self, left: f64) {
        self.state.lock().unwrap().duration = left;
    }

    /// The timer text, `mm:ss:ff` (`UpdateTimer`). Not upstream: `h:mm:ss:ff` from an hour on,
    /// where its clock begins at zero again.
    pub fn timer_text(state: &ControlState) -> String {
        let value = if state.is_countdown {
            state.countdown.saturating_sub(state.timer.elapsed())
        } else {
            state.timer.elapsed()
        };
        let total_ms = value.as_millis() as u64;
        let hours = (total_ms / 3_600_000).min(99);
        let minutes = (total_ms / 60_000) % 60;
        let seconds = (total_ms / 1000) % 60;
        let hundredths = (total_ms % 1000) / 10;
        let text = format!("{minutes:02}:{seconds:02}:{hundredths:02}");
        match hours {
            0 => text,
            _ => format!("{hours}:{text}"),
        }
    }
}

/// Frames of the screen for the pipe (DXGI Desktop Duplication, with GDI as the fallback,
/// on Windows; ScreenCaptureKit on a Mac; or a fake in QA).
pub trait FrameSource: Send {
    /// The frame size in pixels.
    fn size(&self) -> (u32, u32);
    /// Start delivering frames.
    fn start(&mut self) -> Result<(), String>;
    /// The newest frame, [`FrameFormat::bytes`] of them; `None` until the first one.
    fn latest(&mut self) -> Option<Arc<Vec<u8>>>;
    fn stop(&mut self);
    /// Deliver the frames as `format`, when the source can (before `start`).
    fn prefer(&mut self, _format: FrameFormat) {}
    /// How the frames hold their pixels.
    fn format(&self) -> FrameFormat {
        FrameFormat::Bgra
    }
    /// Deliver frames of this size instead, scaled, when the source can (before
    /// `start`): the parts of one recording are joined without encoding them again, so
    /// they must be equally large even when the area moved to a screen of another scale.
    fn scale_to(&mut self, _size: (u32, u32)) {}
}

/// Makes a frame source for an area of the desktop.
pub type FrameSourceFactory =
    Arc<dyn Fn(IRect, bool) -> Result<Box<dyn FrameSource>, String> + Send + Sync>;

/// Everything a session needs, decided before it starts.
#[derive(Clone)]
pub struct SessionParams {
    pub ffmpeg_path: PathBuf,
    /// Whether it is of version 7.1 or later ([`super::ffmpeg::is_recent`]).
    pub recent_ffmpeg: bool,
    pub ffmpeg: FFmpegOptions,
    pub fps: i64,
    pub duration: f64,
    pub draw_cursor: bool,
    pub two_pass: bool,
    pub auto_start: bool,
    pub start_delay: f64,
    /// The recording's file (its extension is the codec's, or mp4 before a second pass).
    pub path: PathBuf,
    /// Where the second pass writes (`ProcessTwoPassEncoding`'s output).
    pub two_pass_output: PathBuf,
    pub frames: FrameSourceFactory,
    /// Where a note lies while this is on its way ([`super::recovery`]); none, no note.
    pub notes: Option<PathBuf>,
}

/// How a session ended.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionOutcome {
    /// The finished file, when there is one. With an `error`, what was recorded before
    /// the pause the failed part followed.
    pub path: Option<PathBuf>,
    pub aborted: bool,
    /// ffmpeg's output when it failed (shown in the output box upstream).
    pub error: Option<String>,
    /// The note of the finished file, for whoever takes that to take back
    /// ([`super::recovery::forget`]): left where it is, the next start of the app brings the
    /// recording into the history.
    pub note: Option<PathBuf>,
}

struct Listener {
    control: Arc<RecorderControl>,
}

impl FFmpegListener for Listener {
    fn encode_started(&self) {
        self.control.change_state(RecordState::AfterRecordingStart);
    }
}

/// The second pass only says how far it is. ffmpeg says "started" of that run too: heard as the
/// start of a recording, it brought the frame, the clock and the buttons back onto the screen.
struct Encoding {
    control: Arc<RecorderControl>,
}

impl FFmpegListener for Encoding {
    fn encode_progress(&self, percentage: f32) {
        self.control.set_progress(percentage as i32);
    }
}

/// `FileHelpers.AppendTextToFileName`.
pub fn append_to_file_name(path: &Path, text: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(ext) => format!("{stem}{text}.{}", ext.to_string_lossy()),
        None => format!("{stem}{text}"),
    };
    path.with_file_name(name)
}

/// How a part of a recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartEnd {
    /// When it was asked to, or at its fixed length.
    Done,
    /// The microphone delivers nothing any more (headphones that went back into their
    /// case), and ffmpeg waits for it with the picture as well. `begun`: something was
    /// recorded before.
    MicrophoneGone { begun: bool },
}

/// How long nothing may move in ffmpeg before it counts as stuck. Only while it is given
/// frames it does not take, or should have ended.
const STUCK_AFTER: Duration = Duration::from_secs(5);

/// The file of the parts before the last pause.
pub(super) fn concat_path(path: &Path) -> PathBuf {
    append_to_file_name(path, "-concat")
}

/// The file things are done in that are to take the recording's place.
pub(super) fn temp_path(path: &Path) -> PathBuf {
    append_to_file_name(path, "-temp")
}

/// A name for a new recording: `path`, or the next one that is free. Its parts and scratch
/// files have to be free too, as the start of a recording clears them away: those of one that
/// was cut off may still lie there under the same name, and are all there is of it.
pub fn free_path(path: &Path) -> PathBuf {
    let mut free = unique_file_path(path);
    let mut number = 1;
    while concat_path(&free).exists() || temp_path(&free).exists() {
        number += 1;
        free = unique_file_path(&append_to_file_name(path, &format!(" ({number})")));
    }
    free
}

/// Joins the part before a pause and the one after it, which takes the place of the second
/// one. `scratch` is the name of the new file until it is whole. Nothing is deleted before it
/// has its place: when that failed, both parts were gone and the new file was deleted too.
pub(super) fn join_parts(
    ffmpeg: &Path,
    first: &Path,
    second: &Path,
    scratch: &Path,
) -> Result<(), String> {
    let parts = [first.to_path_buf(), second.to_path_buf()];
    concatenate(ffmpeg, &parts, scratch, false)?;
    std::fs::rename(scratch, second).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(first);
    Ok(())
}

/// Gives a file that is to be kept a name of its own, `to` or the next free one. Where it is
/// now: under its old name when it cannot be renamed.
pub(super) fn set_aside(file: &Path, to: &Path) -> PathBuf {
    let free = unique_file_path(to);
    match std::fs::rename(file, &free) {
        Ok(()) => free,
        Err(error) => {
            log::warn!("{} keeps its name: {error}", file.display());
            file.to_path_buf()
        }
    }
}

/// One ffmpeg run of a recording, feeding frames when the input is the pipe. `again`: the
/// microphone was gone, and is given one more chance.
fn record_once(
    params: &SessionParams,
    options: &ScreenRecordingOptions,
    control: &Arc<RecorderControl>,
    again: bool,
) -> Result<PartEnd, String> {
    let args = options
        .ffmpeg_commands()
        .ok_or_else(|| "no video or audio source".to_string())?;
    let listener: Arc<dyn FFmpegListener> = Arc::new(Listener {
        control: control.clone(),
    });
    let pipe = options.input() == RecordingInput::Pipe;
    let mut source = if pipe {
        let mut source = (params.frames)(options.capture_area, options.draw_cursor)?;
        source.scale_to(options.frame_size);
        source.prefer(options.frame_format);
        source.start()?;
        // The first frame is there before ffmpeg is: a microphone is opened first of all,
        // and the picture is to begin with the sound, not to be waited for.
        if let Err(error) = wait_for_the_first_frame(source.as_mut(), control) {
            source.stop();
            return Err(error);
        }
        Some(source)
    } else {
        None
    };
    let mut ffmpeg = match FFmpegRun::start(&params.ffmpeg_path, &args, pipe, false, listener) {
        Ok(ffmpeg) => ffmpeg,
        Err(error) => {
            // The capture started for it must not go on (a ScreenCaptureKit stream is
            // not stopped by letting go of it).
            if let Some(source) = source.as_mut() {
                source.stop();
            }
            return Err(error.to_string());
        }
    };
    let has_devices = !pipe || options.has_microphone_beside_the_screen();
    if has_devices || options.ffmpeg.UseCustomCommands {
        // ffmpeg's own camera and microphone input: it stops when `q` is typed, and only
        // then (the end of its standard input does not stop it). If the app exits first,
        // it is asked to finish then.
        ffmpeg.stop_at_exit();
    }

    // The frames have a thread of their own: an ffmpeg that does not take them holds up
    // whoever writes them, and Stop has to work all the same.
    let writing = Mutex::new(None);
    let microphone = options.has_microphone_beside_the_screen();
    let mut stuck = false;
    let fed = std::thread::scope(|scope| {
        let feeder = source.as_mut().map(|source| {
            let (stdin, writing) = (ffmpeg.take_stdin(), &writing);
            scope.spawn(move || feed(source.as_mut(), stdin, options, control, writing))
        });
        // One `Close` per request to stop, as upstream's: `q` (or the end of the frames),
        // `q` again, then a kill. Not more: after the `q` ffmpeg still writes the end of the
        // file, which for an MP4 moves its index to the front and takes a while for a long
        // recording.
        let mut closed = 0;
        let mut ending: Option<Instant> = None;
        while ffmpeg.is_running() {
            let requests = control.stop_requests();
            while closed < requests {
                ffmpeg.close();
                closed += 1;
            }
            if requests > 0 && (control.is_aborted() || control.restart_requested()) {
                // Not upstream: nothing of it is kept, so there is nothing to wait for.
                ffmpeg.kill();
            }
            let hurried = microphone && control.stops_on_start();
            if requests > 0 || hurried || feeder.as_ref().is_some_and(|f| f.is_finished()) {
                ending.get_or_insert_with(Instant::now);
            }
            // Only a microphone keeps ffmpeg from taking frames for good: a disk that has
            // to wake up is waited for. One that is being opened may have to wait for the
            // user, whom the system asks first; not the second time.
            let since = *writing.lock().unwrap_or_else(|e| e.into_inner());
            let waiting = ending.or(since.filter(|_| microphone));
            let idle = ffmpeg
                .idle()
                .or((again || hurried).then_some(Duration::MAX));
            if let (Some(waiting), Some(idle)) = (waiting, idle)
                && waiting.elapsed().min(idle) >= STUCK_AFTER
                && options.ends_with_the_last_frame()
            {
                stuck = true;
                ffmpeg.give_up();
            }
            std::thread::sleep(Duration::from_millis(if ending.is_some() {
                10
            } else {
                50
            }));
        }
        feeder.map(|feeder| feeder.join().unwrap_or_default())
    });
    if let Some(source) = source.as_mut() {
        source.stop();
    }
    let (ok, output) = ffmpeg.wait();
    if stuck {
        log::warn!("ffmpeg stood still and was ended");
        let is_mp4 = options.recent_ffmpeg && has_index_of_its_own(&options.output_path);
        let kept = match is_mp4 {
            true => save_what_plays(&options.output_path),
            false => options.output_path.exists(),
        };
        if !kept {
            let _ = std::fs::remove_file(&options.output_path);
        }
        let begun = fed.is_some_and(|fed| fed.frames > 0);
        return if microphone && !control.stop_requested() {
            Ok(PartEnd::MicrophoneGone { begun })
        } else if kept {
            Ok(PartEnd::Done)
        } else {
            Err(output)
        };
    }
    if !ok {
        return Err(output);
    }
    match fed {
        // Not one frame arrived: an empty video is a failure, not a recording.
        Some(Fed { frames: 0, .. }) if !control.stop_requested() => Err(output),
        // ffmpeg was told that the microphone is gone, and ended with it.
        Some(Fed {
            refused_after: Some(after),
            ..
        }) if microphone
            && !control.stop_requested()
            && !options.ends_by_itself()
            && (options.duration <= 0.0 || after.as_secs_f64() + 1.0 < options.duration) =>
        {
            Ok(PartEnd::MicrophoneGone { begun: true })
        }
        _ => Ok(PartEnd::Done),
    }
}

/// Whether a file is of a kind that needs an index to be played.
pub(super) fn has_index_of_its_own(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("m4a"))
}

/// Makes an MP4 whose writing was broken off one that plays, as far as it goes. Whether
/// there is anything in it.
pub(super) fn save_what_plays(path: &Path) -> bool {
    if let Err(error) = super::mp4::cut_off_the_rest(path) {
        log::warn!("{}: {error}", path.display());
    }
    super::mp4::layout(path).is_ok_and(|layout| layout.has_index)
}

/// Whether there is anything to play in a file nobody finished, less what was being written
/// at the end. What needs no index plays as far as it goes, once there is more than a head.
pub(super) fn plays(path: &Path) -> bool {
    if has_index_of_its_own(path) {
        save_what_plays(path)
    } else {
        std::fs::metadata(path).is_ok_and(|file| file.len() > 1024)
    }
}

/// What [`feed`] did.
#[derive(Clone, Copy, Debug, Default)]
struct Fed {
    /// The frames ffmpeg took.
    frames: u64,
    /// How long after the first one it took no more, if that is what ended it.
    refused_after: Option<Duration>,
}

/// Waits until the screen has delivered a frame, and says so when it does not.
fn wait_for_the_first_frame(
    source: &mut dyn FrameSource,
    control: &RecorderControl,
) -> Result<(), String> {
    let from = Instant::now();
    while source.latest().is_none() {
        if control.stop_requested() {
            return Err(String::new());
        }
        if from.elapsed() > FIRST_FRAME_TIMEOUT {
            return Err(t(port::RecordingNoPicture).to_string());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Gives ffmpeg the frames of the screen until the part is over. `writing` says since when it has not taken the one it is being given.
fn feed(
    source: &mut dyn FrameSource,
    mut stdin: Option<ChildStdin>,
    options: &ScreenRecordingOptions,
    control: &RecorderControl,
    writing: &Mutex<Option<Instant>>,
) -> Fed {
    let interval = Duration::from_secs_f64(1.0 / options.fps.max(1) as f64);
    let frame_limit = if options.duration > 0.0 {
        (options.fps as f64 * options.duration).round() as u64
    } else {
        0
    };
    // The same in time, for a computer that cannot take that many frames in it.
    let time_limit = (options.duration > 0.0)
        .then(|| Duration::try_from_secs_f64(options.duration).ok())
        .flatten();
    let expected = options.frame_format.bytes(source.size());
    let mut fed = Fed::default();
    let mut begun: Option<Instant> = None;
    let mut next = Instant::now();
    while !control.stop_requested()
        && (frame_limit == 0 || fed.frames < frame_limit)
        && !begun.is_some_and(|b| time_limit.is_some_and(|limit| b.elapsed() >= limit))
    {
        let Some(frame) = source.latest() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        if frame.len() != expected {
            break;
        }
        let Some(pipe) = stdin.as_mut() else { break };
        *writing.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        let taken = std::io::Write::write_all(pipe, &frame);
        *writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if taken.is_err() {
            fed.refused_after = Some(begun.map_or(Duration::ZERO, |begun| begun.elapsed()));
            break;
        }
        fed.frames += 1;
        begun.get_or_insert_with(Instant::now);
        if fed.frames == 1 && control.status() == RecordingStatus::Working {
            // ffmpeg reading frames from its standard input does not print "Press [q]
            // to stop": the first frame it accepted is when the recording started.
            control.change_state(RecordState::AfterRecordingStart);
        }
        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            // Behind: carry on without sleeping, as upstream does with FPS drops. The
            // frame carries its time (`pipe_input`), so the video keeps its length.
            next = now;
        }
    }
    fed
}

/// How long the screen is given to deliver the recording's first frame.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// The recording under way.
static ACTIVE: Mutex<Weak<RecorderControl>> = Mutex::new(Weak::new());

/// [`RecorderControl::finish_within`] for the recording under way, if there is one.
pub fn finish_active(limit: Duration) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
    if let Some(control) = active
        && !control.finish_within(limit)
    {
        log::warn!("Modlight: the recording was not finished in time");
    }
}

/// `ScreenRecordManager.StartRecording`'s task. Blocks until the recording is done.
pub fn run_session(mut params: SessionParams, control: Arc<RecorderControl>) -> SessionOutcome {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&control);
    let path = params.path.clone();
    let concat_path = concat_path(&path);
    let temp_path = temp_path(&path);
    let _ = std::fs::remove_file(&concat_path);
    let _ = std::fs::remove_file(&temp_path);
    let second_pass = params.two_pass.then_some(params.two_pass_output.as_path());
    let mut note = params
        .notes
        .as_deref()
        .and_then(|folder| super::recovery::note(folder, &path, second_pass));
    // Until the end of this: a second Modlight leaves the recording alone.
    let _held = note.as_deref().map(super::recovery::hold);
    let mut abort_requested = false;
    let mut recorded = false;
    let mut error = None;
    // The frame size of the first part, which the later ones keep.
    let mut frame_size = None;
    // What was recorded before a pause outlives a failure after it.
    let mut kept = false;
    // The part that failed can be played as far as it got.
    let mut broken_off = false;
    // What was recorded before a pause is in `concat_path`, and nowhere else yet.
    let mut apart = false;
    // What is left of a recording that failed: files the person is told of.
    let mut keep: Vec<PathBuf> = Vec::new();
    // One of them: the part ffmpeg did not finish, which does not play.
    let mut unfinished = None;
    let microphone = params.ffmpeg.AudioSource.clone();
    let length = params.duration;
    // The last part ended because the microphone did, and the next one tries it again.
    let mut microphone_again = false;

    while !abort_requested
        && matches!(
            control.status(),
            RecordingStatus::Waiting | RecordingStatus::Paused
        )
    {
        control.change_state(RecordState::BeforeStart);
        if control.status() == RecordingStatus::Paused || !params.auto_start {
            control.wait_event(None);
        } else {
            let delay = start_delay(params.start_delay);
            if !delay.is_zero() {
                control.start_countdown(delay);
                control.wait_event(Some(delay));
            }
        }

        if control.is_aborted() {
            abort_requested = true;
        }

        if control.consume_restart(length) {
            recorded = false;
            frame_size = None;
            params.ffmpeg.AudioSource.clone_from(&microphone);
            params.duration = length;
            microphone_again = false;
            apart = false;
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&concat_path);
            let _ = std::fs::remove_file(&temp_path);
        }

        let mut go_on = false;
        if let Some(from) = control.begin_part() {
            if from == RecordingStatus::Paused && path.exists() {
                if let Err(reason) = std::fs::rename(&path, &concat_path) {
                    // The next part would be written over the one before: it ends here.
                    error = Some(format!("{}: {reason}", path.display()));
                    recorded = true;
                    kept = true;
                    break;
                }
                apart = true;
            }
            let region = control.snapshot().region;
            let options = ScreenRecordingOptions {
                is_recording: true,
                is_lossless: params.two_pass,
                input_path: None,
                output_path: path.clone(),
                fps: params.fps,
                capture_area: region,
                frame_size: (0, 0),
                frame_format: FrameFormat::Bgra,
                duration: params.duration,
                draw_cursor: params.draw_cursor,
                ffmpeg: params.ffmpeg.clone(),
                recent_ffmpeg: params.recent_ffmpeg,
            };
            // The frame size is the source's; ask it once before building the arguments.
            let options = match (params.frames)(region, params.draw_cursor) {
                Ok(mut probe) => {
                    if let Some(size) = frame_size {
                        probe.scale_to(size);
                    }
                    if options.ends_in_yuv420() {
                        probe.prefer(FrameFormat::Nv12);
                    }
                    frame_size = Some(probe.size());
                    ScreenRecordingOptions {
                        frame_size: probe.size(),
                        frame_format: probe.format(),
                        ..options
                    }
                }
                Err(message) if options.input() == RecordingInput::Pipe => {
                    error = Some(message);
                    abort_requested = true;
                    break;
                }
                Err(_) => options,
            };
            let again = std::mem::take(&mut microphone_again);
            let part = match record_once(&params, &options, &control, again) {
                // The microphone is not there any more: ffmpeg does not even start.
                Err(output) if again && !control.stop_requested() => {
                    log::warn!("The microphone cannot be opened again:\n{output}");
                    let _ = std::fs::remove_file(&path);
                    Ok(PartEnd::MicrophoneGone { begun: false })
                }
                part => part,
            };
            match part {
                Ok(PartEnd::Done) => recorded = true,
                Ok(PartEnd::MicrophoneGone { begun }) => {
                    recorded |= path.exists();
                    go_on = true;
                    if begun {
                        // Headphones often come back, and it may have been the computer.
                        microphone_again = true;
                        let state = control.snapshot();
                        if params.duration > 0.0 {
                            let left = params.duration - state.timer.elapsed().as_secs_f64();
                            params.duration = left.max(0.1);
                            control.set_duration(params.duration);
                        }
                    } else {
                        params.ffmpeg.AudioSource.clear();
                    }
                }
                Err(output) => {
                    let ended = control.is_aborted() || control.restart_requested();
                    if !control.stop_requested() {
                        error = Some(output);
                        // Not upstream, which deleted it: ffmpeg failed half way (the disk is
                        // full), and what it had written until then plays.
                        broken_off = plays(&path);
                        recorded |= broken_off;
                    } else if ended || !path.exists() || plays(&path) {
                        recorded = path.exists();
                    } else {
                        // Not upstream, which handed it on as the recording: ffmpeg failed over
                        // the end of the file (the disk is full, or it was ended by force), and
                        // it does not play. It stays, for whoever can make something of it.
                        error = Some(output);
                        recorded = false;
                        unfinished = Some(path.clone());
                    }
                }
            }
            control.change_state(RecordState::RecordingEnd);
            if control.is_aborted() {
                abort_requested = true;
            }
            if control.restart_requested() {
                continue;
            }
            // Not upstream, where a set length begins anew after every pause.
            if params.duration > 0.0 && !go_on && control.status() == RecordingStatus::Paused {
                let recorded = control.snapshot().timer.elapsed().as_secs_f64();
                params.duration = (params.duration - recorded).max(0.1);
                control.set_duration(params.duration);
            }
            if error.is_some() && !broken_off {
                abort_requested = true;
                break;
            }
        }

        // `PlayNotificationSoundAsync(ActionCompleted)`: each pass, before the parts are
        // joined. (Nothing is completed where the recording goes on by itself.)
        if !go_on {
            control.part_ended();
        }

        if concat_path.exists() && path.exists() {
            match join_parts(&params.ffmpeg_path, &concat_path, &path, &temp_path) {
                Ok(()) => apart = false,
                // Upstream went on with the last part alone and deleted the others.
                Err(output) if !control.is_aborted() => {
                    let first = set_aside(&concat_path, &append_to_file_name(&path, "-part1"));
                    let second = set_aside(&path, &append_to_file_name(&path, "-part2"));
                    error = Some(format!(
                        "{}\n\n{output}",
                        format(
                            t(port::RecordingPartsNotJoined),
                            &[
                                Arg::from(first.display().to_string()),
                                Arg::from(second.display().to_string()),
                            ],
                        )
                    ));
                    keep.extend([first, second]);
                    apart = false;
                    recorded = false;
                    break;
                }
                Err(_) => {}
            }
        }
        if go_on {
            control.go_on(!microphone_again, params.duration);
        }
    }

    // A part that failed after a pause takes only itself away: what was recorded before
    // it is delivered, with the error. Upstream deleted both.
    if error.is_some() && !control.is_aborted() && apart {
        if unfinished.is_some() {
            unfinished = Some(set_aside(&path, &append_to_file_name(&path, "-part2")));
        } else {
            let _ = std::fs::remove_file(&path);
        }
        if !path.exists() && std::fs::rename(&concat_path, &path).is_ok() {
            apart = false;
            abort_requested = false;
            recorded = true;
            kept = true;
        }
    }
    if let Some(file) = unfinished {
        error = Some(format!(
            "{}\n\n{}",
            format(
                t(port::RecordingNotFinished),
                &[Arg::from(file.display().to_string())],
            ),
            error.unwrap_or_default()
        ));
        keep.push(file);
    }
    kept |= broken_off && recorded;
    // The last part has nothing in it: the ones before are the recording.
    if !control.is_aborted() && !path.exists() && apart {
        match std::fs::rename(&concat_path, &path) {
            Ok(()) => (apart, recorded) = (false, true),
            Err(reason) => {
                error.get_or_insert(format!("{}: {reason}", concat_path.display()));
            }
        }
    }

    // Abort pressed after the last look (while the parts were being joined, say) is
    // still an abort: upstream read it only inside the loop and delivered the file.
    if control.is_aborted() {
        abort_requested = true;
    }
    // The index of a video goes to its front, as `+faststart` did while there was only that:
    // it plays on a page before it is all there. Should that fail it is a whole file still.
    let is_mp4 = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
    if is_mp4
        && !params.two_pass
        && !abort_requested
        && recorded
        && !params.ffmpeg.UseCustomCommands
        && super::mp4::layout(&path).is_ok_and(|layout| layout.has_index && !layout.is_in_order())
        && let Err(reason) = put_in_order(&params.ffmpeg_path, &path, &temp_path)
    {
        log::warn!("The recording keeps its index at the end: {reason}");
    }
    if control.is_aborted() {
        abort_requested = true;
    }
    let mut final_path = path.clone();
    if params.two_pass && !abort_requested && recorded && path.exists() {
        control.change_state(RecordState::Encoding);
        let size = frame_size.unwrap_or_default();
        let (output, failure) = two_pass_encode(&params, &path, size, &control);
        final_path = output;
        if let Some((reason, first_pass)) = failure {
            // Upstream deleted the first pass as well, and with it the recording.
            error = Some(match control.is_aborted() {
                false => format!(
                    "{}\n\n{reason}",
                    format(
                        t(port::RecordingFirstPassKept),
                        &[Arg::from(first_pass.display().to_string())],
                    )
                ),
                true => reason,
            });
            keep.push(first_pass);
            kept = false;
        }
        // The abort hotkey works while the window is hidden for the second pass.
        if control.is_aborted() {
            abort_requested = true;
        }
    }

    // Only what this session wrote: by their names alone some of it could be the kept first
    // pass of a recording before this one.
    let mut scraps = vec![&temp_path];
    if !apart || control.is_aborted() {
        scraps.push(&concat_path);
    }
    if abort_requested {
        scraps.extend([&final_path, &path]);
    }
    if control.is_aborted() {
        scraps.extend(&keep);
    } else {
        scraps.retain(|file| !keep.contains(file));
    }
    for file in scraps {
        let _ = std::fs::remove_file(file);
    }
    let exists = final_path.exists();
    let path = (!abort_requested && (error.is_none() || kept) && exists).then_some(final_path);
    // The parts before a pause that did not get their name back are for the next start.
    if path.is_none()
        && (!apart || control.is_aborted())
        && let Some(note) = note.take()
    {
        super::recovery::forget(&note);
    }
    control.finish();
    SessionOutcome {
        path,
        aborted: abort_requested && error.is_none(),
        error,
        note,
    }
}

/// What a first pass is called when the second one failed.
const FIRST_PASS: &str = "-original";

/// `ProcessTwoPassEncoding`: GIF through the palette filters, anything else re-encoded
/// with the chosen codec; the lossless first pass is deleted. Returns the finished file
/// and, when the pass failed, ffmpeg's output for the output box (upstream's
/// `ShowError`) with the place of the first pass, which is the recording then.
fn two_pass_encode(
    params: &SessionParams,
    input: &Path,
    frame_size: (u32, u32),
    control: &Arc<RecorderControl>,
) -> (PathBuf, Option<(String, PathBuf)>) {
    let output = params.two_pass_output.clone();
    // The first pass and the finished file share a name when the codec's container is
    // MP4 and the name pattern gives the same name twice (both are named when the
    // recording starts; upstream named the second at the end). ffmpeg cannot write over
    // the file it reads, so the first pass moves aside to the session's scratch name.
    let mut input = input.to_path_buf();
    if input == output {
        let aside = temp_path(&input);
        let _ = std::fs::remove_file(&aside);
        if std::fs::rename(&input, &aside).is_ok() {
            input = aside;
        }
    }
    let listener: Arc<dyn FFmpegListener> = Arc::new(Encoding {
        control: control.clone(),
    });
    let (ok, ffmpeg_output) = if params.ffmpeg.VideoCodec == FFmpegVideoCodec::gif {
        run(
            &params.ffmpeg_path,
            &gif_encode_args(&input, &output, &params.ffmpeg),
            true,
            listener,
        )
    } else {
        let options = ScreenRecordingOptions {
            is_recording: false,
            is_lossless: false,
            input_path: Some(input.clone()),
            output_path: output.clone(),
            frame_size,
            fps: params.fps,
            duration: 0.0,
            ffmpeg: params.ffmpeg.clone(),
            ..ScreenRecordingOptions::default()
        };
        match options.ffmpeg_commands() {
            Some(args) => run(&params.ffmpeg_path, &args, true, listener),
            None => (false, String::new()),
        }
    };
    if ok {
        if input != output && input.exists() {
            let _ = std::fs::remove_file(&input);
        }
        return (output, None);
    }
    log::warn!("The second pass of the recording failed.");
    // What there is of its output is no recording.
    if input != output {
        let _ = std::fs::remove_file(&output);
    }
    // Under a name nobody has: the same pattern may have given the recording before this one
    // the same name, and that one's first pass is all there is of it.
    let first_pass = set_aside(&input, &append_to_file_name(&params.path, FIRST_PASS));
    (output, Some((ffmpeg_output, first_pass)))
}

/// A frame source that repeats one picture (QA, tests): BGRA from an RGBA image.
pub struct StillFrames {
    frame: Arc<Vec<u8>>,
    size: (u32, u32),
    started: bool,
}

impl StillFrames {
    pub fn new(image: &image::RgbaImage) -> StillFrames {
        let mut bytes = image.as_raw().clone();
        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        StillFrames {
            frame: Arc::new(bytes),
            size: (image.width(), image.height()),
            started: false,
        }
    }
}

impl FrameSource for StillFrames {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn start(&mut self) -> Result<(), String> {
        self.started = true;
        Ok(())
    }

    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        self.started.then(|| self.frame.clone())
    }

    fn stop(&mut self) {
        self.started = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controls_follow_the_recording_window() {
        let control = RecorderControl::new(IRect::new(0, 0, 64, 64), 0.0);
        assert_eq!(control.status(), RecordingStatus::Waiting);
        control.change_state(RecordState::AfterStart);
        assert_eq!(control.status(), RecordingStatus::Working);
        control.change_state(RecordState::AfterRecordingStart);
        assert_eq!(control.status(), RecordingStatus::Recording);
        control.pause_resume();
        assert_eq!(control.status(), RecordingStatus::Paused);
        assert!(control.stop_requested());
        control.restart();
        assert_eq!(control.status(), RecordingStatus::Waiting);
        assert!(control.consume_restart(0.0));
        control.change_state(RecordState::AfterRecordingStart);
        control.start_stop();
        assert_eq!(control.status(), RecordingStatus::Stopped);
        let control = RecorderControl::new(IRect::default(), 3.0);
        control.change_state(RecordState::AfterRecordingStart);
        let text = RecorderControl::timer_text(&control.snapshot());
        assert!(text.starts_with("00:02:") || text == "00:03:00", "{text}");
        control.abort();
        assert_eq!(control.status(), RecordingStatus::Aborted);
    }

    #[test]
    fn a_fixed_length_too_long_for_a_timer_does_not_panic() {
        // A settings file can hold any number; the countdown saturates instead.
        let control = RecorderControl::new(IRect::new(0, 0, 8, 8), 1e300);
        control.change_state(RecordState::AfterRecordingStart);
        assert_eq!(control.status(), RecordingStatus::Recording);
        let text = RecorderControl::timer_text(&control.snapshot());
        assert!(text.starts_with("99:"), "{text}");
        control.change_state(RecordState::RecordingEnd);
        assert_eq!(start_delay(1e300), Duration::ZERO);
        assert_eq!(start_delay(-3.0), Duration::ZERO);
        assert_eq!(start_delay(2.5), Duration::from_millis(2500));
    }

    /// After an hour the clock began at zero again. (Upstream's does.)
    #[test]
    fn the_clock_counts_hours() {
        let control = RecorderControl::new(IRect::new(0, 0, 8, 8), 0.0);
        let mut state = control.snapshot();
        let mut at = |seconds: f64| {
            state.timer.elapsed = Duration::from_secs_f64(seconds);
            RecorderControl::timer_text(&state)
        };
        assert_eq!(at(59.0 * 60.0 + 59.5), "59:59:50");
        assert_eq!(at(65.0 * 60.0 + 12.34), "1:05:12:34");
        assert_eq!(at(26.0 * 3600.0), "26:00:00:00");
    }

    #[test]
    fn an_abort_is_never_undone() {
        // Pressed just before a part begins: the part does not begin.
        let control = RecorderControl::new(IRect::new(0, 0, 8, 8), 0.0);
        control.abort();
        assert_eq!(control.begin_part(), None);
        assert_eq!(control.status(), RecordingStatus::Aborted);
        // Pressed while ffmpeg was starting, which then says it has started: the status
        // reads Recording, the abort stands.
        let control = RecorderControl::new(IRect::new(0, 0, 8, 8), 0.0);
        assert_eq!(control.begin_part(), Some(RecordingStatus::Waiting));
        assert_eq!(control.status(), RecordingStatus::Working);
        control.start_stop();
        control.change_state(RecordState::AfterRecordingStart);
        assert!(control.is_aborted());
        assert_eq!(control.stop_requests(), 1);
        control.abort();
        assert_eq!(control.stop_requests(), 2);
    }

    /// A recording of the same name (the pattern has only the date in it, say) was cut off in
    /// a pause and is not brought in yet: the next one deleted its parts as it began.
    #[test]
    fn a_new_recording_takes_no_name_with_parts_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        let path = file("clip.mp4");
        assert_eq!(free_path(&path), path);
        std::fs::write(file("clip-concat.mp4"), "a part").unwrap();
        assert_eq!(free_path(&path), file("clip (2).mp4"));
        std::fs::write(file("clip (2).mp4"), "another").unwrap();
        std::fs::write(file("clip (3)-temp.mp4"), "a first pass").unwrap();
        assert_eq!(free_path(&path), file("clip (4).mp4"));
    }

    #[test]
    fn appended_names_keep_the_extension() {
        assert_eq!(
            append_to_file_name(Path::new("/a/b.c/clip.mp4"), "-concat"),
            PathBuf::from("/a/b.c/clip-concat.mp4")
        );
        assert_eq!(
            append_to_file_name(Path::new("/a/clip"), "-temp"),
            PathBuf::from("/a/clip-temp")
        );
    }
}
