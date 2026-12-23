//! The library port against a real PostgreSQL: folders, listings, upload
//! operations, duplicates, the trash. Runs only when
//! `MODLIGHT_TEST_DATABASE_URL` names a server where the user may create
//! databases (see tests/db_compat.rs); each test gets its own throwaway,
//! migrated database.
//!
//! These replace upstream's mock-based unit tests of the same modules
//! (folders-core, duplicates, empty-trash, uploads-api-*): the statements are
//! the thing worth testing, so they run against the real schema.

use std::str::FromStr;
use std::sync::Arc;

use modlight_server::db::models::JsDate;
use modlight_server::paths::Paths;
use modlight_server::storage::{LocalDriver, StorageDriver};
use serde_json::json;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

struct TempDb {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
}

impl TempDb {
    async fn create() -> Option<TempDb> {
        let url = std::env::var("MODLIGHT_TEST_DATABASE_URL").ok()?;
        let admin = PgConnectOptions::from_str(&url).expect("MODLIGHT_TEST_DATABASE_URL");
        let name = format!("modlight_lib_{}_{}", std::process::id(), rand::random::<u32>());
        let mut conn = admin.connect().await.expect("connect to the test server");
        sqlx::query(&format!("CREATE DATABASE \"{name}\"")).execute(&mut conn).await.expect("create database");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name).options([("TimeZone", "UTC")]))
            .await
            .expect("connect to the temp database");
        modlight_server::db::migrate::run(&pool, &Paths::crate_dir().migrations, false).await.expect("migrate");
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

async fn user(db: &PgPool, id: &str, tag: &str) {
    sqlx::query(
        r#"insert into "user" ("id", "name", "email", "email_verified", "created_at", "updated_at", "user_code", "role")
           values ($1, $1, $1 || '@example.test', true, now(), now(), $2, 'user')"#,
    )
    .bind(id)
    .bind(tag)
    .execute(db)
    .await
    .unwrap();
}

async fn upload(db: &PgPool, owner: &str, code: &str, size: i64, checksum: Option<&str>, folder: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "checksum", "delete_token", "folder_id")
           values ($1, $2, $2 || '.png', 'png', 'image/png', $3, $1 || '/' || $2 || '.png', $4, 'tok-' || $2, $5) returning "id""#,
    )
    .bind(owner)
    .bind(code)
    .bind(size)
    .bind(checksum)
    .bind(folder)
    .fetch_one(db)
    .await
    .unwrap()
}

macro_rules! db_or_skip {
    () => {
        match TempDb::create().await {
            Some(db) => db,
            None => {
                eprintln!("MODLIGHT_TEST_DATABASE_URL not set: skipped");
                return;
            }
        }
    };
}

