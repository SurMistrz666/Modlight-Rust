//! Reading on after an early answer to a request with a body.
//!
//! The ShareX endpoint answers before it has read the body whenever it can
//! (an unknown or too narrow token, a full disk, a quota, a body that is not
//! multipart), and so does tus (an upload that is gone, a wrong offset, a full
//! disk). Upstream's Node kept reading and discarding what was still on
//! the wire after such an answer; hyper closes the connection as soon as the
//! body is dropped, and a client in the middle of sending then sees its write
//! fail. ShareX and browsers send the whole body before they look for an
//! answer, so a revoked token or a full quota showed up as "the connection was
//! closed" instead of the message (measured: any body over about 700 KB).
//!
//! [`LingeringBody`] restores upstream's behaviour within limits: when it is
//! dropped half read, a task of its own discards the rest. The answer is not
//! delayed, nothing is written anywhere, and past a limit the connection closes
//! as it would without this. The handlers see no difference (security fix 2
//! stands: no byte is read for an unauthenticated caller before its answer is
//! decided).
//!
//! The limits (security review 2026-11-30, M6): a stranger gets no more than
//! [`MAX_BYTES_REFUSED`] read for nothing, a caller whose token the handler
//! accepted ([`TokenAccepted`]) [`MAX_BYTES_ACCEPTED`]; a body that states more
//! than that could not be finished, so it is read on for a moment only
//! ([`GLANCE_BYTES`], [`GLANCE_TIME`]): a client that listens while it sends (the
//! desktop app, curl) has the answer by then, and lost it to its own failed write
//! when the connection closed at once. [`MAX_IDLE`]
//! of silence ends it, and so does, after the first [`MAX_IDLE`], an average
//! below [`MIN_RATE`], so a trickle holds nothing open; the whole takes at most
//! [`MAX_TIME`]; [`MAX_AT_ONCE`] bodies at a time. One client address has
//! [`MAX_PER_CLIENT`] of them, as long as what they state adds up to no more than
//! [`CLIENT_BYTES_REFUSED`] or [`CLIENT_BYTES_ACCEPTED`]: ShareX starts every
//! queued upload at once, so a batch with a revoked token is several early
//! answers together. The bytes are the bound (two whole bodies per client), the
//! count only keeps one client from taking every place.
//!
//! A client that sent `Expect: 100-continue` and was never told to continue
//! has not sent the body, so there is nothing to read (and reading would tell
//! it to send).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::http::{HeaderMap, Method, header};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// Bytes discarded for a caller whose token was not accepted (or who sent none).
pub const MAX_BYTES_REFUSED: u64 = 64 * 1024 * 1024;
/// Bytes discarded for a caller whose token was accepted (a full quota, a full
/// disk, a file over the server's limit). A proxy in front (nginx, Caddy) hands
/// the rest over at once, so this, not the time, is what it meets.
pub const MAX_BYTES_ACCEPTED: u64 = 256 * 1024 * 1024;
/// Bytes discarded of a body too large to be read to its end: more than is on
/// its way before an answer arrives (a gigabit line a quarter of a second long).
pub const GLANCE_BYTES: u64 = 32 * 1024 * 1024;
/// How long such a body is read for.
pub const GLANCE_TIME: Duration = Duration::from_secs(3);
/// How long one body is read for.
pub const MAX_TIME: Duration = Duration::from_secs(60);
/// Silence after which the client is taken to have stopped sending, and how
/// long it has before its rate counts.
pub const MAX_IDLE: Duration = Duration::from_secs(5);
/// Bytes per second, averaged over the whole reading (512 kbit/s).
pub const MIN_RATE: u64 = 64 * 1024;
/// Bodies being discarded at the same time; another one is simply dropped.
pub const MAX_AT_ONCE: usize = 32;
/// Of them, for one client address.
pub const MAX_PER_CLIENT: usize = 12;
/// Bytes one client address may have coming at a time, refused callers.
pub const CLIENT_BYTES_REFUSED: u64 = 2 * MAX_BYTES_REFUSED;
/// The same, for callers whose token was accepted.
pub const CLIENT_BYTES_ACCEPTED: u64 = 2 * MAX_BYTES_ACCEPTED;

