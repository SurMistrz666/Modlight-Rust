//! Port of `@tus/server` 2.4.1: `Server.handler`, the method handlers
//! (`OptionsHandler`, `PostHandler`, `HeadHandler`, `PatchHandler`,
//! `DeleteHandler`, `GetHandler`), `BaseHandler` (URLs, ids, body limits,
//! `writeToStore`), the header validators and `MemoryLocker`.
//!
//! Wire details kept from the library as the reference build sends them:
//! header names lower case and sorted (fetch `Headers` iteration), every
//! response but a 204 carries `content-type: text/plain;charset=UTF-8`
//! (a string body), `Access-Control-Expose-Headers` ends in "Forwarded,"
//! (an empty `exposedHeaders` array is joined in), errors after the request
//! was aborted carry `connection: close`, and the error bodies of `ERRORS`.
//! Hyper writes an empty body with `content-length: 0` where Node streamed a
//! zero-length chunked body, and the status line carries a reason phrase.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::store::{
    DataStore, EXT_CREATION_DEFER_LENGTH, EXT_EXPIRATION, Metadata, StoreError, TusError, Upload, errors,
    parse_metadata, stringify_metadata,
};
use crate::storage::ByteStream;

/// `TUS_RESUMABLE`
pub const TUS_RESUMABLE: &str = "1.0.0";

/// `HEADERS` of `@tus/utils/constants`.
pub const HEADERS: &[&str] = &[
    "Authorization",
    "Content-Type",
    "Location",
    "Tus-Extension",
    "Tus-Max-Size",
    "Tus-Resumable",
    "Tus-Version",
    "Upload-Concat",
    "Upload-Defer-Length",
    "Upload-Length",
    "Upload-Metadata",
    "Upload-Offset",
    "X-HTTP-Method-Override",
    "X-Requested-With",
    "X-Forwarded-Host",
    "X-Forwarded-Proto",
    "Forwarded",
];

const ALLOWED_METHODS: &str = "POST, HEAD, PATCH, OPTIONS, DELETE";
const MAX_AGE: u64 = 86_400;

/// What a request looks like to the hooks.
#[derive(Clone)]
pub struct TusRequest {
    pub method: Method,
    /// The absolute URL srvx builds: `http://<host><path?query>`.
    pub url: String,
    pub headers: HeaderMap,
}

impl TusRequest {
    pub fn header(&self, name: &str) -> Option<String> {
        header_value(&self.headers, name)
    }
}

/// `headers.get(name)`: repeated headers joined with ", ", latin1.
pub fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> =
        headers.get_all(name).iter().map(|v| v.as_bytes().iter().map(|b| *b as char).collect()).collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

/// What `onUploadFinish` may change about the response.
#[derive(Debug, Default, Clone)]
pub struct FinishPatch {
    pub status_code: Option<u16>,
    pub body: Option<String>,
    pub headers: Vec<(String, String)>,
    /// Not in `@tus/server`: what the finish stored, for [`TusHooks::still_holds`].
    pub stored: Option<StoredUpload>,
}

/// The file a finished upload became, and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUpload {
    pub id: uuid::Uuid,
    pub owner_id: String,
}

/// The `ServerOptions` callbacks `lib/upload/tus.ts` sets.
pub trait TusHooks: Send + Sync {
    /// `maxSize(req, id)`: 0 means unlimited.
    fn max_size<'a>(&'a self, req: &'a TusRequest) -> BoxFuture<'a, u64>;
    /// `onUploadCreate(req, upload)`: the metadata to store, or a refusal.
    fn on_upload_create<'a>(
        &'a self,
        req: &'a TusRequest,
        upload: &'a Upload,
    ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>>;
    /// `onUploadFinish(req, upload)`
    fn on_upload_finish<'a>(
        &'a self,
        req: &'a TusRequest,
        upload: &'a Upload,
    ) -> BoxFuture<'a, Result<FinishPatch, StoreError>>;
    /// Not in `@tus/server`: may this request still be given the answer of an
    /// upload finished earlier? The browser's client remembers an upload by the
    /// file's name, size and date until it hears of its end, so it also asks when
    /// the file was deleted since, or for somebody else who signed in there.
    fn still_holds<'a>(
        &'a self,
        _req: &'a TusRequest,
        _stored: &'a StoredUpload,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }
    /// Not in `@tus/server`: is this unfinished upload another account's than the one
    /// that asks? The browser's client goes on with an upload it remembers of the file,
    /// whoever has signed in there since.
    fn is_anothers<'a>(&'a self, _req: &'a TusRequest, _upload: &'a Upload) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async { Ok(false) })
    }
    /// Not in `@tus/server`: may more bytes be written? Asked before a body's
    /// first byte and again every [`SPACE_CHECK_EVERY`] bytes; `false` stops
    /// the body with [`NO_ROOM`] and keeps what arrived (resumable).
    fn has_room(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
    /// Not in `@tus/server`: a piece of this unfinished upload has come. Called for every
    /// one, so it must cost next to nothing.
    fn on_bytes(&self, _id: &str) {}
    /// Not in `@tus/server`: the client took this unfinished upload back (DELETE).
    fn on_upload_removed(&self, _id: &str) {}
}

/// How often (in bytes received) [`TusHooks::has_room`] is asked again.
pub const SPACE_CHECK_EVERY: u64 = 8 * 1024 * 1024;

/// The refusal of a body the disk has no room for (the creation's own wording).
pub const NO_ROOM: TusError = TusError::fixed(507, "Server is low on disk space; upload rejected.");

/// The answer to a HEAD of an upload that is still being finished. 423 is what
/// tus calls a locked upload: the browser's client waits and asks again.
pub const STILL_FINISHING: TusError = TusError::fixed(423, "The upload is still being processed.\n");

/// `ServerOptions`
pub struct ServerOptions {
    pub path: String,
    pub respect_forwarded_headers: bool,
    /// `lockDrainTimeout` (3000 ms by default).
    pub lock_drain_timeout: Duration,
    /// `MemoryLocker` acquire timeout (30 s by default).
    pub lock_timeout: Duration,
    /// `disableTerminationForFinishedUploads` (false by default): DELETE on a
    /// finished upload answers 400 instead of removing it.
    pub disable_termination_for_finished_uploads: bool,
    /// Whether GET streams a finished upload back (`GetHandler`, always on in
    /// `@tus/server`). Off in Modlight: a finished upload is a media item and
    /// is served only by the media routes, with their privacy and view checks.
    pub serve_finished_uploads: bool,
}

/// `Server`
pub struct TusServer {
    pub datastore: Arc<dyn DataStore>,
    pub options: ServerOptions,
    hooks: Arc<dyn TusHooks>,
    locker: Arc<MemoryLocker>,
    finishes: Arc<Finishes>,
    finish_patience: Duration,
}

/// How long a finished upload's answer is kept for a client that never got it:
/// as long as an unfinished upload lives. The desktop app's queue asks again
/// after up to an hour, or when the laptop is opened again.
const FINISH_MEMORY: Duration = Duration::from_secs(24 * 60 * 60);

/// How many of those answers are kept at most (about half a kilobyte each).
const FINISHES_KEPT: usize = 10_000;

/// How long a HEAD waits for a finish in progress. The desktop app gives a HEAD
/// 30 seconds.
const FINISH_PATIENCE: Duration = Duration::from_secs(20);

/// An upload that is stored: what its last request was answered.
#[derive(Clone)]
struct Finished {
    size: u64,
    patch: FinishPatch,
}

/// One finish slot per upload id: the finish that succeeded, or nothing while
/// none has (yet). Locked while one is in progress.
type FinishSlot = Arc<tokio::sync::Mutex<Option<Finished>>>;

/// Not in `@tus/server`: the finishes in progress and the ones done lately.
#[derive(Default)]
struct Finishes(Mutex<KeptFinishes>);

#[derive(Default)]
struct KeptFinishes {
    slots: HashMap<String, FinishSlot>,
    /// Their ids, the oldest first.
    order: VecDeque<(std::time::Instant, String)>,
}

impl Finishes {
    /// The slot of an upload that is being finished or was.
    fn known(&self, id: &str) -> Option<FinishSlot> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).slots.get(id).cloned()
    }

    /// The slot to finish an upload in, made when it has none. Old ones go.
    fn slot(&self, id: &str) -> FinishSlot {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = kept.slots.get(id) {
            return slot.clone();
        }
        while let Some((since, _)) = kept.order.front()
            && (kept.order.len() >= FINISHES_KEPT || since.elapsed() >= FINISH_MEMORY)
        {
            if let Some((_, old)) = kept.order.pop_front() {
                kept.slots.remove(&old);
            }
        }
        let slot = FinishSlot::default();
        kept.slots.insert(id.to_string(), slot.clone());
        kept.order.push_back((std::time::Instant::now(), id.to_string()));
        slot
    }
}

