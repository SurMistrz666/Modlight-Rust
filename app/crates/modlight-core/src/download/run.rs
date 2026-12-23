//! One run of yt-dlp: build the arguments, read what it says, hand back a file
//! (`YtDlpRun`, `YtDlpProgress`, `YtDlpFormatResult`, `YtDlpOutcome`).
//!
//! yt-dlp is asked to speak in lines nobody has to guess at: `--progress-template` with
//! the RAW numeric fields, and `--print` with markers of our own. Where the file went is
//! `--print after_move:%(filepath)s`, the only answer that is always true. Arguments are
//! a vector, never a string, with `--` before the URL; there is no `--exec`. Pausing is
//! stopping: the process group is ended and the identical command resumes from
//! yt-dlp's own `.part` file.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::sync::CancellationToken;

use super::cookies::{LentJar, YouTubeCookies};
use super::error::{self, VersionFacts};
use super::format::{DownloadFormat, resolution_from};
use super::link::DownloadLink;
use crate::components::process;
use crate::l10n::{Arg, format, s, t};

/// Marks a progress line. Deliberately not a word yt-dlp itself would print.
pub const PROGRESS_MARKER: &str = "@ML|";
pub const TITLE_MARKER: &str = "@MT|";
pub const FINAL_PATH_MARKER: &str = "@MF|";
pub const PREDICTED_PATH_MARKER: &str = "@MP|";
/// The chosen format's size, printed once, before the download starts.
pub const RESOLUTION_MARKER: &str = "@MR|";
/// What yt-dlp prints for a field it has no value for.
const NOT_AVAILABLE: &str = "NA";
/// Diagnosis lines kept, the last ones: a fragmented download can warn once per fragment.
/// (Upstream keeps the first ones, and what ended such a download was not among them.)
const MAX_ERROR_LINES: usize = 200;
/// How long a stopped yt-dlp may take to clear up before it is killed.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How far along one download is. Every field is a fact yt-dlp just reported.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    /// 0 to 100, a fraction of the bytes known about.
    pub percent: f64,
    pub downloaded: i64,
    /// The size of the stream being fetched, or 0 when the server did not say.
    pub total: i64,
    /// Bytes per second, or 0 when not yet known.
    pub speed: f64,
    /// Seconds left, or -1 when not yet known.
    pub eta: i32,
    /// A stream has finished and something else is happening (merging, usually).
    pub is_working: bool,
}

/// What yt-dlp settled on, before it fetches a byte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatResult {
    /// The short side in pixels, or 0 for audio and for unknown.
    pub resolution: i32,
    /// Why this is not what was asked for, ready to show. Empty when it is.
    pub note: String,
}

/// Something worth telling the row while the run is going.
#[derive(Clone, Debug, PartialEq)]
pub enum RunEvent {
    Progress(Progress),
    Title(String),
    Format(FormatResult),
    /// The name of the file it is about to fetch.
    Announced(PathBuf),
}

/// What became of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub success: bool,
    /// We stopped it: a cancel, or a pause.
    pub canceled: bool,
    pub file_path: Option<PathBuf>,
    /// What came down before `file_path`, in order: one address can hold several files
    /// (a post with three videos, an album). A run that failed or was stopped half way
    /// names those it finished.
    pub more_files: Vec<PathBuf>,
    /// Nothing was fetched: the file was in the folder before this run.
    pub already_there: bool,
    /// The name yt-dlp announced, which its unfinished files begin with.
    pub announced: Option<PathBuf>,
    pub title: Option<String>,
    /// Ready to put in front of a person. Empty on success.
    pub error: String,
    pub needs_sign_in: bool,
    pub needs_update: bool,
}

/// Everything one run is made of, fixed for the run.
#[derive(Clone, Debug)]
pub struct RunSpec {
    pub tool: PathBuf,
    pub link: DownloadLink,
    pub folder: PathBuf,
    /// What the names of the files begin with (`FromList::prefix`).
    pub prefix: String,
    pub format: DownloadFormat,
    /// The merger this run uses, read once at the start.
    pub ffmpeg: Option<PathBuf>,
    pub quickjs: Option<PathBuf>,
    /// The YouTube jar, already filtered by `YouTubeCookies::file_for`.
    pub cookies: Option<PathBuf>,
}

