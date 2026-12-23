//! The Download tab's flow, headless, with a FAKE yt-dlp: a shell script this test
//! writes, which records its argument vector, prints upstream-shaped progress and marker
//! lines and writes a file. The file then goes up through the task flow to the
//! reference server on 127.0.0.1:8420 and is deleted afterwards.
//!
//! The upload half needs `_wzorzec/qa-accounts.env` and the server; without either it
//! says so and passes. Nothing here runs a real yt-dlp or touches the internet.

// The fake yt-dlp is a POSIX shell script.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use modlight_api::{Api, Credential, UploadQuery};
use modlight_core::config::AppConfig;
use modlight_core::download::cookies::{NetscapeCookie, YouTubeCookies};
use modlight_core::download::item::{Delivery, DownloadQueue, State};
use modlight_core::download::run::{self, RunEvent, RunSpec};
use modlight_core::download::{
    AudioFormat, Destination, DownloadFormat, DownloadLink, MediaKind, Quality,
};
use modlight_core::tasks::context::TaskContext;
use modlight_core::tasks::host::{TaskAnswer, TaskChannel, TaskMessage};
use modlight_core::tasks::info::TaskStatus;
use modlight_core::tasks::manager::TaskManager;
use modlight_core::tasks::settings::{AppUploadSettings, TaskSettings};
use modlight_core::tasks::upload_manager;
use modlight_core::tasks::worker::TaskState;
use modlight_core::upload::queue::{AccountSlot, QueueAccount, UploadQueue};
use modlight_core::upload::store::QueueStore;
use modlight_core::upload::transport::ApiTransport;
use tokio_util::sync::CancellationToken;

#[path = "../../modlight-api/tests/common/mod.rs"]
mod common;

fn qa_env() -> Option<HashMap<String, String>> {
    let path = std::env::var_os("MODLIGHT_QA_ENV")
        .map(PathBuf::from)
        .or_else(|| {
            let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            loop {
                let candidate = dir.join("_wzorzec").join("qa-accounts.env");
                if candidate.is_file() {
                    return Some(candidate);
                }
                if !dir.pop() {
                    return None;
                }
            }
        })?;
    let text = std::fs::read_to_string(path).ok()?;
    Some(
        text.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect(),
    )
}

fn qa(what: &str) -> Option<Credential> {
    let Some(env) = qa_env() else {
        eprintln!("{what}: upload half skipped, no _wzorzec/qa-accounts.env");
        return None;
    };
    if std::net::TcpStream::connect_timeout(&common::address(), Duration::from_millis(500)).is_err()
    {
        eprintln!(
            "{what}: upload half skipped, nothing answers on {}",
            common::server()
        );
        return None;
    }
    Some(Credential::new(
        common::server(),
        env.get("QA_APP1_TOKEN_WRITE")
            .expect("QA_APP1_TOKEN_WRITE in qa-accounts.env")
            .clone(),
    ))
}

fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}-{nanos:x}")
}

/// Write the fake yt-dlp. It copies `source` to `<-P folder>/<name>`, after printing
/// what the real one prints with the options the app passes.
fn fake_yt_dlp(dir: &Path, source: &Path, name: &str, fail: Option<&str>) -> (PathBuf, PathBuf) {
    let script = dir.join("yt-dlp");
    let log = dir.join("arguments.log");
    let failure = match fail {
        Some(line) => format!("echo '{line}' >&2\nexit 1\n"),
        None => String::new(),
    };
    let body = format!(
        r#"#!/bin/sh
: > '{log}'
for a in "$@"; do printf '%s\n' "$a" >> '{log}'; done
folder=""
previous=""
for a in "$@"; do
  if [ "$previous" = "-P" ]; then folder="$a"; fi
  previous="$a"
done
echo "[youtube] Extracting URL"
echo "@MT|Fake clip"
echo "@MP|$folder/{stem}.f137.mp4"
echo "@MR|720|1280"
{failure}echo "@ML|downloading|1000|4000|NA|2000.5|3"
echo "@ML|downloading|4000|4000|NA|2500|0"
echo "@ML|finished|4000|4000|NA|NA|NA"
echo "WARNING: this is only a test" >&2
cp '{source}' "$folder/{name}"
echo "@MF|$folder/{name}"
exit 0
"#,
        log = log.display(),
        source = source.display(),
        stem = name.trim_end_matches(".mp4"),
    );
    std::fs::write(&script, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, log)
}

