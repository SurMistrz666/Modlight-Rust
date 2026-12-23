//! Port of `lib/upload/tus.ts`: resumable web uploads on `/api/files/*`
//! (Uppy in the panel, the desktop apps' resumable uploader), on the tus
//! protocol server of [`super::tus_server`].
//!
//! Authenticated by an API token first and the browser session second; a
//! PRESENT but invalid token is a refusal, never a fall-through to the
//! session. Beyond creation nothing re-authenticates: possession of the
//! upload URL minted here IS the capability for the PATCHes that follow (not
//! for the answer of an upload finished earlier: [`TusHooks::still_holds`]).
//! Quota, free space and the drop target are checked at creation, before a
//! single byte is stored.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::response::Response;
use futures_util::future::BoxFuture;
use sqlx::PgPool;

use super::finalize::{FinalizeError, FinalizeInput, FinalizeResult, finalize_upload, remaining_quota};
use super::folder_target::{FOLDER_KEY, ROOT_FOLDER, resolve_folder_from_metadata, resolve_folder_target};
use super::tus_server::file_store::FileStore;
use super::tus_server::s3_store::S3Store;
use super::tus_server::server::{FinishPatch, ServerOptions, StoredUpload, TusHooks, TusRequest, TusServer};
use super::tus_server::store::{DataStore, Metadata, StoreError, TusError, Upload};
use crate::api_scopes::TokenCapability;
use crate::api_token::{TokenAuth, UserRow, authenticate_api_token, bearer_from_request, token_refusal};
use crate::auth::session::{RefreshPolicy, find_user, get_session};
use crate::db::models::User;
use crate::db::types::JsDate;
use crate::media::urls::{LinkOwner, media_urls};
use crate::state::AppState;

/// How long an abandoned upload is kept before the sweeper reclaims it. Long
/// enough that "my laptop slept overnight" still resumes.
pub const TUS_EXPIRATION_MS: u64 = 24 * 60 * 60 * 1000;
pub const TUS_EXPIRATION: Duration = Duration::from_millis(TUS_EXPIRATION_MS);

/// How often the server runs the sweep.
pub const TUS_CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Grace period before an orphaned record is reaped. See [`reap_orphaned_records`].
const ORPHAN_GRACE_MS: i64 = 5 * 60 * 1000;

/// Metadata key carrying the folder a web upload should land in.
pub const FOLDER_META_KEY: &str = FOLDER_KEY;
/// Sentinel meaning "no folder", as opposed to an absent key.
pub const ROOT_FOLDER_META: &str = ROOT_FOLDER;
/// Not upstream: the folder named with the request that ends an upload (the panel sends it
/// with each of them); it goes before the one of the metadata, and means what that means. A
/// client picks an interrupted upload of the same file up where it stopped, and all that was
/// known was the folder it had been begun for: dropped into another one the second time, the
/// file went to the first, which may be a public one.
pub const FOLDER_HEADER: &str = "x-modlight-folder";
/// Not upstream: the id of the account whose page sends the file. A page goes on sending
/// with whatever session the browser has by then: signed out and in again as somebody else,
/// in the same tab or in another, the files that waited in its queue went to that account.
pub const ACCOUNT_META_KEY: &str = "account";

/// The tus server, built on first use from the application's configuration.
pub fn tus_server(state: &AppState) -> &TusServer {
    state.tus.get_or_init(|| create_tus_server(state))
}

pub fn routes() -> Router<AppState> {
    Router::new().fallback(handle)
}

/// Every request whose pathname starts with `/api/files` (server.ts).
pub async fn handle(State(state): State<AppState>, req: axum::extract::Request) -> Response {
    tus_server(&state).handle(req).await
}

