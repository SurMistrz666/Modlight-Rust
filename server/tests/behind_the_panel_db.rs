//! What runs behind the panel, against a real PostgreSQL: the space an account uses after a
//! server was stopped in the middle of something, uploads of an account that was suspended
//! meanwhile, what a request that failed leaves in the storage, two administrators at one
//! time, addresses nobody can have meant. Each test tells the fault it is for.
//!
//! Runs only when `MODLIGHT_TEST_DATABASE_URL` names a server where the user may create
//! databases (see tests/db_compat.rs).

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bytes::Bytes;
use common::{Answer, call, get};
use futures_util::StreamExt;
use modlight_server::api_token::{TokenScope, create_api_token};
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

const SECRET: &str = "behind-the-panel-test-secret-0123456789abcdef";
const HOST: &str = "127.0.0.1:8421";

struct World {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
    state: AppState,
    app: App,
    dir: tempfile::TempDir,
}

impl World {
    async fn new() -> Option<World> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_behind_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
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
            ("APP_URL", format!("http://{HOST}")),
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
        // (The driver the state makes for itself reads the environment of the process.)
        state.storage = modlight_server::storage::Storage::with_driver(std::sync::Arc::new(
            modlight_server::storage::LocalDriver::new(&at("storage")),
        ));
        let app = App::new(state.clone());
        Some(World { admin, name, pool, state, app, dir })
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
    async fn user(&self, id: &str, role: &str) -> String {
        sqlx::query(
            r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "theme")
               values ($1, $1, $1 || '@example.test', true, now(), now(), $1, $2, 'modern')"#,
        )
        .bind(id)
        .bind(role)
        .execute(&self.pool)
        .await
        .unwrap();
        self.signed_in(id).await
    }

    async fn signed_in(&self, id: &str) -> String {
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

    /// A row of `size` bytes, counted as an upload counts itself.
    async fn file(&self, owner: &str, code: &str, size: i64) {
        self.sql(&format!(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "delete_token")
               values ('{owner}', '{code}', '{code}.bin', 'bin', 'application/octet-stream', {size}, '{owner}/{code}.bin', 'dt-{code}')"#
        ))
        .await;
        self.sql(&format!(r#"update "user" set "used_quota" = "used_quota" + {size} where "id" = '{owner}'"#)).await;
    }

    async fn sql(&self, statement: &str) {
        sqlx::query(statement).execute(&self.pool).await.unwrap_or_else(|e| panic!("{statement}: {e}"));
    }

    async fn number(&self, query: &str) -> i64 {
        sqlx::query_scalar(query).fetch_one(&self.pool).await.unwrap_or_else(|e| panic!("{query}: {e}"))
    }

    async fn used_quota(&self, user: &str) -> i64 {
        self.number(&format!(r#"select "used_quota" from "user" where "id" = '{user}'"#)).await
    }

    async fn rpc(&self, cookie: &str, action: &str, args: Value) -> Value {
        let req = Request::post(format!("/_rpc/{action}"))
            .header("host", HOST)
            .header("origin", format!("http://{HOST}"))
            .header("x-modlight-rpc", "1")
            .header("content-type", "application/json")
            .header("cookie", cookie);
        call(&self.app, req.body(Body::from(args.to_string())).unwrap()).await.json()
    }

    /// One request of the resumable protocol. `who`: a header that says who asks.
    async fn tus(
        &self,
        method: &str,
        path: &str,
        who: Option<(&str, &str)>,
        more: &[(&str, &str)],
        body: impl Into<Body>,
    ) -> Answer {
        let mut req = Request::builder().method(method).uri(path).header("host", HOST).header("tus-resumable", "1.0.0");
        for (name, value) in who.iter().chain(more) {
            req = req.header(*name, *value);
        }
        call(&self.app, req.body(body.into()).unwrap()).await
    }

    /// Begin a resumable upload of `length` bytes; its path, or the refusal.
    async fn begin(&self, who: (&str, &str), length: usize) -> Result<String, Box<Answer>> {
        // "film.bin"
        let length = length.to_string();
        let headers = [("upload-length", length.as_str()), ("upload-metadata", "filename ZmlsbS5iaW4=")];
        let made = self.tus("POST", "/api/files", Some(who), &headers, Body::empty()).await;
        if made.status != StatusCode::CREATED {
            return Err(Box::new(made));
        }
        let location = made.header("location").unwrap();
        Ok(location[location.find("/api/files").unwrap()..].to_string())
    }

    async fn send(&self, path: &str, who: Option<(&str, &str)>, offset: usize, bytes: Vec<u8>) -> Answer {
        let offset = offset.to_string();
        let headers = [("upload-offset", offset.as_str()), ("content-type", "application/offset+octet-stream")];
        self.tus("PATCH", path, who, &headers, bytes).await
    }
}

/// Every file below `dir`.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.path() {
            path if path.is_dir() => found.extend(files_in(&path)),
            path => found.push(path),
        }
    }
    found
}