fn spec(tool: &Path, link: &str, folder: &Path, cookies: Option<PathBuf>) -> RunSpec {
    RunSpec {
        tool: tool.to_path_buf(),
        link: DownloadLink::parse(link).unwrap(),
        folder: folder.to_path_buf(),
        prefix: String::new(),
        format: DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a),
        ffmpeg: Some(PathBuf::from("/opt/fake/ffmpeg")),
        quickjs: None,
        cookies,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_fake_yt_dlp_run_is_read_queued_and_uploaded() {
    let rt = runtime();
    let work = tempfile::tempdir().unwrap();
    let profile = work.path().join("profile");
    let downloads = work.path().join("Downloads");
    std::fs::create_dir_all(&profile).unwrap();
    let name = format!("{}.mp4", unique("Fake clip [qa-dl"));
    let name = name.replace(".mp4", "].mp4");
    let source = work.path().join("source.mp4");
    let bytes: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
    std::fs::write(&source, &bytes).unwrap();
    let (tool, log) = fake_yt_dlp(work.path(), &source, &name, None);

    // Signed in to YouTube: the jar goes to a YouTube link, and only to it.
    let jar = YouTubeCookies::new(&profile);
    jar.save(&[NetscapeCookie {
        domain: ".youtube.com".into(),
        path: "/".into(),
        name: "SID".into(),
        value: "fixture".into(),
        secure: true,
        expires_unix: 0,
    }])
    .unwrap();
    let link = DownloadLink::parse("https://www.youtube.com/watch?v=-abc").unwrap();
    assert!(jar.file_for(&link).is_some());

    // The queue and the row, as the tab drives them.
    let mut queue = DownloadQueue::default();
    let id = queue.enqueue(
        link.clone(),
        downloads.clone(),
        false,
        Destination::Both,
        DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a),
        "1080p",
    );
    assert_eq!(queue.next_to_start(), Some(id));
    let cancel = queue.get_mut(id).unwrap().start().unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let outcome = rt.block_on(run::run(
        &spec(&tool, &link.url, &downloads, jar.file_for(&link)),
        &profile,
        Arc::new(move |e| sink.lock().unwrap().push(e)),
        &cancel,
    ));
    assert!(outcome.success, "{outcome:?}");
    assert_eq!(outcome.title.as_deref(), Some("Fake clip"));
    let file = outcome.file_path.clone().unwrap();
    assert_eq!(file, downloads.join(&name));
    assert_eq!(std::fs::read(&file).unwrap(), bytes);

    // What yt-dlp was given: a vector, `--` right before the URL, the jar, ffmpeg.
    let arguments: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(arguments[arguments.len() - 2], "--");
    assert_eq!(arguments[arguments.len() - 1], link.url);
    let at = |flag: &str| arguments.iter().position(|a| a == flag).unwrap();
    // A copy of the jar beside it, gone with the run.
    let lent = PathBuf::from(&arguments[at("--cookies") + 1]);
    assert_eq!(lent.parent(), Some(jar.folder()));
    assert!(lent != jar.file_path() && !lent.exists());
    assert_eq!(arguments[at("--ffmpeg-location") + 1], "/opt/fake/ffmpeg");
    assert!(!arguments.iter().any(|a| a.starts_with("--exec")));

    // What the row heard, applied the way the tab applies it.
    {
        let item = queue.get_mut(id).unwrap();
        for event in events.lock().unwrap().iter() {
            match event {
                RunEvent::Progress(p) => item.apply(p, false),
                RunEvent::Title(t) => item.named(t),
                RunEvent::Format(f) => item.chose(f),
                RunEvent::Announced(path) => item.announced(path.clone()),
            }
        }
        assert_eq!(item.format_text, "720p");
        assert!(!item.note.is_empty(), "1080p was asked, 720p came");
        assert_eq!(
            item.state,
            State::Working,
            "the last progress line was a finish"
        );
    }
    let delivery = queue.get_mut(id).unwrap().finish(&outcome, false);
    assert_eq!(delivery, [Delivery::Upload(file.clone())]);
    assert_eq!(queue.get(id).unwrap().state, State::Completed);

    // The upload through the task flow, when the reference server is there.
    let Some(me) = qa("download flow") else {
        return;
    };
    let uploaded = upload_and_delete(&profile, &me, &file);
    assert!(uploaded.starts_with("http"), "a link: {uploaded}");
}

