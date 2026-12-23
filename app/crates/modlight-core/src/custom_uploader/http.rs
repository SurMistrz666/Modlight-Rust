//! Sending a request (`Uploader.GetResponseAsync` with .NET's `SocketsHttpHandler`), on a
//! client of its own that shares nothing with the Modlight account's: no cookies, no
//! connection kept for the next request, nothing sent twice.
//!
//! * Redirects are followed as .NET follows them, at most [`MAX_REDIRECTS`]: 301, 302 and
//!   300 turn a POST into a GET and 303 anything, 307 and 308 send the same again. Unlike
//!   .NET, nothing of the request goes to another host: no header of the uploader's, and no
//!   body at all (the file and the form fields, which may be keys too): that is an error
//!   naming the host. On the same host `Authorization` stays. One from https to http, and
//!   one from a public address to one of a local network, is an error as well.
//! * The answer is read up to [`MAX_RESPONSE_BYTES`] and decoded by the `charset` of its
//!   `Content-Type`, else its byte order mark, else as UTF-8 (`ReadAsStringAsync`; a
//!   charset nobody knows is passed over instead of failing the upload).
//! * A connection that moves nothing for [`Limits::stall`] is given up, and a whole
//!   exchange after [`Limits::total`].
//! * [`SendError::NotConnected`] is the one failure after which nothing can have arrived.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use reqwest::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderValue, LOCATION, USER_AGENT,
};
use reqwest::{Body, Method, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::address::label;
use super::limits::MAX_RESPONSE_BYTES;
use super::request::{BuiltRequest, RequestBody};
use crate::tasks::info::ResponseInfo;
use crate::tasks::worker::TaskData;

/// The design's limit (.NET's own is 50).
pub const MAX_REDIRECTS: usize = 10;

/// How long things may take.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Nothing sent and nothing answered for this long: a dead link.
    pub stall: Duration,
    /// A whole exchange, redirects included.
    pub total: Duration,
    /// The wait for an answer once everything is sent.
    pub answer: Duration,
    /// How often the stall watch looks.
    pub poll: Duration,
    /// Bytes per write.
    pub buffer: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            // As a live upload to Modlight.
            stall: modlight_api::upload::LIVE_STALL_TIMEOUT,
            total: Duration::from_secs(12 * 60 * 60),
            answer: Duration::from_secs(10 * 60),
            poll: Duration::from_secs(5),
            buffer: modlight_api::DEFAULT_BUFFER_SIZE,
        }
    }
}

/// Why there is no answer. Never holds an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendError {
    /// No connection was made, so nothing was sent.
    NotConnected(String),
    /// The exchange with this host broke off: whether the request was taken is not known.
    Broken {
        host: String,
        detail: String,
    },
    /// A redirect that is not followed: from this host, to this one, and why.
    Redirect {
        from: String,
        to: String,
        why: RedirectRefusal,
    },
    TimedOut,
    /// The answer is larger than [`MAX_RESPONSE_BYTES`].
    TooLarge,
    Cancelled,
    /// What was to be sent could not be read; the request was not completed.
    Source(String),
}

/// Why a redirect is not followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectRefusal {
    /// It would send the file and the fields to a host nobody chose.
    OtherHost,
    /// From https to http.
    Insecure,
    /// From a public address into a local network.
    Private,
}

/// The client, made once. It keeps no connections, so it can serve any runtime.
fn client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            modlight_api::proxy::client_builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .pool_max_idle_per_host(0)
                .connect_timeout(Duration::from_secs(30))
                .build()
                .map_err(|error| error.to_string())
        })
        .clone()
}

