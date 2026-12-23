//! `GET /api/uploads/zip` (not upstream): the caller's own files as one ZIP. Needs
//! `MODLIGHT_TEST_DATABASE_URL`; creates a database of its own and drops it.

mod common;

use std::collections::BTreeMap;
use std::io::Read;
use std::str::FromStr;

use axum::body::Body;
use axum::http::Request;
use axum::response::Response;
use common::{Answer, call};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use modlight_server::api_token::{TokenScope, create_api_token};
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use modlight_server::storage::{LocalDriver, Storage};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

struct World {
    admin: PgConnectOptions,
    name: String,
    db: PgPool,
    files: tempfile::TempDir,
    app: App,
}

impl World {
    async fn new() -> Option<World> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_zip_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let db = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        modlight_server::db::migrate::run(&db, &Paths::crate_dir().migrations, false).await.expect("migrate");
        let vars = [
            ("APP_URL", "https://host.example.com"),
            ("NODE_ENV", "production"),
            ("SKIP_ENV_VALIDATION", "1"),
            ("AUTH_SECRET", "uploads-zip-test-secret-0123456789abcdef"),
        ];
        let vars = vars.map(|(k, v)| (k.to_string(), v.to_string())).into_iter().collect();
        let config = Config::from_env_map(&vars).expect("config");
        let files = tempfile::tempdir().unwrap();
        let mut state = AppState::new(config, Paths::crate_dir(), db.clone()).expect("state");
        state.storage = Storage::with_driver(std::sync::Arc::new(LocalDriver::new(files.path().to_str().unwrap())));
        for id in ["me", "other"] {
            sqlx::query(
                r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "theme")
                   values ($1, $1, $1 || '@example.test', true, now(), now(), $1, 'user', 'modern')"#,
            )
            .bind(id)
            .execute(&db)
            .await
            .unwrap();
        }
        Some(World { admin, name, db, files, app: App::new(state) })
    }

    async fn end(self) {
        self.db.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name))
                .execute(&mut conn)
                .await;
        }
    }

    async fn token(&self, user: &str, scope: TokenScope) -> String {
        create_api_token(&self.db, user, "test", scope).await.unwrap()
    }

    async fn folder(&self, owner: &str, name: &str, parent: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            r#"insert into "folders" ("owner_id", "parent_id", "name", "slug") values ($1, $2, $3, lower($3)) returning "id""#,
        )
        .bind(owner)
        .bind(parent)
        .bind(name)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// A row, and its bytes unless there are none.
    async fn file(&self, owner: &str, name: &str, folder: Option<Uuid>, bytes: Option<&[u8]>) -> Uuid {
        let key = format!("{owner}/{}", Uuid::new_v4());
        if let Some(bytes) = bytes {
            let path = self.files.path().join(&key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let (ext, mime) = match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("png") => ("png", "image/png"),
            _ => ("log", "text/plain"),
        };
        sqlx::query_scalar(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key",
                                      "delete_token", "folder_id", "created_at")
               values ($1, $2, $3, $4, $5, $6, $7, $2, $8, '2026-12-22T22:09:27Z') returning "id""#,
        )
        .bind(owner)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(name)
        .bind(ext)
        .bind(mime)
        .bind(bytes.map_or(7, |b| b.len() as i64))
        .bind(key)
        .bind(folder)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// So many newer rows of the same object: more than are measured before the answer.
    async fn crowd(&self, of: Uuid) {
        sqlx::query(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "delete_token")
               select "owner_id", 'n' || n, 'n' || n || '.png', 'png', 'image/png', "size", "storage_key", 'n' || n
               from "uploads", generate_series(1, 600) n where "id" = $1"#,
        )
        .bind(of)
        .execute(&self.db)
        .await
        .unwrap();
    }

    fn request(method: &str, query: &str, token: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(format!("/api/uploads/zip{query}"))
            .header("host", "host.example.com")
            .header("accept-language", "pl")
            .header("x-api-key", token)
            .body(Body::empty())
            .unwrap()
    }

    async fn ask(&self, method: &str, query: &str, token: &str) -> Answer {
        call(&self.app, World::request(method, query, token)).await
    }

    /// The answer with its body still to come.
    async fn begin(&self, query: &str, token: &str) -> Response {
        self.app.handle(World::request("GET", query, token)).await
    }
}

macro_rules! world_or_skip {
    () => {
        match World::new().await {
            Some(w) => w,
            None => {
                eprintln!("MODLIGHT_TEST_DATABASE_URL not set: skipped");
                return;
            }
        }
    };
}

