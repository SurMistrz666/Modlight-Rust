//! Custom uploaders end to end: tasks through hosts of the kinds ShareX users have (an
//! image host with JSON, a paste site, a plain-text file host, a presigned PUT, ...),
//! played by stand-ins on 127.0.0.1. Nothing here talks to anything else.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use modlight_api::{Api, TusClient};
use modlight_core::custom_uploader::engine;
use modlight_core::custom_uploader::syntax::NoPrompter;
use modlight_core::custom_uploader::{
    CustomUploaderItem, CustomUploaders, Limits, Payload, UploaderKind, import,
};
use modlight_core::tasks::host::{TaskChannel, TaskEvent, TaskMessage};
use modlight_core::tasks::info::{DataType, TaskMetadata, TaskStatus};
use modlight_core::tasks::settings::{AfterCaptureTasks, AfterUploadTasks, AppUploadSettings};
use modlight_core::tasks::worker::{TaskData, TaskState, WorkerTask};
use modlight_core::tasks::{
    PrivateText, TaskAnswer, TaskContext, TaskEffect, TaskManager, TaskQuestion, TaskSettings,
    custom,
};
use modlight_core::upload::queue::{AccountSlot, QueueAccount, UploadQueue};
use modlight_core::upload::store::QueueStore;
use modlight_core::upload::transport::ApiTransport;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------------
// What the app logged, for the tests about secrets
// ---------------------------------------------------------------------------------

struct Recorder;

static LOG: Mutex<String> = Mutex::new(String::new());

impl log::Log for Recorder {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        // The app's own lines: the debug log has no others at its level.
        if record.target().starts_with("modlight") {
            let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
            log.push_str(&format!("{}\n", record.args()));
        }
    }

    fn flush(&self) {}
}

fn record_the_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        log::set_logger(&Recorder).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
}

fn logged() -> String {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

// ---------------------------------------------------------------------------------
// A host
// ---------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    /// The parts of a multipart body: the head's lines and the content.
    fn parts(&self) -> Vec<(String, Vec<u8>)> {
        let boundary = self
            .header("content-type")
            .and_then(|t| t.strip_prefix("multipart/form-data; boundary="))
            .expect("a multipart body");
        let mark = format!("--{boundary}");
        let mut parts = Vec::new();
        let mut rest = &self.body[..];
        let find = |hay: &[u8], what: &[u8]| hay.windows(what.len()).position(|w| w == what);
        loop {
            let at = find(rest, mark.as_bytes()).expect("a boundary");
            rest = &rest[at + mark.len()..];
            if rest.starts_with(b"--\r\n") {
                assert_eq!(rest.len(), 4, "nothing behind the last boundary");
                return parts;
            }
            let head_end = find(rest, b"\r\n\r\n").unwrap();
            let head = String::from_utf8(rest[2..head_end].to_vec()).unwrap();
            let end = find(rest, format!("\r\n{mark}").as_bytes()).unwrap();
            parts.push((head, rest[head_end + 4..end].to_vec()));
        }
    }

    /// The plain fields of a multipart body.
    fn fields(&self) -> Vec<(String, String)> {
        self.parts()
            .into_iter()
            .filter(|(head, _)| !head.contains("filename="))
            .map(|(head, value)| {
                let name = head.split("name=\"").nth(1).unwrap();
                (
                    name.split('"').next().unwrap().to_string(),
                    String::from_utf8(value).unwrap(),
                )
            })
            .collect()
    }
}

enum Reply {
    /// A status, headers and a body.
    Answer(u16, Vec<(String, String)>, Vec<u8>),
    /// Close the connection without a word.
    Drop,
    /// Read the request and say nothing until the test ends.
    Silence,
    /// A chunked body that never ends.
    Endless,
    /// Half a body, then close.
    Half,
}

fn answer(status: u16, body: &str) -> Reply {
    Reply::Answer(status, Vec::new(), body.as_bytes().to_vec())
}

fn answer_with(status: u16, headers: &[(&str, &str)], body: &str) -> Reply {
    Reply::Answer(
        status,
        headers
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
        body.as_bytes().to_vec(),
    )
}

struct Host {
    origin: String,
    requests: Arc<Mutex<Vec<Request>>>,
    over: Arc<AtomicBool>,
}

impl Host {
    fn new(reply: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Host {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let over = Arc::new(AtomicBool::new(false));
        let reply = Arc::new(reply);
        let (seen, ended) = (requests.clone(), over.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if ended.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else { return };
                let (seen, ended, reply) = (seen.clone(), ended.clone(), reply.clone());
                std::thread::spawn(move || {
                    let _ = serve(stream, &seen, &ended, reply.as_ref());
                });
            }
        });
        Host {
            origin,
            requests,
            over,
        }
    }

    /// A stand-in that takes a first request whole and answers 307, and reads the body of
    /// the second one in small sips before it answers.
    fn reading_slowly() -> Host {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let over = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            for (number, stream) in listener.incoming().take(2).enumerate() {
                let Ok(stream) = stream else { return };
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut reader = BufReader::new(stream);
                    let mut length = 0usize;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 2 {
                        if let Some(value) =
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                        line.clear();
                    }
                    let mut sip = vec![0; 1024 * 1024];
                    while length > 0 {
                        let take = length.min(sip.len());
                        if reader.read_exact(&mut sip[..take]).is_err() {
                            return;
                        }
                        length -= take;
                        if number == 1 {
                            std::thread::sleep(Duration::from_millis(60));
                        }
                    }
                    let reply = if number == 0 {
                        "HTTP/1.1 307 Again\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n"
                            .to_string()
                    } else {
                        let body = r#"{"url":"https://h/a"}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    let _ = out.write_all(reply.as_bytes());
                });
            }
        });
        Host {
            origin,
            requests: Arc::default(),
            over,
        }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn only(&self) -> Request {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "one request");
        requests[0].clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
        if let Some(address) = self.origin.strip_prefix("http://") {
            let _ = TcpStream::connect(address);
        }
    }
}

fn serve(
    stream: TcpStream,
    seen: &Mutex<Vec<Request>>,
    over: &AtomicBool,
    reply: &(dyn Fn(&Request, usize) -> Reply + Send + Sync),
) -> std::io::Result<()> {
    let mut out = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut first = line.split(' ');
        let method = first.next().unwrap_or_default().to_string();
        let target = first.next().unwrap_or_default().to_string();
        let mut headers = Vec::new();
        let mut length = 0usize;
        loop {
            line.clear();
            reader.read_line(&mut line)?;
            let text = line.trim_end();
            if text.is_empty() {
                break;
            }
            let (name, value) = text.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
            assert!(
                !name.eq_ignore_ascii_case("transfer-encoding"),
                "the length is always stated"
            );
            headers.push((name.to_string(), value.trim().to_string()));
        }
        let mut body = vec![0; length];
        if length > 0 {
            reader.read_exact(&mut body)?;
        }
        let request = Request {
            method,
            target,
            headers,
            body,
        };
        let number = {
            let mut seen = seen.lock().unwrap();
            seen.push(request.clone());
            seen.len()
        };
        match reply(&request, number) {
            Reply::Answer(status, headers, body) => {
                let mut head = format!("HTTP/1.1 {status} Stub\r\n");
                for (name, value) in &headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                out.write_all(head.as_bytes())?;
                out.write_all(&body)?;
            }
            Reply::Drop => return Ok(()),
            Reply::Silence => {
                while !over.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                return Ok(());
            }
            Reply::Endless => {
                out.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")?;
                let chunk = vec![b'x'; 64 * 1024];
                while !over.load(Ordering::SeqCst) {
                    out.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())?;
                    out.write_all(&chunk)?;
                    out.write_all(b"\r\n")?;
                }
                return Ok(());
            }
            Reply::Half => {
                out.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"url\":")?;
                return Ok(());
            }
        }
    }
}

// ---------------------------------------------------------------------------------
// The window's side
// ---------------------------------------------------------------------------------

struct App {
    runtime: tokio::runtime::Runtime,
    ctx: TaskContext,
    receiver: Receiver<TaskMessage>,
    tasks: TaskManager,
    profile: tempfile::TempDir,
    effects: Vec<TaskEffect>,
    questions: Vec<String>,
    /// What each question is answered with, in order; nothing left: the window is gone.
    answers: Vec<TaskAnswer>,
    progressed: bool,
}

impl App {
    /// Nobody signed in; nothing custom.
    fn new() -> App {
        App::signed_in(None)
    }

    /// Signed in at a stand-in for Modlight.
    fn signed_in(host: Option<&str>) -> App {
        record_the_log();
        modlight_core::l10n::set_language(modlight_core::l10n::Language::English);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let api = Api::new("0.0.0").unwrap();
        let tus = TusClient::new("0.0.0").unwrap();
        let account: AccountSlot = Arc::new(RwLock::new(host.map(|host| QueueAccount {
            host: host.into(),
            token: "stand-in-token".into(),
            tag: String::new(),
            display_name: "QA".into(),
        })));
        let queue = UploadQueue::new(
            QueueStore::new(profile.path()),
            account.clone(),
            Arc::new(ApiTransport::with_tus(api.clone(), tus.clone())),
            Arc::new(|| true),
        );
        let (channel, receiver) = TaskChannel::new(Arc::new(|| {}));
        let ctx = TaskContext {
            api,
            tus,
            account,
            queue,
            channel,
            runtime: runtime.handle().clone(),
            settings: Arc::new(RwLock::new(AppUploadSettings::default())),
            personal_folder: profile.path().to_path_buf(),
            auto_increment: Arc::new(AtomicI64::new(0)),
            strip_png_color_space: Arc::new(AtomicBool::new(false)),
            custom_uploaders: Default::default(),
        };
        App {
            runtime,
            ctx,
            receiver,
            tasks: TaskManager::new(None),
            profile,
            effects: Vec::new(),
            questions: Vec::new(),
            answers: Vec::new(),
            progressed: false,
        }
    }

