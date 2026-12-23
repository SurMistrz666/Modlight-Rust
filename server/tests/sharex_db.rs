//! The server as a ShareX destination, end to end over real sockets against a
//! real PostgreSQL: the requests ShareX builds, the answers it parses, and the
//! `links` token scope its URL shortener uses (docs/SHAREX.md, SKELETON.md
//! section 9 item 48).
//!
//! The multipart bodies follow ShareX's sources: `RequestHelpers` of the
//! HttpWebRequest versions (as the Modlight fork keeps it) and
//! `CreateFileMultipartContent` of 21.0.0 (HttpClient). What .NET adds around
//! them (the request headers, `Expect`, the quoted boundary, the encoded word)
//! is modelled on its documented behaviour; no ShareX runs here.
//!
//! Runs only when `MODLIGHT_TEST_DATABASE_URL` names a server where the user
//! may create databases (see tests/db_compat.rs).

mod common;

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use common::{Answer, call};
use modlight_server::api_token::{TokenScope, create_api_token};
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

const SECRET: &str = "sharex-db-test-secret-0123456789abcdef";

struct TempDb {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
}

impl TempDb {
    /// An empty database; `migrated` runs every migration.
    async fn create(migrated: bool) -> Option<TempDb> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_sharex_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        if migrated {
            modlight_server::db::migrate::run(&pool, &Paths::crate_dir().migrations, false).await.expect("migrate");
        }
        Some(TempDb { admin, name, pool })
    }

    async fn drop(self) {
        self.pool.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name))
                .execute(&mut conn)
                .await;
        }
    }
}

macro_rules! db_or_skip {
    ($migrated:expr) => {
        match TempDb::create($migrated).await {
            Some(db) => db,
            None => {
                eprintln!("MODLIGHT_TEST_DATABASE_URL not set: skipped");
                return;
            }
        }
    };
}

/// The application on the temp database, its files under `root`.
fn app_on(db: &TempDb, root: &std::path::Path) -> App {
    let dir = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    };
    let storage = dir("storage");
    let vars: std::collections::HashMap<String, String> = [
        ("APP_URL", "https://host.example.com".to_string()),
        ("NODE_ENV", "production".to_string()),
        ("SKIP_ENV_VALIDATION", "1".to_string()),
        ("AUTH_SECRET", SECRET.to_string()),
        ("STORAGE_LOCAL_PATH", storage.clone()),
        ("UPLOAD_TMP_PATH", dir("tmp")),
        ("TUS_TMP_PATH", dir("tus")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let mut state = AppState::new(Config::from_env_map(&vars).unwrap(), Paths::crate_dir(), db.pool.clone()).unwrap();
    state.storage = modlight_server::storage::Storage::with_driver(Arc::new(
        modlight_server::storage::local::LocalDriver::new(&storage),
    ));
    App::new(state)
}

async fn user(db: &PgPool, id: &str, role: &str) {
    sqlx::query(
        r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "theme")
           values ($1, $1, $1 || '@example.test', true, now(), now(), $1, $2, 'modern')"#,
    )
    .bind(id)
    .bind(role)
    .execute(db)
    .await
    .unwrap();
}

async fn token(db: &PgPool, user_id: &str, scope: TokenScope) -> String {
    create_api_token(db, user_id, "test", scope).await.unwrap()
}

async fn folder(db: &PgPool, owner: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        r#"insert into "folders" ("owner_id", "name", "slug") values ($1, $2, lower($2)) returning "id""#,
    )
    .bind(owner)
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `app` on a socket of its own, as production serves it.
async fn listen(app: &App) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = app.clone();
    tokio::spawn(async move { modlight_server::http::serve(listener, app, std::future::pending()).await });
    addr
}

