//! The window's side of uploading: it owns the task list and the offline queue, answers
//! the questions tasks ask, performs what they ask for (clipboard, notices, sounds,
//! windows), keeps the Upload tab's history, and turns menu entries and drops into
//! `UploadManager` calls. The rules live in `modlight-core::tasks`; this is the glue.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
use std::sync::{Arc, RwLock};

use modlight_core::custom_uploader::{CustomUploaderStore, CustomUploaders};
use modlight_core::history::HistoryStore;
use modlight_core::l10n::{Arg, format, port, s, t};
use modlight_core::messages;
use modlight_core::tasks::context::TaskContext;
use modlight_core::tasks::host::{
    CopyChoice, MessageIcon, NotificationSound, TaskAnswer, TaskChannel, TaskEffect, TaskEvent,
    TaskMessage, TaskQuestion,
};
use modlight_core::tasks::info::{DataType, TaskStatus};
use modlight_core::tasks::manager::TaskManager;
use modlight_core::tasks::settings::{AppUploadSettings, SentTogether, TaskSettings};
use modlight_core::tasks::upload_manager::{self, ClipboardContent};
use modlight_core::upload::queue::{AccountSlot, QueueAccount, QueueEvent, UploadQueue};
use modlight_core::upload::store::QueueStore;
use modlight_core::upload::transport::ApiTransport;
use tokio::sync::oneshot;

use crate::dialogs::after_upload::{AfterUpload, AfterUploadAction, create_formats};
use crate::dialogs::already_there::{AlreadyThere, AlreadyThereOutcome};
use crate::dialogs::before_upload::{BeforeUpload, BeforeUploadOutcome};
use crate::dialogs::clipboard_upload::{ClipboardOutcome, ClipboardUpload};
use crate::dialogs::drop_window::{DropOutcome, DropWindow};
use crate::dialogs::file_exists::FileExists;
use crate::dialogs::message::MessageBox;
use crate::dialogs::paste::{PasteOutcome, PasteWindow};
use crate::dialogs::shorten_url::ShortenUrl;
use crate::dialogs::text_upload::TextUpload;
use crate::dialogs::upload_confirm::{UploadConfirm, UploadConfirmOutcome, UploadQuestion};
use crate::dialogs::upload_file::{self, Seen};
use crate::dialogs::uploader_question::{Asked, Outcome as QuestionOutcome, UploaderQuestion};
use crate::dialogs::url_upload::UrlUpload;
use crate::sent_folder::{SentFolder, question_about};
use crate::state::{AppState, Effect};
use crate::upload_tab::COPY_ACKNOWLEDGEMENT;

/// What the clipboard may hold, as [`AppState::read_clipboard`] asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardKind {
    Files,
    Image,
    Text,
}

/// Upstream's order (`ClipboardUpload`, `ClipboardUploadWindow`): a picture, then text,
/// then a file list. On a Mac a copied file also leaves its icon and its name on the
/// pasteboard, so there the file list is asked for first.
const CLIPBOARD_ORDER: [ClipboardKind; 3] = if cfg!(windows) {
    [
        ClipboardKind::Image,
        ClipboardKind::Text,
        ClipboardKind::Files,
    ]
} else {
    [
        ClipboardKind::Files,
        ClipboardKind::Image,
        ClipboardKind::Text,
    ]
};

/// A question a task is waiting on, and where the answer goes.
pub struct PendingAsk {
    pub task: u64,
    pub question: TaskQuestion,
    pub reply: oneshot::Sender<TaskAnswer>,
}

/// What a multi-file confirmation is about (`files`), and the paths of the same
/// request that come after it (`rest`), uploaded whatever the answer, as upstream's
/// loop goes on after a nested `UploadFile(folder)` returns.
pub struct PendingFiles {
    pub files: Vec<PathBuf>,
    pub rest: Vec<PathBuf>,
    pub settings: TaskSettings,
    /// Not upstream: the folder the files are in, unless they go without it.
    pub folder: Option<SentFolder>,
}

/// The upload windows that are open.
#[derive(Default)]
pub struct UploadWindows {
    /// The large-file question of the task at the head of the asks.
    pub large_file: Option<UploadConfirm>,
    /// The many-files question, with what it is about.
    pub multi_upload: Option<(UploadConfirm, PendingFiles)>,
    /// Many-files questions waiting for that window (upstream's are modal, one at a
    /// time).
    pub multi_upload_waiting: VecDeque<PendingFiles>,
    pub file_exists: Option<FileExists>,
    pub already_there: Option<AlreadyThere>,
    pub before_upload: Option<BeforeUpload>,
    pub after_uploads: Vec<AfterUpload>,
    pub paste: Option<PasteWindow>,
    pub text_upload: Option<TextUpload>,
    pub shorten_url: Option<ShortenUrl>,
    pub url_upload: Option<UrlUpload>,
    pub clipboard_upload: Option<(ClipboardUpload, TaskSettings)>,
    pub drop_window: Option<DropWindow>,
    pub messages: VecDeque<MessageBox>,
    /// What a custom uploader asks, for the oldest such question; and what it shows.
    pub custom_question: Option<UploaderQuestion>,
    pub custom_outputs: VecDeque<UploaderQuestion>,
}

/// A file that appeared, and the id of the watched folder it appeared in.
type WatchedFile = (PathBuf, u64);

/// The id of a watched folder, and its watch or the folder that is not there.
type StartedWatch = (u64, Result<modlight_core::watch::WatchFolder, PathBuf>);

/// Everything uploading needs, held by the app state.
pub struct Uploads {
    pub tasks: TaskManager,
    pub ctx: TaskContext,
    pub receiver: std::sync::mpsc::Receiver<TaskMessage>,
    pub queue: UploadQueue,
    pub account: AccountSlot,
    pub asks: VecDeque<PendingAsk>,
    pub windows: UploadWindows,
    next_window_key: u64,
    /// The watched folders, and the channel their files arrive on, each with its folder's id.
    watched: Vec<WatchedFolder>,
    watch_channel: (
        std::sync::mpsc::Sender<WatchedFile>,
        std::sync::mpsc::Receiver<WatchedFile>,
    ),
    next_watch_id: u64,
    /// What [`Uploads::watch`] was last asked for, and what looks after it: a folder on a
    /// drive that is not there comes back with it.
    watch_entries: Vec<(modlight_core::watch::WatchFolderSettings, WatchSource)>,
    watch_keeper: Option<modlight_core::watch::Keeper>,
    watch_changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The watches that were started, and the folders that are not there.
    watch_started: (
        std::sync::mpsc::Sender<StartedWatch>,
        std::sync::mpsc::Receiver<StartedWatch>,
    ),
    watch_missing: Vec<PathBuf>,
    /// The thread that moves watched files to the screenshots folder, one after another
    /// (from another drive that is a copy, which stopped the windows until it was done).
    watch_mover: Option<std::sync::mpsc::Sender<WatchedMove>>,
    /// The number of the file it is moving now; zero, none.
    moving: Arc<AtomicU64>,
    moved_channel: (
        std::sync::mpsc::Sender<MovedFile>,
        std::sync::mpsc::Receiver<MovedFile>,
    ),
    /// `CustomUploaders.json`. Change it through [`AppState::change_custom_uploaders`], so
    /// that the tasks hear of it.
    pub custom_uploaders: CustomUploaderStore,
    /// What was said to be done with every file of this batch the account has already.
    same_for_copies: Option<CopyChoice>,
}

/// Where a watched file is now, and the settings it is to be uploaded with.
type MovedFile = (PathBuf, TaskSettings);

/// What was under files when they were dropped on the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DroppedOn {
    /// A folder of My space, by its id.
    Folder(String),
    /// My space elsewhere: into the folder that is open.
    MySpace,
    Window,
}

/// Whose task settings a watched folder uploads with (`WatchFolder.TaskSettings`).
#[derive(Clone, Debug, PartialEq)]
pub enum WatchSource {
    /// `Program.DefaultTaskSettings`.
    Defaults,
    /// A hotkey's own `TaskSettings`, as stored; resolved against the defaults when a
    /// file arrives (`GetSafeTaskSettings`).
    Hotkey(serde_json::Value),
}

/// One folder being watched.
struct WatchedFolder {
    /// What its files arrive with.
    id: u64,
    folder: modlight_core::watch::WatchFolderSettings,
    source: WatchSource,
    /// None while it is being started.
    watcher: Option<modlight_core::watch::WatchFolder>,
}

/// A watched file on its way to the screenshots folder, and what it is uploaded with.
struct WatchedMove {
    path: PathBuf,
    target: PathBuf,
    settings: TaskSettings,
}

/// How often the watched folders are looked after.
const WATCH_KEEPER: std::time::Duration = std::time::Duration::from_secs(10);

fn is_custom_question(question: &TaskQuestion) -> bool {
    matches!(
        question,
        TaskQuestion::CustomUploaderInput { .. } | TaskQuestion::CustomUploaderSelect { .. }
    )
}

impl Uploads {
    /// Build the task machinery over `profile`. `waker` repaints the window when a task
    /// or the queue has news. Nothing is read or written until [`AppState::start_uploads`].
    pub fn new(
        api: modlight_api::Api,
        runtime: tokio::runtime::Handle,
        profile: &Path,
        settings: AppUploadSettings,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Uploads {
        let account: AccountSlot = Arc::new(RwLock::new(None));
        let tus = modlight_api::TusClient::new(env!("CARGO_PKG_VERSION"))
            .expect("the transfer client starts");
        let transport = Arc::new(ApiTransport::with_tus(api.clone(), tus.clone()));
        let queue = UploadQueue::new(
            QueueStore::new(profile),
            account.clone(),
            transport,
            Arc::new(crate::platform::network::network_available),
        );
        queue.set_waker(waker.clone());
        let (channel, receiver) = TaskChannel::new(waker);
        let auto_increment = settings.name_parser_auto_increment_number;
        let ctx = TaskContext {
            api,
            tus,
            account: account.clone(),
            queue: queue.clone(),
            channel,
            runtime,
            settings: Arc::new(RwLock::new(settings)),
            personal_folder: profile.to_path_buf(),
            auto_increment: Arc::new(AtomicI64::new(auto_increment)),
            strip_png_color_space: Arc::new(AtomicBool::new(false)),
            custom_uploaders: Default::default(),
        };
        Uploads {
            tasks: TaskManager::new(None),
            ctx,
            receiver,
            queue,
            account,
            asks: VecDeque::new(),
            windows: UploadWindows::default(),
            next_window_key: 0,
            watched: Vec::new(),
            watch_channel: std::sync::mpsc::channel(),
            next_watch_id: 0,
            watch_entries: Vec::new(),
            watch_keeper: None,
            watch_changed: Default::default(),
            watch_started: std::sync::mpsc::channel(),
            watch_missing: Vec::new(),
            watch_mover: None,
            moving: Default::default(),
            moved_channel: std::sync::mpsc::channel(),
            custom_uploaders: CustomUploaderStore::default(),
            same_for_copies: None,
        }
    }

    pub fn window_key(&mut self) -> u64 {
        self.next_window_key += 1;
        self.next_window_key
    }

    /// Whether a window of the upload flow blocks the main window.
    pub fn modal_open(&self) -> bool {
        self.windows.multi_upload.is_some()
    }
}

impl AppState {
    /// The application settings the task flow reads, as of now.
    pub fn app_upload_settings(&self) -> AppUploadSettings {
        self.uploads.ctx.app_settings()
    }

    /// Default task settings (`TaskSettings.GetDefaultTaskSettings`).
    pub fn default_task_settings(&self) -> TaskSettings {
        TaskSettings::defaults_from(&self.config)
    }

    /// Settings aimed at one folder (`TargetedSettings`), or at My space with none: for
    /// Modlight, whatever the custom uploaders say.
    pub fn targeted_settings(&self, folder: Option<String>) -> TaskSettings {
        let mut settings = self.default_task_settings();
        settings.modlight_folder_id = folder;
        settings.modlight_only = true;
        settings
    }

    /// Read `CustomUploaders.json`; a file that cannot be read is said out loud.
    pub fn load_custom_uploaders(&mut self) {
        let mut store = CustomUploaderStore::load(&self.env.profile);
        if let Some(problem) = store.take_problem() {
            self.uploads.windows.messages.push_back(MessageBox::new(
                "Modlight",
                &problem.text(),
                MessageIcon::Warning,
            ));
        }
        self.uploads.custom_uploaders = store;
        self.publish_custom_uploaders();
    }

    /// Hand the tasks the custom uploaders as they are now. Those that run keep theirs.
    pub fn publish_custom_uploaders(&mut self) {
        let snapshot = self.uploads.custom_uploaders.snapshot();
        self.uploads.ctx.set_custom_uploaders(snapshot);
        // One waits in the before-upload window for an uploader to be chosen: it takes the
        // choice. The window went on saying that none was.
        let signed_in = self.account.is_signed_in();
        let uploaders = self.uploads.ctx.custom_uploaders();
        if let Some(window) = self.uploads.windows.before_upload.as_mut()
            && window.misses_uploader()
            && (uploaders.is_some() || signed_in)
        {
            if let Some(task) = self.uploads.tasks.find(window.task) {
                task.with(|s| s.info.custom_uploaders = uploaders.clone());
            }
            window.offer(uploaders, signed_in);
        }
    }

    /// Change the custom uploaders, save them and tell the tasks. A failed save is said
    /// out loud; the change holds for this run.
    pub fn change_custom_uploaders<R>(
        &mut self,
        change: impl FnOnce(&mut CustomUploaders) -> R,
    ) -> R {
        let (result, saved) = self.uploads.custom_uploaders.change(change);
        // Every key typed on the page saves; one failure is said once.
        let said = |error: &String| {
            let last = self.uploads.windows.messages.back();
            last.is_some_and(|m| m.text == *error)
        };
        if let Err(error) = saved
            && !said(&error)
        {
            self.uploads.windows.messages.push_back(MessageBox::new(
                "Modlight",
                &error,
                MessageIcon::Error,
            ));
        }
        self.publish_custom_uploaders();
        result
    }

    /// `Program.Settings.NameParserAutoIncrementNumber` changed outside a task (the naming
    /// page, the editor's own save): the counter the tasks name files with moves with the
    /// settings file, or the next capture would carry on from the old value and write it
    /// back over the new one.
    pub fn set_name_counter(&mut self, value: i64) {
        self.uploads
            .ctx
            .auto_increment
            .store(value, std::sync::atomic::Ordering::SeqCst);
        self.config
            .set("NameParserAutoIncrementNumber", serde_json::json!(value));
        self.config_dirty = true;
    }

    /// Start the queue and read the history; called once when the window opens.
    pub fn start_uploads(&mut self) {
        self.sync_upload_settings();
        self.sync_account_slot();
        self.load_custom_uploaders();
        self.uploads.queue.initialize(&self.rt.handle());
        self.open_history_file();
        let recent: Option<Vec<modlight_core::tasks::recent::RecentTask>> = self
            .config
            .get("RecentTasks")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let settings = self.app_upload_settings();
        self.uploads
            .tasks
            .recent
            .init(settings.recent_tasks_max_count, recent);
        if settings.recent_tasks_save
            && settings.recent_tasks_show_in_main_window
            && !self.uploads.tasks.recent.tasks.is_empty()
        {
            // `UpdateMainWindowList`: the recent uploads come back as finished rows.
            let restored: Vec<_> = self.uploads.tasks.recent.tasks.iter().cloned().collect();
            for recent in restored {
                let task = modlight_core::tasks::worker::WorkerTask::history(&recent);
                let id = task.id;
                let ctx = self.uploads.ctx.clone();
                self.uploads.tasks.start(task.clone(), &ctx);
                self.upload_tab.task_finished(id, &task.snapshot());
            }
        }
        self.load_upload_history();
        self.update_watch_folders();
        self.delete_unfinished_moves();
    }

    /// `HistoryManagerSQLite`: History.db in the personal folder. One that cannot be opened
    /// (damaged, held by another program) is said in the Upload tab and in the history
    /// windows: they were empty, as if there had never been anything, and what was uploaded
    /// went into no history without a word.
    pub(crate) fn open_history_file(&mut self) {
        let path = self
            .env
            .profile
            .join(modlight_core::history::HISTORY_FILE_NAME);
        match HistoryStore::open(&path) {
            Ok(store) => self.uploads.tasks.history = Some(Arc::new(store)),
            Err(error) => {
                log::warn!("Modlight: the history could not be opened: {error}");
                self.upload_tab.history_error = format(
                    t(s::Upload_HistoryUnreadable),
                    &[Arg::from(messages::plain(&error.to_string()))],
                );
            }
        }
    }

    /// What a move of a watched file left in the screenshots folder when the app was closed
    /// over it, or the computer went down.
    fn delete_unfinished_moves(&self) {
        if self.env.qa || self.mode != crate::app::Mode::Normal {
            return;
        }
        let mut folders: Vec<PathBuf> = self
            .watch_folder_entries()
            .iter()
            .filter(|(folder, _)| folder.move_files_to_screenshots_folder)
            .map(|(_, source)| self.watch_task_settings(source))
            .map(|settings| self.uploads.ctx.screenshots_folder(&settings, None))
            .collect();
        folders.dedup();
        self.uploads.ctx.runtime.spawn_blocking(move || {
            for folder in folders {
                modlight_core::tasks::naming::delete_unfinished_copies(&folder);
            }
        });
    }

    /// Hand the settings file's upload members to the tasks.
    pub fn sync_upload_settings(&mut self) {
        let settings = AppUploadSettings::from_config(&self.config);
        if let Ok(mut shared) = self.uploads.ctx.settings.write() {
            *shared = settings;
        }
        // `Program.Settings.PNGStripColorSpaceInformation`, read by `SaveImageAsStream`.
        let strip = self
            .config
            .get("PNGStripColorSpaceInformation")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        self.uploads
            .ctx
            .strip_png_color_space
            .store(strip, std::sync::atomic::Ordering::Relaxed);
    }