    /// Use the uploader in `sxcu` for every kind.
    fn with(sxcu: &str) -> App {
        let app = App::new();
        app.uses(sxcu);
        app
    }

    fn uses(&self, sxcu: &str) {
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(uploader(sxcu));
        for kind in UploaderKind::ALL {
            config.set_used(kind, true);
        }
        self.ctx.set_custom_uploaders(Arc::new(config));
    }

    fn settings(&self) -> TaskSettings {
        let mut settings = TaskSettings::default();
        settings.general_settings.play_sound_after_upload = false;
        settings
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.profile.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn upload_file(&mut self, name: &str, bytes: &[u8]) -> TaskState {
        let path = self.file(name, bytes);
        let settings = self.settings();
        self.upload_path(&path, settings)
    }

    fn upload_path(&mut self, path: &Path, settings: TaskSettings) -> TaskState {
        let task = WorkerTask::file_upload(path, settings, &self.ctx).unwrap();
        self.run(task)
    }

    fn upload_text(&mut self, text: &str) -> TaskState {
        let mut settings = self.settings();
        settings.advanced_settings.text_task_save_as_file = false;
        let task = WorkerTask::text_upload(text, settings, &self.ctx);
        self.run(task)
    }

    fn shorten(&mut self, url: &str) -> TaskState {
        let task = WorkerTask::url_shortener(url, self.settings());
        self.run(task)
    }

    fn start(&mut self, task: WorkerTask) -> u64 {
        let id = task.id;
        let ctx = self.ctx.clone();
        self.tasks.start(task, &ctx);
        id
    }

    fn run(&mut self, task: WorkerTask) -> TaskState {
        let id = self.start(task);
        self.wait(id, |_, _| {})
    }

    /// Play the window until the task ends; `each` sees every event of it first.
    fn wait(&mut self, id: u64, mut each: impl FnMut(&mut App, TaskEvent)) -> TaskState {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.receiver.recv_timeout(left).expect("the task ends") {
                TaskMessage::Event { task, event } => {
                    if task == id {
                        each(self, event);
                    }
                    self.progressed |= event == TaskEvent::UploadProgressChanged;
                    let ctx = self.ctx.clone();
                    let outcome = self.tasks.handle_event(task, event, &ctx);
                    self.effects.extend(outcome.effects);
                    if task == id && event == TaskEvent::TaskCompleted {
                        return self.tasks.find(id).unwrap().snapshot();
                    }
                }
                TaskMessage::Ask {
                    question, reply, ..
                } => {
                    self.questions.push(match &question {
                        TaskQuestion::CustomUploaderInput {
                            uploader,
                            host,
                            title,
                            default,
                        } => {
                            assert_eq!(uploader, "Stub host");
                            assert!(host.starts_with("127.0.0.1:"), "{host}");
                            format!("input {title}|{}", default.as_str())
                        }
                        TaskQuestion::CustomUploaderSelect { values, .. } => {
                            let values: Vec<&str> =
                                values.iter().map(PrivateText::as_str).collect();
                            format!("select {}", values.join("|"))
                        }
                        TaskQuestion::SignIn => "sign in".into(),
                        other => format!("{other:?}"),
                    });
                    if self.answers.is_empty() {
                        drop(reply);
                    } else {
                        let _ = reply.send(self.answers.remove(0));
                    }
                }
                TaskMessage::Effect(effect) => self.effects.push(effect),
            }
        }
    }

    fn copied(&self) -> Vec<String> {
        self.effects
            .iter()
            .filter_map(|e| match e {
                TaskEffect::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

/// The uploader a `.sxcu` holds, as the import reads it.
fn uploader(sxcu: &str) -> CustomUploaderItem {
    let mut import = import::read_text(sxcu).unwrap_or_else(|e| panic!("{e}: {sxcu}"));
    assert_eq!(import.uploaders.len(), 1, "{:?}", import.refused);
    import.uploaders.remove(0).item
}

/// A file host that answers with `body`, for the settings in `fields`.
fn sxcu(origin: &str, fields: &str) -> String {
    format!(
        r#"{{"Version":"15.0.0","Name":"Stub host","DestinationType":"FileUploader",
        "RequestURL":"{origin}/up",{fields}}}"#
    )
}

const MULTIPART: &str = r#""Body":"MultipartFormData","FileFormName":"file","URL":"{json:url}""#;

fn errors(state: &TaskState) -> String {
    state.info.result.errors.to_string()
}

// ---------------------------------------------------------------------------------
// The kinds of hosts
// ---------------------------------------------------------------------------------

/// An image host like imgur: an authorization header, JSON with nested paths, a deletion
/// link made from a hash, a link to the thumbnail by a regular expression.
#[test]
fn an_image_host_with_json() {
    let host = Host::new(|_, _| {
        answer(
            200,
            r#"{"data":{"id":"AbC12","deletehash":"del9","link":"https:\/\/i.example\/AbC12.png",
               "sizes":[{"w":160,"url":"https://i.example/t160"},{"w":640,"url":"https://i.example/t640"}]},
               "success":true,"status":200}"#,
        )
    });
    let mut app = App::with(&format!(
        r#"{{"Version":"13.4.0","Name":"Imgur-like","DestinationType":"ImageUploader",
        "RequestMethod":"POST","RequestURL":"{}/3/image","Headers":{{"Authorization":"Client-ID abc"}},
        "Body":"MultipartFormData","Arguments":{{"type":"file","title":"$filename$"}},
        "FileFormName":"image","URL":"$json:data.link$",
        "ThumbnailURL":"$json:data.sizes[?(@.w == 160)].url$",
        "DeletionURL":"https://example.com/delete/$json:data.deletehash$",
        "ErrorMessage":"$json:data.error$"}}"#,
        host.origin
    ));
    let metadata = TaskMetadata {
        image: Some(Arc::new(image::RgbaImage::new(16, 8))),
        ..TaskMetadata::default()
    };
    let mut settings = app.settings();
    settings.after_capture_job = AfterCaptureTasks::UploadImageToHost;
    let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &app.ctx);
    let state = app.run(task);
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    let result = &state.info.result;
    assert_eq!(result.url, "https://i.example/AbC12.png");
    assert_eq!(result.thumbnail_url, "https://i.example/t160");
    assert_eq!(result.deletion_url, "https://example.com/delete/del9");
    assert_eq!(app.copied(), ["https://i.example/AbC12.png"]);
    assert!(app.questions.is_empty(), "no account is needed");
    let request = host.only();
    assert_eq!(
        (request.method.as_str(), request.target.as_str()),
        ("POST", "/3/image")
    );
    assert_eq!(request.header("authorization"), Some("Client-ID abc"));
    assert_eq!(request.header("cache-control"), Some("no-cache"));
    assert!(
        request
            .header("user-agent")
            .unwrap()
            .starts_with("Modlight/")
    );
    assert_eq!(request.header("cookie"), None);
    assert_eq!(
        request.fields(),
        [
            ("type".to_string(), "file".to_string()),
            ("title".into(), "shot.png".into())
        ]
    );
    let parts = request.parts();
    let (head, bytes) = parts.last().unwrap();
    assert_eq!(
        head,
        "Content-Disposition: form-data; name=\"image\"; filename=\"shot.png\"\r\nContent-Type: image/png"
    );
    assert_eq!(&bytes[1..4], b"PNG");
    // The history says where it is.
    let item = state.info.history_item();
    assert_eq!(item.host, "Imgur-like");
    assert_eq!(item.thumbnail_url, "https://i.example/t160");
    assert_eq!(item.deletion_url, "https://example.com/delete/del9");
    assert_eq!(app.ctx.queue.count(), 0);
}

/// A paste site like pastebin: form fields, the link as plain text.
#[test]
fn a_paste_site_with_a_form() {
    let host = Host::new(|_, _| answer(200, "https://paste.example/AbC"));
    let mut app = App::with(&format!(
        r#"{{"Version":"15.0.0","Name":"Paste-like","DestinationType":"TextUploader",
        "RequestURL":"{}/api/api_post.php","Body":"FormURLEncoded",
        "Arguments":{{"api_dev_key":"devkey1","api_option":"paste","api_paste_code":"{{input}}",
        "api_paste_name":"{{filename}}","empty":""}}}}"#,
        host.origin
    ));
    let state = app.upload_text("Zażółć & \"gęślą\"\nlinia 2 = {x}");
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.url, "https://paste.example/AbC");
    let request = host.only();
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect();
    assert_eq!(pairs[2].1, "Zażółć & \"gęślą\"\nlinia 2 = {x}");
    assert!(pairs[3].1.ends_with(".txt"));
    assert!(request.text().ends_with("&empty"), "{}", request.text());
}

/// A file host like catbox: several arguments, a name in UTF-8, the link and a line break.
#[test]
fn a_file_host_with_plain_text() {
    let host = Host::new(|_, _| answer(200, "https://files.example/q1w2e3.zip\n"));
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"MultipartFormData","FileFormName":"fileToUpload",
        "Arguments":{"reqtype":"fileupload","userhash":"hash123456","note":"ż {base64:ó}"}"#,
    ));
    let state = app.upload_file(
        "zażółć gęślą \"jaźń\".zip",
        b"PK\x03\x04 bytes \r\n--x\r\n\x00\xff",
    );
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.url, "https://files.example/q1w2e3.zip");
    assert_eq!(app.copied(), ["https://files.example/q1w2e3.zip"]);
    let request = host.only();
    assert_eq!(
        request.fields(),
        [
            ("reqtype".to_string(), "fileupload".to_string()),
            ("userhash".into(), "hash123456".into()),
            ("note".into(), "ż w7M=".into())
        ]
    );
    let parts = request.parts();
    let (head, bytes) = parts.last().unwrap();
    assert!(
        head.contains("name=\"fileToUpload\"; filename=\"zażółć gęślą \\\"jaźń\\\".zip\""),
        "{head}"
    );
    assert!(head.contains("Content-Type: application/zip"));
    assert_eq!(bytes, b"PK\x03\x04 bytes \r\n--x\r\n\x00\xff");
    assert!(app.progressed, "the upload was followed");
}