/// Send `request` and read the answer. `progress` is told (bytes of the file sent, its
/// length) after each write.
pub async fn send(
    request: &BuiltRequest,
    limits: Limits,
    mut progress: impl FnMut(u64, u64) + Send,
    cancel: &CancellationToken,
) -> Result<ResponseInfo, SendError> {
    if cancel.is_cancelled() {
        return Err(SendError::Cancelled);
    }
    let client = client().map_err(SendError::NotConnected)?;
    let length = request
        .body
        .as_ref()
        .and_then(|body| body.file.as_ref())
        .map_or(0, |file| file.length);
    let (told, mut sent) = mpsc::unbounded_channel();
    let started = Instant::now();
    let activity = Arc::new(AtomicU64::new(0));
    let source_error = Arc::new(Mutex::new(None));
    let done = Arc::new(Mutex::new(Arc::new(AtomicU64::new(u64::MAX))));
    let watch = Watch {
        started,
        activity: Arc::clone(&activity),
        done: Arc::new(AtomicU64::new(u64::MAX)),
        hop: Arc::clone(&done),
        told,
        source_error: Arc::clone(&source_error),
    };
    let exchange = exchange(&client, request, limits, watch);
    tokio::pin!(exchange);
    let poll = limits.poll.max(Duration::from_millis(1));
    let mut ticks = tokio::time::interval_at(started + poll, poll);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut telling = true;
    // An answer that is there goes before a click on Stop: the file has been taken.
    let result = loop {
        tokio::select! {
            biased;
            result = &mut exchange => break result,
            _ = cancel.cancelled() => return Err(SendError::Cancelled),
            _ = ticks.tick() => {
                let quiet = started
                    .elapsed()
                    .saturating_sub(Duration::from_millis(activity.load(Ordering::Relaxed)));
                let sent = done
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .load(Ordering::Relaxed);
                let waiting = Duration::from_millis(sent).saturating_add(limits.answer);
                if quiet > limits.stall
                    || started.elapsed() > limits.total
                    || started.elapsed() > waiting
                {
                    return Err(SendError::TimedOut);
                }
            }
            moved = sent.recv(), if telling => match moved {
                Some(bytes) => progress(bytes, length),
                None => telling = false,
            },
        }
    };
    while let Ok(bytes) = sent.try_recv() {
        progress(bytes, length);
    }
    match result {
        // A body that could not be read ends the request too; that is the better reason.
        Err(error @ SendError::Broken { .. }) => {
            let source = source_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            Err(source.map_or(error, SendError::Source))
        }
        other => other,
    }
}

/// What the body tells the one who waits.
#[derive(Clone)]
struct Watch {
    started: Instant,
    /// Milliseconds after `started` of the last part handed out or read.
    activity: Arc<AtomicU64>,
    /// Milliseconds after `started` when everything of this hop was sent.
    done: Arc<AtomicU64>,
    /// The `done` of the hop that counts now.
    hop: Arc<Mutex<Arc<AtomicU64>>>,
    told: mpsc::UnboundedSender<u64>,
    source_error: Arc<Mutex<Option<String>>>,
}

impl Watch {
    fn moved(&self) {
        let since = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.activity.store(since, Ordering::Relaxed);
    }

    /// The same for the next hop: what the one before has sent, or still is about to say,
    /// does not count any more.
    fn next_hop(&self) -> Watch {
        let done = Arc::new(AtomicU64::new(u64::MAX));
        *self.hop.lock().unwrap_or_else(|e| e.into_inner()) = Arc::clone(&done);
        self.moved();
        Watch {
            done,
            ..self.clone()
        }
    }

    fn sent_all(&self) {
        let since = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.done.store(since, Ordering::Relaxed);
    }
}

async fn exchange(
    client: &reqwest::Client,
    request: &BuiltRequest,
    limits: Limits,
    watch: Watch,
) -> Result<ResponseInfo, SendError> {
    let mut method = Method::from_bytes(request.method.name().as_bytes())
        .map_err(|error| SendError::NotConnected(error.to_string()))?;
    let mut url = request.url.clone();
    let mut with_body = request.body.is_some();
    let mut own_headers = true;
    let mut redirects = 0;
    loop {
        let watch = watch.next_hop();
        let body = if with_body {
            request.body.as_ref()
        } else {
            None
        };
        let mut builder = client
            .request(method.clone(), url.clone())
            .headers(headers(request, own_headers));
        if let Some(body) = body {
            if let Some(content_type) = &request.content_type {
                builder = builder.header(CONTENT_TYPE, content_type.clone());
            }
            builder = builder.header(CONTENT_LENGTH, body.length()).body(stream(
                body,
                limits.buffer,
                watch.clone(),
            ));
        } else if matches!(method, Method::POST | Method::PUT | Method::PATCH) {
            builder = builder.header(CONTENT_LENGTH, 0);
        }
        if body.is_none() {
            watch.sent_all();
        }
        let response = builder.send().await.map_err(|error| {
            // After a redirect the first host has the request already.
            failure(error, &url, redirects > 0)
        })?;
        watch.moved();
        let next = if redirects < MAX_REDIRECTS {
            redirect_target(&response, &url)
        } else {
            None
        };
        let Some(next) = next else {
            return answer(response, watch).await;
        };
        redirects += 1;
        let refuse = |why| {
            Err(SendError::Redirect {
                from: label(&url),
                to: label(&next),
                why,
            })
        };
        if url.scheme() == "https" && next.scheme() == "http" {
            return refuse(RedirectRefusal::Insecure);
        }
        if is_private(&next) && !is_private(&request.url) {
            return refuse(RedirectRefusal::Private);
        }
        // .NET's `RequestRequiresForceGet`.
        let force_get = match response.status().as_u16() {
            300..=302 => method == Method::POST,
            303 => !matches!(method, Method::GET | Method::HEAD),
            _ => false,
        };
        if force_get {
            method = Method::GET;
            with_body = false;
        }
        let same = same_host(&url, &next);
        if with_body && !same {
            return refuse(RedirectRefusal::OtherHost);
        }
        own_headers = own_headers && same;
        url = next;
    }
}