/// The argument vector (`BuildArguments`).
pub fn build_arguments(spec: &RunSpec) -> Vec<String> {
    let mut out: Vec<String> = [
        "--color",
        "never",
        "--newline",
        "--progress",
        "--no-simulate",
        "--no-playlist",
        "--windows-filenames",
        "--trim-filenames",
        "180",
        "--retries",
        "10",
        "--fragment-retries",
        "10",
        "--concurrent-fragments",
        "4",
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    // Not upstream, which leaves it at `--no-playlist`: that one is about a video's
    // address with a list in it. The address of a list (a playlist's page, a channel's)
    // fetched every video there is, against what the tab promises: one link is one file.
    // Only here, because elsewhere a "list" can be one post with several videos.
    if spec.link.is_youtube {
        out.push("--playlist-items".into());
        out.push("1".into());
    }
    if let Some(cookies) = &spec.cookies {
        out.push("--cookies".into());
        out.push(cookies.to_string_lossy().into_owned());
    }
    out.push("-P".into());
    out.push(spec.folder.to_string_lossy().into_owned());
    out.push("-o".into());
    let prefix = spec.prefix.replace('%', "%%");
    out.push(format!("{prefix}%(title).200B [%(id)s].%(ext)s"));
    let ffmpeg = spec
        .ffmpeg
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    out.extend(
        spec.format
            .arguments(spec.link.is_youtube, ffmpeg.as_deref()),
    );
    if let Some(quickjs) = &spec.quickjs {
        out.push("--js-runtimes".into());
        out.push(format!("quickjs:{}", quickjs.to_string_lossy()));
    }
    out.push("--progress-template".into());
    out.push(format!(
        "download:{PROGRESS_MARKER}%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s"
    ));
    out.push("--print".into());
    out.push(format!("before_dl:{TITLE_MARKER}%(title)s"));
    out.push("--print".into());
    out.push(format!("after_move:{FINAL_PATH_MARKER}%(filepath)s"));
    out.push("--print".into());
    out.push(format!("video:{PREDICTED_PATH_MARKER}%(filename)s"));
    out.push("--print".into());
    out.push(format!("video:{RESOLUTION_MARKER}%(height)s|%(width)s"));
    out.push("--".into());
    out.push(spec.link.url.clone());
    out
}

fn parse_long(value: &str) -> Option<i64> {
    let text = value.trim();
    if text.is_empty() || text == NOT_AVAILABLE {
        return None;
    }
    text.parse().ok()
}

/// Invariant culture, always: yt-dlp prints "13033483.601051992" whatever the locale.
fn parse_double(value: &str) -> Option<f64> {
    let text = value.trim();
    if text.is_empty() || text == NOT_AVAILABLE {
        return None;
    }
    text.parse().ok().filter(|v: &f64| v.is_finite())
}

/// Reads both output streams, one line at a time. Pure: everything it learns is kept
/// here or returned as an event.
#[derive(Debug)]
pub struct LineReader {
    format: DownloadFormat,
    has_ffmpeg: bool,
    /// Bytes belonging to streams that have already finished this run.
    completed_bytes: i64,
    /// A stream has reported progress: something was fetched at all.
    fetched: bool,
    pub title: Option<String>,
    pub final_paths: Vec<PathBuf>,
    pub predicted_path: Option<PathBuf>,
    pub rest: Diagnosis,
}

/// What yt-dlp said besides the marked lines.
#[derive(Clone, Debug, Default)]
pub struct Diagnosis(VecDeque<String>);

impl Diagnosis {
    pub fn add(&mut self, line: &str) {
        if self.0.len() == MAX_ERROR_LINES {
            self.0.pop_front();
        }
        self.0.push_back(line.to_string());
    }

    /// The line worth showing: an ERROR line first, wherever it appeared; else the last
    /// line that is not a warning.
    pub fn last_error(&self) -> String {
        let is_error = |line: &&String| starts_with_ignore_case(line, "ERROR:");
        if let Some(line) = self.0.iter().rev().find(is_error) {
            return line.clone();
        }
        let said = self.0.iter().rev().map(|line| line.trim());
        said.filter(|line| !line.is_empty() && !starts_with_ignore_case(line, "WARNING:"))
            .map(str::to_string)
            .next()
            .unwrap_or_default()
    }
}

impl LineReader {
    pub fn new(format: DownloadFormat, has_ffmpeg: bool) -> LineReader {
        LineReader {
            format,
            has_ffmpeg,
            completed_bytes: 0,
            fetched: false,
            title: None,
            final_paths: Vec::new(),
            predicted_path: None,
            rest: Diagnosis::default(),
        }
    }

    /// One line from either stream.
    pub fn read(&mut self, line: &str) -> Option<RunEvent> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return None;
        }
        if let Some(payload) = line.strip_prefix(PROGRESS_MARKER) {
            return self.read_progress(payload).map(RunEvent::Progress);
        }
        if let Some(value) = line.strip_prefix(TITLE_MARKER) {
            let value = value.trim();
            if !value.is_empty() && value != NOT_AVAILABLE && self.title.is_none() {
                self.title = Some(value.to_string());
                return Some(RunEvent::Title(value.to_string()));
            }
            return None;
        }
        if let Some(value) = line.strip_prefix(FINAL_PATH_MARKER) {
            let value = value.trim();
            if !value.is_empty() {
                self.final_paths.push(PathBuf::from(value));
            }
            return None;
        }
        if let Some(value) = line.strip_prefix(PREDICTED_PATH_MARKER) {
            let value = value.trim();
            if value.is_empty() {
                return None;
            }
            self.predicted_path = Some(PathBuf::from(value));
            return self.predicted_path.clone().map(RunEvent::Announced);
        }
        if let Some(payload) = line.strip_prefix(RESOLUTION_MARKER) {
            let mut fields = payload.split('|');
            let height = fields.next().map(pixels).unwrap_or(0);
            let width = fields.next().map(pixels).unwrap_or(0);
            return Some(RunEvent::Format(
                self.verdict(resolution_from(width, height)),
            ));
        }
        self.rest.add(line);
        None
    }

    /// status | downloaded | total | total_estimate | speed | eta
    fn read_progress(&mut self, payload: &str) -> Option<Progress> {
        let fields: Vec<&str> = payload.split('|').collect();
        if fields.len() < 6 {
            return None;
        }
        let status = fields[0].trim();
        let downloaded = parse_long(fields[1]).unwrap_or(0);
        // Not upstream, which reads the estimate as a whole number: it is a Python float
        // ("15728640.0"), and all there is for a video that comes in fragments.
        let total = parse_long(fields[2])
            .or_else(|| parse_double(fields[3]).map(|estimate| estimate as i64))
            .unwrap_or(0);
        let speed = parse_double(fields[4]).unwrap_or(0.0);
        let eta = parse_double(fields[5]).map(|v| v as i32).unwrap_or(-1);
        // The figures are the site's (a `Content-Length` yt-dlp passes on): summed
        // saturating, so an absurd one cannot overflow.
        if status == "finished" {
            self.fetched = true;
            self.completed_bytes = self.completed_bytes.saturating_add(downloaded);
            return Some(Progress {
                percent: 100.0,
                downloaded: self.completed_bytes,
                total: self.completed_bytes,
                is_working: true,
                eta: -1,
                ..Progress::default()
            });
        }
        if status != "downloading" {
            return None;
        }
        self.fetched = true;
        let done = self.completed_bytes.saturating_add(downloaded);
        let whole = self.completed_bytes.saturating_add(total);
        let percent = if whole > 0 {
            (done as f64 * 100.0 / whole as f64).clamp(0.0, 100.0)
        } else {
            0.0
        };
        Some(Progress {
            percent,
            downloaded: done,
            total: whole,
            speed,
            eta,
            is_working: false,
        })
    }

    /// Whether what yt-dlp chose is what was asked for, and how to say it if not.
    pub fn verdict(&self, resolution: i32) -> FormatResult {
        if !self.has_ffmpeg {
            return FormatResult {
                resolution,
                note: if self.format.is_audio() {
                    t(s::Download_NoteNoFFmpegAudio).to_string()
                } else {
                    t(s::Download_NoteNoFFmpegVideo).to_string()
                },
            };
        }
        let asked = self.format.max_resolution();
        if asked == 0 || resolution <= 0 || resolution == asked {
            return FormatResult {
                resolution,
                note: String::new(),
            };
        }
        let key = if resolution < asked {
            s::Download_NoteQualityLower
        } else {
            s::Download_NoteQualityHigher
        };
        FormatResult {
            resolution,
            note: format(t(key), &[Arg::from(asked), Arg::from(resolution)]),
        }
    }

    /// The files yt-dlp says it finished, in its order.
    pub fn finished_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = Vec::new();
        for path in &self.final_paths {
            if !files.contains(path) && path.is_file() {
                files.push(path.clone());
            }
        }
        files
    }

    /// Which file this run produced: yt-dlp's after-move path, then the predicted name
    /// or its sibling, then the newest file written since the run started.
    pub fn resolve_file(&self, folder: &Path, started: SystemTime) -> Option<PathBuf> {
        if let Some(path) = self.final_paths.iter().rev().find(|p| p.is_file()) {
            return Some(path.clone());
        }
        if let Some(predicted) = &self.predicted_path {
            if predicted.is_file() {
                return Some(predicted.clone());
            }
            if let (Some(directory), Some(stem)) = (predicted.parent(), predicted.file_stem())
                && let Ok(entries) = std::fs::read_dir(directory)
            {
                let prefix = format!("{}.", stem.to_string_lossy());
                let candidates: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
                    })
                    .collect();
                if let Some(found) = newest(&candidates, SystemTime::UNIX_EPOCH) {
                    return Some(found);
                }
            }
        }
        let since = started
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or(started);
        let entries: Vec<PathBuf> = std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .collect();
        newest(&entries, since)
    }
}