/// One answer read off a socket.
#[derive(Debug)]
struct Raw {
    /// Interim `100 Continue` heads seen before the answer.
    interim: usize,
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Raw {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&self.body)))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// Read one final response (its body by Content-Length).
async fn read_answer(stream: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Raw> {
    let mut buf: Vec<u8> = Vec::new();
    let mut interim = 0;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let status: u16 = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            buf.drain(..end + 4);
            if status == 100 {
                interim += 1;
                continue;
            }
            let headers = head.split_once("\r\n").map(|(_, h)| h.to_string()).unwrap_or_default();
            let mut raw = Raw { interim, status, headers, body: buf };
            let length: usize = raw.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            while raw.body.len() < length {
                let n = stream.read(&mut chunk).await?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                raw.body.extend_from_slice(&chunk[..n]);
            }
            return Ok(raw);
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The body of a ShareX file upload: the arguments, then the file. `net` is
/// how the HttpClient builds write a part (Content-Type before
/// Content-Disposition), otherwise as the HttpWebRequest versions do.
fn multipart(boundary: &str, args: &[(&str, &str)], filename: &str, mime: &str, data: &[u8], net: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in args {
        out.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    let disposition = format!("Content-Disposition: form-data; name=\"upload\"; filename=\"{filename}\"\r\n");
    let part = if net {
        format!("--{boundary}\r\nContent-Type: {mime}\r\n{disposition}\r\n")
    } else {
        format!("--{boundary}\r\n{disposition}Content-Type: {mime}\r\n\r\n")
    };
    out.extend_from_slice(part.as_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// `RequestHelpers.CreateBoundary`, HttpWebRequest: twenty dashes and the ticks.
const BOUNDARY: &str = "--------------------8de2f0b3c1d4e5f";
/// Of the HttpClient builds: twenty dashes and a GUID (.NET quotes it).
const NET_BOUNDARY: &str = "--------------------5f0c8a52d1b94a6fb0e7a1c2d3e4f506";

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x56, 0xc7, 0x2f,
    0x0d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// The headers of an upload with HttpWebRequest.
fn webrequest_head(key: Option<&str>, length: usize, extra: &str) -> String {
    let key = key.map(|k| format!("x-api-key: {k}\r\n")).unwrap_or_default();
    format!(
        "POST /upload HTTP/1.1\r\n{key}Content-Type: multipart/form-data; boundary={BOUNDARY}\r\nUser-Agent: ShareX/16.1.0\r\n\
         Host: host.example.com\r\nContent-Length: {length}\r\n{extra}Connection: Keep-Alive\r\n\r\n"
    )
}

/// One upload through the in-process application (no socket).
async fn post(app: &App, path: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Answer {
    let mut req = Request::post(path).header("host", "host.example.com");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    call(app, req.body(Body::from(body)).unwrap()).await
}

async fn sharex(app: &App, key: &str, args: &[(&str, &str)], filename: &str, mime: &str, data: &[u8]) -> Answer {
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    post(
        app,
        "/upload",
        &[("content-type", &content_type), ("x-api-key", key)],
        multipart(BOUNDARY, args, filename, mime, data, false),
    )
    .await
}

/// The newest upload of an account: `(filename, ext, mime_type, folder_id)`.
async fn newest(db: &PgPool, owner: &str) -> (String, String, String, Option<Uuid>) {
    sqlx::query_as(
        r#"select "filename", "ext", "mime_type", "folder_id" from "uploads" where "owner_id" = $1
           order by "created_at" desc, "id" limit 1"#,
    )
    .bind(owner)
    .fetch_one(db)
    .await
    .unwrap()
}

// ── Uploads as ShareX sends them ────────────────────────────────────────────

/// The HttpWebRequest versions: `Expect: 100-continue`, the body after the
/// interim answer, the arguments before the file.
#[tokio::test]
async fn the_httpwebrequest_versions_upload() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "sx16", "user").await;
    let key = token(&db.pool, "sx16", TokenScope::Upload).await;
    let shots = folder(&db.pool, "sx16", "Shots").await;
    let addr = listen(&app).await;

    let body = multipart(BOUNDARY, &[("folderId", &shots.to_string())], "chrome_łąka.png", "image/png", PNG, false);
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(webrequest_head(Some(&key), body.len(), "Expect: 100-continue\r\n").as_bytes()).await.unwrap();
    // The server tells it to go on before a byte of the body is sent.
    let mut interim = [0u8; 25];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut interim)).await.unwrap().unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    s.write_all(&body).await.unwrap();
    let answer = read_answer(&mut s).await.unwrap();
    assert_eq!((answer.interim, answer.status), (0, 201), "{}", String::from_utf8_lossy(&answer.body));
    assert_eq!(answer.header("content-type"), Some("application/json"));
    assert_eq!(answer.header("content-encoding"), None);
    // What a .sxcu reads: {json:url}, {json:raw_url}, {json:copy_url}, {json:deletionUrl}.
    let v = answer.json();
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["version", "message", "url", "raw_url", "copy_url", "deletionUrl", "folder"]);
    let url = v["url"].as_str().unwrap();
    assert!(url.starts_with("https://host.example.com/sx16/") && url.ends_with(".png"), "{url}");
    assert!(v["raw_url"].as_str().unwrap().ends_with("/raw.png"));
    assert_eq!(v["copy_url"], v["url"]);
    assert!(v["deletionUrl"].as_str().unwrap().contains("/delete/"));
    assert_eq!(v["folder"], json!(shots));
    assert_eq!(
        newest(&db.pool, "sx16").await,
        ("chrome_łąka.png".into(), "png".into(), "image/png".into(), Some(shots))
    );

    // The same connection takes the next capture.
    let body = multipart(BOUNDARY, &[], "second.png", "image/png", PNG, false);
    s.write_all(webrequest_head(Some(&key), body.len(), "").as_bytes()).await.unwrap();
    s.write_all(&body).await.unwrap();
    let answer = read_answer(&mut s).await.unwrap();
    assert_eq!((answer.interim, answer.status), (0, 201));
    // Byte for byte the same screenshot: reported, not refused.
    assert_eq!(answer.json()["duplicate_of"]["filename"], "chrome_łąka.png");
    db.drop().await;
}

/// The HttpClient builds: the boundary quoted, a name with any non-ASCII
/// character as an RFC 2047 encoded word, no `Expect`, possibly chunked.
#[tokio::test]
async fn the_httpclient_builds_upload_too() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "sx21", "user").await;
    let key = token(&db.pool, "sx21", TokenScope::Upload).await;
    let addr = listen(&app).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let name = "Zrzut ÿÿÿ ?ekranu?.png";
    let encoded = base64::engine::general_purpose::STANDARD.encode(name);
    assert!(encoded.contains('/'), "the name exercises a slash in the base64: {encoded}");
    for (filename, chunked, want) in
        [("plain name.png".to_string(), false, "plain name.png"), (format!("=?utf-8?B?{encoded}?="), true, name)]
    {
        let body = multipart(NET_BOUNDARY, &[("folderId", "root")], &filename, "image/png", PNG, true);
        let framing =
            if chunked { "Transfer-Encoding: chunked".into() } else { format!("Content-Length: {}", body.len()) };
        let head = format!(
            "POST /upload HTTP/1.1\r\nHost: host.example.com\r\nUser-Agent: ShareX/21.0.0\r\nCache-Control: no-cache\r\n\
             Authorization: Bearer {key}\r\nContent-Type: multipart/form-data; boundary=\"{NET_BOUNDARY}\"\r\n{framing}\r\n\r\n"
        );
        s.write_all(head.as_bytes()).await.unwrap();
        if chunked {
            // Cut in odd places: in the boundary, in the headers, in the data.
            for piece in body.chunks(37) {
                s.write_all(format!("{:x}\r\n", piece.len()).as_bytes()).await.unwrap();
                s.write_all(piece).await.unwrap();
                s.write_all(b"\r\n").await.unwrap();
            }
            s.write_all(b"0\r\n\r\n").await.unwrap();
        } else {
            s.write_all(&body).await.unwrap();
        }
        let answer = read_answer(&mut s).await.unwrap();
        assert_eq!(answer.status, 201, "{}", String::from_utf8_lossy(&answer.body));
        assert!(answer.json()["url"].as_str().unwrap().ends_with(".png"));
        assert_eq!(newest(&db.pool, "sx21").await, (want.into(), "png".into(), "image/png".into(), None));
    }
    db.drop().await;
}

#[tokio::test]
async fn file_names_arrive_whole() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "names", "user").await;
    let key = token(&db.pool, "names", TokenScope::Upload).await;
    for (sent, want) in [
        ("スクリーンショット 2026-11-30 (1).png", "スクリーンショット 2026-11-30 (1).png"),
        ("100% done; a=b & c#d+e.png", "100% done; a=b & c#d+e.png"),
        (r#"say \"hi\".png"#, r#"say "hi".png"#),
        ("{json} | $x$ %y.png", "{json} | $x$ %y.png"),
        ("C:\\\\Users\\\\me\\\\shot.png", "shot.png"),
        ("../../etc/shot.png", "shot.png"),
        // A NUL would be refused by PostgreSQL and fail the upload.
        ("a.png\"; filename*=utf-8''nul%00name.png; x=\"", "nulname.png"),
    ] {
        let res = sharex(&app, &key, &[], sent, "image/png", PNG).await;
        assert_eq!(res.status, StatusCode::CREATED, "{sent}: {}", res.text());
        assert_eq!(newest(&db.pool, "names").await.0, want, "{sent}");
    }
    // A name that comes to nothing.
    let res = sharex(&app, &key, &[], "..", "image/png", PNG).await;
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(newest(&db.pool, "names").await.0, "file");
    db.drop().await;
}

/// A text upload is a file part like any other (ShareX's TextUploader with a
/// file form name), stored byte for byte.
#[tokio::test]
async fn text_uploads_are_files() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "txt", "user").await;
    let key = token(&db.pool, "txt", TokenScope::Upload).await;
    let text = "pierwsza linia: zażółć\r\n--------------------8de2f0b3c1d4e5\r\n{json:url} | \\ %y\r\n";
    let res = sharex(&app, &key, &[], "Text 1.txt", "text/plain", text.as_bytes()).await;
    assert_eq!(res.status, StatusCode::CREATED, "{}", res.text());
    let (name, ext, mime, _) = newest(&db.pool, "txt").await;
    assert_eq!((name.as_str(), ext.as_str()), ("Text 1.txt", "txt"));
    assert!(mime.starts_with("text/plain"), "{mime}");
    let raw = res.json()["raw_url"].as_str().unwrap().replace("https://host.example.com", "");
    let got = call(&app, Request::get(&raw).header("host", "host.example.com").body(Body::empty()).unwrap()).await;
    assert_eq!((got.status, got.body.as_ref()), (StatusCode::OK, text.as_bytes()));
    db.drop().await;
}

/// `Arguments.folderId`: one of the account's folders, `root`, or nothing
/// (the account's default). Anything else lands in the default and says so.
#[tokio::test]
async fn the_folder_argument() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "fold", "user").await;
    user(&db.pool, "other", "user").await;
    let key = token(&db.pool, "fold", TokenScope::Upload).await;
    let mine = folder(&db.pool, "fold", "Mine").await;
    let default = folder(&db.pool, "fold", "Default").await;
    let theirs = folder(&db.pool, "other", "Theirs").await;
    sqlx::query(r#"update "user" set "default_folder_id" = $1 where "id" = 'fold'"#)
        .bind(default)
        .execute(&db.pool)
        .await
        .unwrap();
    for (sent, landed, warning) in [
        (None, Some(default), None),
        (Some(String::new()), Some(default), None),
        (Some(mine.to_string()), Some(mine), None),
        (Some(mine.to_string().to_uppercase()), Some(mine), None),
        (Some("root".into()), None, None),
        (Some(theirs.to_string()), Some(default), Some("unknown-folder")),
        (Some(Uuid::nil().to_string()), Some(default), Some("unknown-folder")),
        (Some("Mine".into()), Some(default), Some("unknown-folder")),
        (Some("%y{input}\u{0}".into()), Some(default), Some("unknown-folder")),
    ] {
        let args: Vec<(&str, &str)> = sent.as_deref().map(|v| ("folderId", v)).into_iter().collect();
        let res = sharex(&app, &key, &args, "shot.png", "image/png", PNG).await;
        assert_eq!(res.status, StatusCode::CREATED, "{sent:?}: {}", res.text());
        let v = res.json();
        assert_eq!(v["folder"], json!(landed), "{sent:?}");
        assert_eq!(v.get("folder_warning").and_then(Value::as_str), warning, "{sent:?}");
    }
    db.drop().await;
}