/// The headers: the app's two defaults, and the uploader's own when they may go there.
fn headers(request: &BuiltRequest, own: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if own {
        for (name, value) in &request.headers {
            headers.append(name.clone(), value.clone());
        }
    }
    headers
        .entry(USER_AGENT)
        .or_insert_with(|| user_agent().clone());
    headers
        .entry(CACHE_CONTROL)
        .or_insert_with(|| HeaderValue::from_static("no-cache"));
    headers
}

fn user_agent() -> &'static HeaderValue {
    static AGENT: OnceLock<HeaderValue> = OnceLock::new();
    AGENT.get_or_init(|| {
        HeaderValue::from_str(&crate::components::net::user_agent())
            .unwrap_or(HeaderValue::from_static("Modlight"))
    })
}

/// Where a redirect leads, when it is one that is followed.
fn redirect_target(response: &reqwest::Response, from: &url::Url) -> Option<url::Url> {
    let location = response.headers().get(LOCATION)?;
    let location = String::from_utf8_lossy(location.as_bytes());
    followed(response.status().as_u16(), &location, from)
}

fn followed(status: u16, location: &str, from: &url::Url) -> Option<url::Url> {
    if !matches!(status, 300..=303 | 307 | 308) {
        return None;
    }
    let mut target = from.join(location.trim()).ok()?;
    if !matches!(target.scheme(), "http" | "https") || target.host_str().is_none_or(str::is_empty) {
        return None;
    }
    let _ = target.set_username("");
    let _ = target.set_password(None);
    Some(target)
}

/// The same host and port, over the same scheme or from http up to https.
fn same_host(from: &url::Url, to: &url::Url) -> bool {
    let host = |url: &url::Url| url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host(from) != host(to) {
        return false;
    }
    (from.scheme() == to.scheme() && from.port_or_known_default() == to.port_or_known_default())
        || (from.scheme() == "http"
            && to.scheme() == "https"
            && from.port().is_none()
            && to.port().is_none())
}

/// `arrived`: something of the request may have arrived somewhere already.
fn failure(error: reqwest::Error, url: &url::Url, arrived: bool) -> SendError {
    let detail = cause(&error);
    let connected = !(error.is_connect() || error.is_builder());
    if !connected && !arrived {
        SendError::NotConnected(detail)
    } else if connected && error.is_timeout() {
        SendError::TimedOut
    } else {
        SendError::Broken {
            host: label(url),
            detail,
        }
    }
}

