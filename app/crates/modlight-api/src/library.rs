//! The account's own files and folders (`ModlightLibrary.cs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::client::{Api, Credential, REQUEST_TIMEOUT, parse};
use crate::error::{ApiError, ApiResult};
use crate::host::{escape_data_string, rewrite_to_host};
use crate::models::{
    ConvertVerdict, DeleteResult, Folder, FolderDeleteResult, FolderList, FolderResult,
    MotionPreview, UploadEdit, UploadPage, UploadPatchResult,
};
use crate::vault;

/// Not upstream, whose app downloads one file at a time: files of the account as one ZIP
/// (`GET /api/uploads/zip` of this port's server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipOf {
    /// These files, side by side. (A page of 120 ids is an address of 4.5 KB; proxies take
    /// 8 KB.)
    Files(Vec<String>),
    /// A folder, the folders in it as directories ([`ROOT_FOLDER`]: the files in none).
    Folder(String),
    /// Every file, the folders as directories.
    Library,
}

impl ZipOf {
    pub fn link(&self, credential: &Credential) -> String {
        let query = match self {
            ZipOf::Files(ids) => {
                let ids: Vec<String> = ids.iter().map(|id| escape_data_string(id)).collect();
                format!("ids={}", ids.join(","))
            }
            ZipOf::Folder(id) => format!("folder={}", escape_data_string(id)),
            ZipOf::Library => return credential.url("/api/uploads/zip"),
        };
        credential.url(&format!("/api/uploads/zip?{query}"))
    }
}

/// What the server means by "not in any folder" when it has not said otherwise.
pub const ROOT_FOLDER: &str = "root";

/// A picture is allowed to take longer than a listing: the first request for a size
/// makes the server render it.
pub const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(45);

/// The most bytes read for one still tile. A fence around a bug, not a working limit.
pub const MAX_THUMBNAIL_BYTES: usize = 8 * 1024 * 1024;

/// The most bytes read for one MOVING tile (an animated WebP of a 30-frame clip).
pub const MAX_MOTION_BYTES: usize = 4 * 1024 * 1024;

/// Ids the delete endpoint accepts in one request: the server's own MAX_IDS.
pub const MAX_DELETE_IDS: usize = 500;

/// How long a download waits for the server to start answering. A conversion is made
/// before its first byte, and the server gives its longest one 150 seconds
/// (`AV_WEB_TIMEOUT_MS`); this is twice that.
pub const DOWNLOAD_ANSWER_TIMEOUT: Duration = Duration::from_secs(300);

/// How long a download's body may bring nothing before the download is given up on:
/// HttpClient's default timeout, which bounded upstream's `DownloadToFileAsync`. Measured
/// from the last bytes rather than over the whole file (upstream's ran over the whole
/// file), so a large file on a slow line still arrives.
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(100);

/// Which uploads to list (`GetUploadsAsync`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadQuery {
    pub page: i64,
    pub per_page: i64,
    /// A folder id, the root sentinel for "no folder", or `None` for "everywhere".
    pub folder_id: Option<String>,
    pub search: Option<String>,
    /// image, video, audio, document, archive, paste, or `None` for every kind.
    pub kind: Option<String>,
    pub trashed: bool,
    /// oldest, largest, smallest, name, views, or `None` for the newest first. The Windows
    /// client never asks for an order; the server always took one (its panel does).
    pub sort: Option<&'static str>,
}

impl UploadQuery {
    /// The query string, built in the order and with the escaping the Windows client uses.
    pub fn to_path(&self) -> String {
        let mut url = format!(
            "/api/uploads?page={}&perPage={}",
            self.page.max(1),
            self.per_page.max(1)
        );
        if let Some(folder) = self.folder_id.as_deref().filter(|f| !f.is_empty()) {
            url.push_str("&folderId=");
            url.push_str(&escape_data_string(folder));
        }
        if let Some(search) = self
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            url.push_str("&search=");
            url.push_str(&escape_data_string(search));
        }
        if let Some(kind) = self.kind.as_deref().filter(|k| !k.is_empty()) {
            url.push_str("&kind=");
            url.push_str(&escape_data_string(kind));
        }
        if self.trashed {
            url.push_str("&trashed=1");
        }
        if let Some(sort) = self.sort {
            url.push_str("&sort=");
            url.push_str(sort);
        }
        url
    }
}