    /// Keep the queue's idea of who is signed in in step with the account.
    pub fn sync_account_slot(&mut self) {
        let wanted = self.account.credential().map(|credential| QueueAccount {
            host: credential.host,
            token: credential.token,
            tag: self.account.account().tag.clone(),
            display_name: self.account.display_name(),
        });
        let current = self.uploads.account.read().ok().map(|a| a.clone());
        if current.as_ref() != Some(&wanted)
            && let Ok(mut slot) = self.uploads.account.write()
        {
            let changed = slot.is_some() != wanted.is_some();
            if let (Some(was), Some(now)) = (slot.as_ref(), wanted.as_ref())
                && (&was.host, &was.token) == (&now.host, &now.token)
                && !now.tag.is_empty()
                && was.tag != now.tag
            {
                // One token is one account, whatever it is called today.
                self.uploads.queue.account_renamed(was, &now.tag);
            }
            *slot = wanted;
            if changed {
                self.uploads.queue.wake();
            }
        }
    }

    /// The work of one frame: account, task messages, queue events, watched folders.
    pub fn pump_uploads(&mut self, ctx: &egui::Context) {
        self.sync_account_slot();
        // `SetCurrentFolder` publishes the open folder as the ambient upload target.
        if modlight_core::upload::target::current() != self.space.current_folder {
            modlight_core::upload::target::set(self.space.current_folder.as_deref());
        }
        let messages: Vec<TaskMessage> = self.uploads.receiver.try_iter().collect();
        for message in messages {
            match message {
                TaskMessage::Event { task, event } => self.task_event(task, event, ctx),
                TaskMessage::Ask {
                    task,
                    question,
                    reply,
                } => self.task_ask(task, question, reply),
                TaskMessage::Effect(effect) => self.task_effect(effect, ctx),
            }
        }
        let mut snapshot_due = false;
        for event in self.uploads.queue.drain_events() {
            match event {
                QueueEvent::Changed | QueueEvent::Progressed => snapshot_due = true,
                QueueEvent::Finished(outcome) => {
                    snapshot_due = true;
                    let row = self.upload_tab.row_from_queue(&outcome);
                    self.upload_tab.insert(row);
                    let ctx_tasks = self.uploads.ctx.clone();
                    if self
                        .uploads
                        .tasks
                        .queued_upload_finished(&outcome, &ctx_tasks)
                    {
                        self.save_recent_tasks();
                    }
                    if outcome.succeeded {
                        // `OnQueuedUploadLanded`: the library hears about it too.
                        self.note_upload_landed(
                            outcome.item.folder_id.as_deref(),
                            outcome.item.length,
                        );
                        self.refresh_account_strip();
                    }
                }
                QueueEvent::Notice(text) => {
                    let title = format!("Modlight - {}", t(s::UploadQueue_SectionTitle));
                    self.show_notification_tip(&text, &title, None);
                }
            }
        }
        if snapshot_due || self.queue_snapshot_stale() {
            self.queue_snapshot = self.uploads.queue.snapshot();
            self.queue_snapshot_at = self.time;
        }
        if !self.queue_snapshot.is_empty() {
            // The countdowns tick once a second.
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.storage_catches_up(ctx);
        self.answer_sign_in_asks();
        self.pump_watch_folders();
        self.drop_stopped_questions();
        self.open_next_ask();
        self.commit_custom_draft_left();
    }

    fn queue_snapshot_stale(&self) -> bool {
        !self.queue_snapshot.is_empty() && self.time - self.queue_snapshot_at >= 1.0
    }

    // ------------------------------------------------------------------ events

    fn task_event(&mut self, id: u64, event: TaskEvent, ctx: &egui::Context) {
        let task_ctx = self.uploads.ctx.clone();
        let outcome = self.uploads.tasks.handle_event(id, event, &task_ctx);
        if outcome.changed && event != TaskEvent::UploadProgressChanged {
            // An upload that just landed changed the storage figure (throttled).
            self.refresh_account_strip();
        }
        for effect in outcome.effects {
            self.task_effect(effect, ctx);
        }
        if outcome.recent_changed {
            self.save_recent_tasks();
        }
        if outcome.finished
            && let Some(task) = self.uploads.tasks.find(id).cloned()
        {
            let state = task.snapshot();
            self.upload_tab.task_finished(id, &state);
            self.report_finished(&state);
            if !self.uploads.tasks.is_busy() {
                self.uploads.same_for_copies = None;
            }
            if self
                .app_upload_settings()
                .save_settings_after_task_completed
                && !self.uploads.tasks.is_busy()
            {
                self.save_config();
            }
        }
    }

    /// `ReportFinished`: the notice in the window's corner, and the library's tile.
    fn report_finished(&mut self, state: &modlight_core::tasks::worker::TaskState) {
        let info = &state.info;
        if !info.is_upload_job()
            || state.status == TaskStatus::Stopped
            || crate::upload_tab::was_declined(state)
        {
            return;
        }
        // A custom uploader has no folders, and nothing of it lands in My space.
        let custom = info.custom_uploader().is_some();
        // Not upstream, which takes the folder it was meant for when the server names none:
        // that one is gone, unless it was meant for none.
        let meant = info.modlight_folder_id.clone();
        let folder = info
            .modlight_landed_folder_id
            .clone()
            .or_else(|| meant.filter(|id| id == modlight_api::ROOT_FOLDER))
            .filter(|_| !custom);
        let landed = state.status != TaskStatus::Failed
            && !custom
            && !info.found_on_server
            && !matches!(
                info.job,
                modlight_core::tasks::info::TaskJob::ShortenUrl
                    | modlight_core::tasks::info::TaskJob::ShareUrl
            )
            && !info.result.url.is_empty();
        let name = crate::upload_tab::task_name(info);
        let link = if !info.result.shortened_url.is_empty() {
            info.result.shortened_url.clone()
        } else {
            info.result.url.clone()
        };
        if state.status == TaskStatus::Failed || link.is_empty() {
            let reason = crate::upload_tab::reason_for(info);
            self.toast_upload(t(s::MainWindow_ToastFailed), &name, &reason, true);
        } else {
            let place = if custom {
                String::new()
            } else {
                self.space.folder_name_for(folder.as_deref())
            };
            let title = if info.found_on_server {
                t(port::CopyFoundTitle).to_string()
            } else if place.is_empty() {
                t(s::MainWindow_ToastUploaded).to_string()
            } else {
                format(t(s::MainWindow_ToastUploadedTo), &[Arg::from(place)])
            };
            self.toast_upload(&title, &name, &link, false);
        }
        if landed {
            let size = if !info.file_path().is_empty() {
                std::fs::metadata(info.file_path())
                    .map(|m| m.len() as i64)
                    .unwrap_or_else(|_| info.progress.as_ref().map(|p| p.length()).unwrap_or(0))
            } else {
                info.progress.as_ref().map(|p| p.length()).unwrap_or(0)
            };
            self.note_upload_landed(folder.as_deref(), size);
        }
    }

    fn save_recent_tasks(&mut self) {
        let settings = self.app_upload_settings();
        if settings.recent_tasks_save {
            let list = self.uploads.tasks.recent.to_vec();
            self.config.set(
                "RecentTasks",
                serde_json::to_value(list).unwrap_or(serde_json::Value::Null),
            );
        } else {
            self.config.set("RecentTasks", serde_json::Value::Null);
        }
        self.config_dirty = true;
    }

    // ------------------------------------------------------------------ questions

    /// The editor for a task's picture, with the task's own settings.
    fn annotate_task(
        &mut self,
        task: u64,
        image: Arc<image::RgbaImage>,
        background_panel: bool,
        reply: oneshot::Sender<TaskAnswer>,
    ) {
        let info = self.uploads.tasks.find(task).map(|task| task.info());
        let (settings, scale) = match info {
            Some(info) => (Some(info.settings), info.metadata.scale),
            None => (None, None),
        };
        self.annotate_for_task(image, settings, scale, background_panel, reply);
    }

    pub(crate) fn task_ask(
        &mut self,
        task: u64,
        question: TaskQuestion,
        reply: oneshot::Sender<TaskAnswer>,
    ) {
        if matches!(question, TaskQuestion::SignIn) {
            self.show_sign_in();
        }
        // Answered at once: the save panel is modal. The editor answers when it closes.
        match question {
            TaskQuestion::SaveAs { folder, file_name } => {
                let path = self.save_as_path(&folder, &file_name);
                let _ = reply.send(TaskAnswer::SaveAs(path));
                return;
            }
            TaskQuestion::Annotate(image) => {
                self.annotate_task(task, image, false, reply);
                return;
            }
            TaskQuestion::Beautify(image) => {
                self.annotate_task(task, image, true, reply);
                return;
            }
            TaskQuestion::ImageEffects(image, settings) => {
                self.image_effects_for_task(image, *settings, reply);
                return;
            }
            TaskQuestion::CoverPrivateData(image) => {
                let reader = self.private_data_reader();
                self.rt.spawn_blocking(move || {
                    let _ = reply.send(TaskAnswer::Covered(reader.cover(&image)));
                    |_: &mut AppState, _: &egui::Context| {}
                });
                return;
            }
            TaskQuestion::AlreadyThere { .. } if self.uploads.same_for_copies.is_some() => {
                let choice = self
                    .uploads
                    .same_for_copies
                    .unwrap_or(CopyChoice::UploadAgain);
                let _ = reply.send(TaskAnswer::AlreadyThere(choice));
                return;
            }
            _ => {}
        }
        self.uploads.asks.push_back(PendingAsk {
            task,
            question,
            reply,
        });
    }

    /// Every task waiting for a sign-in hears the answer when the window closes.
    fn answer_sign_in_asks(&mut self) {
        if self.windows.sign_in.is_some() {
            return;
        }
        let signed_in = self.account.is_signed_in();
        let mut kept = VecDeque::new();
        while let Some(ask) = self.uploads.asks.pop_front() {
            if matches!(ask.question, TaskQuestion::SignIn) {
                self.sync_account_slot();
                let _ = ask.reply.send(TaskAnswer::SignIn(signed_in));
            } else {
                kept.push_back(ask);
            }
        }
        self.uploads.asks = kept;
    }

    /// Show the window for the oldest question nobody is looking at yet.
    fn open_next_ask(&mut self) {
        let windows = &self.uploads.windows;
        if windows.large_file.is_some()
            || windows.file_exists.is_some()
            || windows.already_there.is_some()
            || windows.before_upload.is_some()
            || windows.custom_question.is_some()
        {
            return;
        }
        let Some(ask) = self
            .uploads
            .asks
            .iter()
            .find(|a| !matches!(a.question, TaskQuestion::SignIn))
        else {
            return;
        };
        let signed_in = self.account.is_signed_in();
        match &ask.question {
            TaskQuestion::LargeFile { .. } => {
                self.uploads.windows.large_file =
                    Some(UploadConfirm::new(UploadQuestion::LargeFile));
            }
            TaskQuestion::FileExists { path } => {
                let unique = modlight_core::tasks::naming::unique_file_path(path);
                self.uploads.windows.file_exists = Some(FileExists::new(path.clone(), unique));
            }
            TaskQuestion::AlreadyThere {
                file_name,
                existing,
            } => {
                let task = ask.task;
                let others = self.uploads.tasks.others_wait(task);
                let window = AlreadyThere::new(task, file_name, existing, others, self.env.now());
                self.uploads.windows.already_there = Some(window);
            }
            TaskQuestion::BeforeUpload(info) => {
                let (task, info) = (ask.task, (**info).clone());
                self.uploads.windows.before_upload =
                    Some(BeforeUpload::new(task, info.clone(), signed_in));
                self.rt.spawn_blocking(move || {
                    let seen = Seen::before(&info);
                    move |state: &mut AppState, _ctx: &egui::Context| {
                        let window = state.uploads.windows.before_upload.as_mut();
                        if let Some(window) = window.filter(|w| w.task == task) {
                            window.file_seen(seen);
                        }
                    }
                });
            }
            TaskQuestion::SignIn
            | TaskQuestion::SaveAs { .. }
            | TaskQuestion::Annotate(_)
            | TaskQuestion::Beautify(_)
            | TaskQuestion::ImageEffects(..)
            | TaskQuestion::CoverPrivateData(_) => {}
            TaskQuestion::CustomUploaderInput {
                uploader,
                host,
                title,
                default,
            } => {
                self.uploads.windows.custom_question = Some(UploaderQuestion::new(
                    title,
                    uploader,
                    host,
                    Asked::Input(default.as_str().to_string()),
                ));
            }
            TaskQuestion::CustomUploaderSelect {
                uploader,
                host,
                values,
            } => {
                let values = values.iter().map(|v| v.as_str().to_string()).collect();
                self.uploads.windows.custom_question = Some(UploaderQuestion::new(
                    t(port::CustomUploaderPageSelectTitle),
                    uploader,
                    host,
                    Asked::Select(values, 0),
                ));
            }
        }
    }

    /// A question about the upload whose task was stopped: nobody waits for the answer, so
    /// its window goes.
    fn drop_stopped_questions(&mut self) {
        // A window is about the oldest question of its kind.
        let stopped = |of_kind: fn(&TaskQuestion) -> bool| {
            let mut asks = self.uploads.asks.iter();
            let shown = asks.find(|ask| of_kind(&ask.question));
            shown.is_some_and(|ask| ask.reply.is_closed())
        };
        let custom = stopped(is_custom_question);
        let large = stopped(|q| matches!(q, TaskQuestion::LargeFile { .. }));
        let before = stopped(|q| matches!(q, TaskQuestion::BeforeUpload(_)));
        let windows = &mut self.uploads.windows;
        windows.custom_question.take_if(|_| custom);
        windows.large_file.take_if(|_| large);
        windows.before_upload.take_if(|_| before);
        self.uploads.asks.retain(|ask| {
            let about_upload = is_custom_question(&ask.question)
                || matches!(
                    ask.question,
                    TaskQuestion::AlreadyThere { .. }
                        | TaskQuestion::LargeFile { .. }
                        | TaskQuestion::BeforeUpload(_)
                        | TaskQuestion::SignIn
                );
            !(about_upload && ask.reply.is_closed())
        });
        let asks = &self.uploads.asks;
        self.uploads.windows.already_there.take_if(|window| {
            !asks.iter().any(|ask| {
                ask.task == window.task && matches!(ask.question, TaskQuestion::AlreadyThere { .. })
            })
        });
    }

    /// The oldest question of a custom uploader: the one its window is about.
    fn custom_question_at(&self) -> Option<usize> {
        self.uploads
            .asks
            .iter()
            .position(|ask| is_custom_question(&ask.question))
    }

    /// The window of a custom uploader's question closed; without OK the upload is
    /// cancelled.
    pub fn custom_question_finished(&mut self, ok: bool) {
        let Some(window) = self.uploads.windows.custom_question.take() else {
            return;
        };
        let Some(index) = self.custom_question_at() else {
            return;
        };
        let Some(ask) = self.uploads.asks.remove(index) else {
            return;
        };
        let answer = match (&ask.question, window.asked) {
            (TaskQuestion::CustomUploaderSelect { .. }, Asked::Select(_, selected)) => {
                TaskAnswer::CustomUploaderSelect(ok.then_some(selected))
            }
            (TaskQuestion::CustomUploaderInput { .. }, Asked::Input(text)) => {
                TaskAnswer::CustomUploaderInput(ok.then(|| text.into()))
            }
            // Not this window's question: unanswered, so the upload ends.
            _ => return,
        };
        let _ = ask.reply.send(answer);
    }

    /// What was done in the window that shows a custom uploader's text.
    pub fn custom_output_outcome(&mut self, outcome: QuestionOutcome) {
        match outcome {
            QuestionOutcome::Copy => {
                if let Some(Asked::Output(text)) = self
                    .uploads
                    .windows
                    .custom_outputs
                    .front()
                    .map(|w| &w.asked)
                {
                    let text = text.clone();
                    self.copy_text(&text);
                }
            }
            QuestionOutcome::Ok | QuestionOutcome::Cancel => {
                self.uploads.windows.custom_outputs.pop_front();
            }
        }
    }

    /// `SaveImageToFileWithDialog`: the save panel, starting in the last folder it saved
    /// to, else the screenshots folder (`HelpersOptions.LastSaveDirectory`). QA and
    /// headless runs save into `<profile>/Saved` without a panel.
    fn save_as_path(&mut self, folder: &Path, file_name: &str) -> Option<PathBuf> {
        if self.env.qa || self.mode != crate::app::Mode::Normal {
            let folder = self.env.profile.join("Saved");
            let _ = std::fs::create_dir_all(&folder);
            return Some(folder.join(file_name));
        }
        let last = self
            .config
            .get("LastSaveDirectory")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
        let start = last.unwrap_or_else(|| folder.to_path_buf());
        let extension = Path::new(file_name)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut dialog = rfd::FileDialog::new()
            .set_directory(&start)
            .set_file_name(file_name)
            .set_title(format!(
                "{} {file_name}",
                t(s::UploadTask_DoAfterCaptureJobs_Choose_a_folder_to_save)
            ));
        if !extension.is_empty() {
            dialog = dialog.add_filter(format!("*.{extension}"), &[extension.as_str()]);
        }
        let path = dialog.save_file()?;
        if let Some(parent) = path.parent() {
            self.config.set(
                "LastSaveDirectory",
                serde_json::json!(parent.to_string_lossy()),
            );
            self.config_dirty = true;
        }
        Some(path)
    }

    /// Answer the oldest question of this kind.
    fn answer(&mut self, matches: impl Fn(&TaskQuestion) -> bool, answer: TaskAnswer) {
        if let Some(index) = self.uploads.asks.iter().position(|a| matches(&a.question))
            && let Some(ask) = self.uploads.asks.remove(index)
        {
            let _ = ask.reply.send(answer);
        }
    }

    pub fn large_file_finished(&mut self, outcome: UploadConfirmOutcome) {
        self.uploads.windows.large_file = None;
        self.answer(
            |q| matches!(q, TaskQuestion::LargeFile { .. }),
            TaskAnswer::LargeFile {
                should_continue: outcome.go_on,
                dont_show_again: outcome.dont_show_again,
            },
        );
    }

    /// The answer about a file the account has already, and with `for_all` the one for the
    /// rest of this batch: until no upload is under way.
    pub fn already_there_finished(&mut self, outcome: AlreadyThereOutcome) {
        let Some(window) = self.uploads.windows.already_there.take() else {
            return;
        };
        if outcome.for_all {
            self.uploads.same_for_copies = Some(outcome.choice);
        }
        let mut kept = VecDeque::new();
        while let Some(ask) = self.uploads.asks.pop_front() {
            if matches!(ask.question, TaskQuestion::AlreadyThere { .. })
                && (ask.task == window.task || outcome.for_all)
            {
                let _ = ask.reply.send(TaskAnswer::AlreadyThere(outcome.choice));
            } else {
                kept.push_back(ask);
            }
        }
        self.uploads.asks = kept;
    }

    pub fn file_exists_finished(&mut self, path: Option<PathBuf>) {
        self.uploads.windows.file_exists = None;
        self.answer(
            |q| matches!(q, TaskQuestion::FileExists { .. }),
            TaskAnswer::FileExists(path),
        );
    }

    pub fn before_upload_finished(&mut self, outcome: BeforeUploadOutcome) {
        let Some(window) = self.uploads.windows.before_upload.as_ref() else {
            return;
        };
        let task = window.task;
        let answer = match outcome {
            BeforeUploadOutcome::Picture(asked) => {
                let (picture, scale) = (window.picture(), window.scale());
                return self.on_picture(asked, picture, scale);
            }
            BeforeUploadOutcome::OpenSettings => {
                self.show_settings(Some(crate::custom_uploaders_page::SECTION));
                return;
            }
            BeforeUploadOutcome::Upload(settings) => TaskAnswer::BeforeUpload {
                accepted: true,
                settings,
            },
            BeforeUploadOutcome::Cancel => TaskAnswer::BeforeUpload {
                accepted: false,
                settings: Box::new(window.info.settings.clone()),
            },
        };
        self.uploads.windows.before_upload = None;
        if let Some(index) = self
            .uploads
            .asks
            .iter()
            .position(|a| a.task == task && matches!(a.question, TaskQuestion::BeforeUpload(_)))
            && let Some(ask) = self.uploads.asks.remove(index)
        {
            let _ = ask.reply.send(answer);
        }
    }

    // ------------------------------------------------------------------ effects

    pub fn task_effect(&mut self, effect: TaskEffect, _ctx: &egui::Context) {
        match effect {
            TaskEffect::CopyText(text) => self.copy_text(&text),
            TaskEffect::CopyImage(image, scale) => {
                self.effects.push(Effect::CopyImage(image, scale));
            }
            TaskEffect::CopyFile(path) => self.effects.push(Effect::CopyFiles(vec![path])),
            TaskEffect::ClearClipboard => self.effects.push(Effect::ClearClipboard),
            TaskEffect::OpenUrl(url) => self.open_url(&url),
            TaskEffect::RevealFile(path) => self.effects.push(Effect::Reveal(path)),
            TaskEffect::PlaySound { sound, custom_path } => {
                self.effects.push(Effect::PlaySound(sound, custom_path))
            }
            TaskEffect::ShowNotification(config) => self.show_task_notification(*config),
            TaskEffect::ShowNotificationTip {
                text,
                title,
                duration_ms,
            } => self.show_notification_tip(&text, &title, duration_ms),
            TaskEffect::ShowAfterUploadWindow(info) => self.show_after_upload(*info),
            TaskEffect::MessageBox { text, title, icon } => self
                .uploads
                .windows
                .messages
                .push_back(MessageBox::new(&title, &text, icon)),
            TaskEffect::ShowSignIn => self.show_sign_in(),
            // `TaskHelpers.PinToScreen(image, taskSettings)` (phase 5, `tools::pin`): the
            // task's own pin options, and its hotkey is where changes to them go.
            TaskEffect::PinToScreen(image, scale, settings) => {
                self.pin_picture(image, scale, &settings)
            }
            // The other tools a task hands work to (phase 5, `tools`).
            TaskEffect::Ocr(image, settings) => self.ocr_image((*image).clone(), None, *settings),
            TaskEffect::AnalyzeImage(file, settings) => self.task_analyze_image(file, *settings),
            TaskEffect::ScanQrCode(file) => self.open_qr_code_scan(Some(file), None),
            TaskEffect::ScanQrCodeIn(image) => self.open_qr_code_scan_of(image),
            TaskEffect::ShowQrCode(text) => self.open_qr_code(Some(text)),
            TaskEffect::PrintImage(image) => self.print_image((*image).clone()),
            TaskEffect::HistoryGrew => self.history_grew(),
            TaskEffect::DisableLargeFileWarning => {
                self.config
                    .set("ShowLargeFileSizeWarning", serde_json::json!(0));
                self.save_config();
                self.sync_upload_settings();
            }
            TaskEffect::SetAutoIncrement(value) => {
                self.config
                    .set("NameParserAutoIncrementNumber", serde_json::json!(value));
                self.config_dirty = true;
            }
            TaskEffect::DisableMultiUploadWarning => {
                self.config
                    .set("ShowMultiUploadWarning", serde_json::json!(false));
                self.save_config();
                self.sync_upload_settings();
            }
            TaskEffect::SetFileUploadDefaultDirectory(folder) => {
                self.config
                    .set("FileUploadDefaultDirectory", serde_json::json!(folder));
                self.save_config();
                self.sync_upload_settings();
            }
            TaskEffect::ShowCustomUploaderOutput {
                uploader,
                host,
                title,
                text,
            } => self
                .uploads
                .windows
                .custom_outputs
                .push_back(UploaderQuestion::new(
                    &title,
                    &uploader,
                    &host,
                    Asked::Output(text.into_string()),
                )),
        }
    }

    /// `NotificationWindow.RunAction`: what a click on the notice or one of its buttons
    /// does. The picture is copied before the notice goes; everything else after.
    pub fn notification_action(&mut self, action: crate::notification::ToastAction, dismiss: bool) {
        use crate::notification::ToastAction;
        let Some(notice) = self.windows.notification.as_ref() else {
            return;
        };
        let path = notice.file_path.clone();
        let url = notice.url.clone();
        let scale = notice.scale;
        let image = notice.preview.as_ref().map(|p| p.picture.clone());
        if action == ToastAction::CopyImageToClipboard {
            self.copy_notice_image(&path, image.map(|image| (image, scale)));
        }
        if dismiss {
            self.windows.notification = None;
        }
        let file = PathBuf::from(&path);
        match action {
            ToastAction::CloseNotification | ToastAction::CopyImageToClipboard => {}
            // `AnnotateImageFromFile`, for a picture only (`ExecuteAction` checks
            // `IsImageFile`): a click on the notice of an uploaded PDF or zip does nothing,
            // where the editor would have said it cannot open the file.
            ToastAction::AnnotateImage => {
                if !path.is_empty() && modlight_core::image_decode::is_picture_file(&path) {
                    self.annotate_file(&file);
                }
            }
            // `TaskHelpers.PinToScreen(filePath)` (phase 5, `tools::pin`).
            ToastAction::PinToScreen => {
                if !path.is_empty() {
                    let settings = self.default_task_settings();
                    self.pin_file(&file, scale, &settings);
                }
            }
            ToastAction::CopyFile => {
                if !path.is_empty() {
                    self.effects.push(Effect::CopyFiles(vec![file]));
                }
            }
            ToastAction::CopyFilePath => {
                if !path.is_empty() {
                    self.copy_text(&path);
                }
            }
            ToastAction::CopyUrl => {
                let text = if url.is_empty() { path } else { url };
                self.copy_text(&text);
            }
            ToastAction::OpenFile => {
                if !path.is_empty() {
                    self.effects.push(Effect::OpenFile(file));
                }
            }
            ToastAction::OpenFolder => {
                if !path.is_empty() {
                    self.effects.push(Effect::Reveal(file));
                }
            }
            ToastAction::OpenUrl => {
                if !url.is_empty() {
                    self.open_url(&url);
                } else if !path.is_empty() {
                    self.effects.push(Effect::OpenFile(file));
                }
            }
            ToastAction::Upload => {
                if !path.is_empty() {
                    let settings = self.default_task_settings();
                    self.upload_files_with(vec![file], settings);
                }
            }
            ToastAction::DeleteFile => {
                if !path.is_empty() && file.is_file() {
                    self.ask_confirm(crate::dialogs::confirm::Confirm::new(
                        t(s::MainForm_tsmiDeleteSelectedFile_Click_File_delete_confirmation),
                        t(s::MainForm_tsmiDeleteSelectedFile_Click_Do_you_really_want_to_delete_this_file_),
                        crate::dialogs::confirm::ConfirmAction::DeleteLocalFile(file),
                    ));
                }
            }
        }
    }

    /// "Copy" in a window that shows a capture as it was taken: what goes to the clipboard is
    /// covered as what a task saves and sends is (`ImageSettings::cover_private_data`).
    pub(crate) fn copy_covered(&mut self, picture: Arc<image::RgbaImage>, scale: Option<f64>) {
        let reader = self.private_data_reader();
        self.rt.spawn_blocking(move || {
            let found = reader.cover(&picture);
            move |state: &mut AppState, _ctx: &egui::Context| match found {
                Ok(Some((covered, kinds))) => {
                    state.effects.push(Effect::CopyImage(covered, scale));
                    let text = format(t(port::CoveredIn), &[Arg::from(kinds)]);
                    state.show_notification_tip(&text, "Modlight", None);
                }
                Ok(None) => state.effects.push(Effect::CopyImage(picture, scale)),
                Err(error) => {
                    let text = format(t(port::PrivateDataFailed), &[Arg::from(error)]);
                    state.show_error(&text);
                }
            }
        });
    }

    /// `CopyImageToClipboard`: the file on disk first, the picture in memory as the
    /// fallback, never a path or a link; when there is neither, the person is told.
    fn copy_notice_image(
        &mut self,
        path: &str,
        image: Option<(Arc<image::RgbaImage>, Option<f64>)>,
    ) {
        let path = path.to_string();
        self.rt.spawn_blocking(move || {
            let picture = upload_file::read(&path).or(image);
            move |state: &mut AppState, _ctx: &egui::Context| match picture {
                Some((picture, scale)) => {
                    state.effects.push(Effect::CopyImage(picture, scale));
                }
                None => state.show_notification_tip(
                    t(s::Notification_CopyImageFailed),
                    "Modlight",
                    None,
                ),
            }
        });
    }

    /// `NotificationWindow.Show` for a finished task, once another thread has its picture.
    pub(crate) fn show_task_notification(
        &mut self,
        config: modlight_core::tasks::host::NotificationConfig,
    ) {
        self.windows.notices += 1;
        let number = self.windows.notices;
        self.rt.spawn_blocking(move || {
            let mut notice = crate::notification::Notification::task(config, 0.0);
            move |state: &mut AppState, _ctx: &egui::Context| {
                if state.windows.notices == number {
                    notice.shown_at = state.time;
                    state.windows.notification = Some(notice);
                }
            }
        });
    }

    fn show_after_upload(&mut self, info: modlight_core::tasks::info::TaskInfo) {
        let custom: Vec<(String, String)> = self
            .config
            .get("ClipboardContentFormats")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|f| {
                        Some((
                            f.get("Description")?.as_str().unwrap_or("").to_string(),
                            f.get("Format")?.as_str().unwrap_or("").to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ctx = self.uploads.ctx.clone();
        let formats = create_formats(&info, &custom, &|pattern| {
            modlight_core::tasks::naming::parse_upload_info(&info, pattern, &ctx)
        });
        let auto_close = info.settings.advanced_settings.auto_close_after_upload_form;
        let key = self.uploads.window_key();
        self.uploads.windows.after_uploads.push(AfterUpload::new(
            key,
            info.clone(),
            formats,
            auto_close,
        ));
        self.rt.spawn_blocking(move || {
            let seen = Seen::after(&info);
            move |state: &mut AppState, _ctx: &egui::Context| {
                if let Some(window) = state.after_upload_window(key) {
                    window.file_seen(seen);
                }
            }
        });
    }

    fn after_upload_window(&mut self, key: u64) -> Option<&mut AfterUpload> {
        let mut windows = self.uploads.windows.after_uploads.iter_mut();
        windows.find(|w| w.key == key)
    }

    pub fn after_upload_action(&mut self, key: u64, action: AfterUploadAction) {
        let Some(index) = self
            .uploads
            .windows
            .after_uploads
            .iter()
            .position(|w| w.key == key)
        else {
            return;
        };
        match action {
            AfterUploadAction::Picture(asked) => {
                let window = &self.uploads.windows.after_uploads[index];
                let (picture, scale) = (window.picture(), window.scale());
                self.on_picture(asked, picture, scale);
            }
            AfterUploadAction::CopyText(text) => self.copy_text(&text),
            AfterUploadAction::OpenUrl(url) => self.open_url(&url),
            AfterUploadAction::OpenFile(path) => self.effects.push(Effect::OpenFile(path)),
            AfterUploadAction::RevealFile(path) => self.effects.push(Effect::Reveal(path)),
            AfterUploadAction::Close => {
                self.uploads.windows.after_uploads.remove(index);
            }
        }
    }

    /// Fetch an after-upload window's picture from its link (`LoadRemotePreviewAsync`).
    pub fn load_after_upload_preview(&mut self, key: u64, url: String) {
        let api = self.api.clone();
        self.rt.spawn(async move {
            let image = api
                .download_image(&url)
                .await
                .and_then(|picture| modlight_core::image_decode::from_bytes(&picture.bytes).ok())
                .map(|picture| upload_file::preview(Arc::new(picture.into_rgba8())));
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if let (Some(image), Some(window)) = (image, state.after_upload_window(key)) {
                    window.set_preview(image);
                }
            })
        });
    }

    // ------------------------------------------------------------------ entry points

    /// `UploadFile(string[])`: many files ask first, unless told not to.
    pub fn upload_files_with(&mut self, files: Vec<PathBuf>, mut settings: TaskSettings) {
        if files.is_empty() {
            return;
        }
        settings.sent_together = Some(SentTogether::default());
        if self.needs_multi_upload_question(files.len()) {
            self.ask_multi_upload(
                PendingFiles {
                    files,
                    rest: Vec::new(),
                    settings,
                    folder: None,
                },
                false,
            );
            return;
        }
        self.upload_each(files, settings);
    }

    pub(crate) fn needs_multi_upload_question(&self, count: usize) -> bool {
        upload_manager::needs_confirmation(
            count,
            self.app_upload_settings().show_multi_upload_warning,
        )
    }

    /// `foreach (file in files) UploadFile(file)`: a file becomes a task, a folder
    /// becomes its files, every level down, and asks first when there are many; the
    /// paths after a folder wait for it.
    pub(crate) fn upload_each(&mut self, files: Vec<PathBuf>, settings: TaskSettings) {
        let ctx = self.uploads.ctx.clone();
        let mut paths = files.into_iter();
        while let Some(path) = paths.next() {
            if path.is_file() {
                upload_manager::upload_file(&mut self.uploads.tasks, &path, &settings, &ctx);
            } else if path.is_dir() {
                self.upload_folder(path, paths.collect(), settings);
                return;
            }
        }
    }

    /// Show the many-files question, or line it up behind the one that is showing. A
    /// question raised while an answer is being carried out goes first.
    pub(crate) fn ask_multi_upload(&mut self, pending: PendingFiles, nested: bool) {
        let windows = &mut self.uploads.windows;
        if windows.multi_upload.is_none() {
            let question = UploadConfirm::new(question_about(&pending));
            windows.multi_upload = Some((question, pending));
        } else if nested {
            windows.multi_upload_waiting.push_front(pending);
        } else {
            windows.multi_upload_waiting.push_back(pending);
        }
    }

    pub fn multi_upload_finished(&mut self, outcome: UploadConfirmOutcome) {
        let Some((window, mut pending)) = self.uploads.windows.multi_upload.take() else {
            return;
        };
        let remembered = match window.question {
            // `ShowMultiUploadWarning = !result.DontShowAgain`.
            UploadQuestion::ManyFiles(_) => Some(("ShowMultiUploadWarning", false.into())),
            // "Do the same every time" is about doing it.
            UploadQuestion::KeepFolders { .. } if outcome.go_on => {
                let always = if outcome.together { "Never" } else { "Always" };
                Some(("KeepFolders", always.into()))
            }
            _ => None,
        };
        if let Some((member, value)) = remembered.filter(|_| outcome.dont_show_again) {
            self.config.set(member, value);
            self.save_config();
            self.sync_upload_settings();
        }
        if outcome.together || !outcome.go_on {
            pending.folder = None;
        }
        if !outcome.go_on {
            pending.files.clear();
        }
        self.send_pending(pending);
        if self.uploads.windows.multi_upload.is_none()
            && let Some(next) = self.uploads.windows.multi_upload_waiting.pop_front()
        {
            let question = UploadConfirm::new(question_about(&next));
            self.uploads.windows.multi_upload = Some((question, next));
        }
    }

    /// Files dropped on the window: on a folder they are for it
    /// (`TargetedSettings(folder.Id)`), elsewhere the settings are the default ones
    /// (`DragDropUpload`).
    pub fn settings_of_drop(&self, on: DroppedOn) -> TaskSettings {
        match on {
            DroppedOn::Folder(id) => self.targeted_settings(Some(id)),
            DroppedOn::MySpace | DroppedOn::Window => TaskSettings {
                modlight_only: on == DroppedOn::MySpace,
                ..self.default_task_settings()
            },
        }
    }

    pub fn upload_dropped(&mut self, paths: Vec<PathBuf>, on: DroppedOn) {
        let settings = self.settings_of_drop(on);
        self.upload_files_with(paths, settings);
    }

    /// The file picker (`UploadManager.UploadFile()`), into `folder` when one is named.
    pub fn pick_and_upload(&mut self, folder: Option<String>) {
        let settings = match &folder {
            Some(_) => self.targeted_settings(folder.clone()),
            None => self.default_task_settings(),
        };
        self.pick_and_upload_with(folder, settings);
    }

    /// The file picker from My space: the folder it shows, or none at its top.
    pub fn pick_and_upload_to_my_space(&mut self, folder: Option<String>) {
        let settings = self.targeted_settings(folder.clone());
        self.pick_and_upload_with(folder, settings);
    }

    /// The file picker with the task settings the files go up with
    /// (`UploadManager.UploadFile(taskSettings)`: a hotkey's own).
    pub fn pick_and_upload_with(&mut self, folder: Option<String>, settings: TaskSettings) {
        if self.env.qa {
            return;
        }
        if let Some(id) = folder.as_deref() {
            self.space.select_folder_tile(Some(id));
        }
        let dialog = rfd::FileDialog::new().set_title(format!(
            "Modlight - {}",
            t(s::UploadManager_UploadFile_File_upload)
        ));
        let Some(paths) = self.starting_in_last_folder(dialog).pick_files() else {
            return;
        };
        if let Some(parent) = paths.first().and_then(|p| p.parent()) {
            self.task_effect(
                TaskEffect::SetFileUploadDefaultDirectory(parent.to_string_lossy().into_owned()),
                &egui::Context::default(),
            );
        }
        self.upload_files_with(paths, settings);
    }

    /// `UploadFolder`.
    pub fn pick_folder_and_upload(&mut self) {
        let settings = self.default_task_settings();
        self.pick_folder_and_upload_with(settings);
    }

    /// `UploadFolder(taskSettings)`: with a hotkey's own settings.
    pub fn pick_folder_and_upload_with(&mut self, settings: TaskSettings) {
        if self.env.qa {
            return;
        }
        let dialog = rfd::FileDialog::new().set_title(format!(
            "Modlight - {}",
            t(s::UploadManager_UploadFolder_Folder_upload)
        ));
        let Some(folder) = self.starting_in_last_folder(dialog).pick_folder() else {
            return;
        };
        self.task_effect(
            TaskEffect::SetFileUploadDefaultDirectory(folder.to_string_lossy().into_owned()),
            &egui::Context::default(),
        );
        // `UploadFile(selectedPath)`: the folder's files, asked about when many.
        self.upload_files_with(vec![folder], settings);
    }

    /// The picker starts in `FileUploadDefaultDirectory` when it exists, else on the
    /// Desktop.
    fn starting_in_last_folder(&self, dialog: rfd::FileDialog) -> rfd::FileDialog {
        let app = self.app_upload_settings();
        if let Some(directory) = app
            .file_upload_default_directory
            .as_deref()
            .filter(|d| !d.is_empty() && Path::new(d).is_dir())
        {
            dialog.set_directory(directory)
        } else if let Some(desktop) = dirs::desktop_dir() {
            dialog.set_directory(desktop)
        } else {
            dialog
        }
    }

    /// Read the clipboard, in [`CLIPBOARD_ORDER`].
    pub fn read_clipboard(&mut self) -> Option<ClipboardContent> {
        if !matches!(self.mode, crate::app::Mode::Normal | crate::app::Mode::Qa) || self.env.qa {
            return self.qa_clipboard.clone();
        }
        let mut clipboard = arboard::Clipboard::new().ok()?;
        for kind in CLIPBOARD_ORDER {
            match kind {
                ClipboardKind::Files => {
                    if let Ok(files) = clipboard.get().file_list()
                        && !files.is_empty()
                    {
                        return Some(ClipboardContent::Files(files));
                    }
                }
                // The picture's bytes, decoded here under the app's limits (arboard's
                // own decoding has none).
                ClipboardKind::Image => {
                    if let Some(bytes) = crate::platform::pasteboard::image_bytes() {
                        match modlight_core::image_decode::from_bytes(&bytes) {
                            Ok(picture) => {
                                let scale = modlight_core::density::read(&bytes);
                                return Some(ClipboardContent::Image(picture.into_rgba8(), scale));
                            }
                            Err(error) => log::warn!(
                                "Modlight: the clipboard's picture was not read: {error}"
                            ),
                        }
                    }
                }
                ClipboardKind::Text => {
                    if let Ok(text) = clipboard.get_text()
                        && !text.is_empty()
                    {
                        return Some(ClipboardContent::Text(text));
                    }
                }
            }
        }
        None
    }

    /// The clipboard's text, for the windows that start from it (`GetText`): read even
    /// when a picture or files are on the clipboard too.
    pub fn clipboard_text(&mut self) -> Option<String> {
        if !matches!(self.mode, crate::app::Mode::Normal | crate::app::Mode::Qa) || self.env.qa {
            return match &self.qa_clipboard {
                Some(ClipboardContent::Text(text)) => Some(text.clone()),
                _ => None,
            };
        }
        arboard::Clipboard::new()
            .ok()?
            .get_text()
            .ok()
            .filter(|text| !text.is_empty())
    }

    /// `ClipboardUploadMainWindow`: the viewer first, unless told not to show it.
    pub fn clipboard_upload_main_window(&mut self) {
        let settings = self.default_task_settings();
        self.clipboard_upload_with(settings);
    }

    /// The same started on My space (Cmd+V there), so for it: the viewer and the upload
    /// behind it carry that along.
    pub fn paste_to_my_space(&mut self) {
        let mut settings = self.default_task_settings();
        settings.modlight_only = true;
        self.clipboard_upload_with(settings);
    }

    fn clipboard_upload_with(&mut self, settings: TaskSettings) {
        if self.app_upload_settings().show_clipboard_content_viewer {
            self.open_clipboard_viewer(settings, true);
        } else {
            self.clipboard_upload(settings);
        }
    }

    /// `ClipboardUploadWithContentViewer`.
    pub fn open_clipboard_viewer(&mut self, settings: TaskSettings, show_dont_show_again: bool) {
        if self.uploads.windows.clipboard_upload.is_some() {
            self.bring_forward("clipboard-upload");
            return;
        }
        let content = self.read_clipboard();
        self.uploads.windows.clipboard_upload = Some((
            ClipboardUpload::new(content, show_dont_show_again),
            settings,
        ));
    }

    pub fn clipboard_viewer_finished(&mut self, outcome: ClipboardOutcome) {
        let open = &mut self.uploads.windows.clipboard_upload;
        if let (ClipboardOutcome::Picture(asked), Some((window, _))) = (outcome, &open) {
            let (picture, scale) = (window.image.clone(), window.scale());
            return self.on_picture(asked, picture, scale);
        }
        let Some((window, settings)) = open.take() else {
            return;
        };
        if window.show_dont_show_again && window.dont_show_again {
            self.config
                .set("ShowClipboardContentViewer", serde_json::json!(false));
            self.save_config();
            self.sync_upload_settings();
        }
        if outcome == ClipboardOutcome::Upload
            && let Some(content) = window.content
        {
            self.run_clipboard_content(content, settings);
        }
    }

    /// `ClipboardUpload`: whatever is there, straight away.
    pub fn clipboard_upload(&mut self, settings: TaskSettings) {
        if let Some(content) = self.read_clipboard() {
            self.run_clipboard_content(content, settings);
        }
    }

    fn run_clipboard_content(&mut self, content: ClipboardContent, settings: TaskSettings) {
        match content {
            ClipboardContent::Files(files) => self.upload_files_with(files, settings),
            // `ProcessImageUpload` -> `RunImageTask`: the quick task menu and the
            // after-capture window first, when the task asks for them.
            ClipboardContent::Image(image, scale) => {
                self.run_image_task(crate::capture_flow::PendingImage {
                    metadata: modlight_core::tasks::info::TaskMetadata {
                        image: Some(Arc::new(image)),
                        scale,
                        ..Default::default()
                    },
                    settings: upload_manager::clipboard_image_settings(&settings),
                    file: None,
                    skip_quick_menu: false,
                });
            }
            other => {
                let ctx = self.uploads.ctx.clone();
                upload_manager::clipboard_upload(&mut self.uploads.tasks, other, &settings, &ctx);
            }
        }
    }

    pub fn open_paste_window(&mut self) {
        if self.uploads.windows.paste.is_some() {
            self.bring_forward("paste");
        } else {
            let text = self.clipboard_text();
            self.uploads.windows.paste = Some(PasteWindow::new(text));
        }
    }

    pub fn paste_finished(&mut self, outcome: PasteOutcome) {
        self.uploads.windows.paste = None;
        if let PasteOutcome::Send(bytes, name) = outcome {
            // A data upload of kind File: the name carries the language.
            let settings = self.default_task_settings();
            let ctx = self.uploads.ctx.clone();
            upload_manager::upload_data(
                &mut self.uploads.tasks,
                DataType::File,
                bytes,
                &name,
                &settings,
                &ctx,
            );
        }
    }

    pub fn open_text_upload(&mut self) {
        if self.uploads.windows.text_upload.is_some() {
            self.bring_forward("text-upload");
        } else {
            let text = self.clipboard_text();
            self.uploads.windows.text_upload = Some(TextUpload::new(text));
        }
    }

    pub fn text_upload_finished(&mut self, text: Option<String>) {
        self.uploads.windows.text_upload = None;
        let job = self.captures.upload_jobs.text.take();
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            let settings = job.unwrap_or_else(|| self.default_task_settings());
            let ctx = self.uploads.ctx.clone();
            upload_manager::upload_text(&mut self.uploads.tasks, &text, &settings, false, &ctx);
        }
    }

    pub fn open_url_upload(&mut self) {
        if self.uploads.windows.url_upload.is_some() {
            self.bring_forward("url-upload");
        } else {
            let text = self
                .clipboard_text()
                .map(|t| t.trim().to_string())
                .filter(|t| modlight_core::names::url_helpers::is_valid_url(t));
            self.uploads.windows.url_upload = Some(UrlUpload::new(text.as_deref()));
        }
    }

    pub fn url_upload_finished(&mut self, url: Option<String>) {
        self.uploads.windows.url_upload = None;
        let job = self.captures.upload_jobs.url.take();
        if let Some(url) = url {
            let settings = job.unwrap_or_else(|| self.default_task_settings());
            let ctx = self.uploads.ctx.clone();
            upload_manager::download_and_upload(&mut self.uploads.tasks, &url, &settings, &ctx);
        }
    }

    pub fn open_shorten_url(&mut self) {
        if self.uploads.windows.shorten_url.is_some() {
            self.bring_forward("shorten-url");
        } else {
            let text = self
                .clipboard_text()
                .map(|t| t.trim().to_string())
                .filter(|t| modlight_core::names::url_helpers::is_valid_url(t));
            let mut window = ShortenUrl::new(text.as_deref());
            window.custom = self
                .uploads
                .custom_uploaders
                .config()
                .target(modlight_core::custom_uploader::UploaderKind::UrlShortener);
            self.uploads.windows.shorten_url = Some(window);
        }
    }

    pub fn shorten_url_finished(
        &mut self,
        request: Option<crate::dialogs::shorten_url::ShortenRequest>,
    ) {
        self.uploads.windows.shorten_url = None;
        let job = self.captures.upload_jobs.shorten.take();
        if let Some(request) = request {
            let mut settings = job.unwrap_or_else(|| self.default_task_settings());
            settings.modlight_short_link = Some(request.options);
            let ctx = self.uploads.ctx.clone();
            upload_manager::shorten_url(&mut self.uploads.tasks, &request.url, &settings, &ctx);
        }
    }

    /// `TaskHelpers.OpenDropWindow`.
    pub fn open_drop_window(&mut self) {
        let app = self.app_upload_settings();
        self.uploads.windows.drop_window = Some(DropWindow::new(
            app.drop_size,
            app.drop_offset,
            app.drop_alignment,
            app.drop_opacity,
            app.drop_hover_opacity,
        ));
    }

    pub fn drop_window_outcome(&mut self, outcome: DropOutcome) {
        match outcome {
            DropOutcome::Close => {
                self.uploads.windows.drop_window = None;
                self.captures.upload_jobs.drop = None;
            }
            DropOutcome::Dropped(files) => {
                let settings = self
                    .captures
                    .upload_jobs
                    .drop
                    .clone()
                    .unwrap_or_else(|| self.default_task_settings());
                self.upload_files_with(files, settings);
            }
            DropOutcome::StartDrag => {}
        }
    }

    /// The Upload tab's history: read the store once, off the window's thread.
    pub fn load_upload_history(&mut self) {
        let Some(history) = self.uploads.tasks.history.clone() else {
            return;
        };
        self.upload_tab.history_read = true;
        self.upload_tab.loading_history = true;
        self.rt.spawn_blocking(move || {
            let items = history.load();
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                state.upload_tab.loading_history = false;
                match items {
                    Ok(mut items) => {
                        items.retain(|item| !item.url.is_empty());
                        items.sort_by_key(|item| std::cmp::Reverse(item.date_time));
                        items.truncate(crate::upload_tab::MAX_HISTORY_ROWS);
                        for item in &items {
                            let row = state.upload_tab.row_from_store(item);
                            state.upload_tab.insert(row);
                        }
                    }
                    Err(error) => {
                        state.upload_tab.history_error = format(
                            t(s::Upload_HistoryUnreadable),
                            &[Arg::from(messages::plain(&error.to_string()))],
                        );
                    }
                }
            })
        });
    }

