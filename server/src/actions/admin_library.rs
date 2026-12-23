//! Port of the storage and deletion half of `app/actions/admin.ts`: orphaned
//! files, account deletion, the quota recalculation and the storage scan,
//! plus `components/admin/confirm.ts` (`confirmationMatches`).
//!
//! Registered under the upstream module name `admin`. The rest of that file
//! (account editing, invitations, verification mails) belongs to the accounts
//! port, whose `src/actions/admin.rs` registers its own exports under the same
//! module name; the split keeps the two branches from colliding.
//!
//! The helpers are the accounts port's: the `lib/data/admin.ts` read models
//! (`crate::data::admin`), `crate::invites::revoke_invites` and better-auth's
//! `removeUser` endpoint (`crate::auth::server::remove_user`).
//!
//! Every action re-checks the admin role (`requireAdmin`): the panel hides
//! these controls from everyone else, but a server action is a public POST
//! endpoint. The two that destroy bytes (account deletion, orphan purge)
//! refuse ambiguous input rather than guessing.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::session::AuthSession;
use crate::data::admin::{
    ORPHAN_PAGE_SIZE, list_orphans, orphan_summary, recalculate_all_quotas, scan_storage_orphans, user_deletion_impact,
};
use crate::db::types::JsDate;
use crate::js_value::{js_string, truthy};
use crate::media::actions::{DeletableMedia, delete_media_bulk, delete_media_hard};
use crate::rpc::{ActionCtx, ActionError, ActionResult, RpcRegistry};

pub fn register(reg: &mut RpcRegistry) {
    reg.register("admin", "loadOrphans", load_orphans);
    reg.register("admin", "deleteOrphan", delete_orphan);
    reg.register("admin", "purgeAllOrphans", purge_all_orphans);
    reg.register("admin", "loadDeletionImpact", load_deletion_impact);
    reg.register("admin", "deleteUserAccount", delete_user_account);
    reg.register("admin", "recalculateEveryQuota", recalculate_every_quota);
    reg.register("admin", "runStorageScan", run_storage_scan);
}

/// Does the typed confirmation authorise destroying `count` files?
///
/// The gate is retyping the exact number of files: a value the operator has
/// to have read to know, which changes every time (a word would become muscle
/// memory). Digit grouping is stripped first, so the "8,630" / "8 630" /
/// "8.630" the dialog printed can be retyped as-is. Zero never confirms
/// anything: an empty list plus an empty input must not read as consent.
pub fn confirmation_matches(input: &str, count: f64) -> bool {
    if !count.is_finite() || count <= 0.0 {
        return false;
    }
    // input.replace(/[\s,._']/g, "")
    let clean: String = input
        .chars()
        .filter(|c| !(crate::config::is_js_whitespace(*c) || matches!(c, ',' | '.' | '_' | '\'')))
        .collect();
    if clean.is_empty() || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    clean.parse::<f64>().is_ok_and(|n| n == count)
}

/// Not upstream, where files and accounts that are gone for good left no trace of who
/// deleted them.
async fn audit(ctx: &ActionCtx, by: &AuthSession, action: &str, about: Value) {
    let mut detail = json!({ "by": by.user.id, "byEmail": by.user.email });
    if let (Some(detail), Value::Object(about)) = (detail.as_object_mut(), about) {
        detail.extend(about);
    }
    crate::audit::record_audit(&ctx.state.db, &by.user.id, action, detail, &ctx.client_ip()).await;
}

// ---------------------------------------------------------------------------
// Orphaned files
// ---------------------------------------------------------------------------

async fn load_orphans(ctx: ActionCtx) -> ActionResult {
    ctx.require_admin().await?;
    let (summary, items) =
        tokio::try_join!(orphan_summary(&ctx.state.db), list_orphans(&ctx.state.db, ORPHAN_PAGE_SIZE))?;
    Ok(json!({ "summary": serde_json::to_value(&summary)?, "items": serde_json::to_value(&items)? }))
}

