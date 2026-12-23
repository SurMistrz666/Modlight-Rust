//! One task from start to end (`WorkerTask`): what it is made from, the work before the
//! upload, the upload with its retries and its hand-over to the offline queue, and the
//! work after it. Runs on the background runtime; every window it needs is a question
//! sent to the app and awaited (see `host.rs`), where upstream blocks its thread.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio_util::sync::CancellationToken;

use crate::density;
use crate::l10n::{Arg, format, port, s, t};
use crate::messages;
use crate::tasks::context::TaskContext;
use crate::tasks::copies;
use crate::tasks::custom;
use crate::tasks::gate;
use crate::tasks::host::{
    CopyChoice, MessageIcon, TaskAnswer, TaskEffect, TaskEvent, TaskQuestion,
};
use crate::tasks::info::{DataType, TaskInfo, TaskJob, TaskMetadata, TaskStatus, UploadResult};
use crate::tasks::naming;
use crate::tasks::settings::{AfterCaptureTasks, AfterUploadTasks, TaskSettings};
use crate::tasks::uploader;
use crate::upload::queue::{LiveSession, QueueAccount, TakeOver};

/// The bytes a task uploads (`WorkerTask.Data`): a file it reads, or bytes in memory.
#[derive(Clone, Debug)]
pub enum TaskData {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

impl TaskData {
    pub fn len(&self) -> u64 {
        match self {
            TaskData::File(path) => std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            TaskData::Bytes(bytes) => bytes.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> std::io::Result<Vec<u8>> {
        match self {
            TaskData::File(path) => std::fs::read(path),
            TaskData::Bytes(bytes) => Ok(bytes.as_ref().clone()),
        }
    }
}

/// What a task's window and the task list read; written by the task as it runs.
#[derive(Clone, Debug)]
pub struct TaskState {
    pub info: TaskInfo,
    pub status: TaskStatus,
    pub stop_requested: bool,
    pub early_url_copied: bool,
    pub keep_image: bool,
    /// The bytes to upload, while the task holds them.
    pub data: Option<TaskData>,
    /// The text of a text task.
    pub text: Option<String>,
    /// The picture of an image task.
    pub image: Option<Arc<image::RgbaImage>>,
    /// The server's status on the last attempt, `None` when nothing answered: what the
    /// offline queue decides on.
    pub last_answer: Option<u16>,
    /// The resumable session a large upload left on the server, for the next attempt or
    /// the offline queue to carry on from.
    pub live_session: Option<LiveSession>,
    /// Who was signed in when the upload began: its retries, its short link and the
    /// offline queue go to them, whoever signs in meanwhile.
    pub account: Option<QueueAccount>,
    /// The folder My space was showing when the task was made, not when its turn came.
    pub shown_folder: Option<String>,
    /// The app is about to close ([`WorkerTask::leave`]).
    pub leaving: bool,
    /// The offline queue has the upload now: it ended like a stopped one, but nobody
    /// stopped it, and what becomes of it is the queue's to tell.
    pub handed_over: bool,
    /// The task's file is the one the person gave ("Process images during file upload"),
    /// and not the picture made of it, which is in memory only.
    pub file_is_source: bool,
}

impl TaskState {
    /// The Modlight folder the upload is aimed at; `None`: the account's default.
    pub fn aimed_at(&self) -> Option<String> {
        let settings = &self.info.settings;
        settings
            .names_folder()
            .or_else(|| self.shown_folder.clone())
    }
}

/// One task, as the task list holds it.
#[derive(Clone)]
pub struct WorkerTask {
    pub id: u64,
    shared: Arc<Mutex<TaskState>>,
    /// Stops the transfer in flight (`uploader.StopUpload`).
    upload_cancel: CancellationToken,
}

impl std::fmt::Debug for WorkerTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerTask").field("id", &self.id).finish()
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl WorkerTask {
    fn new(settings: TaskSettings) -> WorkerTask {
        WorkerTask {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            shared: Arc::new(Mutex::new(TaskState {
                info: TaskInfo::new(settings),
                status: TaskStatus::InQueue,
                stop_requested: false,
                early_url_copied: false,
                keep_image: false,
                data: None,
                text: None,
                image: None,
                last_answer: None,
                live_session: None,
                account: None,
                shown_folder: crate::upload::target::current(),
                leaving: false,
                handed_over: false,
                file_is_source: false,
            })),
            upload_cancel: CancellationToken::new(),
        }
    }

    /// A copy of what the task is now.
    pub fn snapshot(&self) -> TaskState {
        self.lock().clone()
    }

    pub fn status(&self) -> TaskStatus {
        self.lock().status
    }

    pub fn info(&self) -> TaskInfo {
        self.lock().info.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.status().is_busy()
    }

    pub fn is_working(&self) -> bool {
        self.status().is_working()
    }

    pub fn stop_requested(&self) -> bool {
        self.lock().stop_requested
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TaskState> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read or change the task's state (the worker, and fixtures that draw a task).
    pub fn with<R>(&self, f: impl FnOnce(&mut TaskState) -> R) -> R {
        f(&mut self.lock())
    }

    // ------------------------------------------------------------------ constructors

    /// `CreateHistoryTask`: a finished upload restored from the recent list.
    pub fn history(recent: &crate::tasks::recent::RecentTask) -> WorkerTask {
        let task = WorkerTask::new(TaskSettings::default());
        task.with(|s| {
            s.status = TaskStatus::History;
            s.info.set_file_path(&recent.file_path);
            s.info.file_name = recent.file_name();
            s.info.result.url = recent.url.clone();
            s.info.result.thumbnail_url = recent.thumbnail_url.clone();
            s.info.result.deletion_url = recent.deletion_url.clone();
            s.info.result.shortened_url = recent.shortened_url.clone();
            s.info.task_end_time = Some(recent.time);
        });
        task
    }

    /// `CreateDataUploaderTask`.
    pub fn data_upload(
        data_type: DataType,
        bytes: Vec<u8>,
        file_name: &str,
        settings: TaskSettings,
    ) -> WorkerTask {
        let task = WorkerTask::new(settings);
        task.with(|s| {
            s.info.job = TaskJob::DataUpload;
            s.info.data_type = data_type;
            s.info.file_name = file_name.to_string();
            s.data = Some(TaskData::Bytes(Arc::new(bytes)));
        });
        task
    }

    /// `CreateFileUploaderTask`. `None` when the file cannot be read.
    pub fn file_upload(
        path: &Path,
        settings: TaskSettings,
        ctx: &TaskContext,
    ) -> Option<WorkerTask> {
        let task = WorkerTask::new(settings);
        let path_text = path.to_string_lossy().into_owned();
        let mut failed = None;
        task.with(|s| {
            s.info.set_file_path(&path_text);
            s.info.data_type = naming::find_data_type(&path_text, &s.info.settings);
            if s.info.settings.upload_settings.file_upload_use_name_pattern {
                let ext = naming::extension(&path_text);
                s.info.file_name = ctx.file_name(&s.info.settings, Some(&ext), None);
            }
            if s.info
                .settings
                .advanced_settings
                .process_images_during_file_upload
                && s.info.data_type == DataType::Image
            {
                s.info.job = TaskJob::Job;
                match crate::image_decode::open(path) {
                    Ok(picture) => {
                        let picture = Arc::new(picture.into_rgba8());
                        s.info.metadata.scale = density::of_file(path);
                        s.info.metadata.image = Some(picture.clone());
                        s.image = Some(picture);
                        s.file_is_source = true;
                    }
                    Err(error) => failed = Some(messages::picture(&error)),
                }
            } else {
                s.info.job = TaskJob::FileUpload;
                match std::fs::File::open(path) {
                    Ok(_) => s.data = Some(TaskData::File(path.to_path_buf())),
                    Err(error) => failed = Some(messages::io(&error)),
                }
            }
        });
        if let Some(error) = failed {
            // `e.ShowError()`: a message box, and no task.
            ctx.channel.effect(TaskEffect::MessageBox {
                text: format!("{}\n{error}", path.display()),
                title: "Modlight".into(),
                icon: MessageIcon::Error,
            });
            return None;
        }
        Some(task)
    }

    /// `CreateFileJobTask`: a recording (or another finished file) through the
    /// after-capture work and, when that includes uploading, the upload.
    pub fn file_job(
        path: &Path,
        metadata: TaskMetadata,
        settings: TaskSettings,
        custom_file_name: Option<&str>,
        ctx: &TaskContext,
    ) -> Option<WorkerTask> {
        let task = WorkerTask::new(settings);
        let path_text = path.to_string_lossy().into_owned();
        let upload = task.with(|s| {
            s.info.set_file_path(&path_text);
            s.info.data_type = naming::find_data_type(&path_text, &s.info.settings);
            let ext = naming::extension(&path_text);
            if let Some(name) = custom_file_name.filter(|n| !n.is_empty()) {
                s.info.file_name = naming::append_extension(name, &ext);
            } else if s.info.settings.upload_settings.file_upload_use_name_pattern {
                s.info.file_name = ctx.file_name(&s.info.settings, Some(&ext), None);
            }
            s.info.metadata = metadata;
            s.info.job = TaskJob::Job;
            s.info.is_upload_job()
        });
        if upload {
            if std::fs::File::open(path).is_err() {
                return None;
            }
            task.with(|s| s.data = Some(TaskData::File(path.to_path_buf())));
        }
        Some(task)
    }

    /// `CreateImageUploaderTask`.
    pub fn image_upload(
        metadata: TaskMetadata,
        settings: TaskSettings,
        custom_file_name: Option<&str>,
        ctx: &TaskContext,
    ) -> WorkerTask {
        let task = WorkerTask::new(settings);
        task.with(|s| {
            s.info.job = TaskJob::Job;
            s.info.data_type = DataType::Image;
            s.info.file_name = match custom_file_name.filter(|n| !n.is_empty()) {
                Some(name) => naming::append_extension(name, "bmp"),
                None => ctx.file_name(&s.info.settings, Some("bmp"), Some(&metadata)),
            };
            s.image = metadata.image.clone();
            s.info.metadata = metadata;
        });
        task
    }

    /// `CreateTextUploaderTask`.
    pub fn text_upload(text: &str, settings: TaskSettings, ctx: &TaskContext) -> WorkerTask {
        let task = WorkerTask::new(settings);
        task.with(|s| {
            s.info.job = TaskJob::TextUpload;
            s.info.data_type = DataType::Text;
            let extension = s
                .info
                .settings
                .advanced_settings
                .text_file_extension
                .clone();
            s.info.file_name = ctx.file_name(&s.info.settings, Some(&extension), None);
            s.text = Some(text.to_string());
        });
        task
    }

    /// `CreateURLShortenerTask`.
    pub fn url_shortener(url: &str, settings: TaskSettings) -> WorkerTask {
        let task = WorkerTask::new(settings);
        task.with(|s| {
            s.info.job = TaskJob::ShortenUrl;
            s.info.data_type = DataType::Url;
            s.info.file_name = format(
                t(s::UploadTask_CreateURLShortenerTask_Shorten_URL___0__),
                &[Arg::from("Modlight")],
            );
            s.info.result.url = url.to_string();
        });
        task
    }

    /// `CreateShareURLTask`.
    pub fn share_url(url: &str, settings: TaskSettings) -> WorkerTask {
        let task = WorkerTask::new(settings);
        task.with(|s| {
            s.info.job = TaskJob::ShareUrl;
            s.info.data_type = DataType::Url;
            let service =
                uploader::sharing_service_name(s.info.settings.url_sharing_service_destination);
            s.info.file_name = format(
                t(s::UploadTask_CreateShareURLTask_Share_URL___0__),
                &[Arg::from(service)],
            );
            s.info.result.url = url.to_string();
        });
        task
    }

    /// `CreateDownloadTask`. `None` when no file name can be made from the address.
    pub fn download(
        url: &str,
        upload: bool,
        settings: TaskSettings,
        ctx: &TaskContext,
    ) -> Option<WorkerTask> {
        let task = WorkerTask::new(settings);
        let mut ok = true;
        task.with(|s| {
            s.info.job = if upload {
                TaskJob::DownloadUpload
            } else {
                TaskJob::Download
            };
            let mut file_name = naming::file_name_from_url(url);
            if s.info.settings.upload_settings.file_upload_use_name_pattern {
                let ext = naming::extension(&file_name);
                file_name = ctx.file_name(&s.info.settings, Some(&ext), None);
            }
            if file_name.is_empty() {
                ok = false;
                return;
            }
            s.info.data_type = naming::find_data_type(&file_name, &s.info.settings);
            s.info.file_name = file_name;
            s.info.result.url = url.to_string();
        });
        ok.then_some(task)
    }

    // ------------------------------------------------------------------ control

    /// `Start`: only a queued task that nobody stopped.
    pub fn start(&self, ctx: &TaskContext) {
        let job = {
            let mut s = self.lock();
            if s.status != TaskStatus::InQueue || s.stop_requested {
                return;
            }
            s.info.task_start_time = Some(Utc::now());
            // `Prepare`.
            s.status = TaskStatus::Preparing;
            s.info.status = match s.info.job {
                TaskJob::Job | TaskJob::TextUpload => t(s::UploadTask_Prepare_Preparing),
                _ => t(s::UploadTask_Prepare_Starting),
            }
            .to_string();
            s.info.job
        };
        let _ = job;
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
        let task = self.clone();
        let ctx = ctx.clone();
        ctx.runtime.clone().spawn(async move {
            task.thread_do_work(&ctx).await;
            task.on_task_completed(&ctx);
        });
    }

    /// `Stop`.
    pub fn stop(&self, ctx: &TaskContext) {
        let status = self.with(|s| {
            s.stop_requested = true;
            let status = s.status;
            // In one go with the look at it: the task may end at any moment, and does as
            // soon as it hears of the stop. What has ended is not "Stopping...".
            if matches!(status, TaskStatus::Preparing | TaskStatus::Working) {
                s.status = TaskStatus::Stopping;
                s.info.status = t(s::UploadTask_Stop_Stopping).to_string();
            }
            status
        });
        match status {
            TaskStatus::InQueue => {
                self.skip_upload();
                self.on_task_completed(ctx);
            }
            TaskStatus::Preparing | TaskStatus::Working => {
                ctx.channel.event(self.id, TaskEvent::StatusChanged);
                self.upload_cancel.cancel();
            }
            _ => {}
        }
    }

    /// The app is about to close: what this task was sending goes to the offline queue,
    /// which carries on with it the next time the app runs. Not upstream, where an upload
    /// that was under way was gone with the app. A task still waiting for its turn does
    /// what comes before the upload, a capture is saved by that, and queues the rest.
    pub fn leave(&self, ctx: &TaskContext) {
        let waiting = self.with(|s| {
            s.leaving = true;
            s.status == TaskStatus::InQueue
        });
        self.upload_cancel.cancel();
        if waiting {
            self.start(ctx);
        }
    }

    // ------------------------------------------------------------------ the work

    async fn thread_do_work(&self, ctx: &TaskContext) {
        self.create_task_reference(ctx);

        // Asked before the capture work, answered after it: with no account, the only
        // chance to make sure a capture survives is to turn the local save on before
        // the work writes it. The sign-in window itself comes later, in the upload.
        let signed_out = {
            let info = self.info();
            // Only the file's own upload: one that goes to a custom uploader goes there
            // signed in or not.
            gate::uploads_to_modlight(&info) && ctx.credential().is_none()
        };
        if signed_out {
            self.with(|s| gate::keep_locally(&mut s.info));
        }

        let ok = self.do_thread_job(ctx).await;
        if !ok {
            self.with(|s| s.stop_requested = true);
        }
        if self.lock().image.is_some() {
            ctx.channel.event(self.id, TaskEvent::ImageReady);
        }

        let mut uploaded = false;
        if !self.stop_requested() {
            let is_upload_job = self.lock().info.is_upload_job();
            if is_upload_job && ctx.is_upload_allowed() {
                uploaded = self.do_upload_job(ctx).await;
            } else {
                self.skip_upload();
            }
        }

        // `finally`.
        let (early, stop, url_empty, delete) = self.with(|s| {
            s.keep_image = s.image.is_some()
                && s.info
                    .settings
                    .general_settings
                    .show_toast_notification_after_task_completed;
            s.data = None;
            let settings = &s.info.settings;
            let delete = (s.info.job == TaskJob::Job
                || (s.info.job == TaskJob::FileUpload
                    && settings
                        .advanced_settings
                        .use_after_capture_tasks_during_file_upload))
                && settings
                    .after_capture_job
                    .has(AfterCaptureTasks::DeleteFile)
                // Not upstream: "Delete file locally" waits for the file to be safely up
                // (what `KeepLocally` and `TryTakeOver` say the flag means). A task meant
                // to upload that did not (failed, refused, stopped, cancelled, uploads
                // switched off) keeps its file to try again; one with no upload step
                // deletes it as before.
                && (!s.info.is_upload_job() || uploaded)
                && !s.info.file_path().is_empty()
                && Path::new(s.info.file_path()).is_file();
            (
                s.early_url_copied,
                s.stop_requested,
                s.info.result.url.is_empty(),
                delete.then(|| PathBuf::from(s.info.file_path())),
            )
        });
        if early && (stop || url_empty) {
            ctx.channel.effect(TaskEffect::ClearClipboard);
        }
        if let Some(path) = delete
            && let Err(error) = std::fs::remove_file(&path)
        {
            log::warn!("Modlight: the file could not be deleted after upload: {error}");
        }

        let (stop, expected, is_error, url_empty) = self.with(|s| {
            (
                s.stop_requested,
                s.info.result.is_url_expected,
                s.info.result.is_error(),
                s.info.result.url.is_empty(),
            )
        });
        if !stop && expected && !is_error {
            if url_empty {
                self.with(|s| {
                    s.info
                        .result
                        .errors
                        .add(t(s::UploadTask_ThreadDoWork_URL_is_empty_))
                });
            } else {
                self.do_after_upload_jobs(ctx).await;
            }
        }
    }

    /// The upload does not take place, and no link is expected of it.
    fn skip_upload(&self) {
        self.with(|s| {
            s.info.result.is_url_expected = false;
            // Not upstream: the address a task was given to shorten or share is no result
            // of it. It was told and written into the history as one.
            if matches!(s.info.job, TaskJob::ShortenUrl | TaskJob::ShareUrl) {
                s.info.result.url.clear();
            }
        });
    }

    /// Where this one file is going, decided once (`CreateTaskReferenceHelper`): what
    /// the task was told, else the folder the upload settings name, else the folder My
    /// space is standing in.
    fn create_task_reference(&self, ctx: &TaskContext) {
        // Whether it goes to a custom uploader is decided here too: what the settings say
        // now, unless the task is for Modlight.
        let custom = ctx.custom_uploaders();
        self.with(|s| {
            s.info.custom_uploaders = custom.filter(|_| !s.info.settings.targets_modlight_only());
            if s.info.job == TaskJob::ShortenUrl
                && let Some(target) = s.info.custom_shortener()
            {
                s.info.file_name = format(
                    t(s::UploadTask_CreateURLShortenerTask_Shorten_URL___0__),
                    &[Arg::from(target.name())],
                );
            }
            s.info.modlight_folder_id = s.aimed_at();
        });
    }

    async fn do_thread_job(&self, ctx: &TaskContext) -> bool {
        let (is_upload, auto_clear, job) = self.with(|s| {
            (
                s.info.is_upload_job(),
                s.info.settings.advanced_settings.auto_clear_clipboard,
                s.info.job,
            )
        });
        if is_upload && auto_clear {
            ctx.channel.effect(TaskEffect::ClearClipboard);
        }

        if matches!(job, TaskJob::Download | TaskJob::DownloadUpload) {
            if !self
                .download_from_url(job == TaskJob::DownloadUpload, ctx)
                .await
            {
                return false;
            }
            if job == TaskJob::Download {
                return true;
            }
        }

        let (text_present, use_after_capture) = self.with(|s| {
            (
                s.text.as_ref().is_some_and(|t| !t.is_empty()),
                s.info
                    .settings
                    .advanced_settings
                    .use_after_capture_tasks_during_file_upload,
            )
        });
        if job == TaskJob::Job {
            if !self.do_after_capture_jobs(ctx).await {
                return false;
            }
            self.do_file_jobs(ctx).await;
        } else if job == TaskJob::TextUpload && text_present {
            self.do_text_jobs(ctx).await;
        } else if job == TaskJob::FileUpload && use_after_capture {
            self.do_file_jobs(ctx).await;
        }

        // `DoOCR`: the picture's text (the window, or straight to the clipboard).
        let (ocr, image, data_type, settings) = self.with(|s| {
            (
                s.info
                    .settings
                    .after_capture_job
                    .has(AfterCaptureTasks::DoOCR),
                s.image.clone(),
                s.info.data_type,
                s.info.settings.clone(),
            )
        });
        if ocr
            && data_type == DataType::Image
            && let Some(image) = image
        {
            ctx.channel
                .effect(TaskEffect::Ocr(image, Box::new(settings)));
        }
        true
    }

    /// The picture as the editor or the effects left it, and how dense it is now.
    fn picture_changed(&self, picture: &Arc<image::RgbaImage>) {
        self.with(|s| {
            if let Some(before) = &s.image {
                let (before, after) = (before.dimensions(), picture.dimensions());
                let metadata = &mut s.info.metadata;
                metadata.scale = density::after_change(metadata.scale, before, after);
            }
            s.image = Some(picture.clone());
        });
    }

    /// Not upstream: what the text of a capture gives away is covered before anything else is
    /// done (`ImageSettings::cover_private_data`), so that no window, file, program or server
    /// gets the picture as it was. One that could not be read, or whose task was stopped before
    /// it was, is saved on this computer and goes nowhere.
    async fn cover_private_data(&self, ctx: &TaskContext) {
        let image = self.with(|s| {
            let wanted = s.info.settings.image_settings.cover_private_data;
            let image = s
                .image
                .clone()
                .filter(|_| wanted && s.info.metadata.captured)?;
            let doing = t(port::PrivateDataLooking).to_string();
            Some((image, std::mem::replace(&mut s.info.status, doing)))
        });
        let Some((image, before)) = image else {
            return;
        };
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
        let question = TaskQuestion::CoverPrivateData(image);
        let answer = self.unless_ended(ctx.channel.ask(self.id, question));
        let found = match answer.await.flatten() {
            Some(TaskAnswer::Covered(found)) => found,
            _ => Err(String::new()),
        };
        match found {
            Ok(Some((covered, kinds))) => {
                self.picture_changed(&covered);
                self.with(|s| {
                    s.info.metadata.image = Some(covered);
                    s.info.metadata.covered = Some(kinds);
                });
            }
            Ok(None) => {}
            Err(error) => self.with(|s| {
                s.info.settings.after_capture_job = AfterCaptureTasks::SaveImageToFile;
                let text = format(t(port::PrivateDataNotCovered), &[Arg::from(error)]);
                s.info.result.errors.add(text.trim_end());
            }),
        }
        self.with(|s| {
            if s.status == TaskStatus::Preparing {
                s.info.status = before;
            }
        });
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
    }

    async fn do_after_capture_jobs(&self, ctx: &TaskContext) -> bool {
        self.cover_private_data(ctx).await;
        let Some(image) = self.lock().image.clone() else {
            return true;
        };
        let (settings, file_name, metadata) = self.with(|s| {
            (
                s.info.settings.clone(),
                s.info.file_name.clone(),
                s.info.metadata.clone(),
            )
        });
        let job = settings.after_capture_job;

        let mut image = image;
        // `TaskHelpers.BeautifyImage`: the editor with the Background panel open; closing
        // it without a picture ends the task.
        if job.has(AfterCaptureTasks::BeautifyImage) {
            match ctx
                .channel
                .ask(self.id, TaskQuestion::Beautify(image.clone()))
                .await
            {
                Some(TaskAnswer::Annotated(Some(beautified))) => {
                    image = beautified;
                    self.picture_changed(&image);
                }
                _ => return false,
            }
        }
        // `TaskHelpers.ApplyImageEffects`: the host applies the preset (and shows the Image
        // effects window first when the task asks for it); no picture ends the task.
        if job.has(AfterCaptureTasks::AddImageEffects) {
            match ctx
                .channel
                .ask(
                    self.id,
                    TaskQuestion::ImageEffects(image.clone(), Box::new(settings.clone())),
                )
                .await
            {
                Some(TaskAnswer::Annotated(Some(applied))) => {
                    image = applied;
                    self.picture_changed(&image);
                }
                _ => {
                    log::warn!("Error: Applying image effects resulted empty image.");
                    return false;
                }
            }
        }
        if job.has(AfterCaptureTasks::AnnotateImage) {
            // `TaskHelpers.AnnotateImage`: the editor, waited for; closing it without a
            // picture ends the task.
            match ctx
                .channel
                .ask(self.id, TaskQuestion::Annotate(image.clone()))
                .await
            {
                Some(TaskAnswer::Annotated(Some(annotated))) => {
                    image = annotated;
                    self.picture_changed(&image);
                }
                _ => return false,
            }
        }
        let scale = self.with(|s| s.info.metadata.scale);
        if job.has(AfterCaptureTasks::CopyImageToClipboard) {
            ctx.channel
                .effect(TaskEffect::CopyImage(image.clone(), scale));
            log::info!("Image copied to clipboard.");
        }
        if job.has(AfterCaptureTasks::PinToScreen) {
            ctx.channel.effect(TaskEffect::PinToScreen(
                image.clone(),
                scale,
                Box::new(settings.clone()),
            ));
        }
        if job.has(AfterCaptureTasks::SendImageToPrinter) {
            ctx.channel.effect(TaskEffect::PrintImage(image.clone()));
        }

        self.with(|s| s.info.metadata.image = Some(image.clone()));

        if job.has(AfterCaptureTasks::SaveImageToFile)
            || job.has(AfterCaptureTasks::SaveImageToFileWithDialog)
            || job.has(AfterCaptureTasks::DoOCR)
            || job.has(AfterCaptureTasks::UploadImageToHost)
            || job.has(AfterCaptureTasks::AnalyzeImage)
            // Not upstream, where the thumbnail alone was not made.
            || job.has(AfterCaptureTasks::SaveThumbnailImageToFile)
        {
            let mut prepared =
                crate::tasks::image::prepare_image(&image, &settings, ctx.png_strip_color_space());
            density::write(&mut prepared.bytes, scale);
            let file_name = naming::change_extension(&file_name, prepared.format.extension());
            self.with(|s| {
                s.data = Some(TaskData::Bytes(Arc::new(prepared.bytes.clone())));
                s.info.file_name = file_name.clone();
            });

            if job.has(AfterCaptureTasks::SaveImageToFile)
                || job.has(AfterCaptureTasks::AnalyzeImage)
            {
                let folder = ctx.screenshots_folder(&settings, Some(&metadata));
                if let Some(path) = self
                    .handle_exists_file(&folder.join(&file_name), &settings, ctx)
                    .await
                {
                    // `Info.FilePath = filePath` names the task after the file too, so a
                    // name chosen in the file-exists window is the one uploaded.
                    self.with(|s| s.info.set_file_path(&path.to_string_lossy()));
                    match write_file(&path, &prepared.bytes) {
                        Ok(()) => {
                            self.with(|s| s.file_is_source = false);
                            log::info!("Image saved to file: {}", path.display());
                        }
                        Err(error) => ctx.channel.effect(TaskEffect::MessageBox {
                            text: format!(
                                "{}\n\"{}\"\n\n{}",
                                t(s::ImageData_Write_Error_Message),
                                path.display(),
                                messages::io(&error)
                            ),
                            title: format!("Modlight - {}", t(s::Error)),
                            icon: MessageIcon::Error,
                        }),
                    }
                }
            }

            if job.has(AfterCaptureTasks::SaveImageToFileWithDialog) {
                let folder = ctx.screenshots_folder(&settings, Some(&metadata));
                // Upstream asks again when writing fails; the panel is asked once per
                // failure the same way, with the name just chosen (`sfd.FileName =
                // Info.FileName`, which the chosen path renamed).
                loop {
                    let file_name = self.lock().info.file_name.clone();
                    let answer = ctx
                        .channel
                        .ask(
                            self.id,
                            TaskQuestion::SaveAs {
                                folder: folder.clone(),
                                file_name: file_name.clone(),
                            },
                        )
                        .await;
                    let Some(TaskAnswer::SaveAs(Some(path))) = answer else {
                        break;
                    };
                    self.with(|s| s.info.set_file_path(&path.to_string_lossy()));
                    match write_file(&path, &prepared.bytes) {
                        Ok(()) => {
                            self.with(|s| s.file_is_source = false);
                            log::info!("Image saved to file with dialog: {}", path.display());
                            break;
                        }
                        Err(error) => {
                            log::warn!("Modlight: the image could not be saved: {error}");
                        }
                    }
                }
            }

            if job.has(AfterCaptureTasks::SaveThumbnailImageToFile) {
                let (folder, name) = {
                    let path = self.lock().info.file_path().to_string();
                    if path.is_empty() {
                        (
                            ctx.screenshots_folder(&settings, Some(&metadata)),
                            file_name.clone(),
                        )
                    } else {
                        let path = PathBuf::from(path);
                        (
                            path.parent().map(Path::to_path_buf).unwrap_or_default(),
                            path.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                    }
                };
                if let Some(path) = self
                    .create_thumbnail(&image, &folder, &name, &settings, ctx)
                    .await
                {
                    log::info!("Thumbnail saved to file: {}", path.display());
                    self.with(|s| s.info.thumbnail_file_path = path.to_string_lossy().into_owned());
                }
            }
        }
        true
    }

    /// `TaskHelpers.CreateThumbnail`.
    async fn create_thumbnail(
        &self,
        image: &image::RgbaImage,
        folder: &Path,
        file_name: &str,
        settings: &TaskSettings,
        ctx: &TaskContext,
    ) -> Option<PathBuf> {
        let images = &settings.image_settings;
        let wants = (images.thumbnail_width > 0 || images.thumbnail_height > 0)
            && (!images.thumbnail_check_size
                || (image.width() as i64 > images.thumbnail_width
                    && image.height() as i64 > images.thumbnail_height));
        if !wants {
            return None;
        }
        let stem = Path::new(file_name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut name = format!("{stem}{}.jpg", images.thumbnail_name);
        // Not upstream: without a suffix the thumbnail of a JPEG has the name of the
        // picture just saved, and with "Overwrite" it took the picture's place.
        let saved = !self.lock().info.file_path().is_empty();
        if saved && name.eq_ignore_ascii_case(file_name) {
            name = format!("{stem}-thumbnail.jpg");
        }
        let path = self
            .handle_exists_file(&folder.join(name), settings, ctx)
            .await?;
        let written = crate::tasks::image::thumbnail_jpeg(
            image,
            images.thumbnail_width,
            images.thumbnail_height,
        )
        .is_some_and(|bytes| write_file(&path, &bytes).is_ok());
        if !written {
            drop_empty(&path);
            return None;
        }
        Some(path)
    }

    async fn do_file_jobs(&self, ctx: &TaskContext) {
        let (path, settings) =
            self.with(|s| (s.info.file_path().to_string(), s.info.settings.clone()));
        let job = settings.after_capture_job;
        if path.is_empty() || !Path::new(&path).is_file() {
            // Not upstream, where nothing happened: a scan needs the picture, not a file.
            let picture = self.with(|s| s.image.clone());
            if job.has(AfterCaptureTasks::ScanQRCode)
                && let Some(picture) = picture
            {
                ctx.channel.effect(TaskEffect::ScanQrCodeIn(picture));
            }
            return;
        }
        let mut path = path;
        // Not upstream: an action needs the picture's own file, as it does after a capture.
        // On the person's file it brought the original back, which then was uploaded.
        let is_source = self.with(|s| s.file_is_source);
        if job.has(AfterCaptureTasks::PerformActions) && !is_source {
            let actions: Vec<_> = settings
                .external_programs
                .iter()
                .filter(|p| p.is_active)
                .cloned()
                .collect();
            if !actions.is_empty() {
                let file_name = self.lock().info.file_name.clone();
                let overwrite = settings.image_settings.file_exist_action
                    == crate::tasks::settings::FileExistAction::Overwrite;
                let mut modified = false;
                for action in actions {
                    // Waited for on a thread of its own, which nothing else needs and a
                    // closing app does not wait for: it may take as long as a person has
                    // the picture open in another app.
                    let input = PathBuf::from(&path);
                    let (done, mut ran) = tokio::sync::oneshot::channel();
                    std::thread::spawn(move || done.send(action.run(&input, overwrite)));
                    let ended = match self.unless_ended(&mut ran).await {
                        Some(ended) => ended,
                        // The program goes on, the stopped task does not.
                        None if self.stop_requested() => return,
                        None => ran.await,
                    };
                    match ended.unwrap_or(Ok(None)) {
                        Ok(Some(result)) => {
                            modified = true;
                            path = result.path.to_string_lossy().into_owned();
                            if let Some(input) = result.pending_delete {
                                let _ = std::fs::remove_file(input);
                            }
                        }
                        Ok(None) => {}
                        // The task goes on with the file as it is.
                        Err(text) => {
                            log::warn!("{text}");
                            ctx.channel.effect(TaskEffect::ShowNotificationTip {
                                text,
                                title: "Modlight".into(),
                                duration_ms: None,
                            });
                        }
                    }
                }
                if modified {
                    let extension =
                        crate::names::file_helpers::get_file_name_extension(&path, false);
                    let name = crate::names::file_helpers::change_file_name_extension(
                        &file_name, &extension,
                    );
                    self.with(|s| {
                        s.info.set_file_path(&path);
                        s.info.file_name = name;
                        // `LoadFileStream`: the upload reads the program's output.
                        s.data = Some(TaskData::File(PathBuf::from(&path)));
                    });
                }
            }
        }
        if job.has(AfterCaptureTasks::CopyFileToClipboard) {
            ctx.channel
                .effect(TaskEffect::CopyFile(PathBuf::from(&path)));
        } else if job.has(AfterCaptureTasks::CopyFilePathToClipboard) {
            ctx.channel.effect(TaskEffect::CopyText(path.clone()));
        } else if job.has(AfterCaptureTasks::CopyFolderPathToClipboard) {
            let folder = Path::new(&path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            ctx.channel.effect(TaskEffect::CopyText(folder));
        }
        if job.has(AfterCaptureTasks::ShowInExplorer) {
            ctx.channel
                .effect(TaskEffect::RevealFile(PathBuf::from(&path)));
        }
        let is_image = self.with(|s| s.info.data_type == DataType::Image);
        if job.has(AfterCaptureTasks::AnalyzeImage) && is_image {
            ctx.channel.effect(TaskEffect::AnalyzeImage(
                PathBuf::from(&path),
                Box::new(self.with(|s| s.info.settings.clone())),
            ));
        }
        if job.has(AfterCaptureTasks::ScanQRCode) && is_image {
            ctx.channel
                .effect(TaskEffect::ScanQrCode(PathBuf::from(&path)));
        }
    }

    async fn do_text_jobs(&self, ctx: &TaskContext) {
        let (settings, file_name, text) = self.with(|s| {
            (
                s.info.settings.clone(),
                s.info.file_name.clone(),
                s.text.clone().unwrap_or_default(),
            )
        });
        if settings.advanced_settings.text_task_save_as_file {
            let folder = ctx.screenshots_folder(&settings, None);
            if let Some(path) = self
                .handle_exists_file(&folder.join(&file_name), &settings, ctx)
                .await
            {
                // `File.WriteAllText(path, text, Encoding.UTF8)` writes a byte order mark;
                // the uploaded bytes below (`GetBytes`) do not carry one.
                let mut bytes = vec![0xEF, 0xBB, 0xBF];
                bytes.extend_from_slice(text.as_bytes());
                self.with(|s| s.info.set_file_path(&path.to_string_lossy()));
                match write_file(&path, &bytes) {
                    Ok(()) => {
                        log::info!("Text saved to file: {}", path.display());
                    }
                    Err(error) => log::warn!("Modlight: the text could not be saved: {error}"),
                }
            }
        }
        self.with(|s| s.data = Some(TaskData::Bytes(Arc::new(text.into_bytes()))));
    }

    /// `TaskHelpers.HandleExistsFile`: the path to write, or `None` to not write.
    ///
    /// Not upstream: a new name is taken at once, with an empty file. Two captures of one
    /// second (auto capture, two hotkeys) whose names have no more than the time in them
    /// both found the name free, and the second was written over the first. And a new name
    /// chosen in the window is looked at like the first one: nobody said that the file
    /// which has it already can go.
    async fn handle_exists_file(
        &self,
        path: &Path,
        settings: &TaskSettings,
        ctx: &TaskContext,
    ) -> Option<PathBuf> {
        use crate::tasks::settings::FileExistAction;
        let mut path = path.to_path_buf();
        loop {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                // Made, or a folder that cannot be written to: the write says so.
                _ => return Some(path),
            }
            return match settings.image_settings.file_exist_action {
                FileExistAction::Ask => {
                    let question = TaskQuestion::FileExists { path: path.clone() };
                    match ctx.channel.ask(self.id, question).await {
                        Some(TaskAnswer::FileExists(Some(chosen))) if chosen != path => {
                            path = chosen;
                            continue;
                        }
                        Some(TaskAnswer::FileExists(answer)) => answer,
                        _ => None,
                    }
                }
                FileExistAction::Overwrite => Some(path),
                FileExistAction::UniqueName => Some(
                    naming::claim_file_path(&path)
                        .unwrap_or_else(|_| naming::unique_file_path(&path)),
                ),
                FileExistAction::Cancel => None,
            };
        }
    }

    async fn download_from_url(&self, upload: bool, ctx: &TaskContext) -> bool {
        let (url, settings, mut file_name) = self.with(|s| {
            let url = s.info.result.url.trim().to_string();
            s.info.result.url.clear();
            (url, s.info.settings.clone(), s.info.file_name.clone())
        });
        if !settings.upload_settings.file_upload_use_name_pattern {
            let name = self.unless_ended(ctx.api.file_name_from_server(&url));
            let name = name.await.flatten().unwrap_or_default();
            let name = naming::sanitize_file_name(&name);
            if !name.is_empty() {
                file_name = name;
                self.with(|s| s.info.file_name = file_name.clone());
            }
        }
        let folder = ctx.screenshots_folder(&settings, None);
        let Some(path) = self
            .handle_exists_file(&folder.join(&file_name), &settings, ctx)
            .await
        else {
            // `Info.FilePath = null` clears the name as well.
            self.with(|s| s.info.set_file_path(""));
            return false;
        };
        self.with(|s| {
            s.info.set_file_path(&path.to_string_lossy());
            s.info.status = t(s::UploadTask_DownloadAndUpload_Downloading).to_string();
        });
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
        let download = ctx.api.download_url_to_file(&url, &path);
        match self.unless_ended(download).await {
            Some(Ok(())) => {
                if upload {
                    self.with(|s| s.data = Some(TaskData::File(path.clone())));
                }
                true
            }
            None => {
                drop_empty(&path);
                false
            }
            Some(Err(error)) => {
                drop_empty(&path);
                ctx.channel.effect(TaskEffect::MessageBox {
                    text: format(
                        t(s::UploadManager_DownloadAndUploadFile_Download_failed),
                        &[Arg::from(error)],
                    ),
                    title: "Modlight".into(),
                    icon: MessageIcon::Error,
                });
                false
            }
        }
    }

    /// `DoUploadJob`. Returns whether the file went up: an upload that ended without an
    /// error and with a link, not stopped, cancelled or handed to the queue.
    async fn do_upload_job(&self, ctx: &TaskContext) -> bool {
        let app = ctx.app_settings();
        if self.with(|s| s.leaving) {
            // Nobody is there to answer what would be asked first.
            let asks = self.with(|s| {
                let size = s.data.as_ref().map_or(0, TaskData::len);
                let settings = &s.info.settings;
                s.account = ctx.signed_in_account();
                (app.show_large_file_size_warning > 0 && size > app.large_file_bytes())
                    || settings
                        .after_capture_job
                        .has(AfterCaptureTasks::ShowBeforeUploadWindow)
            });
            if asks || !self.hand_over_to_queue(ctx) {
                self.keep_what_failed(ctx);
                self.skip_upload();
            }
            return false;
        }
        if app.show_large_file_size_warning > 0 {
            let (size, name) = self.with(|s| {
                (
                    s.data.as_ref().map(TaskData::len).unwrap_or(0),
                    s.info.file_name.clone(),
                )
            });
            if size > app.large_file_bytes() {
                let question = TaskQuestion::LargeFile {
                    file_name: name,
                    size,
                };
                let answer = self.unless_ended(ctx.channel.ask(self.id, question)).await;
                if answer.is_none() && self.left_unanswered(ctx) {
                    return false;
                }
                let (should_continue, dont_show_again) = match answer.flatten() {
                    Some(TaskAnswer::LargeFile {
                        should_continue,
                        dont_show_again,
                    }) => (should_continue, dont_show_again),
                    _ => (false, false),
                };
                if dont_show_again {
                    ctx.channel.effect(TaskEffect::DisableLargeFileWarning);
                }
                if !should_continue {
                    self.stop(ctx);
                }
            }
        }

        if self.stop_requested() {
            return false;
        }
        self.with(|s| {
            s.status = TaskStatus::Working;
            s.info.status = t(s::UploadTask_DoUploadJob_Uploading).to_string();
        });
        ctx.channel.event(self.id, TaskEvent::StatusChanged);

        let mut cancel_upload = false;
        let mut info = self.info();
        let answer = self.unless_ended(gate::allow(&info, ctx, self.id)).await;
        if answer.is_none() && (self.stop_requested() || self.left_unanswered(ctx)) {
            return false;
        }
        let mut allowed = answer == Some(true);
        if !allowed && info.job != TaskJob::ShortenUrl && info.custom_uploader().is_some() {
            // The account was wanted for the short link alone: the file goes to its
            // custom uploader without one.
            self.with(|s| {
                let settings = &mut s.info.settings;
                settings.after_upload_job = settings
                    .after_upload_job
                    .remove(AfterUploadTasks::UseURLShortener);
                settings.advanced_settings.auto_shorten_url_length = 0;
            });
            ctx.channel.effect(TaskEffect::ShowNotificationTip {
                text: t(port::ShortLinkNeedsSignIn).to_string(),
                title: "Modlight".into(),
                duration_ms: Some(5000.0),
            });
            info = self.info();
            allowed = true;
        }
        if !allowed {
            // Nothing to upload to yet: skipped, no URL expected, no error, and the file
            // is already on disk because the work before saw this coming. Not upstream: a
            // paste, or another text that work does not save, is kept as well.
            self.keep_what_failed(ctx);
            cancel_upload = true;
        } else if info
            .settings
            .after_capture_job
            .has(AfterCaptureTasks::ShowBeforeUploadWindow)
        {
            let question = TaskQuestion::BeforeUpload(Box::new(info));
            let answer = self.unless_ended(ctx.channel.ask(self.id, question)).await;
            if answer.is_none() && self.left_unanswered(ctx) {
                return false;
            }
            match answer.flatten() {
                Some(TaskAnswer::BeforeUpload { accepted, settings }) => {
                    cancel_upload = !accepted;
                    self.with(|s| s.info.settings = *settings);
                }
                _ => cancel_upload = true,
            }
        }

        if cancel_upload {
            self.skip_upload();
            return false;
        }

        self.with(|s| s.account = ctx.signed_in_account());
        match self.ask_about_copy(ctx).await {
            CopyChoice::UploadAgain => {}
            CopyChoice::UseIt => {
                ctx.channel.event(self.id, TaskEvent::UploadCompleted);
                return true;
            }
            CopyChoice::Skip => {
                self.skip_upload();
                return false;
            }
        }

        ctx.channel.event(self.id, TaskEvent::UploadStarted);
        {
            let s = self.lock();
            let mut text = format!("Upload started. File name: {}", s.info.file_name);
            if !s.info.file_path().is_empty() {
                text.push_str(&format!(", File path: {}", s.info.file_path()));
            }
            log::info!("{text}");
        }

        let (mut is_error, mut may_retry) = self.do_upload(ctx, 0).await;
        let retries = app.max_upload_fail_retry.max(0);
        let mut retry = 1;
        while !self.stop_requested()
            && !self.with(|s| s.leaving)
            && is_error
            && may_retry
            && retry <= retries
        {
            log::info!("Upload failed. Retrying upload.");
            (is_error, may_retry) = self.do_upload(ctx, retry).await;
            retry += 1;
        }

        // Before the failure is reported, and only when nothing answered: an upload the
        // link could not carry is a postponement, not a failure.
        if is_error && !self.stop_requested() && self.hand_over_to_queue(ctx) {
            is_error = false;
        }
        if is_error && !self.stop_requested() {
            self.keep_what_failed(ctx);
        }
        // A session nobody is going to resume (stopped, or failed for good) is let go
        // of now rather than left on the server's disk for a day.
        self.abandon_live_session(ctx);

        if !is_error {
            ctx.channel.event(self.id, TaskEvent::UploadCompleted);
            let s = self.lock();
            if !s.info.result.is_error() {
                let url = s.info.result.to_string();
                if !url.is_empty() {
                    let mut text = format(t(s::TaskManager_UploadCompletedURL), &[Arg::from(url)]);
                    if let Some(duration) = s.info.upload_duration {
                        text.push_str(&format!(", Duration: {} ms", duration.as_millis()));
                    }
                    log::info!("{text}");
                }
            }
        }
        // A hand-over to the queue cleared the error and stopped the task: not up yet.
        !is_error && self.with(|s| !s.stop_requested && !s.info.result.url.is_empty())
    }

    /// A download, the end of a program, or the answer to a question about the upload;
    /// `None` when the task was stopped or the app closes before it came. Not upstream,
    /// where a stopped task waited on: it stood at "Stopping...", and its window still came
    /// up when its turn came.
    async fn unless_ended<T>(&self, answer: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            answer = answer => Some(answer),
            () = self.upload_cancel.cancelled() => None,
        }
    }

    /// Whether the app closes over a question about the upload. What was to be sent is then
    /// kept on the disk.
    fn left_unanswered(&self, ctx: &TaskContext) -> bool {
        let leaving = self.with(|s| s.leaving && !s.stop_requested);
        if leaving {
            self.keep_what_failed(ctx);
            self.skip_upload();
        }
        leaving
    }

    /// Not in upstream's app: a file somebody chose that the account has already is not
    /// sent a second time unasked (see [`crate::tasks::copies`]). Captures and texts are
    /// new, and nobody is there to answer for a watched folder. With `UseIt` the result is
    /// that of the upload it stands for.
    async fn ask_about_copy(&self, ctx: &TaskContext) -> CopyChoice {
        let (info, data) = self.with(|s| (s.info.clone(), s.data.clone()));
        let Some(TaskData::File(path)) = data else {
            return CopyChoice::UploadAgain;
        };
        if info.job != TaskJob::FileUpload
            || info.settings.unattended
            || !gate::uploads_to_modlight(&info)
            || !ctx.app_settings().ask_about_copies
        {
            return CopyChoice::UploadAgain;
        }
        self.with(|s| s.info.status = t(port::CopyFoundChecking).to_string());
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
        let found = copies::find(&self.own_context(ctx), path, &self.upload_cancel).await;
        self.with(|s| {
            if s.status == TaskStatus::Working {
                s.info.status = t(s::UploadTask_DoUploadJob_Uploading).to_string();
            }
        });
        ctx.channel.event(self.id, TaskEvent::StatusChanged);
        let Some(existing) = found.into_iter().find(|file| file.link().is_some()) else {
            return CopyChoice::UploadAgain;
        };
        if self.stop_requested() {
            return CopyChoice::Skip;
        }
        if self.with(|s| s.leaving) {
            // Nobody is there to answer: it goes to the offline queue with the others.
            return CopyChoice::UploadAgain;
        }
        let question = TaskQuestion::AlreadyThere {
            file_name: info.file_name.clone(),
            existing: Box::new(existing.clone()),
        };
        let choice = tokio::select! {
            answer = ctx.channel.ask(self.id, question) => match answer {
                Some(TaskAnswer::AlreadyThere(choice)) => choice,
                _ => CopyChoice::UploadAgain,
            },
            // Stopped, or the app is closing: what comes next sees to both.
            () = self.upload_cancel.cancelled() => CopyChoice::UploadAgain,
        };
        if choice == CopyChoice::UseIt {
            self.with(|s| {
                s.info.found_on_server = true;
                s.info.modlight_landed_folder_id = existing.folder_id.clone();
                s.info.result = UploadResult {
                    url: existing.link().unwrap_or_default().to_string(),
                    thumbnail_url: existing.raw_url.clone().unwrap_or_default(),
                    is_success: true,
                    ..UploadResult::default()
                };
            });
            log::info!(
                "Modlight: not uploaded, the account has it: {}",
                info.file_name
            );
        }
        choice
    }

    /// The context with the account this upload began with.
    fn own_context(&self, ctx: &TaskContext) -> TaskContext {
        match self.with(|s| s.account.clone()) {
            Some(account) => ctx.for_account(account),
            None => ctx.clone(),
        }
    }

    /// Not upstream: an upload that failed for good, or that nobody signed in for, and that
    /// exists nowhere but in this task (a pasted text, a picture that was not saved) is
    /// written to the screenshots folder, so that "Retry" has something to send. It was
    /// simply lost.
    fn keep_what_failed(&self, ctx: &TaskContext) {
        let (info, data) = self.with(|s| (s.info.clone(), s.data.clone()));
        let Some(TaskData::Bytes(bytes)) = data else {
            return;
        };
        if bytes.is_empty() || !info.file_path().is_empty() {
            return;
        }
        let name = naming::sanitize_file_name(&naming::name_for_queue(&info));
        let folder = ctx.screenshots_folder(&info.settings, Some(&info.metadata));
        let _ = std::fs::create_dir_all(&folder);
        let path = folder.join(name);
        let path =
            naming::claim_file_path(&path).unwrap_or_else(|_| naming::unique_file_path(&path));
        match write_file(&path, &bytes) {
            Ok(()) => {
                log::info!("Not uploaded; the content is kept: {}", path.display());
                self.with(|s| s.info.set_file_path(&path.to_string_lossy()));
            }
            Err(error) => log::warn!("Modlight: a failed upload could not be kept: {error}"),
        }
    }

    /// Give this upload to the offline queue, if it will have it (`HandOverToQueue`).
    /// The task then ends exactly as a stopped one does: no error, no URL expected, no
    /// after-upload work. The queue tells the person, once, and again when it goes.
    fn hand_over_to_queue(&self, ctx: &TaskContext) -> bool {
        let (info, data, answer, session) = self.with(|s| {
            (
                s.info.clone(),
                s.data.clone(),
                s.last_answer,
                s.live_session.clone(),
            )
        });
        if !gate::uploads_to_modlight(&info) {
            return false;
        }
        // Not upstream (`Attach` takes the task's file whenever there is one): the file
        // stands in for the upload only when it holds what this task was sending. A
        // picture processed during a file upload (effects, annotations, another format)
        // or a text saved with a byte order mark has its file still on disk, but the
        // upload was the task's own bytes, and the queue must send those.
        let file_path = Some(PathBuf::from(info.file_path()))
            .filter(|p| p.is_file())
            .filter(|p| match &data {
                None => true,
                Some(TaskData::File(source)) => source == p,
                Some(TaskData::Bytes(bytes)) => {
                    std::fs::metadata(p).is_ok_and(|m| m.len() == bytes.len() as u64)
                        && std::fs::read(p).is_ok_and(|file| file == **bytes)
                }
            });
        let bytes = if file_path.is_none() {
            data.and_then(|d| d.bytes().ok())
        } else {
            None
        };
        let request = TakeOver {
            file_name: naming::name_for_queue(&info),
            folder_id: info.modlight_folder_id.clone(),
            file_path,
            data: bytes,
            answer,
            session,
            account: self.with(|s| s.account.clone()),
        };
        if !ctx.queue.try_take_over(request) {
            return false;
        }
        self.with(|s| {
            // The queue carries the session on now.
            s.live_session = None;
            // The file must still be there when the queue gets to it: "delete it once it
            // is uploaded" cannot be honoured by an upload that has not happened.
            s.info.settings.after_capture_job = s
                .info
                .settings
                .after_capture_job
                .remove(AfterCaptureTasks::DeleteFile);
            s.info.result = UploadResult {
                is_url_expected: false,
                ..UploadResult::default()
            };
            s.info.status = t(s::UploadQueue_StateWaiting).to_string();
            s.stop_requested = true;
            s.handed_over = true;
        });
        true
    }

    /// Tell the server to forget the session a large upload left, if one is left.
    fn abandon_live_session(&self, ctx: &TaskContext) {
        let Some(url) = self.with(|s| s.live_session.take().and_then(|live| live.session.url))
        else {
            return;
        };
        if let Some(credential) = self.own_context(ctx).credential() {
            uploader::abandon_session(ctx, credential, url);
        }
    }

    /// One attempt (`DoUpload`). Returns whether it ended in an error, and whether it may
    /// be tried again.
    async fn do_upload(&self, ctx: &TaskContext, retry: i64) -> (bool, bool) {
        if retry > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let (info, data) = self.with(|s| (s.info.clone(), s.data.clone()));
        // Only images, texts and files are sent; a URL task keeps the result it was made
        // with, and its after-upload jobs shorten or share it.
        if !matches!(
            info.upload_destination(),
            DataType::Image | DataType::Text | DataType::File
        ) {
            return (info.result.is_error(), true);
        }
        let started = Instant::now();
        let id = self.id;
        let task = self.clone();
        let channel = ctx.channel.clone();
        let progress = move |progress: crate::upload::progress::ProgressManager| {
            task.with(|s| s.info.progress = Some(progress));
            if task.status() == TaskStatus::Working {
                channel.event(id, TaskEvent::UploadProgressChanged);
            }
        };
        let mut live = self.with(|s| s.live_session.take());
        let outcome = uploader::upload(
            &self.own_context(ctx),
            self.id,
            &info,
            data,
            self.upload_cancel.clone(),
            Box::new(progress),
            &mut live,
        )
        .await;
        self.with(|s| s.live_session = live);
        let elapsed = started.elapsed();
        self.with(|s| {
            s.last_answer = outcome.answer;
            s.info.upload_duration = Some(elapsed);
            if outcome.stopped && s.leaving && !s.stop_requested {
                // Cut off by the closing app, not by a person: as a link that died.
                s.info.result = UploadResult::default();
                return (true, false);
            }
            if outcome.stopped {
                s.stop_requested = true;
            }
            let mut result = outcome.result.unwrap_or_default();
            if let Some(landed) = outcome.landed_folder {
                s.info.modlight_landed_folder_id = landed;
            }
            // `AddErrorMessage(uploader.Errors)`: everything the uploader recorded.
            result.errors.add_all(&outcome.errors);
            s.info.result = result;
            (s.info.result.is_error(), !outcome.no_retry)
        })
    }

    async fn do_after_upload_jobs(&self, ctx: &TaskContext) {
        let info = self.info();
        let settings = info.settings.clone();
        let mut result = info.result.clone();

        if settings.upload_settings.url_regex_replace {
            result.url = naming::regex_replace(
                &result.url,
                &settings.upload_settings.url_regex_replace_pattern,
                &settings.upload_settings.url_regex_replace_replacement,
            );
        }
        if settings.advanced_settings.result_force_https {
            result.force_https();
        }
        self.with(|s| s.info.result = result.clone());

        let job = info.job;
        let auto_length = settings.advanced_settings.auto_shorten_url_length;
        if job != TaskJob::ShareUrl
            && (settings
                .after_upload_job
                .has(AfterUploadTasks::UseURLShortener)
                || job == TaskJob::ShortenUrl
                || (auto_length > 0 && result.url.chars().count() as i64 > auto_length))
            && !self.shorten(ctx, &info, &result.url).await
        {
            return;
        }

        if job != TaskJob::ShortenUrl
            && (settings.after_upload_job.has(AfterUploadTasks::ShareURL)
                || job == TaskJob::ShareUrl)
        {
            let target = self.lock().info.result.to_string();
            if !target.is_empty() {
                let link = uploader::share_url(settings.url_sharing_service_destination, &target);
                ctx.channel.effect(TaskEffect::OpenUrl(link));
            }
            if job == TaskJob::ShareUrl {
                self.with(|s| s.info.result.is_url_expected = false);
            }
        }

        let info = self.info();
        if settings
            .after_upload_job
            .has(AfterUploadTasks::CopyURLToClipboard)
        {
            let format = &settings.advanced_settings.clipboard_content_format;
            let text = if format.is_empty() {
                info.result.to_string()
            } else {
                naming::parse_upload_info(&info, format, ctx)
            };
            let copy = |text| ctx.channel.effect(TaskEffect::CopyText(text));
            match &settings.sent_together {
                _ if text.is_empty() => {}
                Some(others) => others.copy(self.id, text, copy),
                None => copy(text),
            }
        }
        if settings.after_upload_job.has(AfterUploadTasks::OpenURL) {
            let format = &settings.advanced_settings.open_url_format;
            let url = if format.is_empty() {
                info.result.to_string()
            } else {
                naming::parse_upload_info(&info, format, ctx)
            };
            ctx.channel.effect(TaskEffect::OpenUrl(url));
        }
        if settings.after_upload_job.has(AfterUploadTasks::ShowQRCode) {
            ctx.channel
                .effect(TaskEffect::ShowQrCode(info.result.to_string()));
        }
    }

    /// The short link, from Modlight or a custom uploader. Returns whether the after-upload
    /// work goes on. Not upstream, where the refusal was lost: a failed "Shorten URL" is a
    /// failed task, the long address is not handed out in its place. After an upload the
    /// upload stays what it is and the person is told.
    async fn shorten(&self, ctx: &TaskContext, info: &TaskInfo, url: &str) -> bool {
        let target = info.custom_shortener();
        let title = target.as_ref().map_or_else(
            || "Modlight".to_string(),
            |target| format!("Modlight - {}", target.name()),
        );
        let alone = info.job == TaskJob::ShortenUrl;
        let (shortened, stopped) = match target {
            Some(target) => {
                custom::shorten(ctx, self.id, info, target, url, self.upload_cancel.clone()).await
            }
            None => {
                let ctx = self.own_context(ctx);
                tokio::select! {
                    shortened = uploader::shorten(&ctx, &info.settings, url) => (shortened, false),
                    () = self.upload_cancel.cancelled() => (UploadResult::default(), true),
                }
            }
        };
        let without = shortened.shortened_url.is_empty();
        self.with(|s| {
            s.info.result.shortened_url = shortened.shortened_url.clone();
            s.info.result.errors.add_all(&shortened.errors);
            if alone && stopped {
                s.stop_requested = true;
            }
            // A stop pressed while an uploaded file's link is being shortened gives up
            // the short link only: the file is up, so the task still ends as a finished
            // one, with its address copied and in the history.
            if !alone && s.stop_requested {
                s.stop_requested = false;
                s.status = TaskStatus::Working;
            }
            if alone && without {
                s.info.result.url.clear();
                s.info.result.is_url_expected = shortened.is_url_expected;
            }
        });
        if self.stop_requested() {
            return false;
        }
        if without
            && !alone
            && !stopped
            && let Some(error) = shortened.errors.errors.first()
        {
            ctx.channel.effect(TaskEffect::ShowNotificationTip {
                text: error.text.clone(),
                title,
                duration_ms: Some(5000.0),
            });
        }
        !(alone && without)
    }

    /// `OnTaskCompleted`: the final status, then the one event the task list acts on.
    pub fn on_task_completed(&self, ctx: &TaskContext) {
        self.with(|s| {
            s.info.task_end_time = Some(Utc::now());
            if s.stop_requested {
                s.status = TaskStatus::Stopped;
                s.info.status = t(s::UploadTask_OnUploadCompleted_Stopped).to_string();
            } else if s.info.result.is_error() {
                s.status = TaskStatus::Failed;
                s.info.status = t(s::TaskManager_task_UploadCompleted_Error).to_string();
            } else {
                s.status = TaskStatus::Completed;
                s.info.status = t(s::UploadTask_OnUploadCompleted_Done).to_string();
            }
        });
        ctx.channel.event(self.id, TaskEvent::TaskCompleted);
        self.with(|s| {
            s.data = None;
            if !s.keep_image {
                // `Dispose`: the picture goes, and with it the metadata's reference to
                // the same picture (upstream's `Metadata.Image` is that disposed bitmap).
                // The finished task stays on the list for the whole session.
                s.image = None;
                s.info.metadata.image = None;
            }
        });
    }

    /// Let go of the picture once the notice no longer needs it.
    pub fn release_image(&self) {
        self.with(|s| {
            s.keep_image = false;
            s.image = None;
            s.info.metadata.image = None;
        });
    }
}

/// Writes a file of the task's. A disk that fills up leaves no part of it behind, which
/// would open as a broken picture.
fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(path)?;
    let written = file.write_all(bytes);
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// A name that was taken ([`WorkerTask::handle_exists_file`]) for something that did not
/// come is given back.
fn drop_empty(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() == 0) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;
    use std::sync::atomic::{AtomicBool, AtomicI64};
    use std::sync::mpsc::Receiver;

    use super::*;
    use crate::tasks::host::{TaskChannel, TaskMessage};
    use crate::tasks::settings::AppUploadSettings;
    use crate::upload::queue::{AccountSlot, UploadQueue};
    use crate::upload::store::QueueStore;
    use crate::upload::transport::ApiTransport;

    /// The task machinery over `profile` with nobody signed in, and the window's end of
    /// the channel. Nothing here talks to a server.
    fn context(
        runtime: &tokio::runtime::Runtime,
        profile: &Path,
    ) -> (TaskContext, Receiver<TaskMessage>) {
        context_at(runtime, profile, None)
    }

    /// The same, signed in at `host` when one is given.
    fn context_at(
        runtime: &tokio::runtime::Runtime,
        profile: &Path,
        host: Option<&str>,
    ) -> (TaskContext, Receiver<TaskMessage>) {
        let api = modlight_api::Api::new("0.0.0").unwrap();
        let tus = modlight_api::TusClient::new("0.0.0").unwrap();
        let account: AccountSlot = Arc::new(RwLock::new(host.map(|host| {
            crate::upload::queue::QueueAccount {
                host: host.to_string(),
                token: "stand-in-token".into(),
                tag: String::new(),
                display_name: "QA".into(),
            }
        })));
        let queue = UploadQueue::new(
            QueueStore::new(profile),
            account.clone(),
            Arc::new(ApiTransport::with_tus(api.clone(), tus.clone())),
            Arc::new(|| true),
        );
        let (channel, receiver) = TaskChannel::new(Arc::new(|| {}));
        let ctx = TaskContext {
            api,
            tus,
            account,
            queue,
            channel,
            runtime: runtime.handle().clone(),
            settings: Arc::new(RwLock::new(AppUploadSettings::default())),
            personal_folder: profile.to_path_buf(),
            auto_increment: Arc::new(AtomicI64::new(0)),
            strip_png_color_space: Arc::new(AtomicBool::new(false)),
            custom_uploaders: Default::default(),
        };
        (ctx, receiver)
    }

    /// Play the window until the task ends; the before-upload window is answered Cancel.
    fn wait_for_end(receiver: &Receiver<TaskMessage>, id: u64) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(left) {
                Ok(TaskMessage::Event {
                    task,
                    event: TaskEvent::TaskCompleted,
                }) if task == id => return,
                Ok(TaskMessage::Ask {
                    question: TaskQuestion::BeforeUpload(info),
                    reply,
                    ..
                }) => {
                    let _ = reply.send(TaskAnswer::BeforeUpload {
                        accepted: false,
                        settings: Box::new(info.settings),
                    });
                }
                Ok(TaskMessage::Ask { question, .. }) => panic!("not expected: {question:?}"),
                Ok(_) => {}
                Err(error) => panic!("the task did not end: {error}"),
            }
        }
    }

    /// Play the window until the task ends, as [`wait_for_end`] does, and return every
    /// effect the task handed to it.
    fn effects_until_end(receiver: &Receiver<TaskMessage>, id: u64) -> Vec<TaskEffect> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut effects = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(left) {
                Ok(TaskMessage::Event {
                    task,
                    event: TaskEvent::TaskCompleted,
                }) if task == id => return effects,
                Ok(TaskMessage::Effect(effect)) => effects.push(effect),
                Ok(TaskMessage::Ask { question, .. }) => panic!("not expected: {question:?}"),
                Ok(_) => {}
                Err(error) => panic!("the task did not end: {error}"),
            }
        }
    }