    pub fn refresh_upload_history(&mut self) {
        let not_open = self.uploads.tasks.history.is_none() && self.upload_tab.has_history_error();
        self.upload_tab.forget_stored();
        if not_open {
            self.open_history_file();
        }
        self.load_upload_history();
    }

    pub fn copy_history_link(&mut self, key: u64) {
        let time = self.time;
        if let Some(row) = self.upload_tab.history.iter_mut().find(|r| r.key == key) {
            let link = row.link.clone();
            row.copied_until = time + COPY_ACKNOWLEDGEMENT;
            self.copy_text(&link);
        }
    }

    /// Try the failed upload of a row again; one that went to Modlight goes there again,
    /// whatever the custom uploaders say by now. Not upstream, where it went to the default
    /// folder with the default task settings: into the folder it was meant for, and with the
    /// settings of the hotkey it came from, as they are now.
    pub fn retry_upload(&mut self, row: u64) {
        let Some(row) = self.upload_tab.history.iter().find(|r| r.key == row) else {
            return;
        };
        let Some(path) = row.retry_path.clone().filter(|path| path.is_file()) else {
            return;
        };
        let (to_modlight, folder, finished) = (row.to_modlight, row.folder.clone(), row.finished);
        let hotkeys = &self.captures.hotkeys.hotkeys;
        let hotkey = hotkeys.iter().find(|h| Some(h.serial) == row.hotkey);
        let mut settings = match hotkey.map(|h| WatchSource::Hotkey(h.task.clone())) {
            Some(source) => self.watch_task_settings(&source),
            None => self.default_task_settings(),
        };
        settings.modlight_only = to_modlight;
        if to_modlight {
            settings.modlight_folder_id = folder;
        }
        if finished {
            // "Process images during file upload" would put the effects on it once more.
            settings.advanced_settings.process_images_during_file_upload = false;
        }
        let ctx = self.uploads.ctx.clone();
        upload_manager::upload_file(&mut self.uploads.tasks, &path, &settings, &ctx);
    }

