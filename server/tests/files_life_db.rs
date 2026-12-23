//! What becomes of a file between the moment it arrives and the moment it is gone, against a
//! real PostgreSQL and a storage that can be told to fail or to be slow: downloads carried on
//! after the file was replaced, links that were withdrawn, a trash emptied while something is
//! taken out of it, a storage that does not answer. Each test tells the fault it is for.
//!
//! Runs only when `MODLIGHT_TEST_DATABASE_URL` names a server where the user may create
//! databases (see tests/db_compat.rs).

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use common::{Answer, call};
use futures_util::future::BoxFuture;
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::media::actions::restore_media;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use modlight_server::storage::s3::{S3Config, S3Driver};
use modlight_server::storage::{ByteRange, ByteStream, LocalDriver, StatResult, Storage, StorageDriver};
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

const SECRET: &str = "files-life-test-secret-0123456789abcdef";
const HOST: &str = "127.0.0.1:8421";

/// A storage folder that can refuse a delete, as a bucket does while it is in trouble, or
/// hold every delete (every read of a whole file, every new file) back until the test lets
/// it go.
struct Moody {
    inner: LocalDriver,
    refuses: AtomicBool,
    holds: AtomicBool,
    holds_reads: AtomicBool,
    holds_new: AtomicBool,
    /// Requests that arrived while it was holding.
    waiting: AtomicUsize,
}

impl Moody {
    fn new(root: &Path) -> Moody {
        Moody {
            inner: LocalDriver::new(root.to_str().unwrap()),
            refuses: AtomicBool::new(false),
            holds: AtomicBool::new(false),
            holds_reads: AtomicBool::new(false),
            holds_new: AtomicBool::new(false),
            waiting: AtomicUsize::new(0),
        }
    }

    async fn wait_while(&self, held: &AtomicBool) {
        if held.load(Ordering::SeqCst) {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            while held.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    /// Until somebody is held back.
    async fn somebody_waits(&self) {
        for _ in 0..2000 {
            if self.waiting.load(Ordering::SeqCst) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("nobody asked the storage");
    }
}

impl StorageDriver for Moody {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn write<'a>(&'a self, path: &'a str, body: ByteStream) -> BoxFuture<'a, anyhow::Result<()>> {
        self.inner.write(path, body)
    }
    fn ingest_local_file<'a>(&'a self, from: &'a Path, path: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.wait_while(&self.holds_new).await;
            self.inner.ingest_local_file(from, path).await
        })
    }
    fn read_stream<'a>(&'a self, path: &'a str, range: Option<ByteRange>) -> BoxFuture<'a, anyhow::Result<ByteStream>> {
        self.inner.read_stream(path, range)
    }
    fn read_buffer<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<Bytes>> {
        Box::pin(async move {
            let bytes = self.inner.read_buffer(path).await;
            self.wait_while(&self.holds_reads).await;
            bytes
        })
    }
    fn stat<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<Option<StatResult>>> {
        self.inner.stat(path)
    }
    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            if self.refuses.load(Ordering::SeqCst) {
                anyhow::bail!("SlowDown: Please reduce your request rate.");
            }
            self.wait_while(&self.holds).await;
            self.inner.delete(path).await
        })
    }
    fn delete_prefix<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        self.inner.delete_prefix(prefix)
    }
    fn local_path(&self, path: &str) -> anyhow::Result<Option<PathBuf>> {
        self.inner.local_path(path)
    }
}

struct World {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
    state: AppState,
    app: App,
    storage: Arc<Moody>,
    dir: tempfile::TempDir,
}