/// `Arguments.code`: the code of the link; taken is an answer ShareX can show.
#[tokio::test]
async fn the_code_argument() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "coded", "user").await;
    let key = token(&db.pool, "coded", TokenScope::Upload).await;
    let first = sharex(&app, &key, &[("code", "my-shot")], "a.png", "image/png", PNG).await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    assert_eq!(first.json()["url"], "https://host.example.com/coded/my-shot.png");
    let taken = sharex(&app, &key, &[("code", "my-shot")], "b.png", "image/png", PNG).await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert_eq!(taken.json(), json!({ "version": "0.1.0", "message": "Custom url code already exists." }));
    let generated = sharex(&app, &key, &[("code", "")], "c.png", "image/png", PNG).await;
    assert_eq!(generated.status, StatusCode::CREATED);
    db.drop().await;
}

/// Configurations from before the header: the token as a form argument.
#[tokio::test]
async fn the_legacy_token_argument() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "legacy", "user").await;
    let key = token(&db.pool, "legacy", TokenScope::Upload).await;
    let read = token(&db.pool, "legacy", TokenScope::Read).await;
    let links = token(&db.pool, "legacy", TokenScope::Links).await;
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let send = |args: Vec<(&'static str, String)>| {
        let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let body = multipart(BOUNDARY, &args, "shot.png", "image/png", PNG, false);
        let (app, content_type) = (app.clone(), content_type.clone());
        async move { post(&app, "/api/upload", &[("content-type", &content_type)], body).await }
    };
    let ok = send(vec![("token", key.clone())]).await;
    assert_eq!(ok.status, StatusCode::CREATED, "{}", ok.text());
    // Bearer works, and an empty x-api-key falls through to it.
    let body = multipart(BOUNDARY, &[], "shot.png", "image/png", PNG, false);
    let bearer = format!("bearer {key}");
    let both = [("content-type", content_type.as_str()), ("x-api-key", ""), ("authorization", bearer.as_str())];
    assert_eq!(post(&app, "/upload", &both, body.clone()).await.status, StatusCode::CREATED);

    for (args, status, message) in [
        (vec![], StatusCode::BAD_REQUEST, "Token not specified."),
        (vec![("token", "nope".to_string())], StatusCode::NOT_FOUND, "Token specified not found."),
    ] {
        let res = send(args).await;
        assert_eq!((res.status, res.json()["message"].as_str().unwrap()), (status, message));
    }
    for (narrow, scope) in [(read, "read"), (links, "links")] {
        let by_field = send(vec![("token", narrow.clone())]).await;
        let by_header = sharex(&app, &narrow, &[], "shot.png", "image/png", PNG).await;
        for res in [by_field, by_header] {
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{scope}");
            let v = res.json();
            assert_eq!((v["reason"].clone(), v["scope"].clone()), (json!("insufficient_scope"), json!(scope)));
            assert_eq!(v["required_scope"], "upload");
        }
    }
    let stored: i64 = sqlx::query_scalar(r#"select count(*) from "uploads""#).fetch_one(&db.pool).await.unwrap();
    assert_eq!(stored, 2);
    db.drop().await;
}

/// Whatever else ShareX can be set to send is refused in JSON with a
/// `message`, which `{json:message}` (the configs' ErrorMessage) shows.
#[tokio::test]
async fn other_request_bodies_are_refused_with_a_message() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "bodies", "user").await;
    let key = token(&db.pool, "bodies", TokenScope::Upload).await;
    let args_only =
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\nhello\r\n--{BOUNDARY}--\r\n");
    let form = format!("multipart/form-data; boundary={BOUNDARY}");
    for (content_type, body, message) in [
        // Body: Binary, JSON, XML and none at all.
        (Some("image/png"), PNG.to_vec(), "Invalid multipart request."),
        (Some("application/json"), b"{\"text\":\"x\"}".to_vec(), "Invalid multipart request."),
        (Some("application/xml"), b"<x/>".to_vec(), "Invalid multipart request."),
        (None, Vec::new(), "Invalid multipart request."),
        (Some("multipart/form-data"), args_only.clone().into_bytes(), "Invalid multipart request."),
        // Body: FormURLEncoded, and a text upload without a file form name.
        (Some("application/x-www-form-urlencoded"), b"text=x".to_vec(), "Request without file attached."),
        (Some(form.as_str()), args_only.into_bytes(), "Request without file attached."),
        // A body that breaks off.
        (Some(form.as_str()), format!("--{BOUNDARY}\r\nContent-Disp").into_bytes(), "Upload stream failed."),
    ] {
        let mut headers = vec![("x-api-key", key.as_str())];
        if let Some(ct) = content_type {
            headers.push(("content-type", ct));
        }
        let res = post(&app, "/upload", &headers, body).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{content_type:?}");
        assert_eq!(res.json(), json!({ "version": "0.1.0", "message": message }), "{content_type:?}");
        assert_eq!(res.header("content-type").as_deref(), Some("application/json"));
    }
    // Content types that are the right one, spelled differently.
    for ct in [
        format!("Multipart/Form-Data; Boundary={BOUNDARY}"),
        format!("multipart/form-data;boundary=\"{BOUNDARY}\""),
        format!("multipart/form-data; charset=utf-8; boundary={BOUNDARY}"),
    ] {
        let body = multipart(BOUNDARY, &[], "shot.png", "image/png; x=y", PNG, false);
        let res = post(&app, "/upload", &[("content-type", &ct), ("x-api-key", &key)], body).await;
        assert_eq!(res.status, StatusCode::CREATED, "{ct}: {}", res.text());
    }
    // `Accept-Encoding` changes nothing: ShareX does not decompress.
    let body = multipart(BOUNDARY, &[], "shot.png", "image/png", PNG, false);
    let headers =
        [("content-type", form.as_str()), ("x-api-key", key.as_str()), ("accept-encoding", "gzip, deflate, br")];
    let res = post(&app, "/upload", &headers, body).await;
    assert_eq!((res.status, res.header("content-encoding")), (StatusCode::CREATED, None));
    assert!(res.json()["url"].is_string());
    db.drop().await;
}

// ── An answer that comes before the body ────────────────────────────────────

/// Send `body` in full, as ShareX does, then read the answer.
async fn send_all(addr: SocketAddr, head: &str, body: &[u8]) -> (TcpStream, std::io::Result<Raw>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    for piece in body.chunks(64 * 1024) {
        if let Err(err) = s.write_all(piece).await {
            return (s, Err(err));
        }
    }
    let answer = tokio::time::timeout(Duration::from_secs(20), read_answer(&mut s)).await.expect("an answer in time");
    (s, answer)
}