    pub fn cancel_task(&mut self, id: u64) {
        let ctx = self.uploads.ctx.clone();
        if let Some(task) = self.uploads.tasks.find(id) {
            task.stop(&ctx);
        }
    }

    /// Play one of upstream's sounds, or the person's own file.
    pub fn play_sound(sound: NotificationSound, custom: Option<String>) {
        // A custom sound is played and nothing else, even when it cannot be.
        if let Some(path) = custom.filter(|p| !p.is_empty()) {
            let path = modlight_core::names::file_helpers::get_absolute_path(&path);
            if !crate::platform::sound::play_file(Path::new(&path)) {
                log::warn!("Modlight: the custom sound could not be played: {path}");
            }
            return;
        }
        let bytes: &[u8] = match sound {
            NotificationSound::Capture => {
                include_bytes!("../../../assets/upstream/sounds/CaptureSound.wav")
            }
            NotificationSound::TaskCompleted => {
                include_bytes!("../../../assets/upstream/sounds/TaskCompletedSound.wav")
            }
            NotificationSound::ActionCompleted => {
                include_bytes!("../../../assets/upstream/sounds/ActionCompletedSound.wav")
            }
            NotificationSound::Error => {
                include_bytes!("../../../assets/upstream/sounds/ErrorSound.wav")
            }
        };
        crate::platform::sound::play_bytes(bytes);
    }

    // ------------------------------------------------------------------ watch folders

    /// `WatchFolderManager.UpdateWatchFolders`: the folders to watch, and whose
    /// settings each one runs with: the default task settings' folders, then every
    /// hotkey's own (its settings window has a watch folders page). A list is watched
    /// when its own `WatchFolderEnabled` is on (`watchFolder.Enable()`).
    pub fn watch_folder_entries(
        &self,
    ) -> Vec<(modlight_core::watch::WatchFolderSettings, WatchSource)> {
        let mut entries = Vec::new();
        let settings = self.default_task_settings();
        if settings.watch_folder_enabled {
            entries.extend(
                settings
                    .watch_folder_list
                    .into_iter()
                    .map(|folder| (folder, WatchSource::Defaults)),
            );
        }
        for hotkey in modlight_core::hotkeys::load(&self.config) {
            let enabled = hotkey
                .task
                .get("WatchFolderEnabled")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if !enabled {
                continue;
            }
            let list: Vec<modlight_core::watch::WatchFolderSettings> = hotkey
                .task
                .get("WatchFolderList")
                .and_then(|list| serde_json::from_value(list.clone()).ok())
                .unwrap_or_default();
            entries.extend(
                list.into_iter()
                    .map(|folder| (folder, WatchSource::Hotkey(hotkey.task.clone()))),
            );
        }
        entries
    }