// ── The space an account uses ───────────────────────────────────────────────

/// An upload takes its space from the account before it is stored, and gives it back itself
/// when it fails. A server that was stopped (an update, a crash) while a film was being
/// examined, encrypted or carried into a bucket could not: the space stayed taken by a file
/// that does not exist, each time some more, until uploads were refused with "Quota exceeded."
/// and an administrator found the button that counts again. Now it is counted at the start.
#[tokio::test]
async fn space_taken_by_an_upload_the_server_did_not_live_to_store_comes_back() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    // (Names no other test here has: what is on its way is kept per process, by the account's id.)
    for id in ["gus", "hal", "ida"] {
        w.user(id, "user").await;
    }
    w.file("gus", "g1", 700).await;
    w.file("hal", "h1", 40).await;
    // What the stopped server left: 5000 bytes that belong to nothing.
    w.sql(r#"update "user" set "used_quota" = "used_quota" + 5000 where "id" = 'gus'"#).await;
    // One that is on its way in this process, which is no drift.
    modlight_server::upload::finalize::reserve_quota(&w.pool, "ida", 300).await.unwrap();
    let untouched = r#"select count(*) from "user" where "id" <> 'gus' and "updated_at" > now() - interval '1 second'"#;
    tokio::time::sleep(Duration::from_millis(1100)).await;

    let mut jobs = modlight_server::jobs::start(&w.state);
    for _ in 0..200 {
        if w.used_quota("gus").await == 700 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    jobs.abort_all();
    assert_eq!(w.used_quota("gus").await, 700, "5000 bytes of nothing are still counted");
    assert_eq!((w.used_quota("hal").await, w.used_quota("ida").await), (40, 300));
    assert_eq!(w.number(untouched).await, 0, "accounts that were right were written to");
    modlight_server::upload::finalize::release_quota(&w.pool, "ida", 300).await.unwrap();
    w.drop().await;
}

/// What an account was sending counted towards its quota from the last byte on. Of three files
/// dropped at once on room for two, the third was sent to its end and refused there; and by
/// leaving every upload a byte short of its end an account could fill the disk for a day,
/// whatever its quota: 1198 bytes here, with room for 1000.
#[tokio::test]
async fn uploads_in_progress_share_the_room_of_their_account() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let mut keys = Vec::new();
    for id in ["ana", "ben"] {
        w.user(id, "user").await;
        keys.push(create_api_token(&w.pool, id, "app", TokenScope::Upload).await.unwrap());
    }
    w.sql(r#"update "user" set "max_quota" = 1000 where "id" = 'ana'"#).await;
    let (ana, ben) = (("x-api-key", keys[0].as_str()), ("x-api-key", keys[1].as_str()));
    let begun = async |who, length| w.begin(who, length).await.unwrap_or_else(|a| panic!("{length}: {}", a.text()));

    let first = begun(ana, 600).await;
    assert_eq!(w.send(&first, Some(ana), 0, vec![1; 599]).await.status, StatusCode::NO_CONTENT);
    let Err(refused) = w.begin(ana, 600).await else { panic!("600 bytes more, with room for 400") };
    assert_eq!((refused.status, refused.text().as_str()), (StatusCode::INSUFFICIENT_STORAGE, "Quota exceeded."));
    // What fits in beside it does, and has its room for as long as it is wanted.
    let beside = begun(ana, 400).await;
    assert!(w.begin(ana, 1).await.is_err());
    assert_eq!(w.tus("DELETE", &beside, Some(ana), &[], Body::empty()).await.status, StatusCode::NO_CONTENT);
    let beside = begun(ana, 400).await;
    // At its end an upload is counted once.
    assert_eq!(w.send(&first, Some(ana), 599, vec![1]).await.status, StatusCode::OK);
    assert_eq!(w.send(&beside, Some(ana), 0, vec![1; 400]).await.status, StatusCode::OK);
    assert_eq!(w.used_quota("ana").await, 1000);
    // Nobody asks an account without a quota.
    for _ in 0..3 {
        begun(ben, 5_000_000).await;
    }
    w.drop().await;
}

// ── An account that was suspended ───────────────────────────────────────────

/// Suspending an account ends its sessions and its tokens stop working, but what it had begun
/// to send could still be ended: the address of a resumable upload is all a PATCH needs, for a
/// day, and `POST /upload` asks once, before the body. The file landed in the account of
/// somebody who may not use it, with a public link.
#[tokio::test]
async fn a_suspended_account_does_not_get_its_uploads_in() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let chief = w.user("chief", "admin").await;
    let eve = w.user("eve", "user").await;
    let key = create_api_token(&w.pool, "eve", "ShareX", TokenScope::Upload).await.unwrap();
    let by_key = ("x-api-key", key.as_str());
    let mut begun = Vec::new();
    for who in [("cookie", eve.as_str()), by_key, by_key] {
        let path = w.begin(who, 10).await.unwrap_or_else(|a| panic!("{}", a.text()));
        assert_eq!(w.send(&path, Some(who), 0, b"01234".to_vec()).await.status, StatusCode::NO_CONTENT);
        begun.push(path);
    }

    // `POST /upload` whose body is still on its way while the account is suspended.
    let (suspended, wait) = tokio::sync::oneshot::channel::<()>();
    let head = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
                Content-Type: text/plain\r\n\r\nhalf of it, ";
    let (arrived, half) = tokio::sync::oneshot::channel::<()>();
    let body = futures_util::stream::once(async move { Ok::<_, std::io::Error>(Bytes::from(head)) }).chain(
        futures_util::stream::once(async move {
            let _ = arrived.send(());
            let _ = wait.await;
            Ok(Bytes::from_static(b"and the rest\r\n--b--\r\n"))
        }),
    );
    let sharex = Request::post("/api/upload")
        .header("host", HOST)
        .header("x-api-key", &key)
        .header("content-type", "multipart/form-data; boundary=b")
        .body(Body::from_stream(Box::pin(body)))
        .unwrap();
    let suspend = async {
        half.await.unwrap();
        let done = w.rpc(&chief, "admin/setUserBanned", json!(["eve", true])).await;
        assert_eq!(done["ok"]["ok"], true, "{done}");
        suspended.send(()).unwrap();
    };
    let (sent, ()) = tokio::join!(call(&w.app, sharex), suspend);
    assert_eq!(sent.status, StatusCode::UNAUTHORIZED, "{}", sent.text());

    // The rest of the others: by nobody, with the token, with the cookie of the ended session.
    for (path, who) in begun.iter().zip([None, Some(by_key), Some(("cookie", eve.as_str()))]) {
        let rest = w.send(path, who, 5, b"56789".to_vec()).await;
        assert_eq!(rest.status, StatusCode::UNAUTHORIZED, "{who:?}: {}", rest.text());
        assert_eq!(rest.text(), "Account disabled.");
    }
    assert_eq!(w.number(r#"select count(*) from "uploads""#).await, 0, "a suspended account got a file in");
    assert_eq!(w.used_quota("eve").await, 0);
    for dir in ["storage", "tmp", "tus"] {
        assert_eq!(files_in(&w.dir.path().join(dir)), Vec::<PathBuf>::new(), "left in {dir}");
    }
    w.drop().await;
}

// ── What a request that failed leaves behind ────────────────────────────────

/// A paste that could not be made (a title, a password or a time the action cannot read, or a
/// database that did not take the row) had its text in the storage by then: it gave the space
/// back and left the text, up to 1 MB each time, which no page shows and nothing deletes. An
/// account with a small quota could fill the disk that way.
#[tokio::test]
async fn a_paste_that_could_not_be_made_leaves_no_text_behind() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let storage = w.dir.path().join("storage");
    let paste = async |more: Value| {
        let mut input = json!({ "content": "the text of a paste", "language": "text" });
        input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        w.rpc(&ana, "pastes/createPaste", json!([input])).await
    };
    for unreadable in [json!({ "title": 5 }), json!({ "password": 5 }), json!({ "expiresInMinutes": 1e300 })] {
        let answer = paste(unreadable.clone()).await;
        assert!(answer.get("ok").is_none(), "{unreadable}: {answer}");
        assert_eq!(files_in(&storage), Vec::<PathBuf>::new(), "{unreadable}");
    }
    // The row is refused by the database.
    w.sql(r#"alter table "uploads" add constraint "no_pastes" check ("kind" <> 'paste')"#).await;
    let answer = paste(json!({})).await;
    assert!(answer.get("ok").is_none(), "{answer}");
    assert_eq!(files_in(&storage), Vec::<PathBuf>::new());
    assert_eq!(w.used_quota("ana").await, 0);
    w.sql(r#"alter table "uploads" drop constraint "no_pastes""#).await;

    // And one that can be made is there.
    let made = paste(json!({ "title": "notes" })).await;
    assert!(made["ok"]["url"].is_string(), "{made}");
    assert_eq!(files_in(&storage).len(), 1);
    assert_eq!(w.used_quota("ana").await, 19);
    w.drop().await;
}

// ── What nobody can have meant ──────────────────────────────────────────────

/// Each of these was answered 500, without a word, and stood in the log as a failure of the
/// server: Postgres takes no NUL in a text. Scanners ask for such addresses all day.
#[tokio::test]
async fn a_nul_in_an_address_or_a_name_is_no_failure_of_the_server() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana", "user").await;
    for path in ["/%00", "/ana/%00", "/ana/%00/raw", "/s/%00", "/s/%00/unlock", "/a/%00", "/downloads/%00"] {
        assert_eq!(get(&w.app, path).await.status, StatusCode::BAD_REQUEST, "{path}");
    }
    for url in
        ["/oembed?url=http://127.0.0.1:8421/ana/%2500", "/api/link-info?url=/ana/%2500", "/api/link-info?url=/s/%2500"]
    {
        assert_eq!(get(&w.app, url).await.status, StatusCode::BAD_REQUEST, "{url}");
    }

    let key = create_api_token(&w.pool, "ana", "script", TokenScope::Full).await.unwrap();
    let body = Body::from(json!({ "name": "Holi\0days" }).to_string());
    let folder = Request::post("/api/folders").header("host", HOST).header("x-api-key", &key);
    let made = call(&w.app, folder.header("content-type", "application/json").body(body).unwrap()).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    assert_eq!(w.number(r#"select count(*) from "folders" where "name" = 'Holidays'"#).await, 1);
    w.drop().await;
}

// ── The administrator who must remain ───────────────────────────────────────

/// Nobody can demote, suspend or delete themselves, "or the install ends up with no
/// administrator at all". Two who did it to each other at the same moment both succeeded:
/// nobody was left who could let anybody in again.
#[tokio::test]
async fn two_administrators_cannot_remove_each_other() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let administrators = r#"select count(*) from "user" where "role" = 'admin' and "banned" is not true"#;
    for (round, (action, how)) in [
        ("admin/setUserRole", json!("user")),
        ("admin/setUserBanned", json!(true)),
        ("admin/deleteUserAccount", json!("keep")),
        ("admin/updateUserAccount", json!({ "role": "user" })),
    ]
    .into_iter()
    .enumerate()
    {
        let (one, two) = (format!("one{round}"), format!("two{round}"));
        let (by_one, by_two) = (w.user(&one, "admin").await, w.user(&two, "admin").await);
        // Both requests get as far as the write, and neither has written.
        let mut held = w.pool.begin().await.unwrap();
        sqlx::query(r#"select 1 from "user" for update"#).execute(&mut *held).await.unwrap();
        let release = async {
            let waiting = r#"select count(*) from pg_stat_activity
                             where "datname" = current_database() and "wait_event_type" = 'Lock'"#;
            for _ in 0..60 {
                if w.number(waiting).await >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            held.commit().await.unwrap();
        };
        let (first, second, ()) = tokio::join!(
            w.rpc(&by_one, action, json!([two, how])),
            w.rpc(&by_two, action, json!([one, how])),
            release,
        );
        assert_eq!(w.number(administrators).await, 1, "{action}: {first} / {second}");
        let done = [&first, &second].into_iter().filter(|answer| answer["ok"]["ok"] == true).count();
        assert_eq!(done, 1, "{action}: {first} / {second}");
        w.sql(r#"delete from "user""#).await;
    }
    w.drop().await;
}
