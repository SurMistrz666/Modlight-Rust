//! The app's entry points for uploading (`UploadManager`): files and folders, text,
//! the clipboard's content, an address to shorten, share or fetch. Every one of them
//! makes a task and hands it to the task list, so they all share one upload path.
//!
//! The pieces that need a window first (the file picker, the multi-upload question, the
//! clipboard viewer) are the window's; it calls in here with the answers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::tasks::context::TaskContext;
use crate::tasks::info::{DataType, TaskMetadata};
use crate::tasks::manager::TaskManager;
use crate::tasks::naming;
use crate::tasks::settings::{AfterCaptureTasks, TaskSettings};
use crate::tasks::worker::WorkerTask;

/// More files than this at once asks first (`files.Length <= 10`).
pub const MULTI_UPLOAD_WITHOUT_ASKING: usize = 10;

/// What the clipboard held, read by the window (`ClipboardUpload`).
#[derive(Clone, Debug)]
pub enum ClipboardContent {
    /// The picture, and how many of its pixels make a point when that is known.
    Image(image::RgbaImage, Option<f64>),
    Text(String),
    Files(Vec<PathBuf>),
}

/// Expand folders into the files inside them, every level down
/// (`Directory.GetFiles(path, "*.*", AllDirectories)`).
///
/// Not upstream: a file comes once, however many links in the folder lead to it. A Mac's
/// frameworks hold everything three times that way, and a link to a folder above itself went
/// round until the system had enough of it, 32 times.
pub fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_file() {
            files.push(path.clone());
        } else if path.is_dir() {
            let Ok(root) = path.canonicalize() else {
                continue;
            };
            let mut seen = HashSet::from([root.clone()]);
            collect_files(path, &root, &mut seen, &mut files);
        }
    }
    files
}

/// The files under `folder`, itself somewhere under `root`; `seen` are the folders that
/// were looked into, by their real names.
fn collect_files(
    folder: &Path,
    root: &Path,
    seen: &mut HashSet<PathBuf>,
    files: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path.canonicalize().is_ok_and(|real| seen.insert(real)) {
                collect_files(&path, root, seen, files);
            }
        } else if path.is_file() && !is_system_file(&path) {
            let elsewhere_in_it =
                path.is_symlink() && path.canonicalize().is_ok_and(|real| real.starts_with(root));
            if !elsewhere_in_it {
                files.push(path);
            }
        }
    }
}

/// Not upstream, whose `Directory.GetFiles` gives every file: what the Finder and Explorer
/// keep in a folder and do not show. Nobody who sends a folder means it. A Mac writes
/// `.DS_Store` into almost every folder it opens, and a `._photo.jpg` beside each
/// `photo.jpg` on a disk that Windows reads, too. (The panel's `isSystemFile`.)
fn is_system_file(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name == ".DS_Store"
        || name.starts_with("._")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
}

/// Whether uploading `count` files needs the multi-upload question first.
pub fn needs_confirmation(count: usize, show_multi_upload_warning: bool) -> bool {
    count > MULTI_UPLOAD_WITHOUT_ASKING && show_multi_upload_warning
}

/// `UploadFile(string)`: a file becomes a task; a folder becomes its files.
pub fn upload_file(
    manager: &mut TaskManager,
    path: &Path,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if path.is_file() {
        if let Some(task) = WorkerTask::file_upload(path, settings.clone(), ctx) {
            manager.start(task, ctx);
        }
    } else if path.is_dir() {
        for file in expand_paths(&[path.to_path_buf()]) {
            upload_file(manager, &file, settings, ctx);
        }
    }
}

/// `UploadFile(string[])` after the window asked, when it had to.
pub fn upload_files(
    manager: &mut TaskManager,
    files: &[PathBuf],
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    for file in files {
        upload_file(manager, file, settings, ctx);
    }
}

/// `UploadText`, with the custom text template when it applies.
pub fn upload_text(
    manager: &mut TaskManager,
    text: &str,
    settings: &TaskSettings,
    allow_custom_text: bool,
    ctx: &TaskContext,
) {
    if text.is_empty() {
        return;
    }
    let mut text = text.to_string();
    if allow_custom_text {
        let template = &settings.advanced_settings.text_custom;
        if !template.is_empty() {
            if settings.advanced_settings.text_custom_encode_input {
                text = naming::html_encode(&text);
            }
            text = template.replace("%input", &text);
        }
    }
    let task = WorkerTask::text_upload(&text, settings.clone(), ctx);
    manager.start(task, ctx);
}

