//! What a review of 2026-12-23 found by using accounts, invitations, file passwords,
//! public folders and the administration, end to end against a real PostgreSQL.
//!
//! Runs only when `MODLIGHT_TEST_DATABASE_URL` names a server where the user may create
//! databases (see tests/db_compat.rs).

mod common;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Answer, call};
use modlight_server::config::Config;
use modlight_server::http::App;
use modlight_server::paths::Paths;
use modlight_server::state::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};

const HOST: &str = "127.0.0.1:8421";
const SECOND: &str = "panel.example.test";
const PASSWORD: &str = "correct horse battery";

/// What the mail server below took: recipient and text.
static MAILS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// A mail server of the tests' own, one for the whole program, because the server keeps one
/// picture of its mail settings per process. It refuses recipients that begin with "refused".
fn mail_server() -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    *PORT.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                std::thread::spawn(move || take_mail(client));
            }
        });
        port
    })
}

fn take_mail(client: TcpStream) {
    let mut out = client.try_clone().unwrap();
    let mut input = BufReader::new(client);
    let mut next = move || {
        let mut line = String::new();
        input.read_line(&mut line).ok().filter(|n| *n > 0).map(|_| line)
    };
    let _ = out.write_all(b"220 sink\r\n");
    let mut to = String::new();
    while let Some(line) = next() {
        let answer = match line.trim_end() {
            "QUIT" => return,
            "DATA" => {
                let _ = out.write_all(b"354 go on\r\n");
                let text: String = std::iter::from_fn(|| next().filter(|l| l != ".\r\n")).collect();
                MAILS.lock().unwrap().push((to.clone(), text));
                "250 taken"
            }
            rcpt if rcpt.starts_with("RCPT TO") => {
                to = rcpt.split(['<', '>']).nth(1).unwrap_or_default().to_string();
                if to.starts_with("refused") { "550 no such mailbox" } else { "250 ok" }
            }
            _ => "250 ok",
        };
        let _ = out.write_all(format!("{answer}\r\n").as_bytes());
    }
}

/// The subjects of the mails to `address`, in the order they came.
fn subjects(address: &str) -> Vec<String> {
    use base64::Engine;
    let read = |word: &str| match word.strip_prefix("=?utf-8?b?").and_then(|w| w.strip_suffix("?=")) {
        Some(w) => String::from_utf8(base64::engine::general_purpose::STANDARD.decode(w).unwrap()).unwrap(),
        None => word.to_string(),
    };
    let mails = MAILS.lock().unwrap();
    let texts = mails.iter().filter(|(to, _)| to == address).map(|(_, text)| text.replace("\r\n ", " "));
    texts
        .map(|text| {
            let line = text.lines().find_map(|l| l.strip_prefix("Subject: ")).unwrap();
            line.split(' ').map(read).collect::<Vec<_>>().join(" ")
        })
        .collect()
}

struct Bench {
    admin: PgConnectOptions,
    name: String,
    db: PgPool,
    state: AppState,
    app: App,
    root: tempfile::TempDir,
}

impl Bench {
    async fn new() -> Option<Bench> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_accounts_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let db = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        modlight_server::db::migrate::run(&db, &Paths::crate_dir().migrations, false).await.expect("migrate");
        let root = tempfile::tempdir().unwrap();
        let dir = |n: &str| {
            let d = root.path().join(n);
            std::fs::create_dir_all(&d).unwrap();
            d.to_string_lossy().into_owned()
        };
        let vars = [
            ("APP_URL", format!("http://{HOST}")),
            ("APP_DOMAINS", format!("http://{SECOND}")),
            ("NODE_ENV", "production".into()),
            ("SKIP_ENV_VALIDATION", "1".into()),
            ("AUTH_SECRET", "accounts-and-links-test-secret-0123456789abcdef".into()),
            ("STORAGE_LOCAL_PATH", dir("storage")),
            ("UPLOAD_TMP_PATH", dir("tmp")),
            ("TUS_TMP_PATH", dir("tus")),
            ("SMTP_HOST", "127.0.0.1".into()),
            ("SMTP_PORT", mail_server().to_string()),
            ("SMTP_SECURITY", "none".into()),
            ("MAIL_FROM", "panel@example.test".into()),
        ];
        let vars = vars.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let mut state = AppState::new(Config::from_env_map(&vars).unwrap(), Paths::crate_dir(), db.clone()).unwrap();
        state.storage = modlight_server::storage::Storage::with_driver(Arc::new(
            modlight_server::storage::local::LocalDriver::new(root.path().join("storage").to_str().unwrap()),
        ));
        Some(Bench { admin, name, db, app: App::new(state.clone()), state, root })
    }

    async fn done(self) {
        self.db.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.name))
                .execute(&mut conn)
                .await;
        }
    }

    /// An account that signs in with [`PASSWORD`]; its tag is its id.
    async fn user(&self, id: &str, role: &str) {
        self.user_without_password(id, role).await;
        let hash = modlight_server::auth::password::hash_password(PASSWORD).await.unwrap();
        sqlx::query(
            r#"insert into "account" ("id", "account_id", "provider_id", "user_id", "password", "created_at", "updated_at")
               values ($1, $1, 'credential', $1, $2, now(), now())"#,
        )
        .bind(id)
        .bind(hash)
        .execute(&self.db)
        .await
        .unwrap();
    }

    async fn user_without_password(&self, id: &str, role: &str) {
        sqlx::query(
            r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role", "theme", "max_quota")
               values ($1, $1, $1 || '@example.test', true, now(), now(), $1, $2, 'modern', -1)"#,
        )
        .bind(id)
        .bind(role)
        .execute(&self.db)
        .await
        .unwrap();
    }

    /// A text file of `owner` in storage; returns its id.
    async fn file(&self, owner: &str, code: &str) -> String {
        let key = format!("{owner}/{code}.txt");
        self.store(&key);
        let id: uuid::Uuid = sqlx::query_scalar(
            r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "kind", "mime_type", "size", "storage_key", "published", "delete_token")
               values ($1, $2, $2 || '.txt', 'txt', 'file', 'text/plain', 5, $3, true, $2 || '-del') returning "id""#,
        )
        .bind(owner)
        .bind(code)
        .bind(&key)
        .fetch_one(&self.db)
        .await
        .unwrap();
        id.to_string()
    }

    fn store(&self, key: &str) -> PathBuf {
        let path = self.root.path().join("storage").join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"hello").unwrap();
        path
    }

    async fn scalar(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }

    async fn signed_in(&self, id: &str, ip: &str) -> Browser<'_> {
        let mut b = Browser::new(self, ip);
        assert_eq!(b.sign_in(id, PASSWORD).await, "ok", "{id} signs in");
        b
    }
}

macro_rules! bench {
    () => {
        match Bench::new().await {
            Some(b) => b,
            None => {
                eprintln!("MODLIGHT_TEST_DATABASE_URL not set: skipped");
                return;
            }
        }
    };
}

/// One browser: an address and its cookies.
struct Browser<'a> {
    bench: &'a Bench,
    ip: String,
    host: &'static str,
    /// `Accept-Language`
    language: &'static str,
    /// `User-Agent`
    agent: &'static str,
    cookies: BTreeMap<String, String>,
}

