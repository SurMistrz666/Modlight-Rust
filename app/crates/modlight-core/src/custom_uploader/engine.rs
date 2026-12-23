//! One run of an uploader: the request built, sent once, and its answer read
//! (`Custom*Uploader.UploadCoreAsync`, `TryParseResponse`, `Uploader.ProcessError`).
//!
//! Nothing is ever sent twice from here; [`Report::retry_safe`] says whether the caller
//! may try again (nothing can have arrived, and nobody was asked anything).
//!
//! Errors keep the app's shape: a sentence a person can act on first (the host's own words
//! when the uploader says where to find them), then the dump ShareX writes. The dump shows
//! the request's origin only, the beginning of the answer, and no secret of the request.
//!
//! One difference from ShareX: line breaks around a link are taken off. Hosts that answer
//! with a plain link end it with one, and ShareX copies it along.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::address;
use super::http::{self, Limits, RedirectRefusal, SendError};
use super::item::{CustomUploaderItem, UploaderKind};
use super::limits::{
    MAX_CHOICES, MAX_OUTPUTS, MAX_QUESTIONS, MAX_RESPONSE_BYTES, MAX_SHOWN_BYTES, MAX_TITLE_CHARS,
};
use super::redact::{self, Secrets};
use super::request::{self, Payload, SentRequest};
use super::syntax::{EvalError, Evaluator, PromptError, Prompter};
use crate::l10n::{Arg, format, port, t, uploaders};
use crate::messages;
use crate::tasks::info::{ResponseInfo, UploadResult, UploaderErrors};

/// How a run ended.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// What was sent, secrets masked; `None` when nothing could be built.
    pub sent: Option<SentRequest>,
    /// The links and the errors. `response_info` is there for a refusal too.
    pub result: UploadResult,
    /// The person stopped it, or closed a question it asked.
    pub stopped: bool,
    /// Nothing reached the host, and nobody was asked anything.
    pub retry_safe: bool,
}

impl Report {
    fn failed(title: &str, error: &str) -> Report {
        let mut report = Report::default();
        report.result.errors = errors_called(title);
        report.result.errors.add(error);
        report
    }

    fn stopped() -> Report {
        Report {
            stopped: true,
            ..Report::default()
        }
    }
}

/// The errors of an uploader, under its name.
fn errors_called(name: &str) -> UploaderErrors {
    UploaderErrors {
        default_title: format(t(crate::l10n::s::WorkerTask_ErrorTitle), &[Arg::from(name)]),
        ..UploaderErrors::default()
    }
}

