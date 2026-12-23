//! Port of `lib/folders.ts`: folder operations, with no idea who is logged in.
//!
//! Each function takes the owner's id instead of calling `requireUser()`, so
//! the panel's server actions and `app/api/folders/route.ts` run the same code.
//! The rules that must not diverge are the depth ceiling, slug uniqueness,
//! cycle prevention, the two delete modes, and above all OWNERSHIP - which is
//! folded into every WHERE clause, never checked after a row comes back.
//!
//! Ids the upstream code passes to Postgres unchecked are bound as text and
//! cast (`$1::uuid`), so a malformed one fails the same way it did upstream.

use std::collections::{HashMap, HashSet};

use sqlx::{PgConnection, PgPool};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::db::models::{Columns, Folder, JsDate};
use crate::naming::{js_slice_utf8, slugify_name};
use crate::storage::StorageDriver;
use crate::upload::folder_target::is_uuid;

/// How deep folders may nest. Depth 1 is a root folder.
pub const MAX_FOLDER_DEPTH: usize = 8;
/// Longest folder name we store (`folders.name` is varchar(120)).
pub const FOLDER_NAME_MAX: usize = 120;
/// Ceiling on one "move these files" call.
pub const MOVE_UPLOADS_MAX: usize = 1000;
/// How many folders a dropped one may be made of ([`make_folders_for`]).
pub const FOLDERS_AT_ONCE: usize = 500;

/// Why an operation was refused (`FolderIssue`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderIssue {
    NotFound,
    InvalidName,
    TooDeep,
    Cycle,
    /// Not upstream: more than [`FOLDERS_AT_ONCE`].
    TooMany,
}

impl FolderIssue {
    pub fn as_str(self) -> &'static str {
        match self {
            FolderIssue::NotFound => "not-found",
            FolderIssue::InvalidName => "invalid-name",
            FolderIssue::TooDeep => "too-deep",
            FolderIssue::Cycle => "cycle",
            FolderIssue::TooMany => "too-many",
        }
    }
}

/// `FolderOpError`: a refusal with a reason (mapped to a status by the HTTP
/// surface) and the message the panel shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct FolderOpError {
    pub reason: FolderIssue,
    pub message: String,
}

fn not_found() -> FolderOpError {
    FolderOpError { reason: FolderIssue::NotFound, message: "Folder not found".into() }
}

fn too_deep() -> FolderOpError {
    FolderOpError {
        reason: FolderIssue::TooDeep,
        message: format!("Folders can be nested at most {MAX_FOLDER_DEPTH} levels deep"),
    }
}

/// A refusal or an unexpected failure (database, storage).
#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    #[error(transparent)]
    Op(#[from] FolderOpError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<sqlx::Error> for FolderError {
    fn from(e: sqlx::Error) -> Self {
        FolderError::Other(e.into())
    }
}

pub type FolderResult<T> = Result<T, FolderError>;

/// `FolderRecord = typeof folders.$inferSelect`
pub type FolderRecord = Folder;

fn select_folder(where_clause: &str) -> String {
    format!("select {} from {} where {where_clause}", Folder::COLUMNS, Folder::TABLE)
}