/// A request's abort state (`createContext()`): `abort()` now, or `cancel()`
/// = abort after the lock drain timeout.
#[derive(Clone)]
pub struct Context {
    token: CancellationToken,
    delayed: Arc<AtomicBool>,
    drain: Duration,
}

impl Context {
    fn new(drain: Duration) -> Context {
        Context { token: CancellationToken::new(), delayed: Arc::new(AtomicBool::new(false)), drain }
    }

    pub fn aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    pub fn abort(&self) {
        self.token.cancel();
    }

    /// Initiates the delayed abort sequence unless it is already in progress.
    pub fn cancel(&self) {
        if !self.delayed.swap(true, Ordering::SeqCst) {
            let token = self.token.clone();
            let drain = self.drain;
            tokio::spawn(async move {
                tokio::time::sleep(drain).await;
                token.cancel();
            });
        }
    }
}

// ── MemoryLocker ────────────────────────────────────────────────────────────

struct LockEntry {
    holder: u64,
    request_release: Context,
}

/// `MemoryLocker`: one lock per upload id; a request waiting for a lock asks
/// the holder to release it (the holder's context is cancelled, i.e. aborted
/// after the drain timeout), then polls until it is free or 30 s passed.
pub struct MemoryLocker {
    locks: Mutex<HashMap<String, LockEntry>>,
    next: AtomicU64,
    timeout: Duration,
}

/// Held until it is dropped, however its holder ends: a request that was
/// dropped with its client, or that panicked, left the upload locked for good.
pub struct Lock {
    locker: Arc<MemoryLocker>,
    id: String,
    holder: u64,
}

impl MemoryLocker {
    pub fn new(timeout: Duration) -> MemoryLocker {
        MemoryLocker { locks: Mutex::new(HashMap::new()), next: AtomicU64::new(1), timeout }
    }

    async fn lock(self: &Arc<Self>, id: &str, ctx: &Context) -> Result<Lock, StoreError> {
        let holder = self.next.fetch_add(1, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            {
                let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
                match locks.get(id) {
                    None => {
                        locks.insert(id.to_string(), LockEntry { holder, request_release: ctx.clone() });
                        return Ok(Lock { locker: self.clone(), id: id.to_string(), holder });
                    }
                    Some(entry) => entry.request_release.cancel(),
                }
            }
            if ctx.aborted() || tokio::time::Instant::now() >= deadline {
                return Err(errors::ERR_LOCK_TIMEOUT.into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let mut locks = self.locker.locks.lock().unwrap_or_else(|e| e.into_inner());
        if locks.get(&self.id).is_some_and(|e| e.holder == self.holder) {
            locks.remove(&self.id);
        }
    }
}

// ── Validators ──────────────────────────────────────────────────────────────

/// `Number(value)` is an integer, `String(n) === value` and `n >= 0`.
fn is_canonical_uint(value: &str) -> bool {
    let n = crate::config::js_number(value);
    n.is_finite() && n.fract() == 0.0 && n >= 0.0 && crate::i18n::format::js_number_to_string(n) == value
}

/// `validateHeader(name, value)`
pub fn validate_header(name: &str, value: &str) -> bool {
    match name {
        "upload-offset" | "upload-length" => is_canonical_uint(value),
        "upload-defer-length" => value == "1",
        "upload-metadata" => parse_metadata(value).is_ok(),
        "x-forwarded-proto" => value == "http" || value == "https",
        "tus-version" => value == "1.0.0",
        "tus-resumable" => value == TUS_RESUMABLE,
        "content-type" => value == "application/offset+octet-stream",
        "upload-concat" => !value.is_empty() && (value == "partial" || value.starts_with("final;")),
        _ => true,
    }
}

/// `Number.parseInt(value, 10)`: leading whitespace, sign, digits; NaN when
/// there are none.
pub fn parse_int(value: &str) -> f64 {
    let t = crate::config::js_trim(value);
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    let n: f64 = digits.parse().unwrap_or(f64::NAN);
    if neg { -n } else { n }
}

// ── Responses ───────────────────────────────────────────────────────────────

/// A response under construction: headers in a fetch `Headers`-like list.
#[derive(Debug, Clone, Default)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let name = name.to_ascii_lowercase();
        let value = value.into();
        // fetch `Headers` normalises values: leading/trailing whitespace goes.
        let value = value.trim_matches(|c| c == ' ' || c == '\t' || c == '\r' || c == '\n').to_string();
        match self.0.iter_mut().find(|(k, _)| *k == name) {
            Some(entry) => entry.1 = value,
            None => self.0.push((name, value)),
        }
    }

    pub fn has(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.0.iter().any(|(k, _)| *k == name)
    }
}

/// `new Response(body, { status, headers })`: a `Some` body is a string (and
/// gets the text content type), `None` is a null body.
fn response(status: u16, mut headers: Headers, body: Option<String>, stream: Option<ByteStream>) -> Response {
    if body.is_some() && !headers.has("content-type") {
        headers.set("content-type", "text/plain;charset=UTF-8");
    }
    // Iteration order of a `Headers` object: sorted by name.
    headers.0.sort_by(|a, b| a.0.cmp(&b.0));
    let mut res = match stream {
        Some(s) => Body::from_stream(s).into_response(),
        None => body.unwrap_or_default().into_response(),
    };
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let map = res.headers_mut();
    map.remove(axum::http::header::CONTENT_TYPE);
    for (k, v) in headers.0 {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(&v)) {
            map.append(name, value);
        }
    }
    res
}

/// `BaseHandler.write(status, headers, body)`: Content-Length only for a
/// non-empty body, no body at all for a 204.
fn base_write(status: u16, mut headers: Headers, body: &str) -> Response {
    if status != 204 && !body.is_empty() {
        headers.set("Content-Length", body.len().to_string());
    }
    response(status, headers, if status == 204 { None } else { Some(body.to_string()) }, None)
}

/// `Server.write(context, headers, status, body)`
fn server_write(ctx: &Context, mut headers: Headers, status: u16, body: &str) -> Response {
    if status != 204 {
        headers.set("Content-Length", body.len().to_string());
    }
    if ctx.aborted() {
        headers.set("Connection", "close");
    }
    response(status, headers, Some(body.to_string()), None)
}

/// `new Date(ms).toUTCString()`
fn utc_string(ms: i64) -> String {
    crate::db::types::JsDate::from_millis(ms).map(|d| crate::http::set_cookie::http_date(d.0)).unwrap_or_default()
}

// ── Server ──────────────────────────────────────────────────────────────────

impl TusServer {
    pub fn new(datastore: Arc<dyn DataStore>, options: ServerOptions, hooks: Arc<dyn TusHooks>) -> TusServer {
        let locker = Arc::new(MemoryLocker::new(options.lock_timeout));
        TusServer { datastore, options, hooks, locker, finishes: Arc::default(), finish_patience: FINISH_PATIENCE }
    }