/// Whether an address names this computer or a local network. A name that is looked up is
/// taken for public unless it says otherwise.
fn is_private(url: &url::Url) -> bool {
    fn v4(ip: std::net::Ipv4Addr) -> bool {
        let [a, b, c, _] = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_multicast()
            || a == 0
            // Shared (CGNAT), protocol assignments, benchmarks, reserved and broadcast.
            || (a == 100 && (64..128).contains(&b))
            || (a, b, c) == (192, 0, 0)
            || (a == 198 && (18..20).contains(&b))
            || a >= 240
    }
    fn v6(ip: std::net::Ipv6Addr) -> bool {
        let parts = ip.segments();
        let embedded = |high: u16, low: u16| {
            let [a, b] = high.to_be_bytes();
            let [c, d] = low.to_be_bytes();
            v4(std::net::Ipv4Addr::new(a, b, c, d))
        };
        match parts {
            // Mapped, compatible (`::` and `::1` too), NAT64 and 6to4 carry an IPv4 address.
            [0, 0, 0, 0, 0, 0xffff, high, low]
            | [0, 0, 0, 0, 0, 0, high, low]
            | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => embedded(high, low),
            [0x64, 0xff9b, 1, ..] => true,
            [0x2002, high, low, ..] => embedded(high, low),
            _ => {
                ip.is_multicast()
                    || (parts[0] & 0xfe00) == 0xfc00
                    || (parts[0] & 0xffc0) == 0xfe80
                    || (parts[0] & 0xffc0) == 0xfec0
            }
        }
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => v4(ip),
        Some(url::Host::Ipv6(ip)) => v6(ip),
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost"
                || !name.contains('.')
                || name == "fritz.box"
                || [
                    ".localhost",
                    ".localdomain",
                    ".local",
                    ".internal",
                    ".intranet",
                    ".lan",
                    ".home",
                    ".corp",
                    ".private",
                    ".home.arpa",
                    ".fritz.box",
                ]
                .iter()
                .any(|end| name.ends_with(end))
        }
        None => false,
    }
}

/// The innermost cause, which is the part a person can act on and has no address in it.
fn cause(error: &reqwest::Error) -> String {
    let mut inner: &dyn std::error::Error = error;
    while let Some(next) = inner.source() {
        inner = next;
    }
    if std::ptr::eq(
        inner as *const dyn std::error::Error as *const (),
        error as *const reqwest::Error as *const (),
    ) {
        return "The request could not be sent.".into();
    }
    inner.to_string()
}

async fn answer(response: reqwest::Response, watch: Watch) -> Result<ResponseInfo, SendError> {
    let status: StatusCode = response.status();
    let address = response.url().clone();
    let url = address.to_string();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(SendError::TooLarge);
    }
    let mut bytes: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| failure(error, &address, true))?;
        watch.moved();
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(SendError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    let content_type = super::syntax::header(&headers, "content-type");
    Ok(ResponseInfo {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or_default().to_string(),
        url,
        headers,
        body: decode(&bytes, content_type.as_deref()),
    })
}

/// `HttpContent.ReadAsStringAsync` (see the module notes).
pub fn decode(bytes: &[u8], content_type: Option<&str>) -> String {
    let charset = content_type.and_then(charset_of);
    let utf16 = |bytes: &[u8], big: bool| -> String {
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|pair| match (pair, big) {
                ([a, b], false) => u16::from_le_bytes([*a, *b]),
                ([a, b], true) => u16::from_be_bytes([*a, *b]),
                _ => 0xFFFD,
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    let utf8 = |bytes: &[u8]| {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(bytes).into_owned()
    };
    match charset.as_deref() {
        Some("utf-8" | "utf8") => utf8(bytes),
        Some("utf-16" | "utf-16le" | "unicode") => {
            utf16(bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes), false)
        }
        Some("utf-16be" | "unicodefffe") => {
            utf16(bytes.strip_prefix(&[0xFE, 0xFF]).unwrap_or(bytes), true)
        }
        // .NET's own two, which the web reads as windows-1252.
        Some("iso-8859-1" | "latin1") => bytes.iter().map(|b| char::from(*b)).collect(),
        Some("us-ascii" | "ascii") => bytes
            .iter()
            .map(|b| if b.is_ascii() { char::from(*b) } else { '?' })
            .collect(),
        Some(label) => match encoding_rs::Encoding::for_label(label.as_bytes()) {
            Some(encoding) => encoding.decode_with_bom_removal(bytes).0.into_owned(),
            None => crate::names::helpers::decode_text(bytes),
        },
        // `TryDetectEncoding`: a mark, else UTF-8.
        None => crate::names::helpers::decode_text(bytes),
    }
}

fn charset_of(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        (!value.is_empty()).then(|| value.to_ascii_lowercase())
    })
}

// ---------------------------------------------------------------------- the body