/// `ProcessTextUpload`: an address can be fetched, shortened or shared instead of sent
/// as text, when the clipboard settings say so.
pub fn process_text_upload(
    manager: &mut TaskManager,
    text: &str,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if text.is_empty() {
        return;
    }
    let url = text.trim();
    if naming::is_valid_url(url) {
        let clipboard = &settings.upload_settings;
        if clipboard.clipboard_upload_url_contents {
            download_and_upload(manager, url, settings, ctx);
            return;
        }
        if clipboard.clipboard_upload_shorten_url {
            shorten_url(manager, url, settings, ctx);
            return;
        }
        if clipboard.clipboard_upload_share_url {
            share_url(manager, url, settings, ctx);
            return;
        }
    }
    let folder = std::path::Path::new(text);
    if settings.upload_settings.clipboard_upload_auto_index_folder
        && text.encode_utf16().count() <= 260
        && folder.is_dir()
        && FOLDER_INDEXER.get().is_some()
    {
        index_folder(manager, folder, settings, ctx);
    } else {
        upload_text(manager, text, settings, true, ctx);
    }
}

/// The directory indexer: the folder's index and the extension its output takes. Set by
/// the tools (`modlight_tools::indexer`), which this crate cannot depend on.
pub type FolderIndexer =
    fn(&std::path::Path, &TaskSettings, bool) -> Option<(String, &'static str)>;

static FOLDER_INDEXER: std::sync::OnceLock<FolderIndexer> = std::sync::OnceLock::new();

/// Install the directory indexer (once, at start).
pub fn set_folder_indexer(indexer: FolderIndexer) {
    let _ = FOLDER_INDEXER.set(indexer);
}

/// `UploadManager.IndexFolder(folderPath, taskSettings)`: the folder's index uploaded as
/// text, named with the output's extension.
pub fn index_folder(
    manager: &mut TaskManager,
    folder: &std::path::Path,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    let Some(indexer) = FOLDER_INDEXER.get() else {
        return;
    };
    if !folder.is_dir() {
        return;
    }
    let binary = ctx.app_settings().binary_units;
    if let Some((source, extension)) = indexer(folder, settings, binary) {
        start_index_upload(manager, &source, extension, settings, ctx);
    }
}

/// The text task of an index (`CreateTextUploaderTask` with the output's extension).
pub fn start_index_upload(
    manager: &mut TaskManager,
    source: &str,
    extension: &str,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if source.is_empty() {
        return;
    }
    let task = WorkerTask::text_upload(source, settings.clone(), ctx);
    task.with(|s| s.info.file_name = naming::change_extension(&s.info.file_name, extension));
    manager.start(task, ctx);
}

/// `ProcessImageUpload`'s settings: a clipboard picture is uploaded as it is unless the
/// settings ask for the after-capture work on it too.
pub fn clipboard_image_settings(settings: &TaskSettings) -> TaskSettings {
    let mut settings = settings.clone();
    if !settings
        .advanced_settings
        .process_images_during_clipboard_upload
    {
        settings.after_capture_job = AfterCaptureTasks::UploadImageToHost;
    }
    settings
}

/// `ProcessImageUpload` without the quick task menu and the after-capture window; the
/// window sends clipboard pictures through its own `run_image_task`, which shows them.
pub fn process_image_upload(
    manager: &mut TaskManager,
    image: image::RgbaImage,
    scale: Option<f64>,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    let settings = clipboard_image_settings(settings);
    run_image_task(manager, image, scale, &settings, ctx);
}

/// `RunImageTask`, without the quick task menu and the after-capture window, which
/// arrive with captures (phase 3).
pub fn run_image_task(
    manager: &mut TaskManager,
    image: image::RgbaImage,
    scale: Option<f64>,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    let metadata = TaskMetadata {
        image: Some(std::sync::Arc::new(image)),
        scale,
        ..TaskMetadata::default()
    };
    let task = WorkerTask::image_upload(metadata, settings.clone(), None, ctx);
    manager.start(task, ctx);
}

/// `ClipboardUpload`: whatever the clipboard holds. Files go through the window first
/// when there are many (the window asks, then calls [`upload_files`]).
pub fn clipboard_upload(
    manager: &mut TaskManager,
    content: ClipboardContent,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    match content {
        ClipboardContent::Image(image, scale) => {
            process_image_upload(manager, image, scale, settings, ctx);
        }
        ClipboardContent::Text(text) => process_text_upload(manager, &text, settings, ctx),
        ClipboardContent::Files(files) => upload_files(manager, &files, settings, ctx),
    }
}

/// `UploadImageStream` / a data upload (the paste window's text as a named file).
pub fn upload_data(
    manager: &mut TaskManager,
    data_type: DataType,
    bytes: Vec<u8>,
    file_name: &str,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if bytes.is_empty() || file_name.is_empty() {
        return;
    }
    let task = WorkerTask::data_upload(data_type, bytes, file_name, settings.clone());
    manager.start(task, ctx);
}

/// `ShortenURL`.
pub fn shorten_url(
    manager: &mut TaskManager,
    url: &str,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if url.is_empty() {
        return;
    }
    manager.start(WorkerTask::url_shortener(url, settings.clone()), ctx);
}

/// `ShareURL`.
pub fn share_url(manager: &mut TaskManager, url: &str, settings: &TaskSettings, ctx: &TaskContext) {
    if url.is_empty() {
        return;
    }
    manager.start(WorkerTask::share_url(url, settings.clone()), ctx);
}

/// `DownloadAndUploadFile`.
pub fn download_and_upload(
    manager: &mut TaskManager,
    url: &str,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    download_file(manager, url, true, settings, ctx);
}

/// `DownloadFile`.
pub fn download_file(
    manager: &mut TaskManager,
    url: &str,
    upload: bool,
    settings: &TaskSettings,
    ctx: &TaskContext,
) {
    if url.is_empty() {
        return;
    }
    if let Some(task) = WorkerTask::download(url, upload, settings.clone(), ctx) {
        manager.start(task, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a framework of a Mac in it, a link to the folder above and one to a file
    /// elsewhere: each file once.
    #[cfg(unix)]
    #[test]
    fn links_in_a_folder_do_not_multiply_its_files() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let (folder, other) = (dir.path().join("folder"), dir.path().join("other.txt"));
        let kit = folder.join("Kit.framework");
        std::fs::create_dir_all(kit.join("Versions/A")).unwrap();
        std::fs::write(kit.join("Versions/A/Kit"), "binary").unwrap();
        std::fs::write(folder.join("read.me"), "text").unwrap();
        std::fs::write(&other, "text").unwrap();
        symlink("A", kit.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Kit", kit.join("Kit")).unwrap();
        symlink("..", kit.join("up")).unwrap();
        symlink(&folder, folder.join("again")).unwrap();
        symlink(&other, folder.join("elsewhere.txt")).unwrap();
        symlink("nowhere", folder.join("broken")).unwrap();
        let files = expand_paths(std::slice::from_ref(&folder));
        let names: Vec<_> = files
            .iter()
            .map(|f| f.strip_prefix(&folder).unwrap().to_string_lossy())
            .collect();
        assert_eq!(
            names,
            ["Kit.framework/Versions/A/Kit", "elsewhere.txt", "read.me"]
        );

        // The folder itself through a link is that folder.
        let link = dir.path().join("link");
        symlink(&folder, &link).unwrap();
        assert_eq!(expand_paths(&[link]).len(), 3);
    }

    #[test]
    fn folders_expand_to_every_file_inside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("one.txt"), "1").unwrap();
        std::fs::write(dir.path().join("a/two.txt"), "2").unwrap();
        std::fs::write(dir.path().join("a/b/three.txt"), "3").unwrap();
        let files = expand_paths(&[dir.path().to_path_buf()]);
        assert_eq!(files.len(), 3);
        // What the system keeps in a folder is not the person's.
        for hidden in ["a/.DS_Store", "a/._two.txt", "Thumbs.db", "Desktop.ini"] {
            std::fs::write(dir.path().join(hidden), "x").unwrap();
        }
        assert_eq!(expand_paths(&[dir.path().to_path_buf()]), files);
        // Sent by itself it is.
        let own = dir.path().join("Desktop.ini");
        assert_eq!(expand_paths(std::slice::from_ref(&own)), [own]);
        assert!(needs_confirmation(11, true));
        assert!(!needs_confirmation(11, false));
        assert!(!needs_confirmation(10, true));
    }
}
