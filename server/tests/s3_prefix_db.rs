//! `S3_PREFIX`: Modlight in a folder of a bucket it shares. Against a stand-in
//! for S3 (`s3_common::fake`), so it runs without a MinIO; the parts that need
//! rows run only with `MODLIGHT_TEST_DATABASE_URL`.

mod common;
mod s3_common;

use std::collections::HashMap;
use std::str::FromStr;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use futures_util::StreamExt;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use modlight_server::storage::StorageDriver;
use modlight_server::storage::s3::S3Driver;
use modlight_server::upload::tus_server::s3_store::{S3Store, S3StoreOptions};
use modlight_server::upload::tus_server::store::{DataStore, Upload};
use s3_common::fake::{BUCKET, FakeS3};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};

const ID: &str = "0123456789abcdef0123456789abcdef";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn store(fake: &FakeS3, prefix: Option<&str>) -> S3Store {
    let mut options = S3StoreOptions::new(fake.config(prefix));
    options.expiration_period_in_milliseconds = Some(DAY_MS);
    S3Store::new(options)
}

/// The object of a finished upload lay at the root of the bucket, where the storage driver,
/// which puts the prefix in front of every key, never found it.
#[tokio::test]
async fn a_finished_upload_is_where_the_storage_driver_looks_for_it() {
    let fake = FakeS3::start().await;
    for prefix in [Some("/modlight/"), None] {
        let (store, driver) = (store(&fake, prefix), S3Driver::new(fake.config(prefix)));
        let created = store.create(Upload::new(ID.into(), Some(9), 0, None)).await.unwrap();
        let body = |data: &'static [u8]| Box::pin(futures_util::stream::iter([Ok(data.into())])) as _;
        assert_eq!(store.write(body(b"four"), ID, 0).await.unwrap(), 4);
        assert_eq!(store.get_upload(ID).await.unwrap().offset, 4);
        assert_eq!(store.write(body(b" five"), ID, 4).await.unwrap(), 9);
        // What becomes the `storage_key` of the file.
        let key = created.storage.unwrap().path;
        assert_eq!(driver.read_buffer(&key).await.unwrap().as_ref(), b"four five", "{prefix:?}");
        store.discard_finished(ID).await.unwrap();
        assert_eq!(fake.keys(), Vec::<String>::new());
    }
}

/// Nothing is sent of an empty upload after it was created, so its object is there by then, also
/// for a client that sends its (empty) body with the creation.
#[tokio::test]
async fn an_empty_upload_is_whole_once_created() {
    let fake = FakeS3::start().await;
    let (store, driver) = (store(&fake, None), S3Driver::new(fake.config(None)));
    let created = store.create(Upload::new(ID.into(), Some(0), 0, None)).await.unwrap();
    assert_eq!(driver.stat(&created.storage.unwrap().path).await.unwrap().map(|s| s.size), Some(0));
    assert_eq!(fake.open_uploads(), Vec::<String>::new());
    assert_eq!(store.write(Box::pin(futures_util::stream::empty()), ID, 0).await.unwrap(), 0);
    let mut stream = driver.read_stream(ID, None).await.unwrap();
    assert!(stream.next().await.is_none());
    // Asked again after its end, which a file's stream answers and this one did not.
    assert!(stream.next().await.is_none());
}

/// What came of an upload and is too little for a part of S3 is parked beside it, up to 5 MB.
/// An upload its owner cancelled went, and that piece of it stayed for good: the sweep finds
/// unfinished uploads only.
#[tokio::test]
async fn a_cancelled_upload_leaves_nothing_in_the_bucket() {
    let fake = FakeS3::start().await;
    for prefix in [Some("modlight"), None] {
        let store = store(&fake, prefix);
        store.create(Upload::new(ID.into(), Some(9), 0, None)).await.unwrap();
        let body = Box::pin(futures_util::stream::iter([Ok("four".into())])) as _;
        assert_eq!(store.write(body, ID, 0).await.unwrap(), 4);
        assert_eq!(fake.holding(b"four").len(), 1, "{prefix:?}");
        store.remove(ID).await.unwrap();
        assert_eq!((fake.keys(), fake.open_uploads()), (vec![], vec![]), "{prefix:?}");
    }
}