static AT_ONCE: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(MAX_AT_ONCE));
static PER_CLIENT: LazyLock<Mutex<HashMap<String, Held>>> = LazyLock::new(Mutex::default);

/// What one client address holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Held {
    bodies: usize,
    bytes: u64,
}

/// One of a client's places and the bytes reserved with it, given back when
/// dropped.
struct ClientSlot {
    client: String,
    bytes: u64,
}

impl ClientSlot {
    /// A place for `bytes` more, `None` when that passes the client's `budget`
    /// or it has all its places.
    fn take(client: &str, bytes: u64, budget: u64) -> Option<ClientSlot> {
        let mut clients = PER_CLIENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let held = clients.get(client).copied().unwrap_or_default();
        if held.bodies >= MAX_PER_CLIENT || held.bytes.saturating_add(bytes) > budget {
            return None;
        }
        let now = Held { bodies: held.bodies + 1, bytes: held.bytes + bytes };
        clients.insert(client.to_string(), now);
        Some(ClientSlot { client: client.to_string(), bytes })
    }
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        let mut clients = PER_CLIENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(held) = clients.get_mut(&self.client) {
            held.bodies -= 1;
            held.bytes -= self.bytes;
            if held.bodies == 0 {
                clients.remove(&self.client);
            }
        }
    }
}

/// Set by the upload handler once a token was accepted; travels in the
/// request's extensions (absent when the request did not come over a socket).
#[derive(Debug, Clone, Default)]
pub struct TokenAccepted(Arc<AtomicBool>);

impl TokenAccepted {
    pub fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// The address the per-client limit counts: `password::client_ip`, or the
/// peer's own when a proxy is trusted and named none.
pub fn client_key(headers: &HeaderMap, peer: SocketAddr, trust_proxy: bool) -> String {
    let client = crate::password::client_ip(headers, Some(peer), trust_proxy);
    let client = if client == "unknown" { peer.ip().to_canonical().to_string() } else { client };
    crate::password::throttle_ip(&client).chars().take(64).collect()
}

/// Whether a request may have a body worth reading on. Not the paths of the
/// uploads alone: Node did this for every request.
pub fn applies(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// A request body that is read to its end, within limits, even when its
/// handler drops it earlier.
pub struct LingeringBody<B: Body<Data = Bytes> + Unpin + Send + 'static = Incoming> {
    inner: Option<B>,
    /// The client waits for `100 Continue`, which the first poll sends.
    waiting: bool,
    ended: bool,
    client: String,
    accepted: TokenAccepted,
}

impl<B: Body<Data = Bytes> + Unpin + Send + 'static> LingeringBody<B> {
    pub fn new(inner: B, headers: &HeaderMap, client: String, accepted: TokenAccepted) -> Self {
        let waiting = headers
            .get(header::EXPECT)
            .is_some_and(|v| v.as_bytes().trim_ascii().eq_ignore_ascii_case(b"100-continue"));
        LingeringBody { inner: Some(inner), waiting, ended: false, client, accepted }
    }
}

impl<B: Body<Data = Bytes> + Unpin + Send + 'static> Body for LingeringBody<B> {
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, B::Error>>> {
        self.waiting = false;
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(None);
        };
        let polled = Pin::new(inner).poll_frame(cx);
        if matches!(polled, Poll::Ready(None) | Poll::Ready(Some(Err(_)))) {
            self.ended = true;
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.as_ref().is_none_or(Body::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.as_ref().map(Body::size_hint).unwrap_or_default()
    }
}

impl<B: Body<Data = Bytes> + Unpin + Send + 'static> Drop for LingeringBody<B> {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        if self.ended || self.waiting || inner.is_end_stream() {
            return;
        }
        let (max_bytes, budget) = if self.accepted.is_set() {
            (MAX_BYTES_ACCEPTED, CLIENT_BYTES_ACCEPTED)
        } else {
            (MAX_BYTES_REFUSED, CLIENT_BYTES_REFUSED)
        };
        let (max_bytes, max_time) = if inner.size_hint().lower() > max_bytes {
            (GLANCE_BYTES, GLANCE_TIME) // could not be finished
        } else {
            (max_bytes, MAX_TIME)
        };
        // A chunked body states nothing, so it counts as the most it may bring.
        let bytes = inner.size_hint().exact().unwrap_or(max_bytes).min(max_bytes);
        let Ok(permit) = AT_ONCE.try_acquire() else {
            return;
        };
        let Some(slot) = ClientSlot::take(&self.client, bytes, budget) else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                discard(inner, max_bytes, max_time, MAX_IDLE, MIN_RATE).await;
                drop((permit, slot));
            });
        }
    }
}

