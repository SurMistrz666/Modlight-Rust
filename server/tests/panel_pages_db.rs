//! Folders, lists of files, what a stranger sees and what an administrator does, over the
//! server's own requests and a real PostgreSQL. Each test tells the fault it is for.
//!
//! Runs only when `MODLIGHT_TEST_DATABASE_URL` names a server where the user may create
//! databases (see tests/db_compat.rs).

mod common;

use std::collections::HashMap;
use std::str::FromStr;

use axum::body::Body;
use axum::http::Request;
use common::{Answer, call};
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

const SECRET: &str = "panel-pages-test-secret-0123456789abcdef";
const HOST: &str = "127.0.0.1:8421";

struct World {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
    app: App,
    dir: tempfile::TempDir,
}

impl World {
    async fn new() -> Option<World> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_pages_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        // The alphabet of the compose file's PostgreSQL (Alpine): bytes, whatever its name.
        sqlx::query(&format!("CREATE DATABASE \"{name}\" LOCALE 'C' ENCODING 'UTF8' TEMPLATE template0"))
            .execute(&mut conn)
            .await
            .expect("create database");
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
        // (Storage is built from the process environment, like upstream's.)
        state.storage = modlight_server::storage::Storage::with_driver(std::sync::Arc::new(
            modlight_server::storage::LocalDriver::new(&at("storage")),
        ));
        let app = App::new(state);
        Some(World { admin, name, pool, app, dir })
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
    async fn file(&self, owner: &str, code: &str, filename: &str, mime: &str, folder: Option<Uuid>) -> Uuid {
        let ext = filename.rsplit_once('.').map_or("", |(_, e)| e);
        let key = format!("{owner}/{code}.{ext}");
        let bytes = format!("the bytes of {code}");
        let at = self.dir.path().join("storage").join(&key);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, &bytes).unwrap();
        sqlx::query(r#"update "user" set "used_quota" = "used_quota" + $1 where "id" = $2"#)
            .bind(bytes.len() as i64)
            .bind(owner)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query_scalar(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "delete_token", "checksum", "published", "folder_id")
               values ($1, $2, $3, $4, $5, $6, $7, 'dt-' || $2, $8, true, $9) returning "id""#,
        )
        .bind(owner)
        .bind(code)
        .bind(filename)
        .bind(ext)
        .bind(mime)
        .bind(bytes.len() as i64)
        .bind(&key)
        .bind(modlight_server::file_hash::FileHash::of(bytes.as_bytes()))
        .bind(folder)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn get(&self, uri: &str, cookie: Option<&str>) -> Answer {
        let mut req = Request::get(uri).header("host", HOST);
        if let Some(cookie) = cookie {
            req = req.header("cookie", cookie);
        }
        call(&self.app, req.body(Body::empty()).unwrap()).await
    }