    /// The settings a file from a watched folder is uploaded with
    /// (`TaskSettings.GetSafeTaskSettings(taskSettings)`).
    pub fn watch_task_settings(&self, source: &WatchSource) -> TaskSettings {
        match source {
            WatchSource::Defaults => self.default_task_settings(),
            WatchSource::Hotkey(task) => {
                let defaults = self
                    .config
                    .get("DefaultTaskSettings")
                    .cloned()
                    .unwrap_or_default();
                let mut settings = modlight_core::hotkeys::resolve_task_settings(task, &defaults);
                // `TaskSettingsReference`: the hotkey these are, as it is now. Compared as
                // they are stored: one whose settings were open holds copies of the defaults.
                let stored = |task: &serde_json::Value| {
                    let mut task = task.clone();
                    modlight_core::hotkeys::cleanup(&mut task);
                    task
                };
                let task = stored(task);
                let mut hotkeys = self.captures.hotkeys.hotkeys.iter();
                settings.hotkey = hotkeys
                    .find(|hotkey| stored(&hotkey.task) == task)
                    .map(|hotkey| hotkey.serial);
                settings
            }
        }
    }

    /// `WatchFolderManager.UpdateWatchFolders`: start watching (never in QA or headless
    /// runs, which must not read the person's folders).
    pub fn update_watch_folders(&mut self) {
        if self.env.qa || self.mode != crate::app::Mode::Normal {
            return;
        }
        let entries = self.watch_folder_entries();
        self.uploads.watch(entries);
    }

    #[cfg(test)]
    fn watched_ids(&self) -> Vec<u64> {
        self.uploads.watched.iter().map(|w| w.id).collect()
    }
}

impl Uploads {
    /// Watch exactly `entries`. A folder watched already goes on as it is, with the
    /// settings it has now: upstream started every watch again, and a file that was still
    /// being written, or had arrived and was not taken yet, was forgotten. No folder is asked
    /// for here, nor a watch waited for: one on a server that does not answer stopped the
    /// windows until the system gave it up.
    fn watch(&mut self, entries: Vec<(modlight_core::watch::WatchFolderSettings, WatchSource)>) {
        self.watch_entries = entries.clone();
        self.watch_missing.clear();
        let is_lost = |w: &mut WatchedFolder| {
            let watcher = w.watcher.as_ref();
            watcher.is_some_and(|watcher| watcher.state().was_lost())
        };
        let mut before = std::mem::take(&mut self.watched);
        let mut unwanted: Vec<WatchedFolder> = before.extract_if(.., is_lost).collect();
        for (folder, source) in entries {
            let same = |w: &WatchedFolder| {
                w.folder.folder_path == folder.folder_path
                    && w.folder.filter == folder.filter
                    && w.folder.include_subdirectories == folder.include_subdirectories
            };
            // The same owner's first, when two watch one folder.
            let known = before
                .iter()
                .position(|w| same(w) && w.source == source)
                .or_else(|| before.iter().position(same));
            if let Some(index) = known {
                let watched = before.remove(index);
                self.watched.push(WatchedFolder {
                    folder,
                    source,
                    ..watched
                });
                continue;
            }
            self.next_watch_id += 1;
            let id = self.next_watch_id;
            self.start_watching(id, folder.clone());
            self.watched.push(WatchedFolder {
                id,
                folder,
                source,
                watcher: None,
            });
        }
        unwanted.append(&mut before);
        let_go(unwanted.into_iter().filter_map(|w| w.watcher).collect());
        self.look_after_watches();
    }

    fn start_watching(&self, id: u64, folder: modlight_core::watch::WatchFolderSettings) {
        let (sender, waker) = (self.watch_channel.0.clone(), self.ctx.channel.clone());
        let started = self.watch_started.0.clone();
        let path = PathBuf::from(modlight_core::tasks::naming::expand_folder_variables(
            folder.folder_path.as_deref().unwrap_or_default(),
        ));
        let missing = path.clone();
        let thread = std::thread::Builder::new()
            .name("modlight-watch-start".to_string())
            .spawn(move || {
                let wake = waker.clone();
                let on_file = move |path: PathBuf| {
                    let _ = sender.send((path, id));
                    wake.wake();
                };
                let watcher = modlight_core::watch::WatchFolder::start(&path, &folder, on_file);
                let watcher = watcher.map_err(|error| {
                    log::warn!("Modlight: a watch folder could not be started: {error}");
                    path
                });
                let _ = started.send((id, watcher));
                waker.wake();
            });
        if let Err(error) = thread {
            log::warn!("Modlight: a watch folder could not be started: {error}");
            let _ = self.watch_started.0.send((id, Err(missing)));
        }
    }

    /// Takes the watches that were started since the last frame.
    fn take_started_watches(&mut self) {
        let started: Vec<StartedWatch> = self.watch_started.1.try_iter().collect();
        if started.is_empty() {
            return;
        }
        for (id, result) in started {
            let index = self.watched.iter().position(|w| w.id == id);
            match (index, result) {
                (Some(index), Ok(watcher)) => self.watched[index].watcher = Some(watcher),
                (Some(index), Err(folder)) => {
                    self.watched.remove(index);
                    self.watch_missing.push(folder);
                }
                // Not wanted any more by the time it was there.
                (None, Ok(watcher)) => let_go(vec![watcher]),
                (None, Err(_)) => {}
            }
        }
        self.look_after_watches();
    }

    fn look_after_watches(&mut self) {
        let watchers = self.watched.iter().filter_map(|w| w.watcher.as_ref());
        let watched = watchers.map(|watcher| watcher.state()).collect();
        let missing = self.watch_missing.clone();
        let (changed, waker) = (self.watch_changed.clone(), self.ctx.channel.clone());
        self.watch_keeper =
            modlight_core::watch::Keeper::start(watched, missing, WATCH_KEEPER, move || {
                changed.store(true, std::sync::atomic::Ordering::SeqCst);
                waker.wake();
            });
    }

    /// Ends every watch as the app closes, which waits for none of them.
    pub fn stop_watching(&mut self) {
        let_go(self.watched.drain(..).filter_map(|w| w.watcher).collect());
    }

    /// The number of the watched file that is being moved now, if there is one.
    pub fn moving(&self) -> Option<u64> {
        let number = self.moving.load(std::sync::atomic::Ordering::SeqCst);
        (number > 0).then_some(number)
    }

    #[cfg(test)]
    pub(crate) fn now_moving(&self, number: u64) {
        let order = std::sync::atomic::Ordering::SeqCst;
        self.moving.store(number, order);
    }

    /// `File.Move` to the screenshots folder, on its own thread; the file is uploaded once
    /// it is there ([`AppState::pump_watch_folders`]).
    fn move_watched(&mut self, job: WatchedMove) {
        let mover = self.watch_mover.get_or_insert_with(|| {
            let (sender, jobs) = std::sync::mpsc::channel::<WatchedMove>();
            let (done, waker) = (self.moved_channel.0.clone(), self.ctx.channel.clone());
            let moving = self.moving.clone();
            let started = std::thread::Builder::new()
                .name("modlight-watch-mover".to_string())
                .spawn(move || {
                    for (number, job) in (1..).zip(jobs) {
                        moving.store(number, std::sync::atomic::Ordering::SeqCst);
                        // For the frame that tells the system the app is busy.
                        waker.wake();
                        let moved =
                            modlight_core::tasks::naming::move_to_free_path(&job.path, &job.target);
                        let path = moved.unwrap_or_else(|error| {
                            log::warn!(
                                "Modlight: {} could not be moved to the screenshots folder: {error}",
                                job.path.display()
                            );
                            job.path
                        });
                        let _ = done.send((path, job.settings));
                        moving.store(0, std::sync::atomic::Ordering::SeqCst);
                        waker.wake();
                    }
                });
            if let Err(error) = started {
                log::warn!("Modlight: watched files cannot be moved: {error}");
            }
            sender
        });
        if let Err(std::sync::mpsc::SendError(job)) = mover.send(job) {
            // No thread to move it: it is uploaded from where it is.
            self.watch_mover = None;
            let _ = self.moved_channel.0.send((job.path, job.settings));
        }
    }
}

/// Ends watches. That waits for what they are doing, which on a server that does not answer
/// takes its time.
fn let_go(watchers: Vec<modlight_core::watch::WatchFolder>) {
    if !watchers.is_empty() {
        let _ = std::thread::Builder::new()
            .name("modlight-watch-stop".to_string())
            .spawn(move || drop(watchers));
    }
}

impl AppState {
    /// The files that arrived in watched folders, or were moved from there, since the last
    /// time.
    pub(crate) fn pump_watch_folders(&mut self) {
        self.uploads.take_started_watches();
        let changed = &self.uploads.watch_changed;
        if changed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let entries = self.uploads.watch_entries.clone();
            self.uploads.watch(entries);
        }
        let ctx = self.uploads.ctx.clone();
        let arrived: Vec<(PathBuf, u64)> = self.uploads.watch_channel.1.try_iter().collect();
        for (path, id) in arrived {
            // Not watched any more: nobody wants it.
            let Some((folder, source)) = self
                .uploads
                .watched
                .iter()
                .find(|w| w.id == id)
                .map(|w| (w.folder.clone(), w.source.clone()))
            else {
                continue;
            };
            let mut settings = self.watch_task_settings(&source);
            settings.unattended = true;
            if folder.move_files_to_screenshots_folder {
                // `HandleExistsFile` without a window: a watched folder runs unattended,
                // so an existing name takes a unique one rather than asking.
                let target = ctx
                    .screenshots_folder(&settings, None)
                    .join(path.file_name().unwrap_or_default());
                self.uploads.move_watched(WatchedMove {
                    path,
                    target,
                    settings,
                });
                continue;
            }
            upload_manager::upload_file(&mut self.uploads.tasks, &path, &settings, &ctx);
        }
        let moved: Vec<(PathBuf, TaskSettings)> = self.uploads.moved_channel.1.try_iter().collect();
        for (path, settings) in moved {
            upload_manager::upload_file(&mut self.uploads.tasks, &path, &settings, &ctx);
        }
    }
}

/// The message box effect's icon names, for logs.
pub fn icon_name(icon: MessageIcon) -> &'static str {
    match icon {
        MessageIcon::Information => "information",
        MessageIcon::Warning => "warning",
        MessageIcon::Error => "error",
    }
}

/// `t` for a format string with one number, used by the windows' titles.
pub fn count_text(template: &str, count: usize) -> String {
    format(template, &[Arg::from(count)])
}

// ---------------------------------------------------------------------- menus

use crate::commands::Command;
use crate::menus::Entry;
use modlight_core::icons;
use modlight_core::l10n::helpers as h;
use modlight_core::tasks::settings::{AfterCaptureTasks, AfterUploadTasks, FlagNames};

/// `MainMenuBuilder.BuildUploadMenu`.
pub fn upload_menu() -> Vec<Entry> {
    vec![
        Entry::item(
            t(s::MainMenuBuilder_UploadFile),
            icons::FILE_UP,
            Command::UploadTo(None),
        ),
        Entry::item(
            t(s::MainMenuBuilder_UploadFolder),
            icons::FOLDER_UP,
            Command::UploadFolder,
        ),
        Entry::item(
            t(s::MainMenuBuilder_UploadClipboard),
            icons::CLIPBOARD,
            Command::ClipboardUpload,
        ),
        Entry::item(
            t(s::MainMenuBuilder_UploadText),
            icons::FILE_TEXT,
            Command::UploadText,
        ),
        Entry::item(
            t(s::MainMenuBuilder_UploadUrl),
            icons::LINK,
            Command::UploadUrl,
        ),
        Entry::item(
            t(s::MainMenuBuilder_DragAndDropUpload),
            icons::MOUSE_POINTER_2,
            Command::DragDropUpload,
        ),
        Entry::item(
            t(s::MainMenuBuilder_ShortenUrl),
            icons::LINK_2,
            Command::ShortenUrl,
        ),
    ]
}

/// The after-upload task toggles (`BuildAfterUploadMenu`), in the enum's order.
pub fn after_upload_menu(current: AfterUploadTasks) -> Vec<Entry> {
    let options: [(AfterUploadTasks, &str, char); 6] = [
        (
            AfterUploadTasks::ShowAfterUploadWindow,
            t(h::AfterUploadTasks_ShowAfterUploadWindow),
            icons::APP_WINDOW,
        ),
        (
            AfterUploadTasks::UseURLShortener,
            t(h::AfterUploadTasks_UseURLShortener),
            icons::LINK_2,
        ),
        (
            AfterUploadTasks::ShareURL,
            t(h::AfterUploadTasks_ShareURL),
            icons::SHARE_2,
        ),
        (
            AfterUploadTasks::CopyURLToClipboard,
            t(h::AfterUploadTasks_CopyURLToClipboard),
            icons::CLIPBOARD_COPY,
        ),
        (
            AfterUploadTasks::OpenURL,
            t(h::AfterUploadTasks_OpenURL),
            icons::EXTERNAL_LINK,
        ),
        (
            AfterUploadTasks::ShowQRCode,
            t(h::AfterUploadTasks_ShowQRCode),
            icons::QR_CODE,
        ),
    ];
    options
        .into_iter()
        .map(|(task, label, icon)| {
            Entry::check(
                label,
                icon,
                current.has(task),
                Command::ToggleAfterUploadTask(task.bits()),
            )
        })
        .collect()
}

/// The after-capture task toggles (`BuildAfterCaptureMenu`), in the enum's order.
pub fn after_capture_menu(current: AfterCaptureTasks) -> Vec<Entry> {
    let options: [(AfterCaptureTasks, &str, char); 22] = [
        (
            AfterCaptureTasks::ShowQuickTaskMenu,
            t(h::AfterCaptureTasks_ShowQuickTaskMenu),
            icons::MENU,
        ),
        (
            AfterCaptureTasks::ShowAfterCaptureWindow,
            t(h::AfterCaptureTasks_ShowAfterCaptureWindow),
            icons::APP_WINDOW,
        ),
        (
            AfterCaptureTasks::BeautifyImage,
            t(h::AfterCaptureTasks_BeautifyImage),
            icons::SPARKLES,
        ),
        (
            AfterCaptureTasks::AddImageEffects,
            t(h::AfterCaptureTasks_AddImageEffects),
            icons::WAND_SPARKLES,
        ),
        (
            AfterCaptureTasks::AnnotateImage,
            t(h::AfterCaptureTasks_AnnotateImage),
            icons::PEN_LINE,
        ),
        (
            AfterCaptureTasks::CopyImageToClipboard,
            t(h::AfterCaptureTasks_CopyImageToClipboard),
            icons::CLIPBOARD_COPY,
        ),
        (
            AfterCaptureTasks::PinToScreen,
            t(h::AfterCaptureTasks_PinToScreen),
            icons::PIN,
        ),
        (
            AfterCaptureTasks::SendImageToPrinter,
            t(h::AfterCaptureTasks_SendImageToPrinter),
            icons::PRINTER,
        ),
        (
            AfterCaptureTasks::SaveImageToFile,
            t(h::AfterCaptureTasks_SaveImageToFile),
            icons::SAVE,
        ),
        (
            AfterCaptureTasks::SaveImageToFileWithDialog,
            t(h::AfterCaptureTasks_SaveImageToFileWithDialog),
            icons::SAVE_PEN,
        ),
        (
            AfterCaptureTasks::SaveThumbnailImageToFile,
            t(h::AfterCaptureTasks_SaveThumbnailImageToFile),
            icons::IMAGE_DOWN,
        ),
        (
            AfterCaptureTasks::PerformActions,
            t(h::AfterCaptureTasks_PerformActions),
            icons::TERMINAL,
        ),
        (
            AfterCaptureTasks::CopyFileToClipboard,
            t(h::AfterCaptureTasks_CopyFileToClipboard),
            icons::CLIPBOARD_COPY,
        ),
        (
            AfterCaptureTasks::CopyFilePathToClipboard,
            t(h::AfterCaptureTasks_CopyFilePathToClipboard),
            icons::CLIPBOARD_LIST,
        ),
        (
            AfterCaptureTasks::CopyFolderPathToClipboard,
            t(h::AfterCaptureTasks_CopyFolderPathToClipboard),
            icons::FOLDER_BOOKMARK,
        ),
        (
            AfterCaptureTasks::ShowInExplorer,
            t(h::AfterCaptureTasks_ShowInExplorer),
            icons::FOLDER_OPEN,
        ),
        (
            AfterCaptureTasks::AnalyzeImage,
            t(h::AfterCaptureTasks_AnalyzeImage),
            icons::BOT,
        ),
        (
            AfterCaptureTasks::ScanQRCode,
            t(h::AfterCaptureTasks_ScanQRCode),
            icons::QR_CODE,
        ),
        (
            AfterCaptureTasks::DoOCR,
            t(h::AfterCaptureTasks_DoOCR),
            icons::SCAN_TEXT,
        ),
        (
            AfterCaptureTasks::ShowBeforeUploadWindow,
            t(h::AfterCaptureTasks_ShowBeforeUploadWindow),
            icons::APP_WINDOW,
        ),
        (
            AfterCaptureTasks::UploadImageToHost,
            t(h::AfterCaptureTasks_UploadImageToHost),
            icons::UPLOAD_CLOUD,
        ),
        (
            AfterCaptureTasks::DeleteFile,
            t(h::AfterCaptureTasks_DeleteFile),
            icons::TRASH_2,
        ),
    ];
    options
        .into_iter()
        .map(|(task, label, icon)| {
            Entry::check(
                label,
                icon,
                current.has(task),
                Command::ToggleAfterCaptureTask(task.bits()),
            )
        })
        .collect()
}