#[test]
fn a_tiktok_link_never_gets_the_jar_and_a_failure_is_worded() {
    let rt = runtime();
    let work = tempfile::tempdir().unwrap();
    let profile = work.path().join("profile");
    let downloads = work.path().join("Downloads");
    let source = work.path().join("source.mp4");
    std::fs::write(&source, b"x").unwrap();
    let (tool, log) = fake_yt_dlp(
        work.path(),
        &source,
        "never.mp4",
        Some(
            "ERROR: [youtube] x: Private video. Sign in if you have been granted access to this video",
        ),
    );
    let jar = YouTubeCookies::new(&profile);
    jar.save(&[NetscapeCookie {
        domain: ".youtube.com".into(),
        path: "/".into(),
        name: "SID".into(),
        value: "fixture".into(),
        secure: true,
        expires_unix: 0,
    }])
    .unwrap();
    let tiktok = DownloadLink::parse("https://www.tiktok.com/@a/video/1").unwrap();
    assert_eq!(jar.file_for(&tiktok), None);
    let outcome = rt.block_on(run::run(
        &spec(&tool, &tiktok.url, &downloads, jar.file_for(&tiktok)),
        &profile,
        Arc::new(|_| {}),
        &CancellationToken::new(),
    ));
    assert!(!outcome.success);
    assert!(
        !outcome.needs_sign_in,
        "a TikTok link is not offered a YouTube sign-in"
    );
    assert!(!outcome.error.is_empty());
    let arguments = std::fs::read_to_string(&log).unwrap();
    assert!(!arguments.lines().any(|a| a == "--cookies"));

    let youtube = DownloadLink::parse("https://youtu.be/x").unwrap();
    let outcome = rt.block_on(run::run(
        &spec(&tool, &youtube.url, &downloads, jar.file_for(&youtube)),
        &profile,
        Arc::new(|_| {}),
        &CancellationToken::new(),
    ));
    assert!(outcome.needs_sign_in);
}

