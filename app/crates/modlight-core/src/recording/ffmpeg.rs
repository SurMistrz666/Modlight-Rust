//! `FFmpegCLIManager`: one ffmpeg process, its output, the moment encoding starts and
//! the encode progress. Arguments go in as a vector; nothing passes through a shell.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// What the process said and how far it got.
#[derive(Debug, Default)]
pub struct FFmpegState {
    pub output: String,
    pub is_encoding: bool,
    pub video_duration: Option<Duration>,
    pub encode_time: Option<Duration>,
    /// 0 to 100 while an encode with a known length runs.
    pub percentage: Option<f32>,
    /// How far it last said it was, and since when that has not changed.
    progress: Option<(String, Instant)>,
}

/// What a line of ffmpeg's progress says of the work done: the frames, the size and the
/// time. (Its speed and the time spent change all the same when nothing moves.)
fn work_done(line: &str) -> Option<String> {
    let mut done = String::new();
    for name in ["frame=", "size=", "time="] {
        if let Some(at) = line.find(name) {
            done.extend(line[at + name.len()..].split_whitespace().next());
            done.push(' ');
        }
    }
    (!done.is_empty()).then_some(done)
}

/// Something that wants to hear when encoding starts or moves on.
pub trait FFmpegListener: Send + Sync {
    fn encode_started(&self) {}
    fn encode_progress(&self, _percentage: f32) {}
}

impl FFmpegListener for () {}

/// One run of ffmpeg.
pub struct FFmpegRun {
    child: Child,
    stdin: Option<ChildStdin>,
    state: Arc<Mutex<FFmpegState>>,
    reader: Option<std::thread::JoinHandle<()>>,
    close_tries: u32,
    stdin_is_frames: bool,
    /// When it was given up ([`FFmpegRun::give_up`]).
    given_up: Option<Instant>,
    /// Asked to finish when the app exits ([`FFmpegRun::stop_at_exit`]).
    #[cfg(unix)]
    at_exit: Option<at_exit::Registration>,
}

/// ffmpeg recording a camera or a microphone stops when `q` is typed or on a signal,
/// never at the end of its standard input, which is all an app that quits leaves it:
/// it would go on recording with nobody left to stop it. Each one still running when
/// the app exits (normally or through `process::exit`) is sent SIGINT, ffmpeg's Ctrl+C:
/// it finishes the file and exits. A recording of the screen alone needs none of this:
/// its frames come through standard input, whose end finishes it. With a microphone
/// beside them it does need it, being two inputs of which one never ends.
#[cfg(unix)]
pub mod at_exit {
    use std::sync::{Mutex, Once};

    static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    static HOOK: Once = Once::new();

    extern "C" fn on_exit() {
        stop_all();
    }

    /// Ask every registered ffmpeg to finish (what the exit hook does).
    pub fn stop_all() {
        let pids: Vec<u32> = RUNNING.lock().map(|r| r.clone()).unwrap_or_default();
        for pid in pids {
            if let Ok(pid) = i32::try_from(pid)
                && pid > 0
            {
                // SAFETY: a plain signal to a child of ours; its registration ends as
                // soon as it is seen to have exited.
                unsafe {
                    libc::kill(pid, libc::SIGINT);
                }
            }
        }
    }

    /// One ffmpeg asked to finish at exit, until dropped.
    pub struct Registration(u32);

    impl Registration {
        pub fn new(pid: u32) -> Registration {
            HOOK.call_once(|| {
                // SAFETY: registering a plain extern "C" function.
                unsafe {
                    libc::atexit(on_exit);
                }
            });
            if let Ok(mut running) = RUNNING.lock() {
                running.push(pid);
            }
            Registration(pid)
        }
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            if let Ok(mut running) = RUNNING.lock() {
                running.retain(|pid| *pid != self.0);
            }
        }
    }
}

/// `HH:MM:SS.ff` as ffmpeg prints it.
pub fn parse_time(text: &str) -> Option<Duration> {
    let mut parts = text.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h < 0.0 || m < 0.0 || s < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(h * 3600.0 + m * 60.0 + s))
}

/// `UpdateEncodeProgress`: the input's length from `Duration:`, then `time=` against it.
pub fn track_line(state: &mut FFmpegState, line: &str) -> Option<f32> {
    if state.video_duration.is_none() {
        // "  Duration: 00:00:15.32, start: 0.000000, bitrate: 1095 kb/s"
        if let Some(rest) = line.trim_start().strip_prefix("Duration:")
            && let Some((time, after)) = rest.split_once(',')
            && after.trim_start().starts_with("start:")
        {
            state.video_duration = parse_time(time);
        }
        return None;
    }
    // "frame=  942 fps=187 q=35.0 size=    3072kB time=00:00:38.10 bitrate= 660.5kbits/s"
    let at = line.find("time=")?;
    let rest = line[at + 5..].trim_start();
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    if !rest[end..].trim_start().starts_with("bitrate=") {
        return None;
    }
    let time = parse_time(&rest[..end])?;
    state.encode_time = Some(time);
    let total = state.video_duration?.as_secs_f64();
    if total <= 0.0 {
        return None;
    }
    let percentage = (time.as_secs_f64() / total * 100.0) as f32;
    state.percentage = Some(percentage);
    Some(percentage)
}