impl<'a> Browser<'a> {
    fn new(bench: &'a Bench, ip: &str) -> Browser<'a> {
        Browser { bench, ip: ip.into(), host: HOST, language: "en", agent: "Mozilla/5.0", cookies: BTreeMap::new() }
    }

    async fn send(&mut self, req: axum::http::request::Builder, body: Body) -> Answer {
        let cookie = self.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
        let mut req = req.header("host", self.host).header("x-real-ip", &self.ip).header("user-agent", self.agent);
        req = req.header("accept-language", self.language);
        if !cookie.is_empty() {
            req = req.header("cookie", cookie);
        }
        let answer = call(&self.bench.app, req.body(body).unwrap()).await;
        for set in answer.headers.get_all("set-cookie") {
            let pair = set.to_str().unwrap().split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            if value.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.into(), value.into());
            }
        }
        answer
    }

    async fn get(&mut self, path: &str) -> Answer {
        self.send(Request::get(path), Body::empty()).await
    }

    async fn head(&mut self, path: &str) -> Answer {
        self.send(Request::head(path), Body::empty()).await
    }

    async fn post(&mut self, path: &str, body: Value) -> Answer {
        let origin = format!("http://{}", self.host);
        let req = Request::post(path)
            .header("origin", origin)
            .header("content-type", "application/json")
            .header("x-modlight-rpc", "1");
        self.send(req, Body::from(body.to_string())).await
    }

    /// What the action returned.
    async fn rpc(&mut self, action: &str, args: Value) -> Value {
        let a = self.post(&format!("/_rpc/{action}"), args).await;
        let body = a.json();
        body.get("ok").cloned().unwrap_or_else(|| panic!("{action}: {body}"))
    }

    async fn sign_in(&mut self, id: &str, password: &str) -> String {
        let r =
            self.rpc("login-identifier/signInWithIdentifier", json!([format!("{id}@example.test"), password])).await;
        r["status"].as_str().unwrap().to_string()
    }
}

/// The dialog says "The old address stops working immediately.", but a "forgotten
/// password" link sent to it before the change still set the account's password.
#[tokio::test]
async fn a_reset_link_sent_to_the_old_address_stops_working() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user("bob", "user").await;
    let mut chief = bench.signed_in("chief", "192.0.2.1").await;
    let token = "AbCdEfGhIjKlMnOpQrStUvWx";
    sqlx::query(
        r#"insert into "verification" ("id", "identifier", "value", "expires_at", "created_at", "updated_at")
           values ('v1', 'reset-password:' || $1, 'bob', now() + interval '1 hour', now(), now())"#,
    )
    .bind(token)
    .execute(&bench.db)
    .await
    .unwrap();
    let r = chief.rpc("admin/updateUserAccount", json!(["bob", { "email": "bob.new@example.test" }])).await;
    assert_eq!(r["ok"], true, "{r}");
    let mut old_mailbox = Browser::new(&bench, "192.0.2.2");
    let r = old_mailbox
        .post("/api/auth/reset-password", json!({ "token": token, "newPassword": "taken over by the old address" }))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "the link sent to the old address still works: {}", r.text());
    bench.done().await;
}

/// A password set by hand left the account "Invited" and the invitation good for the rest
/// of its seven days: whoever had the mail replaced the administrator's password.
#[tokio::test]
async fn a_password_set_by_an_administrator_ends_the_invitation() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user_without_password("eve", "user").await;
    let mut chief = bench.signed_in("chief", "192.0.2.3").await;
    modlight_server::invites::create_invite(&bench.db, "eve").await.unwrap();
    let r = chief.rpc("admin/updateUserAccount", json!(["eve", { "newPassword": "set by the administrator" }])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(!modlight_server::invites::has_pending_invite(&bench.db, "eve").await.unwrap(), "still invited");
    bench.done().await;
}

/// "The old password stops working everywhere, including for people who ticked remember
/// me", says the panel; whoever had unlocked the file kept getting in for a day.
#[tokio::test]
async fn a_new_password_on_a_file_shuts_out_who_knew_the_old_one() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let id = bench.file("bob", "secret1").await;
    let mut bob = bench.signed_in("bob", "192.0.2.10").await;
    let mut visitor = Browser::new(&bench, "192.0.2.11");
    bob.rpc("uploads/setUploadPassword", json!([id, "first password"])).await;
    assert_eq!(visitor.get("/bob/secret1/raw").await.status, StatusCode::UNAUTHORIZED);
    let r = visitor.rpc("unlock/verifyMediaPassword", json!([id, "first password", true])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(visitor.get("/bob/secret1/raw").await.status, StatusCode::OK);

    bob.rpc("uploads/setUploadPassword", json!([id, "second password"])).await;
    assert_eq!(visitor.get("/bob/secret1/raw").await.status, StatusCode::UNAUTHORIZED, "the old password still opens");
    let r = visitor.rpc("unlock/verifyMediaPassword", json!([id, "second password", true])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(visitor.get("/bob/secret1/raw").await.status, StatusCode::OK);
    bench.done().await;
}

/// "Remember this file for 30 days" set a cookie for 30 days with a token good for one.
#[tokio::test]
async fn a_remembered_file_stays_open_as_long_as_the_page_says() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let id = bench.file("bob", "secret2").await;
    let mut bob = bench.signed_in("bob", "192.0.2.12").await;
    let mut visitor = Browser::new(&bench, "192.0.2.13");
    bob.rpc("uploads/setUploadPassword", json!([id, "first password"])).await;
    let r = visitor.rpc("unlock/verifyMediaPassword", json!([id, "first password", true])).await;
    assert_eq!(r["remembered"], "file", "{r}");
    let token = &visitor.cookies[&format!("ml_unlock_{id}")];
    let until: i64 = token.split('.').next().unwrap().parse().unwrap();
    let days = (until - modlight_server::db::types::JsDate::now().millis() / 1000) / 86_400;
    assert!(days >= 29, "the token inside is good for {days} days");
    bench.done().await;
}