/// A value bound to a uuid column the way drizzle binds an untyped argument:
/// its text, which Postgres then parses (and refuses when malformed).
fn uuid_text(v: &Value) -> Result<String, ActionError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(_) | Value::Bool(_) => Ok(js_string(v)),
        _ => Err(ActionError::thrown("invalid input syntax for type uuid")),
    }
}

/// Purge one orphan. The `owner_id IS NULL` predicate is part of the WHERE,
/// not a pre-flight check: a stale id from a tab left open cannot delete a
/// file that has since been re-homed to a real account.
async fn delete_orphan(ctx: ActionCtx) -> ActionResult {
    let session = ctx.require_admin().await?;
    let Some(id) = ctx.args.raw(0).filter(|v| truthy(Some(v))) else {
        return Ok(json!({ "ok": false }));
    };
    let row: Option<DeletableMedia> = sqlx::query_as(
        r#"select "id", "owner_id", "size", "storage_key", "thumb_key" from "uploads"
           where ("uploads"."id" = $1::uuid and "uploads"."owner_id" is null) limit 1"#,
    )
    .bind(uuid_text(id)?)
    .fetch_optional(&ctx.state.db)
    .await?;
    let Some(row) = row else {
        return Ok(json!({ "ok": false }));
    };
    let storage = ctx.state.storage.get()?;
    delete_media_hard(&ctx.state.db, storage.as_ref(), &row).await?;
    audit(&ctx, &session, "admin.orphans.deleted", json!({ "files": 1, "bytes": row.size })).await;
    ctx.revalidate_path("/dashboard/admin");
    Ok(json!({ "ok": true }))
}

/// Purge EVERY orphan. Irreversible, so gated twice: the admin retypes the
/// exact file count, and that count is re-read here. If it moved between the
/// dialog opening and the click, the confirmation no longer matches and
/// nothing happens: a stale number in a browser tab is not informed consent.
async fn purge_all_orphans(ctx: ActionCtx) -> ActionResult {
    let session = ctx.require_admin().await?;
    let rows: Vec<DeletableMedia> = sqlx::query_as(
        r#"select "id", "owner_id", "size", "storage_key", "thumb_key" from "uploads" where "uploads"."owner_id" is null"#,
    )
    .fetch_all(&ctx.state.db)
    .await?;
    if rows.is_empty() {
        return Ok(json!({ "ok": false, "reason": "empty", "deleted": 0, "bytes": 0, "failed": 0 }));
    }
    let confirmed = match ctx.args.raw(0) {
        Some(Value::String(input)) => confirmation_matches(input, rows.len() as f64),
        // `input.replace` on anything else is a TypeError.
        _ => return Err(ActionError::thrown("input.replace is not a function")),
    };
    if !confirmed {
        return Ok(json!({ "ok": false, "reason": "confirmation", "deleted": 0, "bytes": 0, "failed": 0 }));
    }
    let storage = ctx.state.storage.get()?;
    let result = delete_media_bulk(&ctx.state.db, storage.as_ref(), &rows).await?;
    let gone = json!({ "files": result.deleted, "bytes": result.bytes, "failed": result.failed });
    audit(&ctx, &session, "admin.orphans.deleted", gone).await;
    ctx.revalidate_path("/dashboard/admin");
    Ok(json!({ "ok": true, "deleted": result.deleted, "bytes": result.bytes, "failed": result.failed }))
}

// ---------------------------------------------------------------------------
// Account deletion
// ---------------------------------------------------------------------------

/// A user id as drizzle binds it to the text column: a string as is, any
/// other value as its text (which no generated id ever equals).
fn user_id_text(v: &Value) -> String {
    js_string(v)
}

async fn load_deletion_impact(ctx: ActionCtx) -> ActionResult {
    ctx.require_admin().await?;
    let Some(user_id) = ctx.args.raw(0).filter(|v| truthy(Some(v))) else {
        return Ok(Value::Null);
    };
    let impact = user_deletion_impact(&ctx.state.db, &user_id_text(user_id)).await?;
    Ok(serde_json::to_value(&impact)?)
}

