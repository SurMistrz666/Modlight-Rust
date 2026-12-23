//! Not upstream: what the panel does to many files at once, module `library`, called by
//! the SPA's `src/library/actions.ts`. Upstream's panel calls `app/actions/uploads.ts`
//! once per file: 120 requests for a page of the library, each with its own session,
//! SELECT and UPDATE. Who may touch what, and the audit entry an administrator leaves,
//! are the same as there ([`crate::uploads`]).
//!
//! Every one of those answers the ids that went through: the page says how many did not.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::data::folders::list_user_folders;
use crate::data::uploads::{ListParams, file_item, list_uploads};
use crate::data::user_prefs::{get_default_folder_id, get_user_prefs};
use crate::folders::{FolderError, make_folders_for, move_files_for};
use crate::media::actions::{restore_many, soft_delete_many};
use crate::media::urls::user_base_url;
use crate::rpc::{ActionCtx, ActionError, ActionResult, RpcRegistry};
use crate::upload::folder_target::{FolderTargetError, resolve_folder_target};
use crate::uploads::{
    UploadActor, UploadError, UploadRecord, actionable_uploads, audit_foreign_upload, set_filename_for,
    set_published_for,
};

pub fn register(reg: &mut RpcRegistry) {
    reg.register("library", "trashFiles", trash_files);
    reg.register("library", "restoreFiles", restore_files);
    reg.register("library", "publishFiles", publish_files);
    reg.register("library", "renameFile", rename_file);
    reg.register("library", "makeFolders", make_folders);
    reg.register("library", "moveFiles", move_files);
    reg.register("library", "findFiles", find_files);
}

/// How many files [`find_files`] answers.
const FOUND: i64 = 8;

/// `findFiles(search): Promise<{ total: number, items: FileItem[], linkBase?: string,
/// copyRaw?: boolean }>`: the newest files the list finds for the same words, for the search over
/// the whole panel (`web/src/finder`), which asks while somebody types, and what the page of the
/// list builds their links from. That page counts the kinds and reads the folders as well.
async fn find_files(ctx: ActionCtx) -> ActionResult {
    let session = ctx.require_user().await?;
    let user = &session.user.id;
    let db = &ctx.state.db;
    let search = ctx.args.raw(0).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if search.is_empty() {
        return Ok(json!({ "total": 0, "items": [] }));
    }
    let params =
        ListParams { user_id: user.clone(), per_page: Some(FOUND), search: Some(search), ..Default::default() };
    let (found, folders, prefs) =
        tokio::try_join!(list_uploads(db, &params), list_user_folders(db, user), get_user_prefs(db, user))?;
    let names: HashMap<Uuid, String> = folders.into_iter().map(|folder| (folder.id, folder.name)).collect();
    let item = |file| file_item(file, file.folder_id.and_then(|id| names.get(&id).cloned()));
    let domain = prefs.and_then(|prefs| prefs.preferred_domain);
    Ok(json!({
        "total": found.total,
        "items": found.items.iter().map(item).collect::<Vec<_>>(),
        "linkBase": user_base_url(&ctx.state.config, domain.as_deref()),
        "copyRaw": session.user.copy_raw.unwrap_or(false),
    }))
}

/// `ids: string[]`, the first argument of each.
fn ids(ctx: &ActionCtx) -> &[Value] {
    match ctx.args.raw(0) {
        Some(Value::Array(ids)) => ids,
        _ => &[],
    }
}

async fn reachable(ctx: &ActionCtx) -> Result<(UploadActor, Vec<UploadRecord>, Vec<Uuid>), ActionError> {
    let actor = super::uploads::actor(ctx).await?;
    let rows = actionable_uploads(&ctx.state.db, &actor, ids(ctx)).await?;
    let done = rows.iter().map(|row| row.id).collect();
    Ok((actor, rows, done))
}

/// `trashFiles(ids): Promise<string[]>`
async fn trash_files(ctx: ActionCtx) -> ActionResult {
    let (actor, rows, done) = reachable(&ctx).await?;
    soft_delete_many(&ctx.state.db, &ctx.state.storage, &done).await?;
    for row in &rows {
        audit_foreign_upload(&ctx.state.db, &actor, row, "admin.upload.trashed", Map::new()).await;
    }
    ctx.revalidate_path("/dashboard");
    Ok(json!(done))
}