/// `makeDatastore()`: the file store for the local driver, the S3 store
/// otherwise.
fn make_datastore(state: &AppState) -> Arc<dyn DataStore> {
    if state.config.storage.driver == "s3" {
        match S3Store::from_env(|k| std::env::var(k).ok()) {
            Ok(store) => return Arc::new(store),
            // Upstream builds the store regardless and fails on every request;
            // the storage driver refuses the same variables, so a finished
            // upload fails at finalize either way.
            Err(err) => tracing::error!("[tus] the S3 tus store cannot be built ({err}); using the file store"),
        }
    }
    Arc::new(FileStore::new(&state.config.uploads.tus_tmp_path, TUS_EXPIRATION_MS))
}

/// `createTusServer()`
pub fn create_tus_server(state: &AppState) -> TusServer {
    let hard_max = if state.config.uploads.max_size > 0 { state.config.uploads.max_size as u64 } else { 0 };
    let datastore = make_datastore(state);
    TusServer::new(
        datastore.clone(),
        ServerOptions {
            path: "/api/files".to_string(),
            respect_forwarded_headers: state.config.trust_proxy,
            lock_drain_timeout: Duration::from_millis(3000),
            lock_timeout: Duration::from_secs(30),
            // Security fix (SKELETON.md 9): on S3 a finished upload IS the
            // stored object (adopted in place), so upstream's GET streamed it
            // to anybody holding the tus URL whatever the file's privacy or
            // view limit, and DELETE (termination) removed it from under its
            // media row. A finished upload is reachable only through the media
            // routes; unfinished uploads resume as before (HEAD, PATCH).
            disable_termination_for_finished_uploads: true,
            serve_finished_uploads: false,
        },
        Arc::new(ModlightHooks {
            // Without the server that holds these hooks: they would keep each other alive.
            state: AppState { tus: Arc::default(), ..state.clone() },
            hard_max,
            datastore,
            begun: Begun::default(),
        }),
    )
}

/// Translate "bytes this user may still store" into tus's maxSize convention,
/// where **0 means unlimited**. A user exactly at their quota must not
/// collapse to 0, so the floor is 1 byte.
pub fn tus_max_size(used: Option<i64>, max: Option<i64>, hard_max: u64) -> u64 {
    let Some(left) = remaining_quota(used, max) else {
        return hard_max;
    };
    let left = left.max(0) as u64;
    let capped = if hard_max > 0 { left.min(hard_max) } else { left };
    capped.max(1)
}

/// Who is uploading: `Ok(user)` or a refusal (status, plain-text body).
pub enum TusAuth {
    Ok(Box<UserRow>),
    Refused(u16, String),
}

const SIGN_IN: &str = "Sign in or send a valid API token.";
const ANOTHER_ACCOUNT: &str = "Another account has signed in since.";
const ACCOUNT_DISABLED: &str = "Account disabled.";

/// `ownerFromRequest(req)`: an API token first, the browser session second.
pub async fn owner_from_request(state: &AppState, headers: &axum::http::HeaderMap) -> anyhow::Result<TusAuth> {
    if let Some(token) = bearer_from_request(headers) {
        let auth = authenticate_api_token(&state.db, Some(&token), TokenCapability::Upload).await?;
        return Ok(match auth {
            TokenAuth::Ok { user, .. } => TusAuth::Ok(Box::new(user)),
            other => {
                let (status, body) = token_refusal(&other, SIGN_IN).unwrap_or_default();
                // tus answers with a plain-text body: the sentence carries the explanation.
                let message = body.get("message").and_then(|m| m.as_str()).unwrap_or("Refused.").to_string();
                TusAuth::Refused(status.as_u16(), message)
            }
        });
    }
    let lookup = get_session(&state.db, &state.auth_cookies, headers, RefreshPolicy::DbOnly).await?;
    let user = match lookup.session {
        Some(s) => find_user(&state.db, &s.user.id).await?,
        None => None,
    };
    let Some(user) = user else {
        return Ok(TusAuth::Refused(401, SIGN_IN.to_string()));
    };
    // A session is the account itself and carries no scope; only the ban applies.
    if user.banned == Some(true) {
        return Ok(TusAuth::Refused(401, ACCOUNT_DISABLED.to_string()));
    }
    Ok(TusAuth::Ok(Box::new(user)))
}

