//! From an uploader and what is to be sent to the request itself, for each kind as
//! `CustomImageUploader`, `CustomTextUploader`, `CustomFileUploader` and
//! `CustomURLShortener` make it.
//!
//! A file is never read into memory: the request keeps where its bytes are and the sender
//! streams them. A text is, when the uploader puts it into a field (`{input}`) or it has
//! to be converted; up to [`MAX_TEXT_BYTES`].
//!
//! Where this differs from ShareX 21, and why:
//!
//! * a `Content-Type` among the headers replaces the body's own (ShareX 21 sends both in
//!   one line, older ones replaced it too), except for `multipart/form-data`, whose own
//!   carries the boundary;
//! * a file name goes into `filename="..."` as UTF-8 (ShareX 21 writes an RFC 2047 word that
//!   most hosts do not decode), `\` and `"` behind a backslash as ShareX's `QuoteHeaderValue`
//!   does it (.NET then refuses a `"`; hosts read it), line breaks as browsers write them;
//! * `User-Agent` is `Modlight/<version>` (ShareX's is `ShareX/<version>`), unless the
//!   uploader has a `User-Agent` header of its own, which replaces it;
//! * headers of the connection itself (`Content-Length`, `Transfer-Encoding`,
//!   `Connection`, ...) and `Accept-Encoding` are left out: the sender writes them;
//! * who is named in the address (`https://user:password@host`) is dropped, as .NET does.

use std::sync::Arc;

use reqwest::header::{HeaderName, HeaderValue};

use super::address;
use super::item::{Body, CustomUploaderItem, RequestMethod, UploaderInput, UploaderKind};
use super::limits::{MAX_PAIRS, MAX_TEXT_BYTES};
use super::redact::{self, MASK, Secrets};
use super::syntax::{EvalError, Evaluator, Prompter};
use super::text;
use crate::l10n::{Arg, format, port, t};
use crate::tasks::worker::TaskData;

/// What is to be uploaded or shortened.
#[derive(Clone)]
pub enum Payload {
    /// An image, a text or a file, under the name it goes up with.
    Data { file_name: String, data: TaskData },
    /// An address to shorten.
    Url(String),
}

/// The bytes of a request's file.
#[derive(Clone)]
pub struct FilePart {
    pub data: TaskData,
    /// A byte order mark that is left out.
    pub skip: u64,
    pub length: u64,
}

/// A request's body: what stands in front of the file, the file, what stands behind.
#[derive(Clone, Default)]
pub struct RequestBody {
    pub head: Vec<u8>,
    pub file: Option<FilePart>,
    pub tail: Vec<u8>,
}

impl RequestBody {
    pub fn length(&self) -> u64 {
        self.head.len() as u64
            + self.file.as_ref().map_or(0, |file| file.length)
            + self.tail.len() as u64
    }
}

/// A request ready to be sent. `Debug` shows its host only.
#[derive(Clone)]
pub struct BuiltRequest {
    pub method: RequestMethod,
    pub url: url::Url,
    /// The uploader's own headers, validated.
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub content_type: Option<HeaderValue>,
    /// `None` sends no body at all.
    pub body: Option<RequestBody>,
    pub secrets: Secrets,
    /// Whether a question was put to the person while building it.
    pub asked: bool,
    /// The fields of the body, for the test panel (masked).
    shown_body: Vec<(String, String)>,
}

impl std::fmt::Debug for BuiltRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltRequest")
            .field("method", &self.method)
            .field("host", &self.url.host_str())
            .finish_non_exhaustive()
    }
}

/// A request as it is shown to the person: secrets masked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// What the body holds: form fields, the file, the text.
    pub body: Vec<(String, String)>,
}