impl FFmpegRun {
    /// Start ffmpeg. `frames_on_stdin`: standard input carries raw frames, so stopping
    /// closes it instead of typing `q`.
    pub fn start(
        ffmpeg: &Path,
        args: &[String],
        frames_on_stdin: bool,
        track_progress: bool,
        listener: Arc<dyn FFmpegListener>,
    ) -> std::io::Result<FFmpegRun> {
        let args = super::encoders::for_this_one(ffmpeg, args);
        let mut command = Command::new(ffmpeg);
        command
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // No console window on Windows (`CreateNoWindow = true`).
        crate::components::process::no_window(&mut command);
        let mut child = command.spawn()?;
        log::info!("ffmpeg started: {} {}", ffmpeg.display(), args.join(" "));
        let stderr = child.stderr.take();
        let state = Arc::new(Mutex::new(FFmpegState::default()));
        let shared = state.clone();
        let reader = stderr.map(|stderr| {
            std::thread::spawn(move || {
                // ffmpeg ends progress lines with '\r'; split on both.
                let mut reader = BufReader::new(stderr);
                let mut line_bytes = Vec::new();
                loop {
                    let available = match reader.fill_buf() {
                        Ok(bytes) if !bytes.is_empty() => bytes.to_vec(),
                        _ => break,
                    };
                    reader.consume(available.len());
                    for byte in available {
                        if byte != b'\n' && byte != b'\r' {
                            line_bytes.push(byte);
                            continue;
                        }
                        if line_bytes.is_empty() {
                            continue;
                        }
                        let line = String::from_utf8_lossy(&line_bytes).into_owned();
                        line_bytes.clear();
                        if line.contains("invalid dropping") {
                            // Said twice of every frame once the clock has jumped
                            // (`LONGEST_GAP`): megabytes in an hour, and nothing in them.
                            continue;
                        }
                        let (started, progress) = {
                            let mut state = shared.lock().unwrap();
                            state.output.push_str(&line);
                            state.output.push('\n');
                            let started = !state.is_encoding
                                && line.to_ascii_lowercase().contains("press [q] to stop");
                            if started {
                                state.is_encoding = true;
                            }
                            if let Some(done) = work_done(&line)
                                && state.progress.as_ref().is_none_or(|(was, _)| *was != done)
                            {
                                state.progress = Some((done, Instant::now()));
                            }
                            let progress = if track_progress {
                                track_line(&mut state, &line)
                            } else {
                                None
                            };
                            (started, progress)
                        };
                        if started {
                            listener.encode_started();
                        }
                        if let Some(progress) = progress {
                            listener.encode_progress(progress);
                        }
                    }
                }
                if !line_bytes.is_empty() {
                    let mut state = shared.lock().unwrap();
                    state.output.push_str(&String::from_utf8_lossy(&line_bytes));
                    state.output.push('\n');
                }
            })
        });
        Ok(FFmpegRun {
            stdin: child.stdin.take(),
            child,
            state,
            reader,
            close_tries: 0,
            stdin_is_frames: frames_on_stdin,
            given_up: None,
            #[cfg(unix)]
            at_exit: None,
        })
    }

    /// Ask this ffmpeg to finish if the app exits while it runs (it records a camera or a
    /// microphone, with or without the screen, and nothing else would stop it; see
    /// [`at_exit`]). On Windows it is left as upstream leaves it.
    pub fn stop_at_exit(&mut self) {
        #[cfg(unix)]
        if self.at_exit.is_none() && self.is_running() {
            self.at_exit = Some(at_exit::Registration::new(self.child.id()));
        }
    }

    /// Standard input, for the frame writer.
    pub fn stdin(&mut self) -> Option<&mut ChildStdin> {
        self.stdin.as_mut()
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }

    pub fn state(&self) -> Arc<Mutex<FFmpegState>> {
        self.state.clone()
    }

    pub fn is_running(&mut self) -> bool {
        let running = matches!(self.child.try_wait(), Ok(None));
        #[cfg(unix)]
        if !running {
            // Gone: its process id may be somebody else's from now on.
            self.at_exit = None;
        }
        running
    }