/// How long nothing has to come of an upload before a newer one may have its room ([`Begun`]).
/// The panel's client asks again after a minute at most.
const PAUSE: Duration = Duration::from_secs(2 * 60);

/// Not upstream, where an upload counted towards the quota from its last byte on: what the
/// accounts with a quota have begun to send, by upload id.
///
/// Each new upload was measured against the files that are stored, and only against them. Of
/// three files dropped at once on room for two, the third was sent to its end and refused
/// there. And uploads left one byte short of their end took nothing of a quota for a day: an
/// account with room for 1 GB could fill the disk, until the server took no file from anybody.
#[derive(Default)]
struct Begun(Mutex<HashMap<String, InProgress>>);

struct InProgress {
    owner: String,
    /// Its declared length.
    size: u64,
    /// When something of it came last.
    at: Instant,
}

impl Begun {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, InProgress>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Count a new upload towards the `left` bytes of its account, or None when it does not
    /// fit in beside those that are coming in. The ones nobody goes on with ([`PAUSE`]) make
    /// room for it, the longest forgotten first, and are to be dropped: they could not end
    /// any more once this one has.
    fn take(&self, owner: &str, id: &str, size: u64, left: u64) -> Option<Vec<String>> {
        let mut begun = self.lock();
        begun.retain(|_, upload| upload.at.elapsed() < TUS_EXPIRATION);
        let mut theirs: Vec<(Duration, u64, String)> = begun
            .iter()
            .filter(|(_, upload)| upload.owner == owner)
            .map(|(id, upload)| (upload.at.elapsed(), upload.size, id.clone()))
            .collect();
        theirs.sort();
        let mut taken = theirs.iter().fold(size, |sum, (_, size, _)| sum.saturating_add(*size));
        let mut dropped = Vec::new();
        while taken > left {
            let (quiet, size, id) = theirs.pop()?;
            if quiet < PAUSE {
                return None;
            }
            taken -= size;
            dropped.push(id);
        }
        for id in &dropped {
            begun.remove(id);
        }
        begun.insert(id.to_string(), InProgress { owner: owner.to_string(), size, at: Instant::now() });
        Some(dropped)
    }
}

struct ModlightHooks {
    state: AppState,
    hard_max: u64,
    datastore: Arc<dyn DataStore>,
    begun: Begun,
}

fn refusal(status: u16, body: &str) -> StoreError {
    StoreError::Tus(TusError::new(status, body))
}

impl TusHooks for ModlightHooks {
    /// Quota as a cap on the DECLARED length, at creation only (PATCH derives
    /// its ceiling from the length validated here).
    fn max_size<'a>(&'a self, req: &'a TusRequest) -> BoxFuture<'a, u64> {
        Box::pin(async move {
            if req.method != axum::http::Method::POST {
                return self.hard_max;
            }
            match owner_from_request(&self.state, &req.headers).await {
                Ok(TusAuth::Ok(user)) => tus_max_size(user.used_quota, user.max_quota, self.hard_max),
                _ => self.hard_max, // onUploadCreate refuses it anyway
            }
        })
    }

