//! The release channel end to end: `/api/releases/app`, `/download/app`, the
//! `releases` actions and the `/download` and `/dashboard/tokens` page loaders.
//!
//! The first two tests need no database (they prove what happens BEFORE one is
//! touched). The last runs only when `MODLIGHT_TEST_DATABASE_URL` points at a
//! server where the user may create databases (see tests/db_compat.rs); it
//! creates, migrates and drops its own database. The `(app)` layout loader is
//! another module's, so that test registers a stand-in for it in its own page
//! registry (the shared `pages::register_all` is untouched).

mod common;

use std::str::FromStr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Answer, call};
use modlight_server::api_scopes::TokenScope;
use modlight_server::api_token::create_api_token;
use modlight_server::auth::cookies::sign_cookie_value;
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::pages::{Layout, LayoutResult, PageCtx, PageRegistry, dashboard_tokens, download, root_layout};
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};

const SECRET: &str = "releases-test-secret-0123456789abcdef";
const ORIGIN: &str = "http://127.0.0.1:8421";

fn rpc(action: &str, args: Value, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::post(format!("/_rpc/releases/{action}"))
        .header("host", "127.0.0.1:8421")
        .header("origin", ORIGIN)
        .header("x-modlight-rpc", "1")
        .header("content-type", "application/json");
    if let Some(cookie) = cookie {
        req = req.header("cookie", cookie);
    }
    req.body(Body::from(args.to_string())).unwrap()
}

#[tokio::test]
async fn release_actions_check_admin_before_doing_anything() {
    // The database of `common::state()` cannot be reached: an action that did
    // any work before its guard would answer an error envelope, not the redirect.
    let app = App::new(common::state());
    for (action, args) in [
        ("loadRelease", json!([])),
        ("publishAppRelease", json!([{ "version": "1.0", "code": "abc" }])),
        ("unpublishAppRelease", json!([])),
    ] {
        let a = call(&app, rpc(action, args, None)).await;
        assert_eq!(a.status, StatusCode::OK, "{action}");
        assert_eq!(a.json(), json!({ "redirect": "/login" }), "{action}");
    }
}

#[tokio::test]
async fn publishing_authenticates_before_it_reads_the_body() {
    let app = App::new(common::state());
    let req = Request::post("/api/releases/app")
        .header("host", "127.0.0.1:8421")
        .header("content-type", "text/plain")
        .body(Body::from("x".repeat(100_000)))
        .unwrap();
    let a = call(&app, req).await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(a.header("content-type").as_deref(), Some("application/json"));
    assert_eq!(a.json(), json!({ "message": "Administrator credentials required." }));
}

// ── against a database ──────────────────────────────────────────────────────

struct TempDb {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
}