/// The panel is served on every address of APP_DOMAINS, and people sign in there; the
/// account's own requests answered "Invalid origin" on all but APP_URL.
#[tokio::test]
async fn the_account_works_on_every_address_of_the_panel() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut bob = Browser { host: SECOND, ..Browser::new(&bench, "192.0.2.20") };
    assert_eq!(bob.sign_in("bob", PASSWORD).await, "ok");
    let r = bob
        .post("/api/auth/change-password", json!({ "currentPassword": PASSWORD, "newPassword": "another good one" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = bob.post("/api/auth/sign-out", json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Any other site still is nobody's panel.
    let mut bob = Browser::new(&bench, "192.0.2.21");
    assert_eq!(bob.sign_in("bob", "another good one").await, "ok");
    bob.host = "evil.example.test";
    assert_eq!(bob.post("/api/auth/sign-out", json!({})).await.status, StatusCode::FORBIDDEN);
    bench.done().await;
}

/// "Enable" in a tab opened before 2FA was switched on replaced the authenticator and
/// the backup codes at once, without asking for a code from the new one.
#[tokio::test]
async fn two_factor_is_not_replaced_from_a_stale_tab() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.30").await;
    let first = bob.post("/api/auth/two-factor/enable", json!({ "password": PASSWORD })).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    // Until a code has confirmed it, starting over is fine.
    let again = bob.post("/api/auth/two-factor/enable", json!({ "password": PASSWORD })).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.text());

    sqlx::raw_sql(
        r#"update "two_factor" set "verified" = true where "user_id" = 'bob';
           update "user" set "two_factor_enabled" = true where "id" = 'bob'"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let secret = r#"select "secret" from "two_factor" where "user_id" = 'bob'"#;
    let before: String = sqlx::query_scalar(secret).fetch_one(&bench.db).await.unwrap();
    let stale = bob.post("/api/auth/two-factor/enable", json!({ "password": PASSWORD })).await;
    let after: String = sqlx::query_scalar(secret).fetch_one(&bench.db).await.unwrap();
    assert_eq!(before, after, "the authenticator was replaced: {}", stale.text());
    assert_eq!(stale.status, StatusCode::BAD_REQUEST);
    bench.done().await;
}

/// Switching 2FA off forgot the browser it was done in and no other: with 2FA on again,
/// a phone or a laptop trusted before still signed in with the password alone.
#[tokio::test]
async fn switching_two_factor_off_forgets_every_trusted_device() {
    let bench = bench!();
    bench.user("bob", "user").await;
    bench.user("zoe", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.31").await;
    sqlx::raw_sql(
        r#"update "user" set "two_factor_enabled" = true where "id" = 'bob';
           insert into "verification" ("id", "identifier", "value", "expires_at", "created_at", "updated_at") values
             ('t1', 'trust-device-laptop', 'bob', now() + interval '30 days', now(), now()),
             ('t2', 'trust-device-phone', 'bob', now() + interval '30 days', now(), now()),
             ('t3', 'trust-device-other', 'zoe', now() + interval '30 days', now(), now())"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let off = bob.post("/api/auth/two-factor/disable", json!({ "password": PASSWORD })).await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.text());
    let trusted = r#"select count(*) from "verification" where "identifier" like 'trust-device-%' and "value" = "#;
    assert_eq!(bench.scalar(&format!("{trusted}'bob'")).await, 0, "a device is still trusted");
    assert_eq!(bench.scalar(&format!("{trusted}'zoe'")).await, 1, "somebody else's device");
    bench.done().await;
}

/// Ten people behind one address who signed in with the right password shut the
/// eleventh out for a quarter of an hour. Misses are limited as before.
#[tokio::test]
async fn right_passwords_do_not_use_up_the_attempts_of_an_address() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut office = Browser::new(&bench, "192.0.2.40");
    for i in 1..=12 {
        assert_eq!(office.sign_in("bob", PASSWORD).await, "ok", "sign-in {i}");
    }
    for i in 1..=10 {
        assert_eq!(office.sign_in("bob", "a wrong password").await, "invalid", "miss {i}");
    }
    assert_eq!(office.sign_in("bob", "a wrong password").await, "rate-limited");
    assert_eq!(office.sign_in("bob", PASSWORD).await, "rate-limited");
    bench.done().await;
}

/// "Existing accounts are unaffected", says the switch; it stopped every account that
/// had never confirmed its address, the administrator who pressed it included.
#[tokio::test]
async fn asking_new_accounts_to_confirm_leaves_the_existing_ones_alone() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user_without_password("eve", "user").await;
    sqlx::query(r#"update "user" set "email_verified" = false"#).execute(&bench.db).await.unwrap();
    let confirmed = |id: &str| format!(r#"select count(*) from "user" where "email_verified" and "id" = '{id}'"#);
    let set = modlight_server::mail_settings::set_email_verification_required;
    set(&bench.state, true).await.unwrap();
    assert_eq!(bench.scalar(&confirmed("chief")).await, 1, "an account that signs in with its password");
    assert_eq!(bench.scalar(&confirmed("eve")).await, 0, "an invitation confirms its address itself");
    // Whoever signs up from now on is asked, also when the switch is saved once more.
    bench.user("late", "user").await;
    sqlx::query(r#"update "user" set "email_verified" = false where "id" = 'late'"#).execute(&bench.db).await.unwrap();
    set(&bench.state, true).await.unwrap();
    assert_eq!(bench.scalar(&confirmed("late")).await, 0);
    set(&bench.state, false).await.unwrap();
    bench.done().await;
}

async fn folder(db: &PgPool, name: &str, parent: Option<uuid::Uuid>) -> modlight_server::folders::FolderRecord {
    let parent = parent.map(|p| p.to_string());
    modlight_server::folders::create_folder_for(db, "bob", Some(&json!(name)), parent.as_deref()).await.unwrap()
}

/// `/a/{tag}/{slug}` names no parent folder: of `Family/Photos` and `Work/Photos`, both
/// public, one link opened the other's pictures.
#[tokio::test]
async fn two_public_folders_never_share_an_address() {
    use modlight_server::folders::set_folder_visibility_for;
    let bench = bench!();
    bench.user("bob", "user").await;
    let db = &bench.db;
    let (family, work) = (folder(db, "Family", None).await, folder(db, "Work", None).await);
    let (a, b) = (folder(db, "Photos", Some(family.id)).await, folder(db, "Photos", Some(work.id)).await);
    assert_eq!((a.slug.as_str(), b.slug.as_str()), ("photos", "photos"));
    let a = set_folder_visibility_for(db, "bob", &a.id.to_string(), true).await.unwrap();
    let b = set_folder_visibility_for(db, "bob", &b.id.to_string(), true).await.unwrap();
    assert_eq!(a.slug, "photos", "the link that was sent first stays");
    assert_ne!(b.slug, a.slug, "two public folders at one address");
    for f in [&a, &b] {
        let found = modlight_server::data::folders::get_public_folder(db, "bob", &f.slug).await.unwrap().unwrap();
        assert_eq!(found.folder.id, f.id);
    }
    bench.done().await;
}

/// "trip 2026" made "Trip 2026" went from `/a/bob/trip-2026` to `/a/bob/trip-2026-2`: the
/// folder counted as its own namesake, and the link that was sent answered 404.
#[tokio::test]
async fn correcting_a_folders_name_keeps_its_link() {
    use modlight_server::folders::{move_folder_for, rename_folder_for};
    let bench = bench!();
    bench.user("bob", "user").await;
    let trip = folder(&bench.db, "trip 2026", None).await;
    let id = trip.id.to_string();
    let renamed = rename_folder_for(&bench.db, "bob", &id, Some(&json!("Trip 2026"))).await.unwrap();
    assert_eq!((renamed.name.as_str(), renamed.slug.as_str()), ("Trip 2026", "trip-2026"));
    assert_eq!(move_folder_for(&bench.db, "bob", &id, None).await.unwrap().slug, "trip-2026");
    // Nor does a move, or another capital letter, once the namesake that made it `-2` is gone.
    let second = folder(&bench.db, "Trip 2026", None).await;
    let (away, id2) = (folder(&bench.db, "Archive", None).await, second.id.to_string());
    assert_eq!(second.slug, "trip-2026-2");
    let moved = move_folder_for(&bench.db, "bob", &id2, Some(&away.id.to_string())).await.unwrap();
    assert_eq!(moved.slug, "trip-2026-2");
    let renamed = rename_folder_for(&bench.db, "bob", &id2, Some(&json!("TRIP 2026"))).await.unwrap();
    assert_eq!((renamed.name.as_str(), renamed.slug.as_str()), ("TRIP 2026", "trip-2026-2"));
    let renamed = rename_folder_for(&bench.db, "bob", &id2, Some(&json!("Rome"))).await.unwrap();
    assert_eq!(renamed.slug, "rome", "another name is another address");
    bench.done().await;
}

/// `Archive` with a `Work` inside, next to another `Work`, could not be deleted "folder
/// only": the subfolder moved up onto its namesake's address.
#[tokio::test]
async fn a_folder_goes_although_a_subfolder_has_a_namesake_one_level_up() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let db = &bench.db;
    let (_work, outer) = (folder(db, "Work", None).await, folder(db, "Archive", None).await);
    let (inner, plain) = (folder(db, "Work", Some(outer.id)).await, folder(db, "Notes", Some(outer.id)).await);
    let gone = modlight_server::folders::delete_folder_for(db, None, "bob", &outer.id.to_string(), false).await;
    assert_eq!(gone.expect("the folder is deleted").folders, 1);
    for (id, slug) in [(inner.id, "work-2"), (plain.id, "notes")] {
        let moved: (Option<uuid::Uuid>, String) =
            sqlx::query_as(r#"select "parent_id", "slug" from "folders" where "id" = $1"#)
                .bind(id)
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(moved, (None, slug.to_string()));
    }
    bench.done().await;
}

/// The profile says links sent under an earlier tag never stop working.
#[tokio::test]
async fn a_public_profile_answers_under_the_tag_it_had_before() {
    let bench = bench!();
    bench.user("bob", "user").await;
    sqlx::raw_sql(
        r#"update "user" set "public_profile" = true, "user_code" = 'bobby' where "id" = 'bob';
           insert into "user_code_aliases" ("code", "user_id") values ('oldbob', 'bob')"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let mut visitor = Browser::new(&bench, "192.0.2.50");
    assert_eq!(visitor.get("/u/bobby").await.status, StatusCode::OK);
    assert_eq!(visitor.get("/u/oldbob").await.status, StatusCode::OK, "the link sent earlier");
    assert_eq!(visitor.get("/u/nobody").await.status, StatusCode::NOT_FOUND);
    bench.done().await;
}

/// Deleting an account "with its files" left its picture and its wallpaper on the disk
/// for good: nothing names them any more, and the storage scan leaves them out.
#[tokio::test]
async fn a_deleted_account_takes_its_picture_and_wallpaper_along() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user("leo", "user").await;
    bench.user("zoe", "user").await;
    let exists = |p: &Path| p.exists();
    let (face, wall) = (bench.store("avatars/leo-aa11.webp"), bench.store("backgrounds/leo-bb22.webp"));
    let other = bench.store("avatars/zoe-cc33.webp");
    sqlx::raw_sql(
        r#"update "user" set "image" = 'avatars/leo-aa11.webp', "background_key" = 'backgrounds/leo-bb22.webp' where "id" = 'leo';
           update "user" set "image" = 'avatars/zoe-cc33.webp' where "id" = 'zoe'"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let mut chief = bench.signed_in("chief", "192.0.2.60").await;
    let r = chief.rpc("admin/deleteUserAccount", json!(["leo", "delete"])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(!exists(&face) && !exists(&wall), "left on the disk");
    assert!(exists(&other), "somebody else's picture");

    // `image` is whatever its owner says it is: never another account's file.
    bench.user("mallory", "user").await;
    sqlx::query(r#"update "user" set "image" = 'avatars/zoe-cc33.webp' where "id" = 'mallory'"#)
        .execute(&bench.db)
        .await
        .unwrap();
    let r = chief.rpc("admin/deleteUserAccount", json!(["mallory", "delete"])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(exists(&other), "somebody else's picture");
    bench.done().await;
}

/// After seven days, or once the address was corrected, an invited account looked like
/// any other, and "Send the invitation again" was gone from its menu.
#[tokio::test]
async fn an_account_without_a_password_is_still_waiting_for_its_invitation() {
    let bench = bench!();
    bench.user("bob", "user").await;
    bench.user_without_password("eve", "user").await;
    let rows = modlight_server::actions::account::admin_user_rows(&bench.db).await.unwrap();
    let pending = |id: &str| rows.iter().find(|u| u.id == id).unwrap().invite_pending;
    assert!(pending("eve"), "nobody can sign in to it");
    assert!(!pending("bob"));
    bench.done().await;
}

/// With "Private by default" on, a new paste answers 404 to everybody but its owner; the
/// page said "Your paste is live. Share the link below."
#[tokio::test]
async fn a_new_paste_says_whether_others_can_open_it() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.70").await;
    let mut visitor = Browser::new(&bench, "192.0.2.71");
    for (hidden, status) in [(false, StatusCode::OK), (true, StatusCode::NOT_FOUND)] {
        sqlx::query(r#"update "user" set "hide_uploads" = $1"#).bind(hidden).execute(&bench.db).await.unwrap();
        let paste = bob.rpc("pastes/createPaste", json!([{ "content": "hello" }])).await;
        assert_eq!(paste["published"], !hidden, "{paste}");
        let raw = paste["rawUrl"].as_str().unwrap().replace(&format!("http://{HOST}"), "");
        assert_eq!(visitor.get(&raw).await.status, status);
    }
    bench.done().await;
}

/// Of the confirmation mails only the first, sent on signing up, was in the reader's
/// language: "Send the link again", an unconfirmed sign-in and the administrator's button
/// sent English ones to a Polish browser.
#[tokio::test]
async fn every_confirmation_mail_is_in_the_readers_language() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user("ula", "user").await;
    sqlx::query(r#"update "user" set "email_verified" = false where "id" = 'ula'"#).execute(&bench.db).await.unwrap();
    let mut ula = Browser::new(&bench, "192.0.2.101");
    ula.language = "pl-PL,pl;q=0.9,en;q=0.8";
    assert_eq!(ula.rpc("invite/resendVerification", json!(["ula@example.test"])).await["ok"], true);
    let mut chief = bench.signed_in("chief", "192.0.2.102").await;
    chief.language = "pl";
    assert_eq!(chief.rpc("admin/sendVerificationLink", json!(["ula"])).await["ok"], true);
    // An account that chose a language keeps it, whatever the browser says.
    sqlx::query(r#"update "user" set "locale" = 'en' where "id" = 'ula'"#).execute(&bench.db).await.unwrap();
    assert_eq!(chief.rpc("admin/sendVerificationLink", json!(["ula"])).await["ok"], true);
    let polish = "Potwierdź swój adres w Modlight";
    assert_eq!(subjects("ula@example.test"), [polish, polish, "Confirm your Modlight address"]);
    bench.done().await;
}

/// "Confirmation link sent to ..." although the mail server had refused it: the panel has
/// words for that ("The mail server refused the message.") that could never be shown.
#[tokio::test]
async fn an_administrator_is_told_that_a_confirmation_link_was_refused() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    for id in ["refused", "ola"] {
        bench.user(id, "user").await;
    }
    sqlx::query(r#"update "user" set "email_verified" = false where "id" <> 'chief'"#)
        .execute(&bench.db)
        .await
        .unwrap();
    let mut chief = bench.signed_in("chief", "192.0.2.111").await;
    let r = chief.rpc("admin/sendVerificationLink", json!(["refused"])).await;
    assert_eq!(r, json!({ "ok": false, "reason": "send-failed" }));
    assert_eq!(chief.rpc("admin/sendVerificationLink", json!(["ola"])).await, json!({ "ok": true }));
    assert_eq!(subjects("ola@example.test").len(), 1);

    // And the link in it confirms the address, as Better Auth's own does.
    let text = MAILS.lock().unwrap().iter().find(|(to, _)| to == "ola@example.test").unwrap().1.clone();
    let text = text.replace("=\r\n", "").replace("=3D", "=");
    let link = text.split("http://127.0.0.1:8421").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    let mut ola = Browser::new(&bench, "192.0.2.112");
    let r = ola.get(&link).await;
    assert_eq!(r.header("location").as_deref(), Some("/dashboard"), "{link}: {}", r.status);
    assert_eq!(bench.scalar(r#"select count(*) from "user" where "id" = 'ola' and "email_verified""#).await, 1);
    bench.done().await;
}

/// "Resend invitation" withdrew the link the person had before it tried to send the new one:
/// with the mail server refusing, nobody had a link that worked.
#[tokio::test]
async fn an_invitation_that_could_not_be_sent_again_stays_good() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    let mut chief = bench.signed_in("chief", "192.0.2.121").await;
    for (id, sent) in [("refused-iga", false), ("ewa", true)] {
        bench.user_without_password(id, "user").await;
        let token = modlight_server::invites::create_invite(&bench.db, id).await.unwrap();
        let r = chief.rpc("admin/resendInvite", json!([id])).await;
        assert_eq!(r["ok"], sent, "{r}");
        assert_eq!(bench.scalar(&format!(r#"select count(*) from "verification" where "value" = '{id}'"#)).await, 1);
        let mut guest = Browser::new(&bench, "192.0.2.122");
        let r = guest.rpc("invite/acceptInvitation", json!([token, PASSWORD])).await;
        assert_eq!(r["ok"], !sent, "the earlier link of {id}: {r}");
    }
    bench.done().await;
}

/// An own address lost its Polish letters ("Święta" became `wi-ta`), and the name of a paste
/// as well, while a folder of that name had `swieta`.
#[tokio::test]
async fn polish_words_make_readable_addresses_and_names() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let id = bench.file("bob", "c0de").await;
    let mut bob = bench.signed_in("bob", "192.0.2.131").await;
    let link = json!([{ "target": "https://example.com", "customCode": "Święta 2026" }]);
    assert_eq!(bob.rpc("shortlinks/createShortLink", link).await["code"], "bob/swieta-2026");
    assert_eq!(bob.rpc("uploads/setVanity", json!([id, "Zażółć"])).await["code"], "zazolc");
    bob.rpc("pastes/createPaste", json!([{ "content": "x", "title": "Zażółć gęślą" }])).await;
    let name: String = sqlx::query_scalar(r#"select "filename" from "uploads" where "kind" = 'paste'"#)
        .fetch_one(&bench.db)
        .await
        .unwrap();
    assert_eq!(name, "Zazolc-gesla.txt");
    bench.done().await;
}

/// `/s/{tag}/unlock` is the password page of the link `/s/{tag}`: a short link with that
/// address was created and listed, and answered 404.
#[tokio::test]
async fn a_short_link_does_not_get_the_address_of_the_password_page() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.141").await;
    for (code, made) in [("unlock", false), ("unlocked", true)] {
        let r = bob
            .rpc("shortlinks/createShortLink", json!([{ "target": "https://example.com/x", "customCode": code }]))
            .await;
        assert_eq!(r["ok"], made, "{r}");
    }
    assert_eq!(bob.get("/s/bob/unlocked").await.header("location").as_deref(), Some("https://example.com/x"));
    bench.done().await;
}

/// A link that has expired, or whose views are used up, ends for the people it was given to.
/// The file's owner had the same 404 for the file itself: no picture in the library, nothing
/// to open or to download, until the limit was taken off.
#[tokio::test]
async fn the_owner_still_has_a_file_whose_link_is_over() {
    let bench = bench!();
    for (id, role) in [("chief", "admin"), ("bob", "user"), ("eve", "user")] {
        bench.user(id, role).await;
    }
    let id = bench.file("bob", "over1").await;
    let mut people = [
        ("the owner", bench.signed_in("bob", "192.0.2.151").await, 200),
        ("an administrator", bench.signed_in("chief", "192.0.2.152").await, 200),
        ("another account", bench.signed_in("eve", "192.0.2.153").await, 404),
        ("a visitor", Browser::new(&bench, "192.0.2.154"), 404),
    ];
    for over in [
        r#""expires_at" = now() - interval '1 minute'"#,
        r#""expires_at" = null, "max_views" = 1, "views" = 1"#,
        r#""max_views" = 1, "views" = 2"#,
    ] {
        sqlx::query(&format!(r#"update "uploads" set {over}"#)).execute(&bench.db).await.unwrap();
        let views = bench.scalar(r#"select "views"::int8 from "uploads""#).await;
        for (who, browser, expected) in &mut people {
            for path in ["/bob/over1.txt", "/bob/over1/raw.txt", "/bob/over1/download"] {
                assert_eq!(browser.get(path).await.status.as_u16(), *expected, "{who}, {path}, {over}");
            }
        }
        assert_eq!(bench.scalar(r#"select "views"::int8 from "uploads""#).await, views, "nothing was counted");
    }
    // The limit off again: the link works for everybody.
    let (_, bob, _) = &mut people[0];
    bob.rpc("uploads/setUploadMaxViews", json!([id, null])).await;
    assert_eq!(people[3].1.get("/bob/over1/raw.txt").await.status, StatusCode::OK);
    bench.done().await;
}

/// The password of a short link was stored without the spaces around it and compared with
/// them: one chosen, or copied, with a space at the end was refused exactly as it was typed.
#[tokio::test]
async fn a_short_links_password_opens_it_as_it_was_typed() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.161").await;
    let link = json!([{ "target": "https://example.com/x", "customCode": "vip", "password": "blue parrot " }]);
    assert_eq!(bob.rpc("shortlinks/createShortLink", link).await["ok"], true);
    for (typed, opens) in [("blue parrot ", true), ("blue parrot", true), ("blue", false), (" ", false)] {
        let mut visitor = Browser::new(&bench, "192.0.2.162");
        let r = visitor.rpc("shortlink-unlock/verifyShortlinkPassword", json!(["bob/vip", typed])).await;
        assert_eq!(r["ok"], opens, "{typed:?}: {r}");
        let expected = if opens { "https://example.com/x" } else { "/s/bob/vip/unlock" };
        let to = visitor.get("/s/bob/vip").await.header("location").unwrap();
        assert!(to.ends_with(expected), "{typed:?}: {to}");
    }
    bench.done().await;
}

/// Every "forgotten password" link stayed good for its hour after the password was changed,
/// with another link or by the person in the profile. And whoever was signed in stayed so after
/// such a link was used, also who had got in and was the reason for it.
#[tokio::test]
async fn a_changed_password_ends_the_links_sent_before() {
    let bench = bench!();
    bench.user("bob", "user").await;
    bench.user("ola", "user").await;
    bench.signed_in("ola", "192.0.2.170").await;
    bench.signed_in("bob", "192.0.2.171").await;
    let sessions = r#"select count(*) from "session" where "user_id" = 'bob'"#;
    assert_eq!(bench.scalar(sessions).await, 1);
    for token in ["AaAaAaAaAaAaAaAaAaAaAaAa", "BbBbBbBbBbBbBbBbBbBbBbBb", "CcCcCcCcCcCcCcCcCcCcCcCc"] {
        sqlx::query(
            r#"insert into "verification" ("id", "identifier", "value", "expires_at", "created_at", "updated_at")
               values ($1, 'reset-password:' || $1, 'bob', now() + interval '1 hour', now(), now())"#,
        )
        .bind(token)
        .execute(&bench.db)
        .await
        .unwrap();
        if token.starts_with('B') {
            // Two links are out. The first one is used, the second one must end with it.
            let mut mailbox = Browser::new(&bench, "192.0.2.172");
            for (link, expected) in [("AaAaAaAaAaAaAaAaAaAaAaAa", 200), (token, 400)] {
                let r = mailbox
                    .post(
                        "/api/auth/reset-password",
                        json!({ "token": link, "newPassword": "chosen after forgetting" }),
                    )
                    .await;
                assert_eq!(r.status.as_u16(), expected, "{link}: {}", r.text());
            }
        }
    }
    assert_eq!(bench.scalar(sessions).await, 0);
    assert_eq!(bench.scalar(r#"select count(*) from "session""#).await, 1, "nobody else is signed out");
    let mut bob = Browser::new(&bench, "192.0.2.173");
    assert_eq!(bob.sign_in("bob", "chosen after forgetting").await, "ok");
    let r = bob
        .post(
            "/api/auth/change-password",
            json!({ "currentPassword": "chosen after forgetting", "newPassword": "chosen in the profile" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(bench.scalar(r#"select count(*) from "verification" where "value" = 'bob'"#).await, 0);
    bench.done().await;
}

/// Link checkers, download managers and `curl -I` ask with `HEAD` whether a link works. That
/// used up a one-time link: whoever opened it afterwards had "Not found".
#[tokio::test]
async fn asking_whether_a_one_time_link_works_does_not_use_it_up() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let id = bench.file("bob", "once1").await;
    let mut bob = bench.signed_in("bob", "192.0.2.181").await;
    bob.rpc("uploads/setUploadMaxViews", json!([id, 1])).await;
    let trip = folder(&bench.db, "Trip", None).await.id.to_string();
    bob.rpc("folders/moveUploadsToFolder", json!([[id], trip])).await;
    bob.rpc("folders/setFolderVisibility", json!([trip, true])).await;
    let paths = ["/bob/once1.txt", "/bob/once1/raw.txt", "/bob/once1/download"];
    let mut checker = Browser::new(&bench, "192.0.2.182");
    for path in paths.into_iter().chain(["/a/bob/trip/zip"]) {
        let a = checker.head(path).await;
        assert_eq!((a.status, a.body.len()), (StatusCode::OK, 0), "{path}");
        assert_eq!(bench.scalar(r#"select ("views" + "downloads")::int8 from "uploads""#).await, 0, "{path}");
    }
    assert!(checker.cookies.is_empty(), "nor does it get the pass of a counted view: {:?}", checker.cookies);
    // It is still a one-time link: the first who opens it has it, the next one does not.
    let raw = paths[1];
    assert_eq!(Browser::new(&bench, "192.0.2.183").get(raw).await.status, StatusCode::OK);
    assert_eq!(Browser::new(&bench, "192.0.2.184").get(raw).await.status, StatusCode::NOT_FOUND);
    for path in paths {
        assert_eq!(checker.head(path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    bench.done().await;
}

/// The clicks of a short link counted the programs that draw a preview of a link pasted into
/// a chat, which the views of a file leave out, and requests that only ask whether it works.
#[tokio::test]
async fn a_preview_of_a_short_link_is_not_a_click() {
    let bench = bench!();
    bench.user("bob", "user").await;
    let link = json!([{ "target": "https://example.com/x", "customCode": "news" }]);
    bench.signed_in("bob", "192.0.2.191").await.rpc("shortlinks/createShortLink", link).await;
    let mut chat = Browser::new(&bench, "192.0.2.192");
    chat.agent = "Mozilla/5.0 (compatible; Discordbot/2.0; +https://discordapp.com)";
    let mut person = Browser::new(&bench, "192.0.2.193");
    for (what, answer) in [
        ("preview", chat.get("/s/bob/news").await),
        ("HEAD", person.head("/s/bob/news").await),
        ("a person", person.get("/s/bob/news").await),
    ] {
        assert_eq!(answer.header("location").as_deref(), Some("https://example.com/x"), "{what}");
    }
    // The click is written after the answer.
    let clicks = r#"select "clicks"::int8 from "short_links""#;
    for _ in 0..100 {
        if bench.scalar(clicks).await > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(bench.scalar(clicks).await, 1);
    bench.done().await;
}

/// The page of links carried every link of the account, 828 KB of it for 3,000 links, and
/// there was no way to look for one.
#[tokio::test]
async fn the_page_of_links_holds_one_page_and_can_be_searched() {
    let bench = bench!();
    bench.user("bob", "user").await;
    bench.user("eve", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.201").await;
    sqlx::query(
        r#"insert into "short_links" ("owner_id", "code", "target", "clicks", "created_at", "last_used_at", "expires_at", "password_hash")
           select 'bob', 'bob/l' || lpad(n::text, 2, '0'), 'https://example.com/page_' || n, n,
                  timestamptz '2026-01-01' + n * interval '1 day',
                  case when n <= 3 then timestamptz '2026-06-01' - n * interval '1 day' end,
                  case when n % 10 = 0 then timestamptz '2026-02-01' when n % 10 = 1 then now() + interval '1 day' end,
                  case when n = 7 then 'secret-hash' end
           from generate_series(1, 70) n"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    for (owner, code, target) in [
        ("bob", "bob/wiki", "https://pl.wikipedia.org/wiki/%C5%9Awi%C4%99ta"),
        ("bob", "bob/sale", "https://shop.example/100%25_off"),
        ("eve", "eve/l01", "https://example.com/page_1"),
    ] {
        sqlx::query(r#"insert into "short_links" ("owner_id", "code", "target", "created_at") values ($1, $2, $3, '2025-01-01')"#)
            .bind(owner)
            .bind(code)
            .bind(target)
            .execute(&bench.db)
            .await
            .unwrap();
    }
    let mut page = async |query: &str| {
        let answer = bob.get(&format!("/_page?path=/dashboard/links&{query}")).await;
        assert!(!answer.text().contains("secret-hash"), "the hash of a password was sent");
        answer.json()["props"].clone()
    };
    let codes = |props: &Value| -> Vec<String> {
        props["links"].as_array().unwrap().iter().map(|l| l["code"].as_str().unwrap()[4..].to_string()).collect()
    };

    let first = page("").await;
    assert_eq!(first["result"], json!({ "total": 72, "all": 72, "expired": 7, "page": 1, "perPage": 30 }));
    assert_eq!((codes(&first).len(), codes(&first)[0].as_str()), (30, "l70"), "newest first");
    assert_eq!(first["links"][0]["url"], format!("http://{HOST}/s/bob/l70"));
    assert_eq!((first["sort"].clone(), first["show"].clone()), (json!("newest"), json!("")));
    // The page after the last one is the last one: its only link may have just been deleted.
    let last = page("page=99").await;
    assert_eq!((last["result"]["page"].clone(), codes(&last).len()), (json!(3), 12));

    for (query, found) in [
        ("search=l07", vec!["l07"]),
        ("search=page_7", vec!["l70", "l07"]),
        // Each word, anywhere in the link; `%` and `_` are only characters.
        ("search=EXAMPLE.com%20l07", vec!["l07"]),
        ("search=100%25", vec!["sale"]),
        ("search=e_7", vec!["l70", "l07"]),
        ("search=e_o", vec![]),
        // As the article is called, not as its address is written.
        ("search=%C5%9Bwi%C4%99ta", vec!["wiki"]),
        ("show=protected", vec!["l07"]),
        ("show=expired&sort=name", vec!["l10", "l20", "l30", "l40", "l50", "l60", "l70"]),
        ("show=expired&search=l7", vec!["l70"]),
        ("sort=nonsense&show=nonsense&search=l07", vec!["l07"]),
    ] {
        let props = page(query).await;
        assert_eq!(codes(&props), found, "{query}");
        assert_eq!(props["result"]["total"], found.len(), "{query}");
        assert_eq!(props["result"]["all"], 72, "{query}");
    }
    let some = async |props: Value, n: usize| codes(&props)[..n].to_vec();
    assert_eq!(some(page("sort=clicks").await, 2).await, ["l70", "l69"]);
    assert_eq!(some(page("sort=used").await, 4).await, ["l01", "l02", "l03", "l70"]);
    assert_eq!(some(page("sort=name").await, 2).await, ["l01", "l02"]);
    assert_eq!(some(page("sort=oldest&per=60").await, 3).await[2], "l01");
    assert_eq!(page("show=active&per=120").await["links"].as_array().unwrap().len(), 65);
    bench.done().await;
}

/// A short link was made once and for all: a wrong address, a date or a password meant a
/// new link, and the old one was in other people's hands.
#[tokio::test]
async fn a_short_link_can_be_changed() {
    let bench = bench!();
    bench.user("bob", "user").await;
    bench.user("eve", "user").await;
    let mut bob = bench.signed_in("bob", "192.0.2.211").await;
    let mut eve = bench.signed_in("eve", "192.0.2.212").await;
    let link = json!([{ "target": "https://example.com/x", "customCode": "vip", "password": "first" }]);
    assert_eq!(bob.rpc("shortlinks/createShortLink", link).await["ok"], true);
    let id: uuid::Uuid = sqlx::query_scalar(r#"select "id" from "short_links""#).fetch_one(&bench.db).await.unwrap();
    let mut visitor = Browser::new(&bench, "192.0.2.213");
    let gate = format!("http://{HOST}/s/bob/vip/unlock");
    async fn opens(who: &mut Browser<'_>) -> String {
        let answer = who.get("/s/bob/vip").await;
        answer.header("location").unwrap_or_else(|| answer.status.to_string())
    }
    let unlock = async |who: &mut Browser<'_>, password: &str| {
        who.rpc("shortlink-unlock/verifyShortlinkPassword", json!(["bob/vip", password])).await["ok"].clone()
    };
    assert_eq!(unlock(&mut visitor, "first").await, true);
    assert_eq!(opens(&mut visitor).await, "https://example.com/x");

    // Not somebody else's, and nothing that would not do for a new link.
    let edit = |change: Value| json!([id, change]);
    let theirs = eve.rpc("shortlinks/editShortLink", edit(json!({ "target": "https://evil.example/" }))).await;
    assert_eq!(theirs, json!({ "ok": false, "reason": "not-found" }));
    for (change, reason) in [
        (json!({ "target": "javascript:alert(1)" }), "invalid-url"),
        (json!({ "target": "https://example.org/", "password": "  " }), "invalid-password"),
        (json!({ "expiresAt": "soon" }), "invalid-expiry"),
    ] {
        let refused = bob.rpc("shortlinks/editShortLink", edit(change)).await;
        assert_eq!(refused, json!({ "ok": false, "reason": reason }));
    }
    assert_eq!(opens(&mut visitor).await, "https://example.com/x", "a refused change changes nothing");

    // The address alone: the password stays, and so does who has typed it.
    let done = bob.rpc("shortlinks/editShortLink", edit(json!({ "target": "example.org/new" }))).await;
    assert_eq!(done, json!({ "ok": true }));
    assert_eq!(opens(&mut visitor).await, "https://example.org/new");
    // Another password is asked of everybody, also of who had typed the one before.
    bob.rpc("shortlinks/editShortLink", edit(json!({ "password": "second" }))).await;
    assert_eq!(opens(&mut visitor).await, gate);
    assert_eq!(unlock(&mut visitor, "first").await, false);
    assert_eq!(unlock(&mut visitor, "second").await, true);
    assert_eq!(opens(&mut visitor).await, "https://example.org/new");
    bob.rpc("shortlinks/editShortLink", edit(json!({ "password": null }))).await;
    assert_eq!(opens(&mut Browser::new(&bench, "192.0.2.214")).await, "https://example.org/new");

    // Over, and back again.
    bob.rpc("shortlinks/editShortLink", edit(json!({ "expiresAt": "2026-01-01T00:00:00Z" }))).await;
    assert_eq!(opens(&mut visitor).await, "410 Gone");
    bob.rpc("shortlinks/editShortLink", edit(json!({ "expiresAt": null }))).await;
    assert_eq!(opens(&mut visitor).await, "https://example.org/new");

    // Links that are over go together, each account's own.
    sqlx::query(
        r#"insert into "short_links" ("owner_id", "code", "target", "expires_at") values
           ('bob', 'bob/a', 'https://a.example/', '2026-01-01'), ('bob', 'bob/b', 'https://b.example/', now() - interval '1 hour'),
           ('bob', 'bob/c', 'https://c.example/', now() + interval '1 day'), ('eve', 'eve/a', 'https://a.example/', '2026-01-01')"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    assert_eq!(bob.rpc("shortlinks/deleteExpiredShortLinks", json!([])).await, 2);
    let left: Vec<String> = sqlx::query_scalar(r#"select "code"::text from "short_links" order by "code""#)
        .fetch_all(&bench.db)
        .await
        .unwrap();
    assert_eq!(left, ["bob/c", "bob/vip", "eve/a"]);
    assert_eq!(bench.scalar(r#"select "clicks"::int8 from "short_links" where "code" = 'bob/c'"#).await, 0);
    bench.done().await;
}

/// Who made somebody an administrator, suspended or deleted them left no trace, and what was
/// written down could be read by whoever can open the database, and nobody else.
#[tokio::test]
async fn the_log_says_who_did_what_to_whom() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    for id in ["ola", "leo", "zoe"] {
        bench.user(id, "user").await;
    }
    let file = bench.file("zoe", "raport").await;
    bench.file("leo", "stary").await;
    let mut chief = bench.signed_in("chief", "192.0.2.220").await;

    let more = json!({ "role": "admin", "maxQuota": 1048576, "publicProfile": true, "name": "ola" });
    assert_eq!(chief.rpc("admin/updateUserAccount", json!(["ola", more])).await["ok"], true);
    // Saved again, and nothing is new.
    assert_eq!(chief.rpc("admin/updateUserAccount", json!(["ola", more])).await["ok"], true);
    assert_eq!(chief.rpc("admin/setUserBanned", json!(["zoe", true])).await["ok"], true);
    assert_eq!(chief.rpc("admin/setUserBanned", json!(["zoe", false])).await["ok"], true);
    assert_eq!(chief.rpc("admin/deleteUserAccount", json!(["leo", "keep"])).await["ok"], true);
    assert_eq!(chief.rpc("admin/purgeAllOrphans", json!(["1"])).await["ok"], true);
    chief.rpc("uploads/trashUpload", json!([file])).await;

    let actions = |page: &Value| -> Vec<String> {
        page["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap().to_string()).collect()
    };
    let page = chief.rpc("admin/loadAuditLog", json!([{}])).await;
    let all = [
        "admin.upload.trashed",
        "admin.orphans.deleted",
        "admin.user.deleted",
        "admin.user.changed",
        "admin.user.changed",
        "admin.user.changed",
    ];
    assert_eq!(actions(&page), all, "{page}");
    assert_eq!(page["more"], false);
    let entry = |i: usize| &page["entries"][i];
    assert_eq!(entry(0)["about"]["id"], "zoe", "whose file it was");
    assert_eq!(entry(0)["detail"]["filename"], "raport.txt");
    assert_eq!(entry(0)["kind"], "files");
    assert_eq!(entry(1)["detail"]["files"], 1);
    // The account is gone, its name is not.
    assert_eq!(entry(2)["about"], Value::Null);
    assert_eq!(entry(2)["detail"]["targetEmail"], "leo@example.test");
    assert_eq!(entry(2)["detail"]["removed"], true);
    assert_eq!(entry(3)["detail"]["changes"], json!({ "banned": { "from": true, "to": false } }));
    let changes = json!({
        "role": { "from": "user", "to": "admin" },
        "maxQuota": { "from": -1, "to": 1048576 },
        "publicProfile": { "from": false, "to": true },
    });
    assert_eq!(entry(5)["detail"]["changes"], changes);
    assert_eq!(entry(5)["by"]["email"], "chief@example.test");
    assert_eq!(entry(5)["about"]["name"], "ola");
    assert_eq!(entry(5)["ip"], "192.0.2.220");

    // By kind, by a word of the entry, and by a word of the action's name, which only the
    // panel knows. Each word has to be there.
    let word = |text: &str, actions: Value| json!({ "text": text, "actions": actions });
    for (query, found) in [
        (json!({ "kind": "files" }), &all[..2]),
        (json!({ "kind": "releases" }), &[]),
        (json!({ "search": [word("RAPORT", json!([]))] }), &all[..1]),
        (json!({ "search": [word("zoe@", json!([]))] }), &[all[0], all[3], all[4]]),
        (json!({ "search": [word("192.0.2.220", json!([])), word("leo", json!([]))] }), &all[2..3]),
        (json!({ "search": [word("usunięto", json!(["admin.orphans.deleted", "admin.user.deleted"]))] }), &all[1..3]),
        // `%` is a letter, and the name of a field is not what an entry says.
        (json!({ "search": [word("%", json!([]))] }), &[]),
        (json!({ "search": [word("targetEmail", json!([]))] }), &[]),
        (json!({ "search": [7, { "text": "" }, null] }), &all[..]),
        (json!({ "before": "soon" }), &[]),
    ] {
        let page = chief.rpc("admin/loadAuditLog", json!([query])).await;
        assert_eq!(actions(&page), found, "{query}");
    }

    // A token made by hand and taken back: one entry each, however often it is pressed.
    // (Being suspended signed her out.)
    let mut zoe = bench.signed_in("zoe", "192.0.2.221").await;
    let made = zoe.rpc("tokens/createUploadToken", json!([" Laptop ", "read"])).await;
    assert_eq!(made["scope"], "read");
    let id = zoe.rpc("tokens/myTokens", json!([])).await[0]["id"].clone();
    for _ in 0..2 {
        zoe.rpc("tokens/revokeUploadToken", json!([id])).await;
    }
    let page = chief.rpc("admin/loadAuditLog", json!([{ "kind": "access" }])).await;
    assert_eq!(actions(&page), ["api_token.revoked", "api_token.created"]);
    assert_eq!(page["entries"][0]["detail"], json!({ "token": id, "name": "Laptop" }));
    assert_eq!(page["entries"][1]["detail"], json!({ "name": "Laptop", "scope": "read" }));
    assert_eq!(page["entries"][1]["by"]["id"], "zoe");
    sqlx::query(r#"delete from "audit_log" where "action" like 'api_token.%'"#).execute(&bench.db).await.unwrap();

    // Fifty at a time, each once, also when some of them are of the same moment.
    sqlx::query(
        r#"insert into "audit_log" ("user_id", "action", "detail", "ip", "created_at")
           select 'chief', 'vault.unlocked', to_jsonb(n), null, timestamp '2026-01-01' + n / 7 * interval '1 second'
           from generate_series(1, 120) n"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let mut seen = Vec::new();
    let mut query = json!({ "kind": "access" });
    loop {
        let page = chief.rpc("admin/loadAuditLog", json!([query])).await;
        let entries = page["entries"].as_array().unwrap();
        seen.extend(entries.iter().map(|e| e["id"].as_str().unwrap().to_string()));
        if page["more"] == false {
            break;
        }
        assert_eq!(entries.len(), 50);
        query["before"] = seen.last().unwrap().as_str().into();
    }
    assert_eq!(seen.len(), 120);
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 120, "an entry was there twice");

    // Nobody else's to read.
    let refused = zoe.post("/_rpc/admin/loadAuditLog", json!([{}])).await;
    assert!(refused.json().get("ok").is_none(), "{}", refused.text());
    bench.done().await;
}

/// Somebody who lost the phone and the backup codes could be let in again only by a person
/// with the database.
#[tokio::test]
async fn an_administrator_switches_off_a_lost_second_factor() {
    let bench = bench!();
    bench.user("chief", "admin").await;
    bench.user("wanda", "user").await;
    bench.user("zoe", "user").await;
    sqlx::raw_sql(
        r#"update "user" set "two_factor_enabled" = true;
           update "user" set "locale" = 'pl' where "id" = 'wanda';
           insert into "two_factor" ("id", "user_id", "secret", "backup_codes", "verified")
             select 'f-' || "id", "id", 'x', 'y', true from "user";
           insert into "verification" ("id", "identifier", "value", "expires_at", "created_at", "updated_at") values
             ('t1', 'trust-device-laptop', 'wanda', now() + interval '30 days', now(), now()),
             ('t2', 'trust-device-other', 'zoe', now() + interval '30 days', now(), now());
           update "user" set "two_factor_enabled" = false where "id" = 'chief';"#,
    )
    .execute(&bench.db)
    .await
    .unwrap();
    let mut wanda = Browser::new(&bench, "192.0.2.230");
    assert_ne!(wanda.sign_in("wanda", PASSWORD).await, "ok", "a code is asked for");

    let mut zoe = Browser::new(&bench, "192.0.2.231");
    let refused = zoe.post("/_rpc/admin/switchOffTwoFactor", json!(["wanda"])).await;
    assert!(refused.json().get("ok").is_none(), "{}", refused.text());

    let mut chief = bench.signed_in("chief", "192.0.2.232").await;
    assert_eq!(chief.rpc("admin/loadUserDetail", json!(["wanda"])).await["twoFactorEnabled"], true);
    for (id, reason) in [("chief", "self"), ("nobody", "not-found")] {
        let r = chief.rpc("admin/switchOffTwoFactor", json!([id])).await;
        assert_eq!(r, json!({ "ok": false, "reason": reason }));
    }
    // Twice, as two clicks are: one mail, one entry.
    for _ in 0..2 {
        assert_eq!(chief.rpc("admin/switchOffTwoFactor", json!(["wanda"])).await, json!({ "ok": true }));
    }
    assert_eq!(chief.rpc("admin/loadUserDetail", json!(["wanda"])).await["twoFactorEnabled"], false);
    assert_eq!(wanda.sign_in("wanda", PASSWORD).await, "ok", "the password is enough now");
    assert_eq!(
        subjects("wanda@example.test"),
        ["Uwierzytelnianie dwuskładnikowe na koncie Modlight zostało wyłączone"]
    );
    let trusted = r#"select count(*) from "verification" where "identifier" like 'trust-device-%' and "value" = "#;
    assert_eq!(bench.scalar(&format!("{trusted}'wanda'")).await, 0, "a browser that skipped the code");
    assert_eq!(
        bench.scalar(r#"select count(*) from "audit_log" where "action" = 'admin.user.two_factor_off'"#).await,
        1
    );
    // Nobody else's.
    assert_eq!(bench.scalar(r#"select count(*) from "two_factor" where "user_id" = 'zoe'"#).await, 1);
    assert_eq!(bench.scalar(&format!("{trusted}'zoe'")).await, 1);
    bench.done().await;
}
