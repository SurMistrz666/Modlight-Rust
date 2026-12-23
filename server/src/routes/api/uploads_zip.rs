//! Not upstream: `GET /api/uploads/zip`, the caller's own files as one ZIP.
//! Upstream's panel downloads a selection file by file, which browsers ask about,
//! or stop after the first; and there was no way to get a whole folder, or
//! everything, short of making it public.
//!
//! | Query | What is in the archive |
//! |---|---|
//! | `ids=a,b,c` | those files, side by side, in that order |
//! | `folder={id}` | the files of the folder, those of the folders in it in directories |
//! | `folder=root` | the files in no folder |
//! | nothing | the whole library, its folders as directories |
//!
//! An id may also be its 16 bytes in base64url: 22 characters, so a page of the
//! library (120 files) fits an address any proxy takes.
//!
//! Who may: whoever may download each file as its owner (`viewer_relation`), so a
//! session or a token that reads, and never anything but the caller's own rows, an
//! administrator included. Nothing is counted as a view. With the file vault the
//! files have to be unlocked, as everywhere.
//!
//! A file whose bytes the server does not have (a row that outlived them) does not
//! cost the rest: the archive says which in a text file of its own. Whatever else
//! goes wrong half way cuts the connection, so nobody takes a part for the whole: a
//! storage that does not answer is not one without the file.
//!
//! `HEAD` says whether there is an archive to have, for the price of a few queries: the
//! panel and the app ask before they start a download.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, TryStreamExt};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::mpsc::Sender;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::api_caller::resolve_api_owner;
use crate::api_json::{PRIVATE_NO_STORE, json_private};
use crate::api_token::TokenCapability;
use crate::archiver::{ZipWriter, stored_length};
use crate::auth_helpers::Sessions;
use crate::data::folders::descendant_folder_ids;
use crate::db::types::JsDate;
use crate::error::AppResult;
use crate::http::cookies::encode_uri_component;
use crate::i18n::request::request_locale;
use crate::media::mime::gets_smaller;
use crate::media::serve::put_headers;
use crate::routes::api::uploads::MAX_IDS;
use crate::state::AppState;
use crate::storage::{ByteStream, StorageDriver, is_not_found};
use crate::upload::folder_target::{FolderTarget, FolderTargetError, resolve_folder_target};
use crate::vault::access::{Access, access_with};
use crate::vault::cipher::{CipherHeader, decrypt_stream};
use crate::vault::view::object_cipher;

/// Up to so many files are measured before the answer begins: then its length is
/// known, and what is missing is too. More of them would keep a bucket busy for long.
const MEASURED_FILES: usize = 500;
const MEASURED_AT_ONCE: usize = 16;

/// Smaller files are stored whatever they are: not worth losing the length for.
const WORTH_DEFLATING: i64 = 1024 * 1024;
const ZLIB_LEVEL: u32 = 6;

/// Archives one account may ask for, and the window they are counted over.
const LIMIT: u32 = 60;
const WINDOW_MS: i64 = 60_000;
/// And have in the making at once: each holds the list of its files as long as it takes.
const AT_ONCE: usize = 6;

/// What one name in the archive may take: most file systems have no room for more, and
/// `unzip` stops at such a file.
const NAME_BYTES: usize = 255;
/// What follows the last dot of a name is an ending up to this length.
const ENDING_BYTES: usize = 32;
/// The longest number a name may get: " (4294967295)".
const NUMBER_BYTES: usize = 13;
/// The longest path of a directory. A Mac takes 1024 bytes for the whole path of a file, the
/// place where the archive is unpacked included.
const DIRECTORY_BYTES: usize = 700;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/uploads/zip", get(zip))
}

fn message(status: StatusCode, text: &str) -> Response {
    json_private(status, &json!({ "message": text }))
}

/// One archive in the making; dropped when it is done.
struct Slot(String);

static MAKING: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