impl AppState {
    /// `AfterUploadJob.Swap(task)` on the default task settings.
    pub fn toggle_after_upload_task(&mut self, bit: u32) {
        let current = self.default_task_settings().after_upload_job;
        let flipped = AfterUploadTasks(current.0 ^ bit);
        self.set_default_task_member("AfterUploadJob", serde_json::json!(flipped.names()));
    }

    /// `AfterCaptureJob.Swap(task)` on the default task settings.
    pub fn toggle_after_capture_task(&mut self, bit: u32) {
        let current = self.default_task_settings().after_capture_job;
        let flipped = AfterCaptureTasks(current.0 ^ bit);
        self.set_default_task_member("AfterCaptureJob", serde_json::json!(flipped.names()));
    }

    /// Write one member of `DefaultTaskSettings`, keeping everything else as it is.
    fn set_default_task_member(&mut self, member: &str, value: serde_json::Value) {
        let mut object = self
            .config
            .get("DefaultTaskSettings")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        object.insert(member.to_string(), value);
        self.config
            .set("DefaultTaskSettings", serde_json::Value::Object(object));
        self.save_config();
    }

    /// `MainFormCommand.ScreenshotsFolder`: open the folder captures go to.
    pub fn open_screenshots_folder(&mut self) {
        let settings = self.default_task_settings();
        let folder = self.uploads.ctx.screenshots_folder(&settings, None);
        let _ = std::fs::create_dir_all(&folder);
        self.effects.push(Effect::OpenFile(folder));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use modlight_core::hotkeys::{HotkeySettings, HotkeyType};
    use serde_json::json;

    /// `UpdateWatchFolders` watches the default task settings' folders AND every
    /// hotkey's own, each with that hotkey's settings: the hotkey settings window has a
    /// watch folders page of its own.
    #[test]
    fn hotkeys_watch_their_own_folders_with_their_own_settings() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.config.set(
            "DefaultTaskSettings",
            json!({
                "WatchFolderEnabled": true,
                "WatchFolderList": [{"FolderPath": "/watched/defaults", "Filter": "*.png"}],
                "UploadSettings": {"NameFormatPattern": "defaults-%i"}
            }),
        );
        let mut on = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        on.task["WatchFolderEnabled"] = json!(true);
        on.task["WatchFolderList"] = json!([
            {"FolderPath": "/watched/hotkey", "MoveFilesToScreenshotsFolder": true}
        ]);
        on.task["UseDefaultUploadSettings"] = json!(false);
        on.task["UploadSettings"] = json!({"NameFormatPattern": "hotkey-%i"});
        let mut off = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        off.task["WatchFolderEnabled"] = json!(false);
        off.task["WatchFolderList"] = json!([{"FolderPath": "/watched/off"}]);
        modlight_core::hotkeys::save(&mut state.config, &[on, off]);

        let entries = state.watch_folder_entries();
        let folders: Vec<&str> = entries
            .iter()
            .map(|(folder, _)| folder.folder_path.as_deref().unwrap_or_default())
            .collect();
        assert_eq!(
            folders,
            ["/watched/defaults", "/watched/hotkey"],
            "a hotkey's switched-off folders are not watched"
        );
        assert_eq!(entries[0].1, WatchSource::Defaults);
        assert!(entries[1].0.move_files_to_screenshots_folder);
        let defaults = state.watch_task_settings(&entries[0].1);
        assert_eq!(defaults.upload_settings.name_format_pattern, "defaults-%i");
        let hotkey = state.watch_task_settings(&entries[1].1);
        assert_eq!(
            hotkey.upload_settings.name_format_pattern, "hotkey-%i",
            "a file from the hotkey's folder goes up with the hotkey's settings"
        );

        // Watching is off in the defaults: the hotkey's folder is still watched.
        state.config.set(
            "DefaultTaskSettings",
            json!({"WatchFolderEnabled": false, "WatchFolderList": [{"FolderPath": "/watched/defaults"}]}),
        );
        let folders: Vec<String> = state
            .watch_folder_entries()
            .into_iter()
            .filter_map(|(folder, _)| folder.folder_path)
            .collect();
        assert_eq!(folders, ["/watched/hotkey"]);
    }

