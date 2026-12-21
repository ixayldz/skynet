//! Shared HTTP/SSE plumbing for streaming adapters (`docs/04-MODEL-ADAPTERS.md` §5):
//! client setup, error mapping, one retry before streaming, timeouts and cancellation.

use std::collections::VecDeque;
use std::future::Future;
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};
use skynet_core::model::{EventStream, ModelError, StreamEvent};
use tokio_util::sync::CancellationToken;

use crate::sse::SseDecoder;

/// Connect timeout (§5).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default time to the first streamed event (§5).
pub const FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(20);
/// Total time per turn (§5).
pub const TURN_TIMEOUT: Duration = Duration::from_secs(120);
/// Longest wait before the single retry.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);

/// Turns SSE `data` payloads of one vendor into [`StreamEvent`]s.
pub(crate) trait SseParser: Send + 'static {
    /// Feeds one `data` payload.
    fn push(&mut self, data: &str) -> Vec<StreamEvent>;
    /// True once the vendor signalled the end of the stream.
    fn is_done(&self) -> bool;
    /// Flushes pending state and emits `Done` when the stream ended without an end marker.
    fn finish(&mut self) -> Vec<StreamEvent>;
}

pub(crate) fn http_client() -> Result<reqwest::Client, ModelError> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .map_err(|err| ModelError::other(&format!("cannot build HTTP client: {err}")))
}

pub(crate) fn network_error(err: &reqwest::Error) -> ModelError {
    // A connection that was never made is a network problem and safe to retry; a model that
    // took the request and stays silent is not.
    if err.is_timeout() && !err.is_connect() {
        ModelError::Timeout
    } else {
        ModelError::network(&err.to_string())
    }
}

/// Reads a failed response into a [`ModelError`].
pub(crate) async fn http_error(response: reqwest::Response) -> ModelError {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let body = response.text().await.unwrap_or_default();
    let excerpt: String = body.chars().take(300).collect();
    status_error(status, retry_after, &excerpt)
}

/// Maps an HTTP status (and body excerpt) to a [`ModelError`].
#[must_use]
pub fn status_error(status: u16, retry_after: Option<Duration>, body: &str) -> ModelError {
    let lower = body.to_lowercase();
    match status {
        401 | 403 => ModelError::Auth,
        402 => ModelError::other("the account has no balance left (HTTP 402)"),
        429 => ModelError::RateLimited { retry_after },
        500 | 502 | 503 | 504 | 529 => ModelError::Overloaded,
        413 => ModelError::ContextTooLong,
        400 | 422
            if lower.contains("context")
                && (lower.contains("length") || lower.contains("too long")) =>
        {
            ModelError::ContextTooLong
        }
        _ => ModelError::bad_request(&format!("HTTP {status}: {body}")),
    }
}

/// Sends with `send`, retrying once on a retryable error before anything streamed (no
/// action of the turn can have been dispatched yet). Cancellation wins at every point.
pub(crate) async fn send_with_retry<F, Fut>(
    send: F,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, ModelError>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<reqwest::Response, ModelError>>,
{
    let attempt = || async {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ModelError::Cancelled),
            result = send() => result,
        }
    };
    match attempt().await {
        Ok(response) => Ok(response),
        Err(err) if err.is_retryable() => {
            let wait = match &err {
                ModelError::RateLimited {
                    retry_after: Some(d),
                } => (*d).min(MAX_RETRY_WAIT),
                _ => Duration::from_secs(1),
            };
            tracing::debug!(%err, ?wait, "retrying the model request once");
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ModelError::Cancelled),
                () = tokio::time::sleep(wait) => {}
            }
            attempt().await
        }
        Err(err) => Err(err),
    }
}

/// Turns a streaming response into [`StreamEvent`]s with the first-token and turn timeouts.
pub(crate) fn turn_stream<P: SseParser>(
    response: reqwest::Response,
    parser: P,
    cancel: CancellationToken,
    started: Instant,
    first_token_timeout: Duration,
) -> EventStream {
    let state = TurnStream {
        bytes: response.bytes_stream().boxed(),
        decoder: SseDecoder::default(),
        parser,
        pending: VecDeque::new(),
        cancel,
        first_deadline: Some(started + first_token_timeout),
        turn_deadline: started + TURN_TIMEOUT,
        finished: false,
    };
    futures::stream::unfold(state, |mut state| async move {
        let event = state.next_event().await?;
        Some((event, state))
    })
    .boxed()
}

/// State of one streamed turn.
struct TurnStream<S, P> {
    bytes: S,
    decoder: SseDecoder,
    parser: P,
    pending: VecDeque<StreamEvent>,
    cancel: CancellationToken,
    first_deadline: Option<Instant>,
    turn_deadline: Instant,
    finished: bool,
}

impl<S, P> TurnStream<S, P>
where
    S: Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin + Send,
    P: SseParser,
{
    async fn next_event(&mut self) -> Option<StreamEvent> {
        loop {
            // Cancellation wins over everything already received (kill switch, barge-in).
            if !self.finished && self.cancel.is_cancelled() {
                self.finished = true;
                self.pending.clear();
                return Some(StreamEvent::Error(ModelError::Cancelled));
            }
            if let Some(event) = self.pending.pop_front() {
                if matches!(event, StreamEvent::Done { .. } | StreamEvent::Error(_)) {
                    self.finished = true;
                }
                return Some(event);
            }
            if self.finished {
                return None;
            }
            let deadline = self
                .first_deadline
                .unwrap_or(self.turn_deadline)
                .min(self.turn_deadline);
            let next = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    self.finished = true;
                    return Some(StreamEvent::Error(ModelError::Cancelled));
                }
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                    self.finished = true;
                    return Some(StreamEvent::Error(ModelError::Timeout));
                }
                next = self.bytes.next() => next,
            };
            match next {
                Some(Ok(bytes)) => {
                    for data in self.decoder.push(&bytes) {
                        let events = self.parser.push(&data);
                        if !events.is_empty() {
                            self.first_deadline = None;
                        }
                        self.pending.extend(events);
                    }
                }
                Some(Err(err)) => {
                    self.pending
                        .push_back(StreamEvent::Error(network_error(&err)));
                }
                None => {
                    if let Some(data) = self.decoder.finish() {
                        self.pending.extend(self.parser.push(&data));
                    }
                    if !self.parser.is_done() {
                        self.pending.extend(self.parser.finish());
                    }
                    if self.pending.is_empty() {
                        self.finished = true;
                    }
                }
            }
        }
    }
}