    /// A stand-in for the server on 127.0.0.1: every request is read whole and answered
    /// with `status` and `body`. Answers its origin.
    fn stand_in(runtime: &tokio::runtime::Runtime, status: u16, body: &'static str) -> String {
        stand_in_by(runtime, move |_, _| (status, body))
    }

    /// The same, with the answer to each request line and body.
    fn stand_in_by(
        runtime: &tokio::runtime::Runtime,
        answer: impl Fn(&str, &[u8]) -> (u16, &'static str) + Clone + Send + 'static,
    ) -> String {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
            .unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    loop {
                        let mut length = 0usize;
                        let mut asked = String::new();
                        let mut line = String::new();
                        loop {
                            line.clear();
                            if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let line = line.trim_end();
                            if line.is_empty() {
                                break;
                            }
                            if asked.is_empty() {
                                asked = line.to_string();
                            }
                            if let Some((name, value)) = line.split_once(':')
                                && name.eq_ignore_ascii_case("content-length")
                            {
                                length = value.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut request = vec![0; length];
                        if stream.read_exact(&mut request).await.is_err() {
                            return;
                        }
                        let (status, body) = answer(&asked, &request);
                        let reply = format!(
                            "HTTP/1.1 {status} Stand-in\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if stream.get_mut().write_all(reply.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        origin
    }

    /// A file the account has already was uploaded a second time without a word: a video of
    /// some GB waited for, and two links for one thing. Captures, watched folders and servers
    /// that do not know the question go on as before.
    #[test]
    fn a_file_the_account_has_already_is_asked_about() {
        const THERE: &str = r#"{"message":"OK","results":[{"status":"duplicate","matches":[
            {"id":"1","filename":"lato.mp4","size":3,"createdAt":"2026-12-01T10:00:00.000Z",
             "folderId":"f1","folderName":"Lato","url":"http://127.0.0.1/me/one",
             "rawUrl":"http://127.0.0.1/me/one/raw.mp4","copyUrl":"http://127.0.0.1/me/one"}]}]}"#;
        const NOT_THERE: &str = r#"{"message":"OK","results":[{"status":"new","matches":[]}]}"#;
        const SHA256_OF_ABC: &str =
            r#"{"checksums":["ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"]}"#;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        // The answer to the check, what the person says, whether they are asked, and what
        // comes of it: how many uploads and the link.
        let new_link = "http://127.0.0.1/me/new";
        let there = "http://127.0.0.1/me/one";
        let cases = [
            ("use", 200, THERE, Some(CopyChoice::UseIt), 0, there),
            (
                "again",
                200,
                THERE,
                Some(CopyChoice::UploadAgain),
                1,
                new_link,
            ),
            ("skip", 200, THERE, Some(CopyChoice::Skip), 0, ""),
            ("new", 200, NOT_THERE, None, 1, new_link),
            ("an old server", 404, "{}", None, 1, new_link),
            ("a server in trouble", 500, "oops", None, 1, new_link),
        ];
        for (name, status, answer, choice, uploads, link) in cases {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            let origin = stand_in_by(&runtime, move |asked, body| {
                let path = asked.split(' ').nth(1).unwrap_or_default().to_string();
                log.lock().unwrap().push(path.clone());
                if path == "/api/uploads/check" {
                    assert_eq!(std::str::from_utf8(body), Ok(SHA256_OF_ABC));
                    (status, answer)
                } else {
                    (200, r#"{"url":"http://127.0.0.1/me/new"}"#)
                }
            });
            let profile = tempfile::tempdir().unwrap();
            let file = profile.path().join("film.mp4");
            std::fs::write(&file, "abc").unwrap();
            let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&origin));
            let run = |settings: TaskSettings| {
                let task = WorkerTask::file_upload(&file, settings, &ctx).unwrap();
                task.start(&ctx);
                let mut asked = false;
                loop {
                    match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                        TaskMessage::Event {
                            event: TaskEvent::TaskCompleted,
                            ..
                        } => break,
                        TaskMessage::Ask {
                            question:
                                TaskQuestion::AlreadyThere {
                                    file_name,
                                    existing,
                                },
                            reply,
                            ..
                        } => {
                            assert_eq!(file_name, "film.mp4");
                            assert_eq!(existing.folder_name.as_deref(), Some("Lato"));
                            asked = true;
                            let _ = reply.send(TaskAnswer::AlreadyThere(choice.unwrap()));
                        }
                        TaskMessage::Ask { question, .. } => panic!("{name}: {question:?}"),
                        _ => {}
                    }
                }
                (
                    task.snapshot(),
                    asked,
                    std::mem::take(&mut *requests.lock().unwrap()),
                )
            };
            let (state, asked, seen) = run(TaskSettings::default());
            assert_eq!(asked, choice.is_some(), "{name}");
            assert_eq!(
                seen.iter().filter(|p| *p == "/upload").count(),
                uploads,
                "{name}"
            );
            assert_eq!(
                state.status,
                TaskStatus::Completed,
                "{name}: {}",
                state.info.status
            );
            assert_eq!(state.info.result.url, link, "{name}");
            assert_eq!(state.info.found_on_server, link == there, "{name}");
            if link == there {
                assert_eq!(state.info.modlight_landed_folder_id.as_deref(), Some("f1"));
            }
            // Nobody is there to answer, or nobody wants to be asked.
            let watched = TaskSettings {
                unattended: true,
                ..TaskSettings::default()
            };
            assert_eq!(run(watched).2, ["/upload"], "{name}");
            ctx.settings.write().unwrap().ask_about_copies = false;
            assert_eq!(run(TaskSettings::default()).2, ["/upload"], "{name}");
        }
    }

    /// A text file dropped on a folder went to the account's default one, and the notice said
    /// that it was in the folder: the text service named none. A picture and any other file
    /// were where they should be.
    #[test]
    fn whatever_the_file_is_it_goes_to_the_folder_it_is_aimed_at() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let origin = stand_in_by(&runtime, move |_, body| {
            let body = String::from_utf8_lossy(body).into_owned();
            log.lock().unwrap().push(body);
            (200, r#"{"url":"http://127.0.0.1/a","folder":"other"}"#)
        });
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&origin));
        for name in ["notes.txt", "photo.png", "all.zip"] {
            let file = profile.path().join(name);
            std::fs::write(&file, "abc").unwrap();
            let settings = TaskSettings {
                modlight_folder_id: Some("cv".into()),
                unattended: true,
                ..TaskSettings::default()
            };
            let task = WorkerTask::file_upload(&file, settings, &ctx).unwrap();
            task.start(&ctx);
            effects_until_end(&receiver, task.id);
            let sent = asked.lock().unwrap().pop().expect("an upload");
            let folder = "name=\"folderId\"\r\n\r\ncv\r\n";
            assert!(sent.contains(folder), "{name}: {sent}");
            // Somewhere else, says the server, and that is what the notice names.
            let landed = task.info().modlight_landed_folder_id;
            assert_eq!(landed.as_deref(), Some("other"), "{name}");
        }
    }

    /// Stopped while the question is up, the task ends; it does not wait for an answer to a
    /// window that has gone.
    #[test]
    fn a_stopped_upload_does_not_wait_for_the_answer_about_a_copy() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let origin = stand_in(
            &runtime,
            200,
            r#"{"url":"http://127.0.0.1/x","results":[{"matches":[{"url":"http://127.0.0.1/a"}]}]}"#,
        );
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("film.mp4");
        std::fs::write(&file, "abc").unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&origin));
        let task = WorkerTask::file_upload(&file, TaskSettings::default(), &ctx).unwrap();
        task.start(&ctx);
        let mut question = None;
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Ask { reply, .. } => {
                    question = Some(reply);
                    task.stop(&ctx);
                }
                TaskMessage::Event {
                    event: TaskEvent::TaskCompleted,
                    ..
                } => break,
                _ => {}
            }
        }
        assert!(question.unwrap().is_closed(), "the window can go");
        assert_eq!(task.status(), TaskStatus::Stopped);
    }

    /// Stop, and at the same moment the task ends on its own thread: it was set to
    /// "Stopping..." after that, and stood there for the rest of the session, with one of the
    /// uploads the limit allows and with every quit waiting for it.
    #[test]
    fn a_task_that_ends_while_it_is_stopped_has_ended() {
        struct Ends(WorkerTask, TaskContext);
        impl std::task::Wake for Ends {
            fn wake(self: Arc<Self>) {
                self.0.on_task_completed(&self.1);
            }
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, _receiver) = context(&runtime, profile.path());
        let task = WorkerTask::data_upload(DataType::File, vec![1], "a.bin", Default::default());
        task.with(|s| s.status = TaskStatus::Working);
        // The task's thread waits for the word, and is quick.
        let waker = Arc::new(Ends(task.clone(), ctx.clone())).into();
        let mut word = Box::pin(task.upload_cancel.cancelled());
        let waits = word
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&waker));
        assert!(waits.is_pending());
        task.stop(&ctx);
        assert_eq!(task.status(), TaskStatus::Stopped);
    }

    /// The same for what is asked before an upload: the task stood at "Stopping..." until
    /// somebody answered, and after "Stop all uploads" of ten files their ten windows still
    /// came up one after another. A closing app keeps what was not sent, too.
    #[test]
    fn a_stopped_upload_does_not_wait_for_what_is_asked_before_it() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        // The question comes, and then `end` in place of an answer.
        let asked = |host: Option<&str>, before: bool, end: fn(&WorkerTask, &TaskContext)| {
            let (ctx, receiver) = context_at(&runtime, profile.path(), host);
            {
                let mut app = ctx.settings.write().unwrap();
                app.show_large_file_size_warning = if before { 0 } else { 1 };
            }
            let mut settings = TaskSettings::default();
            if before {
                settings.after_capture_job = settings
                    .after_capture_job
                    .with(AfterCaptureTasks::ShowBeforeUploadWindow);
            }
            let size = if before { 3 } else { 1_100_000 };
            let task = WorkerTask::data_upload(DataType::File, vec![7; size], "a.bin", settings);
            task.start(&ctx);
            let mut question = None;
            loop {
                match receiver.recv_timeout(Duration::from_secs(5)) {
                    Ok(TaskMessage::Ask {
                        reply,
                        question: asked,
                        ..
                    }) => {
                        question = Some((asked, reply));
                        end(&task, &ctx);
                    }
                    Ok(TaskMessage::Event {
                        event: TaskEvent::TaskCompleted,
                        ..
                    }) => break,
                    Ok(_) => {}
                    Err(error) => panic!("it still waits for an answer: {error}"),
                }
            }
            let (question, reply) = question.expect("a question");
            assert!(reply.is_closed(), "the window can go");
            (question, task)
        };
        let here = Some("http://127.0.0.1:9");
        let (question, task) = asked(here, false, WorkerTask::stop);
        assert!(matches!(question, TaskQuestion::LargeFile { .. }));
        assert_eq!(task.status(), TaskStatus::Stopped);
        let (question, task) = asked(here, true, WorkerTask::stop);
        assert!(matches!(question, TaskQuestion::BeforeUpload(_)));
        assert_eq!(task.status(), TaskStatus::Stopped);
        let (question, task) = asked(None, true, WorkerTask::stop);
        assert!(matches!(question, TaskQuestion::SignIn));
        assert_eq!(task.status(), TaskStatus::Stopped);
        for (host, before) in [(here, false), (here, true), (None, true)] {
            let (_, task) = asked(host, before, WorkerTask::leave);
            let kept = task.info().file_path().to_string();
            assert!(Path::new(&kept).is_file(), "lost with the app: {kept:?}");
        }
    }

    /// "Upload from URL" of a large file from a slow server: Stop did nothing until the
    /// whole of it was there (or the server had said nothing for a minute).
    #[test]
    fn a_stopped_download_ends_at_once_and_leaves_nothing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
            .unwrap();
        let url = format!("http://{}/film.mp4", listener.local_addr().unwrap());
        runtime.spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut asked = [0u8; 4096];
                    let _ = stream.read(&mut asked).await;
                    let head: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n";
                    let _ = stream.write_all(head).await;
                    if asked.starts_with(b"GET") {
                        let _ = stream.write_all(b"0123456789").await;
                    }
                    tokio::time::sleep(Duration::from_secs(600)).await;
                });
            }
        });
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let settings = TaskSettings::default();
        let folder = ctx.screenshots_folder(&settings, None);
        let files = || -> Vec<_> {
            let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            entries.map(|entry| entry.file_name()).collect()
        };
        let task = WorkerTask::download(&url, true, settings, &ctx).unwrap();
        task.start(&ctx);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !files()
            .iter()
            .any(|f| f.to_string_lossy().ends_with(".part"))
        {
            assert!(Instant::now() < deadline, "no download: {:?}", files());
            std::thread::sleep(Duration::from_millis(5));
        }
        task.stop(&ctx);
        loop {
            let wait = Duration::from_secs(5);
            if let TaskMessage::Event {
                event: TaskEvent::TaskCompleted,
                ..
            } = receiver.recv_timeout(wait).expect("it goes on")
            {
                break;
            }
        }
        assert_eq!(task.status(), TaskStatus::Stopped);
        assert_eq!(files(), Vec::<std::ffi::OsString>::new());
    }

    /// An address that ends in a slash or a question names no file, and "Upload from URL"
    /// did nothing with it, without a word.
    #[test]
    fn an_address_without_a_file_name_is_downloaded_too() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, _receiver) = context(&runtime, profile.path());
        for (url, name) in [
            ("https://example.com/", "example.com"),
            ("https://example.com/pictures/cat/", "cat"),
            ("https://example.com/get/?id=5&at=a/b/", "get"),
            ("https://example.com/cat.png?w=5", "cat.png"),
        ] {
            let task = WorkerTask::download(url, true, TaskSettings::default(), &ctx);
            let task = task.unwrap_or_else(|| panic!("nothing is done with {url}"));
            assert_eq!(task.info().file_name, name, "{url}");
        }
    }

    /// "Delete file locally" removes the capture once it is safely up, and only then: an
    /// upload that failed, was refused or was cancelled leaves the file to retry. A task
    /// with no upload step deletes it as before.
    #[test]
    fn delete_file_locally_waits_for_the_upload_to_succeed() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let save_upload_delete = AfterCaptureTasks::SaveImageToFile
            .with(AfterCaptureTasks::UploadImageToHost)
            .with(AfterCaptureTasks::DeleteFile);
        let refused = stand_in(&runtime, 507, r#"{"message":"No room."}"#);
        let failed = stand_in(&runtime, 500, r#"{"message":"Oops."}"#);
        let stored = stand_in(&runtime, 200, r#"{"url":"http://127.0.0.1/u/abc"}"#);
        let cases = [
            (
                "refused",
                Some(refused.as_str()),
                save_upload_delete,
                TaskStatus::Failed,
                true,
            ),
            (
                "failed",
                Some(failed.as_str()),
                save_upload_delete,
                TaskStatus::Failed,
                true,
            ),
            (
                "cancelled",
                Some(stored.as_str()),
                save_upload_delete.with(AfterCaptureTasks::ShowBeforeUploadWindow),
                TaskStatus::Completed,
                true,
            ),
            (
                "succeeded",
                Some(stored.as_str()),
                save_upload_delete,
                TaskStatus::Completed,
                false,
            ),
            (
                "no upload step",
                None,
                AfterCaptureTasks::SaveImageToFile.with(AfterCaptureTasks::DeleteFile),
                TaskStatus::Completed,
                false,
            ),
        ];
        for (case, host, job, status, kept) in cases {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context_at(&runtime, profile.path(), host);
            if let Ok(mut settings) = ctx.settings.write() {
                settings.max_upload_fail_retry = 0;
            }
            let mut settings = TaskSettings {
                after_capture_job: job,
                ..TaskSettings::default()
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            let metadata = TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(16, 8))),
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, None, &ctx);
            task.start(&ctx);
            wait_for_end(&receiver, task.id);
            assert_eq!(task.status(), status, "{case}");
            let path = task.info().file_path().to_string();
            assert!(!path.is_empty(), "{case}: the capture was saved");
            assert_eq!(
                Path::new(&path).is_file(),
                kept,
                "{case}: the saved capture {}",
                if kept { "stays" } else { "goes" }
            );
            assert_eq!(ctx.queue.count(), 0, "{case}: nothing was queued");
        }
    }

    /// The app closes with uploads under way: one being sent, one waiting for its turn and
    /// a capture that was not even saved yet. All three were gone with the app; now they
    /// are in the offline queue, and end as soon as they are told, not when the server
    /// answers. What has to be asked about first is only kept.
    #[test]
    fn a_closing_app_leaves_its_uploads_to_the_queue() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        // A server that takes the connection and never answers.
        let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let host = format!("http://127.0.0.1:{}", silent.local_addr().unwrap().port());
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&host));
        let settings = |job: AfterCaptureTasks| TaskSettings {
            after_capture_job: job,
            ..TaskSettings::default()
        };
        let path = profile.path().join("a.bin");
        std::fs::write(&path, b"mine").unwrap();
        let upload = AfterCaptureTasks::UploadImageToHost;
        let sending = WorkerTask::file_upload(&path, settings(upload), &ctx).unwrap();
        let waiting = WorkerTask::text_upload("later", settings(upload), &ctx);
        let picture = || TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            ..TaskMetadata::default()
        };
        let capture = WorkerTask::image_upload(picture(), settings(upload), Some("shot"), &ctx);
        let asks = upload.with(AfterCaptureTasks::ShowBeforeUploadWindow);
        let asked = WorkerTask::image_upload(picture(), settings(asks), Some("asked"), &ctx);
        sending.start(&ctx);
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Event {
                    event: TaskEvent::UploadStarted,
                    ..
                } => break,
                _ => continue,
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(sending.status(), TaskStatus::Working);

        let told = Instant::now();
        for task in [&sending, &waiting, &capture, &asked] {
            task.leave(&ctx);
        }
        while [&sending, &waiting, &capture, &asked]
            .iter()
            .any(|t| t.is_busy())
        {
            assert!(
                told.elapsed() < Duration::from_secs(5),
                "a task did not end"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut queued = ctx.queue.snapshot();
        queued.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        let names: Vec<&str> = queued.iter().map(|i| i.file_name.as_str()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        let sent = |ending: &str| {
            let item = queued.iter().find(|i| i.file_name.ends_with(ending));
            let item = item.unwrap_or_else(|| panic!("no {ending}: {names:?}"));
            assert_eq!(item.host, host);
            std::fs::read(&item.source_path).unwrap()
        };
        assert_eq!(sent("a.bin"), b"mine");
        assert_eq!(sent(".txt"), b"later");
        assert_eq!(&sent("shot.png")[1..4], b"PNG");
        for task in [&sending, &waiting, &capture] {
            assert_eq!(task.status(), TaskStatus::Stopped);
        }
        // Nobody said yes to this one: its picture is in the screenshots folder.
        let kept = asked.info().file_path().to_string();
        assert!(Path::new(&kept).is_file(), "lost: {kept:?}");
        // The queue has them on the disk, for the next run.
        assert!(runtime.block_on(async { ctx.queue.count() }) == 3);
    }

    /// Somebody else signs in between the first attempt and the retry: the upload, and
    /// the queue after it, stay with the account it began with, and with the folder My
    /// space showed when it was made. Both went to whoever was signed in at that moment.
    #[test]
    fn an_upload_stays_with_its_account_and_folder() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        // Nothing listens at the first account's server; the second one's would take it.
        let gone = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())
        };
        let other = stand_in(&runtime, 200, r#"{"url":"http://127.0.0.1/u/abc"}"#);
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&gone));
        let path = profile.path().join("a.bin");
        std::fs::write(&path, b"mine").unwrap();
        let task = WorkerTask::file_upload(&path, TaskSettings::default(), &ctx).unwrap();
        task.with(|s| s.shown_folder = Some("cv".into()));
        task.start(&ctx);
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Event {
                    event: TaskEvent::UploadStarted,
                    ..
                } => break,
                _ => continue,
            }
        }
        // The first attempt fails at once and the retry waits a second.
        std::thread::sleep(Duration::from_millis(400));
        ctx.account.write().unwrap().as_mut().unwrap().host = other;
        wait_for_end(&receiver, task.id);
        assert_eq!(task.info().result.url, "", "sent to the other account");
        let items = ctx.queue.snapshot();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].host, gone);
        assert_eq!(items[0].folder_id.as_deref(), Some("cv"));
    }

    /// An action's program held the thread it was started from, for as long as a picture is
    /// open in Preview, say: there are four of them, and four such captures stopped every
    /// upload, download and sign-in of the app. One was enough to keep the app from closing.
    #[cfg(unix)]
    #[test]
    fn a_program_that_takes_its_time_holds_up_nothing_else() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, _receiver) = context(&runtime, profile.path());
        let settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::SaveImageToFile
                .with(AfterCaptureTasks::PerformActions),
            external_programs: vec![crate::tasks::actions::ExternalProgram {
                is_active: true,
                path: Some("/bin/sleep".into()),
                args: Some("5".into()),
                ..Default::default()
            }],
            ..TaskSettings::default()
        };
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(8, 8))),
            ..TaskMetadata::default()
        };
        let [task, stopped] = ["one", "two"].map(|name| {
            let (metadata, settings) = (metadata.clone(), settings.clone());
            let task = WorkerTask::image_upload(metadata, settings, Some(name), &ctx);
            task.start(&ctx);
            while !Path::new(task.info().file_path()).is_file() {
                std::thread::sleep(Duration::from_millis(5));
            }
            task
        });
        std::thread::sleep(Duration::from_millis(200));
        let (sender, other) = std::sync::mpsc::channel();
        runtime.spawn(async move { sender.send(()) });
        let ran = other.recv_timeout(Duration::from_secs(1));
        assert!(ran.is_ok(), "the program holds the app's work up");
        assert!(task.is_busy(), "the task itself waits for its program");
        stopped.stop(&ctx);
        let deadline = Instant::now() + Duration::from_secs(2);
        while stopped.is_busy() {
            assert!(Instant::now() < deadline, "stopped, it still waits");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(stopped.status(), TaskStatus::Stopped);
        let closing = Instant::now();
        drop(runtime);
        assert!(closing.elapsed() < Duration::from_secs(2), "and its end");
    }

    /// "Shorten URL" that Modlight refused (the chosen code is taken) ended as done: the long
    /// address was copied and shown as the link, and nobody heard of the refusal. After an
    /// upload the file's own link stays, and the refusal is said.
    #[test]
    fn a_refused_short_link_is_said() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let host = stand_in_by(&runtime, |asked, _| match asked {
            asked if asked.starts_with("POST /upload") => {
                (200, r#"{"url":"http://127.0.0.1/u/abc"}"#)
            }
            _ => (409, r#"{"message":"","reason":"code-taken"}"#),
        });
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&host));
        let long = "https://example.com/a/long/address";
        let copied = |effects: &[TaskEffect]| {
            effects.iter().find_map(|effect| match effect {
                TaskEffect::CopyText(text) => Some(text.clone()),
                _ => None,
            })
        };
        let refusal = t(crate::l10n::uploaders::Modlight_Address_taken);

        let task = WorkerTask::url_shortener(long, TaskSettings::default());
        task.start(&ctx);
        let effects = effects_until_end(&receiver, task.id);
        assert_eq!(copied(&effects), None, "the long address is no short link");
        assert_eq!(task.status(), TaskStatus::Failed);
        let info = task.info();
        assert!(info.result.errors.errors[0].text.starts_with(refusal));
        assert_eq!(info.summary(), "", "and no entry in the history");

        let path = profile.path().join("a.bin");
        std::fs::write(&path, b"mine").unwrap();
        let settings = TaskSettings {
            after_upload_job: AfterUploadTasks::UseURLShortener
                .with(AfterUploadTasks::CopyURLToClipboard),
            ..TaskSettings::default()
        };
        let task = WorkerTask::file_upload(&path, settings, &ctx).unwrap();
        task.start(&ctx);
        let effects = effects_until_end(&receiver, task.id);
        assert_eq!(task.status(), TaskStatus::Completed, "the file is up");
        assert_eq!(copied(&effects).as_deref(), Some("http://127.0.0.1/u/abc"));
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                TaskEffect::ShowNotificationTip { text, .. } if text.starts_with(refusal)
            )),
            "nobody was told: {effects:?}"
        );
    }

    /// Of several files sent in one go the clipboard was left with the link of the one that
    /// was done last. It has them all, in the order the files came, however they ended.
    #[test]
    fn files_sent_together_leave_all_their_links() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let host = stand_in_by(&runtime, |_, sent| {
            let has = |what: &[u8]| sent.windows(what.len()).any(|part| part == what);
            match () {
                () if has(b"first file") => (200, r#"{"url":"http://127.0.0.1/1"}"#),
                () if has(b"second file") => (200, r#"{"url":"http://127.0.0.1/2"}"#),
                () if has(b"third file") => (200, r#"{"url":"http://127.0.0.1/3"}"#),
                () => (400, r#"{"message":"no"}"#),
            }
        });
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&host));
        let send = |names: &[&str], order: &[usize]| {
            let settings = TaskSettings {
                sent_together: Some(Default::default()),
                ..TaskSettings::default()
            };
            let tasks: Vec<_> = names
                .iter()
                .map(|name| {
                    let path = profile.path().join(name);
                    std::fs::write(&path, format!("{name} file")).unwrap();
                    WorkerTask::file_upload(&path, settings.clone(), &ctx).unwrap()
                })
                .collect();
            let mut copied = Vec::new();
            for &index in order {
                tasks[index].start(&ctx);
                for effect in effects_until_end(&receiver, tasks[index].id) {
                    if let TaskEffect::CopyText(text) = effect {
                        copied.push(text.replace("http://127.0.0.1/", ""));
                    }
                }
            }
            copied
        };
        assert_eq!(
            send(&["first", "bad", "second", "third"], &[2, 0, 1, 3]),
            ["2", "1\n2", "1\n2\n3"]
        );
        assert_eq!(send(&["third"], &[0]), ["3"], "the next ones begin anew");
    }

    /// "Shorten URL" with nobody signed in, and the sign-in window closed: the task ended as
    /// done, with a notice and an entry in the history for the long address.
    #[test]
    fn a_short_link_nobody_signed_in_for_is_no_result() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let long = "https://example.com/a/long/address";
        let task = WorkerTask::url_shortener(long, TaskSettings::default());
        task.start(&ctx);
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Ask {
                    question: TaskQuestion::SignIn,
                    reply,
                    ..
                } => {
                    let _ = reply.send(TaskAnswer::SignIn(false));
                }
                TaskMessage::Event {
                    event: TaskEvent::TaskCompleted,
                    ..
                } => break,
                TaskMessage::Ask { question, .. } => panic!("not expected: {question:?}"),
                _ => {}
            }
        }
        assert_eq!(task.info().summary(), "", "the long address is no result");
        // Nor is it one of a task that was stopped before its turn came.
        let task = WorkerTask::url_shortener(long, TaskSettings::default());
        task.stop(&ctx);
        assert_eq!(task.info().summary(), "");
    }

    /// "New paste" with nobody signed in, and the sign-in window closed: the paste was gone,
    /// on the disk and from the list, where only its name was left.
    #[test]
    fn a_paste_nobody_signed_in_for_is_kept() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let paste = b"an hour of work".to_vec();
        let task =
            WorkerTask::data_upload(DataType::File, paste.clone(), "a.md", Default::default());
        task.start(&ctx);
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Ask { reply, .. } => {
                    let _ = reply.send(TaskAnswer::SignIn(false));
                }
                TaskMessage::Event {
                    event: TaskEvent::TaskCompleted,
                    ..
                } => break,
                _ => {}
            }
        }
        let kept = task.info().file_path().to_string();
        assert_eq!(std::fs::read(&kept).ok(), Some(paste), "{kept:?}");
    }

    /// Captures of one second whose names say no more than that: each was written where the
    /// one before was, as long as they were saved at the same moment.
    #[test]
    fn captures_with_one_name_are_all_saved() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::SaveImageToFile,
            ..TaskSettings::default()
        };
        settings.upload_settings.name_format_pattern = "shot".into();
        settings.image_settings.file_exist_action =
            crate::tasks::settings::FileExistAction::UniqueName;
        let tasks: Vec<WorkerTask> = (0..8u8)
            .map(|n| {
                let mut picture = image::RgbaImage::new(320, 200);
                picture.put_pixel(0, 0, image::Rgba([n, 0, 0, 255]));
                let metadata = TaskMetadata {
                    image: Some(Arc::new(picture)),
                    ..TaskMetadata::default()
                };
                WorkerTask::image_upload(metadata, settings.clone(), None, &ctx)
            })
            .collect();
        for task in &tasks {
            task.start(&ctx);
        }
        for task in &tasks {
            let deadline = Instant::now() + Duration::from_secs(20);
            while task.info().file_path().is_empty() || task.with(|s| s.data.is_some()) {
                assert!(Instant::now() < deadline, "a task did not end");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        drop(receiver);
        let mut reds: Vec<u8> = tasks
            .iter()
            .map(|task| {
                let picture = image::open(task.info().file_path()).unwrap().to_rgba8();
                picture.get_pixel(0, 0).0[0]
            })
            .collect();
        reds.sort();
        assert_eq!(reds, (0..8).collect::<Vec<u8>>());
    }

    /// A finished task stays on the task list for the rest of the session, so it must
    /// not hold on to the decoded capture (tens of megabytes for a large screen) once
    /// nothing needs it: neither in `image` nor in `info.metadata.image`.
    #[test]
    fn a_finished_image_task_lets_go_of_its_picture() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        for toast in [false, true] {
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::None,
                ..TaskSettings::default()
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = toast;
            let picture = Arc::new(image::RgbaImage::new(64, 32));
            let metadata = TaskMetadata {
                image: Some(picture.clone()),
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, None, &ctx);
            task.start(&ctx);
            wait_for_end(&receiver, task.id);
            // The worker's last step runs just after the event; give it a moment.
            let deadline = Instant::now() + Duration::from_secs(5);
            while task.with(|s| s.data.is_some() || (!toast && s.image.is_some()))
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(task.status(), TaskStatus::Completed);
            if toast {
                // The notice is built from the task after it ended, so the picture is
                // still there until the task list lets go of it.
                assert!(task.with(|s| s.image.is_some()));
                task.release_image();
            }
            task.with(|s| {
                assert!(s.image.is_none(), "toast {toast}: the task's picture");
                assert!(
                    s.info.metadata.image.is_none(),
                    "toast {toast}: the picture kept in the task's metadata"
                );
            });
            assert_eq!(Arc::strong_count(&picture), 1, "toast {toast}");
        }
    }

    /// "Show QR code" after the upload (`AfterUploadTasks.ShowQRCode`) opens the QR code
    /// window over the link, as upstream's `TaskHelpers.OpenQRCode(Info.Result.ToString())`
    /// does. It was offered in the menus and the task settings but did nothing.
    #[test]
    fn show_qr_code_after_upload_opens_the_link_as_a_code() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let stored = stand_in(&runtime, 200, r#"{"url":"http://127.0.0.1/u/qr"}"#);
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&stored));
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::UploadImageToHost,
            after_upload_job: AfterUploadTasks::ShowQRCode,
            ..TaskSettings::default()
        };
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, None, &ctx);
        task.start(&ctx);
        let effects = effects_until_end(&receiver, task.id);
        assert_eq!(task.status(), TaskStatus::Completed);
        let shown: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                TaskEffect::ShowQrCode(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, ["http://127.0.0.1/u/qr"]);
    }

    /// "Show after upload window" is a setting of its own: it does not need the notice that
    /// a task has finished. With that one switched off the window never came.
    #[test]
    fn the_after_upload_window_does_not_need_the_notice() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let stored = stand_in(&runtime, 200, r#"{"url":"http://127.0.0.1/u/shot"}"#);
        for notice in [true, false] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&stored));
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::UploadImageToHost,
                after_upload_job: AfterUploadTasks::ShowAfterUploadWindow,
                ..TaskSettings::default()
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = notice;
            let metadata = TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(16, 8))),
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, None, &ctx);
            task.start(&ctx);
            wait_for_end(&receiver, task.id);
            let mut manager = crate::tasks::manager::TaskManager::new(None);
            manager.tasks.push(task.clone());
            let effects = manager
                .handle_event(task.id, TaskEvent::TaskCompleted, &ctx)
                .effects;
            let windows = effects
                .iter()
                .filter(|e| matches!(e, TaskEffect::ShowAfterUploadWindow(_)))
                .count();
            let notices = effects
                .iter()
                .filter(|e| matches!(e, TaskEffect::ShowNotification(_)))
                .count();
            assert_eq!((windows, notices), (1, usize::from(notice)));
        }
    }

    /// "Pin to screen" after a capture pins with the task's own settings
    /// (`TaskHelpers.PinToScreen(image, Info.TaskSettings)`): a hotkey with its own tool
    /// settings uses its pin options, and changes made in the pin go back to it. The
    /// window used to pin with the default task settings whatever the hotkey said.
    #[test]
    fn pin_to_screen_carries_the_tasks_own_settings() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::PinToScreen,
            use_default_tools_settings: false,
            hotkey: Some(42),
            ..TaskSettings::default()
        };
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            scale: Some(2.0),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, None, &ctx);
        task.start(&ctx);
        let effects = effects_until_end(&receiver, task.id);
        let pinned: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                TaskEffect::PinToScreen(image, scale, settings) => {
                    Some(((image.width(), *scale), settings))
                }
                _ => None,
            })
            .collect();
        assert_eq!(pinned.len(), 1);
        // The scale goes along: a capture of a Retina display was pinned at twice its size.
        assert_eq!(pinned[0].0, (16, Some(2.0)));
        assert_eq!(pinned[0].1.hotkey, Some(42));
        assert!(!pinned[0].1.use_default_tools_settings);
    }

    /// A capture of a Retina screen is saved and copied with its size: it opened in Preview,
    /// and landed in a letter, twice as large as it had been on the screen. One the image
    /// effects made half as large has a pixel to a point.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_capture_keeps_the_size_it_had_on_the_screen() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for (made, wanted) in [((400, 200), Some(2.0)), ((200, 100), None)] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context(&runtime, profile.path());
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::AddImageEffects
                    .with(AfterCaptureTasks::CopyImageToClipboard)
                    .with(AfterCaptureTasks::SaveImageToFile),
                ..TaskSettings::default()
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            let metadata = TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(400, 200))),
                scale: Some(2.0),
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &ctx);
            task.start(&ctx);
            let mut copied = Vec::new();
            loop {
                match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                    TaskMessage::Event {
                        event: TaskEvent::TaskCompleted,
                        ..
                    } => break,
                    TaskMessage::Ask { reply, .. } => {
                        let picture = image::RgbaImage::new(made.0, made.1);
                        let _ = reply.send(TaskAnswer::Annotated(Some(Arc::new(picture))));
                    }
                    TaskMessage::Effect(TaskEffect::CopyImage(_, scale)) => copied.push(scale),
                    _ => {}
                }
            }
            assert_eq!(copied, [wanted.or(Some(1.0))], "{made:?}");
            let saved = PathBuf::from(task.info().file_path());
            assert_eq!(crate::density::of_file(&saved), wanted, "{made:?}");
        }
    }

    /// With "Cover private data in captures" nothing gets a capture as it was: neither the
    /// editor nor the clipboard nor a file. One whose text could not be read is saved and goes
    /// nowhere, and so is one that was stopped meanwhile.
    #[test]
    fn a_capture_is_covered_before_anything_is_done_with_it() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let picture = |shade| {
            Arc::new(image::RgbaImage::from_pixel(
                40,
                20,
                image::Rgba([shade; 4]),
            ))
        };
        let covered = || Ok(Some((picture(200), "e-mail".to_string())));
        // What the reader answers (`None`: "Stop" is pressed), whether it is a capture; which
        // pictures were shown and copied, how it ended.
        type Read = Option<Result<Option<(Arc<image::RgbaImage>, String)>, String>>;
        let cases: [(Read, bool, &[u8], TaskStatus); 5] = [
            (Some(covered()), true, &[200, 200], TaskStatus::Completed),
            (Some(Ok(None)), true, &[100, 100], TaskStatus::Completed),
            (Some(Err("no engine".into())), true, &[], TaskStatus::Failed),
            (None, true, &[], TaskStatus::Stopped),
            (Some(covered()), false, &[100, 100], TaskStatus::Completed),
        ];
        for (i, (read, captured, wanted, status)) in cases.into_iter().enumerate() {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context(&runtime, profile.path());
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::AnnotateImage
                    .with(AfterCaptureTasks::CopyImageToClipboard)
                    .with(AfterCaptureTasks::SaveImageToFile)
                    .with(AfterCaptureTasks::DeleteFile)
                    .with(AfterCaptureTasks::UploadImageToHost),
                ..TaskSettings::default()
            };
            settings.image_settings.cover_private_data = true;
            settings.image_settings.image_auto_use_jpeg = false;
            let metadata = TaskMetadata {
                image: Some(picture(100)),
                captured,
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &ctx);
            // Nobody is signed in, so it is saved whatever else is asked for.
            task.start(&ctx);
            let mut seen = Vec::new();
            let mut looked = false;
            loop {
                match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                    TaskMessage::Event {
                        event: TaskEvent::TaskCompleted,
                        ..
                    } => break,
                    TaskMessage::Ask {
                        question, reply, ..
                    } => {
                        let answer = match question {
                            TaskQuestion::CoverPrivateData(given) => {
                                assert_eq!(given.get_pixel(0, 0).0[0], 100, "case {i}");
                                assert_eq!(task.info().status, t(port::PrivateDataLooking));
                                looked = true;
                                match &read {
                                    Some(read) => TaskAnswer::Covered(read.clone()),
                                    None => {
                                        task.stop(&ctx);
                                        // Answered too late.
                                        std::mem::forget(reply);
                                        continue;
                                    }
                                }
                            }
                            TaskQuestion::Annotate(image) => {
                                seen.push(image.get_pixel(0, 0).0[0]);
                                TaskAnswer::Annotated(Some(image))
                            }
                            TaskQuestion::SignIn => TaskAnswer::SignIn(false),
                            other => panic!("not expected: {other:?}"),
                        };
                        let _ = reply.send(answer);
                    }
                    TaskMessage::Effect(TaskEffect::CopyImage(image, _)) => {
                        seen.push(image.get_pixel(0, 0).0[0]);
                    }
                    _ => {}
                }
            }
            assert_eq!(looked, captured, "case {i}");
            assert_eq!(seen, wanted, "case {i}");
            let info = task.info();
            let saved = image::open(info.file_path()).unwrap().to_rgba8();
            let shade = wanted.first().copied().unwrap_or(100);
            assert_eq!(saved.get_pixel(0, 0).0[0], shade, "case {i}");
            let whole = (task.status(), info.is_upload_job());
            // Without an account an upload ends as "Stopped"; what matters is that it was tried.
            assert_eq!(whole.1, !wanted.is_empty(), "case {i}");
            if wanted.is_empty() {
                assert_eq!(whole.0, status, "case {i}");
            }
            let kinds = info.metadata.covered.as_deref();
            assert_eq!(
                kinds,
                (captured && wanted == [200, 200]).then_some("e-mail")
            );
        }
    }

    /// "Scan QR code" and "Save thumbnail image to file" are tasks of their own: without
    /// "Save image to file" (or an upload) beside them they did nothing, and said nothing.
    #[test]
    fn a_task_that_needs_no_saved_picture_runs_without_one() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::CopyImageToClipboard
                .with(AfterCaptureTasks::ScanQRCode)
                .with(AfterCaptureTasks::SaveThumbnailImageToFile),
            ..TaskSettings::default()
        };
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(640, 320))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, Some("code"), &ctx);
        task.start(&ctx);
        let effects = effects_until_end(&receiver, task.id);
        let scanned = effects
            .iter()
            .filter(|e| matches!(e, TaskEffect::ScanQrCodeIn(image) if image.width() == 640))
            .count();
        assert_eq!(scanned, 1, "{effects:?}");
        let info = task.info();
        assert_eq!(info.file_path(), "", "the picture itself is not saved");
        let thumbnail = PathBuf::from(&info.thumbnail_file_path);
        assert!(thumbnail.is_file(), "{thumbnail:?}");
    }

    /// "Perform actions" with a program that converts the picture, for two captures that
    /// have the same name (a pattern of the day or of the window's title). The first
    /// one's result lies there when the second is converted: it was written over, and
    /// where the program does not write over files (ffmpeg) or failed, the task went on
    /// with it: the first picture was uploaded again, and "Delete input file" deleted the
    /// second one, the only copy.
    #[cfg(unix)]
    #[test]
    fn a_converted_picture_never_takes_the_place_of_another() {
        use crate::tasks::actions::ExternalProgram;
        use crate::tasks::settings::{FileExistAction, ImageFormat};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut wrong = Vec::new();
        for (program, args, overwrite) in [
            ("/bin/cp", "$input $output", false),
            // Leaves alone what is there, as ffmpeg does.
            ("/bin/cp", "-n $input $output", true),
            ("/bin/cp", "-n $input $output", false),
            ("/bin/cp", "$input $output", true),
        ] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context(&runtime, profile.path());
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::SaveImageToFile
                    .with(AfterCaptureTasks::PerformActions),
                ..TaskSettings::default()
            };
            settings.image_settings.image_format = ImageFormat::PNG;
            settings.image_settings.image_auto_use_jpeg = false;
            settings.image_settings.file_exist_action = match overwrite {
                true => FileExistAction::Overwrite,
                false => FileExistAction::UniqueName,
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            settings.external_programs = vec![ExternalProgram {
                is_active: true,
                path: Some(program.into()),
                args: Some(args.into()),
                output_extension: Some("out".into()),
                delete_input_file: true,
                ..ExternalProgram::default()
            }];
            let capture = |width: u32| {
                let metadata = TaskMetadata {
                    image: Some(Arc::new(image::RgbaImage::new(width, 8))),
                    ..TaskMetadata::default()
                };
                let task =
                    WorkerTask::image_upload(metadata, settings.clone(), Some("Notes"), &ctx);
                task.start(&ctx);
                wait_for_end(&receiver, task.id);
                PathBuf::from(task.info().file_path())
            };
            let width = |path: &Path| {
                let picture = image::load_from_memory(&std::fs::read(path).unwrap()).unwrap();
                picture.width()
            };
            capture(10);
            let second = capture(20);
            let what = format!("{program} {args}, overwrite: {overwrite}");
            if width(&second) != 20 {
                wrong.push(format!("{what}: went on with the older picture"));
            }
            let folder = std::fs::read_dir(second.parent().unwrap()).unwrap();
            let kept: Vec<u32> = folder.flatten().map(|file| width(&file.path())).collect();
            if !kept.contains(&20) {
                wrong.push(format!("{what}: the new picture is gone"));
            }
            if !overwrite && !kept.contains(&10) {
                wrong.push(format!("{what}: the older picture is gone"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// A sub folder named after the window (`%t`) whose title is longer than a folder's
    /// name may be (255 UTF-16 units), as a browser's over a long post. The folder could
    /// not be made, so the capture was not saved.
    #[test]
    fn a_long_window_title_still_names_a_folder() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        for title in [
            "a".repeat(256),
            "\u{65e5}".repeat(300),
            "\u{1f642}".repeat(128),
        ] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context(&runtime, profile.path());
            if let Ok(mut app) = ctx.settings.write() {
                app.save_image_sub_folder_pattern_window = Some("%pn/%t".into());
            }
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::SaveImageToFile,
                ..TaskSettings::default()
            };
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            let metadata = TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(16, 8))),
                window_title: Some(title.clone()),
                process_name: Some("Safari".into()),
                ..TaskMetadata::default()
            };
            let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &ctx);
            task.start(&ctx);
            let effects = effects_until_end(&receiver, task.id);
            assert!(
                !effects
                    .iter()
                    .any(|e| matches!(e, TaskEffect::MessageBox { .. })),
                "{effects:?}"
            );
            let saved = PathBuf::from(task.info().file_path());
            assert!(saved.is_file(), "{}", saved.display());
            let folder = saved.parent().unwrap().file_name().unwrap();
            let folder = folder.to_string_lossy().into_owned();
            assert!(title.starts_with(&folder) && !folder.is_empty(), "{folder}");
        }
    }

    /// The same for the file's own name, once the limits of "Advanced" are raised or
    /// switched off (0).
    #[test]
    fn a_long_window_title_still_names_a_file() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for title in ["a".repeat(252), "\u{65e5}".repeat(300)] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context(&runtime, profile.path());
            let mut settings = TaskSettings {
                after_capture_job: AfterCaptureTasks::SaveImageToFile
                    .with(AfterCaptureTasks::SaveThumbnailImageToFile),
                ..TaskSettings::default()
            };
            settings.upload_settings.name_format_pattern_active_window = "%t".into();
            settings.advanced_settings.name_pattern_max_length = 0;
            settings.advanced_settings.name_pattern_max_title_length = 0;
            settings.image_settings.file_exist_action =
                crate::tasks::settings::FileExistAction::UniqueName;
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            let metadata = TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(16, 8))),
                window_title: Some(title.clone()),
                ..TaskMetadata::default()
            };
            // Twice: the second one is numbered.
            for _ in 0..2 {
                let task = WorkerTask::image_upload(metadata.clone(), settings.clone(), None, &ctx);
                task.start(&ctx);
                wait_for_end(&receiver, task.id);
                let info = task.info();
                assert!(
                    Path::new(info.file_path()).is_file(),
                    "{}",
                    info.file_path()
                );
                let thumbnail = &info.thumbnail_file_path;
                assert!(Path::new(thumbnail).is_file(), "{thumbnail}");
            }
        }
    }

    /// An image processed during a file upload ("Process images during file upload": the
    /// effects, the editor, the image format) that could not go out is queued as the
    /// task's own bytes. The queue used to take the original file because it was still
    /// on disk, and sent the unprocessed picture under the processed name (`.jpg` here,
    /// holding the PNG it was made from).
    #[test]
    fn a_processed_picture_is_queued_as_processed() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let unavailable = stand_in(&runtime, 503, r#"{"message":"Later."}"#);
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&unavailable));
        if let Ok(mut settings) = ctx.settings.write() {
            settings.max_upload_fail_retry = 0;
        }
        let original = profile.path().join("photo.png");
        image::RgbaImage::from_pixel(16, 8, image::Rgba([200, 30, 30, 255]))
            .save(&original)
            .unwrap();
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::UploadImageToHost,
            ..TaskSettings::default()
        };
        settings.advanced_settings.process_images_during_file_upload = true;
        settings.image_settings.image_format = crate::tasks::settings::ImageFormat::JPEG;
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let task = WorkerTask::file_upload(&original, settings, &ctx).unwrap();
        task.start(&ctx);
        wait_for_end(&receiver, task.id);
        assert_eq!(task.status(), TaskStatus::Stopped, "handed to the queue");
        let queued = ctx.queue.snapshot();
        assert_eq!(queued.len(), 1);
        let item = &queued[0];
        assert_eq!(item.file_name, "photo.jpg");
        assert!(
            item.owns_source,
            "a copy of the task's bytes, not the original"
        );
        let sent = std::fs::read(&item.source_path).unwrap();
        assert_eq!(&sent[..2], &[0xFF, 0xD8], "the JPEG the task made");
        assert!(original.is_file(), "the original is left alone");
    }

    /// The same picture with an action switched on, whatever its program does. It was run
    /// on the person's own file, which the task took for its result: what was drawn over
    /// the picture was gone, and the original went out.
    #[cfg(unix)]
    #[test]
    fn an_action_does_not_send_the_original_of_a_processed_picture() {
        use crate::tasks::actions::ExternalProgram;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let sent: Arc<Mutex<Vec<u8>>> = Arc::default();
        let origin = {
            let sent = sent.clone();
            stand_in_by(&runtime, move |asked, body| {
                if asked.contains(" /upload") {
                    *sent.lock().unwrap() = body.to_vec();
                }
                (200, r#"{"url":"http://127.0.0.1/u/abc"}"#)
            })
        };
        let annotated = AfterCaptureTasks::AnnotateImage
            .with(AfterCaptureTasks::PerformActions)
            .with(AfterCaptureTasks::UploadImageToHost);
        for (job, runs) in [
            (annotated, false),
            // Saved, the picture has a file of its own, and the action is run on that.
            (annotated.with(AfterCaptureTasks::SaveImageToFile), true),
        ] {
            let profile = tempfile::tempdir().unwrap();
            let (ctx, receiver) = context_at(&runtime, profile.path(), Some(&origin));
            let original = profile.path().join("passport.png");
            image::RgbaImage::new(16, 8).save(&original).unwrap();
            let mut settings = TaskSettings {
                after_capture_job: job,
                ..TaskSettings::default()
            };
            settings.advanced_settings.process_images_during_file_upload = true;
            settings.external_programs = vec![ExternalProgram {
                is_active: true,
                path: Some("/usr/bin/touch".into()),
                args: Some("$input.seen".into()),
                ..ExternalProgram::default()
            }];
            settings
                .general_settings
                .show_toast_notification_after_task_completed = false;
            let task = WorkerTask::file_upload(&original, settings, &ctx).unwrap();
            task.start(&ctx);
            loop {
                match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                    TaskMessage::Event {
                        event: TaskEvent::TaskCompleted,
                        ..
                    } => break,
                    TaskMessage::Ask {
                        question: TaskQuestion::Annotate(_),
                        reply,
                        ..
                    } => {
                        let drawn_over = image::RgbaImage::new(33, 22);
                        let _ = reply.send(TaskAnswer::Annotated(Some(Arc::new(drawn_over))));
                    }
                    TaskMessage::Ask { question, .. } => panic!("not expected: {question:?}"),
                    _ => {}
                }
            }
            let body = std::mem::take(&mut *sent.lock().unwrap());
            let at = body.windows(4).position(|w| w == b"\x89PNG").unwrap();
            let picture = image::load_from_memory(&body[at..]).unwrap();
            assert_eq!(
                (picture.width(), picture.height()),
                (33, 22),
                "{job:?}: the picture as it was annotated"
            );
            let seen = format!("{}.seen", task.info().file_path());
            assert_eq!(Path::new(&seen).exists(), runs, "{job:?}: the action");
        }
    }

    /// With the thumbnail's suffix cleared, the thumbnail of a JPEG has the picture's own
    /// name: with "Overwrite" the small one took the place of the picture just saved.
    #[test]
    fn a_thumbnail_never_takes_its_pictures_place() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::SaveImageToFile
                .with(AfterCaptureTasks::SaveThumbnailImageToFile),
            ..TaskSettings::default()
        };
        settings.image_settings.image_format = crate::tasks::settings::ImageFormat::JPEG;
        settings.image_settings.file_exist_action =
            crate::tasks::settings::FileExistAction::Overwrite;
        settings.image_settings.thumbnail_name = String::new();
        settings.image_settings.thumbnail_width = 10;
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(64, 32))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &ctx);
        task.start(&ctx);
        wait_for_end(&receiver, task.id);
        let info = task.info();
        assert_eq!(image::image_dimensions(info.file_path()).unwrap(), (64, 32));
        assert_ne!(info.thumbnail_file_path, info.file_path());
        assert_eq!(
            image::image_dimensions(&info.thumbnail_file_path).unwrap(),
            (10, 5)
        );
    }

    /// "This file already exists", and the new name typed there is another file's: that
    /// one was written over without a word.
    #[test]
    fn a_new_name_that_is_taken_too_is_asked_about() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::SaveImageToFile,
            ..TaskSettings::default()
        };
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let folder = ctx.screenshots_folder(&settings, None);
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["shot.png", "invoice.png"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, Some("shot"), &ctx);
        task.start(&ctx);
        let mut asked = Vec::new();
        loop {
            match receiver.recv_timeout(Duration::from_secs(10)).unwrap() {
                TaskMessage::Event {
                    event: TaskEvent::TaskCompleted,
                    ..
                } => break,
                TaskMessage::Ask {
                    question: TaskQuestion::FileExists { path },
                    reply,
                    ..
                } => {
                    asked.push(path.file_name().unwrap().to_string_lossy().into_owned());
                    let name = ["invoice.png", "invoice 2.png"][asked.len() - 1];
                    let _ = reply.send(TaskAnswer::FileExists(Some(folder.join(name))));
                }
                _ => {}
            }
        }
        let held = std::fs::read(folder.join("invoice.png")).unwrap();
        assert_eq!(held, b"invoice.png", "somebody's file");
        assert_eq!(asked, ["shot.png", "invoice.png"]);
        assert_eq!(task.info().file_name, "invoice 2.png");
        assert!(image::image_dimensions(folder.join("invoice 2.png")).is_ok());
    }

    /// When the picture cannot be written where the save panel said, the panel opens
    /// again with the name just chosen there (`sfd.FileName = Info.FileName`), not the
    /// name the task started with.
    #[test]
    fn a_failed_save_as_asks_again_with_the_name_just_chosen() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let (ctx, receiver) = context(&runtime, profile.path());
        // A file where the chosen folder should be: the write fails.
        let blocker = profile.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let mut settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::SaveImageToFileWithDialog,
            ..TaskSettings::default()
        };
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let metadata = TaskMetadata {
            image: Some(Arc::new(image::RgbaImage::new(16, 8))),
            ..TaskMetadata::default()
        };
        let task = WorkerTask::image_upload(metadata, settings, Some("first"), &ctx);
        task.start(&ctx);
        let mut asked = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(left) {
                Ok(TaskMessage::Event {
                    task: id,
                    event: TaskEvent::TaskCompleted,
                }) if id == task.id => break,
                Ok(TaskMessage::Ask {
                    question: TaskQuestion::SaveAs { file_name, .. },
                    reply,
                    ..
                }) => {
                    let answer = if asked.is_empty() {
                        Some(blocker.join("chosen.png"))
                    } else {
                        None
                    };
                    asked.push(file_name);
                    let _ = reply.send(TaskAnswer::SaveAs(answer));
                }
                Ok(TaskMessage::Ask { question, .. }) => panic!("not expected: {question:?}"),
                Ok(_) => {}
                Err(error) => panic!("the task did not end: {error}"),
            }
        }
        assert_eq!(asked, ["first.png", "chosen.png"]);
    }
}