impl World {
    async fn new() -> Option<World> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_life_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(6)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        modlight_server::db::migrate::run(&pool, &Paths::crate_dir().migrations, false).await.expect("migrate");

        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
        for name in ["storage", "tmp", "tus"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        let vars: HashMap<String, String> = [
            ("APP_URL", "http://127.0.0.1:8421".to_string()),
            ("AUTH_SECRET", SECRET.to_string()),
            ("STORAGE_DRIVER", "local".to_string()),
            ("STORAGE_LOCAL_PATH", at("storage")),
            ("UPLOAD_TMP_PATH", at("tmp")),
            ("TUS_TMP_PATH", at("tus")),
            ("SKIP_ENV_VALIDATION", "1".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let config = Config::from_env_map(&vars).expect("config");
        let mut state = AppState::new(config, Paths::crate_dir(), pool.clone()).expect("state");
        let storage = Arc::new(Moody::new(&dir.path().join("storage")));
        state.storage = Storage::with_driver(storage.clone());
        let app = App::new(state.clone());
        Some(World { admin, name, pool, state, app, storage, dir })
    }

    async fn drop(self) {
        self.pool.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name))
                .execute(&mut conn)
                .await;
        }
    }

    /// An account (its tag is its id), signed in: the cookie its browser sends.
    async fn user(&self, id: &str) -> String {
        sqlx::query(
            r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "theme")
               values ($1, $1, $1 || '@example.test', true, now(), now(), $1, 'user', 'modern')"#,
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .unwrap();
        let token = format!("tok{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"insert into "session" ("id", "token", "user_id", "expires_at", "created_at", "updated_at")
               values ($1, $2, $3, (now() at time zone 'utc') + interval '7 days', now() at time zone 'utc', now() at time zone 'utc')"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&token)
        .bind(id)
        .execute(&self.pool)
        .await
        .unwrap();
        format!("better-auth.session_token={}", modlight_server::auth::cookies::sign_cookie_value(&token, SECRET))
    }

    /// An upload with its bytes in the storage, counted in the owner's quota.
    async fn file(&self, owner: &str, code: &str, filename: &str, mime: &str, bytes: &[u8]) -> Uuid {
        let ext = filename.rsplit_once('.').map_or("", |(_, e)| e);
        let key = format!("{owner}/{code}.{ext}");
        self.put(&key, bytes);
        sqlx::query(r#"update "user" set "used_quota" = "used_quota" + $1 where "id" = $2"#)
            .bind(bytes.len() as i64)
            .bind(owner)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query_scalar(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "delete_token", "checksum", "published")
               values ($1, $2, $3, $4, $5, $6, $7, 'dt-' || $2, $8, true) returning "id""#,
        )
        .bind(owner)
        .bind(code)
        .bind(filename)
        .bind(ext)
        .bind(mime)
        .bind(bytes.len() as i64)
        .bind(&key)
        .bind(modlight_server::file_hash::FileHash::of(bytes))
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    fn at(&self, key: &str) -> PathBuf {
        self.dir.path().join("storage").join(key)
    }

    fn put(&self, key: &str, bytes: &[u8]) {
        std::fs::create_dir_all(self.at(key).parent().unwrap()).unwrap();
        std::fs::write(self.at(key), bytes).unwrap();
    }

    async fn set(&self, id: Uuid, assignments: &str) {
        let sql = format!(r#"update "uploads" set {assignments} where "id" = $1"#);
        sqlx::query(&sql).bind(id).execute(&self.pool).await.unwrap();
    }

    /// The row of a file: its key and whether it is in the trash. None when it is gone.
    async fn row(&self, id: Uuid) -> Option<(String, bool)> {
        sqlx::query_as(r#"select "storage_key", "deleted_at" is not null from "uploads" where "id" = $1"#)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }

    /// Whether the file is all there: a row outside the trash, and its bytes.
    async fn is_whole(&self, id: Uuid) -> bool {
        self.row(id).await.is_some_and(|(key, trashed)| !trashed && self.at(&key).is_file())
    }

    async fn used_quota(&self, user: &str) -> i64 {
        sqlx::query_scalar(r#"select "used_quota" from "user" where "id" = $1"#)
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> Answer {
        let mut req = Request::get(uri).header("host", HOST);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        call(&self.app, req.body(Body::empty()).unwrap()).await
    }

    async fn rpc(&self, cookie: &str, module: &str, export: &str, args: Value) -> Answer {
        let req = Request::post(format!("/_rpc/{module}/{export}"))
            .header("host", HOST)
            .header("origin", format!("http://{HOST}"))
            .header("x-modlight-rpc", "1")
            .header("content-type", "application/json")
            .header("cookie", cookie);
        call(&self.app, req.body(Body::from(args.to_string())).unwrap()).await
    }

    /// What an action answered; panics when it threw.
    async fn act(&self, cookie: &str, module: &str, export: &str, args: Value) -> Value {
        let answer = self.rpc(cookie, module, export, args).await.json();
        assert!(answer.get("ok").is_some(), "{module}.{export} threw: {answer}");
        answer["ok"].clone()
    }
}

// ── Serving: a file that was replaced, withdrawn, or cannot be read ─────────

/// A download that broke off and is carried on after the file was replaced ("Replace this
/// file", "Repair this video"): the browser asks for the rest of the version it has half of
/// (`If-Range` with the ETag it was given). The rest of the NEW file came, and the two halves
/// made a file that was neither: damaged, with nothing to say so.
#[tokio::test]
async fn a_download_carried_on_after_a_replacement_starts_over() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    let (old, new) = (vec![b'o'; 4000], vec![b'n'; 9000]);
    let id = w.file("ana", "shot", "shot.png", "image/png", &old).await;
    let first = w.get("/ana/shot/download", &[("range", "bytes=0-1999")]).await;
    assert_eq!(first.status, StatusCode::PARTIAL_CONTENT);
    let etag = first.header("etag").expect("a validator to come back with");

    // The same version: the rest of it.
    let rest = w.get("/ana/shot/download", &[("range", "bytes=2000-"), ("if-range", &etag)]).await;
    assert_eq!(rest.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!([&first.body[..], &rest.body[..]].concat(), old);

    w.put("ana/shot.0a1b2c.png", &new);
    let sum = modlight_server::file_hash::FileHash::of(&new);
    let replaced = format!(
        r#""storage_key" = 'ana/shot.0a1b2c.png', "size" = 9000, "checksum" = '{sum}', "converted_at" = now()"#
    );
    w.set(id, &replaced).await;
    for path in ["/ana/shot/download", "/ana/shot/raw.png"] {
        let rest = w.get(path, &[("range", "bytes=2000-"), ("if-range", &etag)]).await;
        assert_eq!(rest.status, StatusCode::OK, "{path}: the rest of another file");
        assert_eq!(&rest.body[..], &new[..], "{path}");
        // A date says nothing about which version it was: this server sends none.
        let dated = [("range", "bytes=2000-"), ("if-range", "Wed, 23 Dec 2026 10:00:00 GMT")];
        assert_eq!(w.get(path, &dated).await.status, StatusCode::OK, "{path}");
    }
    // A plain range (a player that seeks) is one, as ever.
    let seek = w.get("/ana/shot/raw.png", &[("range", "bytes=2000-2009")]).await;
    assert_eq!((seek.status, seek.body.len()), (StatusCode::PARTIAL_CONTENT, 10));
    w.drop().await;
}

/// A private file, or one behind a password or a limit, came without a validator: a browser
/// cannot carry on such a download, it starts it over.
#[tokio::test]
async fn a_private_download_can_be_carried_on() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let id = w.file("ana", "film", "film.mp4", "video/mp4", &[7u8; 3000]).await;
    w.set(id, r#""published" = false"#).await;
    let first = w.get("/ana/film/download", &[("range", "bytes=0-999"), ("cookie", &ana)]).await;
    assert_eq!(first.header("cache-control").as_deref(), Some("private, no-store"));
    let etag = first.header("etag").expect("a validator to come back with");
    let rest = w.get("/ana/film/download", &[("range", "bytes=1000-"), ("if-range", &etag), ("cookie", &ana)]).await;
    assert_eq!((rest.status, rest.body.len()), (StatusCode::PARTIAL_CONTENT, 2000));
    w.drop().await;
}

/// Hiding a file, deleting it, giving it a password or an end: "The link stops working." Every
/// public file, and every picture made of it, went out as `public, max-age=31536000,
/// immutable`: a cache in front of the server (Cloudflare keeps pictures, films and archives
/// by their ending) handed it to strangers for up to a year after that, and so did a browser
/// that had seen it; a replaced file stayed the old one there. A cache may keep a file for
/// five minutes now and then has to ask, and the answer to "the same as I have?" is short.
#[tokio::test]
async fn a_withdrawn_file_does_not_live_on_in_caches() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let png = std::fs::read(Paths::crate_dir().public.join("apple-icon.png")).unwrap();
    let id = w.file("ana", "pic", "pic.png", "image/png", &png).await;
    for path in ["/ana/pic/raw.png", "/ana/pic/raw?w=64&h=64", "/ana/pic/download"] {
        let a = w.get(path, &[]).await;
        assert_eq!(a.status, StatusCode::OK, "{path}");
        let policy = a.header("cache-control").unwrap();
        let age: u64 = policy.split("max-age=").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!(age <= 300 && policy.contains("must-revalidate"), "{path}: {policy}");

        // Asked again, nothing is sent (or rendered) twice.
        let etag = a.header("etag").expect("a validator");
        for known in [etag.clone(), format!("W/{etag}"), format!("\"other\", {etag}")] {
            let again = w.get(path, &[("if-none-match", &known)]).await;
            assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0), "{path} {known}");
            assert_eq!(again.header("etag"), Some(etag.clone()));
            assert_eq!(again.header("cache-control"), Some(policy.clone()));
        }
        assert_eq!(w.get(path, &[("if-none-match", "\"other\"")]).await.status, StatusCode::OK, "{path}");
    }
    let etag = w.get("/ana/pic/raw.png", &[]).await.header("etag").unwrap();
    w.act(&ana, "uploads", "togglePublish", json!([id])).await;
    for path in ["/ana/pic/raw.png", "/ana/pic/raw?w=64&h=64", "/ana/pic/download"] {
        assert_eq!(w.get(path, &[("if-none-match", &etag)]).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    w.drop().await;
}

/// A bucket that does not answer for a moment is not a bucket without the file: every link of
/// the server said "Not found" (404), which search engines and caches take at its word, and
/// /api/health that all was well.
#[tokio::test]
async fn a_storage_that_does_not_answer_is_not_a_missing_file() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    w.file("ana", "pic", "pic.png", "image/png", b"\x89PNG\r\n\x1a\nnot much").await;
    let mut state = w.state.clone();
    state.storage = Storage::with_driver(Arc::new(S3Driver::new(S3Config {
        // Nothing listens there.
        endpoint: Some("http://127.0.0.1:1".into()),
        region: "auto".into(),
        bucket: "b".into(),
        access_key_id: "a".into(),
        secret_access_key: "s".into(),
        force_path_style: true,
        prefix: None,
    })));
    let app = App::new(state);
    let a = common::get(&app, "/ana/pic/raw.png").await;
    assert_eq!(a.status, StatusCode::SERVICE_UNAVAILABLE, "{}", a.text());
    assert_eq!(a.header("cache-control").as_deref(), Some("no-store"));
    assert!(a.header("retry-after").is_some());
    let health = common::get(&app, "/api/health").await;
    assert_eq!(health.status, StatusCode::SERVICE_UNAVAILABLE, "{}", health.text());
    // One that is really not there still is not.
    std::fs::remove_file(w.at("ana/pic.png")).unwrap();
    assert_eq!(w.get("/ana/pic/raw.png", &[]).await.status, StatusCode::NOT_FOUND);
    w.drop().await;
}

// ── Conversion: "Replace this file" ─────────────────────────────────────────

fn ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .status()
        .is_ok_and(|s| s.success())
}

/// The codecs of the streams of a file, in order.
fn streams(path: &Path) -> Vec<String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0", path.to_str().unwrap()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim_end_matches(',').to_string()).collect()
}

/// A recording of two seconds with these sound tracks.
fn recording(dir: &Path, sound: &[&str]) -> Vec<u8> {
    let path = dir.join("recording.mkv");
    let codecs: Vec<String> = (0..sound.len()).map(|i| format!("-c:a:{i}")).collect();
    let maps: Vec<String> = (0..sound.len()).map(|i| format!("{}:a", i + 1)).collect();
    let mut args = vec!["-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=2"];
    for _ in sound {
        args.extend(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"]);
    }
    args.extend(["-map", "0:v"]);
    for map in &maps {
        args.extend(["-map", map]);
    }
    args.extend(["-c:v", "mpeg4", "-pix_fmt", "yuv420p"]);
    for (codec, name) in codecs.iter().zip(sound) {
        args.extend([codec.as_str(), name]);
    }
    args.push(path.to_str().unwrap());
    assert!(ffmpeg(&args), "ffmpeg could not make the recording");
    std::fs::read(path).unwrap()
}

/// "MP4: same picture and sound, no re-encoding". A recording with the sound of the computer
/// on one track and the microphone on another (OBS, NVIDIA and AMD write them) came out with
/// the first alone, and "Replace this file" had thrown the original away: the voice was gone
/// for good, and nothing said so.
#[tokio::test]
async fn a_replaced_recording_keeps_every_sound_track() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    if !modlight_server::media::ffmpeg::ffmpeg_available().await {
        return eprintln!("no ffmpeg; skipped");
    }
    let ana = w.user("ana").await;
    let film = recording(w.dir.path(), &["aac", "aac"]);
    let id = w.file("ana", "obs", "obs.mkv", "video/x-matroska", &film).await;
    let done = w.act(&ana, "convert", "convertUpload", json!([id, "mp4", "replace"])).await;
    assert_eq!(done["status"], "converted", "{done}");
    let (key, _) = w.row(id).await.unwrap();
    assert_eq!(streams(&w.at(&key)), ["mpeg4", "aac", "aac"]);
    w.drop().await;
}

/// Sound the new format has no room for was left out, and in "Replace" the only copy of it
/// went with the original; the sentence about it came afterwards. Now such a file is not
/// replaced. A copy beside the original can still be had, and says what it lacks.
#[tokio::test]
async fn a_recording_is_not_replaced_by_one_without_its_sound() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    if !modlight_server::media::ffmpeg::ffmpeg_available().await {
        return eprintln!("no ffmpeg; skipped");
    }
    let ana = w.user("ana").await;
    for (code, sound) in [("one", &["flac"][..]), ("two", &["aac", "flac"][..])] {
        let film = recording(w.dir.path(), sound);
        let id = w.file("ana", code, &format!("{code}.mkv"), "video/x-matroska", &film).await;
        let before = w.row(id).await;
        let refused = w.act(&ana, "convert", "convertUpload", json!([id, "mp4", "replace"])).await;
        assert_eq!((&refused["status"], &refused["reason"]), (&json!("failed"), &json!("sound")), "{refused}");
        assert_eq!(w.row(id).await, before);
        assert_eq!(std::fs::read(w.at(&before.unwrap().0)).unwrap(), film);
        let copy = w.act(&ana, "convert", "convertUpload", json!([id, "mp4", "copy"])).await;
        assert_eq!((&copy["status"], &copy["note"]), (&json!("created"), &json!("audio-dropped")), "{copy}");
    }
    w.drop().await;
}

/// "MKV: same picture and sound, no re-encoding", of an upright recording of a phone. Its
/// picture lies on its side in the file, with a matrix that turns it; the ffmpeg of the
/// server's image (5.1) writes none into an MKV, and the original was gone. (A newer ffmpeg
/// does write it: there, the old code only failed to refuse.)
#[tokio::test]
async fn an_upright_recording_is_not_laid_on_its_side() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    if !modlight_server::media::ffmpeg::ffmpeg_available().await {
        return eprintln!("no ffmpeg; skipped");
    }
    let ana = w.user("ana").await;
    let (lying, phone) = (w.dir.path().join("lying.mp4"), w.dir.path().join("phone.mp4"));
    let (lying, phone) = (lying.to_str().unwrap(), phone.to_str().unwrap());
    let pattern = "testsrc=size=64x48:rate=10:duration=1";
    assert!(ffmpeg(&["-f", "lavfi", "-i", pattern, "-c:v", "mpeg4", "-pix_fmt", "yuv420p", lying]));
    // The option is ffmpeg 6's; before that a tag did it.
    assert!(
        ffmpeg(&["-display_rotation:v:0", "270", "-i", lying, "-c", "copy", phone])
            || ffmpeg(&["-i", lying, "-c", "copy", "-metadata:s:v:0", "rotate=90", phone])
    );
    let film = std::fs::read(phone).unwrap();
    let id = w.file("ana", "tel", "tel.mp4", "video/mp4", &film).await;
    let before = w.row(id).await;
    for mode in ["replace", "copy"] {
        let refused = w.act(&ana, "convert", "convertUpload", json!([id, "mkv", mode])).await;
        assert_eq!((&refused["status"], &refused["reason"]), (&json!("failed"), &json!("rotation")), "{refused}");
    }
    let asked = w.get("/ana/tel/convert?to=mkv&check=1", &[("cookie", &ana)]).await;
    assert_eq!((asked.status.as_u16(), asked.header("x-convert-refused").as_deref()), (409, Some("rotation")));
    assert_eq!(w.row(id).await, before);

    // MOV has room for the matrix, and the row says how high and how wide it is shown.
    let done = w.act(&ana, "convert", "convertUpload", json!([id, "mov", "replace"])).await;
    assert_eq!(done["status"], "converted", "{done}");
    let size: (Option<i32>, Option<i32>) = sqlx::query_as(r#"select "width", "height" from "uploads" where "id" = $1"#)
        .bind(id)
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert_eq!(size, (Some(48), Some(64)));
    w.drop().await;
}

// ── The trash ───────────────────────────────────────────────────────────────

/// "Empty trash" deleted the objects of up to two hundred files first and their rows after
/// that, whatever had become of them: a file taken out of the trash meanwhile (another
/// window, the app) was "restored" and gone. As the sweep in the background had it
/// (`maintenance::trash::purge_one`): what is deleted is claimed first.
#[tokio::test]
async fn a_file_restored_while_the_trash_is_emptied_is_kept_or_said_to_be_gone() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let mut ids = Vec::new();
    for i in 0..40 {
        let id = w.file("ana", &format!("f{i}"), &format!("f{i}.txt"), "text/plain", b"0123456789").await;
        w.set(id, &format!(r#""deleted_at" = now() - interval '{} minutes'"#, 60 - i)).await;
        ids.push(id);
    }
    w.storage.holds.store(true, Ordering::SeqCst);
    let emptied = async { w.act(&ana, "uploads", "emptyTrash", json!([])).await };
    let restored = async {
        w.storage.somebody_waits().await;
        // One whose turn has come, and one that is still to be deleted.
        let release = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            w.storage.holds.store(false, Ordering::SeqCst);
        };
        let (first, last, ()) = tokio::join!(restore_media(&w.pool, ids[0]), restore_media(&w.pool, ids[39]), release);
        (first.unwrap(), last.unwrap())
    };
    let (emptied, (first, last)) = tokio::join!(emptied, restored);
    assert_eq!(w.is_whole(ids[0]).await, first, "said to be restored: {first}");
    assert_eq!(w.is_whole(ids[39]).await, last, "said to be restored: {last}");
    assert!(last, "it was not deleted yet");
    let kept = i64::from(first) + i64::from(last);
    assert_eq!(emptied["deleted"], json!(40 - kept), "{emptied}");
    assert_eq!(emptied["bytes"], json!((40 - kept) * 10));
    assert_eq!(w.used_quota("ana").await, kept * 10);
    w.drop().await;
}

/// "Delete forever" while the storage refuses (a bucket in trouble, a key that may write but
/// not delete): the row and its share of the quota went, the file stayed where it is, for
/// ever, on somebody's bill, and nothing in the panel knew of it any more. The file stays in
/// the trash now, and whoever asked is told.
#[tokio::test]
async fn a_file_the_storage_would_not_delete_is_not_forgotten() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let mut ids = Vec::new();
    for code in ["one", "two", "six"] {
        let id = w.file("ana", code, &format!("{code}.txt"), "text/plain", b"0123456789").await;
        w.set(id, r#""deleted_at" = now()"#).await;
        ids.push(id);
    }
    w.set(ids[2], r#""deleted_at" = null"#).await;
    w.storage.refuses.store(true, Ordering::SeqCst);

    let answer = w.rpc(&ana, "uploads", "deleteUploadForever", json!([ids[0]])).await.json();
    assert!(answer.get("ok").is_none(), "{answer}");
    let api = |list: Value| {
        let req = Request::delete("/api/uploads").header("host", HOST).header("content-type", "application/json");
        let body = json!({ "ids": list, "mode": "permanent" }).to_string();
        call(&w.app, req.header("cookie", &ana).body(Body::from(body)).unwrap())
    };
    let answer = api(json!([ids[0], ids[1]])).await;
    assert_eq!(answer.json()["affected"], json!(0), "{}", answer.text());
    let link = Request::post("/ana/six/delete/dt-six").header("host", HOST).body(Body::empty()).unwrap();
    let link = call(&w.app, link).await;
    assert!(!link.text().contains("has been deleted"), "{}", link.text());

    for id in &ids {
        let (key, _) = w.row(*id).await.expect("the file was forgotten");
        assert!(w.at(&key).is_file());
    }
    assert_eq!(w.used_quota("ana").await, 30);

    // And once it does as it is told, they go.
    w.storage.refuses.store(false, Ordering::SeqCst);
    w.act(&ana, "uploads", "deleteUploadForever", json!([ids[0]])).await;
    assert_eq!(api(json!([ids[1], ids[2]])).await.json()["affected"], json!(2));
    assert_eq!(w.used_quota("ana").await, 0);
    assert!(!w.at("ana/one.txt").exists() && !w.at("ana/six.txt").exists());
    w.drop().await;
}

// ── Names ───────────────────────────────────────────────────────────────────

/// A file was called for good what it was called when it was sent. Its links do not change
/// with the name, and neither does its type; whoever has the file already is told the name of
/// now with the 304, or a second download of the same bytes had the old one.
#[tokio::test]
async fn a_file_gets_another_name() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let (ana, ben) = (w.user("ana").await, w.user("ben").await);
    let id = w.file("ana", "shot", "image.png", "image/png", b"0123456789").await;
    let other = w.file("ana", "second", "image.png", "image/png", b"9876543210").await;
    let disposition = |answer: &Answer| answer.header("content-disposition").unwrap_or_default().to_string();

    let before = w.get("/ana/shot/download", &[]).await;
    assert_eq!(disposition(&before), "attachment; filename*=UTF-8''image.png");
    let etag = before.header("etag").unwrap().to_string();

    let answer = w.act(&ana, "library", "renameFile", json!([id, " Żaglówka 12.05 "])).await;
    assert_eq!(answer, json!({ "ok": true, "filename": "Żaglówka 12.05.png" }));
    let after = "attachment; filename*=UTF-8''%C5%BBagl%C3%B3wka%2012.05.png";
    let again = w.get("/ana/shot/download", &[("if-none-match", &etag)]).await;
    assert_eq!((again.status, disposition(&again).as_str()), (StatusCode::NOT_MODIFIED, after));
    let whole = w.get("/ana/shot.png/download", &[]).await;
    assert_eq!((disposition(&whole).as_str(), whole.text().as_str()), (after, "0123456789"));
    assert!(w.get("/ana/shot", &[]).await.text().contains("Żaglówka 12.05.png"));

    // Somebody else's: as if it were not there. And what is no name is said to be none.
    for (cookie, name, error) in
        [(&ben, "moje", "not-found"), (&ana, " ", "invalid-name"), (&ana, "a/b", "invalid-name")]
    {
        let answer = w.act(cookie, "library", "renameFile", json!([id, name])).await;
        assert_eq!(answer, json!({ "ok": false, "error": error }));
    }

    // The same for an application, which gets the row as it is now.
    let patch = |cookie: &str, body: Value| {
        let req = Request::patch("/api/uploads").header("host", HOST).header("content-type", "application/json");
        call(&w.app, req.header("cookie", cookie).body(Body::from(body.to_string())).unwrap())
    };
    let answer = patch(&ana, json!({ "ids": [id], "filename": "Mapa" })).await;
    assert_eq!(answer.json()["items"][0]["filename"], "Mapa.png");
    assert_eq!(answer.json()["items"][0]["code"], "shot");
    let answer = patch(&ana, json!({ "ids": [id, other], "filename": "Mapa" })).await;
    assert_eq!(
        (answer.status, answer.json()["reason"].clone()),
        (StatusCode::BAD_REQUEST, json!("filename-single-id"))
    );
    let answer = patch(&ana, json!({ "ids": [id], "filename": "a\\b" })).await;
    assert_eq!((answer.status, answer.json()["reason"].clone()), (StatusCode::BAD_REQUEST, json!("invalid-name")));
    assert_eq!(patch(&ana, json!({ "ids": [id], "filename": 7 })).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(patch(&ben, json!({ "ids": [id], "filename": "moje" })).await.status, StatusCode::NOT_FOUND);

    // An administrator reaches the file as well, and that is written down.
    sqlx::query(r#"update "user" set "role" = 'admin' where "id" = 'ben'"#).execute(&w.pool).await.unwrap();
    let answer = w.act(&ben, "library", "renameFile", json!([id, "Plan"])).await;
    assert_eq!(answer["filename"], "Plan.png");
    let detail: Value =
        sqlx::query_scalar(r#"select "detail" from "audit_log" where "action" = 'admin.upload.renamed'"#)
            .fetch_one(&w.pool)
            .await
            .unwrap();
    assert_eq!((&detail["from"], &detail["to"]), (&json!("Mapa.png"), &json!("Plan.png")));
    w.drop().await;
}

// ── Duplicates ──────────────────────────────────────────────────────────────

/// "Every set keeps a copy": the page counts copies as they were when it was loaded. With the
/// copy that was to stay deleted since (another window, the app, a phone), the clean-up put
/// the last ones into the trash, with a cheerful word about the space. It changes nothing
/// now, and says the library has changed; a set the owner empties knowingly still goes.
#[tokio::test]
async fn a_clean_up_from_an_old_page_does_not_take_the_last_copy() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let bytes = b"the same picture";
    let sum = modlight_server::file_hash::FileHash::of(bytes);
    let mut ids = Vec::new();
    for code in ["a1", "a2", "a3"] {
        ids.push(w.file("ana", code, &format!("{code}.png"), "image/png", bytes).await);
    }
    let live = async || {
        let sql = r#"select count(*) from "uploads" where "deleted_at" is null"#;
        sqlx::query_scalar::<_, i64>(sql).fetch_one(&w.pool).await.unwrap()
    };
    // The page proposes to keep a1; a1 is deleted elsewhere.
    w.act(&ana, "uploads", "trashUpload", json!([ids[0]])).await;
    let answer = w.act(&ana, "duplicates", "trashDuplicates", json!([[ids[1], ids[2]], []])).await;
    assert_eq!(answer, json!({ "ok": false, "error": "changed" }));
    assert_eq!(live().await, 2);
    // One of the two may go.
    let answer = w.act(&ana, "duplicates", "trashDuplicates", json!([[ids[1]], []])).await;
    assert_eq!((&answer["ok"], &answer["trashed"]), (&json!(true), &json!(1)), "{answer}");
    // Two pages at once, each keeping what the other deletes.
    w.act(&ana, "uploads", "restoreUpload", json!([ids[1]])).await;
    let (one, two) = tokio::join!(
        w.act(&ana, "duplicates", "trashDuplicates", json!([[ids[1]], []])),
        w.act(&ana, "duplicates", "trashDuplicates", json!([[ids[2]], []])),
    );
    assert_eq!(live().await, 1, "{one} {two}");
    // The owner said so, with the warning in front of them.
    let last: Uuid = sqlx::query_scalar(r#"select "id" from "uploads" where "deleted_at" is null"#)
        .fetch_one(&w.pool)
        .await
        .unwrap();
    let answer = w.act(&ana, "duplicates", "trashDuplicates", json!([[last], [sum]])).await;
    assert_eq!(answer["trashed"], json!(1), "{answer}");
    assert_eq!(live().await, 0);
    w.drop().await;
}

/// A file without a checksum gets one from whoever reads it whole (a conversion for a
/// visitor). When it was replaced meanwhile, the new version got the checksum of the old
/// one: from then on it was a "copy" of a file it has nothing in common with, on the page
/// whose button throws copies away.
#[tokio::test]
async fn what_was_read_of_an_old_version_is_not_said_of_the_new_one() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    let png = std::fs::read(Paths::crate_dir().public.join("apple-icon.png")).unwrap();
    let id = w.file("ana", "pic", "pic.png", "image/png", &png).await;
    w.set(id, r#""checksum" = null"#).await;
    w.storage.holds_reads.store(true, Ordering::SeqCst);
    let convert = async { w.get("/ana/pic/convert?to=jpg", &[]).await };
    let replace = async {
        w.storage.somebody_waits().await;
        w.put("ana/pic.0a1b2c.png", b"another picture");
        w.set(id, r#""storage_key" = 'ana/pic.0a1b2c.png', "size" = 15, "checksum" = 'its own'"#).await;
        w.storage.holds_reads.store(false, Ordering::SeqCst);
    };
    let (answer, ()) = tokio::join!(convert, replace);
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    // It is written on the side.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sum: String = sqlx::query_scalar(r#"select "checksum" from "uploads" where "id" = $1"#)
        .bind(id)
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert_eq!(sum, "its own");
    w.drop().await;
}

// ── The library's own numbers ───────────────────────────────────────────────

/// "Documents 1" in the sidebar opened a list of three: pastes are text, so the list had them,
/// while the number counted them as pastes only.
#[tokio::test]
async fn the_number_beside_a_view_is_the_length_of_its_list() {
    use modlight_server::data::uploads::{ListParams, kind_counts, list_uploads};
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    w.file("ana", "doc", "doc.pdf", "application/pdf", b"%PDF-1.4").await;
    w.file("ana", "txt", "txt.txt", "text/plain", b"text").await;
    for code in ["p1", "p2"] {
        let id = w.file("ana", code, &format!("{code}.txt"), "text/plain; charset=utf-8", b"a paste").await;
        w.set(id, r#""kind" = 'paste'"#).await;
    }
    w.file("ana", "bin", "bin.bin", "application/octet-stream", b"\0\x01").await;
    let counts = kind_counts(&w.pool, "ana").await.unwrap();
    for (kind, count) in counts {
        let params = ListParams { user_id: "ana".into(), kind: Some(kind.to_string()), ..Default::default() };
        let list = list_uploads(&w.pool, &params).await.unwrap();
        assert_eq!(list.total, count, "{kind}");
    }
    w.drop().await;
}

// ── A folder as an archive ──────────────────────────────────────────────────

/// `IMG.PNG` and `img.png` are one file on a Mac and on Windows: of two such files in a public
/// folder the archive held both, and unpacked there was one of them. A name longer than 255
/// bytes (some 130 Cyrillic letters) could not be unpacked at all. As the archive of a
/// selection has it.
#[tokio::test]
async fn a_public_folder_unpacks_to_all_its_files_everywhere() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    let folder: Uuid = sqlx::query_scalar(
        r#"insert into "folders" ("owner_id", "name", "slug", "is_public") values ('ana', 'Trip', 'trip', true) returning "id""#,
    )
    .fetch_one(&w.pool)
    .await
    .unwrap();
    let long = format!("{}.png", "ж".repeat(200));
    for (code, name) in [("c1", "IMG.PNG"), ("c2", "img.png"), ("c3", "Zażółć.png"), ("c4", long.as_str())] {
        let id = w.file("ana", code, name, "image/png", code.as_bytes()).await;
        w.set(id, &format!(r#""folder_id" = '{folder}'"#)).await;
    }
    let nfd = w.file("ana", "c5", "Zaz\u{307}o\u{301}łc\u{301}.png", "image/png", b"c5").await;
    w.set(nfd, &format!(r#""folder_id" = '{folder}'"#)).await;

    let zip = w.get("/a/ana/trip/zip", &[]).await;
    assert_eq!(zip.status, StatusCode::OK);
    let names = entry_names(&zip.body);
    assert_eq!(names.len(), 5, "{names:?}");
    let mut seen: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 5, "two files of one name on a Mac: {names:?}");
    assert!(names.iter().all(|n| n.len() <= 255), "{names:?}");
    assert!(!names.iter().any(|n| n.contains('\u{301}')), "one name written two ways: {names:?}");
    w.drop().await;
}

/// The names in the central directory of an archive.
fn entry_names(zip: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = 0;
    while let Some(found) = zip[at..].windows(4).position(|w| w == b"PK\x01\x02") {
        let head = at + found;
        let length = u16::from_le_bytes([zip[head + 28], zip[head + 29]]) as usize;
        names.push(String::from_utf8(zip[head + 46..head + 46 + length].to_vec()).unwrap());
        at = head + 46 + length;
    }
    names
}

// ── Arriving ────────────────────────────────────────────────────────────────

/// An unfinished upload has a day, and that was counted from its beginning: a file that takes
/// longer (300 GB at 20 Mbit/s, or half as much on a computer that sleeps at night) was
/// refused and deleted in the middle, after a day of sending. Now from its last bytes.
#[tokio::test]
async fn an_upload_that_takes_more_than_a_day_is_not_thrown_away() {
    use modlight_server::upload::tus::sweep_tus_uploads;
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let tus = |method: &str, path: &str, more: &[(&str, &str)], body: &'static [u8]| {
        let mut req = Request::builder().method(method).uri(path).header("host", HOST).header("cookie", &ana);
        for (name, value) in [("tus-resumable", "1.0.0")].iter().chain(more) {
            req = req.header(*name, *value);
        }
        call(&w.app, req.body(Body::from(body)).unwrap())
    };
    let chunk = "application/offset+octet-stream";
    let mut paths = Vec::new();
    for _ in 0..2 {
        // "long.txt"
        let new = [("upload-length", "10"), ("upload-metadata", "filename bG9uZy50eHQ=")];
        let made = tus("POST", "/api/files", &new, b"").await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let location = made.header("location").unwrap();
        let path = location[location.find("/api/files").unwrap()..].to_string();
        let first = tus("PATCH", &path, &[("upload-offset", "0"), ("content-type", chunk)], b"01234").await;
        assert_eq!(first.status, StatusCode::NO_CONTENT, "{}", first.text());
        // It was begun the day before yesterday.
        let id = path.rsplit('/').next().unwrap();
        let record = w.dir.path().join("tus").join(format!("{id}.json"));
        let mut upload: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        let begun = chrono::Utc::now() - chrono::Duration::hours(40);
        upload["creation_date"] = json!(begun.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        std::fs::write(&record, upload.to_string()).unwrap();
        paths.push(path);
    }
    // Nothing has come of the other one since.
    let given_up = w.dir.path().join("tus").join(paths[1].rsplit('/').next().unwrap());
    let yesterday = std::time::SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    std::fs::File::open(&given_up).unwrap().set_modified(yesterday).unwrap();
    assert_eq!(tus("HEAD", &paths[1], &[], b"").await.status, StatusCode::GONE);

    assert_eq!(sweep_tus_uploads(&w.state).await.unwrap(), 1);
    assert!(!given_up.exists());
    let at = tus("HEAD", &paths[0], &[], b"").await;
    assert_eq!((at.status, at.header("upload-offset").as_deref()), (StatusCode::OK, Some("5")));
    let rest = tus("PATCH", &paths[0], &[("upload-offset", "5"), ("content-type", chunk)], b"56789").await;
    assert!(rest.status.is_success(), "{} {}", rest.status, rest.text());
    let key: String = sqlx::query_scalar(r#"select "storage_key" from "uploads""#).fetch_one(&w.pool).await.unwrap();
    assert_eq!(std::fs::read(w.at(&key)).unwrap(), b"0123456789");
    w.drop().await;
}

/// An upload that was interrupted is picked up where it stopped when the same file is sent
/// again, into whatever folder: it went to the one it had been begun for, and that may be a
/// public one. The panel names the folder with each request now.
#[tokio::test]
async fn an_upload_picked_up_again_goes_to_the_folder_of_now() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let mut folders = Vec::new();
    for name in ["Party", "Private"] {
        let sql = r#"insert into "folders" ("owner_id", "name", "slug") values ('ana', $1, $1) returning "id""#;
        folders.push(sqlx::query_scalar::<_, Uuid>(sql).bind(name).fetch_one(&w.pool).await.unwrap());
    }
    let (party, private) = (folders[0], folders[1]);
    let send = async |method: &str, path: &str, headers: &[(&str, &str)], body: &'static str| {
        let mut req = Request::builder().method(method).uri(path).header("host", HOST).header("cookie", &ana);
        for (name, value) in [("tus-resumable", "1.0.0")].iter().chain(headers) {
            req = req.header(*name, *value);
        }
        call(&w.app, req.body(Body::from(body)).unwrap()).await
    };
    let meta = format!("filename eC50eHQ=,folderId {}", STANDARD.encode(party.to_string()));
    let begun = async || {
        let made = send("POST", "/api/files", &[("upload-length", "4"), ("upload-metadata", &meta)], "").await;
        let location = made.header("location").unwrap_or_else(|| panic!("{}", made.text()));
        location[location.find("/api/files").unwrap()..].to_string()
    };
    let rest = [("upload-offset", "0"), ("content-type", "application/offset+octet-stream")];
    let landed = async || -> Option<Uuid> {
        sqlx::query_scalar(r#"select "folder_id" from "uploads""#).fetch_one(&w.pool).await.unwrap()
    };
    for (now, lands) in [
        (Some(private.to_string()), Some(private)),
        (Some("root".to_string()), None),
        // The account's default, which this one has not set.
        (Some(String::new()), None),
        // Somebody else's, or gone: as before, where an upload without a folder goes.
        (Some(Uuid::new_v4().to_string()), None),
        (None, Some(party)),
    ] {
        let at = begun().await;
        let folder = now.as_deref().map(|folder| ("x-modlight-folder", folder));
        let headers: Vec<_> = rest.into_iter().chain(folder).collect();
        let sent = send("PATCH", &at, &headers, "film").await;
        assert!(sent.status.is_success(), "{} {}", sent.status, sent.text());
        assert_eq!(landed().await, lands, "{now:?}");
        sqlx::query(r#"delete from "uploads""#).execute(&w.pool).await.unwrap();
    }
    // Nor does one that had arrived when the line went, before the browser was told.
    let at = begun().await;
    assert!(send("PATCH", &at, &rest, "film").await.status.is_success());
    for (now, lands) in [(private.to_string(), Some(private)), (party.to_string(), Some(party)), (String::new(), None)]
    {
        let asked = send("HEAD", &at, &[("x-modlight-folder", &now)], "").await;
        assert_eq!((asked.status, asked.header("upload-offset").as_deref()), (StatusCode::OK, Some("4")));
        assert_eq!(landed().await, lands, "{now:?}");
    }
    w.drop().await;
}

/// A page sends its queue with whatever session the browser has by then. Signed out and in
/// again as somebody else while files were on their way, those that still waited went into
/// the other account, for its owner to see. The panel names the account with each file now.
#[tokio::test]
async fn a_file_that_waited_does_not_go_to_whoever_signs_in_next() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana").await;
    let ben = w.user("ben").await;
    let begin = async |account: Option<&str>| {
        let account = account.map(|id| format!(",account {}", STANDARD.encode(id))).unwrap_or_default();
        let req = Request::post("/api/files")
            .header("host", HOST)
            .header("cookie", &ben)
            .header("tus-resumable", "1.0.0")
            .header("upload-length", "4")
            .header("upload-metadata", format!("filename eC50eHQ={account}"));
        call(&w.app, req.body(Body::empty()).unwrap()).await
    };
    let refused = begin(Some("ana")).await;
    assert_eq!((refused.status, refused.header("location")), (StatusCode::FORBIDDEN, None), "{}", refused.text());
    assert_eq!(refused.text(), "Another account has signed in since.");
    // One's own, and other clients, which name nobody.
    for account in [Some("ben"), Some(""), None] {
        assert_eq!(begin(account).await.status, StatusCode::CREATED, "{account:?}");
    }
    w.drop().await;
}

/// The folder an upload goes to, deleted in another window while the file is being stored
/// (minutes, for a film on its way into a bucket): the row could not be written, the answer
/// was 500, and a file that had arrived whole was thrown away. It is stored without a folder.
#[tokio::test]
async fn an_upload_outlives_the_folder_it_was_meant_for() {
    use modlight_server::api_token::{TokenScope, create_api_token};
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana").await;
    let key = create_api_token(&w.pool, "ana", "test", TokenScope::Upload).await.unwrap();
    let folder: Uuid = sqlx::query_scalar(
        r#"insert into "folders" ("owner_id", "name", "slug") values ('ana', 'Trip', 'trip') returning "id""#,
    )
    .fetch_one(&w.pool)
    .await
    .unwrap();
    let form = format!(
        "--b\r\nContent-Disposition: form-data; name=\"folderId\"\r\n\r\n{folder}\r\n\
         --b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
         Content-Type: text/plain\r\n\r\nall of it\r\n--b--\r\n"
    );
    let req = Request::post("/api/upload")
        .header("host", HOST)
        .header("x-api-key", &key)
        .header("content-type", "multipart/form-data; boundary=b")
        .body(Body::from(form))
        .unwrap();
    w.storage.holds_new.store(true, Ordering::SeqCst);
    let delete = async {
        w.storage.somebody_waits().await;
        w.act(&ana, "folders", "deleteFolder", json!([folder])).await;
        w.storage.holds_new.store(false, Ordering::SeqCst);
    };
    let (sent, ()) = tokio::join!(call(&w.app, req), delete);
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.text());
    let said = sent.json();
    assert_eq!((&said["folder"], &said["folder_warning"]), (&Value::Null, &json!("unknown-folder")), "{said}");
    let (id, folder): (Uuid, Option<Uuid>) =
        sqlx::query_as(r#"select "id", "folder_id" from "uploads""#).fetch_one(&w.pool).await.unwrap();
    assert!(w.is_whole(id).await && folder.is_none());
    w.drop().await;
}

// ── What a file says ────────────────────────────────────────────────────────

/// A text from an older Windows, a CSV from Excel or the subtitles of a film was
/// "Za\u{FFFD}\u{FFFD}\u{FFFD}" on its page and in the card of its link. The file itself is as it was.
#[tokio::test]
async fn an_old_polish_text_can_be_read_on_its_page() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ala").await;
    let bytes = b"Data;Opis\r\n2009-03-01;Za\xBF\xF3\xB3\xE6 g\xEA\x9Cl\xB9 ja\x9F\xF1\r\n";
    w.file("ala", "csv001", "wydatki.csv", "text/csv", bytes).await;
    let page = w.get("/_page?path=%2Fala%2Fcsv001", &[]).await.json();
    let shown = &page["props"]["viewer"]["textContent"];
    assert_eq!(shown, "Data;Opis\r\n2009-03-01;Zażółć gęślą jaźń\r\n", "{page}");
    let card = w.get("/ala/csv001", &[]).await.text();
    assert!(card.contains("Zażółć gęślą"), "{card}");
    let raw = w.get("/ala/csv001/raw.csv", &[]).await;
    assert_eq!(raw.body.as_ref(), bytes);
    assert_eq!(raw.header("content-type").as_deref(), Some("text/plain; charset=windows-1250"));
    // Subtitles were a download and nothing else.
    let film = b"1\n00:00:01,000 --> 00:00:03,500\nS\xB3ysza\xB3em ka\xBFde s\xB3owo, w\xB6r\xF3d nocy.\n";
    w.file("ala", "srt001", "film.srt", "application/x-subrip", film).await;
    let page = w.get("/_page?path=%2Fala%2Fsrt001", &[]).await.json();
    let shown = page["props"]["viewer"]["textContent"].as_str().unwrap_or_default();
    assert!(shown.ends_with("\nSłyszałem każde słowo, wśród nocy.\n"), "{page}");
    // As it was for the rest.
    w.file("ala", "txt001", "nowy.txt", "text/plain", "Zażółć".as_bytes()).await;
    let raw = w.get("/ala/txt001/raw.txt", &[]).await;
    assert_eq!(raw.header("content-type").as_deref(), Some("text/plain; charset=utf-8"));
    assert_eq!(raw.body.as_ref(), "Zażółć".as_bytes());
    w.drop().await;
}

fn zip<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Vec<u8> {
    let mut zip = modlight_server::archiver::ZipWriter::new(6);
    let mut bytes = Vec::new();
    for (name, file) in files {
        bytes.extend(zip.begin_file(name, chrono::Utc::now(), false, file.len() as u64));
        bytes.extend(zip.write(file).unwrap());
        bytes.extend(zip.end_entry().unwrap());
    }
    bytes.extend(zip.finish());
    bytes
}

/// One file of an archive meant all of it. It is as hidden as the archive, and belongs to the
/// view of its page.
#[tokio::test]
async fn one_file_is_taken_out_of_an_archive() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ala").await;
    // Not to be packed to nothing.
    let sea: Vec<u8> = (0..300_000u32).map(|at| (at.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let page = b"<script>alert(1)</script>";
    let bytes = zip([("Zdjęcia/morze.jpg", &sea[..]), ("strona.html", page), ("opis.txt", b"\xbf\xf3\xb3w i kot")]);
    let id = w.file("ala", "zip001", "wakacje.zip", "application/octet-stream", &bytes).await;
    let take = |file: &str| format!("/ala/zip001/unpack?file={file}");

    let taken = w.get(&take("Zdj%C4%99cia%2Fmorze.jpg"), &[]).await;
    assert_eq!((taken.status, &taken.body[..]), (StatusCode::OK, &sea[..]));
    assert_eq!(taken.header("content-type").unwrap_or_default(), "image/jpeg");
    assert_eq!(taken.header("content-length").unwrap_or_default(), "300000");
    assert_eq!(taken.header("content-disposition").unwrap_or_default(), "attachment; filename*=UTF-8''morze.jpg");
    let version = taken.header("etag").unwrap_or_default();
    let same = w.get(&take("opis.txt"), &[("if-none-match", &version)]).await;
    assert_eq!(same.status, StatusCode::NOT_MODIFIED);

    // Never a page of this server, and a text of an old Windows is read as one.
    let html = w.get(&take("strona.html"), &[]).await;
    assert_eq!(&html.body[..], page);
    assert_eq!(html.header("content-type").unwrap_or_default(), "text/plain; charset=utf-8");
    assert!(html.header("content-disposition").unwrap_or_default().starts_with("attachment"));
    assert_eq!(html.header("x-content-type-options").unwrap_or_default(), "nosniff");
    let text = w.get(&take("opis.txt"), &[]).await;
    assert_eq!(text.header("content-type").unwrap_or_default(), "text/plain; charset=windows-1250");

    for none in ["nic.txt", "", "Zdj%C4%99cia%2F", "..%2Fopis.txt"] {
        assert_eq!(w.get(&take(none), &[]).await.status, StatusCode::NOT_FOUND, "{none}");
    }
    assert_eq!(w.get("/ala/zip001/unpack", &[]).await.status, StatusCode::NOT_FOUND);
    w.file("ala", "txt001", "a.txt", "text/plain", b"abc").await;
    assert_eq!(w.get("/ala/txt001/unpack?file=a.txt", &[]).await.status, StatusCode::NOT_FOUND);
    let counted: (i32, i32) =
        sqlx::query_as("select views, downloads from uploads where id = $1").bind(id).fetch_one(&w.pool).await.unwrap();
    assert_eq!(counted, (0, 0));

    // For one view: whoever has opened the page takes out what they like, and nobody else.
    w.set(id, r#""max_views" = 1"#).await;
    let opened = w.get("/_page?path=%2Fala%2Fzip001", &[("user-agent", "Mozilla/5.0 Safari")]).await;
    let given =
        opened.headers.get_all("set-cookie").iter().filter_map(|cookie| cookie.to_str().ok()?.split(';').next());
    let cookie = given.collect::<Vec<_>>().join("; ");
    assert!(cookie.contains("ml_view_"), "{cookie}");
    for _ in 0..2 {
        let taken = w.get(&take("opis.txt"), &[("cookie", &cookie)]).await;
        assert_eq!(taken.status, StatusCode::OK);
    }
    assert_eq!(w.get(&take("opis.txt"), &[]).await.status, StatusCode::NOT_FOUND);

    w.set(id, r#""max_views" = null, "password_hash" = 'x', "password_version" = 1"#).await;
    assert_eq!(w.get(&take("opis.txt"), &[]).await.status, StatusCode::UNAUTHORIZED);
    w.set(id, r#""password_hash" = null, "published" = false"#).await;
    assert_eq!(w.get(&take("opis.txt"), &[]).await.status, StatusCode::NOT_FOUND);

    // Damaged where its first byte is.
    let mut broken = zip([("opis.txt", &b"a text"[..])]);
    broken[38 + 21] ^= 0x55;
    w.file("ala", "zip002", "x.zip", "application/zip", &broken).await;
    let broken = w.get("/ala/zip002/unpack?file=opis.txt", &[]).await;
    assert_eq!(broken.status, StatusCode::UNPROCESSABLE_ENTITY);
    w.drop().await;
}

/// The page of a ZIP said how large it is and nothing else. What is in it is as hidden as the
/// file is: behind its password, and from the preview of a link.
#[tokio::test]
async fn the_page_of_an_archive_says_what_is_in_it() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ala").await;
    let bytes = zip([("Zdjęcia/morze.jpg", &[b'x'; 200_000][..]), ("opis.txt", &[b'x'; 12])]);
    let id = w.file("ala", "zip001", "wakacje.zip", "application/octet-stream", &bytes).await;
    let page = |code: &str, agent: &'static str| {
        let uri = format!("/_page?path=%2Fala%2F{code}");
        async { w.get(&{ uri }, &[("user-agent", agent)]).await.json() }
    };
    let shown = page("zip001", "Mozilla/5.0 Safari").await;
    let files = json!([{"path": "Zdjęcia/morze.jpg", "size": 200_000}, {"path": "opis.txt", "size": 12}]);
    let list = json!({"files": files, "count": 2, "size": 200_012, "locked": false});
    assert_eq!(shown["props"]["viewer"]["archive"], list);
    let bot = page("zip001", "Mozilla/5.0 (compatible; Twitterbot/1.0)").await;
    assert_eq!(bot["props"]["viewer"]["archive"], Value::Null);
    w.set(id, r#""password_hash" = 'x', "password_version" = 1"#).await;
    let gate = page("zip001", "Mozilla/5.0 Safari").await;
    assert_eq!(gate["props"]["view"], "gate");
    assert!(!gate.to_string().contains("morze"), "{gate}");
    // Not what its name says.
    w.file("ala", "zip002", "x.zip", "application/zip", b"no archive at all").await;
    let shown = page("zip002", "Mozilla/5.0 Safari").await;
    assert_eq!(shown["props"]["viewer"]["archive"], Value::Null, "{shown}");
    w.drop().await;
}

// ── What a stopped server leaves behind ─────────────────────────────────────

/// A server that is stopped (an update, a restart, a crash) while a file is being sent leaves
/// what it had of it in `UPLOAD_TMP_PATH`, and a conversion its working folder: gigabytes that
/// nothing removed or showed, and for an account with encrypted files their plain content.
/// The hourly sweep takes what nobody has written to for a day.
#[tokio::test]
async fn what_an_interrupted_upload_leaves_behind_is_swept() {
    let dir = tempfile::tempdir().unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    let long_ago = std::time::SystemTime::now() - day - Duration::from_secs(60);
    let make = |name: &str, old: bool| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"part of a film").unwrap();
        if old {
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(long_ago).unwrap();
        }
        path
    };
    let half = make(&Uuid::new_v4().to_string(), true);
    let fresh = make(&Uuid::new_v4().to_string(), false);
    let scratch = make("av-Xy12Zq/out.mp4", true);
    let working = make("strip-Ab34Cd/clean.mp4", false);
    let release = make(&format!("releases/{}/chunk-0", Uuid::new_v4()), true);
    let foreign = make("notes.txt", true);
    for folder in ["av-Xy12Zq", "strip-Ab34Cd", "releases"] {
        std::fs::File::open(dir.path().join(folder)).unwrap().set_modified(long_ago).unwrap();
    }
    let swept = modlight_server::maintenance::temp_files::sweep(dir.path(), std::time::SystemTime::now()).await;
    assert_eq!(swept, 2);
    assert!(!half.exists() && !scratch.parent().unwrap().exists());
    // Still being written, somebody else's, or swept by its own rules.
    assert!(fresh.exists() && working.exists() && release.exists() && foreign.exists());
}