/// Fetch a folder the caller owns, or refuse. Somebody else's id, an id that
/// never existed and a string that is not a uuid at all produce the SAME
/// answer (no oracle for "is this id real, and whose is it").
pub async fn get_owned_folder(db: &PgPool, user_id: &str, id: &str) -> FolderResult<FolderRecord> {
    if !is_uuid(id) {
        return Err(not_found().into());
    }
    let sql = select_folder(r#"("folders"."id" = $1::uuid and "folders"."owner_id" = $2) limit 1"#);
    let row: Option<Folder> = sqlx::query_as(&sql).bind(id).bind(user_id).fetch_optional(db).await?;
    row.ok_or_else(|| not_found().into())
}

/// Slugs are unique per (owner, parent): pick a friendly free slug instead of
/// surfacing a constraint violation. Not upstream: `this` folder itself is no
/// clash, and a `public` folder also steps aside for the owner's other public
/// ones ([`public_twin`]).
async fn free_slug(
    db: &mut PgConnection,
    user_id: &str,
    parent_id: Option<&str>,
    name: &str,
    this: Option<Uuid>,
    public: bool,
) -> FolderResult<String> {
    let base = {
        let s = slugify_name(name);
        if s.is_empty() { "folder".to_string() } else { s }
    };
    let mut slug = base.clone();
    let mut i: u32 = 2;
    loop {
        if !slug_taken(db, user_id, parent_id, &slug, this, public).await? {
            return Ok(slug);
        }
        slug = format!("{base}-{i}");
        if i > 500 {
            return Ok(format!("{base}-{}", JsDate::now().millis()));
        }
        i += 1;
    }
}

/// Does another folder of this owner have `slug` there ([`free_slug`])?
async fn slug_taken(
    db: &mut PgConnection,
    user_id: &str,
    parent_id: Option<&str>,
    slug: &str,
    this: Option<Uuid>,
    public: bool,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r#"select exists (select 1 from "folders"
           where "folders"."owner_id" = $1 and "folders"."slug" = $2 and "folders"."id" is distinct from $3
             and ("folders"."parent_id" is not distinct from $4::uuid or ($5 and "folders"."is_public")))"#,
    )
    .bind(user_id)
    .bind(slug)
    .bind(this)
    .bind(parent_id)
    .bind(public)
    .fetch_one(db)
    .await
}

/// Is another public folder of this owner at the same address? `/a/{tag}/{slug}`
/// names no parent, so of `Family/Photos` and `Work/Photos`, both public, only
/// the older one could be opened, under either link.
async fn public_twin(db: &mut PgConnection, user_id: &str, f: &Folder) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r#"select exists (select 1 from "folders" where "folders"."owner_id" = $1 and "folders"."slug" = $2
             and "folders"."id" <> $3 and "folders"."is_public")"#,
    )
    .bind(user_id)
    .bind(&f.slug)
    .bind(f.id)
    .fetch_one(db)
    .await
}

/// One folder of an owner's tree: its id and its parent.
type TreeRow = (Uuid, Option<Uuid>);