/// ShareX sends the whole capture before it looks for an answer. The server
/// decides early (bad token, quota), and hyper then closed the connection: the
/// client's write failed and the person saw a connection error instead of the
/// reason. The rest of the body is discarded now (`http::linger`).
#[tokio::test]
async fn a_refusal_reaches_a_client_that_is_still_sending() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "early", "user").await;
    sqlx::query(r#"update "user" set "max_quota" = 1048576 where "id" = 'early'"#).execute(&db.pool).await.unwrap();
    let key = token(&db.pool, "early", TokenScope::Upload).await;
    let links = token(&db.pool, "early", TokenScope::Links).await;
    let addr = listen(&app).await;
    // A client of its own: the limit per address counts the whole process.
    const CLIENT: &str = "X-Real-IP: 203.0.113.77\r\n";
    let clip = |mib: usize| {
        let data = vec![0x5au8; mib * 1024 * 1024];
        multipart(BOUNDARY, &[], "clip.mp4", "video/mp4", &data, false)
    };
    // A refused caller is heard out for 64 MiB, one whose token was accepted
    // for 256.
    for (key, mib, status, message) in [
        (Some("revoked-token"), 14, 404, "Token specified not found."),
        (Some(links.as_str()), 14, 403, "This API token is scoped to \"links\" and this call needs \"upload\"."),
        (Some(key.as_str()), 80, 507, "User disk quota exceeded."),
        (None, 14, 413, "File too large for an unauthenticated upload."),
    ] {
        let body = clip(mib);
        let (mut s, answer) = send_all(addr, &webrequest_head(key, body.len(), CLIENT), &body).await;
        let answer = answer.unwrap_or_else(|e| panic!("{status}: {e}"));
        assert_eq!(answer.status, status);
        assert!(answer.json()["message"].as_str().unwrap().starts_with(message), "{:?}", answer.json());
        // The connection is in step: it takes the next request.
        s.write_all(b"GET /api/health HTTP/1.1\r\nHost: host.example.com\r\n\r\n").await.unwrap();
        let next = tokio::time::timeout(Duration::from_secs(10), read_answer(&mut s)).await.unwrap().unwrap();
        assert_ne!(next.status, 400, "{status}");
    }
    // A stranger's larger body is not read to its end: the connection ends instead.
    let body = clip(80);
    let (_s, answer) = send_all(addr, &webrequest_head(Some("revoked-token"), body.len(), CLIENT), &body).await;
    assert!(answer.is_err(), "{answer:?}");

    // tus, the panel's way and the desktop app's for large files: a browser sends its
    // whole chunk before it reads, and said "network error" for an upload that was gone.
    let chunk = vec![0x5au8; 14 * 1024 * 1024];
    let head = format!(
        "PATCH /api/files/0123456789abcdef0123456789abcdef HTTP/1.1\r\nHost: host.example.com\r\n\
         Tus-Resumable: 1.0.0\r\nUpload-Offset: 0\r\nContent-Type: application/offset+octet-stream\r\n\
         Content-Length: {}\r\n{CLIENT}x-api-key: {key}\r\n\r\n",
        chunk.len()
    );
    let (_s, answer) = send_all(addr, &head, &chunk).await;
    assert_eq!(answer.expect("the answer to a chunk nobody waits for").status, 404);
    // Nothing was stored and nothing is left behind.
    let stored: i64 = sqlx::query_scalar(r#"select count(*) from "uploads""#).fetch_one(&db.pool).await.unwrap();
    assert_eq!(stored, 0);
    assert_eq!(std::fs::read_dir(root.path().join("tmp")).unwrap().count(), 0);
    db.drop().await;
}

/// The desktop app and curl listen while they send, and stop when the answer is there. A
/// file too large to be heard out (3 GB to an account with no room) had its connection
/// closed at once, and the app's next write failed before it had read the answer: "Broken
/// pipe" instead of the reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_of_a_huge_file_reaches_a_client_that_listens_while_it_sends() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "huge", "user").await;
    sqlx::query(r#"update "user" set "max_quota" = 1048576 where "id" = 'huge'"#).execute(&db.pool).await.unwrap();
    let key = token(&db.pool, "huge", TokenScope::Upload).await;
    let addr = listen(&app).await;
    let start = multipart(BOUNDARY, &[], "film.mp4", "video/mp4", &[0x5au8; 1024], false);
    let chunk = vec![0x5au8; 256 * 1024];
    for round in 0..20 {
        let client = format!("X-Real-IP: 203.0.113.{}\r\n", 100 + round);
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(webrequest_head(Some(&key), 3 << 30, &client).as_bytes()).await.unwrap();
        s.write_all(&start[..start.len() / 2]).await.unwrap();
        // As hyper's client: look for an answer, then write on.
        let mut answer = vec![0u8; 4096];
        let got = loop {
            match s.try_read(&mut answer) {
                Ok(n) => break n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("round {round}: {e}"),
            }
            if let Err(e) = s.write_all(&chunk).await {
                panic!("round {round}: the write failed before the answer was there: {e}");
            }
        };
        assert!(answer[..got].starts_with(b"HTTP/1.1 507"), "{}", String::from_utf8_lossy(&answer[..got]));
    }
    db.drop().await;
}

/// ShareX starts every queued upload at once (its upload limit is off by
/// default), so a batch with a revoked token or a full quota is several early
/// answers at the same time, all from one address. With two bodies per client
/// the others ended in a connection error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_of_refusals_reaches_a_client_sending_them_all_at_once() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "batch", "user").await;
    sqlx::query(r#"update "user" set "max_quota" = 262144 where "id" = 'batch'"#).execute(&db.pool).await.unwrap();
    let key = token(&db.pool, "batch", TokenScope::Upload).await;
    let addr = listen(&app).await;
    for (case, (token, count, mib, status, message)) in [
        ("revoked-token", 5, 19, 404, "Token specified not found."),
        (key.as_str(), 5, 19, 507, "User disk quota exceeded."),
        ("revoked-token", 6, 1, 404, "Token specified not found."),
        (key.as_str(), 12, 1, 507, "User disk quota exceeded."),
    ]
    .into_iter()
    .enumerate()
    {
        // Each case is a client of its own: the limits count the whole process.
        let client = format!("X-Real-IP: 203.0.113.{}\r\n", 80 + case);
        let data = vec![0x5au8; mib * 1024 * 1024];
        let body = Arc::new(multipart(BOUNDARY, &[], "clip.mp4", "video/mp4", &data, false));
        let sending: Vec<_> = (0..count)
            .map(|_| {
                let head = webrequest_head(Some(token), body.len(), &client);
                let body = body.clone();
                tokio::spawn(async move { send_all(addr, &head, &body).await.1 })
            })
            .collect();
        let mut lost = 0;
        for answer in sending {
            match answer.await.unwrap() {
                Ok(answer) => {
                    assert_eq!(answer.status, status);
                    assert_eq!(answer.json()["message"], message);
                }
                Err(_) => lost += 1,
            }
        }
        assert_eq!(lost, 0, "case {case}: {lost} of {count} uploads of {mib} MiB got no answer");
    }
    db.drop().await;
}

/// The columns are `filename varchar(512)` and `ext varchar(32)`: a name like
/// `model.<sha256>`, or one over 512 characters, failed the whole upload with a
/// 500, here and on every path that ends in the same finalize (tus: the panel
/// and the desktop app).
#[tokio::test]
async fn long_names_and_extensions_are_stored() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "long", "user").await;
    let key = token(&db.pool, "long", TokenScope::Upload).await;
    let sha = "0123456789abcdef".repeat(4);
    let cases = [
        // (sent, stored name, stored extension)
        (format!("model.{sha}"), format!("model.{sha}"), String::new()),
        (format!("model.{}", &sha[..40]), format!("model.{}", &sha[..40]), String::new()),
        (format!("model.{}", &sha[..32]), format!("model.{}", &sha[..32]), sha[..32].to_string()),
        (format!("model.{}", &sha[..33]), format!("model.{}", &sha[..33]), String::new()),
        (format!("{}.png", "a".repeat(508)), format!("{}.png", "a".repeat(508)), "png".into()),
        (format!("{}.png", "a".repeat(700)), format!("{}.png", "a".repeat(508)), "png".into()),
        (format!("{}.png", "ż".repeat(700)), format!("{}.png", "ż".repeat(508)), "png".into()),
        ("b".repeat(700), "b".repeat(512), String::new()),
        (format!("{}.{sha}", "c".repeat(700)), "c".repeat(512), String::new()),
    ];
    for (sent, name, ext) in &cases {
        let res = sharex(&app, &key, &[], sent, "image/png", PNG).await;
        assert_eq!(res.status, StatusCode::CREATED, "{sent}: {}", res.text());
        let got = newest(&db.pool, "long").await;
        assert_eq!((&got.0, &got.1), (name, ext), "{sent}");
        // The links work with what was stored.
        let raw = res.json()["raw_url"].as_str().unwrap().replace("https://host.example.com", "");
        let read = call(&app, Request::get(&raw).header("host", "host.example.com").body(Body::empty()).unwrap()).await;
        assert_eq!((read.status, read.body.as_ref()), (StatusCode::OK, PNG), "{raw}");
    }

    // tus, the panel's and the desktop app's way in (a server of its own: the
    // process-wide one belongs to whichever test came first).
    let server = modlight_server::upload::tus::create_tus_server(&app.state);
    let b64 = |v: &str| base64::engine::general_purpose::STANDARD.encode(v);
    for (sent, name, ext) in &cases {
        let start = Request::post("/api/files")
            .header("host", "host.example.com")
            .header("x-api-key", &key)
            .header("tus-resumable", "1.0.0")
            .header("upload-length", PNG.len().to_string())
            .header("upload-metadata", format!("filename {},filetype {}", b64(sent), b64("image/png")));
        let created = server.handle(start.body(Body::empty()).unwrap()).await;
        assert_eq!(created.status(), StatusCode::CREATED, "{sent}");
        let location = created.headers()["location"].to_str().unwrap().to_string();
        let path = &location[location.find("/api/files").unwrap()..];
        let send = Request::patch(path)
            .header("host", "host.example.com")
            .header("x-api-key", &key)
            .header("tus-resumable", "1.0.0")
            .header("upload-offset", "0")
            .header("content-type", "application/offset+octet-stream");
        let sent_all = server.handle(send.body(Body::from(PNG)).unwrap()).await;
        assert!(sent_all.status().is_success(), "{sent}: {}", sent_all.status());
        let got = newest(&db.pool, "long").await;
        assert_eq!((&got.0, &got.1), (name, ext), "tus {sent}");
    }
    let stored: i64 = sqlx::query_scalar(r#"select count(*) from "uploads""#).fetch_one(&db.pool).await.unwrap();
    assert_eq!(stored as usize, cases.len() * 2);
    db.drop().await;
}