    /// Whether a picture has come out of its encoder, by what it says itself.
    pub fn has_written(&self) -> bool {
        let state = self.state.lock().unwrap();
        let done = state.progress.as_ref().map(|(done, _)| done.as_str());
        done.is_some_and(|done| !done.starts_with("0 "))
    }

    /// How long nothing has moved in it, by what it says itself. Of one that has not said
    /// anything yet nothing is known.
    pub fn idle(&self) -> Option<Duration> {
        let state = self.state.lock().unwrap();
        state.progress.as_ref().map(|(_, since)| since.elapsed())
    }

    /// End an ffmpeg that does not end by itself, called until it has: it is interrupted
    /// (its Ctrl+C, after which it finishes what it has), and killed when that does not
    /// help within two seconds. Windows has only the latter for a program with no console.
    pub fn give_up(&mut self) {
        let first = self.given_up.is_none();
        let since = *self.given_up.get_or_insert_with(Instant::now);
        #[cfg(unix)]
        if first && let Ok(pid) = i32::try_from(self.child.id()) {
            // SAFETY: a plain signal to a child of ours that has not been waited for.
            unsafe {
                libc::kill(pid, libc::SIGINT);
            }
            return;
        }
        if cfg!(windows) && first || since.elapsed() >= Duration::from_secs(2) {
            self.kill();
        }
    }

    /// `Close`: ask ffmpeg to finish (end of frames, or `q`), and kill it on the third ask.
    pub fn close(&mut self) {
        if !self.is_running() {
            return;
        }
        if self.close_tries >= 2 {
            let _ = self.child.kill();
            return;
        }
        if self.stdin_is_frames {
            self.stdin = None;
        } else if let Some(stdin) = self.stdin.as_mut() {
            let _ = stdin.write_all(b"q");
            let _ = stdin.flush();
        }
        self.close_tries += 1;
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    /// Wait for the end; true when ffmpeg exited with 0.
    pub fn wait(mut self) -> (bool, String) {
        self.stdin = None;
        let status = self.child.wait();
        #[cfg(unix)]
        {
            self.at_exit = None;
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let output = self.state.lock().unwrap().output.clone();
        let ok = status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            log::warn!("ffmpeg failed:\n{output}");
        }
        (ok, output)
    }
}

/// Whether this ffmpeg is of version 7.1 or later, which writes recordings that play though
/// nobody finished them ([`super::args`]). It is asked, once: the version of one that was
/// built from the source is a date or a hash.
pub fn is_recent(ffmpeg: &Path) -> bool {
    type Mark = (PathBuf, Option<SystemTime>, u64);
    static KNOWN: Mutex<Vec<(Mark, bool)>> = Mutex::new(Vec::new());
    let Ok(file) = std::fs::metadata(ffmpeg) else {
        return false;
    };
    let mark = (ffmpeg.to_path_buf(), file.modified().ok(), file.len());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, recent)) = known.iter().find(|(of, _)| *of == mark) {
        return *recent;
    }
    let help = answer(ffmpeg, &["-hide_banner", "-h", "muxer=mp4"]);
    let recent = help.is_some_and(|t| t.contains("hybrid_fragmented"));
    known.retain(|(of, _)| of.0 != mark.0);
    known.push((mark, recent));
    recent
}

/// What ffmpeg prints when asked about itself; nothing from a program that has not ended in
/// five seconds.
pub(super) fn answer(ffmpeg: &Path, question: &[&str]) -> Option<String> {
    let mut command = Command::new(ffmpeg);
    command
        .args(question)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::components::process::no_window(&mut command);
    let mut child = command.spawn().ok()?;
    let mut output = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = output.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let from = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if from.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    reader.join().ok()
}

/// Puts an MP4 in order without encoding it again: one file, its index first. In place:
/// `scratch` is the name of the new one until it is whole. Whatever goes wrong, `path`
/// stays as it was.
pub fn put_in_order(ffmpeg: &Path, path: &Path, scratch: &Path) -> Result<(), String> {
    let args: Vec<String> = vec![
        "-i".into(),
        path.to_string_lossy().into_owned(),
        "-map".into(),
        "0".into(),
        "-c".into(),
        "copy".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-y".into(),
        scratch.to_string_lossy().into_owned(),
    ];
    let (ok, output) = run(ffmpeg, &args, false, Arc::new(()));
    let done = if !ok {
        Err(output)
    } else if !super::mp4::layout(scratch).is_ok_and(|layout| layout.is_in_order()) {
        Err("not a whole file".to_string())
    } else {
        std::fs::rename(scratch, path).map_err(|e| e.to_string())
    };
    if done.is_err() {
        let _ = std::fs::remove_file(scratch);
    }
    done
}