/// With the switch on, a photo reaches the host without the place it was taken at, and
/// the file on disk stays as it was. A photo that cannot be cleaned is not sent at all,
/// and says why; with the switch off everything goes as it is.
#[test]
fn a_photo_is_sent_without_its_metadata() {
    let mut photo = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut photo)
        .encode(&[90; 3 * 16 * 16], 16, 16, image::ExtendedColorType::Rgb8)
        .unwrap();
    // An EXIF block behind the first marker: a camera and the head of a GPS block.
    let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x0f\0\x02\0\0\0\x0a\0\0\0\x1a\0\0\0\0PhoneMaker";
    let segment = [&[0xFF, 0xE1, 0, exif.len() as u8 + 2], exif.as_slice()].concat();
    photo.splice(2..2, segment);
    let has = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).any(|w| w == what);
    assert!(has(&photo, b"PhoneMaker"));

    let host = Host::new(|_, _| answer(200, r#"{"url":"https://img.example/1.jpg"}"#));
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let strip = |app: &App, on: bool| {
        let mut config = (*app.ctx.custom_uploaders().unwrap()).clone();
        config.strip_metadata = on;
        app.ctx.set_custom_uploaders(Arc::new(config));
    };
    strip(&app, true);
    let state = app.upload_file("holiday.jpg", &photo);
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    let sent = host.only().parts().last().unwrap().1.clone();
    assert!(!has(&sent, b"PhoneMaker") && !has(&sent, b"Exif"));
    let pixels = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().into_rgb8();
    assert_eq!(pixels(&sent), pixels(&photo));
    let on_disk = std::fs::read(app.profile.path().join("holiday.jpg")).unwrap();
    assert_eq!(on_disk, photo);

    let damaged = &photo[..70];
    let state = app.upload_file("cut.jpg", damaged);
    assert_eq!(host.requests().len(), 1, "nothing was sent");
    assert!(
        errors(&state).contains("could not be removed, so it was not sent"),
        "{}",
        errors(&state)
    );
    // What is no picture is none of its business.
    app.upload_file("notes.txt", b"text");
    assert_eq!(host.requests()[1].parts().last().unwrap().1, b"text");

    strip(&app, false);
    app.upload_file("again.jpg", damaged);
    assert_eq!(host.requests()[2].parts().last().unwrap().1, damaged);
}

/// A presigned PUT like S3's: the file as the body, a signature in the query, no answer
/// to read, the link made from the name.
#[test]
fn a_presigned_put() {
    let host = Host::new(|_, _| answer(200, ""));
    let mut app = App::with(&format!(
        r#"{{"Version":"15.0.0","Name":"S3-like","DestinationType":"FileUploader",
        "RequestMethod":"PUT","RequestURL":"{}/bucket/{{filename}}",
        "Parameters":{{"X-Amz-Signature":"sig+/=1","X-Amz-Expires":"300"}},
        "Headers":{{"x-amz-acl":"public-read","Content-Type":"application/x-own"}},
        "Body":"Binary","URL":"https://cdn.example/{{filename}}"}}"#,
        host.origin
    ));
    let state = app.upload_file("a b+c.bin", b"raw");
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.url, "https://cdn.example/a%20b%2Bc.bin");
    let request = host.only();
    assert_eq!(request.method, "PUT");
    assert_eq!(
        request.target,
        "/bucket/a%20b%2Bc.bin?X-Amz-Signature=sig%2b%2f%3d1&X-Amz-Expires=300"
    );
    assert_eq!(request.header("content-type"), Some("application/x-own"));
    assert_eq!(request.header("content-length"), Some("3"));
    assert_eq!(request.header("x-amz-acl"), Some("public-read"));
    assert_eq!(request.body, b"raw");
}

#[test]
fn a_host_with_xml() {
    let host = Host::new(|_, _| {
        answer(
            200,
            "<?xml version=\"1.0\"?><rsp stat=\"ok\"><links><original>https://h/o</original>\
             <delete>https://h/d</delete></links></rsp>",
        )
    });
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"Binary","URL":"{xml:/rsp/links/original}","DeletionURL":"{xml:{response}|//delete}""#,
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://h/o", "{}", errors(&state));
    assert_eq!(state.info.result.deletion_url, "https://h/d");
}

#[test]
fn a_host_with_a_page() {
    let host = Host::new(|_, _| {
        answer(
            200,
            "<html>\n<input value=\"https://h/direct.png\" class=\"direct\">\n\
             <a id='del' href='https://h/delete?k=1'>remove</a>\n</html>\n",
        )
    });
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"Binary","URL":"{regex:(?<=value=\").+?(?=\")}",
        "DeletionURL":"{regex:id='del' href='(?<d>[^']+)'|d}""#,
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(
        state.info.result.url,
        "https://h/direct.png",
        "{}",
        errors(&state)
    );
    assert_eq!(state.info.result.deletion_url, "https://h/delete?k=1");
}

/// The link in a header, the authorization made by a function.
#[test]
fn a_host_with_headers() {
    let host =
        Host::new(|_, _| answer_with(201, &[("Location", "https://h/new"), ("X-Id", "7")], ""));
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Headers":{"Authorization":"Basic {base64:user:pass word}","X-File":"{filename}"},
        "Body":"Binary","URL":"{header:location}#{header:X-Id}""#,
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(
        state.info.result.url,
        "https://h/new#7",
        "{}",
        errors(&state)
    );
    let request = host.only();
    assert_eq!(
        request.header("authorization"),
        Some("Basic dXNlcjpwYXNzIHdvcmQ=")
    );
    assert_eq!(request.header("x-file"), Some("a.bin"));
}

#[test]
fn a_json_body_and_an_xml_body() {
    let host = Host::new(|_, _| answer(200, r#"{"id":"1"}"#));
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"JSON","Data":"{\"content\":\"{input}\",\"name\":\"{filename}\",\"nested\":{\"a\":[1]}}",
        "URL":"https://h/{json:id}""#,
    ));
    let text = "line 1\r\n\"quoted\"\t\\ żółw\u{2028}end";
    let state = app.upload_text(text);
    assert_eq!(state.info.result.url, "https://h/1", "{}", errors(&state));
    let request = host.only();
    assert_eq!(request.header("content-type"), Some("application/json"));
    let value: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(value["content"], text);
    assert_eq!(value["nested"], serde_json::json!({"a":[1]}));

    let host = Host::new(|_, _| answer(200, "https://h/2"));
    app.uses(&sxcu(
        &host.origin,
        r#""Body":"XML","Data":"<paste><![CDATA[no]]><c>{input}</c></paste>""#,
    ));
    let state = app.upload_text("<a b=\"c\">&'</a>");
    assert_eq!(state.info.result.url, "https://h/2", "{}", errors(&state));
    let request = host.only();
    assert_eq!(request.header("content-type"), Some("application/xml"));
    assert_eq!(
        request.text(),
        "<paste><![CDATA[no]]><c>&lt;a b=&quot;c&quot;&gt;&amp;&apos;&lt;/a&gt;</c></paste>"
    );
}

#[test]
fn a_get_with_parameters() {
    let host = Host::new(|_, _| answer(200, "https://s.example/x"));
    let mut app = App::with(&format!(
        r#"{{"Version":"15.0.0","DestinationType":"URLShortener","RequestMethod":"GET",
        "RequestURL":"{}/create.php","Parameters":{{"format":"simple","url":"{{input}}","flag":""}}}}"#,
        host.origin
    ));
    let state = app.shorten("https://long.example/a?b=c&d=ż#e");
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.shortened_url, "https://s.example/x");
    assert_eq!(state.info.result.url, "https://long.example/a?b=c&d=ż#e");
    assert_eq!(app.copied(), ["https://s.example/x"]);
    let request = host.only();
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.target,
        "/create.php?format=simple&url=https%3a%2f%2flong.example%2fa%3fb%3dc%26d%3d%c5%bc%23e&flag"
    );
    assert!(request.body.is_empty());
    assert_eq!(state.info.history_item().host, "127.0.0.1");
    assert!(
        state.info.file_name.contains("127.0.0.1"),
        "{}",
        state.info.file_name
    );
}

/// The short link generator of the Modlight panel.
#[test]
fn a_shortener_with_json() {
    let host = Host::new(|_, _| answer(201, r#"{"url":"https://m.example/s/1","code":"1"}"#));
    let mut app = App::with(&format!(
        r#"{{"Version":"16.1.0","Name":"Links","DestinationType":"URLShortener","RequestMethod":"POST",
        "RequestURL":"{}/api/shortlinks","Headers":{{"x-api-key":"k"}},"Body":"JSON",
        "Data":"{{\"target\":\"{{input}}\"}}","URL":"{{json:url}}",
        "ErrorMessage":"{{json:message}} {{json:reason}}"}}"#,
        host.origin
    ));
    let state = app.shorten("https://long.example/\"q\"");
    assert_eq!(
        state.info.result.shortened_url,
        "https://m.example/s/1",
        "{}",
        errors(&state)
    );
    assert_eq!(
        host.only().text(),
        r#"{"target":"https://long.example/\"q\""}"#
    );
}