impl Api {
    /// Every folder the account has.
    pub async fn get_folders(&self, credential: &Credential) -> ApiResult<FolderList> {
        let text = self
            .get_string("/api/folders", credential, REQUEST_TIMEOUT)
            .await?;
        parse(&text)
    }

    /// One page of the account's files.
    pub async fn get_uploads(
        &self,
        credential: &Credential,
        query: &UploadQuery,
    ) -> ApiResult<UploadPage> {
        let text = self
            .get_string(&query.to_path(), credential, REQUEST_TIMEOUT)
            .await?;
        parse(&text)
    }

    /// Fetch one preview image, or `None` when the server has none to give.
    ///
    /// Anything the server answers with comes back as `None`; a connection that never
    /// completed is still an error, because that is a fact about the whole grid. So is
    /// `423 Locked` ([`ApiError::Locked`]): the picture exists, the account's files are
    /// encrypted and no grant opened them.
    pub async fn get_thumbnail(
        &self,
        credential: &Credential,
        thumbnail_url: &str,
    ) -> ApiResult<Option<Vec<u8>>> {
        let Some(url) = rewrite_to_host(thumbnail_url, &credential.host) else {
            return Ok(None);
        };
        let (request, grant) = self.content_request(Method::GET, &url, credential);
        let response = request
            .timeout(THUMBNAIL_TIMEOUT)
            .send()
            .await
            .map_err(ApiError::from_reqwest)?;
        if vault::is_locked(&response) {
            return Err(ApiError::Locked(vault::locked(response, grant).await));
        }
        if !response.status().is_success() {
            return Ok(None);
        }
        Api::read_limited(response, MAX_THUMBNAIL_BYTES).await
    }

    /// Fetch one MOVING preview and say which kind of no it got. Locked files are
    /// [`ApiError::Locked`], which says nothing about the file.
    pub async fn get_motion_thumbnail(
        &self,
        credential: &Credential,
        motion_url: &str,
    ) -> ApiResult<MotionPreview> {
        let Some(url) = rewrite_to_host(motion_url, &credential.host) else {
            return Ok(MotionPreview::Refused);
        };
        let (request, grant) = self.content_request(Method::GET, &url, credential);
        let response = request
            .timeout(THUMBNAIL_TIMEOUT)
            .send()
            .await
            .map_err(ApiError::from_reqwest)?;
        if vault::is_locked(&response) {
            return Err(ApiError::Locked(vault::locked(response, grant).await));
        }
        let status = response.status();
        if !status.is_success() {
            return Ok(
                if status == StatusCode::UNSUPPORTED_MEDIA_TYPE
                    || status == StatusCode::PAYLOAD_TOO_LARGE
                {
                    MotionPreview::Refused
                } else {
                    MotionPreview::Unavailable
                },
            );
        }
        Ok(match Api::read_limited(response, MAX_MOTION_BYTES).await? {
            Some(bytes) if !bytes.is_empty() => MotionPreview::Ok(bytes),
            _ => MotionPreview::Unavailable,
        })
    }

    /// Move one file to the account's trash. True when the server moved it.
    pub async fn trash(&self, credential: &Credential, id: &str) -> ApiResult<bool> {
        if id.is_empty() {
            return Ok(false);
        }
        let result = self
            .delete_uploads(credential, &[id.to_string()], "trash")
            .await?;
        // The count, not the status: an id the account does not own is answered 200.
        Ok(result.affected > 0)
    }

    /// Change files: move, publish, rename the URL, or set the link's gates.
    pub async fn edit_uploads(
        &self,
        credential: &Credential,
        ids: &[String],
        edit: &UploadEdit,
    ) -> ApiResult<UploadPatchResult> {
        let mut body = serde_json::Map::new();
        body.insert("ids".into(), json!(ids));
        for (key, value) in edit.fields() {
            body.insert(key.clone(), value.clone());
        }
        let text = self
            .send_json(
                Method::PATCH,
                "/api/uploads",
                credential,
                &serde_json::Value::Object(body),
                REQUEST_TIMEOUT,
            )
            .await?;
        parse(&text)
    }