fn stream(body: &RequestBody, buffer: usize, watch: Watch) -> Body {
    let state = BodyState {
        head: Some(body.head.clone()).filter(|head| !head.is_empty()),
        source: body.file.as_ref().map(|file| Source::Closed {
            data: file.data.clone(),
            skip: file.skip,
        }),
        remaining: body.file.as_ref().map_or(0, |file| file.length),
        sent: 0,
        untold: false,
        tail: Some(body.tail.clone()).filter(|tail| !tail.is_empty()),
        buffer: buffer.max(1),
        watch,
    };
    Body::wrap_stream(state.into_stream())
}

enum Source {
    Closed { data: TaskData, skip: u64 },
    File(tokio::fs::File),
    Memory { bytes: Arc<Vec<u8>>, at: usize },
}

struct BodyState {
    head: Option<Vec<u8>>,
    source: Option<Source>,
    remaining: u64,
    sent: u64,
    /// A part of the file was handed out and nobody has been told yet.
    untold: bool,
    tail: Option<Vec<u8>>,
    buffer: usize,
    watch: Watch,
}

impl BodyState {
    fn into_stream(self) -> impl Stream<Item = io::Result<Vec<u8>>> + Send + 'static {
        futures_util::stream::unfold(Some(self), |state| async move {
            let mut state = state?;
            match state.next().await {
                Ok(Some(part)) => {
                    state.watch.moved();
                    Some((Ok(part), Some(state)))
                }
                Ok(None) => None,
                Err(error) => {
                    *state
                        .watch
                        .source_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
                    Some((Err(error), None))
                }
            }
        })
    }

    async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        // Being asked for more means the last part has been taken by the connection.
        if self.untold {
            self.untold = false;
            if self.watch.told.send(self.sent).is_err() {
                return Err(io::Error::other("the upload is no longer wanted"));
            }
        }
        if let Some(head) = self.head.take() {
            return Ok(Some(head));
        }
        if self.remaining > 0 {
            let want = usize::try_from(self.remaining)
                .unwrap_or(usize::MAX)
                .min(self.buffer);
            let part = self.read(want).await?;
            if part.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the file got shorter while it was being sent",
                ));
            }
            self.remaining -= part.len() as u64;
            self.sent += part.len() as u64;
            self.untold = true;
            if self.remaining == 0 && self.tail.is_none() {
                // The end of the body: nobody asks for more.
                self.untold = false;
                self.watch.sent_all();
                let _ = self.watch.told.send(self.sent);
            }
            return Ok(Some(part));
        }
        self.watch.sent_all();
        Ok(self.tail.take())
    }

    async fn read(&mut self, want: usize) -> io::Result<Vec<u8>> {
        if let Some(Source::Closed { data, skip }) = &self.source {
            let (data, skip) = (data.clone(), *skip);
            self.source = Some(match data {
                TaskData::Bytes(bytes) => Source::Memory {
                    at: usize::try_from(skip).unwrap_or(usize::MAX).min(bytes.len()),
                    bytes,
                },
                TaskData::File(path) => {
                    let mut file = tokio::fs::File::open(path).await?;
                    if skip > 0 {
                        file.seek(io::SeekFrom::Start(skip)).await?;
                    }
                    Source::File(file)
                }
            });
        }
        match &mut self.source {
            Some(Source::File(file)) => {
                let mut part = vec![0; want];
                let read = file.read(&mut part).await?;
                part.truncate(read);
                Ok(part)
            }
            Some(Source::Memory { bytes, at }) => {
                let end = at.saturating_add(want).min(bytes.len());
                let part = bytes[*at..end].to_vec();
                *at = end;
                Ok(part)
            }
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> url::Url {
        url::Url::parse(text).unwrap()
    }

    #[test]
    fn the_charset_decides_then_a_mark_then_utf_8() {
        assert_eq!(decode("zażółć".as_bytes(), None), "zażółć");
        assert_eq!(decode("\u{feff}a".as_bytes(), Some("text/plain")), "a");
        assert_eq!(
            decode("\u{feff}a".as_bytes(), Some("text/plain; charset=UTF-8")),
            "a"
        );
        assert_eq!(
            decode(&[0xBF, 0xF3, 0xB3], Some("text/html; charset=iso-8859-2")),
            "żół"
        );
        assert_eq!(
            decode(&[0x9C, 0xE9], Some("text/html; charset=\"windows-1252\"")),
            "œé"
        );
        // .NET's Latin-1 is Latin-1, not the web's.
        assert_eq!(
            decode(&[0x9C, 0xE9], Some("text/html;charset=ISO-8859-1")),
            "\u{9c}é"
        );
        assert_eq!(decode(b"a\xe9", Some("text/plain; charset=us-ascii")), "a?");
        let le: Vec<u8> = "aż".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = "aż".encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode(&le, Some("text/plain; charset=utf-16")), "aż");
        assert_eq!(decode(&be, Some("text/plain; charset=utf-16BE")), "aż");
        let mut marked = vec![0xFE, 0xFF];
        marked.extend(&be);
        assert_eq!(decode(&marked, None), "aż");
        // Not a charset: as if there were none.
        assert_eq!(
            decode("ż".as_bytes(), Some("text/plain; charset=nope")),
            "ż"
        );
        assert_eq!(decode(b"a\xff", None), "a\u{fffd}");
    }

    #[test]
    fn which_redirects_are_followed() {
        let to = |status, location: &str, from: &str| {
            followed(status, location, &url(from)).map(|target| target.to_string())
        };
        for status in [300, 301, 302, 303, 307, 308] {
            assert_eq!(
                to(status, "/b?c", "https://h/a").as_deref(),
                Some("https://h/b?c")
            );
        }
        for status in [200, 201, 304, 305, 400] {
            assert_eq!(to(status, "/b", "https://h/a"), None, "{status}");
        }
        assert_eq!(
            to(302, "https://o/", "http://h/a").as_deref(),
            Some("https://o/")
        );
        assert_eq!(
            to(302, "//o/x", "https://h/a").as_deref(),
            Some("https://o/x")
        );
        // Never to anything but the web, nobody named.
        assert_eq!(to(302, "ftp://h/a", "https://h/a"), None);
        assert_eq!(to(302, "data:text/plain,x", "https://h/a"), None);
        assert_eq!(
            to(302, "https://user:pw@o/", "https://h/a").as_deref(),
            Some("https://o/")
        );
    }

    #[test]
    fn what_is_a_local_network() {
        for private in [
            "http://localhost/",
            "http://a.localhost/",
            "http://127.0.0.1/",
            "http://127.1.2.3:8080/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://2130706433/",
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[fd00::1]/",
            "http://[::ffff:192.168.1.1]/",
            "http://router/",
            "http://nas.local/",
            "http://[::127.0.0.1]/",
            "http://[64:ff9b::c0a8:101]/",
            "http://[64:ff9b:1::1]/",
            "http://[2002:c0a8:101::1]/",
            "http://[fec0::1]/",
            "http://[ff02::1]/",
            "http://224.0.0.1/",
            "http://198.18.0.1/",
            "http://198.19.255.255/",
            "http://192.0.0.8/",
            "http://255.255.255.255/",
            "http://a.home/",
            "http://a.corp./",
            "http://a.intranet/",
            "http://a.localdomain/",
            "http://fritz.box/",
            "http://nas.fritz.box/",
        ] {
            assert!(is_private(&url(private)), "{private}");
        }
        for public in [
            "https://h.example/",
            "http://8.8.8.8/",
            "http://[2606:4700::1]/",
            "http://[2002:808:808::1]/",
            "http://[64:ff9b::808:808]/",
            "http://198.20.0.1/",
            "http://192.0.1.1/",
            "http://223.255.255.255/",
            "http://myfritz.box.example/",
        ] {
            assert!(!is_private(&url(public)), "{public}");
        }
    }

    #[test]
    fn which_redirects_keep_the_headers() {
        for (from, to, kept) in [
            ("https://h/a", "https://h/b", true),
            ("https://H/a", "https://h/b", true),
            ("https://h:443/a", "https://h/b", true),
            ("http://h/a", "https://h/a", true),
            ("https://h/a", "https://www.h/a", false),
            ("https://h/a", "https://h:8443/a", false),
            ("http://h:8080/a", "https://h/a", false),
            ("https://h/a", "https://evil/a", false),
        ] {
            assert_eq!(same_host(&url(from), &url(to)), kept, "{from} -> {to}");
        }
    }
}