impl BuiltRequest {
    /// The request with its secrets masked.
    pub fn shown(&self) -> SentRequest {
        let mut headers: Vec<(String, String)> = self
            .headers
            .iter()
            .map(|(name, value)| {
                let value = if redact::is_secret_header(name.as_str()) {
                    MASK.to_string()
                } else {
                    String::from_utf8_lossy(value.as_bytes()).into_owned()
                };
                (name.as_str().to_string(), value)
            })
            .collect();
        if let Some(content_type) = &self.content_type {
            headers.push((
                "content-type".into(),
                String::from_utf8_lossy(content_type.as_bytes()).into_owned(),
            ));
        }
        SentRequest {
            method: self.method.name().to_string(),
            url: self
                .secrets
                .scrub_secrets(&redact::masked_url(self.url.as_str())),
            headers,
            body: self.shown_body.clone(),
        }
    }
}

/// Headers the connection writes itself.
const CONNECTION_HEADERS: [&str; 11] = [
    "accept-encoding",
    "connection",
    "content-length",
    "expect",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "http2-settings",
];

/// Build the request `item` makes of `payload`. May ask the person (`prompter`), so it runs
/// on a thread that may block.
pub fn build(
    item: &CustomUploaderItem,
    kind: UploaderKind,
    payload: &Payload,
    prompter: &mut dyn Prompter,
) -> Result<BuiltRequest, EvalError> {
    if !kind.takes(item.body) {
        return Err(EvalError::Message(item.unsupported_body()));
    }
    for list in [&item.parameters, &item.headers, &item.arguments] {
        if list.len() > MAX_PAIRS {
            return Err(EvalError::Message(format(
                t(port::CustomUploaderTooManyFields),
                &[Arg::from(MAX_PAIRS as i64)],
            )));
        }
    }
    let (input, file) = prepare(item, kind, payload)?;
    let mut evaluator = Evaluator::new(&input.file_name, prompter);
    evaluator.input = Some(&input.input);

    let address = item.build_request_url(&mut evaluator)?;
    let url = address::checked(&address)
        .ok_or_else(|| EvalError::Message(t(port::CustomUploaderInvalidAddress).to_string()))?;
    let mut secrets = Secrets::default();
    let mut shown_body: Vec<(String, String)> = Vec::new();
    let shown = |list: &[(String, String)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| {
                let value = if redact::is_secret_pair(name, value) {
                    MASK.to_string()
                } else {
                    preview(value)
                };
                (name.clone(), value)
            })
            .collect()
    };

    let mut content_type = item.body.content_type().map(str::to_string);
    let body = match item.body {
        Body::None => None,
        Body::MultipartFormData => {
            // An image and a file always have a file part; a text has one when the
            // uploader names its field; an address never.
            let file_part = match (kind, &file) {
                (UploaderKind::Text, Some(file)) if !item.file_form_name.is_empty() => Some(file),
                (UploaderKind::Text | UploaderKind::UrlShortener, _) => None,
                (_, file) => file.as_ref(),
            };
            let form_name = match file_part {
                Some(_) => Some(item.required_file_form_name()?),
                None if matches!(kind, UploaderKind::Image | UploaderKind::File) => {
                    Some(item.required_file_form_name()?)
                }
                None => None,
            };
            let arguments = item.build_pairs(&item.arguments, &mut evaluator)?;
            for (name, value) in &arguments {
                secrets.add_field(name, value);
            }
            shown_body = shown(&arguments);
            if let (Some(name), Some(file)) = (form_name, file_part) {
                shown_body.push((name.to_string(), shown_file(&input.file_name, file.length)));
            }
            let boundary = format!("{}{}", "-".repeat(20), crate::dotnet::new_guid_n());
            content_type = Some(format!("multipart/form-data; boundary={boundary}"));
            Some(multipart(
                &boundary,
                &arguments,
                form_name.zip(file_part.cloned()),
                &input.file_name,
            ))
        }
        Body::FormURLEncoded => {
            let arguments = item.build_pairs(&item.arguments, &mut evaluator)?;
            for (name, value) in &arguments {
                secrets.add_field(name, value);
            }
            shown_body = shown(&arguments);
            Some(RequestBody {
                head: text::create_query(&arguments).into_bytes(),
                ..RequestBody::default()
            })
        }
        Body::JSON | Body::XML => {
            // As often as the text is mentioned, before it is written out.
            let mentions = item.data.to_ascii_lowercase().matches("{input}").count();
            let encoded = if mentions > 0 {
                item.encoded_length(&input.input)
            } else {
                0
            };
            evaluator.spend(mentions.saturating_mul(encoded))?;
            let data = item.build_data(&input)?;
            evaluator.spend(data.len())?;
            // The template, so that a person's own text is not taken for a secret.
            secrets.add_data(&item.data);
            shown_body.push((String::new(), preview(&secrets.scrub_secrets(&data))));
            Some(RequestBody {
                head: data.into_bytes(),
                ..RequestBody::default()
            })
        }
        Body::Binary => {
            let Some(file) = file else {
                return Err(EvalError::Message(item.unsupported_body()));
            };
            content_type =
                Some(modlight_api::mime_type_from_file_name(&input.file_name).to_string());
            shown_body.push((String::new(), shown_file(&input.file_name, file.length)));
            Some(RequestBody {
                file: Some(file),
                ..RequestBody::default()
            })
        }
    };

    let headers = item.build_pairs(&item.headers, &mut evaluator)?;
    let asked = evaluator.asked;
    for answer in &evaluator.answers {
        secrets.add_answer(answer);
    }
    for (name, value) in &headers {
        secrets.add_header(name, value);
    }
    secrets.add_url(&url);
    for (name, value) in url.query_pairs() {
        secrets.add_field(&name, &value);
    }
    secrets.remove(&input.file_name);
    secrets.remove(&input.input);

    let mut request = BuiltRequest {
        method: item.request_method,
        url,
        headers: Vec::new(),
        content_type: None,
        body,
        secrets,
        asked,
        shown_body,
    };
    for (name, value) in &headers {
        // One without a name is passed over, as in the original.
        if name.is_empty() {
            continue;
        }
        // One that is no header's name is left out, as `TryAddWithoutValidation` leaves it
        // out (the import says so).
        let Ok(name) = HeaderName::from_bytes(name.trim().as_bytes()) else {
            log::warn!("Modlight: a custom uploader's header has an invalid name; left out.");
            continue;
        };
        let value = checked_header_value(&name, value)?;
        if CONNECTION_HEADERS.contains(&name.as_str()) {
            log::info!("Modlight: a custom uploader's {name} header is left out.");
            continue;
        }
        if name == reqwest::header::CONTENT_TYPE {
            if item.body != Body::MultipartFormData {
                request.content_type = Some(value);
                // A content header makes an empty body of none.
                request.body.get_or_insert_default();
            }
            continue;
        }
        if name.as_str().starts_with("content-") {
            request.body.get_or_insert_default();
        }
        request.headers.push((name, value));
    }
    if request.content_type.is_none() {
        request.content_type = content_type.and_then(|text| HeaderValue::from_str(&text).ok());
    }
    Ok(request)
}