impl TempDb {
    async fn create(url: &str) -> TempDb {
        let admin = PgConnectOptions::from_str(url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_test_rel_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        TempDb { admin, name, pool }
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

/// A stand-in for the `(app)` layout loader: its gate only.
async fn app_layout_gate(ctx: PageCtx) -> LayoutResult {
    ctx.require_user().await?;
    Ok(json!({}))
}

fn app_with(pool: PgPool) -> App {
    let vars = [
        ("APP_URL", ORIGIN),
        ("NODE_ENV", "production"),
        ("SKIP_ENV_VALIDATION", "1"),
        ("AUTH_SECRET", SECRET),
        ("TRUST_PROXY", "true"),
    ];
    let map = vars.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
    let mut state = AppState::new(Config::from_env_map(&map).expect("config"), Paths::crate_dir(), pool).unwrap();
    let mut reg = PageRegistry::default();
    reg.layout(Layout::Root, root_layout::load);
    reg.layout(Layout::App, app_layout_gate);
    reg.page("/download", download::load);
    reg.page("/dashboard/tokens", dashboard_tokens::load);
    state.pages = Arc::new(reg);
    App::new(state)
}

async fn sql(pool: &PgPool, statement: &str) {
    sqlx::query(statement).execute(pool).await.unwrap_or_else(|e| panic!("{statement}: {e}"));
}

/// A session row for `user_id`, returned as its `Cookie` header.
async fn session_for(pool: &PgPool, user_id: &str, token: &str) -> String {
    sqlx::query(
        "insert into \"session\" (id, expires_at, token, updated_at, user_id) values ($1, (now() at time zone 'utc') + interval '7 days', $2, now() at time zone 'utc', $3)",
    )
    .bind(format!("s-{token}"))
    .bind(token)
    .bind(user_id)
    .execute(pool)
    .await
    .unwrap();
    format!("better-auth.session_token={}", sign_cookie_value(token, SECRET))
}

async fn get(app: &App, uri: &str, cookie: Option<&str>) -> Answer {
    let mut req = Request::get(uri).header("host", "127.0.0.1:8421");
    if let Some(cookie) = cookie {
        req = req.header("cookie", cookie);
    }
    call(app, req.body(Body::empty()).unwrap()).await
}

async fn post_release(app: &App, body: &str, content_type: &str, token: &str) -> Answer {
    let req = Request::post("/api/releases/app")
        .header("host", "127.0.0.1:8421")
        .header("content-type", content_type)
        .header("authorization", format!("Bearer {token}"))
        .header("x-real-ip", "203.0.113.7")
        .body(Body::from(body.to_string()))
        .unwrap();
    call(app, req).await
}

#[tokio::test]
async fn release_channel_against_a_database() {
    let Ok(url) = std::env::var("MODLIGHT_TEST_DATABASE_URL") else {
        eprintln!("MODLIGHT_TEST_DATABASE_URL is not set: skipping the database tests");
        return;
    };
    let db = TempDb::create(&url).await;
    let result = std::panic::AssertUnwindSafe(run(&db.pool));
    let outcome = futures_util::FutureExt::catch_unwind(result).await;
    db.drop().await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn run(pool: &PgPool) {
    modlight_server::db::migrate::run(pool, &Paths::crate_dir().migrations, true).await.unwrap();
    sql(pool, "insert into \"user\" (id, name, email, role, user_code, theme) values ('adm', 'Alicja Admin', 'alicja@example.test', 'admin', 'alicja', 'modern')").await;
    sql(pool, "insert into \"user\" (id, name, email, role, user_code, theme, preferred_domain) values ('usr', 'Bob Builder', 'bob@example.test', 'user', 'bob', 'modern', 'https://nope.example')").await;
    let digest = "ab".repeat(32);
    sql(pool, &format!("insert into uploads (owner_id, code, filename, ext, mime_type, size, storage_key, checksum, delete_token) values ('adm', 'saluy6', 'Modlight-0.7.0-setup-x64.exe', 'exe', 'application/octet-stream', 82317446, 'alicja/saluy6.exe', '{digest}', 'dt1')")).await;
    sql(pool, "insert into uploads (owner_id, code, filename, ext, mime_type, size, storage_key, published, delete_token) values ('adm', 'unpub1', 'x.exe', 'exe', 'application/octet-stream', 1, 'alicja/unpub1.exe', false, 'dt2')").await;
    let token = create_api_token(pool, "adm", "release script", TokenScope::Full).await.unwrap();
    create_api_token(pool, "usr", "ShareX", TokenScope::Upload).await.unwrap();
    let admin = session_for(pool, "adm", "admintoken0123456789abcdefghijkl").await;
    let user = session_for(pool, "usr", "usertoken0123456789abcdefghijklm").await;
    let app = app_with(pool.clone());

    // Nothing published.
    let a = get(&app, "/api/releases/app", None).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND);
    assert_eq!(a.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(a.json(), json!({ "name": "Modlight App", "message": "No release published." }));
    let a = get(&app, "/download/app", None).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND);
    assert_eq!(a.header("content-type").as_deref(), Some("text/plain; charset=utf-8"));
    assert_eq!(a.text(), "No release published yet.");
    let page = get(&app, "/_page?path=%2Fdownload", None).await.json();
    assert_eq!(page["props"], json!({ "release": null }));
    assert_eq!(page["meta"]["title"], "Modlight App - Modlight");
    assert_eq!(page["meta"]["description"], "Modlight App for Modlight.");

    // Publish by token; security fix 4 first.
    let body = json!({ "version": "v0.7.0", "code": " saluy6 ", "notes": "  Hi.  " }).to_string();
    let a = post_release(&app, &body, "text/plain", &token).await;
    assert_eq!(a.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(a.json(), json!({ "message": "Content-Type must be application/json." }));
    // ... and the size ceiling of every other JSON write endpoint (16 KiB).
    let huge = json!({ "version": "v0.7.0", "code": "saluy6", "notes": "x".repeat(20 * 1024) }).to_string();
    let a = post_release(&app, &huge, "application/json", &token).await;
    assert_eq!(a.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", a.text());
    let a = post_release(&app, &body, "application/json", &token).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text());
    assert_eq!(a.header("cache-control").as_deref(), Some("no-store"));
    let manifest = a.json();
    assert_eq!(manifest["url"], "http://127.0.0.1:8421/alicja/saluy6/raw.exe");
    assert_eq!(manifest["version"], "0.7.0");
    assert_eq!(manifest["notes"], "Hi.");
    assert_eq!(manifest["sha256"], digest);
    let audit: (String, Value, String) =
        sqlx::query_as("select user_id, detail, ip from audit_log where action = 'release.published'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        audit,
        (
            "adm".to_string(),
            json!({ "by": "adm", "byEmail": "alicja@example.test", "version": "0.7.0", "code": " saluy6 " }),
            "203.0.113.7".to_string()
        )
    );
    let a = post_release(&app, &json!({ "version": "1.0", "code": "unpub1" }).to_string(), "application/json", &token)
        .await;
    assert_eq!(a.status, StatusCode::BAD_REQUEST);
    assert_eq!(a.json()["reason"], "not-public");

    // Published.
    let a = get(&app, "/api/releases/app", None).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.header("cache-control").as_deref(), Some("public, max-age=300"));
    assert_eq!(a.json(), manifest);
    let a = get(&app, "/download/app", None).await;
    assert_eq!(a.status, StatusCode::FOUND);
    assert_eq!(a.header("location").as_deref(), Some("http://127.0.0.1:8421/alicja/saluy6/raw.exe"));
    assert_eq!(a.header("cache-control").as_deref(), Some("public, max-age=60"));
    assert_eq!(a.header("x-release-version").as_deref(), Some("0.7.0"));
    assert_eq!(a.header("x-release-sha256").as_deref(), Some(digest.as_str()));
    let page = get(&app, "/_page?path=%2Fdownload", None).await.json();
    assert_eq!(page["props"]["release"], manifest);
    assert_eq!(page["meta"]["description"], "Download Modlight App 0.7.0 for Modlight.");

    // The Integrations page of a user whose preferred domain is not configured.
    let page = get(&app, "/_page?path=%2Fdashboard%2Ftokens", Some(&user)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text());
    let page = page.json();
    assert_eq!(page["meta"]["title"], "Integrations - Modlight");
    // Its title stayed English in the Polish panel, as those of the profile and the
    // administration did.
    let polish = format!("{user}; ml_locale=pl");
    let translated = get(&app, "/_page?path=%2Fdashboard%2Ftokens", Some(&polish)).await.json();
    assert_eq!(translated["meta"]["title"], "Integracje - Modlight");
    let props = &page["props"];
    assert_eq!(props["appUrl"], ORIGIN);
    assert_eq!(props["username"], "Bob");
    assert_eq!(props["user"], json!({ "userCode": "bob", "name": "Bob Builder", "email": "bob@example.test" }));
    assert_eq!(props["release"], manifest);
    let tokens = props["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 1);
    let keys: Vec<&String> = tokens[0].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["id", "name", "scope", "preview", "createdAt", "lastUsedAt", "revokedAt"]);
    assert_eq!(tokens[0]["scope"], "upload");
    assert!(tokens[0]["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        get(&app, "/_page?path=%2Fdashboard%2Ftokens", None).await.json()["redirect"],
        "/login?next=%2Fdashboard%2Ftokens"
    );

    // The actions.
    let a = call(&app, rpc("publishAppRelease", json!([{ "version": "1.0", "code": "saluy6" }]), Some(&user))).await;
    assert_eq!(a.json(), json!({ "redirect": "/dashboard" }));
    let link = "https://h.example/alicja/saluy6.exe?x=1";
    let a = call(&app, rpc("publishAppRelease", json!([{ "version": "0.7.1", "code": link }]), Some(&admin))).await;
    assert_eq!(
        a.json(),
        json!({ "ok": { "ok": false, "reason": "version-mismatch", "fileVersion": "0.7.0", "filename": "Modlight-0.7.0-setup-x64.exe" } })
    );
    let args = json!([{ "version": "0.7.1", "code": link, "allowVersionMismatch": true }]);
    let a = call(&app, rpc("publishAppRelease", args, Some(&admin))).await.json();
    assert_eq!(a["ok"]["ok"], true);
    assert_eq!(a["ok"]["manifest"]["version"], "0.7.1");
    assert_eq!(a["revalidate"], true);
    let a = call(&app, rpc("loadRelease", json!([]), Some(&admin))).await.json();
    assert_eq!(a["ok"]["appName"], "Modlight App");
    assert_eq!(a["ok"]["manifest"]["version"], "0.7.1");
    let a = call(&app, rpc("unpublishAppRelease", json!([]), Some(&admin))).await.json();
    assert_eq!(a, json!({ "ok": { "ok": true }, "revalidate": true }));
    assert_eq!(get(&app, "/api/releases/app", None).await.status, StatusCode::NOT_FOUND);
    let stored: Option<Option<String>> =
        sqlx::query_scalar("select value from settings where key = 'release_app'").fetch_optional(pool).await.unwrap();
    assert_eq!(stored, Some(None), "unpublishing keeps the row with a NULL value");
}

/// The channel pointed at a CODE, and a code is free again once its file is renamed or
/// deleted for good: any account could then give one of its own files that code, and every
/// installed app was offered it, with its digest, as the update.
#[tokio::test]
async fn a_release_is_the_file_it_was_published_from() {
    let Ok(url) = std::env::var("MODLIGHT_TEST_DATABASE_URL") else {
        eprintln!("MODLIGHT_TEST_DATABASE_URL is not set: skipping the database tests");
        return;
    };
    let db = TempDb::create(&url).await;
    let result = std::panic::AssertUnwindSafe(a_code_that_changed_hands(&db.pool));
    let outcome = futures_util::FutureExt::catch_unwind(result).await;
    db.drop().await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn a_code_that_changed_hands(pool: &PgPool) {
    modlight_server::db::migrate::run(pool, &Paths::crate_dir().migrations, true).await.unwrap();
    for (id, role) in [("adm", "admin"), ("mal", "user")] {
        sql(pool, &format!("insert into \"user\" (id, name, email, role, user_code, theme) values ('{id}', '{id}', '{id}@example.test', '{role}', '{id}', 'modern')")).await;
    }
    let insert = |owner: &str, code: &str| {
        format!(
            "insert into uploads (owner_id, code, filename, ext, mime_type, size, storage_key, delete_token) \
             values ('{owner}', '{code}', 'Modlight-0.7.0-setup-x64.exe', 'exe', 'application/octet-stream', 1, \
             '{owner}/{code}-{}.exe', 'dt-{owner}-{code}')",
            rand::random::<u32>()
        )
    };
    let token = create_api_token(pool, "adm", "release script", TokenScope::Full).await.unwrap();
    let app = app_with(pool.clone());
    sql(pool, &insert("adm", "rel1")).await;
    let body = json!({ "version": "0.7.0", "code": "rel1" }).to_string();
    let a = post_release(&app, &body, "application/json", &token).await;
    assert!(a.status.is_success(), "{}", a.text());

    // Renamed, and somebody else takes the code.
    sql(pool, "update uploads set code = 'moved1' where code = 'rel1'").await;
    sql(pool, &insert("mal", "rel1")).await;
    let a = get(&app, "/api/releases/app", None).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text());
    assert_eq!(a.json()["url"], format!("{ORIGIN}/adm/moved1/raw.exe"));
    // Deleted for good: no release, not theirs.
    sql(pool, "delete from uploads where code = 'moved1'").await;
    assert_eq!(get(&app, "/api/releases/app", None).await.status, StatusCode::NOT_FOUND);

    // A pointer from before it named the file goes by its code, and only to an
    // administrator's.
    let old = |code: &str| {
        format!("update settings set value = '{{\"version\":\"0.7.0\",\"code\":\"{code}\"}}' where key = 'release_app'")
    };
    sql(pool, &old("rel1")).await;
    assert_eq!(get(&app, "/api/releases/app", None).await.status, StatusCode::NOT_FOUND);
    sql(pool, &insert("adm", "old1")).await;
    sql(pool, &old("old1")).await;
    assert_eq!(get(&app, "/api/releases/app", None).await.json()["url"], format!("{ORIGIN}/adm/old1/raw.exe"));
}

/// srv-auth hunt NF-2: an upload installed copies could not fetch (encrypted,
/// its owner's file vault on, or a view limit) is refused with its own reason
/// and nothing is published; a release whose owner turns file encryption on
/// afterwards reads as "no release" instead of a manifest every updater fails on.
#[tokio::test]
async fn the_channel_refuses_uploads_installed_copies_could_not_fetch() {
    let Ok(url) = std::env::var("MODLIGHT_TEST_DATABASE_URL") else {
        eprintln!("MODLIGHT_TEST_DATABASE_URL is not set: skipping the database tests");
        return;
    };
    let db = TempDb::create(&url).await;
    let result = std::panic::AssertUnwindSafe(refuses_undownloadable(&db.pool));
    let outcome = futures_util::FutureExt::catch_unwind(result).await;
    db.drop().await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn refuses_undownloadable(pool: &PgPool) {
    modlight_server::db::migrate::run(pool, &Paths::crate_dir().migrations, true).await.unwrap();
    sql(pool, "insert into \"user\" (id, name, email, role, user_code, theme) values ('adm', 'Alicja Admin', 'alicja@example.test', 'admin', 'alicja', 'modern')").await;
    sql(pool, "insert into \"user\" (id, name, email, role, user_code, theme) values ('enc', 'Ewa', 'ewa@example.test', 'user', 'ewa', 'modern')").await;
    let insert = |owner: &str, code: &str, extra_cols: &str, extra_vals: &str| {
        format!(
            "insert into uploads (owner_id, code, filename, ext, mime_type, size, storage_key, delete_token{extra_cols}) \
             values ('{owner}', '{code}', 'Modlight-0.7.0-setup-x64.exe', 'exe', 'application/octet-stream', 1, \
             '{owner}/{code}.exe', 'dt-{code}'{extra_vals})"
        )
    };
    sql(pool, &insert("adm", "limit1", ", max_views", ", 5")).await;
    sql(pool, &insert("adm", "cipher1", ", encryption", ", 'v1'")).await;
    sql(pool, &insert("enc", "vault1", "", "")).await;
    sql(pool, &insert("adm", "plain1", "", "")).await;
    let token = create_api_token(pool, "adm", "release script", TokenScope::Full).await.unwrap();
    let admin = session_for(pool, "adm", "admintoken0123456789abcdefghijkl").await;
    let app = app_with(pool.clone());

    // The owner of `vault1` has file encryption on.
    sql(pool, "insert into file_vaults (user_id, state, public_key, public_key_mac, wrapped_key, kdf_salt, kdf_memory_kib, kdf_iterations, kdf_parallelism) values ('enc', 'on', '\\x00', '\\x00', '\\x00', '\\x00', 1, 1, 1)").await;

    for (code, reason) in [("limit1", "view-limited"), ("cipher1", "encrypted"), ("vault1", "encrypted")] {
        let body = json!({ "version": "0.7.0", "code": code }).to_string();
        let a = post_release(&app, &body, "application/json", &token).await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST, "{code}: {}", a.text());
        assert_eq!(a.json()["reason"], reason, "{code}");
        assert!(a.json()["message"].as_str().unwrap().len() > 20, "{code}: a sentence, not a code");
        // The panel's action answers the same reason (its toast reads release.errors.<reason>).
        let args = json!([{ "version": "0.7.0", "code": code }]);
        let r = call(&app, rpc("publishAppRelease", args, Some(&admin))).await.json();
        assert_eq!(r["ok"], json!({ "ok": false, "reason": reason }), "{code}");
    }
    let stored: Option<Option<String>> =
        sqlx::query_scalar("select value from settings where key = 'release_app'").fetch_optional(pool).await.unwrap();
    assert_eq!(stored.flatten(), None, "nothing was published");

    // A plain upload publishes; when its owner later turns encryption on, the
    // manifest goes away rather than pointing every updater at a 401.
    let body = json!({ "version": "0.7.0", "code": "plain1" }).to_string();
    assert_eq!(post_release(&app, &body, "application/json", &token).await.status, StatusCode::OK);
    assert_eq!(get(&app, "/api/releases/app", None).await.status, StatusCode::OK);
    sql(pool, "insert into file_vaults (user_id, state, public_key, public_key_mac, wrapped_key, kdf_salt, kdf_memory_kib, kdf_iterations, kdf_parallelism) values ('adm', 'encrypting', '\\x00', '\\x00', '\\x00', '\\x00', 1, 1, 1)").await;
    assert_eq!(get(&app, "/api/releases/app", None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/download/app", None).await.status, StatusCode::NOT_FOUND);
}

/// "Publish" of a file that expires, or whose account was deleted, was refused ("not
/// public"), but the channel had been pointed at it by then: the release that worked was
/// gone, and every installed copy that asked for updates heard there was none.
#[tokio::test]
async fn a_refused_release_leaves_the_last_one() {
    let Ok(url) = std::env::var("MODLIGHT_TEST_DATABASE_URL") else {
        eprintln!("MODLIGHT_TEST_DATABASE_URL is not set: skipping the database tests");
        return;
    };
    let db = TempDb::create(&url).await;
    let result = std::panic::AssertUnwindSafe(refused_and_the_last_one_stays(&db.pool));
    let outcome = futures_util::FutureExt::catch_unwind(result).await;
    db.drop().await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn refused_and_the_last_one_stays(pool: &PgPool) {
    modlight_server::db::migrate::run(pool, &Paths::crate_dir().migrations, true).await.unwrap();
    sql(pool, "insert into \"user\" (id, name, email, role, user_code, theme) values ('adm', 'Alicja Admin', 'alicja@example.test', 'admin', 'alicja', 'modern')").await;
    let insert = |code: &str, owner: &str, expires: &str| {
        format!(
            "insert into uploads (owner_id, code, filename, ext, mime_type, size, storage_key, delete_token, expires_at) \
             values ({owner}, '{code}', 'Modlight-setup.exe', 'exe', 'application/octet-stream', 1, '{code}.exe', 'dt-{code}', {expires})"
        )
    };
    sql(pool, &insert("works1", "'adm'", "null")).await;
    sql(pool, &insert("ends01", "'adm'", "now() + interval '7 days'")).await;
    sql(pool, &insert("orph01", "null", "null")).await;
    let token = create_api_token(pool, "adm", "release script", TokenScope::Full).await.unwrap();
    let admin = session_for(pool, "adm", "admintoken0123456789abcdefghijkl").await;
    let app = app_with(pool.clone());

    let refused = |code: &str| json!({ "version": "0.8.0", "code": code }).to_string();
    let body = json!({ "version": "0.7.0", "code": "works1" }).to_string();
    assert_eq!(post_release(&app, &body, "application/json", &token).await.status, StatusCode::OK);
    let working = get(&app, "/api/releases/app", None).await.json();
    assert_eq!(working["version"], "0.7.0");
    for code in ["ends01", "orph01"] {
        // From a script, and from the panel.
        let a = post_release(&app, &refused(code), "application/json", &token).await;
        assert_eq!((a.status, &a.json()["reason"]), (StatusCode::BAD_REQUEST, &json!("not-public")), "{code}");
        let args = json!([{ "version": "0.8.0", "code": code }]);
        let r = call(&app, rpc("publishAppRelease", args, Some(&admin))).await.json();
        assert_eq!(r["ok"], json!({ "ok": false, "reason": "not-public" }), "{code}");
        let now = get(&app, "/api/releases/app", None).await;
        assert_eq!(now.status, StatusCode::OK, "{code}: refused, and the release that worked is gone");
        assert_eq!(now.json(), working, "{code}");
    }

    // Nothing published: nothing is after a refusal either.
    assert_eq!(call(&app, rpc("unpublishAppRelease", json!([]), Some(&admin))).await.json()["ok"]["ok"], true);
    let a = post_release(&app, &refused("ends01"), "application/json", &token).await;
    assert_eq!(a.status, StatusCode::BAD_REQUEST);
    let stored = "select value from settings where key = 'release_app'";
    let kept: Option<Option<String>> = sqlx::query_scalar(stored).fetch_optional(pool).await.unwrap();
    assert_eq!(kept.flatten(), None);
}
