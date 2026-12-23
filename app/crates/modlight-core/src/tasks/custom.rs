//! Custom uploaders as the tasks use them: an upload or a short link through one, the
//! questions it puts to the person, and the test run of the settings page.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::custom_uploader::engine::{self, Report};
use crate::custom_uploader::limits::MAX_CHOICE_BYTES;
use crate::custom_uploader::request::Payload;
use crate::custom_uploader::{
    CustomTarget, CustomUploaderItem, Limits, PromptError, Prompter, UploaderKind,
};
use crate::l10n::{Arg, format, port, t};
use crate::strip::{self, RewriteError};
use crate::tasks::context::TaskContext;
use crate::tasks::host::{PrivateText, TaskAnswer, TaskEffect, TaskQuestion};
use crate::tasks::info::{DataType, TaskInfo, UploadResult};
use crate::tasks::naming;
use crate::tasks::uploader::UploadOutcome;
use crate::tasks::worker::TaskData;
use crate::upload::progress::ProgressManager;

/// The kind a task's data is, when a custom uploader can take it.
pub fn kind_of(data_type: DataType) -> Option<UploaderKind> {
    match data_type {
        DataType::Image => Some(UploaderKind::Image),
        DataType::Text => Some(UploaderKind::Text),
        DataType::File => Some(UploaderKind::File),
        DataType::Url | DataType::Default => None,
    }
}

/// Asks through the task's channel, as every other question of a task, from a thread that
/// may block. Stopping the task is closing the question.
struct TaskPrompter {
    ctx: TaskContext,
    task: u64,
    cancel: CancellationToken,
    /// Whether somebody is there to answer.
    attended: bool,
    /// Whose questions these are, and where the answers go.
    uploader: String,
    host: String,
}

impl TaskPrompter {
    fn ask(&self, question: TaskQuestion) -> Result<TaskAnswer, PromptError> {
        if !self.attended {
            return Err(PromptError::Unavailable);
        }
        let answer = self.ctx.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(PromptError::Cancelled),
                // A window that went away without answering cannot be asked.
                answer = self.ctx.channel.ask(self.task, question) => {
                    answer.ok_or(PromptError::Unavailable)
                }
            }
        });
        if matches!(answer, Err(PromptError::Cancelled)) {
            // The question is dropped by now: the window looks, and lets its own go.
            self.ctx.channel.wake();
        }
        answer
    }
}

impl Prompter for TaskPrompter {
    fn input(&mut self, title: &str, default: &str) -> Result<String, PromptError> {
        let question = TaskQuestion::CustomUploaderInput {
            uploader: self.uploader.clone(),
            host: self.host.clone(),
            title: title.to_string(),
            default: PrivateText::from(default),
        };
        match self.ask(question)? {
            TaskAnswer::CustomUploaderInput(Some(text)) => Ok(text.into_string()),
            TaskAnswer::CustomUploaderInput(None) => Err(PromptError::Cancelled),
            _ => Err(PromptError::Unavailable),
        }
    }

    fn select(&mut self, values: &[String]) -> Result<String, PromptError> {
        let question = TaskQuestion::CustomUploaderSelect {
            uploader: self.uploader.clone(),
            host: self.host.clone(),
            values: values
                .iter()
                .map(|v| PrivateText::from(engine::begin(v, MAX_CHOICE_BYTES)))
                .collect(),
        };
        match self.ask(question)? {
            TaskAnswer::CustomUploaderSelect(Some(index)) => {
                values.get(index).cloned().ok_or(PromptError::Unavailable)
            }
            TaskAnswer::CustomUploaderSelect(None) => Err(PromptError::Cancelled),
            _ => Err(PromptError::Unavailable),
        }
    }