/// Rows read per round of a "delete the files too" account deletion.
const ACCOUNT_DELETE_BATCH: i64 = 500;

/// Delete an account, with the files going either way.
///
/// "delete": the account's sessions and API tokens end first, then its files
/// go, then the account (see `remove_account`, which sends the files round
/// again when an upload landed meanwhile). If the account cannot be removed,
/// the operator sees `files-removed` and can retry; the other order would
/// leave rows quietly ownerless with no error to act on. "keep" needs no
/// work: `uploads.owner_id` is ON DELETE SET NULL, so dropping the account is
/// what orphans the rows. Self-deletion is refused: an admin removing their
/// own account is how an install ends up with no administrator at all.
async fn delete_user_account(ctx: ActionCtx) -> ActionResult {
    let session = ctx.require_admin().await?;
    let refuse = |reason: &str| Ok(json!({ "ok": false, "reason": reason }));
    let Some(user_arg) = ctx.args.raw(0).filter(|v| truthy(Some(v))) else {
        return refuse("not-found");
    };
    if user_arg.as_str() == Some(session.user.id.as_str()) {
        return refuse("self");
    }
    let user_id = user_id_text(user_arg);
    let Some(impact) = user_deletion_impact(&ctx.state.db, &user_id).await? else {
        return refuse("not-found");
    };
    let disposition = ctx.args.raw(1).and_then(Value::as_str);

    // Not upstream: of two administrators who delete each other at once, one stays
    // (`auth::admin::turn_of`). Not for other accounts: a large one takes minutes, and
    // somebody else may have to be suspended meanwhile.
    let target = crate::auth::session::find_user(&ctx.state.db, &user_id).await?;
    let _turn = if target.is_some_and(|t| crate::auth::admin::administers(&t)) {
        let Some(turn) = crate::auth::admin::turn_of(&ctx.state.db, &session.user.id).await? else {
            return refuse("forbidden");
        };
        Some(turn)
    } else {
        None
    };

    let deleting = disposition == Some("delete");
    if deleting {
        // Not upstream: the account stops acting before its files go. Its
        // sessions and API tokens end here, so no new upload, paste or
        // conversion starts; one already under way is caught by the final step.
        let mut tx = ctx.state.db.begin().await?;
        sqlx::query(r#"DELETE FROM "session" WHERE "user_id" = $1"#).bind(&user_id).execute(&mut *tx).await?;
        sqlx::query(r#"DELETE FROM "api_tokens" WHERE "user_id" = $1"#).bind(&user_id).execute(&mut *tx).await?;
        tx.commit().await?;
    }

    // Not upstream, which left them on the disk: nothing but the account's row names them,
    // and the storage scan does not look at them.
    let pictures = own_pictures(&ctx.state.db, &user_id).await?;

    let mut deleted = 0i64;
    let mut bytes = 0i64;
    // Rows storage refused: parked, excluded from every later query, and left
    // to become orphans (reported as such).
    let mut stuck: Vec<Uuid> = Vec::new();
    let mut removed = false;
    for _ in 0..ACCOUNT_DELETE_ATTEMPTS {
        if deleting {
            let storage = ctx.state.storage.get()?;
            let (d, b) = delete_files_of(&ctx, storage.as_ref(), &user_id, &mut stuck).await?;
            deleted += d;
            bytes += b;
        }
        if remove_account(&ctx.state.db, &user_id, deleting.then_some(stuck.as_slice())).await? {
            removed = true;
            break;
        }
    }
    let failed = stuck.len() as i64;
    if removed || deleted > 0 {
        let gone = json!({
            "targetUserId": impact.id,
            "targetName": impact.name,
            "targetEmail": impact.email,
            "removed": removed,
            "files": deleted,
            "bytes": bytes,
            "left": impact.files - deleted,
        });
        audit(&ctx, &session, "admin.user.deleted", gone).await;
    }
    if !removed {
        // Files kept arriving (or the account could not be removed): it is
        // still there, and the operator is told so.
        return refuse(if deleted > 0 { "files-removed" } else { "forbidden" });
    }
    for key in pictures {
        let gone = async { ctx.state.storage.get()?.delete(&key).await };
        if let Err(err) = gone.await {
            tracing::error!("[admin] a picture of a deleted account stays in storage: {key} {err}");
        }
    }

    ctx.revalidate_path("/dashboard/admin");
    ctx.revalidate_path("/dashboard");

    Ok(json!({
        "ok": true,
        "deleted": deleted,
        "bytes": bytes,
        "failed": failed,
        "orphaned": if disposition == Some("keep") { impact.files } else { failed },
    }))
}

/// The profile picture and the wallpaper this server stored for the account. `image` is
/// also what a caller of `update-user` says it is, so only a key of this very account.
async fn own_pictures(db: &sqlx::PgPool, user_id: &str) -> sqlx::Result<Vec<String>> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as(r#"SELECT "image", "background_key" FROM "user" WHERE "id" = $1"#)
            .bind(user_id)
            .fetch_optional(db)
            .await?;
    let (image, background) = row.unwrap_or_default();
    let image =
        image.filter(|k| crate::avatar::is_avatar_key(Some(k)) && k.starts_with(&format!("avatars/{user_id}-")));
    let background = background.filter(|k| k.starts_with(&format!("backgrounds/{user_id}-")));
    Ok(image.into_iter().chain(background).collect())
}

/// How often the final step may find new files and send the deletion round
/// again before it gives up.
const ACCOUNT_DELETE_ATTEMPTS: usize = 5;

/// Delete every file of the account, in batches, except the `stuck` ones;
/// rows storage refused join `stuck`. Returns (files, bytes) removed.
async fn delete_files_of(
    ctx: &ActionCtx,
    storage: &dyn crate::storage::StorageDriver,
    user_id: &str,
    stuck: &mut Vec<Uuid>,
) -> Result<(i64, i64), ActionError> {
    let (mut deleted, mut bytes) = (0i64, 0i64);
    loop {
        let batch: Vec<DeletableMedia> = sqlx::query_as(
            r#"select "id", "owner_id", "size", "storage_key", "thumb_key" from "uploads"
               where ("uploads"."owner_id" = $1
                      and (cardinality($2::uuid[]) = 0 or "uploads"."id" <> all($2::uuid[])))
               limit $3"#,
        )
        .bind(user_id)
        .bind(&*stuck)
        .bind(ACCOUNT_DELETE_BATCH)
        .fetch_all(&ctx.state.db)
        .await?;
        if batch.is_empty() {
            return Ok((deleted, bytes));
        }
        let result = delete_media_bulk(&ctx.state.db, storage, &batch).await?;
        deleted += result.deleted;
        bytes += result.bytes;
        if result.failed > 0 {
            // delete_media_bulk removes exactly the rows it cleared, so
            // whatever is still there is what it could not touch.
            let ids: Vec<Uuid> = batch.iter().map(|r| r.id).collect();
            let survivors: Vec<Uuid> =
                sqlx::query_scalar(r#"select "id" from "uploads" where "uploads"."id" = any($1)"#)
                    .bind(&ids)
                    .fetch_all(&ctx.state.db)
                    .await?;
            stuck.extend(survivors);
        }
    }
}

/// Remove the account itself, as Better Auth's `removeUser` does (sessions,
/// logins, the user; with the invitations of it), in ONE transaction that
/// first locks the user row.
///
/// Not upstream, which deleted the files and then called `removeUser`: an
/// upload that finished in between was in no batch, and dropping the account
/// orphaned it while the action reported success. The lock waits for an
/// insert still in progress (its foreign-key check holds the user row) and
/// makes any later one fail; with `remaining` (the "delete" disposition), a
/// file that landed meanwhile, other than the `remaining` ones storage
/// refused, means false: nothing is removed and the caller deletes again.
async fn remove_account(db: &sqlx::PgPool, user_id: &str, remaining: Option<&[Uuid]>) -> Result<bool, ActionError> {
    let mut tx = db.begin().await?;
    let found: Option<String> = sqlx::query_scalar(r#"SELECT "id" FROM "user" WHERE "id" = $1 FOR UPDATE"#)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;
    if found.is_none() {
        return Ok(false);
    }
    if let Some(stuck) = remaining {
        let landed: i64 = sqlx::query_scalar(
            r#"select count(*) from "uploads" where "owner_id" = $1 and not ("id" = any($2::uuid[]))"#,
        )
        .bind(user_id)
        .bind(stuck)
        .fetch_one(&mut *tx)
        .await?;
        if landed > 0 {
            return Ok(false);
        }
    }
    sqlx::query(r#"DELETE FROM "verification" WHERE "identifier" LIKE 'invite:%' AND "value" = $1"#)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(r#"DELETE FROM "session" WHERE "user_id" = $1"#).bind(user_id).execute(&mut *tx).await?;
    sqlx::query(r#"DELETE FROM "account" WHERE "user_id" = $1"#).bind(user_id).execute(&mut *tx).await?;
    sqlx::query(r#"DELETE FROM "user" WHERE "id" = $1"#).bind(user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Maintenance
// ---------------------------------------------------------------------------

/// Recompute every account's `used_quota` from the rows that exist.
async fn recalculate_every_quota(ctx: ActionCtx) -> ActionResult {
    ctx.require_admin().await?;
    let result = recalculate_all_quotas(&ctx.state.db).await?;
    ctx.revalidate_path("/dashboard/admin");
    Ok(serde_json::to_value(&result)?)
}

/// Report storage objects that no database row points at. Read-only.
async fn run_storage_scan(ctx: ActionCtx) -> ActionResult {
    ctx.require_admin().await?;
    let result = scan_storage_orphans(&ctx.state.db, &ctx.state.config, JsDate::now().millis()).await?;
    Ok(serde_json::to_value(&result)?)
}

#[cfg(test)]
mod tests {
    //! tests/unit/admin-orphans.test.ts: "confirmationMatches"
    use super::*;

    #[test]
    fn accepts_the_exact_count() {
        assert!(confirmation_matches("42", 42.0));
    }

    #[test]
    fn rejects_a_different_number() {
        // A stale dialog must not confirm.
        assert!(!confirmation_matches("41", 42.0));
        assert!(!confirmation_matches("420", 42.0));
    }

    #[test]
    fn ignores_the_grouping_a_locale_formatted_count_carries() {
        assert!(confirmation_matches("8,630", 8630.0));
        assert!(confirmation_matches("8 630", 8630.0));
        assert!(confirmation_matches("8.630", 8630.0));
        // A narrow no-break space, as some locales print it.
        assert!(confirmation_matches("8\u{202F}630", 8630.0));
        assert!(confirmation_matches("8'630", 8630.0));
        assert!(confirmation_matches("8_630", 8630.0));
    }

    #[test]
    fn tolerates_surrounding_whitespace_from_a_paste() {
        assert!(confirmation_matches("  42  ", 42.0));
    }

    #[test]
    fn refuses_anything_that_is_not_a_plain_number() {
        for bad in ["", "delete", "42 files", "-42", "4e1", "٤٢"] {
            assert!(!confirmation_matches(bad, 42.0), "{bad:?}");
        }
    }

    #[test]
    fn never_confirms_when_there_is_nothing_to_delete() {
        assert!(!confirmation_matches("0", 0.0));
        assert!(!confirmation_matches("", 0.0));
    }

    #[test]
    fn refuses_a_nonsensical_count_instead_of_throwing() {
        assert!(!confirmation_matches("1", f64::NAN));
        assert!(!confirmation_matches("1", -1.0));
    }

    #[test]
    fn leading_zeros_are_the_same_number() {
        assert!(confirmation_matches("042", 42.0));
    }
}