#[test]
fn a_cancelled_run_stops_at_once() {
    let rt = runtime();
    let work = tempfile::tempdir().unwrap();
    let tool = work.path().join("yt-dlp");
    std::fs::write(
        &tool,
        "#!/bin/sh\necho '@ML|downloading|1|100|NA|1|99'\nsleep 30\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    let started = Instant::now();
    let outcome = rt.block_on(async {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stopper.cancel();
        });
        run::run(
            &spec(&tool, "https://example.com/v", &work.path().join("d"), None),
            work.path(),
            Arc::new(|_| {}),
            &cancel,
        )
        .await
    });
    assert!(outcome.canceled);
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A yt-dlp of `body`, a shell script that finds what it was given in `$folder` and
/// `$cookies`.
fn script(dir: &Path, body: &str) -> PathBuf {
    let tool = dir.join("yt-dlp");
    std::fs::write(
        &tool,
        format!(
            r#"#!/bin/sh
previous=""
for a in "$@"; do
  if [ "$previous" = "-P" ]; then folder="$a"; fi
  if [ "$previous" = "--cookies" ]; then cookies="$a"; fi
  previous="$a"
done
{body}
"#
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    tool
}

/// A row of the queue for `link`, and its next run, the way the tab does both.
struct Row {
    rt: tokio::runtime::Runtime,
    work: tempfile::TempDir,
    queue: DownloadQueue,
    link: DownloadLink,
}

impl Row {
    fn new(link: &str, destination: Destination) -> Row {
        let work = tempfile::tempdir().unwrap();
        let link = DownloadLink::parse(link).unwrap();
        let mut queue = DownloadQueue::default();
        queue.enqueue(
            link.clone(),
            work.path().join("Downloads"),
            destination == Destination::Modlight,
            destination,
            DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a),
            "1080p",
        );
        Row {
            rt: runtime(),
            work,
            queue,
            link,
        }
    }

    fn folder(&self) -> PathBuf {
        self.work.path().join("Downloads")
    }

    fn item(&mut self) -> &mut modlight_core::download::item::DownloadItem {
        self.queue.get_mut(1).unwrap()
    }

    /// Run the row with this yt-dlp; `while_running` happens once a file called
    /// "started" is in the working folder.
    fn run(&mut self, body: &str, while_running: impl FnOnce(&mut Self)) -> Vec<Delivery> {
        let tool = script(self.work.path(), body);
        let jar = YouTubeCookies::new(self.work.path());
        let spec = spec(
            &tool,
            &self.link.url,
            &self.folder(),
            jar.file_for(&self.link),
        );
        let cancel = self.item().start().expect("the row starts");
        let profile = self.work.path().to_path_buf();
        let running = self
            .rt
            .spawn(async move { run::run(&spec, &profile, Arc::new(|_| {}), &cancel).await });
        let started = self.work.path().join("started");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !started.exists() && !running.is_finished() {
            assert!(Instant::now() < deadline, "yt-dlp did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        while_running(self);
        let outcome = self.rt.block_on(running).unwrap();
        let _ = std::fs::remove_file(started);
        let deliveries = self.item().finish(&outcome, false);
        self.queue.discard_canceled();
        deliveries
    }

    /// What is in the row's folder, by name.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.folder())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn session(value: &str) -> NetscapeCookie {
    NetscapeCookie {
        domain: ".youtube.com".into(),
        path: "/".into(),
        name: "SID".into(),
        value: value.into(),
        secure: true,
        expires_unix: 0,
    }
}

/// yt-dlp writes the cookies back when it ends. It had the jar itself, so whoever signed
/// out of YouTube while a download ran was signed in again a minute later, although the
/// panel says that signing out deletes the session; and signing in anew was undone.
#[test]
fn the_end_of_a_download_does_not_undo_a_sign_out() {
    let body = r#"
: > "$folder/../started"
while [ ! -e "$folder/../go" ]; do sleep 0.05; done
grep -q lent "$cookies" || echo "ERROR: these are not the cookies of the start"
echo v > "$folder/clip.mp4"
echo "@ML|finished|1|1|NA|NA|NA"
echo "@MF|$folder/clip.mp4"
printf '# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\trefreshed\n' > "$cookies"
"#;
    type Meanwhile = fn(&YouTubeCookies);
    let cases: [(&str, Meanwhile, Option<&str>); 3] = [
        ("nothing", |_| {}, Some("refreshed")),
        ("signed out", |jar| jar.sign_out(), None),
        (
            "signed in anew",
            |jar| {
                jar.save(&[session("anew")]).unwrap();
            },
            Some("anew"),
        ),
    ];
    for (what, meanwhile, expected) in cases {
        let mut row = Row::new("https://youtu.be/x", Destination::Disk);
        let jar = YouTubeCookies::new(row.work.path());
        jar.save(&[session("lent")]).unwrap();
        let theirs = jar.clone();
        row.run(body, move |row| {
            meanwhile(&theirs);
            std::fs::write(row.work.path().join("go"), b"").unwrap();
        });
        assert_eq!(row.item().state, State::Completed, "{what}");
        let kept = std::fs::read_to_string(jar.file_path()).ok();
        assert_eq!(jar.is_signed_in(), expected.is_some(), "{what}");
        match expected {
            Some(value) => assert!(kept.unwrap().contains(value), "{what}"),
            None => assert_eq!(kept, None, "{what}"),
        }
        let left = std::fs::read_dir(jar.folder()).unwrap().count();
        assert_eq!(left, usize::from(expected.is_some()), "{what}: a copy left");
    }
}

/// A post with three videos: all of them came down, the last one was sent, and the
/// others were swept away with the temporary folder a day later.
#[test]
fn every_file_of_one_address_is_sent() {
    let mut row = Row::new("https://x.com/somebody/status/1", Destination::Modlight);
    let sent = row.run(
        r#"
for n in 1 2 3; do
  echo "@MP|$folder/clip $n.mp4"
  echo "@ML|finished|1|1|NA|NA|NA"
  echo "video" > "$folder/clip $n.mp4"
  echo "@MF|$folder/clip $n.mp4"
done
"#,
        |_| {},
    );
    let folder = row.folder();
    let all = ["clip 1.mp4", "clip 2.mp4", "clip 3.mp4"];
    assert_eq!(sent, all.map(|name| Delivery::Upload(folder.join(name))));
    assert_eq!(row.item().title, "clip 1.mp4 (+2)");
    assert_eq!(row.item().size_text, "18 B");
}

/// An album with one track that cannot be had: yt-dlp fetches the others and ends with an
/// error, and nothing at all was sent, however often it was tried again.
#[test]
fn what_came_down_before_a_failure_is_sent_once() {
    let mut row = Row::new("https://soundcloud.com/a/sets/b", Destination::Both);
    let one = r#"
echo "one" > "$folder/one.mp3"
echo "@MF|$folder/one.mp3"
"#;
    let failed = format!("{one}\necho 'ERROR: [soundcloud] two: Private video' >&2\nexit 1");
    let sent = row.run(&failed, |_| {});
    let folder = row.folder();
    assert_eq!(sent, [Delivery::Upload(folder.join("one.mp3"))]);
    assert_eq!(row.item().state, State::Failed);
    assert!(row.item().can_retry());
    assert!(row.item().detail.contains('1'), "{}", row.item().detail);
    // Again, and this time the rest comes too: only that is sent.
    row.item().retry();
    let two = r#"
echo "two" > "$folder/two.mp3"
echo "@MF|$folder/two.mp3"
"#;
    let sent = row.run(&format!("{one}{two}"), |_| {});
    assert_eq!(sent, [Delivery::Upload(folder.join("two.mp3"))]);
    assert_eq!(row.item().state, State::Completed);
}

/// Fetched in 360p while ffmpeg was missing, then asked for again in 1080p: yt-dlp left
/// the file alone and the row said "1080p", done.
#[test]
fn a_file_that_was_there_before_is_not_passed_off_as_fetched() {
    let there = r#"
echo "@MP|$folder/clip [x].mp4"
echo "@MR|1080|1920"
echo "video" > "$folder/clip [x].mp4"
echo "@MF|$folder/clip [x].mp4"
"#;
    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    row.run(there, |_| {});
    assert_eq!(row.item().state, State::Completed);
    assert!(!row.item().note.is_empty(), "nothing was fetched");

    // The same words about a file this row did fetch, before it was stopped, are wrong.
    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    row.run(
        r#"
echo "@ML|downloading|1|2|NA|NA|NA"
: > "$folder/../started"
sleep 30
"#,
        |row| row.item().pause(),
    );
    assert_eq!(row.item().state, State::Paused);
    row.item().resume();
    row.run(there, |_| {});
    assert_eq!(row.item().state, State::Completed);
    assert_eq!(row.item().note, "");
}

/// "Cancel" on a big download left its halves in the person's folder for good. A pause
/// keeps them: that is what it is for.
#[test]
fn a_cancelled_download_leaves_no_halves_behind() {
    let body = r#"
for name in "clip [x].f137.mp4" "clip [x].f140.m4a.part" "clip [x].f140.m4a.part-Frag3" \
  "clip [x].f140.m4a.ytdl" "clip [x].en.vtt" "clip [y].mp4.part"; do
  echo half > "$folder/$name"
done
echo "@MP|$folder/clip [x].mp4"
: > "$folder/../started"
sleep 30
"#;
    let mine = ["clip [x].en.vtt", "clip [y].mp4.part"];
    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    row.run(body, |row| row.item().cancel());
    assert_eq!(row.item().state, State::Canceled);
    assert_eq!(row.files(), mine);

    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    row.run(body, |row| row.item().pause());
    assert_eq!(row.item().state, State::Paused);
    assert_eq!(row.files().len(), 6);
    row.item().cancel();
    row.queue.discard_canceled();
    assert_eq!(row.item().state, State::Canceled);
    assert_eq!(row.files(), mine);

    // The same address once more, instead of "Resume": that row goes on from the halves,
    // so they are not the paused one's to throw away.
    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    row.run(body, |row| row.item().pause());
    let (link, folder, format) = (row.link.clone(), row.folder(), row.item().format);
    let again = row
        .queue
        .enqueue(link, folder, false, Destination::Disk, format, "1080p");
    row.item().cancel();
    row.queue.discard_canceled();
    assert_eq!(row.files().len(), 6);
    row.queue.get_mut(again).unwrap().cancel();
}

/// yt-dlp is one file that unpacks itself into the temporary folder and clears that when
/// it ends; killed outright it left tens of MB there with every pause.
#[test]
fn a_stopped_yt_dlp_may_clear_up_after_itself() {
    let mut row = Row::new("https://youtu.be/x", Destination::Disk);
    let unpacked = row.work.path().join("_MEI123");
    row.run(
        r#"
trap 'rm -rf "$folder/../_MEI123"; exit 143' TERM
mkdir "$folder/../_MEI123"
: > "$folder/../started"
sleep 30 &
wait
"#,
        |row| row.item().pause(),
    );
    assert_eq!(row.item().state, State::Paused);
    assert!(!unpacked.exists());
    // One that does not listen is killed all the same.
    let since = Instant::now();
    row.item().resume();
    row.run(
        "trap '' TERM\n: > \"$folder/../started\"\nwhile :; do sleep 0.1; done",
        |row| row.item().cancel(),
    );
    assert_eq!(row.item().state, State::Canceled);
    assert!(since.elapsed() < Duration::from_secs(10));
}

/// Upload `file` through `UploadManager.UploadFile` as the tab does, wait for it, read
/// the link, and delete what went up.
fn upload_and_delete(profile: &Path, me: &Credential, file: &Path) -> String {
    let runtime = runtime();
    let api = Api::new("0.7.7").unwrap();
    let slot: AccountSlot = Arc::new(RwLock::new(Some(QueueAccount {
        host: common::server().to_string(),
        token: me.token.clone(),
        tag: String::new(),
        display_name: "QA".into(),
    })));
    let queue = UploadQueue::new(
        QueueStore::new(profile),
        slot.clone(),
        Arc::new(ApiTransport::new(api.clone())),
        Arc::new(|| true),
    );
    let (channel, receiver): (TaskChannel, Receiver<TaskMessage>) =
        TaskChannel::new(Arc::new(|| {}));
    let ctx = TaskContext {
        api: api.clone(),
        tus: modlight_api::TusClient::new("0.7.7").unwrap(),
        account: slot,
        queue,
        channel,
        runtime: runtime.handle().clone(),
        settings: Arc::new(RwLock::new(AppUploadSettings::default())),
        personal_folder: profile.to_path_buf(),
        auto_increment: Arc::new(AtomicI64::new(0)),
        strip_png_color_space: Arc::new(AtomicBool::new(false)),
        custom_uploaders: Default::default(),
    };
    let mut tasks = TaskManager::new(None);
    let settings = TaskSettings::defaults_from(&AppConfig::load(profile));
    upload_manager::upload_file(&mut tasks, file, &settings, &ctx);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut finished: Option<TaskState> = None;
    while finished.is_none() {
        assert!(Instant::now() < deadline, "the upload did not end in 60 s");
        let Ok(message) = receiver.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        match message {
            TaskMessage::Event { task, event } => {
                let outcome = tasks.handle_event(task, event, &ctx);
                if outcome.finished {
                    finished = tasks.find(task).map(|t| t.snapshot());
                }
            }
            TaskMessage::Ask { reply, .. } => {
                let _ = reply.send(TaskAnswer::SignIn(false));
            }
            TaskMessage::Effect(_) => {}
        }
    }
    let state = finished.unwrap();
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    // Delete whatever went up, by its name, before judging the outcome.
    runtime.block_on(async {
        for trashed in [false, true] {
            let Ok(page) = api
                .get_uploads(
                    me,
                    &UploadQuery {
                        page: 1,
                        per_page: 120,
                        search: Some(name.clone()),
                        trashed,
                        ..Default::default()
                    },
                )
                .await
            else {
                continue;
            };
            let ids: Vec<String> = page
                .items
                .unwrap_or_default()
                .into_iter()
                .filter(|row| row.filename.as_deref() == Some(name.as_str()))
                .filter_map(|row| row.id)
                .collect();
            if !ids.is_empty() {
                let _ = api.delete_uploads(me, &ids, "trash").await;
                let _ = api.delete_uploads(me, &ids, "permanent").await;
            }
        }
    });
    assert_eq!(
        state.status,
        TaskStatus::Completed,
        "{:?}",
        state.info.result.errors
    );
    state.info.result.url.clone()
}