#[tokio::test]
async fn folders_core() {
    use modlight_server::folders::*;
    let t = db_or_skip!();
    let db = &t.pool;
    user(db, "u1", "alice").await;
    user(db, "u2", "bob").await;

    let docs = create_folder_for(db, "u1", Some(&json!("  Docs  ")), None).await.unwrap();
    assert_eq!((docs.name.as_str(), docs.slug.as_str()), ("Docs", "docs"));
    let docs2 = create_folder_for(db, "u1", Some(&json!("docs")), None).await.unwrap();
    assert_eq!(docs2.slug, "docs-2");
    let child = create_folder_for(db, "u1", Some(&json!("Źródła")), Some(&docs.id.to_string())).await.unwrap();
    assert_eq!(child.slug, "zrodla");
    // Another account's folder is "not found", as is garbage.
    for bad in [docs.id.to_string(), "nope".to_string()] {
        let err = create_folder_for(db, "u2", Some(&json!("x")), Some(&bad)).await.unwrap_err();
        assert!(matches!(err, FolderError::Op(FolderOpError { reason: FolderIssue::NotFound, .. })));
    }
    // An empty-string parent is not normalised: Postgres refuses it.
    assert!(matches!(create_folder_for(db, "u1", None, Some("")).await, Err(FolderError::Other(_))));
    // Renaming to the same name keeps the address (upstream: `docs-3`, the folder being its
    // own namesake); a name another folder has does not.
    let renamed = rename_folder_for(db, "u1", &docs.id.to_string(), Some(&json!("Docs"))).await.unwrap();
    assert_eq!(renamed.slug, "docs");
    let renamed = rename_folder_for(db, "u1", &docs2.id.to_string(), Some(&json!("Docs"))).await.unwrap();
    assert_eq!(renamed.slug, "docs-2");
    assert!(matches!(
        rename_folder_for(db, "u1", &docs.id.to_string(), Some(&json!(" "))).await,
        Err(FolderError::Op(FolderOpError { reason: FolderIssue::InvalidName, .. }))
    ));
    // Cycles.
    let err = move_folder_for(db, "u1", &docs.id.to_string(), Some(&child.id.to_string())).await.unwrap_err();
    assert!(matches!(err, FolderError::Op(FolderOpError { reason: FolderIssue::Cycle, .. })));
    // Depth ceiling: a chain of 8 refuses a 9th.
    let mut parent = docs2.id.to_string();
    for i in 0..7 {
        parent =
            create_folder_for(db, "u1", Some(&json!(format!("d{i}"))), Some(&parent)).await.unwrap().id.to_string();
    }
    let err = create_folder_for(db, "u1", Some(&json!("deep")), Some(&parent)).await.unwrap_err();
    assert_eq!(err.to_string(), "Folders can be nested at most 8 levels deep");
    // A move counts what the folder holds. Only the new parent's depth was looked at: a
    // branch of three went under the seventh level, and the next under that.
    let mut branch = Vec::new();
    for name in ["b1", "b2", "b3"] {
        let above = branch.last().cloned();
        let made = create_folder_for(db, "u1", Some(&json!(name)), above.as_deref()).await.unwrap();
        branch.push(made.id.to_string());
    }
    let level = |n: usize| {
        let db = db.clone();
        async move {
            // docs2 is level 1, d0 level 2.
            let sql = r#"select "id" from "folders" where "owner_id" = 'u1' and "name" = $1"#;
            let id: uuid::Uuid = sqlx::query_scalar(sql).bind(format!("d{}", n - 2)).fetch_one(&db).await.unwrap();
            id.to_string()
        }
    };
    let err = move_folder_for(db, "u1", &branch[0], Some(&level(6).await)).await.unwrap_err();
    assert!(matches!(err, FolderError::Op(FolderOpError { reason: FolderIssue::TooDeep, .. })));
    move_folder_for(db, "u1", &branch[0], Some(&level(5).await)).await.unwrap();
    // A tree that is past the ceiling already may still go up.
    sqlx::query(r#"update "folders" set "parent_id" = $1::uuid where "id" = $2::uuid"#)
        .bind(level(7).await)
        .bind(&branch[0])
        .execute(db)
        .await
        .unwrap();
    move_folder_for(db, "u1", &branch[0], Some(&level(6).await)).await.unwrap();
    move_folder_for(db, "u1", &branch[0], None).await.unwrap();
    assert_eq!(delete_folder_for(db, None, "u1", &branch[0], true).await.unwrap().folders, 3);

    // Files: move in, list, delete folder only, delete with contents.
    let a = upload(db, "u1", "aaaa", 10, None, None).await;
    let b = upload(db, "u1", "bbbb", 20, None, None).await;
    let theirs = upload(db, "u2", "cccc", 30, None, None).await;
    let ids = vec![json!(a.to_string()), json!(theirs.to_string()), json!("junk")];
    assert_eq!(move_uploads_to_folder_for(db, "u1", &ids, Some(&child.id.to_string())).await.unwrap(), 1);
    assert_eq!(count_unfiled_uploads_for(db, "u1").await.unwrap(), 1);
    let tree = modlight_server::data::folders::folder_tree(db, "u1").await.unwrap();
    let root = tree.iter().find(|n| n.id == docs.id).unwrap();
    assert_eq!((root.count, root.total_count, root.total_size), (0, 1, 10));
    let crumbs = modlight_server::data::folders::folder_path(db, "u1", &child.id.to_string()).await.unwrap();
    assert_eq!(crumbs.iter().map(|c| c.slug.as_str()).collect::<Vec<_>>(), vec!["docs", "zrodla"]);

    let moved = move_unfiled_to_folder_for(db, "u1", None).await.unwrap();
    assert_eq!((moved.moved, moved.folder_name.as_str()), (1, "Wszystko"));
    let again = move_unfiled_to_folder_for(db, "u1", Some(&json!("wszystko"))).await.unwrap();
    assert_eq!((again.moved, again.folder_id, again.folder_name.as_str()), (0, moved.folder_id, "Wszystko"));

    let plain = delete_folder_for(db, None, "u1", &moved.folder_id.to_string(), false).await.unwrap();
    assert_eq!((plain.folders, plain.trashed), (1, 0));
    let folder_of_b: Option<Uuid> =
        sqlx::query_scalar(r#"select "folder_id" from "uploads" where "id" = $1"#).bind(b).fetch_one(db).await.unwrap();
    assert_eq!(folder_of_b, None);
    let deep = delete_folder_for(db, None, "u1", &docs.id.to_string(), true).await.unwrap();
    assert_eq!((deep.folders, deep.trashed), (2, 1));
    let trashed: Option<JsDate> = sqlx::query_scalar(r#"select "deleted_at" from "uploads" where "id" = $1"#)
        .bind(a)
        .fetch_one(db)
        .await
        .unwrap();
    assert!(trashed.is_some());
    t.drop().await;
}

/// Slugs are unique under one parent, so a private "Photos" inside another folder has the
/// slug of the public one. The gallery showed whichever row came first, and answered 404
/// when that was the private one.
#[tokio::test]
async fn a_public_folder_is_found_beside_a_private_namesake() {
    use modlight_server::data::folders::get_public_folder;
    use modlight_server::folders::*;
    let t = db_or_skip!();
    let db = &t.pool;
    user(db, "u1", "alice").await;
    let work = create_folder_for(db, "u1", Some(&json!("Work")), None).await.unwrap();
    let private = create_folder_for(db, "u1", Some(&json!("Photos")), Some(&work.id.to_string())).await.unwrap();
    let public = create_folder_for(db, "u1", Some(&json!("Photos")), None).await.unwrap();
    assert_eq!(private.slug, public.slug);
    assert!(get_public_folder(db, "alice", "photos").await.unwrap().is_none(), "both are private");
    set_folder_visibility_for(db, "u1", &public.id.to_string(), true).await.unwrap();
    let shown = get_public_folder(db, "alice", "photos").await.unwrap().expect("the public one");
    assert_eq!(shown.folder.id, public.id);
    t.drop().await;
}

#[tokio::test]
async fn listing_and_operations() {
    use modlight_server::data::uploads::*;
    use modlight_server::uploads::*;
    let t = db_or_skip!();
    let db = &t.pool;
    user(db, "u1", "alice").await;
    user(db, "u2", "bob").await;
    let a = upload(db, "u1", "alpha", 100, None, None).await;
    let _b = upload(db, "u1", "beta", 300, None, None).await;
    let theirs = upload(db, "u2", "gamma", 5, None, None).await;

    let page =
        list_uploads(db, &ListParams { user_id: "u1".into(), sort: Some("largest".into()), ..Default::default() })
            .await
            .unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.items[0].code, "beta");
    let found =
        list_uploads(db, &ListParams { user_id: "u1".into(), search: Some("ALP".into()), ..Default::default() })
            .await
            .unwrap();
    assert_eq!(found.total, 1);
    // Every word counts, in any order. The text used to be looked for as it was typed, with
    // its spaces: "alp png" found nothing. A name from the Finder has its accents as signs
    // of their own ("z" and a dot); typed on a keyboard they are one, and the two are
    // different texts to PostgreSQL.
    let named = |name: &str| {
        let name = name.to_string();
        async move {
            sqlx::query(r#"update "uploads" set "filename" = $1 where "code" = 'beta'"#)
                .bind(name)
                .execute(db)
                .await
                .unwrap();
        }
    };
    let search = async |text: &str| {
        let params = ListParams { user_id: "u1".into(), search: Some(text.into()), ..Default::default() };
        let page = list_uploads(db, &params).await.unwrap();
        assert_eq!(page.total, page.items.len() as i64, "{text}");
        let mut codes: Vec<String> = page.items.into_iter().map(|u| u.code).collect();
        codes.sort();
        codes
    };
    named("Faktura_maj_2026.pdf").await;
    for text in ["faktura maj", "2026 faktura", " maj ", "bet 2026"] {
        assert_eq!(search(text).await, ["beta"], "{text}");
    }
    assert!(search("faktura czerwiec").await.is_empty());
    assert_eq!(search("  ").await, ["alpha", "beta"]);
    named("z\u{307}o\u{301}\u{142}w.png").await;
    assert_eq!(search("\u{17c}\u{f3}\u{142}w").await, ["beta"]);
    assert_eq!(search("z\u{307}o\u{301}\u{142}").await, ["beta"]);
    named("\u{17c}\u{f3}\u{142}w.png").await;
    assert_eq!(search("z\u{307}o\u{301}\u{142}w png").await, ["beta"]);
    // Without the accents, as on a phone or in a hurry; or with them, for a name without.
    named("Zażółć GĘŚLĄ jaźń (1).png").await;
    for text in ["zazolc", "gesla JAZN", "zażółć", "ZAŻÓŁĆ", "gęślą", "jaz\u{301}n", "(1)", "ga%la ja", "g__l"]
    {
        let found = if text.starts_with("ga") { &[][..] } else { &["beta"][..] };
        assert_eq!(search(text).await, found, "{text}");
    }
    named("Zaz\u{307}o\u{301}\u{142}c\u{301}.png").await;
    assert_eq!(search("zazolc.png").await, ["beta"]);
    named("wakacje.png").await;
    assert_eq!(search("wąkację").await, ["beta"]);
    // A regular expression finds them now, and none of its signs means anything in a search.
    for text in ["w.k", "(", "[a-z]", "*", "+", "?", "wakacje|x", "^wakacje", "\\", "{1}", "\\d", "***=wakacje"] {
        assert!(search(text).await.is_empty(), "{text}");
    }
    assert_eq!(search("wakacje\0").await, ["beta"]);
    named("beta.png").await;
    let images = list_uploads(
        db,
        &ListParams { user_id: "u1".into(), kind: Some("image".into()), min_size: Some(200.0), ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(images.total, 1);
    // A non-uuid folder id is a Postgres error, as upstream.
    assert!(
        list_uploads(
            db,
            &ListParams { user_id: "u1".into(), folder: FolderFilter::Folder("x".into()), ..Default::default() }
        )
        .await
        .is_err()
    );
    assert_eq!(kind_counts(db, "u1").await.unwrap()["image"], 2);
    let stats = user_stats(db, "u1").await.unwrap();
    assert_eq!((stats.count, stats.total_size), (2, 400));

    let me =
        UploadActor { user_id: "u1".into(), email: Some("u1@example.test".into()), is_admin: false, ip: "test".into() };
    let admin = UploadActor { user_id: "u1".into(), is_admin: true, ..me.clone() };
    // Somebody else's id is "Not found" for a user and reachable for an admin.
    assert!(get_actionable_upload(db, &me, Some(&json!(theirs.to_string()))).await.is_err());
    let rows = set_published_for(db, &admin, &[json!(theirs.to_string())], false).await.unwrap();
    assert!(!rows[0].published);
    let audited: i64 =
        sqlx::query_scalar(r#"select count(*) from "audit_log" where "action" = 'admin.upload.published'"#)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(audited, 1);

    let v = set_vanity_for(db, &me, Some(&json!(a.to_string())), Some(&json!("My Shot!"))).await.unwrap();
    assert_eq!(v.code, "my-shot");
    let err = set_vanity_for(db, &me, Some(&json!(a.to_string())), Some(&json!("login"))).await.unwrap_err();
    assert_eq!(err.to_string(), "\"login\" is reserved by the app");
    let err = set_vanity_for(db, &me, Some(&json!(a.to_string())), Some(&json!("beta"))).await.unwrap_err();
    assert_eq!(err.to_string(), "That URL is already taken");

    let rows = set_max_views_for(db, &me, &[json!(a.to_string())], Some(&json!(0)), false).await.unwrap();
    assert_eq!(rows[0].max_views, Some(1));
    assert!(set_max_views_for(db, &me, &[json!(a.to_string())], Some(&json!(1e20)), false).await.is_err());
    // From now on: whatever was counted since the caller last looked is on top.
    sqlx::query(r#"update "uploads" set "views" = 10 where "id" = $1"#).bind(a).execute(db).await.unwrap();
    let rows = set_max_views_for(db, &me, &[json!(a.to_string())], Some(&json!(1)), true).await.unwrap();
    assert_eq!(rows[0].max_views, Some(11));
    let stored: Option<i32> =
        sqlx::query_scalar(r#"select "max_views" from "uploads" where "id" = $1"#).bind(a).fetch_one(db).await.unwrap();
    assert_eq!(stored, Some(11));
    let rows = set_max_views_for(db, &me, &[json!(a.to_string())], Some(&json!(null)), true).await.unwrap();
    assert_eq!(rows[0].max_views, None);
    let rows = set_password_for(db, &me, &[json!(a.to_string())], Some(&json!("hunter2"))).await.unwrap();
    assert!(rows[0].password_hash.as_deref().unwrap().starts_with("scrypt$"));
    let rows =
        set_expiry_for(db, &me, &[json!(a.to_string())], Some(&json!("2030-01-01T00:00:00.000Z"))).await.unwrap();
    assert_eq!(rows[0].expires_at.unwrap().to_iso_string(), "2030-01-01T00:00:00.000Z");

    // Trash: totals and the empty, with the bytes and the quota.
    let dir = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageDriver> = Arc::new(LocalDriver::new(dir.path().to_str().unwrap()));
    sqlx::query(r#"update "uploads" set "deleted_at" = now() where "owner_id" = 'u1'"#).execute(db).await.unwrap();
    sqlx::query(r#"update "user" set "used_quota" = 1000 where "id" = 'u1'"#).execute(db).await.unwrap();
    let totals = trash_totals_for(db, &me, "alice").await.unwrap();
    assert_eq!((totals.files, totals.bytes), (2, 400));
    assert!(trash_totals_for(db, &me, "bob").await.is_err());
    let emptied = empty_trash_for(db, storage.as_ref(), &me, "alice").await.unwrap();
    assert_eq!((emptied.files, emptied.bytes, emptied.failed), (2, 400, 0));
    let used: i64 =
        sqlx::query_scalar(r#"select "used_quota" from "user" where "id" = 'u1'"#).fetch_one(db).await.unwrap();
    assert_eq!(used, 600);
    t.drop().await;
}

/// Files the sort key cannot tell apart came in a different order for every page, so walking
/// through the library showed some of them twice and others on no page at all.
#[tokio::test]
async fn the_pages_of_a_listing_hold_every_file_once() {
    use modlight_server::data::uploads::*;
    let t = db_or_skip!();
    let db = &t.pool;
    user(db, "u1", "alice").await;
    sqlx::query(
        r#"insert into "uploads" ("owner_id", "code", "filename", "ext", "mime_type", "size", "storage_key", "delete_token", "deleted_at")
           select 'u1', 'c' || n || '-' || gone, 'same.png', 'png', 'image/png', 7, 'u1/' || n || gone, 't' || n || gone,
                  case when gone then now() end
           from generate_series(1, 100) n, (values (true), (false)) g(gone)"#,
    )
    .execute(db)
    .await
    .unwrap();
    let list = |sort: &str, page: f64, within_last_page: bool| ListParams {
        user_id: "u1".into(),
        sort: Some(sort.into()),
        trashed: sort == SORT_DELETED,
        page: Some(page),
        per_page: Some(30),
        within_last_page,
        ..Default::default()
    };
    for sort in ["newest", "oldest", "largest", "smallest", "name", "views", SORT_DELETED] {
        let mut seen = std::collections::HashSet::new();
        for page in 1..=4 {
            let page = list_uploads(db, &list(sort, f64::from(page), false)).await.unwrap();
            assert_eq!(page.total, 100);
            seen.extend(page.items.into_iter().map(|u| u.id));
        }
        assert_eq!(seen.len(), 100, "{sort}");
    }

    // The panel's pages end with the last one: the library was "empty" after the only file
    // of its last page was moved away. An API client still finds the end by an empty page.
    let past = list_uploads(db, &list("newest", 9.0, true)).await.unwrap();
    assert_eq!((past.page, past.items.len(), past.total), (4, 10, 100));
    let past = list_uploads(db, &list("newest", 9.0, false)).await.unwrap();
    assert_eq!((past.page, past.items.len(), past.total), (9, 0, 100));
    sqlx::query(r#"delete from "uploads""#).execute(db).await.unwrap();
    let none = list_uploads(db, &list("newest", 9.0, true)).await.unwrap();
    assert_eq!((none.items.len(), none.total), (0, 0));

    // The trash: what was thrown away last is on top, however old the file is.
    for (code, age, gone) in [("old", 300, 1), ("new", 2, 9), ("middle", 20, 5)] {
        let id = upload(db, "u1", code, 1, None, None).await;
        sqlx::query(
            r#"update "uploads" set "created_at" = now() - make_interval(days => $2), "deleted_at" = now() - make_interval(hours => $3) where "id" = $1"#,
        )
        .bind(id)
        .bind(age)
        .bind(gone)
        .execute(db)
        .await
        .unwrap();
    }
    let trash = list_uploads(db, &list(SORT_DELETED, 1.0, true)).await.unwrap();
    assert_eq!(trash.items.iter().map(|u| u.code.as_str()).collect::<Vec<_>>(), ["old", "middle", "new"]);
    t.drop().await;
}

#[tokio::test]
async fn duplicates_scan_and_dismissals() {
    use modlight_server::data::duplicates::*;
    let t = db_or_skip!();
    let db = &t.pool;
    user(db, "u1", "alice").await;
    let sum = "a".repeat(64);
    let other = "b".repeat(64);
    upload(db, "u1", "one", 10, Some(&sum), None).await;
    upload(db, "u1", "two", 10, Some(&sum), None).await;
    upload(db, "u1", "three", 7, Some(&other), None).await;
    upload(db, "u1", "four", 7, Some(&other), None).await;
    upload(db, "u1", "five", 7, None, None).await;
    let config = modlight_server::Config::from_env_map(&Default::default()).unwrap();
    let scan = scan_duplicates(db, &config, "u1").await.unwrap();
    assert_eq!((scan.total_groups, scan.total_files, scan.reclaimable, scan.unchecksummed), (2, 4, 17, 1));
    assert_eq!(scan.groups[0].checksum, sum);
    assert_eq!(scan.groups[0].files[0].url, "http://localhost:8420/alice/one.png");
    let kept = dismiss_checksums(db, "u1", &[DismissalInput { checksum: sum.clone(), copies: 2.0, bytes: 20.0 }])
        .await
        .unwrap();
    assert_eq!(kept, 1);
    let scan = scan_duplicates(db, &config, "u1").await.unwrap();
    assert_eq!((scan.active.groups, scan.dismissed_groups), (1, 1));
    assert!(scan.groups.last().unwrap().dismissed);
    let (totals, due) = duplicate_reminder(db, "u1").await.unwrap();
    assert_eq!((totals.groups, totals.redundant, due), (1, 1, false));
    assert_eq!(totals, scan.active);
    assert_eq!(restore_checksums(db, "u1", std::slice::from_ref(&sum)).await.unwrap(), 1);

    // The same sets as upstream's own statement finds, whatever lies around them: copies in
    // the trash, files without a checksum or with an empty one, somebody else's.
    user(db, "u2", "bob").await;
    let (half, gone, three) = ("c".repeat(64), "d".repeat(64), "e".repeat(64));
    for (owner, code, size, checksum, trashed) in [
        ("u1", "six", 10, sum.as_str(), true),
        ("u1", "seven", 3, &half, false),
        ("u1", "eight", 3, &half, true),
        ("u1", "nine", 4, &gone, true),
        ("u1", "ten", 4, &gone, true),
        ("u1", "e1", 5, &three, false),
        ("u1", "e2", 6, &three, false),
        ("u1", "e3", 5, &three, false),
        ("u1", "empty1", 8, "", false),
        ("u1", "empty2", 8, "", false),
        ("u2", "b1", 7, &other, false),
        ("u2", "b2", 3, &half, false),
    ] {
        let id = upload(db, owner, code, size, Some(checksum), None).await;
        if trashed {
            sqlx::query(r#"update "uploads" set "deleted_at" = now() where "id" = $1"#)
                .bind(id)
                .execute(db)
                .await
                .unwrap();
        }
    }
    for owner in ["u1", "u2"] {
        let upstream: (i32, i32, i64) = sqlx::query_as(
            r#"with dupes as (
                 select "checksum", count(*)::int as copies, sum("size")::bigint as bytes, max("size")::bigint as keep
                 from "uploads"
                 where "owner_id" = $1 and "deleted_at" is null and "checksum" is not null and length("checksum") > 0
                 group by "checksum" having count(*) > 1)
               select count(*)::int, coalesce(sum(copies - 1), 0)::int, coalesce(sum(bytes - keep), 0)::bigint from dupes"#,
        )
        .bind(owner)
        .fetch_one(db)
        .await
        .unwrap();
        let (totals, _) = duplicate_reminder(db, owner).await.unwrap();
        assert_eq!(
            (totals.groups, totals.redundant, totals.reclaimable),
            (upstream.0.into(), upstream.1.into(), upstream.2)
        );
        let scan = scan_duplicates(db, &config, owner).await.unwrap();
        assert_eq!(scan.active, totals);
        assert_eq!(scan.total_groups, if owner == "u1" { 3 } else { 0 });
    }
    t.drop().await;
}

/// What somebody else does to ANOTHER trashed row at the moment the sweep
/// deletes its first object.
enum Race {
    /// Purges it (its row and its owner's refund): the owner's own "Empty
    /// trash", or a second server process, running beside the sweep.
    Purge(Uuid),
    /// Restores it from the trash.
    Restore(Uuid),
}

/// A storage that lets [`Race`] happen in the middle of a sweep.
struct RacedStorage {
    inner: LocalDriver,
    pool: PgPool,
    race: Race,
    raced: std::sync::atomic::AtomicBool,
}

impl StorageDriver for RacedStorage {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn write<'a>(
        &'a self,
        path: &'a str,
        body: modlight_server::storage::ByteStream,
    ) -> futures_util::future::BoxFuture<'a, anyhow::Result<()>> {
        self.inner.write(path, body)
    }
    fn ingest_local_file<'a>(
        &'a self,
        local: &'a std::path::Path,
        path: &'a str,
    ) -> futures_util::future::BoxFuture<'a, anyhow::Result<()>> {
        self.inner.ingest_local_file(local, path)
    }
    fn read_stream<'a>(
        &'a self,
        path: &'a str,
        range: Option<modlight_server::storage::ByteRange>,
    ) -> futures_util::future::BoxFuture<'a, anyhow::Result<modlight_server::storage::ByteStream>> {
        self.inner.read_stream(path, range)
    }
    fn read_buffer<'a>(&'a self, path: &'a str) -> futures_util::future::BoxFuture<'a, anyhow::Result<bytes::Bytes>> {
        self.inner.read_buffer(path)
    }
    fn stat<'a>(
        &'a self,
        path: &'a str,
    ) -> futures_util::future::BoxFuture<'a, anyhow::Result<Option<modlight_server::storage::StatResult>>> {
        self.inner.stat(path)
    }
    fn delete<'a>(&'a self, path: &'a str) -> futures_util::future::BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            if !self.raced.swap(true, std::sync::atomic::Ordering::SeqCst) {
                match self.race {
                    Race::Purge(other) => {
                        let size: i64 = sqlx::query_scalar(r#"delete from "uploads" where "id" = $1 returning "size""#)
                            .bind(other)
                            .fetch_one(&self.pool)
                            .await?;
                        sqlx::query(
                            r#"update "user" set "used_quota" = greatest(0, "used_quota" - $1) where "id" = 'racer'"#,
                        )
                        .bind(size)
                        .execute(&self.pool)
                        .await?;
                    }
                    Race::Restore(other) => {
                        modlight_server::media::actions::restore_media(&self.pool, other).await?;
                    }
                }
            }
            self.inner.delete(path).await
        })
    }
    fn delete_prefix<'a>(&'a self, prefix: &'a str) -> futures_util::future::BoxFuture<'a, anyhow::Result<()>> {
        self.inner.delete_prefix(prefix)
    }
}

/// Hunt 2026-11-11 (SRVF-05): the trash sweep refunds the quota of the rows IT
/// deleted, not of every row it read. A row purged by somebody else in between
/// was refunded twice, so an account could store more than its quota (two
/// "Empty trash" calls racing the sweep, or each other, lower `used_quota`
/// below what the account really holds).
#[tokio::test]
async fn the_trash_sweep_refunds_only_what_it_deleted() {
    let db = db_or_skip!();
    user(&db.pool, "racer", "racer").await;
    sqlx::query(r#"update "user" set "used_quota" = 1000 where "id" = 'racer'"#).execute(&db.pool).await.unwrap();
    let a = upload(&db.pool, "racer", "a", 100, None, None).await;
    let _b = upload(&db.pool, "racer", "b", 200, None, None).await;
    // `b` is swept first; `a` is purged by somebody else meanwhile.
    sqlx::query(
        r#"update "uploads" set "deleted_at" = now() - case when "code" = 'b' then interval '41 days' else interval '40 days' end
           where "owner_id" = 'racer'"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let storage = RacedStorage {
        inner: LocalDriver::new(dir.path().to_str().unwrap()),
        pool: db.pool.clone(),
        race: Race::Purge(a),
        raced: std::sync::atomic::AtomicBool::new(false),
    };
    let swept =
        modlight_server::maintenance::trash::purge_expired_trash_with(&db.pool, &storage, JsDate::now()).await.unwrap();
    let used: i64 = sqlx::query_scalar(r#"select "used_quota" from "user" where "id" = 'racer'"#)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    // 1000 - 100 (refunded by whoever purged `a`) - 200 (the sweep's own `b`).
    assert_eq!(used, 700, "a row purged by somebody else was refunded again");
    assert_eq!((swept.deleted, swept.bytes), (1, 200));
    db.drop().await;
}

/// Files uploaded before storage keys were unique may share an object (one code used
/// twice). The sweep deleted it with the first of them, and the other file, still in its
/// owner's library, opened as nothing.
#[tokio::test]
async fn the_trash_sweep_keeps_an_object_another_file_has() {
    let db = db_or_skip!();
    user(&db.pool, "twin", "twin").await;
    let old = upload(&db.pool, "twin", "a", 100, None, None).await;
    let live = upload(&db.pool, "twin", "b", 100, None, None).await;
    let trash = async |id: Uuid| {
        sqlx::query(
            r#"update "uploads" set "deleted_at" = now() - interval '40 days', "storage_key" = 'twin/shared.png'
               where "id" = $1"#,
        )
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    };
    sqlx::query(r#"update "uploads" set "storage_key" = 'twin/shared.png' where "id" = $1"#)
        .bind(live)
        .execute(&db.pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("twin")).unwrap();
    let object = dir.path().join("twin/shared.png");
    std::fs::write(&object, b"both of them").unwrap();
    let storage = LocalDriver::new(dir.path().to_str().unwrap());
    let sweep =
        async || modlight_server::maintenance::trash::purge_expired_trash_with(&db.pool, &storage, JsDate::now()).await;

    trash(old).await;
    assert_eq!(sweep().await.unwrap().deleted, 1);
    assert!(object.exists(), "the other file lost its bytes");
    trash(live).await;
    assert_eq!(sweep().await.unwrap().deleted, 1);
    assert!(!object.exists());
    db.drop().await;
}

/// Hunt 2026-11-11 round 2 (SRVF-N8): a file restored while the sweep is
/// working through the trash stays restored, bytes and all. The sweep used to
/// delete every object of the batch it had read and then every row, so a file
/// restored in between came back as nothing (its row deleted after the
/// restore succeeded, or pointing at a deleted object).
#[tokio::test]
async fn a_file_restored_during_the_sweep_survives_it() {
    let db = db_or_skip!();
    user(&db.pool, "racer", "racer").await;
    sqlx::query(r#"update "user" set "used_quota" = 300 where "id" = 'racer'"#).execute(&db.pool).await.unwrap();
    let _a = upload(&db.pool, "racer", "a", 100, None, None).await;
    let b = upload(&db.pool, "racer", "b", 200, None, None).await;
    sqlx::query(
        r#"update "uploads" set "deleted_at" = now() - case when "code" = 'a' then interval '41 days' else interval '40 days' end
           where "owner_id" = 'racer'"#,
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for key in ["racer/a.png", "racer/b.png"] {
        std::fs::create_dir_all(dir.path().join("racer")).unwrap();
        std::fs::write(dir.path().join(key), b"bytes").unwrap();
    }
    let storage = RacedStorage {
        inner: LocalDriver::new(dir.path().to_str().unwrap()),
        pool: db.pool.clone(),
        race: Race::Restore(b),
        raced: std::sync::atomic::AtomicBool::new(false),
    };
    let swept =
        modlight_server::maintenance::trash::purge_expired_trash_with(&db.pool, &storage, JsDate::now()).await.unwrap();
    let restored: Option<Option<JsDate>> = sqlx::query_scalar(r#"select "deleted_at" from "uploads" where "id" = $1"#)
        .bind(b)
        .fetch_optional(&db.pool)
        .await
        .unwrap();
    assert_eq!(restored, Some(None), "the restored file's row was swept away");
    assert!(dir.path().join("racer/b.png").exists(), "the restored file's bytes were swept away");
    assert!(!dir.path().join("racer/a.png").exists());
    assert_eq!((swept.deleted, swept.bytes), (1, 100));
    let used: i64 = sqlx::query_scalar(r#"select "used_quota" from "user" where "id" = 'racer'"#)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(used, 200);
    db.drop().await;
}