    /// The settings window of a hotkey fills its task with copies of the defaults, which are
    /// not stored. Once it had been open, a file of the hotkey's watched folder was nobody's,
    /// and "Retry" sent it with the default settings.
    #[test]
    fn a_watched_file_is_its_hotkeys_after_the_settings_were_open() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.config.set(
            "DefaultTaskSettings",
            json!({"UploadSettings": {"NameFormatPattern": "defaults-%i"}}),
        );
        let mut own = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        own.task["WatchFolderEnabled"] = json!(true);
        own.task["WatchFolderList"] = json!([{"FolderPath": "/watched/hotkey"}]);
        state.captures.hotkeys.hotkeys = vec![own];
        let serial = state.captures.hotkeys.hotkeys[0].serial;
        let of_the_hotkey = |state: &AppState| {
            let entries = state.watch_folder_entries();
            assert_eq!(entries.len(), 1);
            state.watch_task_settings(&entries[0].1).hotkey
        };
        state.save_hotkeys();
        assert_eq!(of_the_hotkey(&state), Some(serial));
        state.open_hotkey_task_settings(0);
        state.close_hotkey_task_settings();
        assert_eq!(of_the_hotkey(&state), Some(serial));
    }

    /// A clipboard picture goes through `RunImageTask` (`ProcessImageUpload`): when the
    /// task processes clipboard pictures, its quick task menu and after-capture window
    /// come first, as they do for a capture.
    #[test]
    fn a_clipboard_picture_asks_what_the_task_asks_first() {
        let picture = || ClipboardContent::Image(image::RgbaImage::new(8, 8), None);
        let mut settings = TaskSettings::default();
        settings
            .advanced_settings
            .process_images_during_clipboard_upload = true;

        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        settings.after_capture_job = AfterCaptureTasks::ShowAfterCaptureWindow;
        state.run_clipboard_content(picture(), settings.clone());
        assert_eq!(
            state.captures.after_capture.len(),
            1,
            "the after-capture window"
        );
        assert!(
            state.uploads.tasks.tasks.is_empty(),
            "no task before it is answered"
        );

        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        settings.after_capture_job = AfterCaptureTasks::ShowQuickTaskMenu;
        state.run_clipboard_content(picture(), settings);
        assert!(state.captures.quick_menu.is_some(), "the quick task menu");
        assert!(state.uploads.tasks.tasks.is_empty());
    }

    fn notice_config(path: &Path, text: &str) -> modlight_core::tasks::host::NotificationConfig {
        let general = TaskSettings::default().general_settings;
        modlight_core::tasks::host::NotificationConfig {
            duration_ms: 3000.0,
            fade_ms: 1000.0,
            placement: general.toast_window_placement,
            size: general.toast_window_size,
            left_click: general.toast_window_left_click_action,
            right_click: general.toast_window_right_click_action,
            middle_click: modlight_core::tasks::settings::ToastClickAction::AnnotateImage,
            button_size: general.toast_window_button_size,
            buttons: Vec::new(),
            auto_hide: true,
            file_path: path.display().to_string(),
            image: None,
            scale: Some(2.0),
            title: "Modlight".into(),
            text: text.into(),
            url: "https://files.example.com/a/report".into(),
            covered: None,
        }
    }

    /// The notice of a finished upload of `path`.
    fn notice_for(path: &Path) -> crate::notification::Notification {
        let config = notice_config(path, "https://files.example.com/a/report");
        crate::notification::Notification::task(config, 0.0)
    }

    /// "Annotate image" from a finished upload's notice (the middle click's default) is
    /// for pictures: on the notice of an uploaded PDF it does nothing, as upstream's
    /// `ExecuteAction` checks `IsImageFile`, instead of a corner notice that the file
    /// could not be opened. A picture still opens in the editor.
    #[test]
    fn annotate_from_a_notice_is_for_pictures_only() {
        use crate::notification::ToastAction;
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("report.pdf");
        std::fs::write(&pdf, b"%PDF-1.7 not a picture").unwrap();
        let png = dir.path().join("shot.png");
        image::RgbaImage::new(4, 4).save(&png).unwrap();

        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.windows.notification = Some(notice_for(&pdf));
        state.notification_action(ToastAction::AnnotateImage, true);
        assert!(
            state.toasts.is_empty(),
            "no notice about a file that is not a picture"
        );
        assert!(state.windows.editors.sessions.is_empty(), "no editor");

        state.windows.notification = Some(notice_for(&png));
        state.notification_action(ToastAction::AnnotateImage, true);
        crate::myspace::actions::tests::settle(&mut state, |s| {
            !s.windows.editors.sessions.is_empty()
        });
        assert_eq!(state.windows.editors.sessions.len(), 1, "the picture opens");
    }

    /// "Strip color space information from PNG images" reaches the tasks
    /// (`TaskContext::strip_png_color_space`, read by `prepare_image`), at start and
    /// whenever the settings change: it was never set, so the box did nothing.
    #[test]
    fn the_png_colour_space_setting_reaches_the_tasks() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        assert!(!state.uploads.ctx.png_strip_color_space());
        state
            .config
            .set("PNGStripColorSpaceInformation", serde_json::json!(true));
        state.sync_upload_settings();
        assert!(state.uploads.ctx.png_strip_color_space());
        state
            .config
            .set("PNGStripColorSpaceInformation", serde_json::json!(false));
        state.sync_upload_settings();
        assert!(!state.uploads.ctx.png_strip_color_space());
    }

    /// The counter set on the naming page (`NameParserAutoIncrementNumber`) is the one the
    /// next capture is named with. The tasks keep their own copy of it, which the page
    /// never updated: after a reset to 0 the next capture went on from the old value and
    /// wrote it back over the reset.
    #[test]
    fn a_name_counter_set_in_the_settings_names_the_next_capture() {
        use modlight_core::tasks::host::{TaskEffect, TaskMessage};
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let mut settings = state.default_task_settings();
        settings.upload_settings.name_format_pattern = "shot-%i".into();
        let name = |state: &AppState| state.uploads.ctx.file_name(&settings, Some("png"), None);
        for _ in 0..5 {
            name(&state);
        }
        assert_eq!(name(&state), "shot-6.png");

        state.set_name_counter(0);
        assert_eq!(
            state.config.get("NameParserAutoIncrementNumber"),
            Some(&serde_json::json!(0))
        );
        assert_eq!(name(&state), "shot-1.png");
        let written: Vec<i64> = state
            .uploads
            .receiver
            .try_iter()
            .filter_map(|m| match m {
                TaskMessage::Effect(TaskEffect::SetAutoIncrement(value)) => Some(value),
                _ => None,
            })
            .collect();
        assert_eq!(
            written.last(),
            Some(&1),
            "the step after the reset is saved"
        );
    }

    /// Files the account has already, dropped with others: "Do the same with the files still
    /// waiting" answers the questions that are waiting and the ones still to come, until
    /// these uploads are over. A stopped upload takes its window with it.
    #[test]
    fn one_answer_can_serve_a_whole_batch_of_copies() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let ask = |state: &mut AppState, task: u64| {
            let (reply, answer) = oneshot::channel();
            let question = TaskQuestion::AlreadyThere {
                file_name: format!("{task}.mp4"),
                existing: Box::default(),
            };
            state.task_ask(task, question, reply);
            state.drop_stopped_questions();
            state.open_next_ask();
            answer
        };
        let window = |state: &AppState| {
            let window = state.uploads.windows.already_there.as_ref();
            window.map(|w| w.task)
        };
        let answered = |answer: &mut oneshot::Receiver<TaskAnswer>| match answer.try_recv() {
            Ok(TaskAnswer::AlreadyThere(choice)) => Some(choice),
            _ => None,
        };
        let (mut first, mut second, mut third) =
            (ask(&mut state, 1), ask(&mut state, 2), ask(&mut state, 3));
        assert_eq!(window(&state), Some(1));
        state.already_there_finished(AlreadyThereOutcome {
            choice: CopyChoice::UploadAgain,
            for_all: false,
        });
        assert_eq!(answered(&mut first), Some(CopyChoice::UploadAgain));
        assert_eq!(answered(&mut second), None);
        state.open_next_ask();
        assert_eq!(window(&state), Some(2));
        state.already_there_finished(AlreadyThereOutcome {
            choice: CopyChoice::UseIt,
            for_all: true,
        });
        assert_eq!(answered(&mut second), Some(CopyChoice::UseIt));
        assert_eq!(answered(&mut third), Some(CopyChoice::UseIt));
        let mut later = ask(&mut state, 4);
        assert_eq!(
            (window(&state), answered(&mut later)),
            (None, Some(CopyChoice::UseIt))
        );

        // The last of them ends, and the next file is asked about again.
        let task = modlight_core::tasks::worker::WorkerTask::data_upload(
            DataType::File,
            vec![0],
            "last.mp4",
            state.default_task_settings(),
        );
        task.with(|s| s.status = TaskStatus::Completed);
        let id = task.id;
        state.uploads.tasks.tasks.push(task);
        state.task_event(id, TaskEvent::TaskCompleted, &egui::Context::default());
        let stopped = ask(&mut state, 5);
        assert_eq!(window(&state), Some(5));
        drop(stopped);
        state.drop_stopped_questions();
        assert_eq!(window(&state), None);
        assert!(state.uploads.asks.is_empty());
    }

    /// "Stop all uploads" with the question about the first of several files up: that window
    /// stayed, and then those of the others came up one after another.
    #[test]
    fn the_questions_of_stopped_uploads_go_with_them() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let large = || TaskQuestion::LargeFile {
            file_name: "film.mp4".into(),
            size: 1,
        };
        let info = modlight_core::tasks::info::TaskInfo::new(state.default_task_settings());
        let mut answers = VecDeque::new();
        for (task, question) in [
            (1, large()),
            (2, large()),
            (3, TaskQuestion::BeforeUpload(Box::new(info))),
            (4, TaskQuestion::SignIn),
        ] {
            let (reply, answer) = oneshot::channel();
            state.task_ask(task, question, reply);
            answers.push_back(answer);
        }
        let mut shown = |state: &mut AppState, stops: bool| {
            if stops {
                answers.pop_front();
            }
            state.drop_stopped_questions();
            let kept = &state.uploads.windows;
            let kept = (kept.large_file.is_some(), kept.before_upload.is_some());
            state.open_next_ask();
            let windows = &state.uploads.windows;
            (
                kept,
                (
                    windows.large_file.is_some(),
                    windows.before_upload.is_some(),
                ),
            )
        };
        let none = (false, false);
        assert_eq!(shown(&mut state, false), (none, (true, false)));
        assert_eq!(shown(&mut state, false).0, (true, false), "still asked");
        assert_eq!(shown(&mut state, true), (none, (true, false)), "the second");
        assert_eq!(shown(&mut state, true), (none, (false, true)));
        assert_eq!(shown(&mut state, true), (none, none));
        assert_eq!(state.uploads.asks.len(), 1);
        shown(&mut state, true);
        assert!(state.uploads.asks.is_empty());
    }

    /// The app has one confirmation window. A notice's "Delete file" asked while another
    /// question is up (here My space's Trash question) waits its turn, as upstream's
    /// modal message boxes do; it used to replace the question on screen, which was then
    /// dropped without an answer.
    #[test]
    fn a_question_asked_while_another_is_up_waits_its_turn() {
        use crate::dialogs::confirm::{Confirm, ConfirmAction, ConfirmOutcome};
        use crate::notification::ToastAction;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shot.png");
        std::fs::write(&file, b"x").unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let trash = Confirm::new(
            "Delete",
            "Move \"a.png\" to the trash?",
            ConfirmAction::Trash(vec!["a".into()]),
        );
        state.windows.confirm = Some(trash.clone());

        state.windows.notification = Some(notice_for(&file));
        state.notification_action(ToastAction::DeleteFile, true);
        assert_eq!(
            state.windows.confirm.as_ref(),
            Some(&trash),
            "the question on screen stays"
        );
        // Asked twice, it is asked once; so is the question on screen, laid out or not.
        state.windows.notification = Some(notice_for(&file));
        state.notification_action(ToastAction::DeleteFile, true);
        if let Some(shown) = state.windows.confirm.as_mut() {
            shown.content_height = 321.0;
        }
        state.ask_confirm(trash.clone());
        assert_eq!(state.windows.confirm_waiting.len(), 1);

        state.confirm_finished(ConfirmOutcome::No);
        assert!(matches!(
            state.windows.confirm.as_ref().map(|c| &c.action),
            Some(ConfirmAction::DeleteLocalFile(path)) if *path == file
        ));
        state.confirm_finished(ConfirmOutcome::No);
        assert_eq!(state.windows.confirm, None);
        assert!(file.is_file(), "No deletes nothing");
    }

    #[test]
    fn the_clipboard_is_read_in_upstreams_order_except_on_a_mac() {
        use ClipboardKind::*;
        // `ClipboardUpload` and `ClipboardUploadWindow`: a picture, then text, then a
        // file list. A Mac asks for the file list first: a copied file also leaves its
        // icon and its name on the pasteboard.
        let expected = if cfg!(windows) {
            [Image, Text, Files]
        } else {
            [Files, Image, Text]
        };
        assert_eq!(CLIPBOARD_ORDER, expected);
    }

    /// A `.sxcu` for `host.example`, as the import reads it.
    fn uploader() -> modlight_core::custom_uploader::CustomUploaderItem {
        modlight_core::custom_uploader::import::read_text(
            r#"{"Version":"15.0.0","Name":"Host","DestinationType":"FileUploader",
            "RequestURL":"https://host.example/up","Body":"Binary","URL":"{response}"}"#,
        )
        .unwrap()
        .uploaders
        .remove(0)
        .item
    }

    /// What is started on My space, or for Modlight by name, is for Modlight whatever the
    /// custom uploaders say; what is started elsewhere goes where they say.
    #[test]
    fn uploads_from_my_space_are_for_modlight() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        for folder in [None, Some("folder-1".to_string())] {
            let settings = state.targeted_settings(folder);
            assert!(settings.modlight_only && settings.targets_modlight_only());
        }
        assert!(!state.default_task_settings().targets_modlight_only());
        // Commands of My space name it.
        state.space.current_folder = None;
        let entries = crate::myspace::menus::background(&state);
        let upload = entries.iter().find_map(|entry| match entry {
            Entry::Item { command, .. } => match command {
                Some(Command::UploadToMySpace(folder)) => Some(folder.clone()),
                Some(Command::UploadTo(_)) => panic!("not for My space"),
                _ => None,
            },
            _ => None,
        });
        assert_eq!(upload, state.space.can_upload().then_some(None));
    }

    /// The tasks hear of a change at once, and the file holds it.
    #[test]
    fn a_change_of_the_custom_uploaders_reaches_the_tasks() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        state.load_custom_uploaders();
        assert!(state.uploads.ctx.custom_uploaders().is_none());
        state.change_custom_uploaders(|config| {
            config.add(uploader());
            config.enabled = true;
            config.set_used(modlight_core::custom_uploader::UploaderKind::File, true);
        });
        assert!(state.uploads.ctx.custom_uploaders().is_some());
        assert!(state.uploads.windows.messages.is_empty());
        let mut again = crate::qa::state(&crate::qa::Look::default(), true);
        again.env.profile = profile.path().to_path_buf();
        again.load_custom_uploaders();
        assert_eq!(again.uploads.custom_uploaders.config().list.len(), 1);
        assert!(again.uploads.ctx.custom_uploaders().is_some());
        state.change_custom_uploaders(|config| config.enabled = false);
        assert!(state.uploads.ctx.custom_uploaders().is_none());
    }

    #[test]
    fn a_damaged_file_of_custom_uploaders_is_said_out_loud() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        let path = profile
            .path()
            .join(modlight_core::custom_uploader::CUSTOM_UPLOADERS_FILE);
        std::fs::write(&path, "{ damaged").unwrap();
        state.load_custom_uploaders();
        let messages = &state.uploads.windows.messages;
        assert_eq!(messages.len(), 1);
        assert!(
            messages[0].text.contains("CustomUploaders"),
            "{}",
            messages[0].text
        );
        assert!(!path.exists());
    }

    /// Until they have windows of their own: a question of a custom uploader ends
    /// unanswered (the upload says that nobody is there), and its output is a message.
    #[test]
    fn a_custom_uploaders_question_is_never_left_hanging() {
        use modlight_core::tasks::PrivateText;
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        for question in [
            TaskQuestion::CustomUploaderInput {
                uploader: "Host".into(),
                host: "host.example".into(),
                title: "Title".into(),
                default: PrivateText::from("x"),
            },
            TaskQuestion::CustomUploaderSelect {
                uploader: "Host".into(),
                host: "host.example".into(),
                values: vec![PrivateText::from("a")],
            },
        ] {
            let (reply, mut answer) = oneshot::channel();
            state.task_ask(1, question, reply);
            match answer.try_recv() {
                // Answered or closed: either ends the wait.
                Ok(_) | Err(oneshot::error::TryRecvError::Closed) => {}
                Err(oneshot::error::TryRecvError::Empty) => {
                    assert!(!state.uploads.asks.is_empty(), "a window will answer");
                }
            }
        }
        let context = egui::Context::default();
        let effect = TaskEffect::ShowCustomUploaderOutput {
            uploader: "Host".into(),
            host: "host.example".into(),
            title: "Output".into(),
            text: PrivateText::from("shown"),
        };
        assert!(!format!("{effect:?}").contains("shown"));
        state.task_effect(effect, &context);
        assert!(state.uploads.windows.custom_outputs.iter().any(|w| {
            matches!(&w.asked, Asked::Output(text) if text == "shown")
                && w.from.contains("host.example")
        }));
    }

    /// The windows of a custom uploader's questions come one at a time; OK answers with
    /// what is in them, closing one cancels, and a stopped task takes its window along.
    #[test]
    fn a_custom_uploaders_questions_are_answered_in_turn() {
        use modlight_core::tasks::PrivateText;
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let mut answers = Vec::new();
        for task in 1..=2 {
            let (reply, answer) = oneshot::channel();
            let question = TaskQuestion::CustomUploaderInput {
                uploader: "Host".into(),
                host: "host.example".into(),
                title: "Title".into(),
                default: PrivateText::from("x"),
            };
            state.task_ask(task, question, reply);
            answers.push(answer);
        }
        let (reply, mut select) = oneshot::channel();
        let values = vec![PrivateText::from("a"), PrivateText::from("b")];
        let question = TaskQuestion::CustomUploaderSelect {
            uploader: "Host".into(),
            host: "host.example".into(),
            values,
        };
        state.task_ask(3, question, reply);
        state.open_next_ask();
        match state.uploads.windows.custom_question.as_mut() {
            Some(window) => window.asked = Asked::Input("typed".into()),
            None => panic!("the first question has a window"),
        }
        state.custom_question_finished(true);
        assert!(matches!(
            answers[0].try_recv(),
            Ok(TaskAnswer::CustomUploaderInput(Some(text))) if text.as_str() == "typed"
        ));
        state.open_next_ask();
        state.custom_question_finished(false);
        assert!(matches!(
            answers[1].try_recv(),
            Ok(TaskAnswer::CustomUploaderInput(None))
        ));
        state.open_next_ask();
        assert!(state.uploads.windows.custom_question.is_some());
        select.close();
        state.drop_stopped_questions();
        assert!(state.uploads.windows.custom_question.is_none());
        assert!(state.uploads.asks.is_empty());
    }

    /// Runs what other threads hand back until `is_done`.
    fn wait_until(state: &mut AppState, is_done: impl Fn(&AppState) -> bool) {
        let ctx = egui::Context::default();
        let started = std::time::Instant::now();
        while !is_done(state) {
            assert!(started.elapsed().as_secs() < 60, "nothing came back");
            for done in state.rt.drain() {
                done(state, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The picture was read before the window opened, on the thread of all windows: they
    /// stood still for a large photo, or for as long as a busy disk took.
    #[test]
    fn a_window_does_not_wait_for_the_picture_it_shows() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        image::RgbaImage::new(30, 20).save(&file).unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let mut info = modlight_core::tasks::info::TaskInfo::new(state.default_task_settings());
        info.data_type = DataType::Image;
        info.set_file_path(&file.to_string_lossy());

        state.show_after_upload(info.clone());
        let after = |state: &AppState| state.uploads.windows.after_uploads[0].picture();
        assert!(after(&state).is_none(), "it opens at once");
        wait_until(&mut state, |state| after(state).is_some());
        assert_eq!(after(&state).unwrap().dimensions(), (30, 20));

        let (reply, _answer) = tokio::sync::oneshot::channel();
        state.task_ask(7, TaskQuestion::BeforeUpload(Box::new(info)), reply);
        state.open_next_ask();
        let before = |state: &AppState| state.uploads.windows.before_upload.as_ref()?.picture();
        assert!(state.uploads.windows.before_upload.is_some());
        assert!(before(&state).is_none(), "it opens at once");
        wait_until(&mut state, |state| before(state).is_some());

        state.effects.clear();
        state.copy_notice_image(&file.to_string_lossy(), None);
        wait_until(&mut state, |state| !state.effects.is_empty());
        assert!(matches!(&state.effects[..], [Effect::CopyImage(p, _)] if p.width() == 30));
    }

    /// A notice's picture was read and shrunk on the thread of the windows, which stood still
    /// meanwhile. Of several notices the last one called for stays, whichever picture is read
    /// first.
    #[test]
    fn a_notice_comes_when_its_picture_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        image::RgbaImage::new(900, 600).save(&file).unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let shows = |state: &AppState, text: &str| {
            let notice = state.windows.notification.as_ref();
            notice.is_some_and(|notice| notice.text == text)
        };
        state.time = 5.0;
        state.show_task_notification(notice_config(&file, "first"));
        assert!(state.windows.notification.is_none(), "nobody waits for it");
        state.time = 6.0;
        wait_until(&mut state, |state| shows(state, "first"));
        let notice = state.windows.notification.as_ref().unwrap();
        assert_eq!(notice.shown_at, 6.0, "its time starts when it is shown");
        assert_eq!(notice.preview.as_ref().unwrap().picture.width(), 900);

        // One that is late: another was shown meanwhile, or a capture began.
        let none = Path::new("");
        state.show_task_notification(notice_config(&file, "late"));
        state.show_notification_tip("tip", "", None);
        state.show_task_notification(notice_config(&file, "late"));
        state.windows.set_notice(None);
        state.show_task_notification(notice_config(&file, "late"));
        state.show_task_notification(notice_config(none, "last"));
        let (ctx, started) = (egui::Context::default(), std::time::Instant::now());
        let mut made = 0;
        while made < 4 {
            assert!(started.elapsed().as_secs() < 60, "{made} of 4 were made");
            for done in state.rt.drain() {
                done(&mut state, &ctx);
                assert!(!shows(&state, "late"));
                made += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(shows(&state, "last"));
    }

    /// An upload the offline queue took over is listed as waiting there. It stood in the
    /// history as "Cancelled" as well, with a "Retry" that sent the file a second time.
    #[test]
    fn an_upload_waiting_in_the_queue_is_not_a_cancelled_one() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.bin");
        std::fs::write(&file, "x").unwrap();
        // Nobody listens on this port any more: the server cannot be reached.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let account: AccountSlot = Arc::new(RwLock::new(Some(QueueAccount {
            host,
            token: "stand-in-token".into(),
            tag: String::new(),
            display_name: "QA".into(),
        })));
        let ctx = &mut state.uploads.ctx;
        ctx.settings.write().unwrap().max_upload_fail_retry = 0;
        ctx.queue = UploadQueue::new(
            QueueStore::new(folder.path()),
            account.clone(),
            Arc::new(ApiTransport::with_tus(ctx.api.clone(), ctx.tus.clone())),
            Arc::new(|| true),
        );
        ctx.account = account;
        let ctx = ctx.clone();
        let settings = state.default_task_settings();
        let task =
            modlight_core::tasks::worker::WorkerTask::file_upload(&file, settings, &ctx).unwrap();
        state.uploads.tasks.start(task.clone(), &ctx);
        let window = egui::Context::default();
        while task.status() != TaskStatus::Stopped || state.uploads.tasks.is_busy() {
            let wait = std::time::Duration::from_secs(20);
            match state.uploads.receiver.recv_timeout(wait).unwrap() {
                TaskMessage::Event { task, event } => state.task_event(task, event, &window),
                TaskMessage::Ask { question, .. } => panic!("not expected: {question:?}"),
                TaskMessage::Effect(_) => {}
            }
        }
        for message in state.uploads.receiver.try_iter().collect::<Vec<_>>() {
            if let TaskMessage::Event { task, event } = message {
                state.task_event(task, event, &window);
            }
        }
        assert_eq!(ctx.queue.snapshot().len(), 1, "it goes up later");
        assert!(
            state.upload_tab.history.is_empty(),
            "and only then it is listed"
        );
    }

    /// Runs a task the way the window does, with `answer` for its questions, until it ends.
    fn run_task(
        state: &mut AppState,
        task: modlight_core::tasks::worker::WorkerTask,
        answer: impl Fn(&mut AppState),
    ) {
        let ctx = state.uploads.ctx.clone();
        let window = egui::Context::default();
        state.uploads.tasks.start(task.clone(), &ctx);
        loop {
            let wait = std::time::Duration::from_secs(20);
            match state.uploads.receiver.recv_timeout(wait).unwrap() {
                TaskMessage::Event { task: id, event } => {
                    state.task_event(id, event, &window);
                    if id == task.id && event == TaskEvent::TaskCompleted {
                        return;
                    }
                }
                TaskMessage::Ask {
                    task,
                    question,
                    reply,
                } => {
                    state.task_ask(task, question, reply);
                    state.open_next_ask();
                    answer(state);
                }
                TaskMessage::Effect(_) => {}
            }
        }
    }

    /// Cancel in the before-upload window, or the sign-in window closed: the notice said
    /// "Upload failed" with no reason, and the list "Done" without a link or a way to send
    /// it after all.
    #[test]
    fn an_upload_somebody_said_no_to_is_a_cancelled_one() {
        let home = tempfile::tempdir().unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.uploads.ctx.personal_folder = home.path().to_path_buf();
        let capture = |state: &mut AppState, before: bool| {
            let mut settings = state.default_task_settings();
            settings.after_capture_job =
                AfterCaptureTasks::SaveImageToFile.with(AfterCaptureTasks::UploadImageToHost);
            if before {
                settings.after_capture_job = settings
                    .after_capture_job
                    .with(AfterCaptureTasks::ShowBeforeUploadWindow);
            }
            let metadata = modlight_core::tasks::info::TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(8, 8))),
                ..Default::default()
            };
            modlight_core::tasks::worker::WorkerTask::image_upload(
                metadata,
                settings,
                None,
                &state.uploads.ctx.clone(),
            )
        };
        let says_cancelled = |state: &mut AppState| {
            assert!(state.toasts.is_empty(), "{:?}", state.toasts[0].title);
            let row = state.upload_tab.history[0].clone();
            assert_eq!(row.state_text(), t(s::Upload_StateCanceled));
            assert!(row.can_retry());
            state.upload_tab.history.clear();
        };

        // Nobody is signed in, and the window is closed.
        *state.uploads.ctx.account.write().unwrap() = None;
        let task = capture(&mut state, false);
        run_task(&mut state, task, |state| {
            state.windows.sign_in = None;
            state.answer_sign_in_asks();
        });
        says_cancelled(&mut state);

        *state.uploads.ctx.account.write().unwrap() = Some(QueueAccount {
            host: "http://127.0.0.1:9".into(),
            token: "stand-in-token".into(),
            tag: String::new(),
            display_name: "QA".into(),
        });
        let task = capture(&mut state, true);
        run_task(&mut state, task, |state| {
            state.before_upload_finished(BeforeUploadOutcome::Cancel);
        });
        says_cancelled(&mut state);
    }

    /// Only what did not go up can be tried again; for the rest nobody asks the disk.
    #[test]
    fn a_finished_upload_keeps_no_file_to_retry() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.bin");
        std::fs::write(&file, "x").unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let task = modlight_core::tasks::worker::WorkerTask::data_upload(
            DataType::File,
            b"x".to_vec(),
            "a.bin",
            state.default_task_settings(),
        );
        task.with(|s| {
            s.info.set_file_path(&file.to_string_lossy());
            s.info.result.url = "https://host.example/a".into();
        });
        for (status, can_retry) in [
            (TaskStatus::Completed, false),
            (TaskStatus::Failed, true),
            (TaskStatus::Stopped, true),
        ] {
            task.with(|s| s.status = status);
            let row = state.upload_tab.row_from_task(1, &task.snapshot());
            assert_eq!(row.can_retry(), can_retry, "{status:?}");
            assert_eq!(row.retry_path.is_some(), can_retry, "{status:?}");
        }
    }

    /// An upload the waiting list gave up is nowhere but in the list. It was gone from there,
    /// with its reason and its "Retry", as soon as the history was read again: after an item
    /// of it was edited or deleted.
    #[test]
    fn a_refresh_keeps_what_the_history_does_not_have() {
        use modlight_core::upload::queue::QueueOutcome;
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.upload_tab.history.clear();
        let mut outcome = QueueOutcome {
            item: modlight_core::upload::item::QueueItem::default(),
            succeeded: false,
            canceled: false,
            reason: modlight_core::upload::item::QueueReason::Refused,
            detail: String::new(),
            link: String::new(),
            view_url: String::new(),
            raw_url: String::new(),
            when: chrono::Utc::now(),
        };
        for link in ["", "https://host.example/a"] {
            outcome.succeeded = !link.is_empty();
            outcome.link = link.into();
            let row = state.upload_tab.row_from_queue(&outcome);
            state.upload_tab.insert(row);
        }
        assert_eq!(state.upload_tab.history.len(), 2);
        state.upload_tab.forget_stored();
        let left: Vec<bool> = state.upload_tab.history.iter().map(|r| r.failed).collect();
        assert_eq!(left, [true], "the finished one is read from the history");
    }

    /// "Retry" sent the file to the default folder with the default settings, wherever the
    /// upload was meant for: a file dropped on a folder's tile, or a hotkey with a folder of
    /// its own.
    #[test]
    fn a_retry_goes_where_the_upload_was_meant_for() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("a.png");
        image::RgbaImage::new(4, 4).save(&file).unwrap();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.uploads.ctx.personal_folder = home.path().to_path_buf();
        state.config.set(
            "DefaultTaskSettings",
            json!({"AdvancedSettings": {"ProcessImagesDuringFileUpload": true}}),
        );
        let mut own = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        own.task["UseDefaultAfterUploadJob"] = json!(false);
        own.task["AfterUploadJob"] = json!("OpenURL");
        modlight_core::hotkeys::save(&mut state.config, &[own]);
        state.captures.hotkeys.hotkeys = modlight_core::hotkeys::load(&state.config);
        let serial = state.captures.hotkeys.hotkeys[0].serial;

        let failed = |state: &mut AppState, answer, captured, hotkey| {
            let mut settings = state.default_task_settings();
            settings.hotkey = hotkey;
            let task = modlight_core::tasks::worker::WorkerTask::data_upload(
                DataType::Image,
                b"x".to_vec(),
                "a.png",
                settings,
            );
            task.with(|s| {
                s.status = TaskStatus::Failed;
                s.info.set_file_path(&file.to_string_lossy());
                s.info.task_start_time = Some(chrono::Utc::now());
                // The tile it was dropped on.
                s.info.settings.modlight_folder_id = Some("folder-1".into());
                s.last_answer = Some(answer);
                if captured {
                    s.info.job = modlight_core::tasks::info::TaskJob::Job;
                }
            });
            let row = state.upload_tab.row_from_task(1, &task.snapshot());
            let key = row.key;
            state.upload_tab.insert(row);
            state.retry_upload(key);
            let task = state.uploads.tasks.tasks.last().expect("another upload");
            task.info().settings
        };

        let settings = failed(&mut state, 500, false, None);
        assert_eq!(settings.modlight_folder_id.as_deref(), Some("folder-1"));
        assert!(settings.modlight_only);
        assert!(settings.advanced_settings.process_images_during_file_upload);
        // The server knows no such folder: it would never go up.
        let settings = failed(&mut state, 404, false, None);
        assert_eq!(settings.modlight_folder_id, None);
        // A capture has its effects in it, and a hotkey what it does after an upload.
        let settings = failed(&mut state, 500, true, Some(serial));
        assert!(!settings.advanced_settings.process_images_during_file_upload);
        assert_eq!(settings.hotkey, Some(serial));
        assert_eq!(settings.after_upload_job, AfterUploadTasks::OpenURL);
        // The hotkey is gone by now.
        let settings = failed(&mut state, 500, true, Some(serial + 1000));
        assert_eq!(settings.hotkey, None);
    }

    /// A custom upload lands in no folder: no "uploaded to" notice, and My space is left
    /// alone. A failed one is tried again with the settings; one to Modlight at Modlight.
    #[test]
    fn a_custom_upload_is_not_news_for_my_space() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(uploader());
        config.set_used(modlight_core::custom_uploader::UploaderKind::File, true);
        let task = modlight_core::tasks::worker::WorkerTask::data_upload(
            DataType::File,
            b"x".to_vec(),
            "a.bin",
            state.default_task_settings(),
        );
        task.with(|s| {
            s.status = TaskStatus::Completed;
            s.info.result.url = "https://host.example/a".into();
            s.info.modlight_folder_id = Some("folder-1".into());
        });
        // Stopped before it started: where it goes was not decided, and a retry follows the
        // settings.
        let waiting = state.upload_tab.row_from_task(1, &task.snapshot());
        assert!(!waiting.to_modlight);
        task.with(|s| s.info.settings.modlight_only = true);
        let meant = state.upload_tab.row_from_task(1, &task.snapshot());
        assert!(meant.to_modlight, "unless it was for Modlight");
        task.with(|s| {
            s.info.settings.modlight_only = false;
            s.info.task_start_time = Some(chrono::Utc::now());
        });
        let to_modlight = state.upload_tab.row_from_task(1, &task.snapshot());
        assert!(to_modlight.to_modlight);
        assert_eq!(to_modlight.destination, "Modlight");
        task.with(|s| s.info.custom_uploaders = Some(Arc::new(config)));
        let row = state.upload_tab.row_from_task(2, &task.snapshot());
        assert!(!row.to_modlight);
        assert_eq!(row.destination, "Host");
        state.toasts.clear();
        state.report_finished(&task.snapshot());
        assert_eq!(state.toasts.len(), 1);
        assert_eq!(state.toasts[0].title, t(s::MainWindow_ToastUploaded));
    }

    /// The folder a file was meant for had been deleted on the website, and the server put it
    /// in none: the notice said "Uploaded to Trip", and the tile of what is gone counted it.
    #[test]
    fn a_file_is_not_said_to_be_in_a_folder_that_is_gone() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.space.has_account = true;
        let folders = json!({
            "rootValue": "root",
            "unfiled": {"fileCount": 1, "size": 100},
            "folders": [{"id": "trip", "name": "Trip", "fileCount": 3, "size": 300}]
        });
        state
            .space
            .apply_folders(serde_json::from_value(folders).unwrap());
        let settings = state.default_task_settings();
        let mut sent = |asked: &str, landed: Option<&str>| {
            let task = modlight_core::tasks::worker::WorkerTask::data_upload(
                DataType::File,
                b"x".to_vec(),
                "a.bin",
                settings.clone(),
            );
            task.with(|s| {
                s.status = TaskStatus::Completed;
                s.info.result.url = "https://host.example/a".into();
                s.info.modlight_folder_id = Some(asked.into());
                s.info.modlight_landed_folder_id = landed.map(str::to_string);
            });
            state.toasts.clear();
            state.report_finished(&task.snapshot());
            let counts = |id: &str| state.space.find(id).unwrap().file_count;
            (
                state.toasts[0].title.clone(),
                counts("trip"),
                counts("root"),
            )
        };
        let plain = t(s::MainWindow_ToastUploaded).to_string();
        assert_eq!(sent("trip", None), (plain, 3, 1));
        let to_trip = format(t(s::MainWindow_ToastUploadedTo), &[Arg::from("Trip")]);
        assert_eq!(sent("trip", Some("trip")), (to_trip, 4, 1));
        // In none, as it was meant to be.
        assert_eq!(sent("root", None).2, 2);
    }

    /// A hotkey's watched folder that names its own Modlight folder is for Modlight, whatever
    /// the custom uploaders say: it runs unattended.
    #[test]
    fn a_watched_folder_with_its_own_modlight_folder_is_for_modlight() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let mut own = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        own.task["WatchFolderEnabled"] = json!(true);
        own.task["WatchFolderList"] = json!([{"FolderPath": "/watched/own"}]);
        own.task["UseDefaultUploadSettings"] = json!(false);
        own.task["UploadSettings"] = json!({"ModlightFolderId": "folder-1"});
        let mut plain = HotkeySettings::new(HotkeyType::ClipboardUpload, 0);
        plain.task["WatchFolderEnabled"] = json!(true);
        plain.task["WatchFolderList"] = json!([{"FolderPath": "/watched/plain"}]);
        modlight_core::hotkeys::save(&mut state.config, &[own.clone(), plain]);
        // As the app starts.
        state.captures.hotkeys.hotkeys = modlight_core::hotkeys::load(&state.config);
        let entries = state.watch_folder_entries();
        let settings: Vec<TaskSettings> = entries
            .iter()
            .map(|(_, source)| state.watch_task_settings(source))
            .collect();
        assert!(settings[0].targets_modlight_only());
        assert!(!settings[1].targets_modlight_only());
        assert!(settings[0].hotkey.is_some(), "the hotkey these are");
        // A hotkey that is gone by now decides the same.
        state.captures.hotkeys.hotkeys.clear();
        let settings = state.watch_task_settings(&WatchSource::Hotkey(own.task));
        assert!(settings.hotkey.is_none() && settings.targets_modlight_only());
    }

    /// A folder that stays watched keeps its watch when something else changes, and takes
    /// the settings its hotkey has now; one that is gone is let go.
    #[test]
    fn a_change_elsewhere_leaves_a_watched_folder_alone() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let entry = |dir: &tempfile::TempDir, pattern: &str| {
            let folder = modlight_core::watch::WatchFolderSettings {
                folder_path: Some(dir.path().to_string_lossy().into_owned()),
                ..Default::default()
            };
            (folder, WatchSource::Hotkey(json!({"Pattern": pattern})))
        };
        state.uploads.watch(vec![entry(&a, "old")]);
        watches_started(&mut state);
        let first = state.watched_ids();
        assert_eq!(first.len(), 1);
        state.uploads.watch(vec![entry(&b, "b"), entry(&a, "new")]);
        watches_started(&mut state);
        let ids = state.watched_ids();
        assert_eq!(ids[1], first[0], "watched all over again");
        assert_ne!(ids[0], first[0]);
        assert_eq!(
            state.uploads.watched[1].source,
            WatchSource::Hotkey(json!({"Pattern": "new"}))
        );
        state.uploads.watch(vec![entry(&b, "b")]);
        assert_eq!(state.watched_ids(), [ids[0]]);

        // A folder on a drive that is not there is watched once it is.
        let later = a.path().join("drive");
        let folder = modlight_core::watch::WatchFolderSettings {
            folder_path: Some(later.to_string_lossy().into_owned()),
            ..Default::default()
        };
        state
            .uploads
            .watch(vec![entry(&b, "b"), (folder, WatchSource::Defaults)]);
        watches_started(&mut state);
        assert_eq!(state.watched_ids(), [ids[0]]);
        std::fs::create_dir(&later).unwrap();
        let changed = &state.uploads.watch_changed;
        changed.store(true, std::sync::atomic::Ordering::SeqCst);
        state.pump_watch_folders();
        watches_started(&mut state);
        assert_eq!(state.watched_ids().len(), 2);
        assert_eq!(state.watched_ids()[0], ids[0]);
    }

    /// Frames until every watch has started, or is known to have nothing to watch.
    fn watches_started(state: &mut AppState) {
        let from = std::time::Instant::now();
        while state.uploads.watched.iter().any(|w| w.watcher.is_none()) {
            // The system takes its time for it on a busy computer.
            assert!(from.elapsed() < std::time::Duration::from_secs(90));
            std::thread::sleep(std::time::Duration::from_millis(5));
            state.pump_watch_folders();
        }
    }

    /// The quit waits for a watched file on its way to the screenshots folder, which gets
    /// there while a frame is being drawn: the app closed at the end of that frame, and the
    /// file was neither in its folder any more nor uploaded.
    #[test]
    fn a_file_that_was_moved_as_the_app_quits_is_taken() {
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let folder = tempfile::tempdir().unwrap();
        state.uploads.now_moving(1);
        assert!(!state.quit_step(true, &ctx));
        let moved = (folder.path().join("film.mov"), TaskSettings::default());
        state.uploads.moved_channel.0.send(moved).unwrap();
        state.uploads.now_moving(0);
        assert!(state.quit_step(false, &ctx));
        let left = state.uploads.moved_channel.1.try_recv();
        assert!(left.is_err(), "nobody took it");
    }

    /// A watched folder on a server that does not answer: whoever asks for it waits for as
    /// long as the system does, so the thread that draws never asks. It did for every folder
    /// at each change of a hotkey or the settings, and when one of them was lost. What the
    /// keeper found on its thread is what counts.
    #[test]
    fn the_windows_never_wait_for_a_watched_folder() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let folder = tempfile::tempdir().unwrap();
        let share = folder.path().join("share");
        std::fs::create_dir(&share).unwrap();
        let settings = modlight_core::watch::WatchFolderSettings {
            folder_path: Some(share.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let entries = vec![(settings, WatchSource::Defaults)];
        state.uploads.watch(entries.clone());
        assert!(state.uploads.watched[0].watcher.is_none(), "started here");
        watches_started(&mut state);
        let id = state.watched_ids();
        std::fs::remove_dir(&share).unwrap();
        // It is gone, and nobody has noticed yet: a change of the settings does not either.
        state.uploads.watch(entries);
        assert_eq!(state.watched_ids(), id, "the folder was asked for");
        assert!(state.uploads.watched[0].watcher.is_some());

        // The keeper looks, and the next frame starts it again: it is one that is missing.
        let watcher = state.uploads.watched[0].watcher.as_ref().unwrap();
        assert!(watcher.state().is_lost());
        let changed = &state.uploads.watch_changed;
        changed.store(true, std::sync::atomic::Ordering::SeqCst);
        state.pump_watch_folders();
        assert_ne!(state.watched_ids(), id);
        watches_started(&mut state);
        assert!(state.watched_ids().is_empty());
        assert_eq!(state.uploads.watch_missing, [share]);
    }

    /// A watched file goes to the screenshots folder without costing a file that is there,
    /// away from the thread that draws, and in the order the files came.
    #[test]
    fn watched_files_are_moved_and_replace_nothing() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(to.path().join("a.png"), "there").unwrap();
        for name in ["a.png", "b.png"] {
            std::fs::write(from.path().join(name), "new").unwrap();
            state.uploads.move_watched(WatchedMove {
                path: from.path().join(name),
                target: to.path().join(name),
                settings: TaskSettings::default(),
            });
        }
        // One that is gone by now is still handed on, and fails where the person sees it.
        state.uploads.move_watched(WatchedMove {
            path: from.path().join("gone.png"),
            target: to.path().join("gone.png"),
            settings: TaskSettings::default(),
        });
        let wait = std::time::Duration::from_secs(20);
        let next = || state.uploads.moved_channel.1.recv_timeout(wait).unwrap().0;
        let first = next();
        assert_ne!(first, to.path().join("a.png"));
        assert_eq!(first.parent(), Some(to.path()));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "new");
        assert_eq!(next(), to.path().join("b.png"));
        assert_eq!(next(), from.path().join("gone.png"));
        let there = std::fs::read_to_string(to.path().join("a.png")).unwrap();
        assert_eq!(there, "there");
        assert_eq!(std::fs::read_dir(from.path()).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 3);
    }

    /// Cmd+V on My space is for it, through the viewer and without; the tile and the menus
    /// elsewhere go where the settings say.
    #[test]
    fn a_paste_on_my_space_is_for_modlight() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.qa_clipboard = Some(ClipboardContent::Text("some text".into()));
        state.paste_to_my_space();
        let (_, settings) = state.uploads.windows.clipboard_upload.take().unwrap();
        assert!(settings.targets_modlight_only());
        state.clipboard_upload_main_window();
        let (_, settings) = state.uploads.windows.clipboard_upload.take().unwrap();
        assert!(!settings.targets_modlight_only());
        state.config.set("ShowClipboardContentViewer", json!(false));
        state.sync_upload_settings();
        state.paste_to_my_space();
        let task = state.uploads.tasks.tasks.last().unwrap();
        assert!(task.info().settings.modlight_only);
        // The key on My space is that command.
        let source = include_str!("app.rs");
        assert!(source.contains("state.push(crate::commands::Command::PasteToMySpace)"));
        assert!(!source.contains("Command::ClipboardUpload"));
    }

    /// The tag was changed on the website while an upload waited for the network. The app
    /// learnt the new one, took the upload for another account's and kept it for ever:
    /// nobody can sign in under the old tag any more.
    #[test]
    fn what_waits_goes_with_the_account_to_its_new_tag() {
        use modlight_core::account::{AccountStore, StoredAccount};
        use modlight_core::upload::queue::TakeOver;
        let profile = tempfile::tempdir().unwrap();
        let env = crate::state::Env {
            profile: profile.path().to_path_buf(),
            ..crate::qa::state(&crate::qa::Look::default(), true).env
        };
        let account = AccountStore::in_memory(
            StoredAccount {
                host: "https://files.example.com".into(),
                tag: "alex".into(),
                ..StoredAccount::default()
            },
            "stand-in-token",
        );
        let config = modlight_core::config::AppConfig::in_memory();
        let mut state = crate::state::AppState::new(env, config, account);
        state.sync_account_slot();
        let waiting = |account: Option<QueueAccount>| TakeOver {
            file_name: "a.txt".into(),
            data: Some(b"some text".to_vec()),
            account,
            ..TakeOver::default()
        };
        assert!(state.uploads.queue.try_take_over(waiting(None)));
        let sam = QueueAccount {
            host: "https://files.example.com".into(),
            token: "another".into(),
            tag: "sam".into(),
            display_name: "Sam".into(),
        };
        assert!(state.uploads.queue.try_take_over(waiting(Some(sam))));

        let credential = state.credential().unwrap();
        let info = modlight_api::AccountInfo {
            tag: Some("alexandra".into()),
            ..Default::default()
        };
        state.note_account(&credential, &info);
        state.sync_account_slot();
        let tags = |state: &crate::state::AppState| -> Vec<String> {
            let items = state.uploads.queue.snapshot();
            items.into_iter().map(|item| item.account_tag).collect()
        };
        assert_eq!(tags(&state), ["alexandra", "sam"]);
    }

    /// A token was revoked while an upload waited, and its row said "The server did not
    /// accept this account. Sign in again". One did, and the row stayed as it was, saying
    /// the same.
    #[test]
    fn signing_in_again_sets_free_what_the_old_token_stopped() {
        use modlight_core::account::{AccountStore, StoredAccount};
        use modlight_core::upload::item::{QueueReason, QueueState};
        use modlight_core::upload::queue::TakeOver;
        use std::io::{Read, Write};
        // A server that accepts nobody.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let _ = stream.read(&mut [0u8; 4096]);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let profile = tempfile::tempdir().unwrap();
        let env = crate::state::Env {
            profile: profile.path().to_path_buf(),
            ..crate::qa::state(&crate::qa::Look::default(), true).env
        };
        let account = |tag: &str, token: &str| {
            let stored = StoredAccount {
                host: host.clone(),
                tag: tag.into(),
                ..StoredAccount::default()
            };
            AccountStore::in_memory(stored, token)
        };
        let config = modlight_core::config::AppConfig::in_memory();
        let mut state = crate::state::AppState::new(env, config, account("alex", "revoked"));
        state.mode = crate::app::Mode::Shot;
        state.sync_account_slot();
        let queue = state.uploads.queue.clone();
        assert!(queue.try_take_over(TakeOver {
            file_name: "a.txt".into(),
            data: Some(b"some text".to_vec()),
            ..TakeOver::default()
        }));
        let item = || queue.snapshot().remove(0);
        queue.send_now(&item().id);
        state.rt.handle().block_on(queue.pump());
        assert_eq!(item().state, QueueState::Blocked);
        assert_eq!(item().reason, QueueReason::TokenRejected);

        // Somebody else's sign-in is not the one it waits for.
        let ctx = egui::Context::default();
        state.account = account("sam", "another");
        state.signed_in(&ctx);
        assert_eq!(item().state, QueueState::Blocked);
        state.account = account("alex", "fresh");
        state.signed_in(&ctx);
        assert_eq!(item().state, QueueState::Waiting);
        assert_eq!(item().reason, QueueReason::None);
    }
}
