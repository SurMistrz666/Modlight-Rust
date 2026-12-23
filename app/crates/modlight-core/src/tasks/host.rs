//! How a running task talks to the window: questions it waits on (the windows upstream
//! shows from a worker thread and blocks on), things it asks the platform to do, and
//! the events the task list follows.
//!
//! A task never touches the clipboard, a window or a sound itself. It sends a message
//! and, for a question, awaits the answer, exactly where upstream blocks its worker
//! thread on a dialog. The app answers from its frame loop; tests answer from a script.

use std::path::PathBuf;
use std::sync::Arc;

use modlight_api::ExistingFile;
use tokio::sync::oneshot;

use crate::tasks::info::TaskInfo;
use crate::tasks::settings::{
    ContentAlignment, NotificationActionButton, Size, TaskSettings, ToastClickAction,
};

/// `NotificationSound`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationSound {
    Capture,
    TaskCompleted,
    ActionCompleted,
    Error,
}

/// `NotificationWindowConfig`: everything the desktop notice after a task needs.
#[derive(Clone, Debug)]
pub struct NotificationConfig {
    /// Milliseconds on screen before fading.
    pub duration_ms: f64,
    pub fade_ms: f64,
    pub placement: ContentAlignment,
    pub size: Size,
    pub left_click: ToastClickAction,
    pub right_click: ToastClickAction,
    pub middle_click: ToastClickAction,
    pub button_size: i64,
    pub buttons: Vec<NotificationActionButton>,
    pub auto_hide: bool,
    pub file_path: String,
    pub image: Option<Arc<image::RgbaImage>>,
    /// The picture's scale (`TaskMetadata::scale`), for "Pin to screen".
    pub scale: Option<f64>,
    pub title: String,
    pub text: String,
    pub url: String,
    /// Not upstream: what was covered in the picture (`TaskMetadata::covered`).
    pub covered: Option<String>,
}

/// A text that may be a secret (what a custom uploader asks for or shows): its `Debug`
/// hides it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PrivateText(String);

impl PrivateText {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl From<&str> for PrivateText {
    fn from(text: &str) -> Self {
        PrivateText(text.to_string())
    }
}

impl From<String> for PrivateText {
    fn from(text: String) -> Self {
        PrivateText(text)
    }
}

impl std::fmt::Debug for PrivateText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<hidden>")
    }
}

/// A message-box icon (`MessageBoxIcon`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageIcon {
    Information,
    Warning,
    Error,
}

/// Something the platform does for a task.
#[derive(Clone, Debug)]
pub enum TaskEffect {
    CopyText(String),
    /// The picture, and how many of its pixels make a point when that is known.
    CopyImage(Arc<image::RgbaImage>, Option<f64>),
    CopyFile(PathBuf),
    ClearClipboard,
    OpenUrl(String),
    /// Reveal the file in Explorer or Finder (`FileHelpers.OpenFolderWithFile`).
    RevealFile(PathBuf),
    PlaySound {
        sound: NotificationSound,
        custom_path: Option<String>,
    },
    /// The desktop notice after a task (`NotificationWindow.Show`).
    ShowNotification(Box<NotificationConfig>),
    /// A plain desktop notice (`TaskHelpers.ShowNotificationTip`).
    ShowNotificationTip {
        text: String,
        title: String,
        duration_ms: Option<f64>,
    },
    /// The after-upload window over this task's result.
    ShowAfterUploadWindow(Box<TaskInfo>),
    MessageBox {
        text: String,
        title: String,
        icon: MessageIcon,
    },
    /// Open the sign-in window without waiting for it (`GetInvalidConfigResult`).
    ShowSignIn,
    /// `TaskHelpers.PinToScreen(image, taskSettings)`: the picture pinned to the screen
    /// with the task's own pin options (phase 5), and its scale
    /// (`TaskMetadata::scale`).
    PinToScreen(
        Arc<image::RgbaImage>,
        Option<f64>,
        Box<crate::tasks::settings::TaskSettings>,
    ),
    /// `TaskHelpers.OCRImage(image, taskSettings)` (`DoOCR`, phase 5).
    Ocr(
        Arc<image::RgbaImage>,
        Box<crate::tasks::settings::TaskSettings>,
    ),
    /// `TaskHelpers.AnalyzeImage(filePath, taskSettings)` (phase 5).
    AnalyzeImage(PathBuf, Box<crate::tasks::settings::TaskSettings>),
    /// `TaskHelpers.OpenQRCodeScanFromImageFile(filePath)` (phase 5).
    ScanQrCode(PathBuf),
    /// The same for a picture that was not saved to a file.
    ScanQrCodeIn(Arc<image::RgbaImage>),
    /// `TaskHelpers.OpenQRCode(text)`: the after-upload "Show QR code" over the link.
    ShowQrCode(String),
    /// `TaskHelpers.PrintImage(image)` (`SendImageToPrinter`, phase 5).
    PrintImage(Arc<image::RgbaImage>),
    /// Not upstream: an entry came into the history, for its windows that are open.
    HistoryGrew,
    /// The large-file warning's "don't show again".
    DisableLargeFileWarning,
    /// The name parser's counter moved (`NameParserAutoIncrementNumber`).
    SetAutoIncrement(i64),
    /// The multi-upload warning's "don't show again".
    DisableMultiUploadWarning,
    /// The folder the file picker last used (`FileUploadDefaultDirectory`).
    SetFileUploadDefaultDirectory(String),
    /// A custom uploader's `{outputbox}`: a text to read and copy, in a window of its own.
    /// The task does not wait for it. The title and the text are the uploader's: show whose
    /// they are.
    ShowCustomUploaderOutput {
        uploader: String,
        host: String,
        title: String,
        text: PrivateText,
    },
}