#[test]
fn a_short_link_after_an_upload() {
    let host = Host::new(|request, _| {
        if request.target.starts_with("/up") {
            answer(200, r#"{"url":"https://h/long"}"#)
        } else {
            answer(200, "https://s/x")
        }
    });
    let mut app = App::new();
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    config.add(uploader(&sxcu(&host.origin, MULTIPART)));
    let short = config.add(uploader(
        &sxcu(
            &host.origin,
            r#""Body":"FormURLEncoded","Arguments":{"u":"{input}"}"#,
        )
        .replace("/up\"", "/short\""),
    ));
    config.set_used(UploaderKind::File, true);
    config.set_used(UploaderKind::UrlShortener, true);
    config.select(UploaderKind::UrlShortener, short);
    app.ctx.set_custom_uploaders(Arc::new(config.clone()));
    let mut settings = app.settings();
    settings.after_upload_job =
        AfterUploadTasks::UseURLShortener.with(AfterUploadTasks::CopyURLToClipboard);
    let path = app.file("a.bin", b"x");
    let state = app.upload_path(&path, settings.clone());
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.url, "https://h/long");
    assert_eq!(state.info.result.shortened_url, "https://s/x");
    assert_eq!(app.copied(), ["https://s/x"]);
    assert_eq!(host.requests()[1].text(), "u=https%3a%2f%2fh%2flong");
    assert!(app.questions.is_empty());

    // None chosen: the upload stands, and the person is told.
    config.select(UploaderKind::UrlShortener, None);
    app.ctx.set_custom_uploaders(Arc::new(config));
    app.effects.clear();
    let state = app.upload_path(&path, settings);
    assert_eq!(state.status, TaskStatus::Completed);
    assert_eq!(app.copied(), ["https://h/long"]);
    assert!(app.effects.iter().any(|e| matches!(
        e,
        TaskEffect::ShowNotificationTip { text, .. } if text.contains("short links")
    )));
}

/// Stop pressed while the link of an uploaded file is being shortened: the file is up,
/// so the task finishes with the long address. It ended as "Stopped", with the address
/// neither copied nor in the history.
#[test]
fn a_stop_during_the_short_link_keeps_the_upload() {
    let host = Host::new(|request, _| {
        if request.target.starts_with("/up") {
            answer(200, r#"{"url":"https://h/long"}"#)
        } else {
            Reply::Silence
        }
    });
    let mut app = App::new();
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    config.add(uploader(&sxcu(&host.origin, MULTIPART)));
    let short = config.add(uploader(
        &sxcu(
            &host.origin,
            r#""Body":"FormURLEncoded","Arguments":{"u":"{input}"}"#,
        )
        .replace("/up\"", "/short\""),
    ));
    config.set_used(UploaderKind::File, true);
    config.set_used(UploaderKind::UrlShortener, true);
    config.select(UploaderKind::UrlShortener, short);
    app.ctx.set_custom_uploaders(Arc::new(config));
    let mut settings = app.settings();
    settings.after_upload_job =
        AfterUploadTasks::UseURLShortener.with(AfterUploadTasks::CopyURLToClipboard);
    let path = app.file("a.bin", b"x");
    let task = WorkerTask::file_upload(&path, settings, &app.ctx).unwrap();
    let id = app.start(task.clone());
    let state = app.wait(id, |app, event| {
        if event == TaskEvent::UploadCompleted {
            let (task, ctx) = (task.clone(), app.ctx.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                task.stop(&ctx);
            });
        }
    });
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(state.info.result.url, "https://h/long");
    assert_eq!(app.copied(), ["https://h/long"]);
}

/// The short link needs a Modlight account, the file does not: declining to sign in
/// skips the short link. It cancelled the upload to the custom host as well.
#[test]
fn declining_to_sign_in_only_costs_the_short_link() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/long"}"#));
    let mut app = App::new();
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    config.add(uploader(&sxcu(&host.origin, MULTIPART)));
    config.set_used(UploaderKind::File, true);
    app.ctx.set_custom_uploaders(Arc::new(config));
    app.answers = vec![TaskAnswer::SignIn(false)];
    let mut settings = app.settings();
    settings.after_upload_job =
        AfterUploadTasks::UseURLShortener.with(AfterUploadTasks::CopyURLToClipboard);
    let path = app.file("a.bin", b"x");
    let state = app.upload_path(&path, settings);
    assert_eq!(app.questions, ["sign in"]);
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(app.copied(), ["https://h/long"]);
    assert!(app.effects.iter().any(|e| matches!(
        e,
        TaskEffect::ShowNotificationTip { text, .. } if text.contains("not shortened")
    )));
}

/// A pasted text whose upload fails for good is kept as a file, which "Retry" sends. It
/// existed only in the task, which lets go of it.
#[test]
fn a_text_that_could_not_be_uploaded_is_kept() {
    let host = Host::new(|_, _| answer(403, "no"));
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let state = app.upload_text("only here");
    assert_eq!(state.status, TaskStatus::Failed);
    let kept = std::fs::read_to_string(state.info.file_path()).expect("the text is on disk");
    assert_eq!(kept.trim_start_matches('\u{feff}'), "only here");
}

// ---------------------------------------------------------------------------------
// Refusals and failures
// ---------------------------------------------------------------------------------