    /// Trash, restore, or delete for good (`mode` is `trash`, `restore` or `permanent`).
    pub async fn delete_uploads(
        &self,
        credential: &Credential,
        ids: &[String],
        mode: &str,
    ) -> ApiResult<DeleteResult> {
        if ids.is_empty() {
            return Ok(DeleteResult::default());
        }
        let text = self
            .send_json(
                Method::DELETE,
                "/api/uploads",
                credential,
                &json!({ "ids": ids, "mode": mode }),
                REQUEST_TIMEOUT,
            )
            .await?;
        parse(&text)
    }

    /// Make a folder, at the top of the library or inside another one.
    pub async fn create_folder(
        &self,
        credential: &Credential,
        name: &str,
        parent_id: Option<&str>,
    ) -> ApiResult<Option<Folder>> {
        let mut body = serde_json::Map::new();
        body.insert("name".into(), json!(name));
        if let Some(parent) = parent_id.filter(|p| !p.is_empty()) {
            body.insert("parentId".into(), json!(parent));
        }
        let text = self
            .send_json(
                Method::POST,
                "/api/folders",
                credential,
                &serde_json::Value::Object(body),
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(parse::<FolderResult>(&text)?.folder)
    }

    /// Give a folder a different name. Its public gallery address follows.
    pub async fn rename_folder(
        &self,
        credential: &Credential,
        id: &str,
        name: &str,
    ) -> ApiResult<Option<Folder>> {
        self.patch_folder(credential, json!({ "id": id, "name": name }))
            .await
    }

    /// Put a folder, with all that is in it, into another one, or at the top of the library.
    pub async fn move_folder(
        &self,
        credential: &Credential,
        id: &str,
        parent_id: Option<&str>,
    ) -> ApiResult<Option<Folder>> {
        self.patch_folder(credential, json!({ "id": id, "parentId": parent_id }))
            .await
    }

    /// Turn the folder's public gallery on or off.
    pub async fn set_folder_visibility(
        &self,
        credential: &Credential,
        id: &str,
        is_public: bool,
    ) -> ApiResult<Option<Folder>> {
        self.patch_folder(credential, json!({ "id": id, "isPublic": is_public }))
            .await
    }

    /// Remove a folder, keeping (`false`) or trashing (`true`) what is inside it.
    pub async fn delete_folder(
        &self,
        credential: &Credential,
        id: &str,
        with_contents: bool,
    ) -> ApiResult<FolderDeleteResult> {
        let text = self
            .send_json(
                Method::DELETE,
                "/api/folders",
                credential,
                &json!({ "id": id, "withContents": with_contents }),
                REQUEST_TIMEOUT,
            )
            .await?;
        parse(&text)
    }

    async fn patch_folder(
        &self,
        credential: &Credential,
        body: serde_json::Value,
    ) -> ApiResult<Option<Folder>> {
        let text = self
            .send_json(
                Method::PATCH,
                "/api/folders",
                credential,
                &body,
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(parse::<FolderResult>(&text)?.folder)
    }

    /// Ask whether a conversion would work, without making it happen (`?check=1`).
    pub async fn check_conversion(
        &self,
        credential: &Credential,
        convert_url: &str,
    ) -> ConvertVerdict {
        let Some(mut url) = rewrite_to_host(convert_url, &credential.host) else {
            return ConvertVerdict::no("missing");
        };
        url.push_str(if url.contains('?') {
            "&check=1"
        } else {
            "?check=1"
        });

        let (request, grant) = self.content_request(Method::GET, &url, credential);
        let response = match request.timeout(REQUEST_TIMEOUT).send().await {
            Ok(response) => response,
            Err(error) if error.is_timeout() => return ConvertVerdict::no("timeout"),
            Err(_) => return ConvertVerdict::no("offline"),
        };

        if vault::is_locked(&response) {
            return ConvertVerdict::locked(vault::locked(response, grant).await);
        }
        if response.status().is_success() {
            ConvertVerdict::yes()
        } else {
            ConvertVerdict::no(refusal_of(&response).as_deref().unwrap_or(""))
        }
    }

    /// Whether the server has the archive `link` ([`ZipOf::link`]) to give, without making
    /// it (`HEAD`). A server that is older than the archives answers 404, as it does when
    /// there are no files.
    pub async fn check_zip(&self, credential: &Credential, link: &str) -> ApiResult<()> {
        let (request, grant) = self.content_request(Method::HEAD, link, credential);
        let response = request
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(ApiError::from_reqwest)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ApiError::Unauthorized);
        }
        if vault::is_locked(&response) {
            return Err(ApiError::Locked(vault::locked(response, grant).await));
        }
        if !status.is_success() {
            return Err(ApiError::Refused {
                status: status.as_u16(),
                detail: String::new(),
                reason: None,
            });
        }
        Ok(())
    }