/// Lock this owner's folder tree for a change of its shape, and read it as it
/// is once the lock is held. Not upstream, which read the tree, decided, and
/// wrote in separate statements: a folder created inside a subtree while that
/// subtree was being deleted with its contents survived with a parent that no
/// longer exists (and its files stayed live), and two moves at once (A into
/// B, B into A) both passed the cycle check. Creating a subfolder, moving and
/// deleting now take these row locks first, in one order, so they queue; the
/// tree is read again AFTER the lock (a statement that waited for the lock
/// still sees the rows of its own start, not a folder inserted meanwhile).
async fn lock_tree(conn: &mut PgConnection, user_id: &str) -> sqlx::Result<Vec<TreeRow>> {
    sqlx::query(r#"select "id" from "folders" where "folders"."owner_id" = $1 order by "id" for update"#)
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query_as(r#"select "id", "parent_id" from "folders" where "folders"."owner_id" = $1"#)
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await
}

/// `id` and every folder beneath it (a cycle already in the data ends the walk).
fn subtree_of(rows: &[TreeRow], id: Uuid) -> Vec<Uuid> {
    let mut children_of: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (child, parent) in rows {
        if let Some(parent) = parent {
            children_of.entry(*parent).or_default().push(*child);
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![id];
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if let Some(children) = children_of.get(&cur) {
            stack.extend(children.iter().copied());
        }
        out.push(cur);
    }
    out
}

/// How many levels down `folder` sits. 0 for the root (no folder).
fn depth_in(rows: &[TreeRow], folder: Option<Uuid>) -> usize {
    let by_id: HashMap<Uuid, Option<Uuid>> = rows.iter().copied().collect();
    let mut depth = 0;
    let mut seen = std::collections::HashSet::new();
    let mut cur = folder.filter(|f| by_id.contains_key(f));
    while let Some(id) = cur {
        if !seen.insert(id) {
            break;
        }
        depth += 1;
        cur = by_id.get(&id).copied().flatten();
    }
    depth
}

/// How many levels `id` and the folders beneath it take.
fn height_in(rows: &[TreeRow], id: Uuid) -> usize {
    let above = depth_in(rows, Some(id));
    subtree_of(rows, id).into_iter().map(|f| depth_in(rows, Some(f)) + 1 - above).max().unwrap_or(1)
}

/// A caller's folder id among the locked rows; "not found" otherwise (gone
/// meanwhile, someone else's, or not a uuid at all: one answer).
fn locked_folder(rows: &[TreeRow], id: &str) -> Result<Uuid, FolderOpError> {
    Uuid::parse_str(id).ok().filter(|u| is_uuid(id) && rows.iter().any(|(r, _)| r == u)).ok_or_else(not_found)
}

/// Trim and bound a name the way `folders.name` needs it. `name` is the raw
/// argument: anything but a string counts as blank.
pub fn clean_name(name: Option<&serde_json::Value>, fallback: Option<&str>) -> Result<String, FolderOpError> {
    let trimmed = match name {
        // Without NUL, which no text of Postgres can have (upstream: 500).
        Some(serde_json::Value::String(s)) => crate::config::js_trim(&s.replace('\0', "")).to_string(),
        _ => String::new(),
    };
    if trimmed.is_empty() {
        return match fallback {
            None => {
                Err(FolderOpError { reason: FolderIssue::InvalidName, message: "Folder name cannot be empty".into() })
            }
            Some(f) => Ok(f.to_string()),
        };
    }
    // `.slice(0, 120)` may cut an emoji in half; what Postgres then stores
    // for the lone half is U+FFFD.
    Ok(js_slice_utf8(&trimmed, FOLDER_NAME_MAX))
}

/// `createFolderFor(userId, name, parentId = null)`. A truthy parent must be
/// owned and shallower than the ceiling; an empty-string parent is not
/// normalised to null (Postgres refuses it, as upstream).
pub async fn create_folder_for(
    db: &PgPool,
    user_id: &str,
    name: Option<&serde_json::Value>,
    parent_id: Option<&str>,
) -> FolderResult<FolderRecord> {
    let mut tx = db.begin().await?;
    if let Some(parent) = parent_id.filter(|p| !p.is_empty()) {
        get_owned_folder(db, user_id, parent).await?;
        // Under the tree lock: a parent deleted meanwhile is "not found".
        let rows = lock_tree(&mut tx, user_id).await?;
        let parent = locked_folder(&rows, parent)?;
        if depth_in(&rows, Some(parent)) >= MAX_FOLDER_DEPTH {
            return Err(too_deep().into());
        }
    }
    let clean = clean_name(name, Some("Folder"))?;
    let slug = free_slug(&mut tx, user_id, parent_id, &clean, None, false).await?;
    let sql = format!(
        r#"insert into "folders" ("owner_id", "parent_id", "name", "slug") values ($1, $2::uuid, $3, $4) returning {}"#,
        Folder::COLUMNS
    );
    let row: Folder =
        sqlx::query_as(&sql).bind(user_id).bind(parent_id).bind(&clean).bind(&slug).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(row)
}

/// The names in `Holidays/Rome`, as folders are called. Not cut off at the ceiling yet.
fn names_in(path: &str) -> Result<Vec<String>, FolderOpError> {
    let names = path.split('/').filter(|name| !crate::config::js_trim(name).is_empty());
    // A Mac may write `ż` as two characters.
    let as_one = |name: &str| serde_json::Value::String(name.nfc().collect());
    names.map(|name| clean_name(Some(&as_one(name)), Some("Folder"))).collect()
}

/// Not upstream: the folders `paths` name ("Holidays/Rome"), below `parent`, for the files of
/// a folder that is sent as it is. One that is there already, by its name, is the one: sent
/// again, after an upload that broke off, the files go where the first ones went. New ones
/// are private, as every folder begins.
///
/// Answers a folder for each path, in their order. `None` is the root, where `parent` is. A
/// path that goes deeper than folders may lie ends in the last one that may.
pub async fn make_folders_for(
    db: &PgPool,
    user_id: &str,
    parent: Option<Uuid>,
    paths: &[String],
) -> FolderResult<Vec<Option<Uuid>>> {
    let wanted = paths.iter().map(|path| names_in(path)).collect::<Result<Vec<_>, _>>()?;
    let all: HashSet<&[String]> = wanted.iter().flat_map(|names| (1..=names.len()).map(|n| &names[..n])).collect();
    if all.len() > FOLDERS_AT_ONCE {
        let message = format!("At most {FOLDERS_AT_ONCE} folders can be created at once");
        return Err(FolderOpError { reason: FolderIssue::TooMany, message }.into());
    }

    let mut tx = db.begin().await?;
    lock_tree(&mut tx, user_id).await?;
    // Two of these at once in an account without a folder to lock: one after the other.
    sqlx::query(r#"select "id" from "user" where "user"."id" = $1 for no key update"#)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    let there: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        r#"select "id", "parent_id", "name" from "folders" where "folders"."owner_id" = $1 order by "created_at", "id""#,
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    let rows: Vec<TreeRow> = there.iter().map(|(id, above, _)| (*id, *above)).collect();
    if parent.is_some_and(|parent| !rows.iter().any(|(id, _)| *id == parent)) {
        return Err(not_found().into());
    }
    let levels = MAX_FOLDER_DEPTH.saturating_sub(depth_in(&rows, parent));
    // The oldest of several with one name.
    let mut known: HashMap<(Option<Uuid>, String), Uuid> = HashMap::new();
    for (id, above, name) in there {
        known.entry((above, name.nfc().collect())).or_insert(id);
    }

    let mut found = Vec::with_capacity(wanted.len());
    for names in wanted {
        let mut at = parent;
        for name in names.into_iter().take(levels) {
            let id = match known.get(&(at, name.clone())) {
                Some(id) => *id,
                None => {
                    let above = at.map(|id| id.to_string());
                    let slug = free_slug(&mut tx, user_id, above.as_deref(), &name, None, false).await?;
                    let id: Uuid = sqlx::query_scalar(
                        r#"insert into "folders" ("owner_id", "parent_id", "name", "slug") values ($1, $2, $3, $4) returning "id""#,
                    )
                    .bind(user_id)
                    .bind(at)
                    .bind(&name)
                    .bind(&slug)
                    .fetch_one(&mut *tx)
                    .await?;
                    known.insert((at, name), id);
                    id
                }
            };
            at = Some(id);
        }
        found.push(at);
    }
    tx.commit().await?;
    Ok(found)
}

pub async fn rename_folder_for(
    db: &PgPool,
    user_id: &str,
    id: &str,
    name: Option<&serde_json::Value>,
) -> FolderResult<FolderRecord> {
    let f = get_owned_folder(db, user_id, id).await?;
    // No fallback: renaming to nothing is a mistake.
    let clean = clean_name(name, None)?;
    let parent = f.parent_id.map(|p| p.to_string());
    // Not upstream: the address changes with the word it is made of, and only then.
    // Correcting a capital letter moved a public folder from `trip` to `trip-2`, and
    // the link that was sent answered 404.
    let slug = if slugify_name(&clean) == slugify_name(&f.name) {
        f.slug.clone()
    } else {
        free_slug(&mut *db.acquire().await?, user_id, parent.as_deref(), &clean, Some(f.id), f.is_public).await?
    };
    let sql = format!(
        r#"update "folders" set "name" = $1, "slug" = $2 where ("folders"."id" = $3::uuid and "folders"."owner_id" = $4) returning {}"#,
        Folder::COLUMNS
    );
    let row: Option<Folder> =
        sqlx::query_as(&sql).bind(&clean).bind(&slug).bind(id).bind(user_id).fetch_optional(db).await?;
    Ok(row.unwrap_or(Folder { name: clean, slug, ..f }))
}

/// `DeleteFolderResult`
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct DeleteFolderResult {
    /// Folders removed (1 for a plain delete, the whole subtree otherwise).
    pub folders: i64,
    /// Files moved to the trash. Always 0 unless `with_contents` was set.
    pub trashed: i64,
}

/// Delete a folder, in one of two modes. Default ("folder only"): files fall
/// back to "no folder" and child folders are re-parented. `with_contents`: the
/// folder and its whole subtree go, and every live file inside lands in the
/// trash (soft-delete; bytes are reclaimed by the trash sweep 30 days later).
pub async fn delete_folder_for(
    db: &PgPool,
    storage: Option<&dyn StorageDriver>,
    user_id: &str,
    id: &str,
    with_contents: bool,
) -> FolderResult<DeleteFolderResult> {
    let f = get_owned_folder(db, user_id, id).await?;
    let mut tx = db.begin().await?;
    // Under the tree lock: nothing moves into, or is created inside, this
    // folder until the delete is done, and the subtree is the one that exists.
    let rows = lock_tree(&mut tx, user_id).await?;
    let root = locked_folder(&rows, id)?;
    if !with_contents {
        // The parent as it is under the lock (a move may have changed it).
        let parent = rows.iter().find(|(r, _)| *r == root).and_then(|(_, p)| *p);
        // Not upstream: the folder goes first, and a subfolder whose name is taken one
        // level up gets the next free address there. The move broke the unique index:
        // the page said "something went wrong" and the folder could not be deleted.
        sqlx::query(r#"delete from "folders" where ("folders"."id" = $1 and "folders"."owner_id" = $2)"#)
            .bind(f.id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"update "folders" set "parent_id" = $1 where ("folders"."parent_id" = $2 and "folders"."owner_id" = $3)
                 and not exists (select 1 from "folders" s where s."owner_id" = $3
                   and s."parent_id" is not distinct from $1 and s."slug" = "folders"."slug")"#,
        )
        .bind(parent)
        .bind(f.id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        let taken: Vec<(Uuid, String, bool)> = sqlx::query_as(
            r#"select "id", "name", "is_public" from "folders" where ("folders"."parent_id" = $1 and "folders"."owner_id" = $2)"#,
        )
        .bind(f.id)
        .bind(user_id)
        .fetch_all(&mut *tx)
        .await?;
        let up = parent.map(|p| p.to_string());
        for (child, name, public) in taken {
            let slug = free_slug(&mut tx, user_id, up.as_deref(), &name, Some(child), public).await?;
            sqlx::query(r#"update "folders" set "parent_id" = $1, "slug" = $2 where "folders"."id" = $3"#)
                .bind(parent)
                .bind(&slug)
                .bind(child)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(r#"update "uploads" set "folder_id" = null where ("uploads"."folder_id" = $1 and "uploads"."owner_id" = $2)"#)
            .bind(f.id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(DeleteFolderResult { folders: 1, trashed: 0 });
    }
    // The locked rows are this user's only.
    let subtree = subtree_of(&rows, root);
    let now = JsDate::now();
    let trashed: Vec<Uuid> = sqlx::query_scalar(
        r#"select "id" from "uploads" where ("uploads"."owner_id" = $1 and "uploads"."folder_id" = any($2) and "uploads"."deleted_at" is null)"#,
    )
    .bind(user_id)
    .bind(&subtree)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(
        r#"update "uploads" set "deleted_at" = $1, "updated_at" = $2 where ("uploads"."owner_id" = $3 and "uploads"."folder_id" = any($4) and "uploads"."deleted_at" is null)"#,
    )
    .bind(now)
    .bind(now)
    .bind(user_id)
    .bind(&subtree)
    .execute(&mut *tx)
    .await?;
    sqlx::query(r#"delete from "folders" where ("folders"."owner_id" = $1 and "folders"."id" = any($2))"#)
        .bind(user_id)
        .bind(&subtree)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    // Outside the transaction: storage is not transactional.
    if let Some(storage) = storage {
        for slice in trashed.chunks(16) {
            futures_util::future::join_all(slice.iter().map(|upload_id| async move {
                crate::media::derived_cache::purge_derived(storage, &upload_id.to_string()).await
            }))
            .await;
        }
    }
    Ok(DeleteFolderResult { folders: subtree.len() as i64, trashed: trashed.len() as i64 })
}

pub async fn move_folder_for(
    db: &PgPool,
    user_id: &str,
    id: &str,
    new_parent_id: Option<&str>,
) -> FolderResult<FolderRecord> {
    let f = get_owned_folder(db, user_id, id).await?;
    if let Some(parent) = new_parent_id.filter(|p| !p.is_empty()) {
        get_owned_folder(db, user_id, parent).await?;
    }
    // The checks and the write under the tree lock: two moves at once can no
    // longer both pass the cycle check (see `lock_tree`).
    let mut tx = db.begin().await?;
    let rows = lock_tree(&mut tx, user_id).await?;
    let moving = locked_folder(&rows, id)?;
    let parent = match new_parent_id.filter(|p| !p.is_empty()) {
        Some(p) => Some(locked_folder(&rows, p)?),
        None => None,
    };
    if parent.is_some_and(|p| subtree_of(&rows, moving).contains(&p)) {
        return Err(FolderOpError {
            reason: FolderIssue::Cycle,
            message: "A folder cannot be moved inside itself".into(),
        }
        .into());
    }
    // Not upstream: the folders inside count too. It looked at the new parent alone, so
    // a move took a whole branch past the ceiling, and the next one further still. A
    // tree that is past it already may go up, or sideways.
    let (above, before) = (depth_in(&rows, parent), depth_in(&rows, Some(moving)) - 1);
    let too_high = above + height_in(&rows, moving) > MAX_FOLDER_DEPTH && above > before;
    if above >= MAX_FOLDER_DEPTH || too_high {
        return Err(too_deep().into());
    }
    // Not upstream: a move keeps the address where it is free, for the same reason.
    let slug = if slug_taken(&mut tx, user_id, new_parent_id, &f.slug, Some(f.id), f.is_public).await? {
        free_slug(&mut tx, user_id, new_parent_id, &f.name, Some(f.id), f.is_public).await?
    } else {
        f.slug.clone()
    };
    let sql = format!(
        r#"update "folders" set "parent_id" = $1::uuid, "slug" = $2 where ("folders"."id" = $3::uuid and "folders"."owner_id" = $4) returning {}"#,
        Folder::COLUMNS
    );
    let row: Option<Folder> =
        sqlx::query_as(&sql).bind(new_parent_id).bind(&slug).bind(id).bind(user_id).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    let parent_uuid = new_parent_id.and_then(|p| Uuid::parse_str(p).ok());
    Ok(row.unwrap_or(Folder { parent_id: parent_uuid, slug, ..f }))
}

pub async fn set_folder_visibility_for(
    db: &PgPool,
    user_id: &str,
    id: &str,
    is_public: bool,
) -> FolderResult<FolderRecord> {
    let f = get_owned_folder(db, user_id, id).await?;
    // Not upstream: an address of its own ([`public_twin`]). Under the tree lock,
    // so two folders shared at once cannot both take it.
    let mut tx = db.begin().await?;
    lock_tree(&mut tx, user_id).await?;
    let slug = if is_public && !f.is_public && public_twin(&mut tx, user_id, &f).await? {
        let parent = f.parent_id.map(|p| p.to_string());
        free_slug(&mut tx, user_id, parent.as_deref(), &f.name, Some(f.id), true).await?
    } else {
        f.slug.clone()
    };
    let sql = format!(
        r#"update "folders" set "is_public" = $1, "slug" = $2 where ("folders"."id" = $3::uuid and "folders"."owner_id" = $4) returning {}"#,
        Folder::COLUMNS
    );
    let row: Option<Folder> =
        sqlx::query_as(&sql).bind(is_public).bind(&slug).bind(id).bind(user_id).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(row.unwrap_or(Folder { is_public, slug, ..f }))
}

/// [`move_files_for`]: how many files moved.
pub async fn move_uploads_to_folder_for(
    db: &PgPool,
    user_id: &str,
    upload_ids: &[serde_json::Value],
    folder_id: Option<&str>,
) -> FolderResult<i64> {
    Ok(move_files_for(db, user_id, upload_ids, folder_id).await?.len() as i64)
}

/// Move files into a folder (or out of every folder when `folder_id` is
/// `None`). Ownership is enforced inside the UPDATE; non-uuid ids are dropped
/// before the query; trashed rows move too. Answers each file with the folder it was in.
pub async fn move_files_for(
    db: &PgPool,
    user_id: &str,
    upload_ids: &[serde_json::Value],
    folder_id: Option<&str>,
) -> FolderResult<Vec<(Uuid, Option<Uuid>)>> {
    let ids: Vec<Uuid> = upload_ids
        .iter()
        .filter_map(|v| v.as_str())
        .filter(|s| is_uuid(s))
        .take(MOVE_UPLOADS_MAX)
        .filter_map(|s| Uuid::parse_str(s).ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(folder) = folder_id.filter(|f| !f.is_empty()) {
        get_owned_folder(db, user_id, folder).await?;
    }
    let moved = sqlx::query_as(
        r#"with "was" as (
             select "id", "folder_id" from "uploads" where "id" = any($3) and "owner_id" = $4 order by "id" for update
           )
           update "uploads" set "folder_id" = $1::uuid, "updated_at" = $2 from "was"
           where "uploads"."id" = "was"."id" returning "uploads"."id", "was"."folder_id""#,
    )
    .bind(folder_id)
    .bind(JsDate::now())
    .bind(&ids)
    .bind(user_id)
    .fetch_all(db)
    .await?;
    Ok(moved)
}

/// Files that belong to no folder at all (and aren't in the trash).
const UNFILED_SCOPE: &str =
    r#"("uploads"."owner_id" = $1 and "uploads"."folder_id" is null and "uploads"."deleted_at" is null)"#;

pub async fn count_unfiled_uploads_for(db: &PgPool, user_id: &str) -> FolderResult<i64> {
    let n: i32 = sqlx::query_scalar(&format!(r#"select count(*)::int from "uploads" where {UNFILED_SCOPE}"#))
        .bind(user_id)
        .fetch_one(db)
        .await?;
    Ok(i64::from(n))
}

/// Whether two folder names are one name to the person who reads them: whatever the case, and
/// however an accent was typed (a Mac may write `ó` as two characters).
fn same_name(a: &str, b: &str) -> bool {
    let fold = |s: &str| s.nfc().collect::<String>().to_lowercase();
    fold(a) == fold(b)
}

/// `{ moved, folderId, folderName }`
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveUnfiledResult {
    pub moved: i64,
    pub folder_id: Uuid,
    pub folder_name: String,
}

/// Sweep every loose file into one folder, creating it if needed: a single
/// UPDATE over the whole set, reusing an existing top-level folder with the
/// same name instead of creating a twin on the second run.
///
/// Not upstream, which looked for the same slug: a name without a Latin letter or a digit
/// has none, so files tidied into "Документы" went into the folder "Фото", and with "C++"
/// into "C".
pub async fn move_unfiled_to_folder_for(
    db: &PgPool,
    user_id: &str,
    folder_name: Option<&serde_json::Value>,
) -> FolderResult<MoveUnfiledResult> {
    let default = serde_json::Value::String("Wszystko".into());
    let clean = clean_name(Some(folder_name.unwrap_or(&default)), Some("Wszystko"))?;
    let mut tx = db.begin().await?;
    lock_tree(&mut tx, user_id).await?;
    let sql = select_folder(
        r#"("folders"."owner_id" = $1 and "folders"."parent_id" is null) order by "sort_order", "created_at", "id""#,
    );
    let top: Vec<Folder> = sqlx::query_as(&sql).bind(user_id).fetch_all(&mut *tx).await?;
    let target = match top.into_iter().find(|f| same_name(&f.name, &clean)) {
        Some(f) => f,
        None => {
            let slug = free_slug(&mut tx, user_id, None, &clean, None, false).await?;
            let sql = format!(
                r#"insert into "folders" ("owner_id", "parent_id", "name", "slug") values ($1, null, $2, $3) returning {}"#,
                Folder::COLUMNS
            );
            sqlx::query_as(&sql).bind(user_id).bind(&clean).bind(&slug).fetch_one(&mut *tx).await?
        }
    };
    let moved =
        sqlx::query(&format!(r#"update "uploads" set "folder_id" = $2, "updated_at" = $3 where {UNFILED_SCOPE}"#))
            .bind(user_id)
            .bind(target.id)
            .bind(JsDate::now())
            .execute(&mut *tx)
            .await?
            .rows_affected() as i64;
    tx.commit().await?;
    Ok(MoveUnfiledResult { moved, folder_id: target.id, folder_name: target.name })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn clean_names() {
        assert_eq!(clean_name(Some(&json!("  Docs  ")), Some("Folder")).unwrap(), "Docs");
        assert_eq!(clean_name(Some(&json!("   ")), Some("Folder")).unwrap(), "Folder");
        assert_eq!(clean_name(Some(&json!("a\0b \0")), Some("Folder")).unwrap(), "ab");
        assert_eq!(clean_name(Some(&json!("\0")), None).unwrap_err().reason, FolderIssue::InvalidName);
        assert_eq!(clean_name(Some(&json!(5)), Some("Folder")).unwrap(), "Folder");
        assert_eq!(clean_name(None, Some("Folder")).unwrap(), "Folder");
        assert_eq!(clean_name(Some(&json!("")), None).unwrap_err().reason, FolderIssue::InvalidName);
        assert_eq!(clean_name(Some(&json!("x".repeat(200))), None).unwrap().len(), 120);
    }
}