/// The sweep of unfinished uploads went through the whole bucket: a large backup of another
/// program was aborted once it was a day old, and `<key>.info` and `<key>.part` deleted.
#[tokio::test]
async fn the_sweep_stays_below_the_prefix() {
    let fake = FakeS3::start().await;
    let ours = format!("modlight/{ID}");
    for key in [ours.as_str(), "modlight/tag/film.mp4", "backups/december.tar", "modlight2/tag/film.mp4"] {
        fake.begun_days_ago(key, 2);
        fake.put(&format!("{key}.part"), b"x");
    }
    fake.begun_days_ago("modlight/tag/young.mp4", 0);

    store(&fake, Some("modlight")).delete_expired().await.unwrap();

    // The driver's own unfinished file goes too; `film.mp4.part` beside it is not its tail.
    assert_eq!(fake.open_uploads(), ["backups/december.tar", "modlight/tag/young.mp4", "modlight2/tag/film.mp4"]);
    let kept = ["backups/december.tar.part", "modlight/tag/film.mp4.part", "modlight2/tag/film.mp4.part"];
    assert_eq!(fake.keys(), kept);
}

/// One server at a time: it reads where its storage is from the environment of the process.
static ENVIRONMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A server whose storage is `modlight/` of the bucket, and an account on it ("owner").
struct Server {
    _environment: tokio::sync::MutexGuard<'static, ()>,
    _tmp: tempfile::TempDir,
    fake: FakeS3,
    admin: PgConnectOptions,
    name: String,
    db: PgPool,
    state: AppState,
    app: App,
    token: String,
}

impl Server {
    async fn start() -> Option<Server> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let environment = ENVIRONMENT.lock().await;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_s3prefix_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let db = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        modlight_server::db::migrate::run(&db, &Paths::crate_dir().migrations, false).await.expect("migrate");

        let fake = FakeS3::start().await;
        let tmp = tempfile::tempdir().unwrap();
        let dir = |name: &str| tmp.path().join(name).to_string_lossy().into_owned();
        let vars: HashMap<String, String> = [
            ("STORAGE_DRIVER", "s3".to_string()),
            ("S3_ENDPOINT", fake.endpoint.clone()),
            ("S3_BUCKET", BUCKET.into()),
            ("S3_ACCESS_KEY_ID", "test".into()),
            ("S3_SECRET_ACCESS_KEY", "test".into()),
            ("S3_FORCE_PATH_STYLE", "true".into()),
            ("S3_PREFIX", "modlight".into()),
            ("TUS_TMP_PATH", dir("tus")),
            ("UPLOAD_TMP_PATH", dir("tmp")),
            ("APP_URL", "http://127.0.0.1:8421".into()),
            ("NODE_ENV", "production".into()),
            ("SKIP_ENV_VALIDATION", "1".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (k, v) in &vars {
            // SAFETY: only this server reads them, and there is one at a time; the other tests
            // of this binary build their storage from a configuration of their own.
            unsafe { std::env::set_var(k, v) };
        }
        let config = modlight_server::config::Config::from_env_map(&vars).expect("config");
        let state = AppState::new(config, Paths::crate_dir(), db.clone()).expect("state");
        let app = App::new(state.clone());
        sqlx::query(
            r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "naming_scheme")
               values ('owner', 'Owner', 'owner@example.test', true, now(), now(), 'tag', 'user', 'filename')"#,
        )
        .execute(&db)
        .await
        .unwrap();
        let scope = modlight_server::api_scopes::TokenScope::Full;
        let token = modlight_server::api_token::create_api_token(&db, "owner", "test", scope).await.unwrap();
        Some(Server { _environment: environment, _tmp: tmp, fake, admin, name, db, state, app, token })
    }

    /// Begin a resumable upload of `length` bytes, called note.txt. Answers its path.
    async fn begin(&self, length: usize) -> String {
        let created = self.create(length).await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
        url::Url::parse(&created.header("location").unwrap()).unwrap().path().to_string()
    }