    /// Pull one file down to disk, streaming rather than buffering it.
    ///
    /// The bytes go to a hidden file beside `path` that takes its name only once the
    /// whole body has arrived, and is removed when it does not: a truncated download
    /// left lying about with a plausible name is worse than no download, and a file the
    /// person agreed to replace stays as it was until there is something to replace it
    /// with. (Upstream wrote straight into `path` and deleted it on any failure, which
    /// took the old file with it even when nothing had been received.)
    ///
    /// A server that stops sending ends the download ([`DOWNLOAD_STALL_TIMEOUT`],
    /// [`DOWNLOAD_ANSWER_TIMEOUT`]) as a failure, its part file removed: without a
    /// deadline a dropped link kept the download (and a hidden part file in the person's
    /// folder) for ever.
    pub async fn download_to_file(
        &self,
        credential: &Credential,
        link: &str,
        path: &Path,
    ) -> ApiResult<()> {
        self.download_watched(credential, link, path, &Progress::default())
            .await
    }

    /// [`Api::download_to_file`] for somebody who watches `progress` meanwhile. Dropped
    /// before its end it is called off: its part file goes with it.
    pub async fn download_watched(
        &self,
        credential: &Credential,
        link: &str,
        path: &Path,
        progress: &Progress,
    ) -> ApiResult<()> {
        let deadlines = (DOWNLOAD_ANSWER_TIMEOUT, DOWNLOAD_STALL_TIMEOUT);
        self.download_to_file_within(credential, link, path, progress, deadlines)
            .await
    }

    /// [`Api::download_watched`] with other deadlines (the tests' short ones), for the
    /// answer and for each piece of it.
    async fn download_to_file_within(
        &self,
        credential: &Credential,
        link: &str,
        path: &Path,
        progress: &Progress,
        (answer, stall): (Duration, Duration),
    ) -> ApiResult<()> {
        use futures_util::StreamExt;

        let Some(url) = rewrite_to_host(link, &credential.host) else {
            return Err(ApiError::Refused {
                status: 400,
                detail: String::new(),
                reason: Some("missing".into()),
            });
        };
        let (request, grant) = self.content_request(Method::GET, &url, credential);
        let response = tokio::time::timeout(answer, request.send())
            .await
            .map_err(|_| ApiError::Timeout)?
            .map_err(ApiError::from_reqwest)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(ApiError::Unauthorized);
        }
        // Refused before a byte was written: the destination stays as it was.
        if vault::is_locked(&response) {
            return Err(ApiError::Locked(vault::locked(response, grant).await));
        }
        if !status.is_success() {
            return Err(ApiError::Refused {
                status: status.as_u16(),
                detail: String::new(),
                reason: refusal_of(&response),
            });
        }

        let broken = |e: std::io::Error| ApiError::Transport(e.to_string());
        let total = response.content_length().unwrap_or_default();
        progress.total.store(total, Ordering::Relaxed);
        let part = Part(part_path(path));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part.0)
            .await
            .map_err(broken)?;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = tokio::time::timeout(stall, stream.next())
            .await
            .map_err(|_| ApiError::Timeout)?
        {
            let chunk = chunk.map_err(ApiError::from_reqwest)?;
            file.write_all(&chunk).await.map_err(broken)?;
            let more = chunk.len() as u64;
            progress.received.fetch_add(more, Ordering::Relaxed);
        }
        file.flush().await.map_err(broken)?;
        file.sync_all().await.map_err(broken)?;
        drop(file);
        tokio::fs::rename(&part.0, path).await.map_err(broken)
    }
}