#[test]
fn a_refusal_with_the_hosts_own_words() {
    let host = Host::new(|_, _| {
        answer_with(
            413,
            &[("X-Trace", "t1"), ("Set-Cookie", "session=cookie-secret")],
            r#"{"error":{"message":"The file is too large."}}"#,
        )
    });
    let mut app = App::with(&sxcu(
        &host.origin,
        &format!(r#"{MULTIPART},"ErrorMessage":"{{json:error.message}}""#),
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    let errors = &state.info.result.errors.errors;
    assert_eq!(errors[0].text, "The file is too large.");
    assert!(errors[0].title.contains("Stub host"), "{}", errors[0].title);
    assert!(errors[1].text.contains("413"));
    assert!(errors[2].text.contains("x-trace: t1") && !errors[2].text.contains("cookie-secret"));
    assert_eq!(
        state.info.result.response_info.as_ref().unwrap().status,
        413
    );
    assert_eq!(state.last_answer, Some(413));
    assert_eq!(host.requests().len(), 1, "a refusal is not tried again");
    assert_eq!(app.ctx.queue.count(), 0);
    assert!(app.copied().is_empty());
}

#[test]
fn a_refusal_without_words_says_the_status() {
    for (status, body) in [(404, "<html>nope</html>"), (500, ""), (503, "busy")] {
        let host = Host::new(move |_, _| answer(status, body));
        let mut app = App::with(&sxcu(
            &host.origin,
            &format!(r#"{MULTIPART},"ErrorMessage":"{{json:error}}""#),
        ));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Failed);
        assert!(
            errors(&state).contains(&status.to_string()),
            "{}",
            errors(&state)
        );
        // One attempt: the host may have taken it.
        assert_eq!(host.requests().len(), 1, "{status}");
        assert_eq!(app.ctx.queue.count(), 0, "never the offline queue");
    }
}

#[test]
fn a_connection_that_breaks_is_not_tried_again() {
    for (reply, words) in [(0, "broke off"), (1, "broke off")] {
        let host = Host::new(move |_, _| if reply == 0 { Reply::Drop } else { Reply::Half });
        let mut app = App::with(&sxcu(&host.origin, MULTIPART));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Failed);
        assert!(errors(&state).contains(words), "{}", errors(&state));
        assert_eq!(host.requests().len(), 1);
        assert_eq!(app.ctx.queue.count(), 0);
        assert_eq!(state.last_answer, None);
    }
}

/// Nothing can have arrived: this is the one failure the app tries again by itself.
#[test]
fn a_host_that_cannot_be_reached_may_be_tried_again() {
    let free = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut app = App::with(&sxcu(&format!("http://127.0.0.1:{port}"), MULTIPART));
    let started = Instant::now();
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(
        errors(&state).contains("could not be reached"),
        "{}",
        errors(&state)
    );
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "the second attempt waits"
    );
    assert_eq!(app.ctx.queue.count(), 0);
    // Not when the person was asked: the question would come again.
    let mut app = App::with(&sxcu(
        &format!("http://127.0.0.1:{port}"),
        &format!(r#"{MULTIPART},"Arguments":{{"a":"{{inputbox}}"}}"#),
    ));
    app.answers = vec![TaskAnswer::CustomUploaderInput(Some("x".into()))];
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert_eq!(app.questions.len(), 1);
}

#[test]
fn an_answer_that_is_not_what_it_should_be() {
    let host = Host::new(|_, _| answer(200, "<html>Welcome</html>"));
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(
        errors(&state).contains("JSON was expected"),
        "{}",
        errors(&state)
    );
    assert_eq!(host.requests().len(), 1, "it was taken: not again");

    // A link that is not there.
    let host = Host::new(|_, _| answer(200, "{}"));
    app.uses(&sxcu(&host.origin, MULTIPART));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(
        errors(&state).contains("URL is empty"),
        "{}",
        errors(&state)
    );
    assert_eq!(host.requests().len(), 1);

    // None is expected: the window shows it instead.
    let host = Host::new(|_, _| answer(200, "{}"));
    app.uses(&sxcu(
        &host.origin,
        r#""Body":"MultipartFormData","FileFormName":"file","URL":"}{output:x}""#,
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert!(state.info.result.url.is_empty());
}

#[test]
fn a_huge_answer_is_not_read() {
    let big = "x".repeat(6 * 1024 * 1024);
    for kind in 0..2 {
        let big = big.clone();
        let host = Host::new(move |_, _| match kind {
            0 => answer(200, &big),
            _ => Reply::Endless,
        });
        let mut app = App::with(&sxcu(&host.origin, r#""Body":"Binary""#));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Failed);
        assert!(
            errors(&state).contains("larger than 5 MB"),
            "{}",
            errors(&state)
        );
        assert_eq!(host.requests().len(), 1);
    }
}

#[test]
fn an_answer_in_another_charset() {
    let host = Host::new(|_, _| {
        Reply::Answer(
            200,
            vec![(
                "Content-Type".into(),
                "text/plain; charset=iso-8859-2".into(),
            )],
            b"https://h/\xbf\xf3\xb3w".to_vec(),
        )
    });
    let mut app = App::with(&sxcu(&host.origin, r#""Body":"Binary""#));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://h/żółw");
}

#[test]
fn a_silent_host_is_given_up() {
    let host = Host::new(|_, _| Reply::Silence);
    let app = App::new();
    let item = uploader(&sxcu(&host.origin, MULTIPART));
    let report = app.runtime.block_on(engine::run(
        Arc::new(item),
        UploaderKind::File,
        Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::Bytes(Arc::new(b"x".to_vec())),
        },
        Box::new(NoPrompter),
        Limits {
            stall: Duration::from_millis(300),
            poll: Duration::from_millis(20),
            ..Limits::default()
        },
        |_, _| {},
        &CancellationToken::new(),
    ));
    let text = report.result.errors.to_string();
    assert!(text.contains("did not answer in time"), "{text}");
    assert!(!report.retry_safe && !report.stopped);
    let item = uploader(&sxcu(&host.origin, MULTIPART));
    let report = app.runtime.block_on(engine::run(
        Arc::new(item),
        UploaderKind::File,
        Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::Bytes(Arc::new(b"x".to_vec())),
        },
        Box::new(NoPrompter),
        Limits {
            total: Duration::from_millis(300),
            poll: Duration::from_millis(20),
            ..Limits::default()
        },
        |_, _| {},
        &CancellationToken::new(),
    ));
    assert!(report.result.errors.to_string().contains("in time"));
}

#[test]
fn stopping_an_upload_ends_it_at_once() {
    let host = Host::new(|_, _| Reply::Silence);
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let path = app.file("a.bin", &vec![7; 200_000]);
    let task = WorkerTask::file_upload(&path, app.settings(), &app.ctx).unwrap();
    let id = app.start(task.clone());
    let started = Instant::now();
    let state = app.wait(id, |app, event| {
        if event == TaskEvent::UploadStarted {
            let (task, ctx) = (task.clone(), app.ctx.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                task.stop(&ctx);
            });
        }
    });
    assert_eq!(state.status, TaskStatus::Stopped);
    assert!(state.info.result.errors.is_empty());
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(app.ctx.queue.count(), 0);
}

#[test]
fn a_file_that_gets_shorter_is_an_error() {
    let host = Host::new(|_, _| answer(200, "x"));
    let app = App::new();
    let path = app.file("a.bin", b"0123456789");
    let item = uploader(&sxcu(&host.origin, r#""Body":"Binary""#));
    let mut built = modlight_core::custom_uploader::request::build(
        &item,
        UploaderKind::File,
        &Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::File(path.clone()),
        },
        &mut NoPrompter,
    )
    .unwrap();
    std::fs::write(&path, b"01").unwrap();
    let error = app
        .runtime
        .block_on(modlight_core::custom_uploader::http::send(
            &built,
            Limits::default(),
            |_, _| {},
            &CancellationToken::new(),
        ))
        .unwrap_err();
    assert!(
        matches!(
            error,
            modlight_core::custom_uploader::http::SendError::Source(_)
        ),
        "{error:?}"
    );
    built.body = None;
    assert!(host.requests().is_empty(), "no whole request arrived");
}

// ---------------------------------------------------------------------------------
// Redirects
// ---------------------------------------------------------------------------------

#[test]
fn a_redirect_on_the_same_host_keeps_the_headers() {
    for status in [307, 308] {
        let host = Host::new(move |request, _| {
            if request.target == "/up" {
                answer_with(status, &[("Location", "/v2/up?x=1")], "moved")
            } else {
                answer(200, r#"{"url":"https://h/a"}"#)
            }
        });
        let mut app = App::with(&sxcu(
            &host.origin,
            &format!(r#""Headers":{{"Authorization":"Bearer t","X-Key":"k"}},{MULTIPART}"#),
        ));
        let state = app.upload_file("a.bin", b"again");
        assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
        let requests = host.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "POST");
            assert_eq!(request.header("authorization"), Some("Bearer t"));
            assert_eq!(request.header("x-key"), Some("k"));
            assert_eq!(request.parts().last().unwrap().1, b"again");
        }
        assert_eq!(requests[1].target, "/v2/up?x=1");
        let info = state.info.result.response_info.unwrap();
        assert!(info.url.ends_with("/v2/up?x=1"), "{}", info.url);
    }
}

#[test]
fn a_post_becomes_a_get_where_dotnet_makes_it_one() {
    for status in [301, 302, 303] {
        let host = Host::new(move |request, _| {
            if request.method == "POST" {
                answer_with(status, &[("Location", "/result")], "")
            } else {
                answer(200, "https://h/a")
            }
        });
        let mut app = App::with(&sxcu(
            &host.origin,
            r#""Body":"Binary","URL":"{response}?{responseurl}""#,
        ));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(
            state.info.result.url,
            format!("https://h/a?{}/result", host.origin),
            "{}",
            errors(&state)
        );
        let second = host.requests().remove(1);
        assert_eq!(second.method, "GET");
        assert!(second.body.is_empty() && second.header("content-type").is_none());
    }
    // A PUT stays one on 301 and 302.
    let host = Host::new(|request, _| {
        if request.target == "/up" {
            answer_with(301, &[("Location", "/b")], "")
        } else {
            answer(200, "https://h/a")
        }
    });
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""RequestMethod":"PUT","Body":"Binary""#,
    ));
    app.upload_file("a.bin", b"x");
    let second = host.requests().remove(1);
    assert_eq!(
        (second.method.as_str(), second.body.as_slice()),
        ("PUT", &b"x"[..])
    );
}

#[test]
fn a_redirect_to_another_host_drops_the_headers() {
    let other = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let target = format!("{}/in", other.origin);
    let first = Host::new(move |_, _| answer_with(302, &[("Location", &target)], ""));
    let mut app = App::with(&sxcu(
        &first.origin,
        &format!(
            r#""Headers":{{"Authorization":"Bearer t","X-Key":"k","Cookie":"c=1","User-Agent":"Mine"}},{MULTIPART}"#
        ),
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
    assert_eq!(first.only().header("cookie"), Some("c=1"));
    let request = other.only();
    assert_eq!((request.method.as_str(), request.body.len()), ("GET", 0));
    for header in ["authorization", "x-key", "cookie", "content-type"] {
        assert_eq!(request.header(header), None, "{header}");
    }
    assert!(
        request
            .header("user-agent")
            .unwrap()
            .starts_with("Modlight/")
    );
}

/// The file and the form fields go to the host that was chosen and to no other.
#[test]
fn a_body_is_never_sent_on_to_another_host() {
    for (method, status) in [("POST", 307), ("POST", 308), ("PUT", 301), ("PUT", 302)] {
        let other = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
        let target = other.origin.replace("127.0.0.1", "localhost") + "/in?k=1";
        let first = Host::new(move |_, _| answer_with(status, &[("Location", &target)], ""));
        let mut app = App::with(&sxcu(
            &first.origin,
            &format!(
                r#""RequestMethod":"{method}","Arguments":{{"api_key":"argument-key"}},{MULTIPART}"#
            ),
        ));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Failed);
        let text = errors(&state);
        assert!(
            text.contains("localhost") && text.contains("127.0.0.1"),
            "{text}"
        );
        assert!(!text.contains("k=1"), "{text}");
        assert!(other.requests().is_empty(), "{method} {status}");
        assert_eq!(first.requests().len(), 1, "and it is not tried again");
    }
}

/// The host took the whole file and pointed at one that cannot be reached: that is not
/// "nothing arrived".
#[test]
fn a_dead_redirect_is_not_tried_again() {
    let free = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let target = format!("http://localhost:{port}/dead");
    let host = Host::new(move |_, _| answer_with(302, &[("Location", &target)], ""));
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let state = app.upload_file("a.bin", b"whole file");
    assert_eq!(state.status, TaskStatus::Failed);
    let text = errors(&state);
    assert!(
        text.contains("localhost") && text.contains("broke off"),
        "{text}"
    );
    assert_eq!(host.requests().len(), 1, "one upload");
}

#[test]
fn redirects_end() {
    let host = Host::new(|_, _| answer_with(302, &[("Location", "/again")], "round"));
    let mut app = App::with(&sxcu(&host.origin, MULTIPART));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert_eq!(host.requests().len(), 11, "the first and ten more");
    assert!(errors(&state).contains("302"), "{}", errors(&state));
    for location in ["file:///etc/passwd", "ftp://h/x", "javascript:x", "http://"] {
        let host = Host::new(move |_, _| answer_with(302, &[("Location", location)], ""));
        app.uses(&sxcu(&host.origin, MULTIPART));
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Failed, "{location}");
        assert_eq!(host.requests().len(), 1, "{location}");
    }
}

// ---------------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------------

const ASKING: &str = r#""Body":"MultipartFormData","FileFormName":"file","URL":"{json:url}",
    "Arguments":{"title":"{inputbox:Title of the file|unnamed}","where":"{select:one||two}"}"#;

#[test]
fn questions_are_answered_and_sent() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a","password":"pw"}"#));
    let mut app = App::with(&sxcu(
        &host.origin,
        &ASKING.replace(
            "{json:url}",
            "{json:url}{outputbox:Password|{json:password}}",
        ),
    ));
    app.answers = vec![
        TaskAnswer::CustomUploaderInput(Some("My żółw".into())),
        TaskAnswer::CustomUploaderSelect(Some(1)),
    ];
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    assert_eq!(
        app.questions,
        ["input Title of the file|unnamed", "select one|two"]
    );
    assert_eq!(
        host.only().fields(),
        [
            ("title".to_string(), "My żółw".to_string()),
            ("where".into(), "two".into())
        ]
    );
    assert!(app.effects.iter().any(|e| matches!(
        e,
        TaskEffect::ShowCustomUploaderOutput { title, text, .. }
            if title == "Password" && text.as_str() == "pw"
    )));
}

#[test]
fn closing_a_question_stops_the_upload() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    for answers in [
        vec![TaskAnswer::CustomUploaderInput(None)],
        vec![
            TaskAnswer::CustomUploaderInput(Some("x".into())),
            TaskAnswer::CustomUploaderSelect(None),
        ],
    ] {
        let mut app = App::with(&sxcu(&host.origin, ASKING));
        app.answers = answers;
        let state = app.upload_file("a.bin", b"x");
        assert_eq!(state.status, TaskStatus::Stopped);
        assert!(state.info.result.errors.is_empty());
        assert_eq!(app.ctx.queue.count(), 0);
    }
    assert!(host.requests().is_empty());
    // In the answer: the file is there, the link is not asked for further.
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"Binary","URL":"https://h/{inputbox:Name}""#,
    ));
    app.answers = vec![TaskAnswer::CustomUploaderInput(None)];
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Stopped);
    assert_eq!(host.requests().len(), 1);
    // And in a short link.
    let mut app = App::with(&sxcu(
        &host.origin,
        r#""Body":"FormURLEncoded","Arguments":{"a":"{inputbox}"},"URL":"{json:url}""#,
    ));
    app.answers = vec![TaskAnswer::CustomUploaderInput(None)];
    let state = app.shorten("https://long.example/");
    assert_eq!(state.status, TaskStatus::Stopped);
    assert!(
        app.copied().is_empty(),
        "the long address is not handed out"
    );
}

