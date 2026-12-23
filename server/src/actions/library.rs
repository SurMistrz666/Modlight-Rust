//! Not upstream: what the panel does to many files at once, module `library`, called by
//! the SPA's `src/library/actions.ts`. Upstream's panel calls `app/actions/uploads.ts`
//! once per file: 120 requests for a page of the library, each with its own session,
//! SELECT and UPDATE. Who may touch what, and the audit entry an administrator leaves,
//! are the same as there ([`crate::uploads`]).
//!
//! Every action answers the ids that went through: the page says how many did not.

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::media::actions::{restore_many, soft_delete_many};
use crate::rpc::{ActionCtx, ActionError, ActionResult, RpcRegistry};
use crate::uploads::{
    UploadActor, UploadError, UploadRecord, actionable_uploads, audit_foreign_upload, set_filename_for,
    set_published_for,
};

pub fn register(reg: &mut RpcRegistry) {
    reg.register("library", "trashFiles", trash_files);
    reg.register("library", "restoreFiles", restore_files);
    reg.register("library", "publishFiles", publish_files);
    reg.register("library", "renameFile", rename_file);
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