    /// `server.handle(req, res)`
    pub async fn handle(&self, req: Request<Body>) -> Response {
        let (parts, body) = req.into_parts();
        let host = parts.headers.get(axum::http::header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("localhost");
        let path_and_query = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
        let treq = TusRequest {
            method: parts.method.clone(),
            url: format!("http://{host}{path_and_query}"),
            headers: parts.headers,
        };
        let ctx = Context::new(self.options.lock_drain_timeout);
        let mut headers = Headers::default();

        if treq.method == Method::GET {
            // The error page is written before the context is aborted.
            let res = match self.get(&treq, &ctx, headers.clone()).await {
                Ok(res) => res,
                Err(e) => self.on_error(&ctx, headers, e),
            };
            ctx.abort();
            return res;
        }

        // Tus-Resumable on every request and response except OPTIONS.
        headers.set("Tus-Resumable", TUS_RESUMABLE);
        if treq.method != Method::OPTIONS && treq.header("tus-resumable").is_none() {
            return server_write(&ctx, headers, 412, "Tus-Resumable Required\n");
        }

        // Validate all required headers (content type only on PATCH).
        if treq.method != Method::OPTIONS {
            let mut names: Vec<String> = treq.headers.keys().map(|k| k.as_str().to_string()).collect();
            names.sort();
            names.dedup();
            let invalid: Vec<String> = names
                .into_iter()
                .filter(|n| !(n == "content-type" && treq.method != Method::PATCH))
                .filter(|n| !validate_header(n, &treq.header(n).unwrap_or_default()))
                .collect();
            if !invalid.is_empty() {
                return server_write(&ctx, headers, 400, &format!("Invalid {}\n", invalid.join(" ")));
            }
        }

        // CORS
        let origin = treq.header("origin").filter(|o| !o.is_empty());
        headers.set("Access-Control-Allow-Origin", origin.unwrap_or_else(|| "*".to_string()));
        // `[...HEADERS, exposedHeaders ?? []].join(", ")`: the empty array
        // joins in as a trailing ", ", trimmed to "," by Headers.
        headers.set("Access-Control-Expose-Headers", format!("{}, ", HEADERS.join(", ")));

        let result = match treq.method {
            Method::OPTIONS => self.options_handler(&treq, headers.clone()).await,
            Method::POST => self.post(&treq, body, &ctx, headers.clone()).await,
            Method::HEAD => self.head(&treq, &ctx, headers.clone()).await,
            Method::PATCH => self.patch(&treq, body, &ctx, headers.clone()).await,
            Method::DELETE => self.delete(&treq, &ctx, headers.clone()).await,
            _ => return server_write(&ctx, headers, 404, "Not found\n"),
        };
        match result {
            Ok(mut res) => {
                if ctx.aborted() {
                    res.headers_mut().insert("connection", HeaderValue::from_static("close"));
                }
                res
            }
            Err(e) => self.on_error(&ctx, headers, e),
        }
    }

    /// `onUploadFinish`, once per upload. Not in `@tus/server`, which calls it
    /// after releasing the upload's lock: a second request at the final offset
    /// (an empty PATCH, a client retrying a final PATCH whose answer timed out
    /// while the file was being processed) finished the same upload again.
    /// Here a second request waits for the first and gets its answer; a finish
    /// that FAILED is not remembered, so a retry may finish for real.
    async fn finish_once(&self, req: &TusRequest, upload: &Upload) -> Result<FinishPatch, StoreError> {
        let slot = self.finishes.slot(&upload.id);
        // On a task of its own: a client that hangs up drops the request, and a
        // finish dropped half way left the quota reserved and its object without
        // a row, and remembered nothing for the client's next try.
        let (hooks, datastore) = (self.hooks.clone(), self.datastore.clone());
        let (req, upload) = (req.clone(), upload.clone());
        let finish = tokio::spawn(async move {
            let mut done = slot.lock().await;
            if let Some(finished) = done.as_ref() {
                return Ok(finished.patch.clone());
            }
            // The one waited for may have failed and dropped the upload: finished
            // from what was read before the wait, it became a file without bytes.
            datastore.get_upload(&upload.id).await?;
            let result = hooks.on_upload_finish(&req, &upload).await;
            if let Ok(patch) = &result {
                *done = Some(Finished { size: upload.offset, patch: patch.clone() });
            }
            result
        });
        finish.await.map_err(|e| StoreError::Other(e.into()))?
    }

    /// The finish of an upload the store does not have any more, waited for
    /// when it is still in progress.
    ///
    /// Not in `@tus/server`, which knows only the store. The last answer is the
    /// one most likely to be lost: the file is stripped, encrypted and moved
    /// before it is sent, and a proxy waits 100 seconds for it (Cloudflare), the
    /// desktop app 90. A client that asked again was told 404 and sent the whole
    /// file again, to a second copy in the library, as often as that took too
    /// long. `gone` itself when there is none, or none for this request.
    async fn finished(&self, req: &TusRequest, id: &str, gone: StoreError) -> Result<Finished, StoreError> {
        if !matches!(&gone, StoreError::Tus(e) if *e == errors::FILE_NOT_FOUND || *e == errors::FILE_NO_LONGER_EXISTS) {
            return Err(gone);
        }
        let Some(slot) = self.finishes.known(id) else {
            return Err(gone);
        };
        let done = slot.lock().await.clone();
        let Some(done) = done else {
            return Err(gone);
        };
        if let Some(stored) = &done.patch.stored
            && !self.hooks.still_holds(req, stored).await?
        {
            return Err(gone);
        }
        Ok(done)
    }

    fn on_error(&self, ctx: &Context, headers: Headers, err: StoreError) -> Response {
        if let StoreError::Other(e) = &err {
            tracing::error!("[tus] handler error: {e:#}");
        }
        let (status, body) = err.status_and_body();
        server_write(ctx, headers, status, &body)
    }

    // ── BaseHandler ──

    /// `getFileIdFromRequest(req)`: the last path segment of the URL, unless
    /// it is part of the server path.
    ///
    /// Not upstream: the decoded id is refused when it could name a path of
    /// its own (a `/` or `\` from `%2F`/`%5C`, `.`, `..`, a NUL). The stores
    /// join it to their directory, so `..%2F` reached files outside it. Ids
    /// are 32 hex characters (`Uid.rand()`, both servers), so no upload is
    /// lost by this.
    fn file_id(&self, req: &TusRequest) -> Option<String> {
        let url = req.url.strip_suffix('/').unwrap_or(&req.url);
        let last = url.rsplit('/').next().filter(|s| !s.is_empty())?;
        if self.options.path.contains(last) {
            return None;
        }
        let id = crate::http::cookies::decode_uri_component(last)?;
        let walks = id == "." || id == ".." || id.contains(['/', '\\', '\0']);
        (!walks).then_some(id)
    }

    /// `generateUrl(req, id)`
    fn generate_url(&self, req: &TusRequest, id: &str) -> String {
        let path = if self.options.path == "/" { "" } else { &self.options.path };
        let (proto, host) = self.extract_host_and_proto(req);
        format!("{proto}://{host}{path}/{id}")
    }

    fn extract_host_and_proto(&self, req: &TusRequest) -> (String, String) {
        let mut proto: Option<String> = None;
        let mut host: Option<String> = None;
        if self.options.respect_forwarded_headers {
            if let Some(forwarded) = req.header("forwarded") {
                let re_host = regex::Regex::new(r#"host="?([^";]+)"#).expect("static regex");
                let re_proto = regex::Regex::new(r"proto=(https?)").expect("static regex");
                host = re_host.captures(&forwarded).map(|c| c[1].to_string());
                proto = re_proto.captures(&forwarded).map(|c| c[1].to_string());
            }
            if proto.is_none()
                && let Some(p) = req.header("x-forwarded-proto").filter(|p| p == "http" || p == "https")
            {
                proto = Some(p);
            }
            if host.is_none() {
                host = req.header("x-forwarded-host");
            }
        }
        let host = host.or_else(|| req.header("host")).unwrap_or_default();
        (proto.unwrap_or_else(|| "http".to_string()), host)
    }

    async fn max_size(&self, req: &TusRequest) -> u64 {
        self.hooks.max_size(req).await
    }

    /// `calculateMaxBodySize(req, file, configuredMaxSize)`
    fn max_body_size(req: &TusRequest, file: &Upload, configured: u64) -> Result<u64, StoreError> {
        let content_length = req.header("content-length");
        let length = parse_int(content_length.as_deref().unwrap_or("0"));
        let length = if length.is_nan() { 0.0 } else { length };
        let offset = file.offset as f64;
        if file.size_is_deferred() {
            if content_length.is_some() && configured > 0 && offset + length > configured as f64 {
                return Err(errors::ERR_SIZE_EXCEEDED.into());
            }
            if configured > 0 {
                return Ok(configured.saturating_sub(file.offset));
            }
            return Ok(9_007_199_254_740_991);
        }
        let size = file.size.unwrap_or(0) as f64;
        if offset + length > size {
            return Err(errors::ERR_SIZE_EXCEEDED.into());
        }
        if content_length.is_some() {
            return Ok(length.max(0.0) as u64);
        }
        Ok((size - offset).max(0.0) as u64)
    }

    /// `writeToStore(body, upload, maxFileSize, context)`: the request body,
    /// ended gracefully when the client goes away or the context is aborted,
    /// through a `StreamLimiter`.
    async fn write_to_store(&self, body: Body, upload: &Upload, max: u64, ctx: &Context) -> Result<u64, StoreError> {
        if ctx.aborted() {
            return Err(errors::ABORTED.into());
        }
        let exceeded = Arc::new(AtomicBool::new(false));
        let flag = exceeded.clone();
        let no_room = Arc::new(AtomicBool::new(false));
        let full = no_room.clone();
        let hooks = self.hooks.clone();
        let id = upload.id.clone();
        let token = ctx.token.clone();
        let mut total: u64 = 0;
        let mut checked_at: Option<u64> = None;
        let mut data = body.into_data_stream();
        let stream = async_stream_from(move |tx| async move {
            loop {
                let next = tokio::select! {
                    _ = token.cancelled() => None,
                    chunk = data.next() => chunk,
                };
                let Some(chunk) = next else {
                    break;
                };
                // A dropped connection ends the body; what arrived is kept.
                let Ok(chunk) = chunk else {
                    break;
                };
                hooks.on_bytes(&id);
                // Not upstream (security fix 2, as on ShareX): the room on the
                // machine was judged at creation for THIS upload alone; uploads
                // running side by side (the panel sends several) each passed
                // that check and together filled the disk past the reserve.
                if checked_at.is_none_or(|at| total - at >= SPACE_CHECK_EVERY) {
                    checked_at = Some(total);
                    if !hooks.has_room().await {
                        full.store(true, Ordering::SeqCst);
                        let _ = tx.send(Err(std::io::Error::other("Server is low on disk space"))).await;
                        break;
                    }
                }
                total += chunk.len() as u64;
                if total > max {
                    flag.store(true, Ordering::SeqCst);
                    let _ = tx.send(Err(std::io::Error::other("Maximum size exceeded"))).await;
                    break;
                }
                if tx.send(Ok(chunk)).await.is_err() {
                    break;
                }
            }
        });
        let result = self.datastore.write(stream, &upload.id, upload.offset).await;
        if exceeded.load(Ordering::SeqCst) {
            return Err(errors::ERR_MAX_SIZE_EXCEEDED.into());
        }
        if no_room.load(Ordering::SeqCst) {
            return Err(NO_ROOM.into());
        }
        result
    }

    fn expiration_on(&self) -> bool {
        self.datastore.has_extension(EXT_EXPIRATION) && self.datastore.get_expiration() > 0
    }

    /// Nothing has come of it for a day. Not upstream, which counted the day from the
    /// beginning: a file that takes longer than that (300 GB at 20 Mbit/s, or half as much on
    /// a computer that sleeps at night) was refused, and deleted, in the middle of its upload.
    async fn has_expired(&self, upload: &Upload) -> bool {
        let Some(created) = upload.creation_millis().filter(|_| self.expiration_on()) else {
            return false;
        };
        let oldest = crate::db::types::JsDate::now().millis() - self.datastore.get_expiration() as i64;
        created < oldest && self.datastore.last_written(&upload.id).await.is_none_or(|at| at < oldest)
    }

    // ── Handlers ──

    async fn options_handler(&self, req: &TusRequest, mut headers: Headers) -> Result<Response, StoreError> {
        let max = self.max_size(req).await;
        headers.set("Tus-Version", "1.0.0");
        if !self.datastore.extensions().is_empty() {
            headers.set("Tus-Extension", self.datastore.extensions().join(","));
        }
        if max > 0 {
            headers.set("Tus-Max-Size", max.to_string());
        }
        headers.set("Access-Control-Allow-Methods", ALLOWED_METHODS);
        headers.set("Access-Control-Allow-Headers", HEADERS.join(", "));
        headers.set("Access-Control-Max-Age", MAX_AGE.to_string());
        Ok(base_write(204, headers, ""))
    }

    async fn post(
        &self,
        req: &TusRequest,
        body: Body,
        ctx: &Context,
        headers: Headers,
    ) -> Result<Response, StoreError> {
        // The extension name is misspelt upstream, so concatenation is never on.
        if req.header("upload-concat").is_some() {
            return Err(errors::UNSUPPORTED_CONCATENATION_EXTENSION.into());
        }
        let upload_length = req.header("upload-length");
        let upload_defer_length = req.header("upload-defer-length");
        let upload_metadata = req.header("upload-metadata");
        if upload_defer_length.is_some() && !self.datastore.has_extension(EXT_CREATION_DEFER_LENGTH) {
            return Err(errors::UNSUPPORTED_CREATION_DEFER_LENGTH_EXTENSION.into());
        }
        if upload_length.is_none() == upload_defer_length.is_none() {
            return Err(errors::INVALID_LENGTH.into());
        }
        let metadata = match upload_metadata.as_deref().filter(|m| !m.is_empty()) {
            Some(m) => Some(parse_metadata(m).map_err(|_| StoreError::Tus(errors::INVALID_METADATA))?),
            None => None,
        };
        // Uid.rand(): 16 random bytes, hex.
        let id = {
            use rand::RngCore;
            let mut b = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut b);
            hex::encode(b)
        };
        let max = self.max_size(req).await;
        let declared = upload_length.as_deref().map(parse_int);
        if let Some(n) = declared
            && max > 0
            && n > max as f64
        {
            return Err(errors::ERR_MAX_SIZE_EXCEEDED.into());
        }
        let size = declared.filter(|n| n.is_finite()).map(|n| n.max(0.0) as u64);
        let mut upload = Upload::new(id.clone(), size, 0, metadata);
        if let Some(meta) = self.hooks.on_upload_create(req, &upload).await? {
            upload.metadata = Some(meta);
        }

        let lock = self.locker.lock(&id, ctx).await?;
        let mut is_final = false;
        let mut response_headers = headers.clone();
        let mut status: u16 = 201;
        let mut response_body = String::new();
        let mut url = String::new();
        let outcome: Result<(), StoreError> = async {
            let created = self.datastore.create(upload.clone()).await?;
            upload.storage = created.storage;
            url = self.generate_url(req, &id);
            is_final = upload.size == Some(0);
            if validate_header("content-type", &req.header("content-type").unwrap_or_default())
                && req.header("content-type").is_some()
            {
                let body_max = Self::max_body_size(req, &upload, max)?;
                let new_offset = self.write_to_store(body, &upload, body_max, ctx).await?;
                response_headers.set("Upload-Offset", new_offset.to_string());
                is_final = declared.is_some_and(|d| d == new_offset as f64);
                upload.offset = new_offset;
            }
            Ok(())
        }
        .await;
        drop(lock);
        if let Err(e) = outcome {
            ctx.abort();
            return Err(e);
        }

        if is_final {
            let patch = self.finish_once(req, &upload).await?;
            if let Some(s) = patch.status_code {
                status = s;
            }
            if let Some(b) = patch.body {
                response_body = b;
            }
            // Object.assign(patch.headers, responseData.headers): ours win.
            let mut merged = Headers::default();
            for (k, v) in patch.headers {
                merged.set(&k, v);
            }
            for (k, v) in response_headers.0 {
                merged.set(&k, v);
            }
            response_headers = merged;
        }

        // Not of a finished upload, as the library does it: the finish has taken
        // it out of the store, so an empty file was answered 404 once it was
        // stored, which the desktop app reports as a refusal.
        if !is_final && self.expiration_on() && upload.creation_date.is_some() {
            let created = self.datastore.get_upload(&upload.id).await?;
            if declared.is_none_or(|d| created.offset as f64 != d)
                && let Some(ms) = upload.creation_millis()
            {
                response_headers.set("Upload-Expires", utc_string(ms + self.datastore.get_expiration() as i64));
            }
        }
        // The library sends none beside the 200 of a finished upload. Its own
        // browser client takes that for a failed creation and tries again: an
        // empty file sent from the panel was stored once per attempt.
        if is_final || status == 201 || (300..400).contains(&status) {
            response_headers.set("Location", url);
        }
        Ok(base_write(status, response_headers, &response_body))
    }

    async fn head(&self, req: &TusRequest, ctx: &Context, mut headers: Headers) -> Result<Response, StoreError> {
        let id = self.file_id(req).ok_or(StoreError::Tus(errors::FILE_NOT_FOUND))?;
        let lock = self.locker.lock(&id, ctx).await?;
        let mut file = self.datastore.get_upload(&id).await;
        drop(lock);
        let complete = |file: &Result<Upload, StoreError>| file.as_ref().is_ok_and(|f| Some(f.offset) == f.size);
        // The desktop app, which sends a token, ends an upload that holds every byte
        // with an empty PATCH, and gives up on it at a 423.
        let ends_here = crate::api_token::bearer_from_request(&req.headers).is_none();
        if complete(&file)
            && !ends_here
            && let Some(slot) = self.finishes.known(&id)
            && tokio::time::timeout(self.finish_patience, slot.lock()).await.is_ok()
        {
            file = self.datastore.get_upload(&id).await;
        }
        let complete = complete(&file);
        let file = match file {
            Ok(file) => file,
            Err(gone) => {
                let done = self.finished(req, &id, gone).await?;
                return Ok(finished_head(headers, done.size, done.patch));
            }
        };
        if self.hooks.is_anothers(req, &file).await? {
            // The client then starts an upload of its own.
            return Err(errors::FILE_NOT_FOUND.into());
        }
        if self.has_expired(&file).await {
            return Err(errors::FILE_NO_LONGER_EXISTS.into());
        }
        if complete && ends_here {
            // The browser's client takes this answer for the last one, so it is given
            // the link, or the failure. Told only that every byte is there, it reported
            // a success without a link, of a file that no request would store any more
            // when the server had stopped before the finish.
            let finish = tokio::time::timeout(self.finish_patience, self.finish_once(req, &file)).await;
            let patch = finish.map_err(|_| StoreError::Tus(STILL_FINISHING))??;
            return Ok(finished_head(headers, file.offset, patch));
        }
        headers.set("Cache-Control", "no-store");
        headers.set("Upload-Offset", file.offset.to_string());
        match file.size {
            None => headers.set("Upload-Defer-Length", "1"),
            Some(size) => headers.set("Upload-Length", size.to_string()),
        }
        if let Some(meta) = &file.metadata {
            headers.set("Upload-Metadata", stringify_metadata(meta));
        }
        Ok(response(200, headers, Some(String::new()), None))
    }

    async fn patch(
        &self,
        req: &TusRequest,
        body: Body,
        ctx: &Context,
        headers: Headers,
    ) -> Result<Response, StoreError> {
        let result = self.patch_inner(req, body, ctx, headers).await;
        if result.is_err() && !ctx.aborted() {
            ctx.abort();
        }
        result
    }

    async fn patch_inner(
        &self,
        req: &TusRequest,
        body: Body,
        ctx: &Context,
        headers: Headers,
    ) -> Result<Response, StoreError> {
        let id = self.file_id(req).ok_or(StoreError::Tus(errors::FILE_NOT_FOUND))?;
        let Some(offset_header) = req.header("upload-offset") else {
            return Err(errors::MISSING_OFFSET.into());
        };
        let offset = parse_int(&offset_header);
        if req.header("content-type").is_none() {
            return Err(errors::INVALID_CONTENT_TYPE.into());
        }
        let max = self.max_size(req).await;
        let lock = self.locker.lock(&id, ctx).await?;
        let outcome: Result<(Upload, u64), StoreError> = async {
            let mut upload = self.datastore.get_upload(&id).await?;
            if self.has_expired(&upload).await {
                return Err(errors::FILE_NO_LONGER_EXISTS.into());
            }
            if upload.offset as f64 != offset {
                return Err(errors::INVALID_OFFSET.into());
            }
            if let Some(length) = req.header("upload-length") {
                let size = parse_int(&length);
                if !self.datastore.has_extension(EXT_CREATION_DEFER_LENGTH) {
                    return Err(errors::UNSUPPORTED_CREATION_DEFER_LENGTH_EXTENSION.into());
                }
                if upload.size.is_some() || size < upload.offset as f64 {
                    return Err(errors::INVALID_LENGTH.into());
                }
                if max > 0 && size > max as f64 {
                    return Err(errors::ERR_MAX_SIZE_EXCEEDED.into());
                }
                let size = size as u64;
                self.datastore.declare_upload_length(&id, size).await?;
                upload.size = Some(size);
            }
            let max_body = Self::max_body_size(req, &upload, max)?;
            let new_offset = self.write_to_store(body, &upload, max_body, ctx).await?;
            Ok((upload, new_offset))
        }
        .await;
        drop(lock);
        let mut response_headers = headers;
        let (mut upload, new_offset) = match outcome {
            Ok(written) => written,
            Err(gone) => {
                let done = self.finished(req, &id, gone).await?;
                if done.size as f64 != offset {
                    return Err(errors::INVALID_OFFSET.into());
                }
                response_headers.set("Upload-Offset", done.size.to_string());
                for (name, value) in done.patch.headers {
                    response_headers.set(&name, value);
                }
                let status = done.patch.status_code.unwrap_or(204);
                return Ok(base_write(status, response_headers, &done.patch.body.unwrap_or_default()));
            }
        };
        upload.offset = new_offset;

        let mut status: u16 = 204;
        let mut response_body = String::new();
        response_headers.set("Upload-Offset", new_offset.to_string());
        if Some(new_offset) == upload.size {
            let patch = self.finish_once(req, &upload).await?;
            if let Some(s) = patch.status_code {
                status = s;
            }
            if let Some(b) = patch.body {
                response_body = b;
            }
            // Object.assign(responseData.headers, headers): the hook's win.
            for (k, v) in patch.headers {
                response_headers.set(&k, v);
            }
        }
        if self.expiration_on() && upload.size.is_none_or(|s| new_offset < s) {
            let now = crate::db::types::JsDate::now().millis();
            response_headers.set("Upload-Expires", utc_string(now + self.datastore.get_expiration() as i64));
        }
        Ok(base_write(status, response_headers, &response_body))
    }

    async fn delete(&self, req: &TusRequest, ctx: &Context, headers: Headers) -> Result<Response, StoreError> {
        let id = self.file_id(req).ok_or(StoreError::Tus(errors::FILE_NOT_FOUND))?;
        let lock = self.locker.lock(&id, ctx).await?;
        let removed = async {
            if self.options.disable_termination_for_finished_uploads {
                let upload = self.datastore.get_upload(&id).await?;
                if Some(upload.offset) == upload.size {
                    return Err(StoreError::Tus(errors::INVALID_TERMINATION));
                }
            }
            self.datastore.remove(&id).await
        }
        .await;
        drop(lock);
        removed?;
        self.hooks.on_upload_removed(&id);
        Ok(base_write(204, headers, ""))
    }

    /// `GetHandler.send`: the bytes of a FINISHED upload still in the store,
    /// with a content type from its metadata (an inline allowlist).
    async fn get(&self, req: &TusRequest, ctx: &Context, mut headers: Headers) -> Result<Response, StoreError> {
        if !self.options.serve_finished_uploads || !self.datastore.supports_read() {
            return Err(errors::FILE_NOT_FOUND.into());
        }
        let id = self.file_id(req).ok_or(StoreError::Tus(errors::FILE_NOT_FOUND))?;
        let stats = self.datastore.get_upload(&id).await?;
        if Some(stats.offset) != stats.size {
            return Err(errors::FILE_NOT_FOUND.into());
        }
        let (content_type, disposition) = filter_content_type(stats.metadata.as_ref());
        let lock = self.locker.lock(&id, ctx).await?;
        let stream = self.datastore.read(&id).await;
        drop(lock);
        let stream = stream?;
        headers.set("Content-Length", stats.offset.to_string());
        headers.set("Content-Type", content_type);
        headers.set("Content-Disposition", disposition);
        Ok(response(200, headers, None, Some(stream)))
    }
}

/// The answer to a HEAD of an upload that is finished: complete, with its links.
fn finished_head(mut headers: Headers, size: u64, patch: FinishPatch) -> Response {
    for (name, value) in patch.headers {
        headers.set(&name, value);
    }
    headers.set("Cache-Control", "no-store");
    headers.set("Upload-Offset", size.to_string());
    headers.set("Upload-Length", size.to_string());
    response(200, headers, Some(String::new()), None)
}

/// `GetHandler.filterContentType(stats)`
fn filter_content_type(metadata: Option<&Metadata>) -> (String, String) {
    const INLINE: &[&str] = &[
        "text/plain",
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/bmp",
        "image/webp",
        "audio/wave",
        "audio/wav",
        "audio/x-wav",
        "audio/x-pn-wav",
        "audio/webm",
        "audio/ogg",
        "video/mp4",
        "video/webm",
        "video/ogg",
        "application/ogg",
    ];
    let re = regex::Regex::new(
        r#"^(?:application|audio|example|font|haptics|image|message|model|multipart|text|video|x-(?:[0-9A-Za-z!#$%&'*+.^_`|~-]+))/([0-9A-Za-z!#$%&'*+.^_`|~-]+)((?:[ \t]*;[ \t]*[0-9A-Za-z!#$%&'*+.^_`|~-]+=(?:[0-9A-Za-z!#$%&'*+.^_`|~-]+|"(?:[^"\\]|\.)*"))*)$"#,
    )
    .expect("static regex");
    let get = |k: &str| metadata.and_then(|m| m.get(k)).and_then(|v| v.clone()).filter(|v| !v.is_empty());
    let (mut content_type, mut disposition) = ("application/octet-stream".to_string(), "attachment".to_string());
    if let Some(filetype) = get("filetype")
        && re.is_match(&filetype)
    {
        disposition = if INLINE.contains(&filetype.as_str()) { "inline" } else { "attachment" }.to_string();
        content_type = filetype;
    }
    if let Some(filename) = get("filename") {
        disposition.push_str(&format!("; filename=\"{}\"", filename.replace('"', "\\\"")));
    }
    (content_type, disposition)
}

/// A `ByteStream` fed by a task (bounded channel, so the body is pulled only
/// as fast as the store writes it).
fn async_stream_from<F, Fut>(f: F) -> ByteStream
where
    F: FnOnce(tokio::sync::mpsc::Sender<std::io::Result<Bytes>>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(4);
    tokio::spawn(f(tx));
    Box::pin(tokio_stream_from_receiver(rx))
}

fn tokio_stream_from_receiver(
    mut rx: tokio::sync::mpsc::Receiver<std::io::Result<Bytes>>,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[allow(dead_code)]
fn tus_error(status: u16, body: &str) -> StoreError {
    StoreError::Tus(TusError::new(status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators_like_tus() {
        assert!(validate_header("upload-offset", "0"));
        assert!(validate_header("upload-offset", "123"));
        assert!(!validate_header("upload-offset", "01"));
        assert!(!validate_header("upload-offset", "-1"));
        assert!(!validate_header("upload-offset", "1.5"));
        assert!(!validate_header("upload-length", " 5"));
        assert!(validate_header("upload-defer-length", "1"));
        assert!(!validate_header("upload-defer-length", "0"));
        assert!(validate_header("tus-resumable", "1.0.0"));
        assert!(!validate_header("tus-resumable", "0.2"));
        assert!(validate_header("content-type", "application/offset+octet-stream"));
        assert!(!validate_header("content-type", "application/octet-stream"));
        assert!(validate_header("x-anything", "whatever"));
        assert!(!validate_header("upload-metadata", ""));
    }

    #[test]
    fn parse_int_like_js() {
        assert_eq!(parse_int("12abc"), 12.0);
        assert!(parse_int("abc").is_nan());
        assert_eq!(parse_int(" 7"), 7.0);
        assert_eq!(parse_int("-3"), -3.0);
    }

    struct NoHooks;

    impl TusHooks for NoHooks {
        fn max_size<'a>(&'a self, _req: &'a TusRequest) -> BoxFuture<'a, u64> {
            Box::pin(async { 0 })
        }
        fn on_upload_create<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>> {
            Box::pin(async { Ok(None) })
        }
        fn on_upload_finish<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<FinishPatch, StoreError>> {
            Box::pin(async { Ok(FinishPatch::default()) })
        }
    }

    fn server(dir: &std::path::Path, modlight: bool) -> TusServer {
        let store = super::super::file_store::FileStore::new(dir.to_str().unwrap(), 0);
        TusServer::new(
            Arc::new(store),
            ServerOptions {
                path: "/api/files".into(),
                respect_forwarded_headers: false,
                lock_drain_timeout: Duration::from_millis(100),
                lock_timeout: Duration::from_secs(5),
                disable_termination_for_finished_uploads: modlight,
                serve_finished_uploads: !modlight,
            },
            Arc::new(NoHooks),
        )
    }

    async fn send(server: &TusServer, req: Request<Body>) -> (u16, String) {
        let res = server.handle(req).await;
        let status = res.status().as_u16();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Creates an upload of `len` bytes, writes `written` of them; its path.
    async fn upload(server: &TusServer, len: usize, written: usize) -> String {
        let created = server
            .handle(
                Request::post("/api/files")
                    .header("host", "127.0.0.1")
                    .header("tus-resumable", "1.0.0")
                    .header("upload-length", len.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(created.status().as_u16(), 201);
        let location = created.headers().get("location").unwrap().to_str().unwrap().to_string();
        let path = url::Url::parse(&location).unwrap().path().to_string();
        if written > 0 {
            let res = server
                .handle(
                    Request::patch(path.as_str())
                        .header("tus-resumable", "1.0.0")
                        .header("upload-offset", "0")
                        .header("content-type", "application/offset+octet-stream")
                        .body(Body::from(vec![b'x'; written]))
                        .unwrap(),
                )
                .await;
            assert_eq!(res.status().as_u16(), 204);
        }
        path
    }

    /// Security fix 7a (SKELETON.md 9): a finished upload is never streamed back
    /// at its tus URL nor terminated there; an unfinished one still resumes and
    /// can still be terminated. Upstream's defaults are kept for comparison.
    #[tokio::test]
    async fn finished_uploads_are_not_served_or_terminated() {
        let dir = tempfile::tempdir().unwrap();
        let upstream = server(dir.path(), false);
        let done = upload(&upstream, 5, 5).await;
        assert_eq!(
            send(&upstream, Request::get(done.as_str()).body(Body::empty()).unwrap()).await,
            (200, "xxxxx".into())
        );

        let modlight = server(dir.path(), true);
        assert_eq!(
            send(&modlight, Request::get(done.as_str()).body(Body::empty()).unwrap()).await,
            (404, "The file for this url was not found\n".into())
        );
        let delete = || Request::delete(done.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
        assert_eq!(send(&modlight, delete()).await, (400, "Cannot terminate an already completed upload".into()));
        // Still there: the refusal removed nothing.
        let head = Request::head(done.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
        assert_eq!(send(&modlight, head).await.0, 200);

        // Unfinished: HEAD reports the offset to resume from, PATCH resumes,
        // GET serves nothing, DELETE terminates.
        let partial = upload(&modlight, 10, 4).await;
        let head = modlight
            .handle(Request::head(partial.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap())
            .await;
        assert_eq!(head.headers().get("upload-offset").unwrap(), "4");
        assert_eq!(send(&modlight, Request::get(partial.as_str()).body(Body::empty()).unwrap()).await.0, 404);
        let resume = Request::patch(partial.as_str())
            .header("tus-resumable", "1.0.0")
            .header("upload-offset", "4")
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from(vec![b'y'; 3]))
            .unwrap();
        assert_eq!(send(&modlight, resume).await.0, 204);
        let terminate = Request::delete(partial.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
        assert_eq!(send(&modlight, terminate).await.0, 204);
        let head = Request::head(partial.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
        assert_eq!(send(&modlight, head).await.0, 404);
    }

    /// Hunt 2026-11-11 (SRVF-06): the upload id is the URL's last segment,
    /// DECODED, and the file store joins it to its directory: `..%2F` walked
    /// out of the tus directory, so HEAD read, PATCH wrote and DELETE removed
    /// any `<path>` that has a `<path>.json` beside it (a record parses from
    /// any JSON object with an `id`). An id never holds a path separator.
    #[tokio::test]
    async fn an_upload_id_cannot_walk_out_of_the_store() {
        let root = tempfile::tempdir().unwrap();
        let tus = root.path().join("tus");
        std::fs::create_dir_all(&tus).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim"), b"0123").unwrap();
        std::fs::write(outside.join("victim.json"), br#"{"id":"victim","size":10,"offset":0}"#).unwrap();
        let server = server(&tus, true);
        for id in ["..%2Foutside%2Fvictim", "..%5Coutside%5Cvictim", "%2E%2E", "."] {
            let path = format!("/api/files/{id}");
            let head = Request::head(path.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
            assert_eq!(send(&server, head).await.0, 404, "HEAD {id}");
            let patch = Request::patch(path.as_str())
                .header("tus-resumable", "1.0.0")
                .header("upload-offset", "4")
                .header("content-type", "application/offset+octet-stream")
                .body(Body::from("XXXXXX"))
                .unwrap();
            assert_eq!(send(&server, patch).await.0, 404, "PATCH {id}");
            let delete = Request::delete(path.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap();
            assert_eq!(send(&server, delete).await.0, 404, "DELETE {id}");
        }
        assert_eq!(std::fs::read(outside.join("victim")).unwrap(), b"0123");
        assert!(outside.join("victim.json").exists());
    }

    /// Room for `left` more checks, then the disk is "full".
    struct Room(std::sync::atomic::AtomicU32);

    impl TusHooks for Room {
        fn max_size<'a>(&'a self, _req: &'a TusRequest) -> BoxFuture<'a, u64> {
            Box::pin(async { 0 })
        }
        fn on_upload_create<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>> {
            Box::pin(async { Ok(None) })
        }
        fn on_upload_finish<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<FinishPatch, StoreError>> {
            Box::pin(async { Ok(FinishPatch::default()) })
        }
        fn has_room(&self) -> BoxFuture<'_, bool> {
            let left = self.0.load(Ordering::SeqCst);
            if left > 0 {
                self.0.store(left - 1, Ordering::SeqCst);
            }
            Box::pin(async move { left > 0 })
        }
    }

    /// Hunt 2026-11-11 (SRVF-08): a PATCH asks for room before its first byte
    /// and every 8 MiB; once there is none it stops with 507, and what arrived
    /// stays for the client to resume onto.
    #[tokio::test]
    async fn a_body_stops_when_the_disk_has_no_room_left() {
        let dir = tempfile::tempdir().unwrap();
        let options = |_| ServerOptions {
            path: "/api/files".into(),
            respect_forwarded_headers: false,
            lock_drain_timeout: Duration::from_millis(100),
            lock_timeout: Duration::from_secs(5),
            disable_termination_for_finished_uploads: true,
            serve_finished_uploads: false,
        };
        let store = || Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let mib = 1024 * 1024;
        // Room for the first check only: 8 MiB arrive, then 507.
        let server = TusServer::new(store(), options(()), Arc::new(Room(std::sync::atomic::AtomicU32::new(1))));
        let path = upload(&server, 20 * mib, 0).await;
        let chunks: Vec<Result<Bytes, std::io::Error>> = (0..20).map(|_| Ok(Bytes::from(vec![b'x'; mib]))).collect();
        let patch = Request::patch(path.as_str())
            .header("tus-resumable", "1.0.0")
            .header("upload-offset", "0")
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from_stream(futures_util::stream::iter(chunks)))
            .unwrap();
        assert_eq!(send(&server, patch).await, (507, "Server is low on disk space; upload rejected.".into()));
        let head = server
            .handle(Request::head(path.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap())
            .await;
        assert_eq!(head.headers().get("upload-offset").unwrap().to_str().unwrap(), (8 * mib).to_string());
        // No room at all: not a byte.
        let server = TusServer::new(store(), options(()), Arc::new(Room(std::sync::atomic::AtomicU32::new(0))));
        let path = upload(&server, 10, 0).await;
        let patch = Request::patch(path.as_str())
            .header("tus-resumable", "1.0.0")
            .header("upload-offset", "0")
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from("0123456789"))
            .unwrap();
        assert_eq!(send(&server, patch).await.0, 507);
        let head = server
            .handle(Request::head(path.as_str()).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap())
            .await;
        assert_eq!(head.headers().get("upload-offset").unwrap(), "0");
    }

    /// Finishes are counted; the first one waits until the test lets it go.
    struct SlowFinish {
        calls: std::sync::atomic::AtomicU32,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    impl TusHooks for SlowFinish {
        fn max_size<'a>(&'a self, _req: &'a TusRequest) -> BoxFuture<'a, u64> {
            Box::pin(async { 0 })
        }
        fn on_upload_create<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>> {
            Box::pin(async { Ok(None) })
        }
        fn on_upload_finish<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<FinishPatch, StoreError>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                Ok(FinishPatch {
                    status_code: Some(200),
                    body: None,
                    headers: vec![("X-Media-Url".into(), format!("https://example.test/finish-{n}"))],
                    stored: None,
                })
            })
        }
    }

    /// Hunt 2026-11-11 round 2 (SRVF-N3): `onUploadFinish` runs after the
    /// upload's lock is released, so a second PATCH at the final offset (an
    /// empty body; a client retrying a final PATCH whose answer timed out while
    /// a large file was being stripped or encrypted) finished the same upload a
    /// second time: two rows with the file vault, a 500 otherwise. Finishing is
    /// single-shot now; the second request gets the first one's answer.
    #[tokio::test]
    async fn an_upload_is_finished_once_however_often_its_last_offset_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let hooks = Arc::new(SlowFinish {
            calls: std::sync::atomic::AtomicU32::new(0),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        let server = Arc::new(TusServer::new(
            Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0)),
            ServerOptions {
                path: "/api/files".into(),
                respect_forwarded_headers: false,
                lock_drain_timeout: Duration::from_millis(100),
                lock_timeout: Duration::from_secs(5),
                disable_termination_for_finished_uploads: true,
                serve_finished_uploads: false,
            },
            hooks.clone(),
        ));
        let path = upload(&server, 5, 0).await;
        let patch = |offset: &str, body: &'static str| {
            Request::patch(path.as_str())
                .header("tus-resumable", "1.0.0")
                .header("upload-offset", offset)
                .header("content-type", "application/offset+octet-stream")
                .body(Body::from(body))
                .unwrap()
        };
        let first = {
            let (server, req) = (server.clone(), patch("0", "12345"));
            tokio::spawn(async move { server.handle(req).await })
        };
        hooks.entered.notified().await;
        let second = {
            let (server, req) = (server.clone(), patch("5", ""));
            tokio::spawn(async move { server.handle(req).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        hooks.release.notify_one();
        let (first, second) = (first.await.unwrap(), second.await.unwrap());
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1, "the upload was finished twice");
        for res in [&first, &second] {
            assert_eq!(res.status().as_u16(), 200);
            assert_eq!(res.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        }
        // A late repeat gets the same answer as well.
        let third = server.handle(patch("5", "")).await;
        assert_eq!(third.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// The file store with the S3 store's slow end of a PATCH: when the whole
    /// body has arrived, the last part still has to go to the bucket.
    struct SlowStore {
        inner: super::super::file_store::FileStore,
        arrived: tokio::sync::Notify,
        go_on: tokio::sync::Notify,
    }

    impl DataStore for SlowStore {
        fn extensions(&self) -> &[&'static str] {
            self.inner.extensions()
        }
        fn create(&self, upload: Upload) -> BoxFuture<'_, Result<Upload, StoreError>> {
            self.inner.create(upload)
        }
        fn remove<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), StoreError>> {
            self.inner.remove(id)
        }
        fn write<'a>(&'a self, body: ByteStream, id: &'a str, offset: u64) -> BoxFuture<'a, Result<u64, StoreError>> {
            Box::pin(async move {
                let written = self.inner.write(body, id, offset).await;
                self.arrived.notify_one();
                self.go_on.notified().await;
                written
            })
        }
        fn get_upload<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Upload, StoreError>> {
            self.inner.get_upload(id)
        }
        fn declare_upload_length<'a>(&'a self, id: &'a str, length: u64) -> BoxFuture<'a, Result<(), StoreError>> {
            self.inner.declare_upload_length(id, length)
        }
        fn delete_expired(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
            self.inner.delete_expired()
        }
        fn get_expiration(&self) -> u64 {
            self.inner.get_expiration()
        }
    }

    /// A finish that takes the upload out of the store, as Modlight's does.
    struct Adopts {
        store: Arc<dyn DataStore>,
        calls: std::sync::atomic::AtomicU32,
        /// Held by a test that wants the finish to last.
        busy: tokio::sync::Mutex<()>,
        /// The first finish fails, and the upload is dropped as Modlight drops it.
        refuses: AtomicBool,
        /// What `still_holds` says.
        holds: AtomicBool,
    }

    impl TusHooks for Adopts {
        fn max_size<'a>(&'a self, _req: &'a TusRequest) -> BoxFuture<'a, u64> {
            Box::pin(async { 0 })
        }
        fn on_upload_create<'a>(
            &'a self,
            _req: &'a TusRequest,
            _upload: &'a Upload,
        ) -> BoxFuture<'a, Result<Option<Metadata>, StoreError>> {
            Box::pin(async { Ok(None) })
        }
        fn on_upload_finish<'a>(
            &'a self,
            _req: &'a TusRequest,
            upload: &'a Upload,
        ) -> BoxFuture<'a, Result<FinishPatch, StoreError>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                let _busy = self.busy.lock().await;
                self.store.remove(&upload.id).await?;
                if self.refuses.swap(false, Ordering::SeqCst) {
                    return Err(TusError::fixed(507, "Quota exceeded.").into());
                }
                Ok(FinishPatch {
                    status_code: Some(200),
                    body: None,
                    headers: vec![("X-Media-Url".into(), format!("https://example.test/finish-{n}"))],
                    stored: Some(StoredUpload { id: uuid::Uuid::nil(), owner_id: "alice".into() }),
                })
            })
        }
        fn still_holds<'a>(
            &'a self,
            _req: &'a TusRequest,
            _stored: &'a StoredUpload,
        ) -> BoxFuture<'a, Result<bool, StoreError>> {
            Box::pin(async { Ok(self.holds.load(Ordering::SeqCst)) })
        }
    }

    fn adopting(store: Arc<dyn DataStore>) -> (Arc<TusServer>, Arc<Adopts>) {
        let hooks = Arc::new(Adopts {
            store: store.clone(),
            calls: std::sync::atomic::AtomicU32::new(0),
            busy: tokio::sync::Mutex::new(()),
            refuses: AtomicBool::new(false),
            holds: AtomicBool::new(true),
        });
        let options = ServerOptions {
            path: "/api/files".into(),
            respect_forwarded_headers: false,
            lock_drain_timeout: Duration::from_millis(100),
            lock_timeout: Duration::from_secs(2),
            disable_termination_for_finished_uploads: true,
            serve_finished_uploads: false,
        };
        (Arc::new(TusServer::new(store, options, hooks.clone())), hooks)
    }

    fn head(path: &str) -> Request<Body> {
        Request::head(path).header("tus-resumable", "1.0.0").body(Body::empty()).unwrap()
    }

    fn patch(path: &str, offset: u64, body: &'static str) -> Request<Body> {
        Request::patch(path)
            .header("tus-resumable", "1.0.0")
            .header("upload-offset", offset.to_string())
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from(body))
            .unwrap()
    }

    /// Hyper dropped the request of a client that hung up, wherever it stood. A
    /// PATCH whose body had arrived and whose last part was still on its way to
    /// the bucket (a proxy's 100 seconds were over) took the upload's lock with
    /// it: every HEAD and PATCH after that waited 30 seconds for a 500, and the
    /// upload could not be resumed until the server was restarted. A PATCH is
    /// seen through now (`http::serve`), and a lock goes with its holder.
    #[tokio::test]
    async fn a_request_that_is_dropped_leaves_no_lock_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(SlowStore {
            inner: super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0),
            arrived: tokio::sync::Notify::new(),
            go_on: tokio::sync::Notify::new(),
        });
        let (server, hooks) = adopting(store.clone());
        let path = upload(&server, 10, 0).await;
        let sending = {
            let (server, req) = (server.clone(), patch(&path, 0, "12345"));
            tokio::spawn(async move { server.handle(req).await })
        };
        store.arrived.notified().await;
        sending.abort();
        assert!(sending.await.unwrap_err().is_cancelled());

        let res = server.handle(head(&path)).await;
        assert_eq!(res.status().as_u16(), 200, "the upload is locked for good");
        assert_eq!(res.headers().get("upload-offset").unwrap(), "5");
        // And it goes on from there to the end.
        store.go_on.notify_one();
        let res = server.handle(patch(&path, 5, "67890")).await;
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// The answer to the last PATCH is the one most likely to be lost: the file
    /// is stripped, encrypted and moved before it is sent, which takes a large
    /// one longer than a proxy (100 seconds at Cloudflare) or the desktop app
    /// (90) waits. The upload was gone from the store by then, so the client's
    /// question where it stood was answered 404, and it sent the whole file
    /// again: a second copy in the library, and a third where that took as long.
    #[tokio::test]
    async fn a_client_that_lost_the_last_answer_is_told_the_file_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (server, hooks) = adopting(store);
        let path = upload(&server, 5, 0).await;
        // Its answer never reaches the client.
        assert_eq!(server.handle(patch(&path, 0, "12345")).await.status().as_u16(), 200);

        let res = server.handle(head(&path)).await;
        assert_eq!(res.status().as_u16(), 200, "the client sends the whole file again");
        assert_eq!(res.headers().get("upload-offset").unwrap(), "5");
        assert_eq!(res.headers().get("upload-length").unwrap(), "5");
        // The panel's client is done here and reads the link from this answer.
        assert_eq!(res.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        // The desktop apps send an empty PATCH and read it from that one.
        let res = server.handle(patch(&path, 5, "")).await;
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers().get("upload-offset").unwrap(), "5");
        assert_eq!(res.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
        // From anywhere else it is still not where the upload stands.
        assert_eq!(server.handle(patch(&path, 0, "12345")).await.status().as_u16(), 409);
        // An upload nobody made is still unknown.
        let unknown = format!("/api/files/{}", "0".repeat(32));
        assert_eq!(server.handle(head(&unknown)).await.status().as_u16(), 404);
        assert_eq!(server.handle(patch(&unknown, 5, "")).await.status().as_u16(), 404);
    }

    /// The panel's client asks once more where the upload stands when a proxy
    /// has given up on the last PATCH, finds it complete and calls that a
    /// success: with no link to copy, and before the file is in the library.
    /// The question is answered when the finish is over.
    #[tokio::test]
    async fn a_question_during_the_finish_is_answered_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (server, hooks) = adopting(store);
        let path = upload(&server, 5, 0).await;
        let busy = hooks.busy.lock().await;
        let request = |req: Request<Body>| {
            let server = server.clone();
            tokio::spawn(async move { server.handle(req).await })
        };
        let last = request(patch(&path, 0, "12345"));
        while hooks.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let asked = request(head(&path));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!asked.is_finished(), "answered while the file was not stored yet");
        drop(busy);
        let res = asked.await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers().get("upload-offset").unwrap(), "5");
        assert_eq!(res.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        assert_eq!(last.await.unwrap().status().as_u16(), 200);
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// The browser's client remembers an upload by the file's name, size and date
    /// until it hears of its end. A file whose last answer was lost, deleted from
    /// the library and picked again was "uploaded" at once, and not stored; and
    /// whoever signed in next in that browser was given the link of the one before.
    #[tokio::test]
    async fn an_old_answer_is_not_given_for_a_file_that_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (server, hooks) = adopting(store);
        let path = upload(&server, 5, 0).await;
        assert_eq!(server.handle(patch(&path, 0, "12345")).await.status().as_u16(), 200);
        assert_eq!(server.handle(head(&path)).await.status().as_u16(), 200);
        hooks.holds.store(false, Ordering::SeqCst);
        for request in [head(&path), patch(&path, 5, "")] {
            let res = server.handle(request).await;
            assert_eq!(res.status().as_u16(), 404, "the client does not send the file");
            assert!(res.headers().get("x-media-url").is_none());
        }
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// The server stopped when every byte had arrived and nothing was stored yet.
    /// The browser's client asks where the upload stands, hears "complete", calls
    /// that a success and never asks again: the file was in no library, and gone a
    /// day later. The desktop app ends such an upload itself.
    #[tokio::test]
    async fn an_upload_nobody_finished_is_finished_when_the_browser_asks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (server, hooks) = adopting(store.clone());
        let path = upload(&server, 5, 0).await;
        let id = path.rsplit('/').next().unwrap();
        let bytes: ByteStream = Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"12345"))]));
        assert_eq!(store.write(bytes, id, 0).await.unwrap(), 5);

        let mut app = head(&path);
        app.headers_mut().insert("authorization", HeaderValue::from_static("Bearer token"));
        let res = server.handle(app).await;
        assert_eq!((res.status().as_u16(), res.headers()["upload-offset"].to_str().unwrap()), (200, "5"));
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 0);

        let res = server.handle(head(&path)).await;
        assert_eq!((res.status().as_u16(), res.headers()["upload-offset"].to_str().unwrap()), (200, "5"));
        assert_eq!(res.headers()["x-media-url"], "https://example.test/finish-1");
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// A finish that takes longer than a question waits was answered "complete",
    /// without a link: a success, to the browser's client. For a file encrypted in
    /// the browser that was the end of its key. "Locked" makes it ask again.
    #[tokio::test]
    async fn a_question_that_waited_long_enough_is_to_be_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (mut server, hooks) = adopting(store);
        Arc::get_mut(&mut server).unwrap().finish_patience = Duration::from_millis(50);
        let path = upload(&server, 5, 0).await;
        let busy = hooks.busy.lock().await;
        let last = {
            let (server, req) = (server.clone(), patch(&path, 0, "12345"));
            tokio::spawn(async move { server.handle(req).await })
        };
        while hooks.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(server.handle(head(&path)).await.status().as_u16(), 423);
        drop(busy);
        assert_eq!(last.await.unwrap().status().as_u16(), 200);
        let res = server.handle(head(&path)).await;
        assert_eq!(res.headers()["x-media-url"], "https://example.test/finish-1");
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    /// A finish that fails drops the upload. The request that waited for it went on
    /// with what it had read before, and in a bucket that became a file without
    /// bytes in the library.
    #[tokio::test]
    async fn an_upload_that_was_dropped_is_not_finished_from_memory() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 0));
        let (server, hooks) = adopting(store);
        hooks.refuses.store(true, Ordering::SeqCst);
        let path = upload(&server, 5, 0).await;
        let busy = hooks.busy.lock().await;
        let request = |req: Request<Body>| {
            let server = server.clone();
            tokio::spawn(async move { server.handle(req).await })
        };
        let first = request(patch(&path, 0, "12345"));
        while hooks.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let second = request(patch(&path, 5, ""));
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(busy);
        assert_eq!(first.await.unwrap().status().as_u16(), 507);
        let second = second.await.unwrap().status().as_u16();
        assert!(matches!(second, 404 | 410), "{second}");
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1, "finished an upload that is gone");
    }

    /// The answers are kept for a day, and no more of them than have room.
    #[test]
    fn the_oldest_answers_are_forgotten_first() {
        let finishes = Finishes::default();
        for n in 0..FINISHES_KEPT + 5 {
            finishes.slot(&n.to_string());
        }
        assert!(finishes.known("4").is_none());
        assert!(finishes.known("5").is_some());
        let slot = finishes.slot("5");
        assert!(Arc::ptr_eq(&slot, &finishes.known("5").unwrap()), "one slot per upload");
        let kept = finishes.0.lock().unwrap();
        assert_eq!((kept.slots.len(), kept.order.len()), (FINISHES_KEPT, FINISHES_KEPT));
    }

    /// An empty file is finished as it is created. The library then asked its
    /// store about the upload once more, for `Upload-Expires`, and answered 404
    /// although the file was stored: the desktop app reported a refusal. The
    /// panel's client needs the address of the upload beside the links.
    #[tokio::test]
    async fn an_empty_file_is_answered_with_its_link() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(super::super::file_store::FileStore::new(dir.path().to_str().unwrap(), 60_000));
        let (server, hooks) = adopting(store);
        let create = Request::post("/api/files")
            .header("host", "127.0.0.1")
            .header("tus-resumable", "1.0.0")
            .header("upload-length", "0")
            .body(Body::empty())
            .unwrap();
        let res = server.handle(create).await;
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers().get("x-media-url").unwrap(), "https://example.test/finish-1");
        let location = res.headers().get("location").expect("tus-js-client asks for one").to_str().unwrap();
        assert!(location.contains("/api/files/"), "{location}");
        assert!(res.headers().get("upload-expires").is_none());
        assert_eq!(hooks.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn content_types_for_get() {
        let mut m = Metadata::new();
        m.insert("filetype".into(), Some("image/png".into()));
        m.insert("filename".into(), Some("a\"b.png".into()));
        assert_eq!(filter_content_type(Some(&m)), ("image/png".into(), "inline; filename=\"a\\\"b.png\"".into()));
        let mut m = Metadata::new();
        m.insert("filetype".into(), Some("text/html".into()));
        assert_eq!(filter_content_type(Some(&m)).1, "attachment");
        assert_eq!(filter_content_type(None), ("application/octet-stream".into(), "attachment".into()));
    }
}