/// The files of an archive as its directory lists them.
fn unpack(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let u16_at = |at: usize| usize::from(u16::from_le_bytes([zip[at], zip[at + 1]]));
    let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()) as usize;
    let end = zip.len() - 22;
    assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
    let mut at = u32_at(end + 16);
    let mut files = Vec::new();
    for _ in 0..u16_at(end + 8) {
        assert_eq!(&zip[at..at + 4], b"PK\x01\x02");
        let (crc, packed, size) = (u32_at(at + 16), u32_at(at + 20), u32_at(at + 24));
        let (name, extra, local) = (u16_at(at + 28), u16_at(at + 30), u32_at(at + 42));
        let path = String::from_utf8(zip[at + 46..at + 46 + name].to_vec()).unwrap();
        let data = local + 30 + u16_at(local + 26) + u16_at(local + 28);
        let mut bytes = Vec::new();
        flate2::read::DeflateDecoder::new(&zip[data..data + packed]).read_to_end(&mut bytes).unwrap();
        assert_eq!((bytes.len(), crc32fast::hash(&bytes) as usize), (size, crc), "{path}");
        files.push((path, bytes));
        at += 46 + name + extra;
    }
    files
}

fn paths(answer: &Answer) -> Vec<String> {
    unpack(&answer.body).into_iter().map(|(path, _)| path).collect()
}