/// The answer to the last PATCH is the one most likely to be lost: it comes when
/// the file is cleaned, sealed and stored. The desktop app then asks where the
/// upload stands (HEAD) and sends what is left. It was told 404 and sent the
/// whole file again, and the library had it twice.
#[tokio::test]
async fn a_file_whose_last_answer_was_lost_is_not_stored_twice() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "lost", "user").await;
    let key = token(&db.pool, "lost", TokenScope::Upload).await;
    let server = modlight_server::upload::tus::create_tus_server(&app.state);
    let request = |method: &str, path: &str| {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", "host.example.com")
            .header("x-api-key", &key)
            .header("tus-resumable", "1.0.0")
    };
    let name = base64::engine::general_purpose::STANDARD.encode("shot.png");
    let create = request("POST", "/api/files")
        .header("upload-length", PNG.len().to_string())
        .header("upload-metadata", format!("filename {name}"));
    let created = server.handle(create.body(Body::empty()).unwrap()).await;
    let location = created.headers()["location"].to_str().unwrap().to_string();
    let path = &location[location.find("/api/files").unwrap()..];
    let send = |offset: usize, bytes: &'static [u8]| {
        request("PATCH", path)
            .header("upload-offset", offset.to_string())
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from(bytes))
            .unwrap()
    };
    // Stored, and nobody hears of it.
    let lost = server.handle(send(0, PNG)).await;
    assert_eq!(lost.status(), StatusCode::OK);

    let asked = server.handle(request("HEAD", path).body(Body::empty()).unwrap()).await;
    assert_eq!(asked.status(), StatusCode::OK, "the client starts over");
    assert_eq!(asked.headers()["upload-offset"].to_str().unwrap(), PNG.len().to_string());
    let answered = server.handle(send(PNG.len(), b"")).await;
    assert_eq!(answered.status(), StatusCode::OK);
    for link in ["x-media-url", "x-media-raw-url", "x-media-copy-url"] {
        assert_eq!(answered.headers()[link], lost.headers()[link], "{link}");
    }
    let stored: i64 = sqlx::query_scalar(r#"select count(*) from "uploads""#).fetch_one(&db.pool).await.unwrap();
    assert_eq!(stored, 1);

    // Not for somebody else, nor for nobody: they would take it for their own file.
    user(&db.pool, "other", "user").await;
    let others = token(&db.pool, "other", TokenScope::Upload).await;
    for key in [Some(&others), None] {
        let mut head = Request::head(path).header("tus-resumable", "1.0.0");
        if let Some(key) = key {
            head = head.header("x-api-key", key);
        }
        let asked = server.handle(head.body(Body::empty()).unwrap()).await;
        assert_eq!(asked.status(), StatusCode::NOT_FOUND);
        assert!(asked.headers().get("x-media-url").is_none());
    }
    // Nor when the file is gone: picked again, it was "uploaded" at once and not stored.
    sqlx::query(r#"update "uploads" set "deleted_at" = now()"#).execute(&db.pool).await.unwrap();
    let asked = server.handle(request("HEAD", path).body(Body::empty()).unwrap()).await;
    assert_eq!(asked.status(), StatusCode::NOT_FOUND);
    db.drop().await;
}

/// An upload that stopped half-way is remembered by the browser for a day, by the file's
/// name, size and date. Somebody else who signed in there and picked the same file went on
/// with it, and the file was the first account's.
#[tokio::test]
async fn an_unfinished_upload_is_not_gone_on_with_by_another_account() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "first", "user").await;
    user(&db.pool, "second", "user").await;
    let first = token(&db.pool, "first", TokenScope::Full).await;
    let second = token(&db.pool, "second", TokenScope::Full).await;
    let server = modlight_server::upload::tus::create_tus_server(&app.state);
    let request = |method: &str, path: &str, key: Option<&str>| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "host.example.com")
            .header("tus-resumable", "1.0.0");
        match key {
            Some(key) => request.header("x-api-key", key),
            None => request,
        }
    };
    let create = request("POST", "/api/files", Some(&first)).header("upload-length", "10");
    let created = server.handle(create.body(Body::empty()).unwrap()).await;
    let location = created.headers()["location"].to_str().unwrap().to_string();
    let path = &location[location.find("/api/files").unwrap()..];
    let half = request("PATCH", path, Some(&first))
        .header("upload-offset", "0")
        .header("content-type", "application/offset+octet-stream");
    let half = server.handle(half.body(Body::from("12345")).unwrap()).await;
    assert_eq!(half.headers()["upload-offset"], "5");
    // The second account is told there is no such upload, and its client begins one. A
    // session that ran out during the upload does not stop it, as before.
    for (key, status) in
        [(Some(&first), StatusCode::OK), (Some(&second), StatusCode::NOT_FOUND), (None, StatusCode::OK)]
    {
        let head = request("HEAD", path, key.map(String::as_str)).body(Body::empty()).unwrap();
        assert_eq!(server.handle(head).await.status(), status);
    }
    db.drop().await;
}