    /// Authenticate + quota-gate BEFORE any bytes are stored.
    fn on_upload_create<'a>(
        &'a self,
        req: &'a TusRequest,
        upload: &'a Upload,
    ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>> {
        Box::pin(async move {
            let owner = match owner_from_request(&self.state, &req.headers).await? {
                TusAuth::Ok(user) => user,
                TusAuth::Refused(status, body) => return Err(refusal(status, &body)),
            };
            if let Some(meant) = upload.meta(ACCOUNT_META_KEY)
                && !meant.is_empty()
                && owner.id != meant
            {
                return Err(refusal(403, ANOTHER_ACCOUNT));
            }
            // Refuse `Upload-Defer-Length: 1`: an unknown size cannot be quota-checked.
            let Some(size) = upload.size else {
                return Err(refusal(411, "Upload-Length is required."));
            };
            if remaining_quota(owner.used_quota, owner.max_quota).is_some_and(|left| size as i64 > left) {
                return Err(refusal(507, "Quota exceeded."));
            }
            // Room on the machine, checked here rather than at finalize.
            let config = &self.state.config;
            if !super::disk::has_room_for(config, size as f64, &config.uploads.tus_tmp_path).await {
                return Err(refusal(507, "Server is low on disk space; upload rejected."));
            }
            // Fail the drop before a single byte is stored if the folder it
            // names is not this user's.
            if resolve_folder_from_metadata(&self.state.db, &owner.id, upload.metadata.as_ref()).await.is_err() {
                return Err(refusal(403, "Folder not found."));
            }
            if let Some(left) = remaining_quota(owner.used_quota, owner.max_quota) {
                let Some(dropped) = self.begun.take(&owner.id, &upload.id, size, left.max(0) as u64) else {
                    return Err(refusal(507, "Quota exceeded."));
                };
                for id in dropped {
                    if let Err(e) = self.datastore.remove(&id).await {
                        tracing::debug!("[tus] could not drop the forgotten upload {id}: {e}");
                    }
                }
            }
            let mut meta = upload.metadata.clone().unwrap_or_default();
            meta.insert("userId".to_string(), Some(owner.id.clone()));
            Ok(Some(meta))
        })
    }