    /// What the panel is told about a page (`/dashboard?folder=…`).
    async fn page(&self, cookie: Option<&str>, path: &str) -> Value {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let path: String = path.replace('/', "%2F");
        let sep = if query.is_empty() { "" } else { "&" };
        self.get(&format!("/_page?path={path}{sep}{query}"), cookie).await.json()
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

    async fn patch(&self, cookie: &str, uri: &str, body: Value) -> Answer {
        let req = Request::patch(uri)
            .header("host", HOST)
            .header("origin", format!("http://{HOST}"))
            .header("content-type", "application/json")
            .header("cookie", cookie);
        call(&self.app, req.body(Body::from(body.to_string())).unwrap()).await
    }

    async fn folder(&self, cookie: &str, name: &str, parent: Option<Uuid>) -> Uuid {
        let made = self.act(cookie, "folders", "createFolder", json!([name, parent])).await;
        made["id"].as_str().unwrap_or_else(|| panic!("no folder: {made}")).parse().unwrap()
    }

    async fn set(&self, id: Uuid, assignments: &str) {
        let sql = format!(r#"update "uploads" set {assignments} where "id" = $1"#);
        sqlx::query(&sql).bind(id).execute(&self.pool).await.unwrap();
    }

    async fn views(&self, file: Uuid) -> i32 {
        sqlx::query_scalar(r#"select "views" from "uploads" where "id" = $1"#)
            .bind(file)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn folder_of(&self, file: Uuid) -> Option<Uuid> {
        sqlx::query_scalar(r#"select "folder_id" from "uploads" where "id" = $1"#)
            .bind(file)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array().unwrap().iter().map(|i| i[key].as_str().unwrap().to_string()).collect()
}

// ── Folders ─────────────────────────────────────────────────────────────────

/// "Tidy up loose files" into a folder whose name has no Latin letter or digit: such names
/// have no address of their own, so "Документы" was taken for "Фото" (both `folder`), and
/// "C++" for "C", and the files went there: `{"moved": 1, "folderName": "Фото"}`.
#[tokio::test]
async fn loose_files_go_into_the_folder_that_was_named() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let photos = w.folder(&ana, "Фото", None).await;
    let c = w.folder(&ana, "C", None).await;
    for (name, n) in [("Документы", 1), ("C++", 2)] {
        let file = w.file("ana", &format!("loose-{n}"), "loose.txt", "text/plain", None).await;
        let done = w.act(&ana, "folders", "moveUnfiledToFolder", json!([name])).await;
        assert_eq!((&done["moved"], &done["folderName"]), (&json!(1), &json!(name)));
        let folder = w.folder_of(file).await.unwrap();
        assert!(folder != photos && folder != c, "{name}");
        // A second time: the same folder, however the name is typed.
        let file = w.file("ana", &format!("again-{n}"), "again.txt", "text/plain", None).await;
        let done = w.act(&ana, "folders", "moveUnfiledToFolder", json!([name.to_lowercase()])).await;
        assert_eq!(done["folderName"], *name);
        assert_eq!(w.folder_of(file).await, Some(folder));
    }
    w.drop().await;
}

/// The open folder is deleted from the sidebar, and the panel asks for its page again. "Your
/// files" said "No files yet" over a full library, the explorer "Page not found"; a folder
/// that is no id at all was an error page.
#[tokio::test]
async fn the_page_of_a_folder_that_is_gone_leads_to_the_folders() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let bob = w.user("bob", "user").await;
    let (gone, stays) = (w.folder(&ana, "Gone", None).await, w.folder(&ana, "Stays", None).await);
    let theirs = w.folder(&bob, "Theirs", None).await;
    w.file("ana", "a", "a.png", "image/png", Some(gone)).await;
    w.act(&ana, "folders", "deleteFolder", json!([gone, "keep"])).await;
    for page in ["/dashboard", "/dashboard/folders"] {
        for folder in [gone.to_string(), theirs.to_string(), "abc".into()] {
            let answer = w.page(Some(&ana), &format!("{page}?folder={folder}")).await;
            assert_eq!(answer["redirect"], "/dashboard/folders", "{page} {folder}");
        }
        let open = w.page(Some(&ana), &format!("{page}?folder={stays}")).await;
        assert!(open["props"].is_object(), "{page}");
    }
    w.drop().await;
}

/// By name, as a person reads names. The database of the compose file compares bytes: every
/// capital before every small letter, and Polish letters after both (`Zebra`, `apple`, `łąka`).
#[tokio::test]
async fn names_are_in_the_order_of_the_alphabet() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let sorted = ["album", "łąka", "Ola", "Święta", "syrop", "Zdjęcia"];
    let mixed = ["Zdjęcia", "syrop", "łąka", "album", "Święta", "Ola"];
    for (n, name) in mixed.iter().enumerate() {
        w.folder(&ana, name, None).await;
        w.file("ana", &format!("f{n}"), &format!("{name}.png"), "image/png", None).await;
    }
    let page = w.page(Some(&ana), "/dashboard?all=1&sort=name").await;
    let files: Vec<String> = sorted.iter().map(|n| format!("{n}.png")).collect();
    assert_eq!(names(&page["props"]["items"], "filename"), files);
    assert_eq!(names(&page["layouts"]["(app)"]["sidebar"]["folders"], "name"), sorted);

    // A number is worth what it says: the tenth day stood before the second.
    let ola = w.user("ola", "user").await;
    for name in ["Dzień 10", "Dzień 2", "2026-1", "Dzien\u{301} 03", "Dzień 2 b", "2026-01-31", "Do"] {
        w.folder(&ola, name, None).await;
    }
    let page = w.page(Some(&ola), "/dashboard/folders").await;
    let sorted = ["2026-1", "2026-01-31", "Do", "Dzień 2", "Dzień 2 b", "Dzien\u{301} 03", "Dzień 10"];
    assert_eq!(names(&page["layouts"]["(app)"]["sidebar"]["folders"], "name"), sorted);
    w.drop().await;
}

/// The buttons above the files ("Images 2") lead to that many files. In a folder, in
/// "Unsorted" and beside a search they showed the numbers of the whole library.
#[tokio::test]
async fn the_kinds_are_counted_where_the_reader_is() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let folder = w.folder(&ana, "Docs", None).await;
    w.file("ana", "a", "holiday.png", "image/png", None).await;
    w.file("ana", "b", "beach.png", "image/png", None).await;
    w.file("ana", "c", "notes.txt", "text/plain", Some(folder)).await;
    w.file("ana", "d", "scan.png", "image/png", Some(folder)).await;
    for (query, images, documents) in [
        ("all=1", 3, 1),
        ("folder=none", 2, 0),
        (&*format!("folder={folder}"), 1, 1),
        // A kind that is chosen does not empty the other buttons.
        (&*format!("folder={folder}&kind=document"), 1, 1),
        ("all=1&search=holiday", 1, 0),
    ] {
        let page = w.page(Some(&ana), &format!("/dashboard?{query}")).await;
        let counts = &page["props"]["counts"];
        assert_eq!((&counts["image"], &counts["document"]), (&json!(images), &json!(documents)), "{query}");
        let sidebar = &page["layouts"]["(app)"]["sidebar"]["counts"];
        assert_eq!((&sidebar["image"], &sidebar["document"]), (&json!(3), &json!(1)), "{query}");
    }
    w.drop().await;
}

// ── What a stranger sees ────────────────────────────────────────────────────

/// The share window promises that a file with an end, a view limit or a password is never
/// listed; the folder, the profile and the album's ZIP had the first two. The tile of a
/// one-time picture is that picture made smaller: looking at the folder used the file up
/// (`views` 1 of 1), and its own link answered "not found".
#[tokio::test]
async fn a_public_folder_lists_no_file_with_a_limit() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let trip = w.folder(&ana, "Trip", None).await;
    w.act(&ana, "folders", "setFolderVisibility", json!([trip, true])).await;
    w.act(&ana, "account", "updatePublicProfile", json!([true])).await;
    for (code, limit) in [
        ("plain", r#""max_views" = null"#),
        ("once", r#""max_views" = 1"#),
        ("later", r#""expires_at" = now() + interval '1 day'"#),
        ("locked", r#""password_hash" = 'scrypt$x$y'"#),
        ("hidden", r#""published" = false"#),
        ("trashed", r#""deleted_at" = now()"#),
    ] {
        let id = w.file("ana", code, &format!("{code}.png"), "image/png", Some(trip)).await;
        w.set(id, limit).await;
    }
    let album = w.page(None, "/a/ana/trip").await;
    assert_eq!(names(&album["props"]["tiles"], "filename"), ["plain.png"]);
    let profile = w.page(None, "/u/ana").await;
    assert_eq!(names(&profile["props"]["items"], "filename"), ["plain.png"]);
    let zip = w.get("/a/ana/trip/zip", None).await.body;
    let inside = |name: &str| zip.windows(name.len()).any(|at| at == name.as_bytes());
    assert!(inside("plain.png") && !inside("once.png") && !inside("later.png"));
    w.drop().await;
}

/// Asked about a one-time video, `/api/link-info` said its moving tile "spends no view and
/// burns no one-time link". Fetching it did both.
#[tokio::test]
async fn link_info_says_what_a_thumbnail_costs() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    w.user("ana", "user").await;
    let clip = w.file("ana", "clip", "clip.mp4", "video/mp4", None).await;
    let ask = async || w.get(&format!("/api/link-info?url=http://{HOST}/ana/clip.mp4"), None).await.json();
    let open = ask().await;
    assert!(open["links"]["motionThumbnail"].is_string(), "{open}");
    assert!(open["notes"].to_string().contains("burns no one-time link"), "{open}");
    w.set(clip, r#""max_views" = 1"#).await;
    let once = ask().await;
    assert!(!once["notes"].to_string().contains("burns no one-time link"), "{once}");
    assert!(once["notes"].to_string().contains("or a thumbnail made of them, may consume it"), "{once}");
    assert_eq!(w.views(clip).await, 0);
    w.drop().await;
}

/// Where links leave the tag out, `/{code}/raw` leads to `/{tag}/{code}/raw`. It did so for a
/// private, an expired and a used-up file too: whoever tried "contract" learned that there is
/// one and whose it is, where every other address of that file says "not found".
#[tokio::test]
async fn an_address_without_the_tag_says_nothing_of_a_hidden_file() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    sqlx::query(r#"update "user" set "skip_tag_in_url" = true"#).execute(&w.pool).await.unwrap();
    for (code, state, shown) in [
        ("open", r#""published" = true"#, true),
        ("locked", r#""password_hash" = 'scrypt$x$y'"#, true),
        ("private", r#""published" = false"#, false),
        ("expired", r#""expires_at" = now() - interval '1 hour'"#, false),
        ("used", r#""max_views" = 1, "views" = 1"#, false),
        ("trashed", r#""deleted_at" = now()"#, false),
    ] {
        let id = w.file("ana", code, &format!("{code}.png"), "image/png", None).await;
        w.set(id, state).await;
        for action in ["raw.png?w=64", "download"] {
            let leads = |a: Answer| a.header("location");
            let to = Some(format!("/ana/{code}/{action}"));
            let stranger = leads(w.get(&format!("/{code}/{action}"), None).await);
            assert_eq!(stranger, to.clone().filter(|_| shown), "{code}/{action}");
            // Its owner is led to it.
            let owner = leads(w.get(&format!("/{code}/{action}"), Some(&ana)).await);
            assert_eq!(owner, to.filter(|_| code != "trashed"), "{code}/{action}");
        }
    }
    w.drop().await;
}

/// The desktop app follows no redirect (its token would go along). With "leave my tag out of
/// links" the addresses it was given were redirects: no thumbnail in its library, and
/// "Download" and "Download as" failed for every file.
#[tokio::test]
async fn a_program_is_given_addresses_that_lead_nowhere_else() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    w.file("ana", "pic", "pic.png", "image/png", None).await;
    w.file("ana", "clip", "clip.mp4", "video/mp4", None).await;
    w.file("ana", "bare", "bare", "text/plain", None).await;
    for skip in [false, true] {
        sqlx::query(r#"update "user" set "skip_tag_in_url" = $1"#).bind(skip).execute(&w.pool).await.unwrap();
        let listed = w.get("/api/uploads?sort=name", Some(&ana)).await.json();
        let site = format!("http://{HOST}");
        let links = |key: &str| {
            let of = |i: &Value| i[key].as_str().map(|l| l.replace(&site, ""));
            listed["items"].as_array().unwrap().iter().map(of).collect::<Vec<_>>()
        };
        let some = |l: &str| Some(l.to_string());
        // What is copied has the shape that was chosen, what is loaded has the tag.
        let copied =
            if skip { ["/bare", "/clip.mp4", "/pic.png"] } else { ["/ana/bare", "/ana/clip.mp4", "/ana/pic.png"] };
        assert_eq!(links("copyUrl"), copied.map(some));
        assert_eq!(links("baseUrl"), ["/ana/bare", "/ana/clip", "/ana/pic"].map(some));
        let (clip, pic) = ("/ana/clip/raw.mp4?w=480&h=480", "/ana/pic/raw.png?w=480&h=480");
        assert_eq!(links("thumbUrl"), [None, some(clip), some(pic)]);
        assert_eq!(links("motionThumbUrl"), [None, Some(format!("{clip}&motion=1")), None]);
        let file = w.get(&format!("{}/download", links("baseUrl")[2].as_ref().unwrap()), Some(&ana)).await;
        assert_eq!((file.status.as_u16(), &*file.text()), (200, "the bytes of pic"));
    }
    w.drop().await;
}

/// One request that makes a file public and gives it an address that is taken, reserved or no
/// address, or an end that is no date: the answer was the refusal, and the file was public.
#[tokio::test]
async fn a_change_that_is_refused_changes_nothing() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    let trip = w.folder(&ana, "Trip", None).await;
    w.file("ana", "taken", "other.png", "image/png", None).await;
    let file = w.file("ana", "mine", "mine.png", "image/png", None).await;
    w.set(file, r#""published" = false"#).await;
    let long = "x".repeat(1025);
    for (field, value, status) in [
        ("code", json!("taken"), 409),
        ("code", json!("api"), 409),
        ("code", json!("!!"), 400),
        ("expiresAt", json!("some day"), 400),
        ("password", json!(long), 400),
        ("filename", json!("a/b"), 400),
    ] {
        let mut change = json!({ "ids": [file], "published": true, "folderId": trip, "maxViews": 5 });
        change[field] = value;
        let answer = w.patch(&ana, "/api/uploads", change).await;
        assert_eq!(answer.status.as_u16(), status, "{field}: {}", answer.text());
        let now: (bool, Option<Uuid>, Option<i32>, String) =
            sqlx::query_as(r#"select "published", "folder_id", "max_views", "code" from "uploads" where "id" = $1"#)
                .bind(file)
                .fetch_one(&w.pool)
                .await
                .unwrap();
        assert_eq!(now, (false, None, None, "mine".to_string()), "{field}");
    }
    // A folder was renamed before it was found that it cannot go into itself.
    let change = json!({ "id": trip, "name": "Voyage", "parentId": trip });
    assert_eq!(w.patch(&ana, "/api/folders", change).await.status.as_u16(), 409);
    let listed = w.get("/api/folders", Some(&ana)).await.json();
    assert_eq!(names(&listed["folders"], "name"), ["Trip"]);

    let change = json!({ "ids": [file], "published": true, "folderId": trip, "code": "fresh", "expiresAt": null });
    let answer = w.patch(&ana, "/api/uploads", change).await.json();
    assert_eq!(
        (answer["affected"].as_i64(), answer["items"][0]["code"].as_str()),
        (Some(1), Some("fresh")),
        "{answer}"
    );
    assert_eq!(answer["items"][0]["published"], true);
    w.drop().await;
}

/// The panel on the home screen of a phone, and among the apps it shares with (`routes::install`).
#[tokio::test]
async fn the_panel_can_be_installed() {
    let Some(w) = World::new().await else { return eprintln!("skipped") };
    let ana = w.user("ana", "user").await;
    w.file("ana", "pic", "pic.png", "image/png", None).await;
    // A visitor of a file has nothing to install.
    for (page, cookie, can) in [("/dashboard", Some(&*ana), true), ("/login", None, true), ("/ana/pic", None, false)] {
        let answer = w.get(page, cookie).await;
        assert_eq!(answer.status.as_u16(), 200, "{page}");
        assert_eq!(answer.text().contains(r#"<link rel="manifest""#), can, "{page}");
    }

    let answer = w.get("/manifest.webmanifest", None).await;
    assert_eq!(answer.header("content-type").as_deref(), Some("application/manifest+json; charset=utf-8"));
    let manifest = answer.json();
    assert_eq!(manifest["shortcuts"][0]["name"], "Upload file");
    let polish = w.get("/manifest.webmanifest", Some("ml_locale=pl")).await.json();
    assert_eq!(polish["shortcuts"][0]["name"], "Wyślij plik");
    // A browser that finds an icon of another size than it was told installs nothing.
    for icon in manifest["icons"].as_array().unwrap() {
        let answer = w.get(icon["src"].as_str().unwrap(), None).await;
        let side = |at: usize| u32::from_be_bytes(answer.body[at..at + 4].try_into().unwrap());
        assert_eq!(icon["sizes"], format!("{}x{}", side(16), side(20)), "{icon}");
    }

    // What is shared goes to the worker of the browser. Before there is one it comes here.
    let share = manifest["share_target"]["action"].as_str().unwrap();
    let worker = w.get("/share-target.js", None).await;
    assert!(worker.header("content-type").unwrap().contains("javascript"));
    assert!(worker.text().contains(&format!("`{share}/")), "it keeps things elsewhere");
    let film = Request::post(share)
        .header("host", HOST)
        .header("content-type", "multipart/form-data; boundary=x")
        .body(Body::from(vec![b'x'; 3 << 20]))
        .unwrap();
    let answer = call(&w.app, film).await;
    assert_eq!(answer.status.as_u16(), 303);
    assert_eq!(answer.header("location").as_deref(), Some("/dashboard#share-again"));
    w.drop().await;
}