impl Slot {
    fn take(owner_id: &str) -> Option<Slot> {
        let mut making = MAKING.lock().unwrap_or_else(|e| e.into_inner());
        let count = making.entry(owner_id.to_string()).or_default();
        if *count >= AT_ONCE {
            return None;
        }
        *count += 1;
        Some(Slot(owner_id.to_string()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut making = MAKING.lock().unwrap_or_else(|e| e.into_inner());
        if let Entry::Occupied(mut count) = making.entry(std::mem::take(&mut self.0)) {
            *count.get_mut() -= 1;
            if *count.get() == 0 {
                count.remove();
            }
        }
    }
}

/// What the archive needs of a row. A library may have a hundred thousand.
#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    folder_id: Option<Uuid>,
    filename: String,
    code: String,
    ext: String,
    mime_type: String,
    size: i64,
    storage_key: String,
    encryption: Option<String>,
    created_at: JsDate,
}

/// Which of the caller's files: a condition, and the ids it is about (`$2`).
struct Wanted {
    place: &'static str,
    order: &'static str,
    ids: Option<Vec<Uuid>>,
}

impl Wanted {
    const NEWEST_FIRST: &'static str = r#""created_at" desc, "id""#;

    fn files(ids: Vec<Uuid>) -> Wanted {
        Wanted { place: r#""id" = any($2::uuid[])"#, order: r#"array_position($2::uuid[], "id")"#, ids: Some(ids) }
    }

    fn within(folders: Vec<Uuid>) -> Wanted {
        Wanted { place: r#""folder_id" = any($2::uuid[])"#, order: Wanted::NEWEST_FIRST, ids: Some(folders) }
    }

    fn unsorted() -> Wanted {
        Wanted { place: r#""folder_id" is null"#, order: Wanted::NEWEST_FIRST, ids: None }
    }

    fn all() -> Wanted {
        Wanted { place: "true", order: Wanted::NEWEST_FIRST, ids: None }
    }

    async fn rows(&self, db: &PgPool, owner_id: &str) -> sqlx::Result<Vec<Row>> {
        let sql = format!(
            r#"select "id", "folder_id", "filename", "code", "ext", "mime_type", "size", "storage_key", "encryption",
                      "created_at"
               from "uploads" where "owner_id" = $1 and "deleted_at" is null and {} order by {}"#,
            self.place, self.order
        );
        let query = sqlx::query_as(&sql).bind(owner_id);
        match &self.ids {
            Some(ids) => query.bind(ids).fetch_all(db).await,
            None => query.fetch_all(db).await,
        }
    }

    /// Whether one of them is encrypted; None when there are none.
    async fn any_encrypted(&self, db: &PgPool, owner_id: &str) -> sqlx::Result<Option<bool>> {
        let sql = format!(
            r#"select coalesce("encryption", '') <> '' as "encrypted"
               from "uploads" where "owner_id" = $1 and "deleted_at" is null and {} order by "encrypted" desc limit 1"#,
            self.place
        );
        let query = sqlx::query_scalar(&sql).bind(owner_id);
        match &self.ids {
            Some(ids) => query.bind(ids).fetch_optional(db).await,
            None => query.fetch_optional(db).await,
        }
    }
}

/// One file of the archive.
struct Packed {
    path: String,
    date: DateTime<Utc>,
    stored: bool,
    id: Uuid,
    /// As the row has it.
    size: i64,
    storage_key: String,
    encryption: Option<String>,
    /// What there is of it, once somebody has looked.
    measured: Option<u64>,
}

impl Packed {
    fn cipher_header(&self) -> Option<&str> {
        self.encryption.as_deref().filter(|header| !header.is_empty())
    }
}

async fn zip(State(state): State<AppState>, Sessions(session): Sessions, req: Request) -> AppResult<Response> {
    let (parts, _) = req.into_parts();
    let headers = &parts.headers;
    let (owner, _) = resolve_api_owner(&state, &session, headers, TokenCapability::Read)
        .await?
        .or_respond(Some(PRIVATE_NO_STORE))?;
    let gate = crate::password::check_rate_limit(&format!("uploads-zip:{}", owner.id), LIMIT, WINDOW_MS);
    let Some(slot) = gate.allowed.then(|| Slot::take(&owner.id)).flatten() else {
        return Ok(message(StatusCode::TOO_MANY_REQUESTS, "Too many archives. Try again shortly."));
    };

    let query: HashMap<String, String> =
        form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned().collect();
    let tag = owner.user_code.clone().unwrap_or_default();
    let day = Utc::now().format("%Y-%m-%d");
    let (wanted, folders, name) = if let Some(ids) = query.get("ids") {
        let Some(ids) = ids.split(',').filter(|id| !id.is_empty()).map(parse_id).collect::<Option<Vec<Uuid>>>() else {
            return Ok(message(StatusCode::BAD_REQUEST, "`ids` must be the ids of files."));
        };
        if ids.is_empty() || ids.len() > MAX_IDS {
            return Ok(message(StatusCode::BAD_REQUEST, &format!("Give 1 to {MAX_IDS} ids.")));
        }
        (Wanted::files(ids), HashMap::new(), format!("modlight-{day}"))
    } else {
        match resolve_folder_target(&state.db, &owner.id, query.get("folder").map(String::as_str)).await {
            Ok(FolderTarget::Default) => {
                (Wanted::all(), folder_paths(&state.db, &owner.id, None).await?, format!("modlight-{tag}-{day}"))
            }
            Ok(FolderTarget::Root) => (Wanted::unsorted(), HashMap::new(), format!("modlight-{tag}-{day}")),
            Ok(FolderTarget::Folder(id)) => {
                let folders = folder_paths(&state.db, &owner.id, Some(id)).await?;
                let name: String = sqlx::query_scalar(r#"select "name" from "folders" where "id" = $1"#)
                    .bind(id)
                    .fetch_one(&state.db)
                    .await?;
                (Wanted::within(folders.keys().copied().collect()), folders, name)
            }
            Err(FolderTargetError::Access(_)) => return Ok(message(StatusCode::NOT_FOUND, "Folder not found.")),
            Err(FolderTargetError::Db(e)) => return Err(e.into()),
        }
    };
    // Asked whether there is an archive to have: nothing is listed or opened for that.
    let head = parts.method == Method::HEAD;
    let rows = if head { Vec::new() } else { wanted.rows(&state.db, &owner.id).await? };
    let encrypted = if head {
        wanted.any_encrypted(&state.db, &owner.id).await?
    } else {
        (!rows.is_empty()).then(|| rows.iter().any(|row| row.encryption.as_deref().is_some_and(|h| !h.is_empty())))
    };
    let Some(encrypted) = encrypted else {
        return Ok(message(StatusCode::NOT_FOUND, "No files."));
    };
    // The rule of `vault::access::open_files`. The key of each file is opened when its turn
    // comes.
    let vault = crate::vault::store::load(&state.db, &owner.id).await?;
    let access = access_with(&state, headers, vault.as_ref()).await?;
    if access.is_locked() || (encrypted && access.secret().is_none()) {
        return Ok(crate::vault::gate::locked_json(&tag));
    }

    let answer = |length: Option<u64>, body: Body| {
        let mut res = Response::new(body);
        put_headers(
            &mut res,
            [
                ("Content-Type", "application/zip".to_string()),
                ("Content-Disposition", attachment(&name)),
                ("Cache-Control", PRIVATE_NO_STORE.to_string()),
            ],
        );
        if let Some(length) = length {
            res.headers_mut().insert(header::CONTENT_LENGTH, length.into());
        }
        res
    };
    if head {
        // Of no known length: an empty body would say `Content-Length: 0`.
        return Ok(answer(None, Body::from_stream(futures_util::stream::empty::<std::io::Result<Bytes>>())));
    }

    let driver = state.storage.get()?;
    let mut names = Names::for_folders(&folders);
    let mut files: Vec<Packed> = rows
        .into_iter()
        .map(|row| Packed {
            path: names.file(row.folder_id.and_then(|id| folders.get(&id)), &row.filename, &row.code),
            date: row.created_at.0,
            stored: row.size < WORTH_DEFLATING || !gets_smaller(Some(&row.mime_type), Some(&row.ext)),
            id: row.id,
            size: row.size,
            storage_key: row.storage_key,
            encryption: row.encryption,
            measured: None,
        })
        .collect();
    let mut missing = Missing::new(&state, headers, &mut names);
    drop(names);
    let reader = Arc::new(Reader { db: state.db.clone(), driver, access, owner_id: owner.id });
    let measured = files.len() <= MEASURED_FILES;
    if measured {
        files = measure(&reader, files).await?;
        files.retain(|file| {
            if file.measured.is_none() {
                missing.paths.push(file.path.clone());
            }
            file.measured.is_some()
        });
        if files.is_empty() {
            return Ok(message(StatusCode::NOT_FOUND, "The server has no data for these files."));
        }
    }
    let length = (measured && files.iter().all(|f| f.stored)).then(|| {
        let note = missing.text();
        let note = note.as_ref().map(|text| (missing.name.as_str(), text.len() as u64));
        stored_length(files.iter().map(|f| (f.path.as_str(), f.measured.unwrap_or(0))).chain(note))
    });

    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(4);
    tokio::spawn(async move {
        let _slot = slot;
        if let Err(err) = pack(&reader, files, missing, &tx).await {
            // Nobody to tell when it was the client that went away.
            if tx.send(Err(std::io::Error::other(err.to_string()))).await.is_ok() {
                tracing::error!("[uploads-zip] archive of {} cut: {err:#}", reader.owner_id);
            }
        }
    });
    let body = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
    Ok(answer(length, Body::from_stream(body)))
}

/// Reads the files of one account, as one request may.
struct Reader {
    db: PgPool,
    driver: Arc<dyn StorageDriver>,
    access: Access,
    owner_id: String,
}

impl Reader {
    async fn read(&self, file: &Packed) -> anyhow::Result<ByteStream> {
        let sealed = self.driver.read_stream(&file.storage_key, None).await?;
        let Some(header) = file.cipher_header() else {
            return Ok(sealed);
        };
        let Some(secret) = self.access.secret() else {
            anyhow::bail!("{} was encrypted while the archive was made", file.storage_key);
        };
        Ok(decrypt_stream(Arc::new(object_cipher(secret, &file.storage_key, header)?), sealed))
    }

    /// Its content; None when the server does not have it.
    async fn open(&self, file: &mut Packed) -> anyhow::Result<Option<ByteStream>> {
        loop {
            match self.read(file).await {
                Ok(stream) => return Ok(Some(stream)),
                Err(err) if !is_not_found(&err) => return Err(err),
                Err(_) if self.follow(file).await? => {}
                Err(_) => return Ok(None),
            }
        }
    }

    /// Switching the encryption on or off gives every file another object, newest first, as
    /// they are packed: one that is not at its key may be at the next. False when it did
    /// not move.
    async fn follow(&self, file: &mut Packed) -> anyhow::Result<bool> {
        let now: Option<(String, Option<String>, i64)> = sqlx::query_as(
            r#"select "storage_key", "encryption", "size" from "uploads"
               where "id" = $1 and "owner_id" = $2 and "storage_key" <> $3"#,
        )
        .bind(file.id)
        .bind(&self.owner_id)
        .bind(&file.storage_key)
        .fetch_optional(&self.db)
        .await?;
        let Some((storage_key, encryption, size)) = now else {
            return Ok(false);
        };
        // Converted: it has another ending now, and its path here has the old one.
        anyhow::ensure!(size == file.size, "{} was converted while the archive was made", file.storage_key);
        (file.storage_key, file.encryption) = (storage_key, encryption);
        Ok(true)
    }

    /// How large it is; nothing when the server does not have it.
    async fn measure(&self, file: &mut Packed) -> anyhow::Result<()> {
        for _ in 0..3 {
            if let Some(stat) = self.driver.stat(&file.storage_key).await? {
                file.measured = Some(match file.cipher_header() {
                    Some(header) => CipherHeader::parse(header)?.plain_size,
                    None => stat.size,
                });
                return Ok(());
            }
            // `stat` says "none" whatever went wrong. Opening it says what.
            if self.open(file).await?.is_none() {
                return Ok(());
            }
        }
        anyhow::bail!("the storage does not say how large {} is", file.storage_key)
    }
}

async fn measure(reader: &Arc<Reader>, files: Vec<Packed>) -> anyhow::Result<Vec<Packed>> {
    let mut asked = Vec::with_capacity(files.len());
    for mut file in files {
        let reader = reader.clone();
        asked.push(async move { reader.measure(&mut file).await.map(|()| file) });
    }
    futures_util::stream::iter(asked).buffered(MEASURED_AT_ONCE).try_collect().await
}

/// The files, and what is missing. Files are read one after the other.
async fn pack(
    reader: &Reader,
    files: Vec<Packed>,
    mut missing: Missing,
    tx: &Sender<std::io::Result<Bytes>>,
) -> anyhow::Result<()> {
    let send = |bytes: Bytes| async move {
        if bytes.is_empty() {
            return Ok(());
        }
        tx.send(Ok(bytes)).await.map_err(|_| anyhow::anyhow!("client went away"))
    };
    let mut zip = ZipWriter::new(ZLIB_LEVEL);
    for mut file in files {
        let Some(mut stream) = reader.open(&mut file).await? else {
            anyhow::ensure!(file.measured.is_none(), "{} went away while the archive was made", file.storage_key);
            missing.paths.push(file.path);
            continue;
        };
        let size = file.measured.unwrap_or(file.size.max(0) as u64);
        send(zip.begin_file(&file.path, file.date, file.stored, size)).await?;
        let mut read = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            read += chunk.len() as u64;
            send(zip.write(&chunk)?).await?;
        }
        if file.measured.is_some_and(|size| size != read) {
            anyhow::bail!("{} changed while it was read", file.storage_key);
        }
        send(zip.end_entry()?).await?;
    }
    if let Some(text) = missing.text() {
        send(zip.begin_file(&missing.name, Utc::now(), true, text.len() as u64)).await?;
        send(zip.write(text.as_bytes())?).await?;
        send(zip.end_entry()?).await?;
    }
    send(zip.finish()).await
}

/// The files the server has no bytes of, and how the archive says so.
struct Missing {
    name: String,
    intro: String,
    paths: Vec<String>,
}

impl Missing {
    fn new(state: &AppState, headers: &HeaderMap, names: &mut Names) -> Missing {
        let locale = request_locale(headers);
        let t = |key: &str| state.messages.t(locale, "library", key, &[]);
        Missing { name: names.file(None, &t("zipMissingFile"), ""), intro: t("zipMissing"), paths: Vec::new() }
    }

    fn text(&self) -> Option<String> {
        (!self.paths.is_empty()).then(|| format!("{}\r\n\r\n{}\r\n", self.intro, self.paths.join("\r\n")))
    }
}

/// An id as text, or its bytes in base64url.
fn parse_id(id: &str) -> Option<Uuid> {
    match id.len() {
        36 => Uuid::try_parse(id).ok(),
        22 => BASE64_URL_SAFE_NO_PAD.decode(id).ok().and_then(|bytes| Uuid::from_slice(&bytes).ok()),
        _ => None,
    }
}

/// The directory of every folder: of all, or of `top` (whose own files lie at the top)
/// and those beneath it.
async fn folder_paths(db: &PgPool, owner_id: &str, top: Option<Uuid>) -> sqlx::Result<HashMap<Uuid, String>> {
    let mut rows: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        r#"select "id", "parent_id", "name" from "folders" where "owner_id" = $1 order by "created_at", "id""#,
    )
    .bind(owner_id)
    .fetch_all(db)
    .await?;
    if let Some(top) = top {
        let beneath: HashSet<String> =
            descendant_folder_ids(db, owner_id, &top.to_string()).await?.into_iter().collect();
        rows.retain(|(id, ..)| beneath.contains(&id.to_string()));
    }
    Ok(directories(&rows, top))
}

/// `rows`: id, parent, name.
fn directories(rows: &[(Uuid, Option<Uuid>, String)], top: Option<Uuid>) -> HashMap<Uuid, String> {
    let known: HashSet<Uuid> = rows.iter().map(|(id, ..)| *id).collect();
    // One whose parent is not there lies at the top.
    let mut beneath: HashMap<Option<Uuid>, Vec<(Uuid, &str)>> = HashMap::new();
    for (id, parent, name) in rows {
        beneath.entry(parent.filter(|p| known.contains(p))).or_default().push((*id, name));
    }
    let mut names = Names::default();
    let mut paths: HashMap<Uuid, String> = HashMap::new();
    paths.extend(top.map(|top| (top, String::new())));
    // From the top down. Folders that hang on each other are never come to.
    let mut next = vec![(top, String::new())];
    while let Some((parent, within)) = next.pop() {
        for (id, name) in beneath.remove(&parent).unwrap_or_default() {
            let mut path = names.take(&within, name, "folder", false);
            if path.len() > DIRECTORY_BYTES {
                // Too deep to be unpacked anywhere: it lies at the top.
                path = names.take("", name, "folder", false);
            }
            next.push((Some(id), path.clone()));
            paths.insert(id, path);
        }
    }
    paths
}

/// The paths of an archive, each once.
#[derive(Default)]
pub(crate) struct Names {
    taken: HashSet<String>,
    /// The next number, by the path it goes into. (Tried from the start for every file, ten
    /// thousand of one name took minutes.)
    next: HashMap<String, u32>,
}

/// What a Mac takes for one name, and Windows nearly: `A.png` and `a.png`, and `Straße` and
/// `STRASSE` too.
fn one_name(path: &str) -> String {
    path.to_uppercase().to_lowercase().nfc().collect()
}

impl Names {
    fn for_folders(folders: &HashMap<Uuid, String>) -> Names {
        Names { taken: folders.values().map(|path| one_name(path)).collect(), next: HashMap::new() }
    }

    pub(crate) fn file(&mut self, folder: Option<&String>, filename: &str, code: &str) -> String {
        self.take(folder.map_or("", String::as_str), filename, code, true)
    }

    /// `within/name`, or `name (2)`, `name (3)` when that is taken.
    fn take(&mut self, within: &str, name: &str, otherwise: &str, is_file: bool) -> String {
        let name = safe_name(name).or_else(|| safe_name(otherwise)).unwrap_or_else(|| "file".to_string());
        let (stem, ending) = match name.rfind('.') {
            Some(dot) if is_file && dot > 0 && name.len() - dot <= ENDING_BYTES => name.split_at(dot),
            _ => (name.as_str(), ""),
        };
        let within = if within.is_empty() { String::new() } else { format!("{within}/") };
        let room = NAME_BYTES - ending.len();
        let path = format!("{within}{}{ending}", shortened(stem, room));
        if self.taken.insert(one_name(&path)) {
            return path;
        }
        let stem = shortened(stem, room - NUMBER_BYTES);
        let n = self.next.entry(one_name(&format!("{within}{stem}{ending}"))).or_insert(2);
        loop {
            let path = format!("{within}{stem} ({n}){ending}");
            *n += 1;
            if self.taken.insert(one_name(&path)) {
                return path;
            }
        }
    }
}

/// The beginning of `stem` that takes at most `bytes`.
fn shortened(stem: &str, bytes: usize) -> &str {
    if stem.len() <= bytes {
        return stem;
    }
    let end = (0..=bytes).rev().find(|&at| stem.is_char_boundary(at)).unwrap_or(0);
    let cut = &stem[..end];
    let tidy = cut.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if tidy.is_empty() { cut } else { tidy }
}

/// A name every system can unpack: Windows refuses some characters, dots or spaces at the
/// end, and the names of its devices whatever ending they have. None when nothing is left of
/// it (`..` among them).
fn safe_name(name: &str) -> Option<String> {
    let name: String = name
        .nfc()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let mut name = name.trim_start().trim_end_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    let device = name.split('.').next().unwrap_or_default().trim_end().len();
    if is_device(&name[..device]) {
        name.insert(device, '_');
    }
    (!name.is_empty()).then_some(name)
}

fn is_device(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    match name.strip_prefix("com").or_else(|| name.strip_prefix("lpt")) {
        Some(port) => matches!(port.as_bytes(), [b'1'..=b'9']),
        None => matches!(name.as_str(), "con" | "prn" | "aux" | "nul"),
    }
}

fn attachment(name: &str) -> String {
    let name = safe_name(name).unwrap_or_else(|| "modlight".to_string());
    format!("attachment; filename*=UTF-8''{}", encode_uri_component(&format!("{name}.zip")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_path_is_safe_and_there_once() {
        let mut names = Names::default();
        let docs = "Docs".to_string();
        assert_eq!(names.file(None, "a.png", "c1"), "a.png");
        assert_eq!(names.file(None, "A.PNG", "c2"), "A (2).PNG");
        assert_eq!(names.file(Some(&docs), "a.png", "c3"), "Docs/a.png");
        assert_eq!(names.file(Some(&docs), "a.png", "c4"), "Docs/a (2).png");
        assert_eq!(names.file(None, "archive.tar.gz", "c"), "archive.tar.gz");
        assert_eq!(names.file(None, "archive.tar.gz", "c"), "archive.tar (2).gz");
        assert_eq!(names.file(None, ".env", "c"), ".env");
        assert_eq!(names.file(None, ".env", "c"), ".env (2)");
        assert_eq!(names.file(None, "../../etc/passwd", "c"), ".._.._etc_passwd");
        assert_eq!(names.file(None, "..", "c5"), "c5");
        assert_eq!(names.file(None, "Shot 23:09?.png ", "c"), "Shot 23_09_.png");
        assert_eq!(names.file(None, "", ""), "file");
        // A name that was given as it is, and one that got its number.
        assert_eq!(names.file(None, "a (3).png", "c"), "a (3).png");
        assert_eq!(names.file(None, "a.png", "c"), "a (4).png");
        assert_eq!(names.file(None, "a (3).png", "c"), "a (3) (2).png");
        // What a Mac takes for one file: it kept the second and lost the first.
        for (one, other) in [("ż.png", "z\u{307}.png"), ("Straße.png", "STRASSE.png"), ("Σς.png", "σσ.png")] {
            let mut names = Names::default();
            names.file(None, one, "c");
            assert!(names.file(None, other, "c").ends_with(" (2).png"), "{one} {other}");
        }
        // Windows has no files of these names.
        assert_eq!(names.file(None, "con.png", "c"), "con_.png");
        assert_eq!(names.file(None, "LPT1", "c"), "LPT1_");
        assert_eq!(names.file(None, "console.png", "c"), "console.png");
        // Seeded with the folders: a file is not one of them.
        let mut names = Names::for_folders(&HashMap::from([(Uuid::nil(), "Docs".to_string())]));
        assert_eq!(names.file(None, "docs", "c"), "docs (2)");
    }

    /// Rows hold 512 characters, file systems 255 bytes: `unzip` stopped at such a file.
    #[test]
    fn long_names_are_shortened() {
        let mut names = Names::default();
        let long = format!("{}.png", "ż".repeat(300));
        let first = names.file(None, &long, "c");
        assert_eq!(first, format!("{}.png", "ż".repeat(125)));
        let second = names.file(None, &long, "c");
        assert_eq!(second, format!("{} (2).png", "ż".repeat(119)));
        let within = "Docs".to_string();
        assert_eq!(names.file(Some(&within), &long, "c"), format!("Docs/{first}"));
        // No ending is that long; a dot or a space is no end of a name.
        assert_eq!(names.file(None, &format!("a.{}", "b".repeat(300)), "c").len(), 255);
        assert_eq!(names.file(None, &format!("{}. {}", "d".repeat(253), "e".repeat(40)), "c"), "d".repeat(253));
        assert_eq!(names.take("", &"f".repeat(300), "folder", false).len(), 255);
        assert_eq!(names.file(None, &format!("{}x", ".".repeat(300)), "c").len(), 255);
    }

    /// Every paste without a title is a `paste.txt`. Counted from the start for each, these
    /// took a minute and a half, on a thread that other requests wait for.
    #[test]
    fn many_files_of_one_name_take_no_time() {
        let started = crate::test_clock::worked();
        let mut names = Names::default();
        let paths: HashSet<String> = (0..30_000).map(|_| names.file(None, "paste.txt", "c")).collect();
        assert_eq!(paths.len(), 30_000);
        assert!(paths.contains("paste (30000).txt"));
        // The same but for the letters that make room for a number.
        let mut names = Names::default();
        let long = |n: u32| format!("{}{n:05}.png", "n".repeat(246));
        let paths: HashSet<String> = (0..20_000).map(|n| names.file(None, &long(n / 2), "c")).collect();
        assert_eq!(paths.len(), 20_000);
        let folders: Vec<_> = (1..=5_000u128)
            .map(|n| (Uuid::from_u128(n), (n > 1).then(|| Uuid::from_u128(n / 2)), "f".to_string()))
            .collect();
        assert_eq!(directories(&folders, None).len(), 5_000);
        let took = crate::test_clock::worked() - started;
        assert!(took.as_secs() < 20, "{took:?}");
    }

    /// A folder can be moved ever deeper. Past 64 KB of path the archive could not be read,
    /// past 1 KB not unpacked.
    #[test]
    fn folders_too_deep_to_be_unpacked_lie_at_the_top() {
        let chain: Vec<_> = (1..=400u128)
            .map(|n| (Uuid::from_u128(n), (n > 1).then(|| Uuid::from_u128(n - 1)), format!("{n} {}", "d".repeat(200))))
            .collect();
        let paths = directories(&chain, None);
        assert_eq!(paths.values().collect::<HashSet<_>>().len(), 400);
        assert!(paths.values().all(|path| path.len() <= DIRECTORY_BYTES));
        assert_eq!(paths[&Uuid::from_u128(3)].matches('/').count(), 2);
        assert_eq!(paths[&Uuid::from_u128(4)].matches('/').count(), 0);
        assert!(paths[&Uuid::from_u128(5)].starts_with(paths[&Uuid::from_u128(4)].as_str()));
    }

    #[test]
    fn an_account_has_so_many_archives_at_once() {
        let mut slots: Vec<Slot> = (0..AT_ONCE).map(|_| Slot::take("slots-test").unwrap()).collect();
        assert!(Slot::take("slots-test").is_none());
        assert!(Slot::take("slots-test-2").is_some(), "another account waits for this one");
        slots.pop();
        assert!(Slot::take("slots-test").is_some());
        slots.clear();
        assert!(!MAKING.lock().unwrap().contains_key("slots-test"), "nothing stays behind");
    }

    #[test]
    fn folders_become_directories() {
        let [a, b, c, d, lone] = [1u128, 2, 3, 4, 5].map(Uuid::from_u128);
        // The child comes first, one name twice, one parent is not there.
        let rows = [
            (c, Some(b), "Deep".to_string()),
            (a, None, "Shots".to_string()),
            (b, Some(a), "2026/12".to_string()),
            (d, None, "shots".to_string()),
            (lone, Some(Uuid::from_u128(9)), "Lone".to_string()),
        ];
        let all = directories(&rows, None);
        assert_eq!(all[&a], "Shots");
        assert_eq!(all[&b], "Shots/2026_12");
        assert_eq!(all[&c], "Shots/2026_12/Deep");
        assert_eq!(all[&d], "shots (2)");
        assert_eq!(all[&lone], "Lone");
        let under = directories(&rows[..3], Some(a));
        assert_eq!((under[&a].as_str(), under[&b].as_str()), ("", "2026_12"));
        // Two folders in each other: nothing for them, and no loop.
        let ring = [(a, Some(b), "a".to_string()), (b, Some(a), "b".to_string())];
        assert!(directories(&ring, None).is_empty());
    }

    #[test]
    fn ids_as_text_and_as_bytes() {
        let id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        assert_eq!(parse_id(&id.to_string()), Some(id));
        let short = BASE64_URL_SAFE_NO_PAD.encode(id.as_bytes());
        assert_eq!(short.len(), 22);
        assert_eq!(parse_id(&short), Some(id));
        assert_eq!(parse_id("nonsense"), None);
        assert_eq!(parse_id("*********************!"), None);
    }

    #[test]
    fn the_download_is_named_in_any_alphabet() {
        assert_eq!(attachment("Zażółć \"x\""), "attachment; filename*=UTF-8''Za%C5%BC%C3%B3%C5%82%C4%87%20_x_.zip");
        assert_eq!(attachment(".."), "attachment; filename*=UTF-8''modlight.zip");
    }
}