/// Run `item` for `payload`. `progress` is told (bytes of the file sent, its length).
pub async fn run(
    item: Arc<CustomUploaderItem>,
    kind: UploaderKind,
    payload: Payload,
    prompter: Box<dyn Prompter>,
    limits: Limits,
    progress: impl FnMut(u64, u64) + Send,
    cancel: &CancellationToken,
) -> Report {
    let name = item.display_name();
    let prompter: Box<dyn Prompter> = Box::new(Limited {
        prompter,
        cancel: cancel.clone(),
        questions: 0,
        outputs: 0,
    });
    // Evaluating may ask the person and wait, and a regular expression takes its time.
    let building = {
        let item = Arc::clone(&item);
        let payload = payload.clone();
        let mut prompter = prompter;
        on_a_thread(move || {
            let built = request::build(&item, kind, &payload, prompter.as_mut());
            (built, prompter)
        })
    };
    let building = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Report::stopped(),
        built = building => built,
    };
    let Some((built, prompter)) = building else {
        return Report::failed(&name, t(port::CustomUploaderInternal));
    };
    if cancel.is_cancelled() {
        return Report::stopped();
    }
    let request = match built {
        Ok(request) => request,
        Err(EvalError::Cancelled) => return Report::stopped(),
        Err(error) => return Report::failed(&name, &error.to_string()),
    };
    let sent = request.shown();
    let host = address::label(&request.url);
    log::info!(
        "Modlight: custom uploader: {} {}",
        request.method.name(),
        redact::redacted_url(request.url.as_str())
    );

    let mut errors = errors_called(&name);
    let mut result = UploadResult::default();
    if let Payload::Url(url) = &payload {
        result.url = url.clone();
    }
    let response = match http::send(&request, limits, progress, cancel).await {
        Ok(response) => response,
        Err(SendError::Cancelled) => {
            return Report {
                sent: Some(sent),
                ..Report::stopped()
            };
        }
        Err(error) => {
            let sentence = send_error(&error, &host);
            errors.add(&request.secrets.scrub(&sentence));
            result.errors = errors;
            return Report {
                sent: Some(sent),
                result,
                stopped: false,
                retry_safe: matches!(error, SendError::NotConnected(_)) && !request.asked,
            };
        }
    };
    log::info!(
        "Modlight: custom uploader: {host} answered {}",
        response.status
    );

    let success = is_success(&response);
    if success {
        result.set_success(true);
        result.response = response.body.clone();
    } else {
        errors.add(&format(
            t(port::CustomUploaderRefused),
            &[
                Arg::from(host.as_str()),
                Arg::from(i64::from(response.status)),
                Arg::from(response.status_text.as_str()),
            ],
        ));
        errors.add(&refusal_dump(
            &response,
            request.url.as_str(),
            &request.secrets,
        ));
    }
    result.response_info = Some(response);

    let file_name = match payload {
        Payload::Data { file_name, .. } => file_name,
        Payload::Url(_) => String::new(),
    };
    let secrets = request.secrets.clone();
    let reading = on_a_thread(move || {
        let mut prompter = prompter;
        let cancelled = !try_parse_response(
            &item,
            kind,
            &file_name,
            &host,
            &mut result,
            &mut errors,
            &secrets,
            prompter.as_mut(),
        );
        result.errors = errors;
        (result, cancelled)
    });
    let read = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Report {
                sent: Some(sent),
                ..Report::stopped()
            };
        }
        read = reading => read,
    };
    match read {
        Some((result, stopped)) => Report {
            sent: Some(sent),
            result,
            stopped,
            retry_safe: false,
        },
        None => Report {
            sent: Some(sent),
            ..Report::failed(&name, t(port::CustomUploaderInternal))
        },
    }
}

/// Run `work` on a thread of its own, not on the runtime's blocking pool: it may wait for
/// a person, and the runtime waits for its pool when the app quits. `None` when the thread
/// could not be started or panicked (the debug log has it).
async fn on_a_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let started = std::thread::Builder::new()
        .name("custom-uploader".into())
        .spawn(move || {
            let _ = send.send(work());
        });
    if let Err(error) = started {
        log::error!("Modlight: a custom uploader could not run: {error}");
        return None;
    }
    receive.await.ok()
}

/// What one run may ask and show, and that it ends when it is stopped.
struct Limited {
    prompter: Box<dyn Prompter>,
    cancel: CancellationToken,
    questions: usize,
    outputs: usize,
}

impl Limited {
    fn question(&mut self) -> Result<(), PromptError> {
        self.questions += 1;
        if self.questions > MAX_QUESTIONS {
            return Err(PromptError::TooMany);
        }
        Ok(())
    }
}

/// The beginning of a text a window shows.
pub fn begin(text: &str, bytes: usize) -> &str {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A title: one line, not longer than a line.
fn title_of(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TITLE_CHARS)
        .collect()
}

impl Prompter for Limited {
    fn input(&mut self, title: &str, default: &str) -> Result<String, PromptError> {
        self.question()?;
        self.prompter
            .input(&title_of(title), begin(default, MAX_SHOWN_BYTES))
    }

    fn select(&mut self, values: &[String]) -> Result<String, PromptError> {
        self.question()?;
        if values.len() > MAX_CHOICES {
            return Err(PromptError::TooMany);
        }
        self.prompter.select(values)
    }