#[tokio::test]
async fn a_selection_comes_as_one_archive() {
    let w = world_or_skip!();
    let key = w.token("me", TokenScope::Read).await;
    let picture = vec![0x89u8; 200_000];
    let first = w.file("me", "shot.png", None, Some(&picture)).await;
    let second = w.file("me", "Shot.png", None, Some(b"second")).await;
    let notes = w.file("me", "Notatki: grudzień.log", None, Some("zażółć".as_bytes())).await;
    let theirs = w.file("other", "secret.png", None, Some(b"secret")).await;
    let trashed = w.file("me", "gone.png", None, Some(b"gone")).await;
    sqlx::query(r#"update "uploads" set "deleted_at" = now() where "id" = $1"#)
        .bind(trashed)
        .execute(&w.db)
        .await
        .unwrap();

    // In the order asked for, each once; neither somebody else's nor what is in the trash.
    let ids = format!("?ids={notes},{first},{theirs},{second},{trashed},{first}");
    let zip = w.ask("GET", &ids, &key).await;
    assert_eq!(zip.status.as_u16(), 200, "{}", zip.text());
    assert_eq!(zip.header("content-type").as_deref(), Some("application/zip"));
    let named = zip.header("content-disposition").unwrap();
    assert!(named.starts_with("attachment; filename*=UTF-8''modlight-20") && named.ends_with(".zip"), "{named}");
    // A browser shows how much is left.
    assert_eq!(zip.header("content-length"), Some(zip.body.len().to_string()));
    let files = unpack(&zip.body);
    let expected: Vec<(String, Vec<u8>)> = vec![
        ("Notatki_ grudzień.log".into(), "zażółć".into()),
        ("shot.png".into(), picture),
        ("Shot (2).png".into(), b"second".to_vec()),
    ];
    assert!(files == expected, "{:?}", paths(&zip));
    // Downloading one's own files is no view.
    let counted: i64 =
        sqlx::query_scalar(r#"select sum("views" + "downloads") from "uploads""#).fetch_one(&w.db).await.unwrap();
    assert_eq!(counted, 0);

    // The panel asks first, which reads nothing. How long the archive is it does not know,
    // and does not say 0.
    let head = w.ask("HEAD", &ids, &key).await;
    assert_eq!((head.status.as_u16(), head.body.len(), head.header("content-length")), (200, 0, None));
    assert_eq!(head.header("content-disposition"), zip.header("content-disposition"));
    for (query, status) in [
        (format!("?ids={theirs}"), 404),
        (format!("?ids={trashed}"), 404),
        ("?ids=nonsense".to_string(), 400),
        ("?ids=".to_string(), 400),
    ] {
        assert_eq!(w.ask("HEAD", &query, &key).await.status.as_u16(), status, "{query}");
    }
    // The token of a ShareX config may add files, not read them.
    let upload_only = w.token("me", TokenScope::Upload).await;
    assert_eq!(w.ask("GET", &ids, &upload_only).await.status.as_u16(), 403);
    assert_eq!(w.ask("GET", &ids, "nobody").await.status.as_u16(), 401);
    w.end().await;
}

#[tokio::test]
async fn a_folder_and_the_whole_library_keep_their_structure() {
    let w = world_or_skip!();
    let key = w.token("me", TokenScope::Full).await;
    let shots = w.folder("me", "Zrzuty", None).await;
    let year = w.folder("me", "2026", Some(shots)).await;
    let other = w.folder("me", "Other", None).await;
    let foreign = w.folder("other", "Private", None).await;
    w.file("me", "loose.log", None, Some(b"loose")).await;
    w.file("me", "a.png", Some(shots), Some(b"a")).await;
    w.file("me", "a.png", Some(year), Some(b"deep")).await;
    w.file("me", "b.png", Some(other), Some(b"b")).await;
    w.file("other", "theirs.png", Some(foreign), Some(b"theirs")).await;

    let of = |answer: Answer| {
        assert_eq!(answer.status.as_u16(), 200, "{}", answer.text());
        unpack(&answer.body).into_iter().collect::<BTreeMap<String, Vec<u8>>>()
    };
    let folder = w.ask("GET", &format!("?folder={shots}"), &key).await;
    assert_eq!(folder.header("content-disposition").as_deref(), Some("attachment; filename*=UTF-8''Zrzuty.zip"));
    assert_eq!(of(folder), BTreeMap::from([("a.png".into(), b"a".to_vec()), ("2026/a.png".into(), b"deep".to_vec())]));
    let unsorted = of(w.ask("GET", "?folder=root", &key).await);
    assert_eq!(unsorted.keys().collect::<Vec<_>>(), ["loose.log"]);
    let everything = of(w.ask("GET", "", &key).await);
    assert_eq!(
        everything.keys().collect::<Vec<_>>(),
        ["Other/b.png", "Zrzuty/2026/a.png", "Zrzuty/a.png", "loose.log"]
    );
    let empty = w.folder("me", "Empty", None).await;
    for (query, status) in [
        (String::new(), 200),
        ("?folder=root".into(), 200),
        (format!("?folder={shots}"), 200),
        (format!("?folder={empty}"), 404),
        (format!("?folder={foreign}"), 404),
    ] {
        for method in ["HEAD", "GET"] {
            assert_eq!(w.ask(method, &query, &key).await.status.as_u16(), status, "{method} {query}");
        }
    }
    w.end().await;
}

/// A row whose bytes are gone does not cost the others, and is not left out in silence.
#[tokio::test]
async fn what_the_server_does_not_have_is_named() {
    let w = world_or_skip!();
    let key = w.token("me", TokenScope::Read).await;
    let lost = w.file("me", "lost.png", None, None).await;
    let kept = w.file("me", "kept.png", None, Some(b"kept")).await;
    let zip = w.ask("GET", &format!("?ids={lost},{kept}"), &key).await;
    assert_eq!(zip.header("content-length"), Some(zip.body.len().to_string()));
    let files = unpack(&zip.body);
    assert_eq!(files[0], ("kept.png".to_string(), b"kept".to_vec()));
    let (name, text) = &files[1];
    assert_eq!(name, "brakujące pliki.txt");
    let text = String::from_utf8(text.clone()).unwrap();
    assert!(text.starts_with("Serwer nie ma danych") && text.contains("\r\nlost.png\r\n"), "{text}");
    assert_eq!(files.len(), 2);
    assert_eq!(w.ask("GET", &format!("?ids={lost}"), &key).await.status.as_u16(), 404);

    // The same in a library too large to be measured first, and with a file that is worth
    // compressing: the length is not known then, everything else is as before.
    w.crowd(kept).await;
    let log = b"the same line again\n".repeat(100_000);
    w.file("me", "big.log", None, Some(&log)).await;
    let all = w.ask("GET", "", &key).await;
    assert_eq!(all.header("content-length"), None);
    assert!(all.body.len() < 200_000, "{}", all.body.len());
    let files: BTreeMap<String, Vec<u8>> = unpack(&all.body).into_iter().collect();
    assert_eq!(files.len(), 603);
    assert!(files["big.log"] == log && files["n600.png"] == b"kept");
    assert!(files["brakujące pliki.txt"].ends_with("\r\nlost.png\r\n".as_bytes()));
    w.end().await;
}

/// The ZIP of a public folder: one file without its bytes, and nobody could download the
/// others. The connection was cut, and the log said nothing.
#[tokio::test]
async fn an_album_is_not_lost_with_one_of_its_files() {
    let w = world_or_skip!();
    let trip = w.folder("me", "Trip", None).await;
    sqlx::query(r#"update "folders" set "is_public" = true"#).execute(&w.db).await.unwrap();
    for (name, bytes) in [("one.png", Some(b"one")), ("lost.png", None), ("two.png", Some(b"two"))] {
        w.file("me", name, Some(trip), bytes.map(|b: &[u8; 3]| &b[..])).await;
    }
    let request = Request::builder()
        .uri("/a/me/trip/zip")
        .header("host", "host.example.com")
        .header("accept-language", "pl")
        .body(Body::empty())
        .unwrap();
    let zip = call(&w.app, request).await;
    assert_eq!(zip.status.as_u16(), 200);
    let files: BTreeMap<String, Vec<u8>> = unpack(&zip.body).into_iter().collect();
    assert_eq!(files.len(), 3, "{:?}", files.keys());
    assert_eq!((&files["one.png"][..], &files["two.png"][..]), (&b"one"[..], &b"two"[..]));
    let text = String::from_utf8(files["brakujące pliki.txt"].clone()).unwrap();
    assert!(text.starts_with("Serwer nie ma danych") && text.ends_with("\r\nlost.png\r\n"), "{text}");
    w.end().await;
}

/// `stat` answers "none" for every error. A bucket that did not answer for a moment left its
/// files out of an archive that looked whole.
#[tokio::test]
async fn a_storage_in_trouble_is_not_one_without_the_file() {
    let w = world_or_skip!();
    let key = w.token("me", TokenScope::Read).await;
    let fine = w.file("me", "fine.png", None, Some(b"fine")).await;
    let sick = w.file("me", "sick.png", None, Some(b"sick")).await;
    // A key that leads through a file: "not a directory", which is not "not found".
    sqlx::query(r#"update "uploads" set "storage_key" = "storage_key" || '/x' where "id" = $1"#)
        .bind(sick)
        .execute(&w.db)
        .await
        .unwrap();
    let zip = w.ask("GET", &format!("?ids={fine},{sick}"), &key).await;
    assert_eq!(zip.status.as_u16(), 500, "{}", zip.text());
    // Begun before that file was looked at: cut.
    w.crowd(fine).await;
    let zip = w.begin("", &key).await;
    assert_eq!(zip.status().as_u16(), 200);
    assert!(zip.into_body().collect().await.is_err(), "the archive ended as if it were whole");
    w.end().await;
}

/// Switching the encryption on or off moves every file, newest first, as they are packed:
/// once it had overtaken the archive, all the rest was said to be missing.
#[tokio::test]
async fn a_file_that_moves_meanwhile_is_still_in_the_archive() {
    let w = world_or_skip!();
    let key = w.token("me", TokenScope::Read).await;
    let small = w.file("me", "small.png", None, Some(b"small")).await;
    let moving = w.file("me", "moving.png", None, Some(b"moving")).await;
    w.file("me", "lost.png", None, None).await;
    w.crowd(small).await;
    // The first one, and longer than all that is on its way before anybody reads.
    let first = w.file("me", "first.png", None, Some(&vec![7u8; 16 * 1024 * 1024])).await;
    sqlx::query(r#"update "uploads" set "created_at" = now() + interval '1 day' where "id" = $1"#)
        .bind(first)
        .execute(&w.db)
        .await
        .unwrap();
    let r#move = async |size: i64| {
        let old: String = sqlx::query_scalar(r#"select "storage_key" from "uploads" where "id" = $1"#)
            .bind(moving)
            .fetch_one(&w.db)
            .await
            .unwrap();
        let new = format!("me/{}", Uuid::new_v4());
        std::fs::rename(w.files.path().join(old), w.files.path().join(&new)).unwrap();
        sqlx::query(r#"update "uploads" set "storage_key" = $2, "size" = $3 where "id" = $1"#)
            .bind(moving)
            .bind(new)
            .bind(size)
            .execute(&w.db)
            .await
            .unwrap();
    };

    let mut body = w.begin("", &key).await.into_body().into_data_stream();
    let mut zip = body.next().await.unwrap().unwrap().to_vec();
    r#move(6).await;
    while let Some(bytes) = body.next().await {
        zip.extend_from_slice(&bytes.unwrap());
    }
    let files: BTreeMap<String, Vec<u8>> = unpack(&zip).into_iter().collect();
    assert_eq!(files.len(), 604);
    assert_eq!(files["moving.png"], b"moving");
    let missing = String::from_utf8(files["brakujące pliki.txt"].clone()).unwrap();
    assert!(missing.ends_with("\r\n\r\nlost.png\r\n"), "{missing}");

    // Converted meanwhile it is another file, under another name: ask again.
    let mut body = w.begin("", &key).await.into_body().into_data_stream();
    body.next().await.unwrap().unwrap();
    r#move(5).await;
    let mut cut = false;
    while let Some(bytes) = body.next().await {
        cut |= bytes.is_err();
    }
    assert!(cut, "the archive has a file under the name it had before");
    w.end().await;
}