/// The input of the syntax, and the bytes of the file part when there are some.
fn prepare(
    item: &CustomUploaderItem,
    kind: UploaderKind,
    payload: &Payload,
) -> Result<(UploaderInput, Option<FilePart>), EvalError> {
    let (file_name, data) = match payload {
        Payload::Url(url) => {
            return Ok((
                UploaderInput {
                    file_name: String::new(),
                    input: url.clone(),
                },
                None,
            ));
        }
        Payload::Data { file_name, data } => (file_name.clone(), data),
    };
    let whole = || -> Result<FilePart, EvalError> {
        Ok(FilePart {
            data: data.clone(),
            skip: 0,
            length: length_of(data)?,
        })
    };
    if kind != UploaderKind::Text {
        return Ok((
            UploaderInput {
                file_name,
                input: String::new(),
            },
            Some(whole()?),
        ));
    }
    let streams = item.body == Body::Binary
        || (item.body == Body::MultipartFormData && !item.file_form_name.is_empty());
    if streams && !item.request_uses_input() {
        // The text as `StreamReader` would give it back: without its byte order mark.
        let start = first_bytes(data)?;
        let wide = start.starts_with(&[0xFF, 0xFE])
            || start.starts_with(&[0xFE, 0xFF])
            || start.starts_with(&[0x00, 0x00, 0xFE, 0xFF]);
        if !wide {
            let mut file = whole()?;
            if start.starts_with(&[0xEF, 0xBB, 0xBF]) {
                file.skip = 3;
                file.length = file.length.saturating_sub(3);
            }
            return Ok((
                UploaderInput {
                    file_name,
                    input: String::new(),
                },
                Some(file),
            ));
        }
    }
    if length_of(data)? > MAX_TEXT_BYTES {
        return Err(EvalError::Message(format(
            t(port::CustomUploaderTextTooLarge),
            &[Arg::from((MAX_TEXT_BYTES / (1024 * 1024)) as i64)],
        )));
    }
    let bytes = data.bytes().map_err(|error| error.to_string())?;
    let text = crate::names::helpers::decode_text(&bytes);
    let bytes = text.clone().into_bytes();
    let file = FilePart {
        skip: 0,
        length: bytes.len() as u64,
        data: TaskData::Bytes(Arc::new(bytes)),
    };
    Ok((
        UploaderInput {
            file_name,
            input: text,
        },
        Some(file),
    ))
}