/// Read and drop what is left of `body`: until it ends, breaks, has brought
/// `max_bytes` or taken `max_time`, is silent for `idle`, or, once `idle` has
/// passed, averages less than `min_rate` bytes a second. Returns the bytes read.
async fn discard<B: Body<Data = Bytes> + Unpin>(
    mut body: B,
    max_bytes: u64,
    max_time: Duration,
    idle: Duration,
    min_rate: u64,
) -> u64 {
    let started = Instant::now();
    let end = started + max_time;
    let mut read: u64 = 0;
    // hyper ends a body of known length only with the next request when the answer was
    // already written (a client that keeps its connection open): the body itself knows that
    // nothing is left, and the place it holds is free at once.
    while read < max_bytes && Instant::now() < end && !body.is_end_stream() {
        match tokio::time::timeout_at(end.min(Instant::now() + idle), body.frame()).await {
            Ok(Some(Ok(frame))) => read += frame.data_ref().map_or(0, |d| d.len() as u64),
            // The end, a broken connection, or silence.
            _ => break,
        }
        let elapsed = started.elapsed();
        if elapsed >= idle && (read as f64) < min_rate as f64 * elapsed.as_secs_f64() {
            break; // a trickle
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::AtomicU64;

    use axum::http::HeaderValue;
    use futures_util::StreamExt;
    use http_body_util::StreamBody;

    use super::*;

    type Chunks = Pin<Box<dyn futures_util::Stream<Item = Result<Frame<Bytes>, Infallible>> + Send>>;

    /// `n` chunks of 1 KiB, counted as they are pulled.
    fn body(n: usize, pulled: &Arc<AtomicU64>) -> StreamBody<Chunks> {
        let pulled = pulled.clone();
        let stream = futures_util::stream::iter(0..n).map(move |_| {
            pulled.fetch_add(1, Ordering::SeqCst);
            Ok(Frame::data(Bytes::from_static(&[0u8; 1024])))
        });
        StreamBody::new(Box::pin(stream))
    }

    /// A body that has arrived completely on a connection the client keeps open: hyper
    /// tells nothing more about it until the next request.
    struct KeptOpen {
        left: usize,
    }

    impl Body for KeptOpen {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
            if self.left == 0 {
                return Poll::Pending;
            }
            self.left -= 1;
            Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(&[0u8; 1024])))))
        }

        fn is_end_stream(&self) -> bool {
            self.left == 0
        }
    }

    #[tokio::test]
    async fn a_body_that_is_complete_is_not_waited_for() {
        let reading = discard(KeptOpen { left: 8 }, 1 << 20, Duration::from_secs(30), Duration::from_secs(5), 0);
        let read =
            tokio::time::timeout(Duration::from_secs(2), reading).await.expect("waited for a body that is complete");
        assert_eq!(read, 8 * 1024);
    }

    fn headers(expect: Option<&'static str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = expect {
            h.insert(header::EXPECT, HeaderValue::from_static(v));
        }
        h
    }

    /// A body of a client of its own (the per-client limit is process-wide).
    fn lingering(body: StreamBody<Chunks>, headers: HeaderMap, client: &str) -> LingeringBody<StreamBody<Chunks>> {
        LingeringBody::new(body, &headers, client.to_string(), TokenAccepted::default())
    }

    async fn settle() {
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_body_dropped_half_read_is_read_to_its_end() {
        let pulled = Arc::new(AtomicU64::new(0));
        let mut b = lingering(body(50, &pulled), headers(None), "half");
        b.frame().await.unwrap().unwrap();
        assert_eq!(pulled.load(Ordering::SeqCst), 1);
        drop(b);
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 50);

        // Never read at all: the same, and not before it is dropped.
        let pulled = Arc::new(AtomicU64::new(0));
        let b = lingering(body(50, &pulled), headers(None), "unread");
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 0);
        drop(b);
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 50);
    }

    #[tokio::test]
    async fn a_client_waiting_for_100_continue_is_left_alone_until_it_was_told_to_send() {
        let pulled = Arc::new(AtomicU64::new(0));
        drop(lingering(body(50, &pulled), headers(Some("100-Continue")), "waiting"));
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 0);

        let mut b = lingering(body(50, &pulled), headers(Some("100-continue")), "told");
        b.frame().await.unwrap().unwrap();
        drop(b);
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 50);
    }

    #[tokio::test]
    async fn a_finished_body_is_not_read_again() {
        let pulled = Arc::new(AtomicU64::new(0));
        let mut b = lingering(body(3, &pulled), headers(None), "finished");
        while b.frame().await.is_some() {}
        drop(b);
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 3);
    }

    /// `n` chunks of 1 MiB, counted as they are pulled.
    fn megabytes(n: usize, pulled: &Arc<AtomicU64>) -> StreamBody<Chunks> {
        let pulled = pulled.clone();
        let chunk = Bytes::from(vec![0u8; 1024 * 1024]);
        let stream = futures_util::stream::iter(0..n).map(move |_| {
            pulled.fetch_add(1, Ordering::SeqCst);
            Ok(Frame::data(chunk.clone()))
        });
        StreamBody::new(Box::pin(stream))
    }

    /// A stranger's body is read on for 64 MiB, an accepted caller's for 256.
    #[tokio::test]
    async fn more_is_read_for_a_caller_whose_token_was_accepted() {
        assert_eq!((MAX_BYTES_REFUSED, MAX_BYTES_ACCEPTED), (64 << 20, 256 << 20));
        let pulled = Arc::new(AtomicU64::new(0));
        drop(lingering(megabytes(90, &pulled), headers(None), "stranger"));
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 64);

        let pulled = Arc::new(AtomicU64::new(0));
        let accepted = TokenAccepted::default();
        let b = LingeringBody::new(megabytes(90, &pulled), &headers(None), "known".into(), accepted.clone());
        accepted.set();
        drop(b);
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 90);
    }

    /// A body that states more than may be read is read on for a moment. It was not
    /// read on at all: the desktop app, sending 3 GB to an account with no room, got
    /// "Broken pipe" instead of "Quota exceeded" whenever its next write came before
    /// its next read.
    #[tokio::test]
    async fn a_body_too_large_to_finish_is_read_until_the_answer_is_there() {
        struct Stated(StreamBody<Chunks>, u64);
        impl Body for Stated {
            type Data = Bytes;
            type Error = Infallible;
            fn poll_frame(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
                Pin::new(&mut self.0).poll_frame(cx)
            }
            fn size_hint(&self) -> SizeHint {
                SizeHint::with_exact(self.1)
            }
        }
        assert_eq!(GLANCE_BYTES, 32 << 20);
        for (stated, accept, read) in [
            (64u64 << 20, false, 64),
            ((64 << 20) + 1, false, 32),
            ((64 << 20) + 1, true, 65),
            ((256 << 20) + 1, true, 32),
            (1 << 40, true, 32),
        ] {
            let pulled = Arc::new(AtomicU64::new(0));
            let accepted = TokenAccepted::default();
            let stated_body = Stated(megabytes((stated >> 20).min(300) as usize + 1, &pulled), stated);
            let b =
                LingeringBody::new(stated_body, &headers(None), format!("stated-{stated}-{accept}"), accepted.clone());
            if accept {
                accepted.set();
            }
            drop(b);
            settle().await;
            assert_eq!(pulled.load(Ordering::SeqCst), read, "{stated} {accept}");
        }
    }

    /// The bounds of a client address: so many bodies, and so many bytes, the
    /// same as two whole bodies whatever their number.
    #[tokio::test]
    async fn one_client_holds_a_few_places_and_gives_them_back() {
        const MIB: u64 = 1 << 20;
        assert_eq!((CLIENT_BYTES_REFUSED, CLIENT_BYTES_ACCEPTED), (128 * MIB, 512 * MIB));
        let take = |client: &str, mib: u64| ClientSlot::take(client, mib * MIB, CLIENT_BYTES_REFUSED);
        // ShareX's batches: five recordings, a dozen screenshots.
        let batch: Vec<ClientSlot> = (0..5).map(|_| take("203.0.113.9", 19).unwrap()).collect();
        assert!(take("203.0.113.9", 34).is_none(), "129 MiB of 128");
        assert!(take("203.0.113.9", 33).is_some());
        assert!(take("203.0.113.10", 64).is_some(), "another client");
        assert!(ClientSlot::take("203.0.113.9", 400 * MIB, CLIENT_BYTES_ACCEPTED).is_some());
        drop(batch);
        let small: Vec<ClientSlot> = (0..MAX_PER_CLIENT).map(|_| take("203.0.113.9", 1).unwrap()).collect();
        assert!(take("203.0.113.9", 0).is_none(), "no place left");

        // A body that gets no place is dropped as it would be without this.
        let pulled = Arc::new(AtomicU64::new(0));
        drop(lingering(body(5, &pulled), headers(None), "203.0.113.9"));
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 0);
        drop(small);
        drop(lingering(body(5, &pulled), headers(None), "203.0.113.9"));
        settle().await;
        assert_eq!(pulled.load(Ordering::SeqCst), 5);
        assert!(!PER_CLIENT.lock().unwrap().contains_key("203.0.113.9"));
    }

    /// Chunked bodies state no length: two of a refused client at a time.
    #[tokio::test]
    async fn a_body_without_a_length_counts_as_the_most_it_may_bring() {
        let chunked = || {
            let silent: Chunks = Box::pin(futures_util::stream::pending());
            lingering(StreamBody::new(silent), headers(None), "203.0.113.11")
        };
        for _ in 0..4 {
            drop(chunked());
        }
        let held = PER_CLIENT.lock().unwrap().get("203.0.113.11").copied();
        assert_eq!(held, Some(Held { bodies: 2, bytes: CLIENT_BYTES_REFUSED }));
    }

    #[test]
    fn the_client_is_the_one_every_rate_limit_counts() {
        let peer: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(client_key(&h, peer, true), "127.0.0.1");
        h.insert("x-real-ip", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(client_key(&h, peer, true), "203.0.113.9");
        assert_eq!(client_key(&h, peer, false), "127.0.0.1");
    }

    /// 1 KiB every 10 ms, for ever.
    fn steady() -> StreamBody<Chunks> {
        StreamBody::new(Box::pin(futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Some((Ok(Frame::data(Bytes::from_static(&[0u8; 1024]))), ()))
        })))
    }

    #[tokio::test]
    async fn bytes_time_and_rate_are_bounded() {
        let pulled = Arc::new(AtomicU64::new(0));
        assert_eq!(discard(body(50, &pulled), 10 * 1024, MAX_TIME, MAX_IDLE, MIN_RATE).await, 10 * 1024);
        assert_eq!(pulled.load(Ordering::SeqCst), 10);

        let millis = Duration::from_millis;
        // Fast enough for ever: cut at the total time.
        let started = Instant::now();
        discard(steady(), u64::MAX, millis(400), millis(100), 1024).await;
        let took = started.elapsed();
        assert!(took >= millis(400) && took < Duration::from_secs(10), "{took:?}");

        // A trickle that is never silent: cut once its rate counts.
        let started = Instant::now();
        discard(steady(), u64::MAX, Duration::from_secs(20), millis(200), 100 * 1024 * 1024).await;
        let took = started.elapsed();
        assert!(took >= millis(200) && took < Duration::from_secs(10), "{took:?}");

        // A client that stopped sending: the same.
        let silent: Chunks = Box::pin(futures_util::stream::pending());
        let started = Instant::now();
        discard(StreamBody::new(silent), u64::MAX, Duration::from_secs(20), millis(100), 1).await;
        let took = started.elapsed();
        assert!(took >= millis(100) && took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn every_request_that_may_bring_a_body_lingers() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(applies(&method), "{method}");
        }
        for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
            assert!(!applies(&method), "{method}");
        }
    }
}