/// Only what ShareX itself sent had a checksum: the files of the panel and of the
/// desktop app were in no search for duplicates, however many copies there were.
#[tokio::test]
async fn copies_are_found_whatever_sent_them() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "twins", "user").await;
    let key = token(&db.pool, "twins", TokenScope::Full).await;
    let server = modlight_server::upload::tus::create_tus_server(&app.state);
    let other = b"a text of its own".as_slice();
    let mut longer = PNG.to_vec();
    longer.push(0);
    for (name, bytes) in [("one.png", PNG), ("two.png", PNG), ("other.txt", other), ("longer.png", &longer)] {
        let request = |method: &str, path: &str| {
            Request::builder()
                .method(method)
                .uri(path)
                .header("host", "host.example.com")
                .header("x-api-key", &key)
                .header("tus-resumable", "1.0.0")
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(name);
        let create = request("POST", "/api/files")
            .header("upload-length", bytes.len().to_string())
            .header("upload-metadata", format!("filename {encoded}"));
        let created = server.handle(create.body(Body::empty()).unwrap()).await;
        let location = created.headers()["location"].to_str().unwrap().to_string();
        let send = request("PATCH", &location[location.find("/api/files").unwrap()..])
            .header("upload-offset", "0")
            .header("content-type", "application/offset+octet-stream");
        assert_eq!(server.handle(send.body(Body::from(bytes.to_vec())).unwrap()).await.status(), StatusCode::OK);
    }
    assert_eq!(sharex(&app, &key, &[], "three.png", "image/png", PNG).await.status, StatusCode::CREATED);

    let scan = || async {
        let get = Request::get("/api/duplicates").header("host", "host.example.com").header("x-api-key", &key);
        call(&app, get.body(Body::empty()).unwrap()).await.json()
    };
    let found = scan().await;
    assert_eq!((&found["totalGroups"], &found["totalFiles"]), (&json!(1), &json!(3)), "{found}");
    assert_eq!(found["groups"][0]["checksum"], hex::encode(<sha2::Sha256 as sha2::Digest>::digest(PNG)));

    // Files from before: a scan reads those that may be copies, and no others. Not those it
    // has no time for either.
    sqlx::query(r#"update "uploads" set "checksum" = null"#).execute(&db.pool).await.unwrap();
    let fill = |patience| modlight_server::upload::checksums::fill_missing(&app.state, "twins", patience);
    assert_eq!(fill(std::time::Duration::from_millis(900)).await, 0);
    let found = scan().await;
    assert_eq!((&found["totalFiles"], &found["unchecksummed"]), (&json!(3), &json!(0)), "{found}");
    let without: Vec<String> =
        sqlx::query_scalar(r#"select "filename" from "uploads" where "checksum" is null order by "filename""#)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(without, ["longer.png", "other.txt"]);
    db.drop().await;
}

/// With `Expect: 100-continue` a refused client is never told to send, so a
/// bad token costs no transfer at all.
#[tokio::test]
async fn expect_continue_saves_a_refused_transfer() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    let addr = listen(&app).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = webrequest_head(Some("revoked-token"), 50 * 1024 * 1024, "Expect: 100-continue\r\n");
    s.write_all(head.as_bytes()).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), read_answer(&mut s)).await.unwrap().unwrap();
    assert_eq!((answer.interim, answer.status), (0, 404));
    assert_eq!(answer.json()["message"], "Token specified not found.");
    // The unsent body makes the connection unusable, so the server ends it.
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut rest)).await.unwrap().unwrap();
    assert!(rest.is_empty());
    db.drop().await;
}

// ── The `links` scope ───────────────────────────────────────────────────────

/// What ShareX posts for `Body: JSON`, `Data: {"target":"{input}"}`: the URL
/// JSON-escaped into the template.
fn shortener_body(url: &str) -> Vec<u8> {
    let escaped = serde_json::to_string(url).unwrap();
    format!("{{\"target\":\"{}\"}}", &escaped[1..escaped.len() - 1]).into_bytes()
}

async fn shorten(app: &App, key: &str, url: &str) -> Answer {
    post(app, "/api/shortlinks", &[("content-type", "application/json"), ("x-api-key", key)], shortener_body(url)).await
}