/// A question a task waits on.
#[derive(Clone, Debug)]
pub enum TaskQuestion {
    /// `LargeFileUploadWarningWindow`: the file is over the configured size.
    LargeFile { file_name: String, size: u64 },
    /// `SignInWindowIntegration.ShowAsync`: the upload needs an account.
    SignIn,
    /// `BeforeUploadWindow`: confirm (and possibly redirect) this upload.
    BeforeUpload(Box<TaskInfo>),
    /// Not in upstream's app (its web panel asks the same): the account has files with
    /// exactly the content of this one already. This is the oldest of them.
    AlreadyThere {
        file_name: String,
        existing: Box<ExistingFile>,
    },
    /// `FileExistWindow`: the file to write already exists.
    FileExists { path: PathBuf },
    /// `SaveImageToFileWithDialog`: where to save the picture (a save panel).
    SaveAs { folder: PathBuf, file_name: String },
    /// `AnnotateImage`: the picture through the image editor in task mode; the answer
    /// comes when its window closes.
    Annotate(Arc<image::RgbaImage>),
    /// `BeautifyImage`: the editor in task mode with its Background panel open.
    Beautify(Arc<image::RgbaImage>),
    /// `AddImageEffects` (`TaskHelpers.ApplyImageEffects`): the task's image effect
    /// preset applied, after the Image effects window when the task asks for it. The
    /// answer is `Annotated`; `None` (an effect left no picture) ends the task.
    ImageEffects(Arc<image::RgbaImage>, Box<TaskSettings>),
    /// Not upstream: the capture's text read, and what it gives away (addresses, numbers,
    /// passwords) covered. The answer is `Covered`.
    CoverPrivateData(Arc<image::RgbaImage>),
    /// A custom uploader's `{inputbox}`: one line of text. The answer is
    /// `CustomUploaderInput`; closing the window cancels the upload.
    /// `title` and `default` are the uploader's own words and can say anything: the window
    /// shows `uploader` and `host` apart from them.
    CustomUploaderInput {
        uploader: String,
        host: String,
        title: String,
        default: PrivateText,
    },
    /// A custom uploader's `{select}`: one of these. The answer is `CustomUploaderSelect`;
    /// closing the window cancels the upload.
    CustomUploaderSelect {
        uploader: String,
        host: String,
        values: Vec<PrivateText>,
    },
}

/// What becomes of a file the account has already ([`TaskQuestion::AlreadyThere`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyChoice {
    /// The link of the one that is there, as if this one had been uploaded.
    UseIt,
    UploadAgain,
    Skip,
}

/// The answer to a [`TaskQuestion`].
#[derive(Clone, Debug)]
pub enum TaskAnswer {
    LargeFile {
        should_continue: bool,
        dont_show_again: bool,
    },
    SignIn(bool),
    AlreadyThere(CopyChoice),
    BeforeUpload {
        accepted: bool,
        settings: Box<TaskSettings>,
    },
    /// The path to write to, or `None` to not write the file.
    FileExists(Option<PathBuf>),
    /// The chosen path, or `None` when the save panel was cancelled.
    SaveAs(Option<PathBuf>),
    /// The annotated picture (or the one image effects made), or `None` when the editor
    /// was closed without it.
    Annotated(Option<Arc<image::RgbaImage>>),
    /// The covered picture and what was covered in it, in words; `Ok(None)` when there was
    /// nothing. `Err`: why its text could not be read.
    Covered(Result<Option<(Arc<image::RgbaImage>, String)>, String>),
    /// The text, or `None` when the window was closed.
    CustomUploaderInput(Option<PrivateText>),
    /// Which of the values, or `None` when the window was closed.
    CustomUploaderSelect(Option<usize>),
}

/// What happened to a task (the `WorkerTask` events the task list follows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskEvent {
    StatusChanged,
    ImageReady,
    UploadStarted,
    UploadProgressChanged,
    UploadCompleted,
    /// The task ended, whatever became of it. Sent once.
    TaskCompleted,
}

/// One message from a task to the window.
pub enum TaskMessage {
    Event {
        task: u64,
        event: TaskEvent,
    },
    Ask {
        task: u64,
        question: TaskQuestion,
        reply: oneshot::Sender<TaskAnswer>,
    },
    Effect(TaskEffect),
}

impl std::fmt::Debug for TaskMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TaskMessage::Event { task, event } => write!(f, "Event({task}, {event:?})"),
            TaskMessage::Ask { task, question, .. } => write!(f, "Ask({task}, {question:?})"),
            TaskMessage::Effect(effect) => write!(f, "Effect({effect:?})"),
        }
    }
}

/// The sending half tasks hold, with the waker that gets the window to look.
#[derive(Clone)]
pub struct TaskChannel {
    sender: std::sync::mpsc::Sender<TaskMessage>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl TaskChannel {
    pub fn new(
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> (TaskChannel, std::sync::mpsc::Receiver<TaskMessage>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        (TaskChannel { sender, waker }, receiver)
    }

    pub fn send(&self, message: TaskMessage) {
        let _ = self.sender.send(message);
        (self.waker)();
    }

    /// Wake the window so it reads what arrived some other way (watch folders).
    pub fn wake(&self) {
        (self.waker)();
    }

    pub fn event(&self, task: u64, event: TaskEvent) {
        self.send(TaskMessage::Event { task, event });
    }

    pub fn effect(&self, effect: TaskEffect) {
        self.send(TaskMessage::Effect(effect));
    }

    /// Ask and wait. A window that went away without answering reads as "no".
    pub async fn ask(&self, task: u64, question: TaskQuestion) -> Option<TaskAnswer> {
        let (reply, answer) = oneshot::channel();
        self.send(TaskMessage::Ask {
            task,
            question,
            reply,
        });
        answer.await.ok()
    }
}