    fn output(&mut self, title: &str, text: &str) {
        // Nobody to read it: no windows pile up behind an unattended task.
        if !self.attended || self.cancel.is_cancelled() {
            return;
        }
        self.ctx
            .channel
            .effect(TaskEffect::ShowCustomUploaderOutput {
                uploader: self.uploader.clone(),
                host: self.host.clone(),
                title: title.to_string(),
                text: PrivateText::from(text),
            });
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

fn limits(ctx: &TaskContext) -> Limits {
    Limits {
        buffer: ctx.app_settings().buffer_size(),
        ..Limits::default()
    }
}

fn prompter(
    ctx: &TaskContext,
    item: &CustomUploaderItem,
    task: u64,
    attended: bool,
    cancel: &CancellationToken,
) -> Box<dyn Prompter> {
    Box::new(TaskPrompter {
        ctx: ctx.clone(),
        task,
        cancel: cancel.clone(),
        attended,
        uploader: item.display_name(),
        host: item.host(),
    })
}

/// A result with the sentence for a kind nobody chose an uploader for.
fn not_set(kind: UploaderKind) -> UploadResult {
    let mut result = UploadResult::default();
    result.errors.default_title = t(port::CustomUploaders).to_string();
    result.errors.add(kind.not_set_text());
    result
}

/// One upload through a custom uploader (`UploadData`): no account, no resumable session,
/// and nothing tried again unless nothing can have arrived.
pub async fn upload(
    ctx: &TaskContext,
    task: u64,
    info: &TaskInfo,
    target: CustomTarget,
    data: Option<TaskData>,
    cancel: CancellationToken,
    mut on_progress: Box<dyn FnMut(ProgressManager) + Send>,
) -> UploadOutcome {
    let failed = |result: UploadResult| UploadOutcome {
        result: Some(result),
        no_retry: true,
        ..UploadOutcome::default()
    };
    let item = match target {
        CustomTarget::Uploader(item) => item,
        CustomTarget::NotSet(kind) => return failed(not_set(kind)),
    };
    let (Some(kind), Some(data)) = (kind_of(info.upload_destination()), data) else {
        let mut result = UploadResult::default();
        result.errors.add(t(port::CustomUploaderNothingToSend));
        return failed(result);
    };
    let stripped = info
        .custom_uploaders
        .as_ref()
        .is_some_and(|c| c.strip_metadata);
    let data = match stripped {
        true => match without_metadata(data).await {
            Ok(data) => data,
            Err(error) => {
                let mut result = UploadResult::default();
                result.errors.add(&error);
                return failed(result);
            }
        },
        false => data,
    };
    let payload = Payload::Data {
        file_name: naming::upload_name(&info.file_name, &info.settings),
        data,
    };
    let mut measured: Option<ProgressManager> = None;
    let prompter = prompter(ctx, &item, task, !info.settings.unattended, &cancel);
    let report = engine::run(
        item,
        kind,
        payload,
        prompter,
        limits(ctx),
        |sent, total| {
            let progress = measured.get_or_insert_with(|| ProgressManager::new(total as i64, 0));
            let moved = sent as i64 - progress.position();
            if moved > 0 && progress.update_progress(moved) {
                on_progress(progress.clone());
            }
        },
        &cancel,
    )
    .await;
    outcome(report)
}

/// What is sent when pictures go without their metadata; the file on disk stays as it is.
/// A picture that cannot be cleaned is not sent: what another host has once been given
/// cannot be taken back.
async fn without_metadata(data: TaskData) -> Result<TaskData, String> {
    let cleaned = tokio::task::spawn_blocking(move || {
        let clean = strip::strip(&data)?;
        Ok(clean.map_or(data, |bytes| TaskData::Bytes(Arc::new(bytes))))
    });
    match cleaned.await {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(RewriteError::Io(error))) => Err(crate::messages::io(&error)),
        // A panic in a parser too: nothing is known of what is left in the picture.
        refused => {
            if let Ok(Err(error)) = refused {
                log::warn!("Modlight: a picture's metadata could not be removed: {error}");
            }
            Err(format(
                t(port::CustomUploaderStripMetadataFailed),
                &[
                    Arg::from(t(port::CustomUploaderStripMetadata)),
                    Arg::from(t(port::CustomUploaders)),
                ],
            ))
        }
    }
}

/// How much of an answer a finished task keeps: it stays on the list for the session.
const KEPT_ANSWER: usize = 64 * 1024;

fn outcome(report: Report) -> UploadOutcome {
    let Report {
        mut result,
        stopped,
        retry_safe,
        ..
    } = report;
    cut(&mut result.response);
    if let Some(info) = &mut result.response_info {
        cut(&mut info.body);
    }
    UploadOutcome {
        answer: result.response_info.as_ref().map(|info| info.status),
        result: (!stopped).then_some(result),
        stopped,
        no_retry: !retry_safe,
        ..UploadOutcome::default()
    }
}

fn cut(text: &mut String) {
    if text.len() > KEPT_ANSWER {
        let mut end = KEPT_ANSWER;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.shrink_to_fit();
    }
}

/// `ShortenURL` through a custom uploader: a result with the short link or the errors, and
/// whether the person stopped it.
pub async fn shorten(
    ctx: &TaskContext,
    task: u64,
    info: &TaskInfo,
    target: CustomTarget,
    url: &str,
    cancel: CancellationToken,
) -> (UploadResult, bool) {
    let item = match target {
        CustomTarget::Uploader(item) => item,
        CustomTarget::NotSet(kind) => return (not_set(kind), false),
    };
    // The dialog's options are Modlight's: a password or an end date must not be dropped
    // without a word.
    if info
        .settings
        .modlight_short_link
        .as_ref()
        .is_some_and(modlight_api::ShortLinkOptions::has_any)
    {
        let mut result = UploadResult::default();
        result.errors.add(t(port::CustomUploaderLinkOptions));
        return (result, false);
    }
    let prompter = prompter(ctx, &item, task, !info.settings.unattended, &cancel);
    let report = engine::run(
        item,
        UploaderKind::UrlShortener,
        Payload::Url(url.to_string()),
        prompter,
        limits(ctx),
        |_, _| {},
        &cancel,
    )
    .await;
    let mut result = report.result;
    if result.shortened_url.is_empty()
        && result.is_url_expected
        && result.errors.is_empty()
        && !report.stopped
    {
        result
            .errors
            .add(t(crate::l10n::s::UploadTask_ThreadDoWork_URL_is_empty_));
    }
    (result, report.stopped)
}

/// The settings page's test: `payload` through `item` as it stands in the editor. Nothing
/// is written anywhere; questions go through the channel as a task's do (`task` 0).
pub async fn test_run(
    ctx: &TaskContext,
    item: CustomUploaderItem,
    kind: UploaderKind,
    payload: Payload,
    cancel: CancellationToken,
) -> Report {
    let prompter = prompter(ctx, &item, 0, true, &cancel);
    let mut report = engine::run(
        Arc::new(item),
        kind,
        payload,
        prompter,
        limits(ctx),
        |_, _| {},
        &cancel,
    )
    .await;
    // As the upload itself would say it (`worker`, [`shorten`]).
    let result = &mut report.result;
    let link = match kind {
        UploaderKind::UrlShortener => &result.shortened_url,
        _ => &result.url,
    };
    if link.is_empty() && result.is_url_expected && result.errors.is_empty() && !report.stopped {
        result
            .errors
            .add(t(crate::l10n::s::UploadTask_ThreadDoWork_URL_is_empty_));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_uploader::CustomUploaders;
    use crate::tasks::gate;
    use crate::tasks::info::TaskJob;
    use crate::tasks::settings::{AfterUploadTasks, TaskSettings};

    fn info(job: TaskJob, data_type: DataType, config: &CustomUploaders) -> TaskInfo {
        let mut info = TaskInfo::new(TaskSettings::default());
        info.job = job;
        info.data_type = data_type;
        info.custom_uploaders = Some(Arc::new(config.clone()));
        info
    }

    fn config(kinds: &[UploaderKind]) -> CustomUploaders {
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(CustomUploaderItem {
            name: "Host".into(),
            ..CustomUploaderItem::new()
        });
        for kind in kinds {
            config.set_used(*kind, true);
        }
        config
    }

    /// `gate.rs`: no account for what goes to a custom uploader, and no offline queue.
    #[test]
    fn what_needs_no_account() {
        let files = config(&[UploaderKind::File]);
        let file = info(TaskJob::FileUpload, DataType::File, &files);
        assert!(!gate::targets_modlight(&file) && !gate::uploads_to_modlight(&file));
        let image = info(TaskJob::FileUpload, DataType::Image, &files);
        assert!(gate::targets_modlight(&image) && gate::uploads_to_modlight(&image));
        // The short link after it still comes from Modlight.
        let mut file = file;
        file.settings.after_upload_job = AfterUploadTasks::UseURLShortener;
        assert!(gate::targets_modlight(&file) && !gate::uploads_to_modlight(&file));
        let all = config(&UploaderKind::ALL);
        file.custom_uploaders = Some(Arc::new(all.clone()));
        assert!(!gate::targets_modlight(&file));
        let short = info(TaskJob::ShortenUrl, DataType::Url, &all);
        assert!(!gate::targets_modlight(&short));
        assert_eq!(short.uploader_host().as_deref(), Some("Host"));
        // None chosen: still nothing for Modlight.
        let mut none = all;
        for kind in UploaderKind::ALL {
            none.select(kind, None);
        }
        let file = info(TaskJob::FileUpload, DataType::File, &none);
        assert!(!gate::targets_modlight(&file));
        assert_eq!(
            file.uploader_host().as_deref(),
            Some(t(port::CustomUploaders))
        );
    }

    #[test]
    fn a_finished_task_keeps_the_beginning_of_an_answer() {
        let mut text = "ż".repeat(KEPT_ANSWER);
        cut(&mut text);
        assert!(text.len() <= KEPT_ANSWER && text.len() > KEPT_ANSWER - 2);
        let mut text = "short".to_string();
        cut(&mut text);
        assert_eq!(text, "short");
    }

    /// A question whose task is stopped is let go of, and then the window is woken: it
    /// closes its own.
    #[test]
    fn a_stopped_question_wakes_the_window() {
        use crate::tasks::host::{TaskChannel, TaskMessage};
        use crate::upload::queue::{AccountSlot, UploadQueue};
        use crate::upload::store::QueueStore;
        use crate::upload::transport::ApiTransport;
        use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
        use std::time::{Duration, Instant};
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let profile = tempfile::tempdir().unwrap();
        let api = modlight_api::Api::new("0.0.0").unwrap();
        let tus = modlight_api::TusClient::new("0.0.0").unwrap();
        let account = AccountSlot::default();
        let woken = Arc::new(AtomicI64::new(0));
        let count = Arc::clone(&woken);
        let (channel, receiver) = TaskChannel::new(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let ctx = TaskContext {
            api: api.clone(),
            tus: tus.clone(),
            account: account.clone(),
            queue: UploadQueue::new(
                QueueStore::new(profile.path()),
                account,
                Arc::new(ApiTransport::with_tus(api, tus)),
                Arc::new(|| true),
            ),
            channel,
            runtime: runtime.handle().clone(),
            settings: Default::default(),
            personal_folder: profile.path().to_path_buf(),
            auto_increment: Arc::new(AtomicI64::new(0)),
            strip_png_color_space: Arc::new(AtomicBool::new(false)),
            custom_uploaders: Default::default(),
        };
        let cancel = CancellationToken::new();
        let mut asking = prompter(&ctx, &CustomUploaderItem::new(), 1, true, &cancel);
        let thread = std::thread::spawn(move || asking.input("Title", ""));
        let TaskMessage::Ask { reply, .. } =
            receiver.recv_timeout(Duration::from_secs(10)).unwrap()
        else {
            panic!("a question");
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while woken.load(Ordering::SeqCst) < 1 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        cancel.cancel();
        assert_eq!(thread.join().unwrap(), Err(PromptError::Cancelled));
        assert!(reply.is_closed());
        assert_eq!(woken.load(Ordering::SeqCst), 2, "asked, and let go of");
    }
}
