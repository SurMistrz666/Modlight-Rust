//! Port of `lib/storage/local.ts`: local filesystem storage. All paths are
//! relative keys like "{userCode}/{code}.{ext}", resolved under one root.

use std::io::SeekFrom;
use std::path::{Component, Path, PathBuf};

use anyhow::bail;
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use super::{ByteRange, ByteStream, StatResult, StorageDriver};

pub struct LocalDriver {
    root: PathBuf,
}

/// `path.resolve(...)`: absolute and lexically normalised (no symlinks).
pub fn resolve_lexically(base: &Path, rest: &Path) -> PathBuf {
    let joined = if rest.is_absolute() { rest.to_path_buf() } else { base.join(rest) };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl LocalDriver {
    pub fn new(root: &str) -> LocalDriver {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        LocalDriver { root: resolve_lexically(&cwd, Path::new(root)) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a storage key to an absolute path, guarding against traversal.
    ///
    /// Not upstream, which let `a/../b` through because it stays under the root: no key
    /// this app makes climbs, and one that does names another account's object.
    pub fn full(&self, key: &str) -> anyhow::Result<PathBuf> {
        let climbs = Path::new(key).components().any(|c| c == Component::ParentDir);
        let p = resolve_lexically(&self.root, Path::new(key));
        if climbs || (p != self.root && !p.starts_with(&self.root)) {
            bail!("Path traversal blocked: {key}");
        }
        Ok(p)
    }

    /// Convenience for callers that need an absolute path.
    pub fn absolute_path(&self, key: &str) -> anyhow::Result<PathBuf> {
        self.full(key)
    }

    /// `LocalDriver.joinKey(...parts)`
    pub fn join_key(parts: &[&str]) -> String {
        let joined: PathBuf = parts.iter().collect();
        resolve_lexically(Path::new("/"), &joined).to_string_lossy().trim_start_matches('/').to_string()
    }
}

/// How much of a file is read at once. Every read is a trip to the blocking pool, and
/// the stream's own default is 4 KiB: 25,600 trips for 100 MB.
pub const READ_CHUNK: usize = 256 * 1024;

fn stream_file(file: tokio::fs::File, limit: Option<u64>) -> ByteStream {
    match limit {
        Some(n) => Box::pin(ReaderStream::with_capacity(file.take(n), READ_CHUNK)),
        None => Box::pin(ReaderStream::with_capacity(file, READ_CHUNK)),
    }
}

/// An object on its way in, beside the place it will have.
///
/// Not upstream, which wrote it under its own name from the first byte: a full disk, a
/// restart or a caller who went away half way left a part of it there, and what reads a
/// cached conversion took that part for the file from then on. It gets its name once all of
/// it is on the disk; whatever stops it before removes it.
struct PartFile {
    path: Option<PathBuf>,
}

/// Whether a file of the storage is such a part, by its name. No object is called so: a key
/// ends in the code of its file, and none of those begins with a dot.
pub(crate) fn is_part(name: &str) -> bool {
    let id = name.strip_prefix('.').and_then(|rest| rest.strip_suffix(".part"));
    id.is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl PartFile {
    /// A name of its own in the target's folder (made when missing).
    async fn beside(target: &Path) -> anyhow::Result<PartFile> {
        let folder = target.parent().unwrap_or(Path::new("/"));
        tokio::fs::create_dir_all(folder).await?;
        let name = format!(".{:016x}.part", rand::random::<u64>());
        Ok(PartFile { path: Some(folder.join(name)) })
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or(Path::new(""))
    }

    async fn publish(mut self, target: &Path) -> anyhow::Result<()> {
        tokio::fs::rename(self.path(), target).await?;
        self.path = None;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl StorageDriver for LocalDriver {
    fn name(&self) -> &'static str {
        "local"
    }

    fn write<'a>(&'a self, path: &'a str, mut body: ByteStream) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let target = self.full(path)?;
            let part = PartFile::beside(&target).await?;
            let mut out = tokio::fs::File::create(part.path()).await?;
            while let Some(chunk) = body.next().await {
                out.write_all(&chunk?).await?;
            }
            out.flush().await?;
            out.sync_all().await?;
            drop(out);
            part.publish(&target).await
        })
    }

    fn ingest_local_file<'a>(&'a self, local_tmp_path: &'a Path, path: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let target = self.full(path)?;
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            // Not upstream: on the disk before anybody is told it is stored (a
            // conversion deletes the old file right after).
            tokio::fs::File::open(local_tmp_path).await?.sync_all().await?;
            // Fast path: atomic rename when on the same filesystem.
            match tokio::fs::rename(local_tmp_path, &target).await {
                Ok(()) => Ok(()),
                Err(err) => {
                    // Cross-device (EXDEV) or EPERM: fall back to copy + unlink.
                    let cross = err.raw_os_error() == Some(18) || err.kind() == std::io::ErrorKind::PermissionDenied;
                    if !cross {
                        return Err(err.into());
                    }
                    let part = PartFile::beside(&target).await?;
                    tokio::fs::copy(local_tmp_path, part.path()).await?;
                    tokio::fs::File::open(part.path()).await?.sync_all().await?;
                    part.publish(&target).await?;
                    let _ = tokio::fs::remove_file(local_tmp_path).await;
                    Ok(())
                }
            }
        })
    }

    fn read_stream<'a>(&'a self, path: &'a str, range: Option<ByteRange>) -> BoxFuture<'a, anyhow::Result<ByteStream>> {
        Box::pin(async move {
            let target = self.full(path)?;
            let mut file = tokio::fs::File::open(&target).await?;
            match range {
                Some(r) => {
                    file.seek(SeekFrom::Start(r.start)).await?;
                    let len = r.end.saturating_sub(r.start).saturating_add(1);
                    Ok(stream_file(file, Some(len)))
                }
                None => Ok(stream_file(file, None)),
            }
        })
    }

    fn read_buffer<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<Bytes>> {
        Box::pin(async move { Ok(Bytes::from(tokio::fs::read(self.full(path)?).await?)) })
    }

    fn stat<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<Option<StatResult>>> {
        // Not upstream, where any failure was "no such object": a disk that does not answer
        // (a network share that went away) has not lost its files.
        Box::pin(async move {
            use std::io::ErrorKind::{InvalidFilename, NotADirectory, NotFound};
            let Ok(target) = self.full(path) else {
                return Ok(None);
            };
            match tokio::fs::metadata(&target).await {
                Ok(m) => Ok(Some(StatResult { size: m.len() })),
                Err(e) if matches!(e.kind(), NotFound | NotADirectory | InvalidFilename) => Ok(None),
                Err(e) => Err(e.into()),
            }
        })
    }

    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let target = self.full(path)?;
            // `rm(path, { force: true })`: a missing file is fine, a directory is
            // refused (ERR_FS_EISDIR without `recursive`), which callers count
            // as a failed delete.
            if tokio::fs::symlink_metadata(&target).await.is_ok_and(|m| m.is_dir()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::IsADirectory,
                    format!("Path is a directory: rm returned EISDIR (is a directory) {}", target.display()),
                )
                .into());
            }
            match tokio::fs::remove_file(&target).await {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            }
        })
    }

    fn delete_prefix<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            // A prefix is a directory on this driver, so one recursive remove does it.
            let dir = prefix.trim_end_matches('/');
            if dir.is_empty() {
                bail!("deletePrefix: refusing to delete the storage root");
            }
            let target = self.full(dir)?;
            match tokio::fs::remove_dir_all(&target).await {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) if target.is_file() => {
                    let _ = e;
                    tokio::fs::remove_file(&target).await?;
                    Ok(())
                }
                Err(e) => Err(e.into()),
            }
        })
    }

    fn local_path(&self, path: &str) -> anyhow::Result<Option<PathBuf>> {
        Ok(Some(self.full(path)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_stream(data: &'static [u8]) -> ByteStream {
        Box::pin(futures_util::stream::once(async move { Ok(Bytes::from_static(data)) }))
    }

    #[tokio::test]
    async fn write_read_range_stat_delete() {
        let dir = tempfile::tempdir().unwrap();
        let d = LocalDriver::new(dir.path().to_str().unwrap());
        d.write("tag/code.txt", bytes_stream(b"hello world")).await.unwrap();
        assert_eq!(d.stat("tag/code.txt").await.unwrap(), Some(StatResult { size: 11 }));
        assert_eq!(d.read_buffer("tag/code.txt").await.unwrap(), Bytes::from_static(b"hello world"));
        let mut s = d.read_stream("tag/code.txt", Some(ByteRange { start: 6, end: 10 })).await.unwrap();
        let mut got = Vec::new();
        while let Some(c) = s.next().await {
            got.extend_from_slice(&c.unwrap());
        }
        assert_eq!(got, b"world");
        d.delete("tag/code.txt").await.unwrap();
        d.delete("tag/code.txt").await.unwrap();
        assert_eq!(d.stat("tag/code.txt").await.unwrap(), None);
        assert!(d.stat("__healthcheck__").await.unwrap().is_none());
    }

    #[test]
    fn traversal_is_blocked() {
        let d = LocalDriver::new("/srv/storage");
        assert!(d.full("../etc/passwd").is_err());
        assert!(d.full("/etc/passwd").is_err());
        // Inside the root as well: `avatars/../<somebody's key>` was a way to read it.
        assert!(d.full("a/../b").is_err());
        assert!(d.full("avatars/..").is_err());
        assert_eq!(d.full("a/..b").unwrap(), PathBuf::from("/srv/storage/a/..b"));
        assert_eq!(d.full("").unwrap(), PathBuf::from("/srv/storage"));
    }

    /// An object is there whole or not at all. It used to be written under its own name
    /// from the first byte, so a body that broke off, or a caller who went away in the
    /// middle of it, left a part of a file that everybody was given from then on.
    #[tokio::test]
    async fn a_write_that_stops_half_way_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let d = LocalDriver::new(dir.path().to_str().unwrap());
        let files = || std::fs::read_dir(dir.path().join("derived/u1")).unwrap().count();
        let half = || futures_util::stream::iter([Ok(Bytes::from_static(b"half"))]);

        let broken: ByteStream =
            Box::pin(half().chain(futures_util::stream::iter([Err(std::io::Error::other("gone"))])));
        assert!(d.write("derived/u1/a.pdf", broken).await.is_err());
        assert_eq!(files(), 0);

        // The request that asked for it was dropped.
        let waiting: ByteStream = Box::pin(half().chain(futures_util::stream::pending()));
        let write = d.write("derived/u1/a.pdf", waiting);
        assert!(tokio::time::timeout(std::time::Duration::from_millis(200), write).await.is_err());
        assert_eq!(files(), 0);

        // One that was there stays as it was until the new one is whole.
        d.write("derived/u1/a.pdf", bytes_stream(b"first")).await.unwrap();
        let broken: ByteStream =
            Box::pin(half().chain(futures_util::stream::iter([Err(std::io::Error::other("gone"))])));
        assert!(d.write("derived/u1/a.pdf", broken).await.is_err());
        assert_eq!(d.read_buffer("derived/u1/a.pdf").await.unwrap(), Bytes::from_static(b"first"));
        d.write("derived/u1/a.pdf", bytes_stream(b"second")).await.unwrap();
        assert_eq!(d.read_buffer("derived/u1/a.pdf").await.unwrap(), Bytes::from_static(b"second"));
        assert_eq!(files(), 1);
    }

    #[tokio::test]
    async fn delete_refuses_a_directory_and_ignores_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = LocalDriver::new(dir.path().to_str().unwrap());
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/f.txt"), b"x").unwrap();
        let err = d.delete("a/b").await.unwrap_err();
        assert!(!crate::storage::is_not_found(&err) && err.to_string().contains("EISDIR"), "{err}");
        assert!(dir.path().join("a/b/f.txt").exists());
        d.delete("a/b/f.txt").await.unwrap();
        d.delete("a/b/f.txt").await.unwrap();
        assert!(!dir.path().join("a/b/f.txt").exists());
    }

    #[tokio::test]
    async fn delete_prefix_refuses_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let d = LocalDriver::new(dir.path().to_str().unwrap());
        assert!(d.delete_prefix("/").await.is_err());
        d.write("derived/u1/a.webp", bytes_stream(b"x")).await.unwrap();
        d.delete_prefix("derived/u1/").await.unwrap();
        assert!(!d.exists("derived/u1/a.webp").await.unwrap());
        d.delete_prefix("derived/missing/").await.unwrap();
    }
}