fn length_of(data: &TaskData) -> Result<u64, EvalError> {
    match data {
        TaskData::Bytes(bytes) => Ok(bytes.len() as u64),
        TaskData::File(path) => std::fs::metadata(path)
            .map(|metadata| metadata.len())
            .map_err(|error| EvalError::Message(error.to_string())),
    }
}

fn first_bytes(data: &TaskData) -> Result<Vec<u8>, EvalError> {
    use std::io::Read;
    match data {
        TaskData::Bytes(bytes) => Ok(bytes[..bytes.len().min(4)].to_vec()),
        TaskData::File(path) => {
            let mut start = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take(4).read_to_end(&mut start))
                .map_err(|error| EvalError::Message(error.to_string()))?;
            Ok(start)
        }
    }
}

/// A header's value that can be sent. Errors name the header, never its value.
fn checked_header_value(name: &HeaderName, value: &str) -> Result<HeaderValue, EvalError> {
    let invalid = || {
        EvalError::Message(format(
            t(port::CustomUploaderInvalidHeaderValue),
            &[Arg::from(name.as_str())],
        ))
    };
    let value = value.trim();
    if value.chars().any(|c| c.is_control() && c != '\t') {
        return Err(invalid());
    }
    let mut value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| invalid())?;
    value.set_sensitive(true);
    Ok(value)
}

/// `CreateFileMultipartContent` and `CreateMultipartFormDataContent`: the arguments first,
/// then the file.
fn multipart(
    boundary: &str,
    arguments: &[(String, String)],
    file: Option<(&str, FilePart)>,
    file_name: &str,
) -> RequestBody {
    let mut head = Vec::new();
    for (name, value) in arguments.iter().filter(|(name, _)| !name.is_empty()) {
        head.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
                quoted(name)
            )
            .as_bytes(),
        );
    }
    let closing = format!("--{boundary}--\r\n");
    match file {
        Some((form_name, file)) => {
            head.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; \
                     filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                    quoted(form_name),
                    quoted(file_name),
                    modlight_api::mime_type_from_file_name(file_name)
                )
                .as_bytes(),
            );
            RequestBody {
                head,
                file: Some(file),
                tail: format!("\r\n{closing}").into_bytes(),
            }
        }
        None => {
            head.extend_from_slice(closing.as_bytes());
            RequestBody {
                head,
                ..RequestBody::default()
            }
        }
    }
}

/// A name between the quotes of `name="..."` (see the module notes).
fn quoted(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            c if c.is_control() => out.push('_'),
            c => out.push(c),
        }
    }
    out
}

fn shown_file(file_name: &str, length: u64) -> String {
    let size = crate::format::local_size(i64::try_from(length).unwrap_or(i64::MAX), false, 1);
    format!("{file_name} ({size})")
}