/// How far a download is, for whoever watches it ([`Api::download_watched`]).
#[derive(Debug, Default)]
pub struct Progress {
    received: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    /// How much there is in all, when the server says so: of an archive that is packed on the
    /// way it does not.
    pub fn total(&self) -> Option<u64> {
        Some(self.total.load(Ordering::Relaxed)).filter(|total| *total > 0)
    }

    /// QA renders and tests: a download that is this far.
    pub fn at(received: u64, total: u64) -> Progress {
        Progress {
            received: received.into(),
            total: total.into(),
        }
    }
}

/// What a download is written to until it is whole. The file goes when this does: when the
/// download failed, or nobody waits for it any more. A whole one has its own name by then.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Where a download is written until it is whole: a hidden name beside `path`, unique to
/// this download, so a rename moves it into place on the same volume. The start of the
/// name is enough: with all of it, a long one would not fit what the disk takes (255).
pub(crate) fn part_path(path: &Path) -> std::path::PathBuf {
    let name: String = path
        .file_name()
        .map(|n| n.to_string_lossy().chars().take(40).collect())
        .unwrap_or_default();
    let tag: u64 = rand::random();
    path.with_file_name(format!(".{name}.{tag:016x}.part"))
}

/// Whether a file is a download on its way ([`part_path`]).
pub fn is_part_path(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tag = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".part"))
        .and_then(|name| name.rsplit_once('.'));
    tag.is_some_and(|(_, tag)| tag.len() == 16 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The reason a conversion was refused (`X-Convert-Refused`), or `None` when unnamed.
fn refusal_of(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("X-Convert-Refused")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_urls_match_the_windows_client() {
        let query = UploadQuery {
            page: 0,
            per_page: 120,
            folder_id: Some("root".into()),
            search: Some("  a b ".into()),
            kind: Some("image".into()),
            trashed: true,
            sort: None,
        };
        assert_eq!(
            query.to_path(),
            "/api/uploads?page=1&perPage=120&folderId=root&search=a%20b&kind=image&trashed=1"
        );
        assert_eq!(
            UploadQuery {
                page: 3,
                per_page: 30,
                ..Default::default()
            }
            .to_path(),
            "/api/uploads?page=3&perPage=30"
        );
        // The Windows client asks for no order.
        let sorted = UploadQuery {
            sort: Some("largest"),
            ..query
        };
        assert!(sorted.to_path().ends_with("&trashed=1&sort=largest"));
    }

    /// A one-shot server on 127.0.0.1 that answers the first request with `reply`
    /// (written as is, so it can promise more body than it sends) and hangs up.
    async fn answer_once(reply: Vec<u8>) -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut head = Vec::new();
            let mut buffer = [0u8; 4096];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&buffer[..n]),
                }
            }
            let _ = stream.write_all(&reply).await;
            let _ = stream.shutdown().await;
        });
        host
    }

    fn leftovers(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    /// The person agreed to replace a file of the same name; a download that does not
    /// finish must leave that file as it was, not truncated and not deleted.
    #[tokio::test]
    async fn a_download_that_does_not_finish_leaves_the_old_file_alone() {
        let api = Api::new("test").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("report.pdf");
        std::fs::write(&path, b"the old report").unwrap();

        // Promised 100 bytes, sent 10, hung up.
        let host = answer_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n0123456789"
                .to_vec(),
        )
        .await;
        let credential = Credential::new(host.as_str(), "token");
        let cut = api
            .download_to_file(&credential, &format!("{host}/a/report/download"), &path)
            .await;
        assert!(cut.is_err(), "a short body is a failure: {cut:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"the old report");
        assert_eq!(leftovers(folder.path()), vec!["report.pdf"]);

        // Refused before a byte arrived.
        let host = answer_once(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        )
        .await;
        let credential = Credential::new(host.as_str(), "token");
        let refused = api
            .download_to_file(&credential, &format!("{host}/a/report/download"), &path)
            .await;
        assert_eq!(refused.unwrap_err().status(), Some(404));
        assert_eq!(std::fs::read(&path).unwrap(), b"the old report");
        assert_eq!(leftovers(folder.path()), vec!["report.pdf"]);

        // A whole download replaces it.
        let host = answer_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nnew report"
                .to_vec(),
        )
        .await;
        let credential = Credential::new(host.as_str(), "token");
        api.download_to_file(&credential, &format!("{host}/a/report/download"), &path)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new report");
        assert_eq!(leftovers(folder.path()), vec!["report.pdf"]);
    }

    /// A server that promises a thousand bytes, sends ten and then nothing, with the
    /// connection held open.
    async fn stops_after_ten_bytes() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buffer = [0u8; 4096];
                    let _ = stream.read(&mut buffer).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n0123456789")
                        .await;
                    tokio::time::sleep(Duration::from_secs(600)).await;
                });
            }
        });
        host
    }

    /// How far it is can be watched, and nothing is left of one that is called off.
    #[tokio::test]
    async fn a_download_can_be_watched_and_called_off() {
        let host = stops_after_ten_bytes().await;
        let api = Api::new("test").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("report.pdf");
        std::fs::write(&path, b"the old report").unwrap();
        let credential = Credential::new(host.as_str(), "token");
        let (link, progress) = (format!("{host}/a/report/download"), Progress::default());
        let far = async {
            while progress.received() < 10 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            ended = api.download_watched(&credential, &link, &path, &progress) => {
                panic!("it goes on: {ended:?}")
            }
            () = far => {}
        }
        assert_eq!(progress.total(), Some(1000));
        assert_eq!(leftovers(folder.path()), vec!["report.pdf"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"the old report");
    }

    /// A server that answers, sends part of the body and then nothing more (a dropped
    /// link, a laptop that slept) ends the download as a failure; upstream's ran inside
    /// HttpClient's 100 s timeout. The file it would have replaced stays, and no hidden
    /// part file is left in the person's folder.
    #[tokio::test]
    async fn a_download_that_stalls_ends_and_cleans_up() {
        let host = stops_after_ten_bytes().await;
        let api = Api::new("test").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("report.pdf");
        std::fs::write(&path, b"the old report").unwrap();
        let credential = Credential::new(host.as_str(), "token");
        let ended = tokio::time::timeout(
            Duration::from_secs(10),
            api.download_to_file_within(
                &credential,
                &format!("{host}/a/report/download"),
                &path,
                &Progress::default(),
                (Duration::from_secs(5), Duration::from_millis(500)),
            ),
        )
        .await
        .expect("the download ends when the server stops sending");
        assert_eq!(ended, Err(ApiError::Timeout));
        assert_eq!(std::fs::read(&path).unwrap(), b"the old report");
        assert_eq!(leftovers(folder.path()), vec!["report.pdf"]);
    }

    /// A server that takes the connection and never answers ends the download too.
    #[tokio::test]
    async fn a_server_that_never_answers_ends_the_download() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        let api = Api::new("test").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("clip.mp4");
        let credential = Credential::new(host.as_str(), "token");
        let ended = tokio::time::timeout(
            Duration::from_secs(10),
            api.download_to_file_within(
                &credential,
                &format!("{host}/a/clip/download"),
                &path,
                &Progress::default(),
                (Duration::from_millis(500), Duration::from_millis(500)),
            ),
        )
        .await
        .expect("the download ends when nothing answers");
        assert_eq!(ended, Err(ApiError::Timeout));
        assert!(leftovers(folder.path()).is_empty());
    }

    /// The server keeps names of up to 512 characters and the disk takes 255: a name that
    /// fits the disk has to come down. The hidden part file's name is longer than the
    /// file's own by 23, which the disk refused from 233 characters on.
    #[tokio::test]
    async fn a_file_with_a_long_name_comes_down() {
        for name in [
            format!("{}.png", "a".repeat(251)),
            format!("{}.png", "ż".repeat(120)),
        ] {
            let api = Api::new("test").unwrap();
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(&name);
            let host = answer_once(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nbytes".to_vec(),
            )
            .await;
            let credential = Credential::new(host.as_str(), "token");
            let done = api
                .download_to_file(&credential, &format!("{host}/a/long/download"), &path)
                .await;
            assert_eq!(done, Ok(()), "{} characters", name.chars().count());
            assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
            assert_eq!(leftovers(folder.path()).len(), 1);
        }
    }
}