    /// Not upstream: the file must still be in the library of whoever asks.
    fn still_holds<'a>(
        &'a self,
        req: &'a TusRequest,
        stored: &'a StoredUpload,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            let TusAuth::Ok(user) = owner_from_request(&self.state, &req.headers).await? else {
                return Ok(false);
            };
            if user.id != stored.owner_id {
                return Ok(false);
            }
            let found: Option<i32> =
                sqlx::query_scalar(r#"select 1 from "uploads" where "id" = $1 and "deleted_at" is null"#)
                    .bind(stored.id)
                    .fetch_optional(&self.state.db)
                    .await
                    .map_err(anyhow::Error::from)?;
            // It arrived, and the client was never told: the same file again, into
            // another folder, is this one.
            if found.is_some()
                && let Some(folder) = req.header(FOLDER_HEADER)
            {
                let default = user.default_folder_id;
                apply_target_folder(&self.state.db, &user.id, stored.id, Some(&folder), Some(default)).await?;
            }
            Ok(found.is_some())
        })
    }

    /// Not upstream, where the file went to whoever had begun it. A request nobody is
    /// signed in for is answered as before: the bytes go to the owner of the upload.
    fn is_anothers<'a>(&'a self, req: &'a TusRequest, upload: &'a Upload) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            let TusAuth::Ok(user) = owner_from_request(&self.state, &req.headers).await? else {
                return Ok(false);
            };
            Ok(upload.meta("userId").is_some_and(|owner| owner != user.id))
        })
    }

    /// Not upstream (security fix 2, as on ShareX): the reserve is re-checked
    /// while the bytes of a PATCH stream in, not only at creation.
    fn has_room(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let config = &self.state.config;
            super::disk::still_has_room(config, &config.uploads.tus_tmp_path).await
        })
    }

    fn on_bytes(&self, id: &str) {
        if let Some(upload) = self.begun.lock().get_mut(id) {
            upload.at = Instant::now();
        }
    }

    fn on_upload_removed(&self, id: &str) {
        self.begun.lock().remove(id);
    }

    /// Finalize into our storage + DB.
    fn on_upload_finish<'a>(
        &'a self,
        req: &'a TusRequest,
        upload: &'a Upload,
    ) -> BoxFuture<'a, Result<FinishPatch, StoreError>> {
        Box::pin(async move {
            // From here on it takes its room of the account itself.
            self.begun.lock().remove(&upload.id);
            let finished = match self.adopted(upload).await? {
                Some(already) => Ok(already),
                None => self.finalize(req, upload).await,
            };
            let (owner, result) = match finished {
                Ok(done) => done,
                Err(err) => {
                    // Not upstream: nothing adopted the upload, and nothing
                    // else ever would. It stayed complete, so a client that
                    // retried found nothing left to send and reported a
                    // success with no file; and on S3 the expiry sweep, which
                    // lists only unfinished multipart uploads, never removed
                    // its object. Dropped, its URL answers 404 and the client
                    // sends the file again.
                    if let Err(e) = self.datastore.discard_finished(&upload.id).await {
                        tracing::warn!("[tus] could not drop unfinished upload {}: {e}", upload.id);
                    }
                    return Err(err);
                }
            };
            let state = &self.state;
            // Drag-and-drop semantics: a file dropped while a folder is open
            // lands in THAT folder. Not upstream: a failure here no longer
            // fails the request, since the file is stored by now; the client
            // would only have retried into a duplicate or a success without
            // links.
            let folder = req.header(FOLDER_HEADER).or_else(|| upload.meta(FOLDER_KEY).map(str::to_string));
            if let Err(e) = apply_target_folder(&state.db, &owner.id, result.id, folder.as_deref(), None).await {
                tracing::warn!("[tus] could not move upload {} into its folder: {e:#}", result.id);
            }
            // FileStore still holds a sidecar .json describing a finished upload.
            if upload.storage.as_ref().is_some_and(|s| s.kind == "file") {
                discard_tus_upload(self.datastore.as_ref(), &upload.id).await;
            } else if let Err(err) = self.datastore.delete_record(&upload.id).await {
                // S3: the object now belongs to the media row; drop only its
                // tus record, so the tus URL answers 404 as on the local driver.
                tracing::warn!("[tus] could not drop upload record {}: {err}", upload.id);
            }
            Ok(FinishPatch {
                status_code: Some(200),
                body: None,
                headers: vec![
                    ("X-Media-Url".to_string(), result.url.clone()),
                    ("X-Media-Raw-Url".to_string(), result.raw_url.clone()),
                    // The link to put on the clipboard, from the account's `copy_raw`.
                    ("X-Media-Copy-Url".to_string(), result.copy_url.clone()),
                ],
                stored: Some(StoredUpload { id: result.id, owner_id: owner.id }),
            })
        })
    }
}

/// The file a finish answers with.
struct Landed {
    id: uuid::Uuid,
    url: String,
    raw_url: String,
    copy_url: String,
}

impl From<FinalizeResult> for Landed {
    fn from(r: FinalizeResult) -> Landed {
        Landed { id: r.id, url: r.url, raw_url: r.raw_url, copy_url: r.copy_url }
    }
}

impl ModlightHooks {
    /// The file an S3 upload's object belongs to already: the server stopped
    /// between storing the file and dropping the upload's record, and the client
    /// asks for the end of it once more. A second finish gave the same object a
    /// second file, so deleting either took the bytes of both; refused (the quota
    /// counted the first one by then), it deleted the object of the first.
    async fn adopted(&self, upload: &Upload) -> Result<Option<(User, Landed)>, StoreError> {
        let key = match &upload.storage {
            Some(storage) if storage.kind != "file" => &storage.path,
            _ => return Ok(None),
        };
        let Some(user_id) = upload.meta("userId").filter(|u| !u.is_empty()) else {
            return Ok(None);
        };
        // The date is there for the index only (with an hour for clocks that differ).
        let since = upload.creation_millis().and_then(|ms| JsDate::from_millis(ms - 60 * 60 * 1000));
        let row: Option<(uuid::Uuid, String, String)> = sqlx::query_as(
            r#"select "id", "code", "ext" from "uploads"
               where "owner_id" = $1 and "storage_key" = $2 and ($3::timestamptz is null or "created_at" >= $3)
               order by "created_at" limit 1"#,
        )
        .bind(user_id)
        .bind(key)
        .bind(since)
        .fetch_optional(&self.state.db)
        .await
        .map_err(anyhow::Error::from)?;
        let Some((id, code, ext)) = row else {
            return Ok(None);
        };
        let Some(owner) = find_user(&self.state.db, user_id).await? else {
            return Ok(None);
        };
        let links = media_urls(&self.state.config, &LinkOwner::of_user(&owner), &code, &ext);
        let copy_url = if owner.copy_raw == Some(true) { links.raw_url.clone() } else { links.url.clone() };
        Ok(Some((owner, Landed { id, url: links.url, raw_url: links.raw_url, copy_url })))
    }