#[test]
fn where_nobody_can_answer_a_question_is_an_error() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    // The window is gone.
    let mut app = App::with(&sxcu(&host.origin, ASKING));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(
        errors(&state).contains("nobody is there"),
        "{}",
        errors(&state)
    );
    assert_eq!(app.questions.len(), 1, "and it is not asked again");
    // Auto capture, a watched folder: not even asked.
    let mut app = App::with(&sxcu(&host.origin, ASKING));
    let path = app.file("a.bin", b"x");
    let mut settings = app.settings();
    settings.unattended = true;
    let state = app.upload_path(&path, settings);
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(errors(&state).contains("nobody is there"));
    assert!(app.questions.is_empty());
    assert!(host.requests().is_empty());
}

#[test]
fn stopping_the_task_closes_its_question() {
    let host = Host::new(|_, _| answer(200, "x"));
    let mut app = App::with(&sxcu(&host.origin, ASKING));
    let path = app.file("a.bin", b"x");
    let task = WorkerTask::file_upload(&path, app.settings(), &app.ctx).unwrap();
    app.start(task.clone());
    // The question stays open; the task is stopped.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut open = None;
    loop {
        match app
            .receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the task ends")
        {
            TaskMessage::Ask { reply, .. } => {
                open = Some(reply);
                task.stop(&app.ctx);
            }
            TaskMessage::Event {
                event: TaskEvent::TaskCompleted,
                ..
            } => break,
            _ => {}
        }
    }
    assert_eq!(task.status(), TaskStatus::Stopped);
    // The run ends at Stop; its thread lets go of the question in its own time.
    let open = open.unwrap();
    while !open.is_closed() {
        assert!(Instant::now() < deadline, "nobody waits for the answer");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(host.requests().is_empty());
}

/// What an uploader asks and shows is bounded, and shows nothing unattended.
#[test]
fn windows_do_not_flood() {
    let host = Host::new(|_, _| answer(200, &"p".repeat(1024 * 1024)));
    let outputs = format!(
        r#""Body":"Binary","URL":"https://h/a{}""#,
        "{outputbox:T\\n{response}|{response}}".repeat(40)
    );
    let mut app = App::with(&sxcu(&host.origin, &outputs));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
    let shown: Vec<(usize, usize)> = app
        .effects
        .iter()
        .filter_map(|e| match e {
            TaskEffect::ShowCustomUploaderOutput {
                uploader,
                host,
                title,
                text,
            } => {
                assert_eq!(uploader, "Stub host");
                assert!(host.starts_with("127.0.0.1:"), "{host}");
                Some((title.chars().count(), text.as_str().len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(shown, [(100, 64 * 1024); 5]);
    let mut app = App::with(&sxcu(&host.origin, &outputs));
    let path = app.file("a.bin", b"x");
    let mut settings = app.settings();
    settings.unattended = true;
    app.upload_path(&path, settings);
    assert!(
        !app.effects
            .iter()
            .any(|e| matches!(e, TaskEffect::ShowCustomUploaderOutput { .. }))
    );
    let asking = format!(
        r#""Headers":{{"X-A":"{}"}},"Body":"Binary""#,
        "{inputbox}".repeat(11)
    );
    let mut app = App::with(&sxcu(&host.origin, &asking));
    app.answers = (0..20)
        .map(|_| TaskAnswer::CustomUploaderInput(Some("a".into())))
        .collect();
    let before = host.requests().len();
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(app.questions.len(), 10);
    assert!(
        errors(&state).contains("too many questions"),
        "{}",
        errors(&state)
    );
    assert_eq!(host.requests().len(), before);
}

/// All fields of a request share one bound, and there may not be too many of them.
#[test]
fn a_request_has_a_largest_size() {
    let host = Host::new(|_, _| answer(200, "https://h/a"));
    let fields = |count: usize| {
        let list: Vec<String> = (0..count)
            .map(|i| format!(r#""a{i}":"{{input}}""#))
            .collect();
        format!(
            r#""Body":"FormURLEncoded","Arguments":{{{}}}"#,
            list.join(",")
        )
    };
    let import = import::read_text(&sxcu(&host.origin, &fields(201))).unwrap();
    assert!(import.uploaders.is_empty());
    assert!(import.refused[0].contains("200"), "{:?}", import.refused);
    let mut app = App::with(&sxcu(&host.origin, &fields(200)));
    let state = app.upload_text(&"x".repeat(1024 * 1024));
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(errors(&state).contains("too long"), "{}", errors(&state));
    assert!(host.requests().is_empty());
    let state = app.upload_text("small");
    assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
}

/// Stop is heard while a field of the answer is evaluated.
#[test]
fn stop_is_heard_while_a_field_is_evaluated() {
    let host = Host::new(|_, _| answer(200, &"x".repeat(1_000_000)));
    let app = App::new();
    let item = uploader(&sxcu(
        &host.origin,
        r#""Body":"Binary","URL":"{regex:(?=.*z)x(?!q)}""#,
    ));
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        stop.cancel();
    });
    let started = Instant::now();
    let report = app.runtime.block_on(engine::run(
        Arc::new(item),
        UploaderKind::File,
        Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::Bytes(Arc::new(b"x".to_vec())),
        },
        Box::new(NoPrompter),
        Limits::default(),
        |_, _| {},
        &cancel,
    ));
    assert!(report.stopped);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

/// A redirect that repeats the body starts the wait for an answer again: what counts is
/// what this host has been sent.
#[test]
fn the_wait_for_an_answer_starts_with_each_host() {
    let slow = Host::reading_slowly();
    let app = App::new();
    let item = uploader(&sxcu(&slow.origin, r#""Body":"Binary","URL":"{json:url}""#));
    let report = app.runtime.block_on(engine::run(
        Arc::new(item),
        UploaderKind::File,
        Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::Bytes(Arc::new(vec![7; 24 * 1024 * 1024])),
        },
        Box::new(NoPrompter),
        Limits {
            answer: Duration::from_millis(700),
            poll: Duration::from_millis(20),
            ..Limits::default()
        },
        |_, _| {},
        &CancellationToken::new(),
    ));
    assert_eq!(report.result.url, "https://h/a", "{}", report.result.errors);
}

/// What a `{select}` offers is bounded, and shown in part when it is long; the whole of it
/// is what is sent.
#[test]
fn choices_are_bounded() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let long = "x".repeat(5000);
    let mut app = App::with(&sxcu(
        &host.origin,
        &format!(
            r#""Body":"MultipartFormData","FileFormName":"file","URL":"{{json:url}}",
            "Arguments":{{"a":"{{select:b|{long}}}"}}"#
        ),
    ));
    app.answers = vec![TaskAnswer::CustomUploaderSelect(Some(1))];
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
    assert_eq!(app.questions, [format!("select b|{}", "x".repeat(1024))]);
    assert_eq!(host.only().fields(), [("a".to_string(), long)]);
    let many = "v|".repeat(1001);
    let mut app = App::with(&sxcu(
        &host.origin,
        &format!(r#""Headers":{{"X-A":"{{select:{many}}}"}},"Body":"Binary""#),
    ));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(app.questions.is_empty());
    assert_eq!(host.requests().len(), 1);
}

/// The questions, the errors and the parse errors name where the request really goes.
#[test]
fn errors_name_where_the_request_went() {
    let host = Host::new(|_, _| answer(200, "<html>"));
    let port = host.origin.rsplit(':').next().unwrap().to_string();
    let text = sxcu(&host.origin, MULTIPART)
        .replace("http://127.0.0.1", r"http://trusted.example\\@127.0.0.1");
    let mut app = App::with(&text);
    let state = app.upload_file("a.bin", b"x");
    let shown = errors(&state);
    assert!(shown.contains(&format!("127.0.0.1:{port}")), "{shown}");
    assert!(!shown.contains("trusted.example"), "{shown}");
}

/// An answer that only trickles is not waited for all day.
#[test]
fn the_wait_for_an_answer_ends() {
    let host = Host::new(|_, _| Reply::Silence);
    let app = App::new();
    let item = uploader(&sxcu(&host.origin, MULTIPART));
    let report = app.runtime.block_on(engine::run(
        Arc::new(item),
        UploaderKind::File,
        Payload::Data {
            file_name: "a.bin".into(),
            data: TaskData::Bytes(Arc::new(b"x".to_vec())),
        },
        Box::new(NoPrompter),
        Limits {
            answer: Duration::from_millis(300),
            poll: Duration::from_millis(20),
            ..Limits::default()
        },
        |_, _| {},
        &CancellationToken::new(),
    ));
    assert!(report.result.errors.to_string().contains("in time"));
}

/// The app quits while a question is open: nothing waits for the answer.
#[test]
fn quitting_does_not_wait_for_an_open_question() {
    let host = Host::new(|_, _| answer(200, "x"));
    let mut app = App::with(&sxcu(&host.origin, ASKING));
    let path = app.file("a.bin", b"x");
    let task = WorkerTask::file_upload(&path, app.settings(), &app.ctx).unwrap();
    app.start(task);
    let open = loop {
        match app.receiver.recv_timeout(Duration::from_secs(20)).unwrap() {
            TaskMessage::Ask { reply, .. } => break reply,
            _ => continue,
        }
    };
    let (done, quit) = std::sync::mpsc::channel();
    let runtime = app.runtime;
    std::thread::spawn(move || {
        drop(runtime);
        let _ = done.send(());
    });
    quit.recv_timeout(Duration::from_secs(10))
        .expect("the runtime is gone while the window is still open");
    drop(open);
    assert!(host.requests().is_empty());
}

// ---------------------------------------------------------------------------------
// Which upload goes where
// ---------------------------------------------------------------------------------

fn modlight() -> Host {
    Host::new(|request, _| {
        if request.target == "/api/shortlinks" {
            answer(201, r#"{"url":"https://m/s"}"#)
        } else {
            answer(201, r#"{"url":"https://m/u/1","raw_url":"https://m/r/1"}"#)
        }
    })
}

#[test]
fn with_the_switch_off_everything_goes_to_modlight() {
    let server = modlight();
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let mut app = App::signed_in(Some(&server.origin));
    let mut config = CustomUploaders::default();
    config.add(uploader(&sxcu(&host.origin, MULTIPART)));
    for kind in UploaderKind::ALL {
        config.set_used(kind, true);
    }
    app.ctx.set_custom_uploaders(Arc::new(config.clone()));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.info.result.url, "https://m/u/1", "{}", errors(&state));
    assert_eq!(state.info.history_item().host, "Modlight");
    assert!(state.info.custom_uploaders.is_none());
    let state = app.shorten("https://long.example/");
    assert_eq!(state.info.result.shortened_url, "https://m/s");
    assert!(host.requests().is_empty());

    // On, with only images chosen: files and links stay with Modlight.
    config.enabled = true;
    for kind in [
        UploaderKind::File,
        UploaderKind::Text,
        UploaderKind::UrlShortener,
    ] {
        config.set_used(kind, false);
    }
    app.ctx.set_custom_uploaders(Arc::new(config));
    assert_eq!(
        app.upload_file("a.bin", b"x").info.result.url,
        "https://m/u/1"
    );
    assert_eq!(app.upload_text("x").info.result.url, "https://m/u/1");
    assert_eq!(
        app.shorten("https://long.example/")
            .info
            .result
            .shortened_url,
        "https://m/s"
    );
    assert!(host.requests().is_empty());
    let path = app.file("a.png", b"x");
    let settings = app.settings();
    assert_eq!(
        app.upload_path(&path, settings.clone()).info.result.url,
        "https://h/a"
    );
    // An image sent to the file uploader is a file.
    let mut as_file = settings;
    as_file.image_destination = modlight_core::tasks::settings::ImageDestination::FileUploader;
    assert_eq!(
        app.upload_path(&path, as_file).info.result.url,
        "https://m/u/1"
    );
}

#[test]
fn an_upload_for_modlight_goes_there_whatever_is_chosen() {
    let server = modlight();
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let mut app = App::signed_in(Some(&server.origin));
    app.uses(&sxcu(&host.origin, MULTIPART));
    let path = app.file("a.bin", b"x");
    let mut only = app.settings();
    only.modlight_only = true;
    let mut folder = app.settings();
    folder.modlight_folder_id = Some("folder-1".into());
    // Upload settings of their own: a hotkey's, or a watched folder's without its number.
    let mut watched = app.settings();
    watched.use_default_upload_settings = false;
    watched.unattended = true;
    watched.upload_settings.modlight_folder_id = Some("folder-2".into());
    let mut hotkey = app.settings();
    hotkey.hotkey = Some(3);
    hotkey.use_default_upload_settings = false;
    hotkey.upload_settings.modlight_folder_id = Some("folder-2".into());
    for settings in [only.clone(), folder, hotkey, watched] {
        let state = app.upload_path(&path, settings);
        assert_eq!(state.info.result.url, "https://m/u/1", "{}", errors(&state));
        assert_eq!(state.info.history_item().host, "Modlight");
    }
    // Its short link too.
    let task = WorkerTask::url_shortener("https://long.example/", only);
    assert_eq!(app.run(task).info.result.shortened_url, "https://m/s");
    assert!(host.requests().is_empty());
    // The default folder of the settings is no aim: a folder of Modlight's means nothing
    // to another host.
    let mut settings = app.settings();
    settings.upload_settings.modlight_folder_id = Some("folder-3".into());
    let state = app.upload_path(&path, settings);
    assert_eq!(state.info.result.url, "https://h/a");
}

#[test]
fn a_choice_that_is_missing_is_an_error_and_nothing_is_sent() {
    let server = modlight();
    let mut app = App::signed_in(Some(&server.origin));
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    for kind in UploaderKind::ALL {
        config.set_used(kind, true);
        config.select(kind, None);
    }
    app.ctx.set_custom_uploaders(Arc::new(config));
    let state = app.upload_file("a.bin", b"x");
    assert_eq!(state.status, TaskStatus::Failed);
    assert_eq!(
        errors(&state),
        "No custom uploader is chosen for files. Choose one in Settings > Uploading and links > Custom uploaders."
    );
    let state = app.upload_text("x");
    assert!(errors(&state).contains("for text"));
    let state = app.shorten("https://long.example/");
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(errors(&state).contains("for short links"));
    assert!(
        app.copied().is_empty(),
        "the long address is not handed out"
    );
    assert!(server.requests().is_empty(), "never Modlight instead");
    assert_eq!(app.ctx.queue.count(), 0);
}

/// Only what goes to Modlight needs an account: a short link from it still does.
#[test]
fn signing_in_is_asked_for_what_needs_it() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let mut app = App::new();
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    config.add(uploader(&sxcu(&host.origin, MULTIPART)));
    config.set_used(UploaderKind::File, true);
    app.ctx.set_custom_uploaders(Arc::new(config));
    let path = app.file("a.bin", b"x");
    let mut settings = app.settings();
    let state = app.upload_path(&path, settings.clone());
    assert_eq!(state.info.result.url, "https://h/a");
    assert!(app.questions.is_empty());
    settings.after_upload_job = AfterUploadTasks::UseURLShortener;
    app.upload_path(&path, settings);
    assert_eq!(app.questions, ["sign in"]);
}

#[test]
fn the_dialogs_options_are_not_dropped_without_a_word() {
    let host = Host::new(|_, _| answer(200, "https://s/x"));
    let mut app = App::with(&sxcu(&host.origin, r#""Body":"FormURLEncoded""#));
    let mut settings = app.settings();
    settings.modlight_short_link = Some(modlight_api::ShortLinkOptions {
        password: Some("link-password".into()),
        ..Default::default()
    });
    let task = WorkerTask::url_shortener("https://long.example/", settings);
    let state = app.run(task);
    assert_eq!(state.status, TaskStatus::Failed);
    assert!(errors(&state).contains("password") && !errors(&state).contains("link-password"));
    assert!(host.requests().is_empty());
    // Untouched options are none.
    let mut settings = app.settings();
    settings.modlight_short_link = Some(Default::default());
    let task = WorkerTask::url_shortener("https://long.example/", settings);
    assert_eq!(app.run(task).info.result.shortened_url, "https://s/x");
}

/// Larger than one resumable chunk: still one request, streamed.
#[test]
fn a_large_file_goes_in_one_request() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let mut app = App::with(&sxcu(&host.origin, r#""Body":"Binary","URL":"{json:url}""#));
    let path = app.profile.path().join("large.bin");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(modlight_api::TUS_CHUNK_SIZE + 5_000_000)
        .unwrap();
    let settings = app.settings();
    let state = app.upload_path(&path, settings);
    assert_eq!(state.status, TaskStatus::Completed, "{}", errors(&state));
    let request = host.only();
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.body.len() as u64,
        modlight_api::TUS_CHUNK_SIZE + 5_000_000
    );
    let progress = state.info.progress.unwrap();
    assert_eq!(progress.position(), progress.length());
    assert_eq!(progress.length(), request.body.len() as i64);
}

/// "Delete file locally" waits for the custom host as it does for Modlight.
#[test]
fn the_file_is_deleted_only_when_it_is_up() {
    for (status, kept) in [(200, false), (500, true)] {
        let host = Host::new(move |_, _| answer(status, r#"{"url":"https://h/a"}"#));
        let mut app = App::with(&sxcu(&host.origin, MULTIPART));
        let mut settings = app.settings();
        settings.after_capture_job = AfterCaptureTasks::SaveImageToFile
            .with(AfterCaptureTasks::UploadImageToHost)
            .with(AfterCaptureTasks::DeleteFile);
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, None, &app.ctx);
        let state = app.run(task);
        let path = state.info.file_path().to_string();
        assert!(!path.is_empty());
        assert_eq!(Path::new(&path).exists(), kept, "{status}");
    }
}

/// A change of the settings does not reach a task that runs.
#[test]
fn a_task_keeps_the_uploaders_it_started_with() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a"}"#));
    let mut app = App::with(&sxcu(&host.origin, ASKING));
    app.answers = vec![
        TaskAnswer::CustomUploaderInput(Some("x".into())),
        TaskAnswer::CustomUploaderSelect(Some(0)),
    ];
    let path = app.file("a.bin", b"x");
    let task = WorkerTask::file_upload(&path, app.settings(), &app.ctx).unwrap();
    let id = app.start(task);
    let state = app.wait(id, |app, event| {
        if event == TaskEvent::UploadStarted {
            app.ctx.set_custom_uploaders(Arc::default());
        }
    });
    assert_eq!(state.info.result.url, "https://h/a", "{}", errors(&state));
    assert_eq!(state.info.history_item().host, "Stub host");
    assert!(app.ctx.custom_uploaders().is_none());
}

// ---------------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------------

/// What an uploader sends as a secret is in no error and not in the log, even when the
/// host sends it back.
#[test]
fn secrets_are_in_no_error_and_not_in_the_log() {
    let secrets = [
        "header-s3cret",
        "cookie-s3cret",
        "basic-s3cret",
        "YmFzaWMtdXNlcjpiYXNpYy1zM2NyZXQ=",
        "query-s3cret",
        "argument-s3cret",
        "data-s3cret",
        "path0s3cretpath0s3cret",
        "xmlk3y77",
        "xmlpw88",
        "nested88",
        "reftok99",
        "agent-key-5",
        "kv42",
        "al1ce",
        "answered-s3cret",
        "answered default-s3cret",
    ];
    let fields = r#""Headers":{"Authorization":"Basic {base64:basic-user:basic-s3cret}",
        "x-api-key":"header-s3cret","Cookie":"cookie-s3cret",
        "Referer":"https://x/?token=reftok99","User-Agent":"agent-key-5"},
        "Parameters":{"api_key":"query-s3cret","plain":"visible"}"#;
    let echo = |request: &Request| {
        format!(
            "{} {:?} {}",
            request.target,
            request.headers,
            String::from_utf8_lossy(&request.body)
        )
    };
    let bodies = [
        r#""Body":"MultipartFormData","FileFormName":"file","URL":"{json:url}",
           "Arguments":{"userhash":"argument-s3cret","t":"{inputbox:Token|answered default-s3cret}"},
           "ErrorMessage":"{response}""#,
        r#""Body":"JSON","Data":"{\"password\":\"data-s3cret\",\"t\":\"{input}\"}","URL":"{json:url}""#,
        r#""Body":"XML","Data":"<r><apikey>xmlk3y77</apikey><password a=\"1\">xmlpw88</password><t>{input}</t></r>",
           "URL":"{json:url}","ErrorMessage":"{response}""#,
        r#""Body":"JSON","Data":"{\"auth\":{\"value\":\"nested88\"}}","URL":"{json:url}","ErrorMessage":"{response}""#,
        r#""Body":"FormURLEncoded","Arguments":{"k":"kv42","user":"al1ce"},"URL":"{json:url}","ErrorMessage":"{response}""#,
        r#""Body":"FormURLEncoded","Arguments":{"pass":"argument-s3cret"},"URL":"{json:url}""#,
    ];
    let mut seen = String::new();
    for (index, body) in bodies.iter().enumerate() {
        for status in [200, 403, 500] {
            let host = Host::new(move |request, _| {
                answer_with(status, &[("X-Echo", &request.target)], &echo(request))
            });
            let text = sxcu(&host.origin, &format!("{fields},{body}"))
                .replace("/up\"", "/hook/path0s3cretpath0s3cret\"");
            let mut app = App::with(&text);
            app.answers = vec![TaskAnswer::CustomUploaderInput(Some(
                "answered-s3cret".into(),
            ))];
            let state = if index == 0 {
                app.upload_file("a.bin", b"contents")
            } else {
                app.upload_text("contents")
            };
            assert_eq!(state.status, TaskStatus::Failed);
            assert_eq!(host.requests().len(), 1);
            assert!(host.only().target.contains("query-s3cret"), "it was sent");
            seen.push_str(&errors(&state));
            seen.push_str(&format!("{:?}", state.info.custom_uploaders));
            seen.push_str(&format!("{:?}", app.questions.len()));
            seen.push_str(&state.info.uploader_host().unwrap_or_default());
        }
        // A host that breaks off, and one that cannot be reached.
        let host = Host::new(|_, _| Reply::Drop);
        for origin in [host.origin.as_str(), "http://127.0.0.1:1"] {
            let text = sxcu(origin, &format!("{fields},{body}"))
                .replace("/up\"", "/hook/path0s3cretpath0s3cret\"");
            let mut app = App::with(&text);
            if let Ok(mut settings) = app.ctx.settings.write() {
                settings.max_upload_fail_retry = 0;
            }
            app.answers = vec![TaskAnswer::CustomUploaderInput(Some(
                "answered-s3cret".into(),
            ))];
            let state = if index == 0 {
                app.upload_file("a.bin", b"contents")
            } else {
                app.upload_text("contents")
            };
            seen.push_str(&errors(&state));
        }
    }
    let log = logged();
    for secret in secrets {
        assert!(!seen.contains(secret), "{secret} in an error");
        assert!(!log.contains(secret), "{secret} in the log");
    }
    assert!(
        seen.contains("visible") || seen.contains("contents"),
        "the rest is shown"
    );
    assert!(
        log.contains("custom uploader: POST http://127.0.0.1"),
        "{log}"
    );
}

/// The test panel: what was sent, masked, the status and the links.
#[test]
fn a_test_run_reports_what_was_sent() {
    let host = Host::new(|_, _| answer(200, r#"{"url":"https://h/a","t":"https://h/t"}"#));
    let app = App::new();
    let mut item = uploader(&sxcu(
        &host.origin,
        &format!(
            r#""Headers":{{"x-api-key":"s3cret"}},"Arguments":{{"userhash":"s3cret2","k":"v"}},{MULTIPART}"#
        ),
    ));
    item.thumbnail_url = "{json:t}".into();
    let report = app.runtime.block_on(custom::test_run(
        &app.ctx,
        item,
        UploaderKind::File,
        Payload::Data {
            file_name: "Test.png".into(),
            data: TaskData::Bytes(Arc::new(b"png".to_vec())),
        },
        CancellationToken::new(),
    ));
    assert_eq!(report.result.url, "https://h/a");
    assert_eq!(report.result.thumbnail_url, "https://h/t");
    assert_eq!(report.result.response_info.as_ref().unwrap().status, 200);
    let sent = report.sent.clone().unwrap();
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.url, format!("{}/up", host.origin));
    let text = format!("{sent:?}");
    assert!(!text.contains("s3cret"), "{text}");
    assert!(
        text.contains("Test.png") && text.contains("(\"k\", \"v\")"),
        "{text}"
    );
    // A text and a link.
    let mut item = uploader(&sxcu(&host.origin, r#""Body":"JSON","Data":"{input}""#));
    item.url = "{json:url}".into();
    for (kind, payload) in [
        (
            UploaderKind::Text,
            Payload::Data {
                file_name: "Test.txt".into(),
                data: TaskData::Bytes(Arc::new(b"hello".to_vec())),
            },
        ),
        (
            UploaderKind::UrlShortener,
            Payload::Url("https://long.example/".into()),
        ),
    ] {
        let report = app.runtime.block_on(custom::test_run(
            &app.ctx,
            item.clone(),
            kind,
            payload,
            CancellationToken::new(),
        ));
        assert!(report.result.errors.is_empty(), "{}", report.result.errors);
    }
    // An answer without the link is an error, as it is for the upload itself.
    item.url = "{json:nothing}".into();
    for (kind, payload) in [
        (
            UploaderKind::Text,
            Payload::Data {
                file_name: "Test.txt".into(),
                data: TaskData::Bytes(Arc::new(b"hello".to_vec())),
            },
        ),
        (
            UploaderKind::UrlShortener,
            Payload::Url("https://long.example/".into()),
        ),
    ] {
        let report = app.runtime.block_on(custom::test_run(
            &app.ctx,
            item.clone(),
            kind,
            payload,
            CancellationToken::new(),
        ));
        assert_eq!(report.result.errors.to_string(), "URL is empty.");
    }
    // What cannot be built is said, with nothing sent.
    item.request_url.clear();
    let report = app.runtime.block_on(custom::test_run(
        &app.ctx,
        item,
        UploaderKind::Text,
        Payload::Url("x".into()),
        CancellationToken::new(),
    ));
    assert!(report.sent.is_none() && !report.result.errors.is_empty());
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let item = uploader(&sxcu(&host.origin, MULTIPART));
    let before = host.requests().len();
    let report = app.runtime.block_on(custom::test_run(
        &app.ctx,
        item,
        UploaderKind::File,
        Payload::Data {
            file_name: "a".into(),
            data: TaskData::Bytes(Arc::new(Vec::new())),
        },
        cancelled,
    ));
    assert!(report.stopped);
    assert_eq!(host.requests().len(), before);
}

/// The configuration is nowhere but in its own file.
#[test]
fn the_uploaders_are_in_no_backup() {
    let profile = tempfile::tempdir().unwrap();
    let mut store = modlight_core::custom_uploader::CustomUploaderStore::load(profile.path());
    let (_, saved) = store.change(|config| {
        config.add(uploader(&sxcu("https://h.example", MULTIPART)));
    });
    saved.unwrap();
    std::fs::write(profile.path().join("ApplicationConfig.json"), "{}").unwrap();
    let archive = profile.path().join("x.sxb");
    modlight_core::backup::export(profile.path(), &archive, true, true).unwrap();
    let bytes = std::fs::read(&archive).unwrap();
    let names = String::from_utf8_lossy(&bytes);
    assert!(names.contains("ApplicationConfig.json"));
    assert!(!names.contains("CustomUploaders") && !names.contains("h.example"));
    assert!(
        !modlight_core::sync::document::APP_MEMBERS
            .iter()
            .any(|member| member.contains("Custom"))
    );
    let _ = DataType::File;
}