    async fn create(&self, length: usize) -> common::Answer {
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        common::call(
            &self.app,
            Request::post("/api/files")
                .header("host", "127.0.0.1:8421")
                .header("tus-resumable", "1.0.0")
                .header("upload-length", length)
                .header("upload-metadata", format!("filename {},filetype {}", b64("note.txt"), b64("text/plain")))
                .header("x-api-key", &self.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    /// Send all of it.
    async fn send(&self, path: &str, data: &[u8]) {
        let sent = common::call(
            &self.app,
            Request::patch(path)
                .header("tus-resumable", "1.0.0")
                .header("upload-offset", "0")
                .header("content-type", "application/offset+octet-stream")
                .body(Body::from(data.to_vec()))
                .unwrap(),
        )
        .await;
        assert!(sent.status.is_success(), "{} {}", sent.status, sent.text());
    }

    async fn stop(self) {
        self.db.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let drop = format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name);
            let _ = sqlx::query(&drop).execute(&mut conn).await;
        }
    }
}

/// The same through the server: a file sent as the panel sends it can be opened, and is gone
/// from the bucket when it is deleted. It answered 404, and the object stayed for good.
#[tokio::test]
async fn a_file_sent_through_tus_opens_and_goes_with_a_prefix() {
    let Some(w) = Server::start().await else { return };
    let text = b"kept below the prefix\n";
    let path = w.begin(text.len()).await;
    w.send(&path, text).await;

    let raw = common::get(&w.app, "/tag/note/raw").await;
    assert_eq!((raw.status, raw.body.as_ref()), (StatusCode::OK, text.as_slice()));
    let id: uuid::Uuid = sqlx::query_scalar(r#"select "id" from "uploads""#).fetch_one(&w.db).await.unwrap();
    let deleted = common::call(
        &w.app,
        Request::delete("/api/uploads")
            .header("content-type", "application/json")
            .header("x-api-key", &w.token)
            .body(Body::from(serde_json::json!({ "ids": [id], "mode": "permanent" }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(deleted.json()["affected"], 1, "{}", deleted.text());
    assert_eq!(w.fake.keys(), Vec::<String>::new());
    w.stop().await;
}

/// An empty file is all there with the request that creates it, and nothing completed its
/// object: the panel said it was stored, the library listed it, and it answered 404 to
/// whoever opened it. In an account with encryption its upload was answered 500.
#[tokio::test]
async fn an_empty_file_sent_through_tus_opens() {
    let Some(w) = Server::start().await else { return };
    let sent = w.create(0).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let raw = common::get(&w.app, "/tag/note/raw").await;
    assert_eq!((raw.status, raw.body.len()), (StatusCode::OK, 0));
    assert_eq!((w.fake.keys().len(), w.fake.open_uploads()), (1, vec![]));

    let vault = modlight_server::vault::unlock::new_vault_params();
    modlight_server::vault::unlock::create_vault(&w.state, "owner", "the file password", vault, None, "127.0.0.1")
        .await
        .unwrap()
        .expect("a vault");
    let sent = w.create(0).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    w.stop().await;
}

/// A file sent through tus lies in the bucket as it came until its encrypted copy is stored
/// (or the one without metadata). When the bucket did not take the delete that follows, or the
/// server was stopped before it, the plain file stayed for good: no page lists it, and the scan
/// of the storage does not look into a bucket.
#[tokio::test]
async fn the_plain_original_of_an_encrypted_file_does_not_stay_in_the_bucket() {
    let Some(w) = Server::start().await else { return };
    let vault = modlight_server::vault::unlock::new_vault_params();
    modlight_server::vault::unlock::create_vault(&w.state, "owner", "the file password", vault, None, "127.0.0.1")
        .await
        .unwrap()
        .expect("a vault");
    let pass = async || modlight_server::vault::pass::run_once(&w.state, false).await.unwrap();
    pass().await;

    let text = b"nobody but its owner is to read this\n";
    let path = w.begin(text.len()).await;
    let original = format!("modlight/{}", path.rsplit('/').next().unwrap());
    w.fake.hold(Some(&original));
    w.send(&path, text).await;
    assert_eq!(w.fake.holding(text), [original]);

    w.fake.hold(None);
    pass().await;
    assert_eq!(w.fake.holding(text), Vec::<String>::new());
    // The encrypted one is left, and it alone.
    let stored: String = sqlx::query_scalar(r#"select "storage_key" from "uploads""#).fetch_one(&w.db).await.unwrap();
    assert_eq!(w.fake.keys(), [format!("modlight/{stored}")]);
    w.stop().await;
}