    /// The finish proper: the owner, then the file into storage and the
    /// database.
    async fn finalize(&self, req: &TusRequest, upload: &Upload) -> Result<(User, Landed), StoreError> {
        let state = &self.state;
        let Some(user_id) = upload.meta("userId").filter(|u| !u.is_empty()) else {
            return Err(refusal(401, "Missing user."));
        };
        let Some(owner) = find_user(&state.db, user_id).await? else {
            return Err(refusal(401, "Missing user."));
        };
        // Not upstream: whoever has the address of an upload may go on sending it, and an
        // account that was suspended meanwhile had a day to get what it had begun published.
        if owner.banned == Some(true) {
            return Err(refusal(401, ACCOUNT_DISABLED));
        }
        let filename = upload
            .meta("filename")
            .filter(|f| !f.is_empty())
            .or_else(|| upload.meta("name").filter(|f| !f.is_empty()))
            .unwrap_or("file")
            .to_string();
        let mime = upload
            .meta("filetype")
            .filter(|f| !f.is_empty())
            .or_else(|| upload.meta("type").filter(|f| !f.is_empty()))
            .unwrap_or("application/octet-stream")
            .to_string();
        let storage_info = upload.storage.clone();
        let is_local = storage_info.as_ref().is_some_and(|s| s.kind == "file");
        let path = storage_info.as_ref().map(|s| s.path.clone());
        let local_path = if is_local { path.as_ref().map(PathBuf::from) } else { None };
        let storage = state.storage.get()?;
        let result = finalize_upload(
            &state.db,
            &state.config,
            storage.as_ref(),
            FinalizeInput {
                owner: &owner,
                filename: &filename,
                mime: &mime,
                size: upload.size.unwrap_or(upload.offset) as i64,
                head: None,
                local_path: local_path.as_deref(),
                existing_key: if is_local { None } else { path.as_deref() },
                checksum: None,
                custom_code: None,
                folder_id: None,
            },
        )
        .await;
        match result {
            Ok(r) => Ok((owner, r.into())),
            Err(e @ (FinalizeError::QuotaExceeded | FinalizeError::OutOfSpace)) => Err(refusal(507, &e.to_string())),
            Err(FinalizeError::CodeTaken) => Err(StoreError::Other(anyhow::anyhow!("Custom url code already exists."))),
            // Not upstream (hunt SRVF-N2): a 4xx, so the client shows it and does
            // not send the file again and again.
            Err(FinalizeError::VaultKeyChanged) => {
                let locale = crate::i18n::request::request_locale(&req.headers);
                Err(refusal(403, &state.messages.t(locale, "encryption", "upload.keyChanged", &[])))
            }
            Err(FinalizeError::Other(e)) => Err(StoreError::Other(e)),
        }
    }
}