/// The beginning of a long value.
fn preview(value: &str) -> String {
    const MOST: usize = 2000;
    if value.chars().count() <= MOST {
        return value.to_string();
    }
    let mut out: String = value.chars().take(MOST).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::super::syntax::NoPrompter;
    use super::*;

    fn item(body: Body) -> CustomUploaderItem {
        CustomUploaderItem {
            request_url: "https://h.example/up".into(),
            body,
            file_form_name: "file".into(),
            ..CustomUploaderItem::default()
        }
    }

    fn data(name: &str, bytes: &[u8]) -> Payload {
        Payload::Data {
            file_name: name.into(),
            data: TaskData::Bytes(Arc::new(bytes.to_vec())),
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn make(
        item: &CustomUploaderItem,
        kind: UploaderKind,
        payload: &Payload,
    ) -> Result<BuiltRequest, EvalError> {
        build(item, kind, payload, &mut NoPrompter)
    }

    fn whole(request: &BuiltRequest) -> Vec<u8> {
        let body = request.body.as_ref().unwrap();
        let mut out = body.head.clone();
        if let Some(file) = &body.file {
            let bytes = file.data.bytes().unwrap();
            out.extend_from_slice(&bytes[file.skip as usize..]);
            assert_eq!(bytes.len() as u64 - file.skip, file.length);
        }
        out.extend_from_slice(&body.tail);
        assert_eq!(out.len() as u64, body.length());
        out
    }

    fn content_type(request: &BuiltRequest) -> &str {
        request.content_type.as_ref().unwrap().to_str().unwrap()
    }

    #[test]
    fn multipart_arguments_first_then_the_file() {
        let mut uploader = item(Body::MultipartFormData);
        uploader.arguments = pairs(&[("a", "{filename}"), ("", "skipped"), ("ż\"", "ó")]);
        for kind in [UploaderKind::Image, UploaderKind::File] {
            let request = make(&uploader, kind, &data("zażółć \"x\".png", b"BYTES")).unwrap();
            let boundary = content_type(&request)
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap()
                .to_string();
            assert!(boundary.starts_with(&"-".repeat(20)) && boundary.len() == 52);
            assert_eq!(
                String::from_utf8(whole(&request)).unwrap(),
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n\
                     zażółć \"x\".png\r\n--{boundary}\r\nContent-Disposition: form-data; \
                     name=\"ż\\\"\"\r\n\r\nó\r\n--{boundary}\r\nContent-Disposition: form-data; \
                     name=\"file\"; filename=\"zażółć \\\"x\\\".png\"\r\n\
                     Content-Type: image/png\r\n\r\nBYTES\r\n--{boundary}--\r\n"
                )
            );
        }
        uploader.file_form_name.clear();
        let error = make(&uploader, UploaderKind::Image, &data("a", b"")).unwrap_err();
        assert_eq!(error.to_string(), t(port::CustomUploaderFormNameMissing));
    }

    /// Whatever the name, the header ends where it should and the name can be read back.
    #[test]
    fn any_file_name_survives_in_the_header() {
        // What a host reads: a backslash takes the next character as it is.
        let read = |text: &str| -> (String, String) {
            let mut name = String::new();
            let mut chars = text.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => name.extend(chars.next()),
                    '"' => break,
                    c => name.push(c),
                }
            }
            (name, chars.collect())
        };
        for name in [
            "foo\\",
            "\\",
            "a\\\\",
            "C:\\dir\\a.png",
            "a\"b.txt",
            "\"",
            "a\\\"b",
            "zażółć 😀.png",
        ] {
            let (back, rest) = read(&format!("{}\"\r\n", quoted(name)));
            assert_eq!((back.as_str(), rest.as_str()), (name, "\r\n"), "{name}");
        }
        assert_eq!(quoted("a\r\nX: y\0\t"), "a%0D%0AX: y__");
        let request = make(
            &item(Body::MultipartFormData),
            UploaderKind::File,
            &data("foo\\", b"x"),
        )
        .unwrap();
        let sent = String::from_utf8(whole(&request)).unwrap();
        assert!(sent.contains("filename=\"foo\\\\\"\r\n"), "{sent}");
    }

    /// The budget is asked before anything is written out: control characters grow sixfold.
    #[test]
    fn a_text_that_grows_is_counted_before_it_is_encoded() {
        let mut uploader = item(Body::JSON);
        uploader.data = "{input}".into();
        let text = "\u{1}".repeat(30 * 1024 * 1024);
        let started = std::time::Instant::now();
        assert!(make(&uploader, UploaderKind::Text, &data("a", text.as_bytes())).is_err());
        let refused_after = started.elapsed();
        // (Compared, not timed: a busy computer is slow at both. With half of it: encoding
        // all of it first took about as long as encoding all of it.)
        let started = std::time::Instant::now();
        let tenth = text::json_encode(&text[..text.len() / 10]);
        let encoded_in = started.elapsed() * 10;
        assert_eq!(tenth.len(), text.len() / 10 * 6);
        assert!(
            refused_after < encoded_in / 2,
            "{refused_after:?} {encoded_in:?}"
        );
        for body in [Body::JSON, Body::XML] {
            uploader.body = body;
            let text = "a\"\\\n\u{1}\u{85}\u{2028}<>&'żó😀";
            let encoded = match body {
                Body::JSON => text::json_encode(text),
                _ => text::xml_encode(text),
            };
            assert_eq!(uploader.encoded_length(text), encoded.len());
        }
    }

    #[test]
    fn an_image_and_a_file_take_multipart_and_binary_only() {
        for kind in [UploaderKind::Image, UploaderKind::File] {
            for body in [Body::None, Body::FormURLEncoded, Body::JSON, Body::XML] {
                let error = make(&item(body), kind, &data("a.png", b"x")).unwrap_err();
                assert!(error.to_string().contains(body.name()), "{error}");
            }
        }
        let error = make(
            &item(Body::Binary),
            UploaderKind::UrlShortener,
            &Payload::Url("u".into()),
        )
        .unwrap_err();
        assert!(error.to_string().contains("Binary"));
    }

    #[test]
    fn binary_is_the_file_with_the_type_of_its_name() {
        let request = make(
            &item(Body::Binary),
            UploaderKind::File,
            &data("a.png", b"x"),
        )
        .unwrap();
        assert_eq!(content_type(&request), "image/png");
        assert_eq!(whole(&request), b"x");
        let request = make(&item(Body::Binary), UploaderKind::File, &data("a", b"")).unwrap();
        assert_eq!(content_type(&request), "application/octet-stream");
        assert_eq!(whole(&request), b"");
    }

    #[test]
    fn a_text_by_each_body() {
        let text = "\u{feff}Zażółć\nlinia".as_bytes();
        let mut uploader = item(Body::MultipartFormData);
        // With a field name: a file part, without the byte order mark.
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", text)).unwrap();
        let sent = String::from_utf8(whole(&request)).unwrap();
        assert!(
            sent.contains("Content-Type: text/plain\r\n\r\nZażółć\nlinia\r\n"),
            "{sent}"
        );
        // Without one: the arguments only.
        uploader.file_form_name.clear();
        uploader.arguments = pairs(&[("content", "{input}"), ("n", "{filename}")]);
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", text)).unwrap();
        let sent = String::from_utf8(whole(&request)).unwrap();
        assert!(
            sent.contains("name=\"content\"\r\n\r\nZażółć\nlinia\r\n"),
            "{sent}"
        );
        assert!(!sent.contains("filename="));
        uploader.body = Body::FormURLEncoded;
        let request = make(&uploader, UploaderKind::Text, &data("a b.txt", text)).unwrap();
        assert_eq!(content_type(&request), "application/x-www-form-urlencoded");
        assert_eq!(
            String::from_utf8(whole(&request)).unwrap(),
            "content=Za%c5%bc%c3%b3%c5%82%c4%87%0alinia&n=a+b.txt"
        );
        uploader.body = Body::JSON;
        uploader.data = r#"{"c":"{input}"}"#.into();
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", text)).unwrap();
        assert_eq!(content_type(&request), "application/json");
        assert_eq!(
            String::from_utf8(whole(&request)).unwrap(),
            r#"{"c":"Zażółć\nlinia"}"#
        );
        uploader.body = Body::XML;
        uploader.data = "<c>{input}</c>".into();
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", b"<&>")).unwrap();
        assert_eq!(content_type(&request), "application/xml");
        assert_eq!(whole(&request), b"<c>&lt;&amp;&gt;</c>");
        uploader.body = Body::Binary;
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", text)).unwrap();
        assert_eq!(content_type(&request), "text/plain");
        // The arguments mention {input}, but a binary body has none: still the text.
        assert_eq!(whole(&request), "Zażółć\nlinia".as_bytes());
        uploader.body = Body::None;
        uploader.parameters = pairs(&[("q", "{input}")]);
        let request = make(&uploader, UploaderKind::Text, &data("a.txt", b"a b")).unwrap();
        assert!(request.body.is_none());
        assert_eq!(request.url.as_str(), "https://h.example/up?q=a+b");
    }

    /// `StreamReader(stream, Encoding.UTF8, true)`: UTF-16 is recognised by its mark.
    #[test]
    fn a_text_in_utf_16_is_sent_as_utf_8() {
        let bytes: Vec<u8> = "\u{feff}ąę"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for body in [Body::Binary, Body::MultipartFormData] {
            let request = make(&item(body), UploaderKind::Text, &data("a.txt", &bytes)).unwrap();
            let sent = String::from_utf8(whole(&request)).unwrap();
            assert!(sent.contains("ąę") && !sent.contains('\u{feff}'));
        }
    }

    #[test]
    fn a_large_text_is_streamed_unless_a_field_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.log");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_TEXT_BYTES + 1).unwrap();
        let payload = Payload::Data {
            file_name: "large.log".into(),
            data: TaskData::File(path),
        };
        let request = make(&item(Body::Binary), UploaderKind::Text, &payload).unwrap();
        let body = request.body.unwrap();
        assert!(matches!(body.file.unwrap().data, TaskData::File(_)));
        let mut uploader = item(Body::FormURLEncoded);
        uploader.arguments = pairs(&[("c", "{input}")]);
        assert!(make(&uploader, UploaderKind::Text, &payload).is_err());
    }

    #[test]
    fn an_address_to_shorten() {
        let mut uploader = item(Body::JSON);
        uploader.data = r#"{"target":"{input}"}"#.into();
        let payload = Payload::Url("https://long.example/?a=\"1\"".into());
        let request = make(&uploader, UploaderKind::UrlShortener, &payload).unwrap();
        assert_eq!(
            whole(&request),
            br#"{"target":"https://long.example/?a=\"1\""}"#
        );
        uploader.body = Body::None;
        uploader.request_method = RequestMethod::GET;
        uploader.request_url = "https://h.example/api?url={input}".into();
        let request = make(&uploader, UploaderKind::UrlShortener, &payload).unwrap();
        assert_eq!(
            request.url.as_str(),
            "https://h.example/api?url=https%3A%2F%2Flong.example%2F%3Fa%3D%221%22"
        );
        // Multipart has the arguments only, whatever the form name.
        uploader.body = Body::MultipartFormData;
        uploader.arguments = pairs(&[("u", "{input}")]);
        let request = make(&uploader, UploaderKind::UrlShortener, &payload).unwrap();
        assert!(request.body.unwrap().file.is_none());
    }

    #[test]
    fn headers_are_evaluated_and_validated() {
        let mut uploader = item(Body::Binary);
        uploader.headers = pairs(&[
            ("Authorization", "Basic {base64:user:pass}"),
            ("X-Name", "{filename} %y"),
            ("User-Agent", "Mine/1"),
            ("Content-Length", "5"),
            ("Transfer-Encoding", "chunked"),
            ("Accept-Encoding", "gzip"),
            ("", "skipped"),
        ]);
        let request = make(&uploader, UploaderKind::File, &data("a.png", b"x")).unwrap();
        let names: Vec<&str> = request.headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["authorization", "x-name", "user-agent"]);
        assert_eq!(request.headers[0].1, "Basic dXNlcjpwYXNz");
        uploader.headers = pairs(&[
            ("My Header", "x"),
            ("Authorization:", "x"),
            ("X\r\nY", "v"),
            ("X-Ok", "y"),
        ]);
        let request = make(&uploader, UploaderKind::File, &data("a.png", b"x")).unwrap();
        let names: Vec<&str> = request.headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["x-ok"], "what is no name is left out");
        for (name, value) in [
            ("X-Y", "a\r\nInjected: secret"),
            ("X-Y", "a\nsecret"),
            ("X-Y", "secret\0"),
        ] {
            uploader.headers = pairs(&[(name, value)]);
            let error = make(&uploader, UploaderKind::File, &data("a.png", b"x"))
                .unwrap_err()
                .to_string();
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn a_content_type_among_the_headers() {
        let mut uploader = item(Body::JSON);
        uploader.headers = pairs(&[("content-type", "application/vnd.x+json")]);
        let request = make(&uploader, UploaderKind::Text, &data("a", b"x")).unwrap();
        assert_eq!(content_type(&request), "application/vnd.x+json");
        assert!(request.headers.is_empty());
        uploader.body = Body::MultipartFormData;
        let request = make(&uploader, UploaderKind::Text, &data("a", b"x")).unwrap();
        assert!(content_type(&request).starts_with("multipart/form-data; boundary="));
        // `HasContentHeaders`: an empty body instead of none.
        uploader.body = Body::None;
        let request = make(&uploader, UploaderKind::Text, &data("a", b"x")).unwrap();
        assert_eq!(content_type(&request), "application/vnd.x+json");
        assert_eq!(request.body.unwrap().length(), 0);
    }

    #[test]
    fn only_web_addresses_and_nobody_in_them() {
        let mut uploader = item(Body::Binary);
        for bad in [
            "ftp://h/x",
            "file:///etc/passwd",
            "//h/x",
            "https://",
            "https://h/a\u{7}",
            "javascript:alert(1)",
            "http://[",
        ] {
            uploader.request_url = bad.into();
            assert!(
                make(&uploader, UploaderKind::File, &data("a", b"x")).is_err(),
                "{bad}"
            );
        }
        uploader.request_url = "https://user:secret@h.example/x#frag".into();
        let request = make(&uploader, UploaderKind::File, &data("a", b"x")).unwrap();
        assert_eq!(request.url.as_str(), "https://h.example/x");
        uploader.request_url = "h.example/x".into();
        let request = make(&uploader, UploaderKind::File, &data("a", b"x")).unwrap();
        assert_eq!(request.url.as_str(), "https://h.example/x");
    }

    #[test]
    fn what_is_shown_is_masked() {
        let mut uploader = item(Body::MultipartFormData);
        uploader.request_url =
            "https://h.example/bot/abcdef0123456789abcdef?api_key=secret1&x=1".into();
        uploader.headers = pairs(&[("Authorization", "Bearer secret2"), ("Accept", "a/b")]);
        uploader.arguments = pairs(&[("userhash", "secret3"), ("kind", "file")]);
        let request = make(&uploader, UploaderKind::File, &data("a.png", b"x")).unwrap();
        let shown = request.shown();
        let text = format!("{shown:?} {request:?}");
        assert!(
            !text.contains("secret") && !text.contains("abcdef0123"),
            "{text}"
        );
        assert!(text.contains("a/b") && text.contains("kind") && text.contains("a.png"));
        uploader.body = Body::JSON;
        uploader.data = r#"{"password":"secret4","t":"{input}"}"#.into();
        let request = make(&uploader, UploaderKind::Text, &data("a", b"hello")).unwrap();
        let text = format!("{:?}", request.shown());
        assert!(!text.contains("secret") && text.contains("hello"), "{text}");
    }

    #[test]
    fn a_file_that_is_gone_is_an_error() {
        let payload = Payload::Data {
            file_name: "a".into(),
            data: TaskData::File("/nonexistent/modlight-test".into()),
        };
        assert!(make(&item(Body::Binary), UploaderKind::File, &payload).is_err());
        assert!(make(&item(Body::Binary), UploaderKind::Text, &payload).is_err());
    }
}