#[tokio::test]
async fn short_links_are_made_by_links_write_and_full_tokens() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "short", "user").await;
    for scope in [TokenScope::Links, TokenScope::Write, TokenScope::Full] {
        let key = token(&db.pool, "short", scope).await;
        let made = shorten(&app, &key, "https://example.com/a?b=c#d").await;
        assert_eq!(made.status, StatusCode::CREATED, "{scope}: {}", made.text());
        let v = made.json();
        assert_eq!(v["ok"], true);
        assert!(v["url"].as_str().unwrap().starts_with("https://host.example.com/s/short/"), "{v}");
        assert_eq!(made.header("content-type").as_deref(), Some("application/json"));
    }
    for scope in [TokenScope::Upload, TokenScope::Read] {
        let key = token(&db.pool, "short", scope).await;
        let refused = shorten(&app, &key, "https://example.com/").await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
        assert_eq!(
            refused.json(),
            json!({
                "ok": false,
                "message": format!("This API token is scoped to \"{scope}\" and this call needs \"links\" or \"write\". Create a token with the \"links\" scope (short links only) or the \"write\" scope (or wider) in Integrations."),
                "reason": "insufficient_scope",
                "scope": scope.as_str(),
                "required_scope": "links",
            })
        );
    }

    // A links token over a real socket, as the HttpClient builds post it.
    let key = token(&db.pool, "short", TokenScope::Links).await;
    let addr = listen(&app).await;
    let target = "https://example.com/zażółć/\"quoted\"\\{x}|%41?q=a+b&c=%20";
    let body = shortener_body(target);
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "POST /api/shortlinks HTTP/1.1\r\nHost: host.example.com\r\nUser-Agent: ShareX/21.0.0\r\nCache-Control: no-cache\r\n\
         x-api-key: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(&body).await.unwrap();
    let answer = read_answer(&mut s).await.unwrap();
    assert_eq!(answer.status, 201, "{}", String::from_utf8_lossy(&answer.body));
    assert_eq!(answer.header("content-encoding"), None);
    let code = answer.json()["code"].as_str().unwrap().to_string();
    let stored: String = sqlx::query_scalar(r#"select "target" from "short_links" where "code" = $1"#)
        .bind(&code)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    // The WHATWG spelling of the same address.
    assert_eq!(stored, url::Url::parse(target).unwrap().as_str());

    // A refusal as "{json:message}" reads it, in the request's language.
    for (language, words) in [("en", "Enter a valid http(s) URL"), ("pl,en;q=0.5", "Podaj poprawny adres http(s)")] {
        let headers =
            [("content-type", "application/json"), ("x-api-key", key.as_str()), ("accept-language", language)];
        let js = post(&app, "/api/shortlinks", &headers, shortener_body("javascript:alert(1)")).await;
        assert_eq!(
            (js.status, js.json()),
            (StatusCode::BAD_REQUEST, json!({ "ok": false, "reason": "invalid-url", "message": words }))
        );
    }
    // Too long is not "invalid": the message says which.
    let long = format!("https://example.com/{}", "a".repeat(9000));
    for (language, words) in [
        ("en", "That address is too long: at most 4096 characters."),
        ("pl", "Ten adres jest za długi: najwyżej 4096 znaków."),
    ] {
        let headers =
            [("content-type", "application/json"), ("x-api-key", key.as_str()), ("accept-language", language)];
        let res = post(&app, "/api/shortlinks", &headers, shortener_body(&long)).await;
        assert_eq!(
            (res.status, res.json()),
            (StatusCode::BAD_REQUEST, json!({ "ok": false, "reason": "invalid-url", "message": words }))
        );
    }
    // Content-Type stays the CSRF control: a shortener set to a form is refused.
    let form = post(
        &app,
        "/api/shortlinks",
        &[("content-type", "application/x-www-form-urlencoded"), ("x-api-key", &key)],
        b"target=https%3A%2F%2Fexample.com".to_vec(),
    )
    .await;
    assert_eq!(form.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(form.json()["message"], "Content-Type must be application/json.");
    // A revoked links token.
    sqlx::query(r#"update "api_tokens" set "revoked_at" = now()"#).execute(&db.pool).await.unwrap();
    let gone = shorten(&app, &key, "https://example.com").await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
    assert_eq!(gone.json(), json!({ "ok": false, "message": "Token not specified or not found." }));
    db.drop().await;
}

/// Security review M5: the token sits in a plain text file, so it must not make
/// links that read like pages of the site, nor many of them.
#[tokio::test]
async fn a_links_token_makes_plain_links_and_not_too_many() {
    use modlight_server::routes::api::shortlinks::{
        LINKS_SCOPE_DAILY_LIMIT, LINKS_SCOPE_DAILY_WINDOW_MS, links_scope_daily_key,
    };
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    // An administrator may make root links, with a token that may do more.
    let owner = format!("plain{}", rand::random::<u32>());
    user(&db.pool, &owner, "admin").await;
    let links = token(&db.pool, &owner, TokenScope::Links).await;
    let write = token(&db.pool, &owner, TokenScope::Write).await;
    let full = token(&db.pool, &owner, TokenScope::Full).await;
    let send = |key: &str, body: Value| {
        let (app, key) = (app.clone(), key.to_string());
        async move {
            let headers = [("content-type", "application/json"), ("x-api-key", key.as_str())];
            post(&app, "/api/shortlinks", &headers, body.to_string().into_bytes()).await
        }
    };
    for (extra, word) in [
        (json!({ "customCode": "login" }), "customCode"),
        (json!({ "useUserCode": false }), "useUserCode"),
        (json!({ "customCode": "login", "useUserCode": false }), "customCode"),
    ] {
        let mut body = json!({ "target": "https://example.com" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let refused = send(&links, body).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{extra}");
        let v = refused.json();
        assert_eq!((v["ok"].clone(), v["reason"].clone()), (json!(false), json!("insufficient_scope")));
        assert_eq!(v["required_scope"], "write");
        assert!(v["message"].as_str().unwrap().contains(word), "{v}");
    }
    let made: i64 = sqlx::query_scalar(r#"select count(*) from "short_links""#).fetch_one(&db.pool).await.unwrap();
    assert_eq!(made, 0);
    // `write` and `full` as ever.
    for (key, code) in [(&write, "login-w"), (&full, "login-f")] {
        let root_link = send(key, json!({ "target": "example.com", "customCode": code, "useUserCode": false })).await;
        assert_eq!(root_link.status, StatusCode::CREATED, "{}", root_link.text());
        assert_eq!(root_link.json()["url"], format!("https://host.example.com/s/{code}"));
    }

    // The last link of the day, then no more; other tokens go on.
    for _ in 0..LINKS_SCOPE_DAILY_LIMIT - 1 {
        modlight_server::password::check_rate_limit(
            &links_scope_daily_key(&owner),
            LINKS_SCOPE_DAILY_LIMIT,
            LINKS_SCOPE_DAILY_WINDOW_MS,
        );
    }
    assert_eq!(shorten(&app, &links, "https://example.com/last").await.status, StatusCode::CREATED);
    let over = shorten(&app, &links, "https://example.com/over").await;
    assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(over.json()["reason"], "rate-limited");
    let retry: i64 = over.header("retry-after").unwrap().parse().unwrap();
    assert!(retry > 3600 && retry <= 86_400, "{retry}");
    // The limit is the account's: a second links token does not start anew.
    let second = token(&db.pool, &owner, TokenScope::Links).await;
    assert_eq!(shorten(&app, &second, "https://example.com/b").await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(shorten(&app, &write, "https://example.com/w").await.status, StatusCode::CREATED);
    db.drop().await;
}

/// The other half: a `links` token of an ADMINISTRATOR opens nothing else.
#[tokio::test]
async fn a_links_token_opens_nothing_else() {
    let db = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&db, root.path());
    user(&db.pool, "boss", "admin").await;
    let links = token(&db.pool, "boss", TokenScope::Links).await;
    let upload = token(&db.pool, "boss", TokenScope::Upload).await;
    let mine = sharex(&app, &upload, &[], "mine.png", "image/png", PNG).await;
    assert_eq!(mine.status, StatusCode::CREATED);
    let code: String = sqlx::query_scalar(r#"select "code" from "uploads""#).fetch_one(&db.pool).await.unwrap();

    let nil = Uuid::nil();
    let gets = [
        "/api/me".to_string(),
        "/api/shortlinks".into(),
        "/api/uploads".into(),
        "/api/folders".into(),
        "/api/duplicates".into(),
        "/api/client-settings?app=modlight".into(),
        "/api/theme".into(),
        "/api/strip-metadata".into(),
        "/api/encryption".into(),
        "/api/downloads".into(),
        "/api/admin/disk".into(),
    ];
    let json_type = ("content-type", "application/json");
    for method in ["x-api-key", "authorization"] {
        let value = if method == "x-api-key" { links.clone() } else { format!("Bearer {links}") };
        for uri in &gets {
            let req = Request::get(uri).header("host", "host.example.com").header(method, &value);
            let res = call(&app, req.body(Body::empty()).unwrap()).await;
            assert_eq!(res.status, StatusCode::FORBIDDEN, "GET {uri}: {}", res.text());
            assert!(!res.text().contains("boss@example.test"), "{uri}");
        }
        for (verb, uri) in [
            ("PATCH", "/api/uploads".to_string()),
            ("DELETE", "/api/uploads".into()),
            ("POST", "/api/uploads/check".into()),
            ("POST", "/api/duplicates".into()),
            ("POST", "/api/folders".into()),
            ("PATCH", "/api/folders".into()),
            ("DELETE", "/api/folders".into()),
            ("PUT", "/api/client-settings?app=modlight".into()),
            ("PUT", "/api/theme".into()),
            ("PUT", "/api/strip-metadata".into()),
            ("POST", "/api/encryption/unlock".into()),
            ("POST", "/api/releases/app".into()),
            ("POST", "/api/downloads/upload".into()),
            ("DELETE", format!("/api/downloads/{}", nil.simple())),
        ] {
            let req =
                Request::builder().method(verb).uri(&uri).header("host", "host.example.com").header(method, &value);
            let res = call(&app, req.header(json_type.0, json_type.1).body(Body::from("{}")).unwrap()).await;
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{verb} {uri}: {}", res.text());
        }
        // tus, the resumable upload.
        let req = Request::post("/api/files")
            .header("host", "host.example.com")
            .header(method, &value)
            .header("tus-resumable", "1.0.0")
            .header("upload-length", "10");
        let res = call(&app, req.body(Body::empty()).unwrap()).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "tus: {}", res.text());
    }
    // Link info answers strangers too; a links token is one more stranger (a
    // restricted file's owner is told more).
    sqlx::query(r#"update "uploads" set "max_views" = 1000000"#).execute(&db.pool).await.unwrap();
    let info = |key: Option<String>| {
        let mut req = Request::get(format!("/api/link-info?url=https%3A%2F%2Fhost.example.com%2Fboss%2F{code}.png"))
            .header("host", "host.example.com");
        if let Some(key) = key {
            req = req.header("x-api-key", key);
        }
        let app = app.clone();
        async move { call(&app, req.body(Body::empty()).unwrap()).await }
    };
    let (stranger, with_links) = (info(None).await, info(Some(links.clone())).await);
    assert_eq!((with_links.status, with_links.json()), (stranger.status, stranger.json()));
    let reader = token(&db.pool, "boss", TokenScope::Read).await;
    assert_ne!(info(Some(reader)).await.json(), stranger.json());
    // As the delete token of a deletion link: the file stays.
    let res = call(
        &app,
        Request::post(format!("/boss/{code}/delete/{links}"))
            .header("host", "host.example.com")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(res.status.is_client_error(), "{}", res.status);
    let left: i64 = sqlx::query_scalar(r#"select count(*) from "uploads" where "deleted_at" is null"#)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, 1);
    // And it still makes short links.
    assert_eq!(shorten(&app, &links, "https://example.com").await.status, StatusCode::CREATED);
    db.drop().await;
}

/// Migration 0018 on a database with tokens: every token keeps its scope and
/// its powers, `links` is admitted, anything else still is not.
#[tokio::test]
async fn migration_0018_changes_no_stored_token() {
    let db = db_or_skip!(false);
    let files = modlight_server::db::migrate::read_migration_files(&Paths::crate_dir().migrations).unwrap();
    let before: Vec<_> = files.iter().take_while(|f| f.tag != "0018_links_token_scope").cloned().collect();
    assert_eq!(before.len() + 1, files.len());
    modlight_server::db::migrate::migrate(&db.pool, &before).await.unwrap();
    user(&db.pool, "old", "user").await;
    let insert = |scope: &'static str| {
        sqlx::query(
            r#"insert into "api_tokens" ("user_id", "name", "token_hash", "preview", "scope")
               values ('old', $1, md5($1), 'p', $1)"#,
        )
        .bind(scope)
        .execute(&db.pool)
    };
    for scope in ["upload", "read", "write", "full"] {
        insert(scope).await.unwrap();
    }
    assert!(insert("links").await.is_err(), "the old check refuses it");
    let rows = || async {
        sqlx::query_as::<_, (Uuid, String, String, String, bool)>(
            r#"select "id", "name", "token_hash", "scope", "revoked_at" is null from "api_tokens" order by "name""#,
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    let stored = rows().await;
    let report = modlight_server::db::migrate::migrate(&db.pool, &files).await.unwrap();
    assert_eq!(report.applied, ["0018_links_token_scope"]);
    assert_eq!(rows().await, stored);
    insert("links").await.unwrap();
    for junk in ["", "Links", "admin", "link"] {
        assert!(insert(junk).await.is_err(), "{junk:?}");
    }
    let nothing = modlight_server::db::migrate::migrate(&db.pool, &files).await.unwrap();
    assert!(nothing.applied.is_empty());
    db.drop().await;
}

async fn stored_as(db: &PgPool, code: &str) -> String {
    sqlx::query_scalar(r#"select "storage_key" from "uploads" where "code" = $1"#)
        .bind(code)
        .fetch_one(db)
        .await
        .unwrap()
}

/// A file whose link was renamed keeps its object when a new upload takes the
/// name it gave away. The new upload was stored under the same key, so the
/// first file's bytes were replaced, and deleting either removed both.
#[tokio::test]
async fn a_code_given_away_does_not_give_the_file_away() {
    let t = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = app_on(&t, root.path());
    user(&t.pool, "u1", "user").await;
    let key = token(&t.pool, "u1", TokenScope::Upload).await;
    let first = sharex(&app, &key, &[("code", "raport")], "a.txt", "text/plain", b"the first").await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    sqlx::query(r#"update "uploads" set "code" = 'moved' where "code" = 'raport'"#).execute(&t.pool).await.unwrap();
    let second = sharex(&app, &key, &[("code", "raport")], "a.txt", "text/plain", b"the second").await;
    assert_eq!(second.status, StatusCode::CREATED, "{}", second.text());
    let read = |key: String| std::fs::read(root.path().join("storage").join(key)).unwrap();
    assert_eq!(read(stored_as(&t.pool, "moved").await), b"the first");
    assert_eq!(read(stored_as(&t.pool, "raport").await), b"the second");
    t.drop().await;
}

/// Until `n` inserts of this database wait for a lock.
async fn waiting(db: &PgPool, n: i64) {
    for _ in 0..400 {
        let now: i64 = sqlx::query_scalar(
            "select count(*) from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'",
        )
        .fetch_one(db)
        .await
        .unwrap();
        if now >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the uploads never reached their insert");
}

/// Two uploads of one name at once: a chosen code goes to one of them and the
/// other is refused; generated ones both land. The loser's cleanup used to
/// delete the object it shared with the winner.
#[tokio::test]
async fn two_uploads_of_one_name_at_once_lose_nothing() {
    let t = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = Arc::new(app_on(&t, root.path()));
    user(&t.pool, "u1", "user").await;
    sqlx::query(r#"update "user" set "naming_scheme" = 'filename'"#).execute(&t.pool).await.unwrap();
    let key = token(&t.pool, "u1", TokenScope::Upload).await;
    let send = |code: Option<&'static str>, data: &'static [u8]| {
        let (app, key) = (app.clone(), key.clone());
        tokio::spawn(async move {
            let args: Vec<(&str, &str)> = code.map(|c| ("code", c)).into_iter().collect();
            sharex(&app, &key, &args, "raport.txt", "text/plain", data).await
        })
    };
    let read = |key: String| std::fs::read(root.path().join("storage").join(key));

    let mut hold = t.pool.begin().await.unwrap();
    sqlx::query(r#"lock table "uploads" in share mode"#).execute(&mut *hold).await.unwrap();
    let sends = vec![send(Some("same"), b"one"), send(Some("same"), b"two")];
    waiting(&t.pool, 2).await;
    hold.rollback().await.unwrap();
    let mut statuses = Vec::new();
    for s in sends {
        statuses.push(s.await.unwrap().status.as_u16());
    }
    statuses.sort_unstable();
    assert_eq!(statuses, vec![201, 409]);
    assert!(read(stored_as(&t.pool, "same").await).is_ok(), "the winner's file is there");

    let mut hold = t.pool.begin().await.unwrap();
    sqlx::query(r#"lock table "uploads" in share mode"#).execute(&mut *hold).await.unwrap();
    let sends = vec![send(None, b"three"), send(None, b"four")];
    waiting(&t.pool, 2).await;
    hold.rollback().await.unwrap();
    for s in sends {
        let answer = s.await.unwrap();
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    }
    let keys: Vec<String> = sqlx::query_scalar(
        r#"select "storage_key" from "uploads" where "filename" = 'raport.txt' and "code" <> 'same'"#,
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let mut bytes: Vec<Vec<u8>> = keys.into_iter().map(|k| read(k).unwrap()).collect();
    bytes.sort();
    assert_eq!(bytes, vec![b"four".to_vec(), b"three".to_vec()]);
    t.drop().await;
}

/// A client that hangs up once its file has arrived: the upload finishes on its
/// own. Dropped with the request, it left its quota reserved for good and an
/// object no row named.
#[tokio::test]
async fn a_client_that_hangs_up_during_the_finish_leaves_the_books_right() {
    let t = db_or_skip!(true);
    let root = tempfile::tempdir().unwrap();
    let app = Arc::new(app_on(&t, root.path()));
    user(&t.pool, "u1", "user").await;
    let key = token(&t.pool, "u1", TokenScope::Upload).await;
    let mut hold = t.pool.begin().await.unwrap();
    sqlx::query(r#"lock table "uploads" in share mode"#).execute(&mut *hold).await.unwrap();
    let request = tokio::spawn(async move { sharex(&app, &key, &[], "a.txt", "text/plain", b"12345").await });
    waiting(&t.pool, 1).await;
    request.abort();
    let _ = request.await;
    hold.rollback().await.unwrap();
    let mut rows: Vec<String> = Vec::new();
    for _ in 0..200 {
        rows = sqlx::query_scalar(r#"select "storage_key" from "uploads""#).fetch_all(&t.pool).await.unwrap();
        if !rows.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(rows.len(), 1, "the upload finished");
    assert!(root.path().join("storage").join(&rows[0]).is_file());
    let used: i64 = sqlx::query_scalar(r#"select "used_quota" from "user""#).fetch_one(&t.pool).await.unwrap();
    assert_eq!(used, 5);
    t.drop().await;
}