/// Move a freshly finalized upload into the folder the drop targeted.
/// Ownership is re-checked and folded into the WHERE clause, so the worst a
/// race can do is leave the file where it was. `default` is the account's own
/// folder for a drop that names none, where the file may not be there yet.
async fn apply_target_folder(
    db: &PgPool,
    owner_id: &str,
    upload_id: uuid::Uuid,
    folder: Option<&str>,
    default: Option<Option<uuid::Uuid>>,
) -> anyhow::Result<()> {
    let target = match resolve_folder_target(db, owner_id, folder).await {
        Ok(t) => t,
        Err(_) => return Ok(()), // vanished between create and finish
    };
    let Some(folder) = target.explicit().or(default) else {
        return Ok(());
    };
    sqlx::query(
        r#"update "uploads" set "folder_id" = $1, "updated_at" = $2 where ("uploads"."id" = $3 and "uploads"."owner_id" = $4) and "folder_id" is distinct from $1"#,
    )
    .bind(folder)
    .bind(JsDate::now())
    .bind(upload_id)
    .bind(owner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Drop a finished upload's tus bookkeeping. `remove()` unlinks the payload
/// first and fails when finalize already moved it; then the record itself.
pub async fn discard_tus_upload(store: &dyn DataStore, id: &str) {
    if store.remove(id).await.is_ok() {
        return;
    }
    if let Err(err) = store.delete_record(id).await {
        tracing::warn!("[tus] could not drop upload record {id}: {err}");
    }
}

/// Delete `.json` records whose payload is gone (the store's own list() never
/// sees them). The grace period guards a record mid-creation.
pub async fn reap_orphaned_records(directory: &Path) -> u64 {
    let Ok(mut dir) = tokio::fs::read_dir(directory).await else {
        return 0; // directory not created yet
    };
    let mut entries: Vec<String> = Vec::new();
    while let Ok(Some(e)) = dir.next_entry().await {
        entries.push(e.file_name().to_string_lossy().into_owned());
    }
    let payloads: std::collections::HashSet<&str> =
        entries.iter().filter(|e| !e.ends_with(".json")).map(String::as_str).collect();
    let cutoff = JsDate::now().millis() - ORPHAN_GRACE_MS;
    let mut removed = 0;
    for entry in &entries {
        let Some(stem) = entry.strip_suffix(".json") else {
            continue;
        };
        if payloads.contains(stem) {
            continue;
        }
        let path = directory.join(entry);
        let Ok(meta) = tokio::fs::metadata(&path).await else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if mtime > cutoff {
            continue;
        }
        if tokio::fs::remove_file(&path).await.is_ok() {
            removed += 1;
        }
    }
    removed
}

/// `sweepTusUploads(server)`: abandoned uploads plus records whose payload was
/// already adopted into storage. Returns how many were removed.
pub async fn sweep_tus_uploads(state: &AppState) -> anyhow::Result<u64> {
    let server = tus_server(state);
    sweep_store(server.datastore.as_ref()).await
}

pub async fn sweep_store(store: &dyn DataStore) -> anyhow::Result<u64> {
    let orphans = match store.directory() {
        Some(dir) => reap_orphaned_records(dir).await,
        None => 0,
    };
    if !store.has_extension(super::tus_server::store::EXT_EXPIRATION) {
        anyhow::bail!("expiration extension is not (yet) supported.");
    }
    let expired = store.delete_expired().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(orphans + expired)
}

#[cfg(test)]
mod tests {
    //! tests/unit/upload-tus.test.ts, tests/unit/upload-quota.test.ts (tusMaxSize)
    use super::*;

    const GIB: i64 = 1024 * 1024 * 1024;

    #[test]
    fn tus_max_size_rules() {
        assert_eq!(tus_max_size(None, Some(-1), 0), 0);
        assert_eq!(tus_max_size(None, Some(-1), 5 * GIB as u64), 5 * GIB as u64);
        assert_eq!(tus_max_size(Some(15 * GIB), Some(20 * GIB), 0), 5 * GIB as u64);
        assert_eq!(tus_max_size(Some(15 * GIB), Some(20 * GIB), GIB as u64), GIB as u64);
        assert_eq!(tus_max_size(Some(19 * GIB), Some(20 * GIB), 5 * GIB as u64), GIB as u64);
        assert_eq!(tus_max_size(Some(20 * GIB), Some(20 * GIB), 0), 1);
        assert_eq!(tus_max_size(Some(30 * GIB), Some(20 * GIB), 5 * GIB as u64), 1);
        assert_eq!(TUS_EXPIRATION_MS, 24 * 60 * 60 * 1000);
    }

    /// A forgotten upload makes room for a new one, one that is coming in does not.
    #[test]
    fn what_is_being_sent_keeps_its_room() {
        let begun = Begun::default();
        let take = |id: &str, size: u64| begun.take("ana", id, size, 1000);
        let forgotten = |id: &str, pauses: u32| {
            begun.lock().get_mut(id).unwrap().at = Instant::now().checked_sub(PAUSE * pauses).unwrap();
        };
        assert_eq!(take("a", 500), Some(vec![]));
        assert_eq!(take("b", 300), Some(vec![]));
        assert_eq!(take("c", 200), Some(vec![]));
        assert_eq!(take("d", 1), None);
        assert_eq!(begun.take("ben", "e", 1000, 1000), Some(vec![]));

        forgotten("b", 2);
        forgotten("c", 3);
        // Not even without them: they stay.
        assert_eq!(take("d", 501), None);
        assert_eq!(begun.lock().len(), 4);
        assert_eq!(take("d", 100), Some(vec!["c".to_string()]));
        assert_eq!(take("f", 400), Some(vec!["b".to_string()]));
        assert_eq!(take("g", 1), None);
        // After a day the store has dropped it as well.
        begun.lock().get_mut("a").unwrap().at = Instant::now().checked_sub(TUS_EXPIRATION).unwrap();
        assert_eq!(take("g", 500), Some(vec![]));
    }

    async fn files(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut d = tokio::fs::read_dir(dir).await.unwrap();
        while let Some(e) = d.next_entry().await.unwrap() {
            out.push(e.file_name().to_string_lossy().into_owned());
        }
        out.sort();
        out
    }

    fn age(path: &Path) {
        let old = std::time::SystemTime::now() - Duration::from_secs(600);
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(old).unwrap();
    }

    #[tokio::test]
    async fn discard_and_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().to_str().unwrap(), TUS_EXPIRATION_MS);
        // Removes both the payload and its sidecar.
        store.create(Upload::new("full01".into(), Some(4), 0, None)).await.unwrap();
        discard_tus_upload(&store, "full01").await;
        assert!(files(dir.path()).await.is_empty());
        // Still drops the sidecar when finalize already moved the payload away.
        store.create(Upload::new("moved1".into(), Some(4), 0, None)).await.unwrap();
        std::fs::remove_file(dir.path().join("moved1")).unwrap();
        discard_tus_upload(&store, "moved1").await;
        assert!(files(dir.path()).await.is_empty());
        // A no-op for an id the store never knew about.
        discard_tus_upload(&store, "ghost").await;
        // Reaps records list() cannot see, respecting the grace period.
        store.create(Upload::new("orph01".into(), Some(4), 0, None)).await.unwrap();
        std::fs::remove_file(dir.path().join("orph01")).unwrap();
        assert_eq!(sweep_store(&store).await.unwrap(), 0);
        age(&dir.path().join("orph01.json"));
        assert_eq!(sweep_store(&store).await.unwrap(), 1);
        assert!(files(dir.path()).await.is_empty());
        // Leaves a healthy in-progress upload alone.
        store.create(Upload::new("live01".into(), Some(4), 0, None)).await.unwrap();
        assert_eq!(sweep_store(&store).await.unwrap(), 0);
        assert_eq!(files(dir.path()).await, vec!["live01", "live01.json"]);
    }
}