/// ASCII case-insensitive prefix test that never slices inside a character.
pub fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn pixels(value: &str) -> i32 {
    parse_long(value)
        .filter(|v| *v > 0 && *v <= i32::MAX as i64)
        .unwrap_or(0) as i32
}

/// The newest regular file written at or after `not_before`, skipping yt-dlp's own
/// scratch files (a `.part` is a download that did not finish).
fn newest(candidates: &[PathBuf], not_before: SystemTime) -> Option<PathBuf> {
    let mut best: Option<(PathBuf, SystemTime)> = None;
    for candidate in candidates {
        let extension = candidate
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(extension.as_str(), "part" | "ytdl" | "temp") {
            continue;
        }
        let Ok(meta) = std::fs::metadata(candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(written) = meta.modified() else {
            continue;
        };
        if written >= not_before && best.as_ref().is_none_or(|(_, at)| written > *at) {
            best = Some((candidate.clone(), written));
        }
    }
    best.map(|(path, _)| path)
}

/// Delete what is left of a download that was stopped for good: `announced` is the name
/// yt-dlp said it would write. Only its own unfinished files go; the finished one, what
/// else carries the name (subtitles), and the halves of other downloads stay.
pub fn discard_unfinished(announced: &Path) {
    let (Some(folder), Some(stem)) = (announced.parent(), announced.file_stem()) else {
        return;
    };
    let prefix = format!("{}.", stem.to_string_lossy());
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.strip_prefix(&prefix).is_some_and(is_unfinished)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether what follows the title and the id is one of yt-dlp's names for a file that is
/// not done: "mp4.part", "f137.mp4.part-Frag12", "mp4.ytdl", "temp.mp4" (being joined),
/// "f137.mp4" (a stream waiting to be joined with the sound).
fn is_unfinished(rest: &str) -> bool {
    let rest = rest.to_ascii_lowercase();
    let stream = |format: &str| {
        format
            .strip_prefix('f')
            .is_some_and(|id| id.starts_with(|c: char| c.is_ascii_digit()))
    };
    rest.ends_with(".part")
        || rest.contains(".part-frag")
        || rest.ends_with(".ytdl")
        || rest.starts_with("temp.")
        || rest
            .split_once('.')
            .is_some_and(|(format, _)| stream(format))
}

/// Run yt-dlp for `spec`. `events` hears progress, the title and the chosen format as
/// they arrive; cancelling `cancel` ends the process group and answers `canceled`.
pub async fn run(
    spec: &RunSpec,
    profile: &Path,
    events: Arc<dyn Fn(RunEvent) + Send + Sync>,
    cancel: &CancellationToken,
) -> Outcome {
    if let Err(error) = std::fs::create_dir_all(&spec.folder) {
        return Outcome {
            error: format(
                t(s::Download_ErrorFolder),
                &[
                    Arg::from(spec.folder.display().to_string()),
                    Arg::from(error.to_string()),
                ],
            ),
            ..Outcome::default()
        };
    }
    let started = SystemTime::now();
    // The run's own copy of the jar. One that could not be made is no reason to go
    // without the sign-in: the jar itself then, as upstream.
    let lent = spec.cookies.as_deref().and_then(lend);
    let mut asked = spec.clone();
    if let Some(lent) = &lent {
        asked.cookies = Some(lent.path().to_path_buf());
    }
    let mut command = process::command(&spec.tool, &build_arguments(&asked));
    command.current_dir(&spec.folder);
    let reader = Arc::new(Mutex::new(LineReader::new(
        spec.format,
        spec.ffmpeg.is_some(),
    )));
    let read = reader.clone();
    let on_line = Arc::new(move |line: &str| {
        let event = read.lock().ok().and_then(|mut reader| reader.read(line));
        if let Some(event) = event {
            events(event);
        }
    });
    let status = match listen(command, on_line, cancel).await {
        Ok(status) => status,
        Err(error) => {
            return Outcome {
                error: start_failed(&error),
                ..Outcome::default()
            };
        }
    };
    let reader = std::mem::replace(
        &mut *reader.lock().unwrap(),
        LineReader::new(spec.format, false),
    );
    let mut files = reader.finished_files();
    if cancel.is_cancelled() {
        return Outcome {
            canceled: true,
            file_path: files.pop(),
            more_files: files,
            announced: reader.predicted_path,
            title: reader.title,
            ..Outcome::default()
        };
    }
    if let Some(lent) = lent {
        lent.give_back();
    }
    let success = status.is_some_and(|s| s.success());
    if !success {
        let raw = reader.rest.last_error();
        log::info!(
            "Download: yt-dlp exited {} for {}{}",
            status
                .and_then(|s| s.code())
                .map(|c| c.to_string())
                .unwrap_or_else(|| "by a signal".into()),
            spec.link.source,
            if raw.is_empty() {
                " with nothing to say.".to_string()
            } else {
                format!(": {raw}")
            }
        );
        let failure = failure(&raw, &spec.tool, &spec.link, profile).await;
        return Outcome {
            file_path: files.pop(),
            more_files: files,
            announced: reader.predicted_path,
            title: reader.title,
            error: failure.message,
            needs_sign_in: failure.needs_sign_in,
            needs_update: failure.needs_update,
            ..Outcome::default()
        };
    }
    if files.is_empty() {
        files.extend(reader.resolve_file(&spec.folder, started));
    }
    match files.pop() {
        Some(file) => Outcome {
            success: true,
            file_path: Some(file),
            more_files: files,
            already_there: !reader.fetched,
            title: reader.title,
            ..Outcome::default()
        },
        None => Outcome {
            title: reader.title,
            error: t(s::Download_ErrorNoOutput).to_string(),
            ..Outcome::default()
        },
    }
}

pub(super) fn lend(jar: &Path) -> Option<LentJar> {
    LentJar::lend(jar)
        .inspect_err(|error| log::warn!("YouTube sign-in: the cookies were not lent: {error}"))
        .ok()
}

pub(super) fn start_failed(error: &std::io::Error) -> String {
    format(
        t(s::Download_ErrorStartFailed),
        &[Arg::from(error.to_string())],
    )
}

/// What went wrong with `tool`, whose line worth showing is `raw`.
pub(super) async fn failure(
    raw: &str,
    tool: &Path,
    link: &DownloadLink,
    profile: &Path,
) -> error::Failure {
    let kind = error::classify(raw);
    let version = if error::wants_version_check(kind) {
        super::version_check::facts(profile, tool).await
    } else {
        VersionFacts::unchecked()
    };
    // Read now: the jar can be written or thrown away while a download runs.
    let signed_in = YouTubeCookies::new(profile).is_signed_in();
    error::describe(kind, raw, link.is_youtube, signed_in, &version)
}

type OnLine = Arc<dyn Fn(&str) + Send + Sync>;

/// Start yt-dlp and hand on what it says, line by line from both streams, until it has
/// ended; `None` when that was `cancel`'s doing.
pub(super) async fn listen(
    mut command: tokio::process::Command,
    on_line: OnLine,
    cancel: &CancellationToken,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;
    let guard = child.id().map(process::GroupGuard::register);
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(tokio::spawn(pump(stdout, on_line.clone())));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(tokio::spawn(pump(stderr, on_line)));
    }
    let status = tokio::select! {
        status = child.wait() => status.ok(),
        _ = cancel.cancelled() => {
            if let Some(guard) = &guard {
                // Not upstream: asked first, killed after a moment. yt-dlp unpacks itself
                // into the temporary folder at every start and takes that away only when
                // it ends by itself, so every pause left tens of MB there.
                if guard.ask_to_end() {
                    let _ = tokio::time::timeout(STOP_GRACE, child.wait()).await;
                }
                guard.kill();
            }
            // Only once the process is gone: a resume must not race its own leftovers.
            let _ = child.wait().await;
            None
        }
    };
    for handle in readers {
        let _ = handle.await;
    }
    drop(guard);
    Ok(status)
}

async fn pump<R: tokio::io::AsyncRead + Unpin>(stream: R, on_line: OnLine) {
    let mut lines = BufReader::new(stream).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            // Not UTF-8 on one line is not a reason to stop reading the rest.
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => continue,
            Err(_) => break,
        };
        on_line(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::format::{AudioFormat, MediaKind, Quality};

    fn spec(link: &str, cookies: Option<&str>, ffmpeg: Option<&str>) -> RunSpec {
        RunSpec {
            tool: PathBuf::from("/x/yt-dlp"),
            link: DownloadLink::parse(link).unwrap(),
            folder: PathBuf::from("/Users/alex/Downloads"),
            prefix: "07 - ".into(),
            format: DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a),
            ffmpeg: ffmpeg.map(PathBuf::from),
            quickjs: None,
            cookies: cookies.map(PathBuf::from),
        }
    }

    #[test]
    fn the_url_comes_last_after_a_double_dash_and_nothing_executes() {
        let args = build_arguments(&spec(
            "https://youtube.com/watch?v=-rf",
            Some("/p/YouTubeSignIn/cookies.txt"),
            Some("/p/Tools/ffmpeg"),
        ));
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args[args.len() - 1], "https://youtube.com/watch?v=-rf");
        assert_eq!(args.iter().filter(|a| *a == "--").count(), 1);
        assert!(!args.iter().any(|a| a.starts_with("--exec")));
        assert!(!args.iter().any(|a| a == "--ignore-config"));
        let at = |name: &str| args.iter().position(|a| a == name).unwrap();
        assert_eq!(args[at("--cookies") + 1], "/p/YouTubeSignIn/cookies.txt");
        assert_eq!(args[at("--ffmpeg-location") + 1], "/p/Tools/ffmpeg");
        assert_eq!(args[at("-P") + 1], "/Users/alex/Downloads");
        assert_eq!(args[at("-o") + 1], "07 - %(title).200B [%(id)s].%(ext)s");
        assert_eq!(args[at("-S") + 1], "res:1080,ext:mp4:m4a");
        assert_eq!(
            args[..5],
            [
                "--color",
                "never",
                "--newline",
                "--progress",
                "--no-simulate"
            ]
        );
        assert!(args.contains(&"--no-playlist".to_string()));
    }

    /// "One link is one file: a playlist address fetches the video it points at, not the
    /// whole list" - and the address of a playlist, or of a channel, fetched all of it
    /// into one row, which then named (and sent) the last file.
    #[test]
    fn a_youtube_list_is_one_file_and_a_post_elsewhere_is_all_of_it() {
        let items = |link: &str| {
            let args = build_arguments(&spec(link, None, None));
            args.iter()
                .position(|a| a == "--playlist-items")
                .map(|at| args[at + 1].clone())
        };
        let one = Some("1".to_string());
        assert_eq!(items("https://www.youtube.com/playlist?list=PL1"), one);
        assert_eq!(items("https://www.youtube.com/@somebody"), one);
        assert_eq!(items("https://x.com/somebody/status/1"), None);
    }

    #[test]
    fn only_yt_dlps_own_halves_count_as_unfinished() {
        for name in [
            "mp4.part",
            "f137.mp4.part",
            "f137.mp4.part-Frag12",
            "f137.mp4.part-Frag12.part",
            "f137.mp4.ytdl",
            "f251-drc.webm",
            "temp.mp4",
        ] {
            assert!(is_unfinished(name), "{name}");
        }
        for name in ["mp4", "fr.vtt", "final.mp4", "info.json", "partial.mp4"] {
            assert!(!is_unfinished(name), "{name}");
        }
    }

    #[test]
    fn no_jar_and_no_ffmpeg_mean_no_such_arguments() {
        let args = build_arguments(&spec("https://tiktok.com/@a/video/1", None, None));
        assert!(!args.iter().any(|a| a == "--cookies"));
        assert!(!args.iter().any(|a| a.contains("ffmpeg")));
        assert!(!args.iter().any(|a| a == "--merge-output-format"));
    }

    #[test]
    fn progress_lines_are_read_in_the_invariant_culture() {
        let format = DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a);
        let mut reader = LineReader::new(format, true);
        let event = reader
            .read("@ML|downloading|1048576|4194304|NA|13033483.601051992|12")
            .unwrap();
        assert_eq!(
            event,
            RunEvent::Progress(Progress {
                percent: 25.0,
                downloaded: 1_048_576,
                total: 4_194_304,
                speed: 13_033_483.601051992,
                eta: 12,
                is_working: false
            })
        );
        // The estimate stands in when the total is not known; it is a fraction.
        let RunEvent::Progress(p) = reader.read("@ML|downloading|500|NA|1000|NA|NA").unwrap()
        else {
            panic!()
        };
        assert_eq!((p.total, p.speed, p.eta), (1000, 0.0, -1));
        let RunEvent::Progress(p) = reader.read("@ML|downloading|500|NA|1000.5|NA|NA").unwrap()
        else {
            panic!()
        };
        assert_eq!(p.total, 1000);
        // A finished stream: working, and the next stream counts on top of it.
        let RunEvent::Progress(done) = reader
            .read("@ML|finished|4194304|4194304|NA|NA|NA")
            .unwrap()
        else {
            panic!()
        };
        assert!(done.is_working);
        let RunEvent::Progress(audio) = reader
            .read("@ML|downloading|100000|200000|NA|5000|3")
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(audio.downloaded, 4_194_304 + 100_000);
        assert_eq!(audio.total, 4_194_304 + 200_000);
        assert!(reader.read("@ML|garbage").is_none());
        assert!(reader.read("@ML|error|1|2|3|4|5").is_none());
    }

    /// yt-dlp passes on what the site says about sizes; an absurd `Content-Length` on a
    /// second stream must not overflow the sum of the streams (a panic in the reader in
    /// a debug build, a negative size in a release one).
    #[test]
    fn absurd_sizes_do_not_overflow() {
        let format = DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a);
        let mut reader = LineReader::new(format, true);
        let max = i64::MAX;
        reader.read(&format!("@ML|finished|{max}|{max}|NA|NA|NA"));
        let Some(RunEvent::Progress(p)) =
            reader.read(&format!("@ML|finished|{max}|{max}|NA|NA|NA"))
        else {
            panic!()
        };
        assert_eq!(p.downloaded, max);
        let Some(RunEvent::Progress(p)) =
            reader.read(&format!("@ML|downloading|{max}|{max}|NA|1|1"))
        else {
            panic!()
        };
        assert_eq!((p.downloaded, p.total), (max, max));
        assert!((0.0..=100.0).contains(&p.percent));
    }

    #[test]
    fn markers_carry_the_title_paths_and_format() {
        let format = DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a);
        let mut reader = LineReader::new(format, true);
        assert_eq!(
            reader.read("@MT|Zażółć gęślą jaźń 🎵"),
            Some(RunEvent::Title("Zażółć gęślą jaźń 🎵".into()))
        );
        assert_eq!(reader.read("@MT|Second"), None, "the first title stands");
        assert_eq!(reader.read("@MF|/d/a [x].mp4"), None);
        assert_eq!(reader.final_paths, [PathBuf::from("/d/a [x].mp4")]);
        reader.read("@MP|/d/a [x].f137.mp4");
        assert_eq!(
            reader.predicted_path,
            Some(PathBuf::from("/d/a [x].f137.mp4"))
        );
        let Some(RunEvent::Format(lower)) = reader.read("@MR|720|1280") else {
            panic!()
        };
        assert_eq!(lower.resolution, 720);
        assert!(lower.note.contains("1080") && lower.note.contains("720"));
        let Some(RunEvent::Format(vertical)) = reader.read("@MR|1920|1080") else {
            panic!()
        };
        assert_eq!(
            vertical,
            FormatResult {
                resolution: 1080,
                note: String::new()
            }
        );
        let Some(RunEvent::Format(audio)) = reader.read("@MR|NA|NA") else {
            panic!()
        };
        assert_eq!(audio.resolution, 0);
    }

    #[test]
    fn without_ffmpeg_the_format_says_why() {
        let format = DownloadFormat::new(MediaKind::Audio, Quality::Best, AudioFormat::Mp3);
        let reader = LineReader::new(format, false);
        assert_eq!(reader.verdict(0).note, t(s::Download_NoteNoFFmpegAudio));
    }

    #[test]
    fn the_error_line_beats_a_later_warning() {
        let format = DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a);
        let mut reader = LineReader::new(format, true);
        reader.read("[youtube] Extracting URL");
        reader.read("ERROR: [youtube] x: Private video");
        reader.read("WARNING: your yt-dlp is more than 90 days old");
        assert_eq!(
            reader.rest.last_error(),
            "ERROR: [youtube] x: Private video"
        );
        let mut quiet = LineReader::new(format, true);
        quiet.read("something broke");
        quiet.read("WARNING: old");
        assert_eq!(quiet.rest.last_error(), "something broke");
        // Of a download in fragments that warns about each only the warnings were kept.
        for fragment in 0..MAX_ERROR_LINES {
            quiet.read(&format!("WARNING: fragment {fragment} not found"));
        }
        quiet.read("ERROR: The downloaded file is empty");
        assert_eq!(
            quiet.rest.last_error(),
            "ERROR: The downloaded file is empty"
        );
    }

    #[test]
    fn the_file_is_found_even_without_after_move() {
        let dir = tempfile::tempdir().unwrap();
        let format = DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a);
        let started = SystemTime::now() - std::time::Duration::from_secs(5);
        let mut reader = LineReader::new(format, true);
        std::fs::write(dir.path().join("a [x].mp4"), b"v").unwrap();
        std::fs::write(dir.path().join("b [y].mp4.part"), b"p").unwrap();
        reader.read(&format!(
            "@MP|{}",
            dir.path().join("a [x].f137.mp4").display()
        ));
        assert_eq!(
            reader.resolve_file(dir.path(), started),
            Some(dir.path().join("a [x].mp4"))
        );
        let empty = LineReader::new(format, true);
        assert_eq!(
            empty.resolve_file(dir.path(), started),
            Some(dir.path().join("a [x].mp4"))
        );
    }

    /// yt-dlp's estimate is a Python float ("15728640.0"), which is all there is for a
    /// video that comes in fragments (HLS, DASH): the bar stayed at 0 % to the end.
    #[test]
    fn an_estimated_size_moves_the_bar() {
        let format = DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a);
        let mut reader = LineReader::new(format, true);
        let line = "@ML|downloading|3932160|NA|15728640.0|NA|NA";
        let Some(RunEvent::Progress(p)) = reader.read(line) else {
            panic!()
        };
        assert_eq!((p.total, p.percent), (15_728_640, 25.0));
    }
}