/// Run ffmpeg to the end with no input of ours.
pub fn run(
    ffmpeg: &Path,
    args: &[String],
    track_progress: bool,
    listener: Arc<dyn FFmpegListener>,
) -> (bool, String) {
    match FFmpegRun::start(ffmpeg, args, false, track_progress, listener) {
        Ok(run) => run.wait(),
        Err(error) => (false, error.to_string()),
    }
}

/// `GetDirectShowDevices`: the cameras and microphones ffmpeg lists, DirectShow's on
/// Windows, AVFoundation's on a Mac. ffmpeg exits with an error after listing (there is
/// no input); the list is read from what it printed. On Windows whatever it printed is
/// read, as upstream does (no device is a list of none); on a Mac output without the
/// AVFoundation sections is a failure. Listing asks macOS for no permission.
pub fn list_devices(ffmpeg: &Path) -> std::io::Result<super::args::Devices> {
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(super::args::list_devices_args())
        .stdin(std::process::Stdio::null());
    crate::components::process::no_window(&mut command);
    let output = command.output()?;
    let text = String::from_utf8_lossy(&output.stderr);
    if !cfg!(windows)
        && !text.contains("AVFoundation video devices")
        && !text.contains("AVFoundation audio devices")
    {
        return Err(std::io::Error::other(
            text.lines().last().unwrap_or("").to_string(),
        ));
    }
    Ok(super::args::parse_devices(&text))
}

/// `ConcatenateVideos`; ffmpeg's output when it failed.
pub fn concatenate(
    ffmpeg: &Path,
    inputs: &[PathBuf],
    output: &Path,
    delete_inputs: bool,
) -> Result<(), String> {
    let list = PathBuf::from(format!("{}.txt", output.display()));
    let (contents, args) = super::args::concat_args(inputs, &list, output);
    if let Err(error) = std::fs::write(&list, contents) {
        return Err(error.to_string());
    }
    let (ok, text) = run(ffmpeg, &args, false, Arc::new(()));
    // A part it cannot read is left out, and that is a success too: the part was deleted
    // with the rest, and nobody was told.
    let ok = ok && !text.contains("Impossible to open");
    if ok && delete_inputs {
        for input in inputs {
            let _ = std::fs::remove_file(input);
        }
    }
    let _ = std::fs::remove_file(&list);
    if ok { Ok(()) } else { Err(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera or microphone recording is asked to finish when the app exits: without
    /// it, ffmpeg goes on recording after its standard input has closed (checked with
    /// the real one). The stand-in, like ffmpeg, writes its file and exits on SIGINT.
    #[cfg(unix)]
    #[test]
    fn a_device_recording_is_asked_to_finish_when_the_app_exits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("finished");
        let ready = dir.path().join("ready");
        let tool = dir.path().join("ffmpeg");
        // Perl, since a shell loses a SIGINT that comes while it starts or waits for a
        // program (on a busy machine this test failed now and then).
        std::fs::write(
            &tool,
            format!(
                "#!/usr/bin/perl\nsub made {{ open(my $f, '>', shift); close($f) }}\n\
                 $SIG{{INT}} = sub {{ made('{}'); exit 0 }};\nmade('{}');\n\
                 print STDERR \"Press [q] to stop\\n\";\nsleep 1 while 1;\n",
                marker.display(),
                ready.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut run = FFmpegRun::start(&tool, &[], false, false, Arc::new(())).unwrap();
        run.stop_at_exit();
        // The end of standard input is not the end of the recording.
        run.stdin = None;
        // A script made a moment ago can take most of a second to start on macOS (the
        // system checks a new executable first): wait until its trap is in place.
        let started = std::time::Instant::now();
        while !ready.exists() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "the stand-in ffmpeg never started");
        assert!(run.is_running());
        // What the exit hook does.
        at_exit::stop_all();
        for _ in 0..500 {
            if !run.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if run.is_running() {
            run.kill();
            panic!("still recording after the app exited");
        }
        let (ok, _) = run.wait();
        assert!(ok);
        assert!(marker.exists());
    }

    #[test]
    fn progress_is_the_time_against_the_duration() {
        let mut state = FFmpegState::default();
        assert_eq!(
            track_line(&mut state, "frame= 1 time=00:00:01.00 bitrate= 1k"),
            None
        );
        track_line(
            &mut state,
            "  Duration: 00:00:10.00, start: 0.000000, bitrate: 1095 kb/s",
        );
        assert_eq!(state.video_duration, Some(Duration::from_secs(10)));
        let p = track_line(
            &mut state,
            "frame=  942 fps=187 q=35.0 size=    3072kB time=00:00:02.50 bitrate= 660.5kbits/s speed=7.55x",
        );
        assert_eq!(p, Some(25.0));
        assert_eq!(
            parse_time("01:02:03.5"),
            Some(Duration::from_secs_f64(3723.5))
        );
        assert_eq!(parse_time("N/A"), None);
    }
}