/// `restoreFiles(ids): Promise<string[]>`
async fn restore_files(ctx: ActionCtx) -> ActionResult {
    let (actor, rows, asked) = reachable(&ctx).await?;
    let done = restore_many(&ctx.state.db, &asked).await?;
    for row in rows.iter().filter(|row| done.contains(&row.id)) {
        audit_foreign_upload(&ctx.state.db, &actor, row, "admin.upload.restored", Map::new()).await;
    }
    ctx.revalidate_path("/dashboard");
    ctx.revalidate_path("/dashboard/trash");
    Ok(json!(done))
}

/// `publishFiles(ids, published): Promise<string[]>`. Sets what was asked for. The page
/// had to call `togglePublish`, which turns over whatever it finds: "Publish" made a file
/// private that another tab had published since.
async fn publish_files(ctx: ActionCtx) -> ActionResult {
    let actor = super::uploads::actor(&ctx).await?;
    let Some(Value::Bool(published)) = ctx.args.raw(1) else {
        return Err(ActionError::thrown("published must be true or false"));
    };
    let rows = set_published_for(&ctx.state.db, &actor, ids(&ctx), *published).await?;
    ctx.revalidate_path("/dashboard");
    Ok(json!(rows.iter().map(|row| row.id).collect::<Vec<Uuid>>()))
}

/// `renameFile(id, name): Promise<{ ok: true, filename } | { ok: false, error }>`, the error
/// being an [`crate::uploads::UploadIssue`]: the dialog says it in the reader's language.
async fn rename_file(ctx: ActionCtx) -> ActionResult {
    let actor = super::uploads::actor(&ctx).await?;
    match set_filename_for(&ctx.state.db, &actor, ctx.args.raw(0), ctx.args.raw(1)).await {
        Ok(media) => {
            ctx.revalidate_path("/dashboard");
            Ok(json!({ "ok": true, "filename": media.filename }))
        }
        Err(UploadError::Op(e)) => Ok(json!({ "ok": false, "error": e.reason.as_str() })),
        Err(UploadError::Other(e)) => Err(ActionError::Internal(e)),
    }
}

/// `makeFolders(into, paths): Promise<{ ok: true, ids: (string | null)[] } | { ok: false, error }>`,
/// one id for each path, `null` being "no folder" ([`make_folders_for`]). `into` is the folder
/// an upload names: an id, `root`, or nothing for the account's default.
async fn make_folders(ctx: ActionCtx) -> ActionResult {
    let user = ctx.require_user().await?.user.id;
    let db = &ctx.state.db;
    let into = match resolve_folder_target(db, &user, ctx.args.raw(0).and_then(Value::as_str)).await {
        Ok(target) => match target.explicit() {
            Some(folder) => folder,
            None => get_default_folder_id(db, &user).await?,
        },
        Err(FolderTargetError::Access(_)) => return Ok(json!({ "ok": false, "error": "not-found" })),
        Err(FolderTargetError::Db(e)) => return Err(e.into()),
    };
    let paths: Vec<String> = match ctx.args.raw(1) {
        Some(Value::Array(paths)) => paths.iter().map(|path| path.as_str().unwrap_or_default().to_string()).collect(),
        _ => Vec::new(),
    };
    match make_folders_for(db, &user, into, &paths).await {
        Ok(ids) => {
            ctx.revalidate_path("/dashboard");
            Ok(json!({ "ok": true, "ids": ids }))
        }
        Err(FolderError::Op(e)) => Ok(json!({ "ok": false, "error": e.reason.as_str() })),
        Err(FolderError::Other(e)) => Err(ActionError::Internal(e)),
    }
}

/// `moveFiles(ids, folderId): Promise<{ moved: number, from: { folderId: string | null, ids:
/// string[] }[] }>`: `moveUploadsToFolder`, which says how many went. "Undo" has to know where
/// each of them was, and only the server does. Those that were there already are not in `from`.
async fn move_files(ctx: ActionCtx) -> ActionResult {
    let user = ctx.require_user().await?.user.id;
    let folder = super::folders::parent_arg(ctx.args.raw(1))?;
    let moved = move_files_for(&ctx.state.db, &user, ids(&ctx), folder.as_deref()).await?;
    let mut from: BTreeMap<Option<Uuid>, Vec<Uuid>> = BTreeMap::new();
    for &(file, was) in &moved {
        if was.map(|id| id.to_string()) != folder {
            from.entry(was).or_default().push(file);
        }
    }
    let from: Vec<Value> = from.iter().map(|(was, ids)| json!({ "folderId": was, "ids": ids })).collect();
    ctx.revalidate_path("/dashboard");
    Ok(json!({ "moved": moved.len(), "from": from }))
}