    fn output(&mut self, title: &str, text: &str) {
        self.outputs += 1;
        if self.outputs <= MAX_OUTPUTS {
            self.prompter
                .output(&title_of(title), begin(text, MAX_SHOWN_BYTES));
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled() || self.prompter.cancelled()
    }
}

fn is_success(response: &ResponseInfo) -> bool {
    (200..300).contains(&response.status)
}

/// `TryParseResponse`: the links, or the host's own words, from `result.response_info`.
/// `false` when the person closed a question. `host`: where the request went.
#[allow(clippy::too_many_arguments)]
pub fn try_parse_response(
    item: &CustomUploaderItem,
    kind: UploaderKind,
    file_name: &str,
    host: &str,
    result: &mut UploadResult,
    errors: &mut UploaderErrors,
    secrets: &Secrets,
    prompter: &mut dyn Prompter,
) -> bool {
    let error = match parse_response(item, kind, file_name, result, errors, secrets, prompter) {
        Ok(()) => return true,
        Err(EvalError::Cancelled) => return false,
        Err(error) => error,
    };
    let key = match error {
        EvalError::InvalidJson(_) => port::CustomUploaderInvalidJson,
        _ => port::CustomUploaderUnableToParse,
    };
    let said = format(t(key), &[Arg::from(host)]);
    // A page or a plain text where JSON was expected: where exactly a reader of JSON gave
    // up on it helps nobody.
    let meant = result.response_info.as_ref().is_some_and(|info| {
        let body = info.body.trim_start_matches('\u{feff}').trim_start();
        body.starts_with(['{', '['])
    });
    let text = if matches!(error, EvalError::InvalidJson(_)) && !meant {
        said
    } else {
        format!("{said}\n\n{error}")
    };
    errors.add_first(&secrets.scrub(&text));
    true
}

/// `ParseResponse`.
fn parse_response(
    item: &CustomUploaderItem,
    kind: UploaderKind,
    file_name: &str,
    result: &mut UploadResult,
    errors: &mut UploaderErrors,
    secrets: &Secrets,
    prompter: &mut dyn Prompter,
) -> Result<(), EvalError> {
    let Some(response) = result.response_info.clone() else {
        return Ok(());
    };
    let mut evaluator = Evaluator::new(file_name, prompter);
    evaluator.response = Some(&response);
    evaluator.url_encode = true;
    let parsed = parse_fields(item, kind, &response, result, &mut evaluator);
    // What was typed while the answer was read is as private as what was sent.
    let mut secrets = secrets.clone();
    for answer in &evaluator.answers {
        secrets.add_answer(answer);
    }
    match parsed {
        Ok(Some(message)) => {
            if !message.trim().is_empty() {
                errors.add_first(&shortened(&secrets.scrub(message.trim())));
            }
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(EvalError::Message(text)) => Err(EvalError::Message(secrets.scrub(&text))),
        Err(EvalError::InvalidJson(text)) => Err(EvalError::InvalidJson(secrets.scrub(&text))),
        Err(EvalError::Cancelled) => Err(EvalError::Cancelled),
    }
}

/// The fields of the answer: the links into `result`, or the host's own words.
fn parse_fields(
    item: &CustomUploaderItem,
    kind: UploaderKind,
    response: &ResponseInfo,
    result: &mut UploadResult,
    evaluator: &mut Evaluator<'_>,
) -> Result<Option<String>, EvalError> {
    if is_success(response) {
        let url = if item.url.is_empty() {
            response.body.clone()
        } else {
            let url = evaluator.parse(&item.url)?;
            // Shown in a window instead of answered. Not upstream, which looks for an earlier
            // name of the function only: an upload that went well was an error.
            let url_field = item.url.to_ascii_lowercase();
            if url.is_empty()
                && ["{output:", "{outputbox:"]
                    .iter()
                    .any(|f| url_field.contains(f))
            {
                result.is_url_expected = false;
            }
            url
        };
        let url = link(&url);
        if kind == UploaderKind::UrlShortener {
            result.shortened_url = url;
        } else {
            result.url = url;
        }
        result.thumbnail_url = link(&evaluator.parse(&item.thumbnail_url)?);
        result.deletion_url = link(&evaluator.parse(&item.deletion_url)?);
    } else if !item.error_message.is_empty() {
        return Ok(Some(evaluator.parse(&item.error_message)?));
    }
    Ok(None)
}

/// A link without the line breaks around it.
fn link(text: &str) -> String {
    text.trim_matches(['\r', '\n']).to_string()
}

fn send_error(error: &SendError, host: &str) -> String {
    let with = |key, detail: &str| format(t(key), &[Arg::from(host), Arg::from(detail)]);
    match error {
        SendError::NotConnected(detail) => {
            with(port::CustomUploaderUnreachable, &messages::plain(detail))
        }
        SendError::Broken { host, detail } => format(
            t(port::CustomUploaderBroken),
            &[Arg::from(host.as_str()), Arg::from(messages::plain(detail))],
        ),
        SendError::Redirect { from, to, why } => format(
            t(match why {
                RedirectRefusal::OtherHost => port::CustomUploaderRedirect,
                RedirectRefusal::Insecure => port::CustomUploaderRedirectInsecure,
                RedirectRefusal::Private => port::CustomUploaderRedirectPrivate,
            }),
            &[Arg::from(from.as_str()), Arg::from(to.as_str())],
        ),
        SendError::TimedOut => format(t(port::CustomUploaderTimedOut), &[Arg::from(host)]),
        SendError::TooLarge => format(
            t(port::CustomUploaderAnswerTooLarge),
            &[
                Arg::from(host),
                Arg::from((MAX_RESPONSE_BYTES / (1024 * 1024)) as i64),
            ],
        ),
        SendError::Source(detail) => format(
            t(port::CustomUploaderSourceFailed),
            &[Arg::from(detail.as_str())],
        ),
        SendError::Cancelled => String::new(),
    }
}

/// `ProcessError`'s text for a refusal, without what may be a secret.
fn refusal_dump(response: &ResponseInfo, request_url: &str, secrets: &Secrets) -> String {
    // The answer may hand out secrets of its own (a session, a deletion key).
    let mut secrets = secrets.clone();
    if response.body.len() <= MAX_SHOWN_BYTES {
        secrets.add_answer_data(&response.body);
    }
    let mut text = format!(
        "{}\n({}) {}\n\n{}\n{}",
        t(uploaders::Uploader_Error_message),
        response.status,
        response.status_text,
        t(uploaders::Uploader_Request_URL),
        redact::redacted_url(request_url),
    );
    if !response.headers.is_empty() {
        let headers: Vec<String> = response
            .headers
            .iter()
            .map(|(name, value)| {
                if name.eq_ignore_ascii_case("set-cookie") {
                    format!("{name}: {}", redact::MASK)
                } else if name.eq_ignore_ascii_case("location") {
                    format!("{name}: {}", redact::redacted_url(value))
                } else {
                    format!("{name}: {value}")
                }
            })
            .collect();
        text.push_str(&format!(
            "\n\n{}:\n{}",
            t(uploaders::ResponseWindow_Headers),
            headers.join("\n")
        ));
    }
    // Scrubbed before it is cut: half a secret is not found.
    text.push_str(&format!(
        "\n\n{}:\n{}",
        t(uploaders::ResponseWindow_Response_text),
        shortened(&secrets.scrub(&response.body))
    ));
    secrets.scrub(&text)
}

/// The beginning of a long text: errors are shown in notices and kept in the log.
fn shortened(text: &str) -> String {
    const MOST: usize = 4000;
    match text.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::syntax::NoPrompter;
    use super::*;

    fn parsed(
        item: &CustomUploaderItem,
        kind: UploaderKind,
        status: u16,
        body: &str,
    ) -> (UploadResult, UploaderErrors) {
        let mut result = UploadResult {
            response_info: Some(ResponseInfo {
                status,
                body: body.into(),
                url: "https://h/r".into(),
                ..ResponseInfo::default()
            }),
            ..UploadResult::default()
        };
        let mut errors = UploaderErrors::default();
        assert!(try_parse_response(
            item,
            kind,
            "a b.png",
            "www.host.example",
            &mut result,
            &mut errors,
            &Secrets::default(),
            &mut NoPrompter,
        ));
        (result, errors)
    }

    fn item(url: &str) -> CustomUploaderItem {
        CustomUploaderItem {
            request_url: "https://www.host.example/up?key=secret".into(),
            url: url.into(),
            ..CustomUploaderItem::default()
        }
    }

    #[test]
    fn an_empty_url_field_is_the_whole_response() {
        let (result, errors) = parsed(&item(""), UploaderKind::File, 200, "https://h/a\r\n");
        assert_eq!(result.url, "https://h/a");
        assert!(errors.is_empty());
    }

    #[test]
    fn links_from_a_success() {
        let mut uploader = item("https://h/{json:id}/{filename}");
        uploader.thumbnail_url = "{json:t}".into();
        uploader.deletion_url = "https://h/del/{json:d}".into();
        let body = r#"{"id":"x","t":"https://h/t","d":5}"#;
        for status in [200, 201, 204, 299] {
            let (result, errors) = parsed(&uploader, UploaderKind::Image, status, body);
            assert_eq!(result.url, "https://h/x/a%20b.png");
            assert_eq!(result.thumbnail_url, "https://h/t");
            assert_eq!(result.deletion_url, "https://h/del/5");
            assert!(errors.is_empty());
        }
        let (result, _) = parsed(&uploader, UploaderKind::UrlShortener, 200, body);
        assert_eq!(result.shortened_url, "https://h/x/a%20b.png");
        assert_eq!(result.url, "");
    }

    #[test]
    fn a_refusal_reads_the_error_message_only() {
        let mut uploader = item("{json:url}");
        uploader.error_message = "{json:error.message} ({json:code})".into();
        let body = r#"{"url":"https://h/a","error":{"message":"No room"},"code":7}"#;
        let (result, errors) = parsed(&uploader, UploaderKind::File, 507, body);
        assert_eq!(result.url, "");
        assert_eq!(errors.errors[0].text, "No room (7)");
        // Without a message there is nothing to add.
        uploader.error_message = "{json:nothing}".into();
        let (_, errors) = parsed(&uploader, UploaderKind::File, 400, body);
        assert!(errors.is_empty());
        uploader.error_message.clear();
        let (_, errors) = parsed(&uploader, UploaderKind::File, 302, body);
        assert!(errors.is_empty());
    }

    #[test]
    fn an_answer_that_cannot_be_read_names_the_host() {
        let (result, errors) = parsed(&item("{json:url}"), UploaderKind::File, 200, "<html>");
        assert_eq!(result.url, "");
        let text = &errors.errors[0].text;
        assert!(
            text.contains("host.example") && !text.contains("secret"),
            "{text}"
        );
        let (_, errors) = parsed(&item("{xml://a}"), UploaderKind::File, 200, "<html>");
        assert!(errors.errors[0].text.contains("host.example"));
        let (_, invalid) = parsed(&item("{json:a}"), UploaderKind::File, 200, "x");
        let (_, unable) = parsed(&item("{json:a[}"), UploaderKind::File, 200, "{}");
        assert_ne!(
            invalid.errors[0].text.lines().next(),
            unable.errors[0].text.lines().next()
        );
        // A link that was read stays, whatever the other fields do.
        let mut uploader = item("{json:url}");
        uploader.thumbnail_url = "{nope}".into();
        let (result, errors) = parsed(
            &uploader,
            UploaderKind::File,
            200,
            r#"{"url":"https://h/a"}"#,
        );
        assert_eq!(result.url, "https://h/a");
        assert_eq!(errors.count(), 1);
    }

    /// An answer that is shown (`{outputbox:...}`) and no link from the URL field: none is
    /// expected. Only the function's earlier name, `{output:`, counted, and the upload ended
    /// as an error, "URL is empty", after its answer had been shown.
    #[test]
    fn an_answer_that_is_shown_needs_no_link() {
        for shown in [
            "}{output:x}",
            "{outputbox:x}",
            "{OutputBox:Title|{response}}",
        ] {
            let (result, _) = parsed(&item(shown), UploaderKind::File, 200, "x");
            assert_eq!(result.url, "");
            assert!(!result.is_url_expected, "{shown}");
        }
        let (result, _) = parsed(&item("a}{output:x}"), UploaderKind::File, 200, "x");
        assert!(result.is_url_expected);
        let (result, _) = parsed(&item("{json:none}"), UploaderKind::File, 200, "{}");
        assert!(result.is_url_expected);
    }

    #[test]
    fn a_long_answer_is_cut_in_errors() {
        let mut uploader = item("");
        uploader.error_message = "{response}".into();
        let (_, errors) = parsed(&uploader, UploaderKind::File, 500, &"ż".repeat(100_000));
        assert!(errors.errors[0].text.chars().count() < 5000);
    }
}
