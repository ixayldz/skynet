//! `OpenAiCompatible` adapter: Chat Completions over SSE (`docs/04-MODEL-ADAPTERS.md` §4.1).
//!
//! Covers `DeepSeek`, Z.ai, `MiniMax`, Qwen, `OpenRouter` and local servers (Ollama, LM Studio,
//! vLLM, llama.cpp). Checked against the `DeepSeek` reference on 2026-12-15: usage arrives on
//! the last chunk, `finish_reason` may also be `insufficient_system_resource`/`aborted`,
//! thinking mode adds `reasoning_content` deltas (ignored) and is turned off for speed.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use jarvis_core::model::{
    Block, Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId, Role,
    StopReason, StreamEvent, ToolMode,
};
use jarvis_ir::{ActExtractor, LineSplitter};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::b64;
use crate::sse::SseDecoder;

/// Connect timeout (§5).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default time to the first streamed event (§5).
pub const FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(20);
/// Total time per turn (§5).
pub const TURN_TIMEOUT: Duration = Duration::from_secs(120);
/// Longest wait before the single retry.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);

/// JSON schema of the single `act` tool (`docs/03-ACTION-IR.md` §4).
#[must_use]
pub fn act_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "lines": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Actions in Jarvis line grammar, one per item, e.g. [\"focus e4\", \"type \\\"hi\\\"\"]"
            }
        },
        "required": ["lines"]
    })
}

/// Chat Completions adapter.
pub struct OpenAiCompatible {
    id: ModelId,
    caps: Capabilities,
    client: reqwest::Client,
    base_url: String,
    model: String,
    vendor: String,
    api_key: Option<String>,
    first_token_timeout: Duration,
}

impl std::fmt::Debug for OpenAiCompatible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key is never printed.
        f.debug_struct("OpenAiCompatible")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("has_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatible {
    /// An adapter for `model` of `vendor` at `base_url`.
    ///
    /// # Errors
    /// Returns [`ModelError::Other`] when the HTTP client cannot be built.
    pub fn new(
        id: ModelId,
        caps: Capabilities,
        vendor: &str,
        base_url: &str,
        model: &str,
        api_key: Option<String>,
    ) -> Result<Self, ModelError> {
        Ok(Self {
            id,
            caps,
            client: http_client()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            vendor: vendor.to_owned(),
            api_key: api_key.filter(|k| !k.is_empty()),
            first_token_timeout: FIRST_TOKEN_TIMEOUT,
        })
    }

    /// Overrides the first-token timeout (config `brain.first_token_timeout`).
    #[must_use]
    pub fn with_first_token_timeout(mut self, timeout: Duration) -> Self {
        self.first_token_timeout = timeout;
        self
    }

    /// Request body for one turn.
    #[must_use]
    pub fn build_body(&self, req: &ChatRequest) -> Value {
        let mut messages = Vec::new();
        let system: Vec<&str> = req
            .system
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        if !system.is_empty() {
            messages.push(json!({ "role": "system", "content": system.join("\n\n") }));
        }
        for message in &req.messages {
            messages.extend(convert_message(message.role, &message.content));
        }
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": req.max_output_tokens,
        });
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if !req.stop.is_empty() {
            body["stop"] = json!(req.stop);
        }
        if req.tools == ToolMode::ActTool {
            body["tools"] = json!([{
                "type": "function",
                "function": {
                    "name": "act",
                    "description": "Run one or more UI actions in order. Prefer element actions (eN) over pixel actions.",
                    "parameters": act_tool_schema(),
                }
            }]);
            body["tool_choice"] = json!("auto");
        }
        if self.vendor == "deepseek" {
            // Thinking mode costs seconds per step; Jarvis needs fast, short turns.
            body["thinking"] = json!({ "type": "disabled" });
        }
        body
    }

    async fn send_cancellable(
        &self,
        body: &Value,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ModelError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ModelError::Cancelled),
            result = self.send(body) => result,
        }
    }

    async fn send(&self, body: &Value) -> Result<reqwest::Response, ModelError> {
        let mut request = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .header("accept", "text/event-stream")
            .json(body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|err| network_error(&err))?;
        if response.status().is_success() {
            return Ok(response);
        }
        Err(http_error(response).await)
    }
}

fn http_client() -> Result<reqwest::Client, ModelError> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .map_err(|err| ModelError::other(&format!("cannot build HTTP client: {err}")))
}

fn network_error(err: &reqwest::Error) -> ModelError {
    if err.is_timeout() {
        ModelError::Timeout
    } else {
        ModelError::network(&err.to_string())
    }
}

async fn http_error(response: reqwest::Response) -> ModelError {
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

fn convert_message(role: Role, blocks: &[Block]) -> Vec<Value> {
    let mut out = Vec::new();
    match role {
        Role::User => {
            let has_image = blocks.iter().any(|b| matches!(b, Block::Image { .. }));
            if has_image {
                let parts: Vec<Value> = blocks
                    .iter()
                    .filter_map(|b| match b {
                        Block::Text(t) => Some(json!({ "type": "text", "text": t })),
                        Block::Image { mime, data, .. } => Some(json!({
                            "type": "image_url",
                            "image_url": { "url": format!("data:{mime};base64,{}", b64::encode(data)) }
                        })),
                        _ => None,
                    })
                    .collect();
                out.push(json!({ "role": "user", "content": parts }));
            } else {
                out.push(json!({ "role": "user", "content": text_of(blocks) }));
            }
            for block in blocks {
                if let Block::ToolResult { id, content, .. } = block {
                    out.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                }
            }
        }
        Role::Assistant => {
            let calls: Vec<Value> = blocks
                .iter()
                .filter_map(|b| match b {
                    Block::ToolCall {
                        id,
                        name,
                        args_json,
                    } => Some(json!({
                        "id": id, "type": "function",
                        "function": { "name": name, "arguments": args_json }
                    })),
                    _ => None,
                })
                .collect();
            let mut message = json!({ "role": "assistant", "content": text_of(blocks) });
            if !calls.is_empty() {
                message["tool_calls"] = json!(calls);
            }
            out.push(message);
        }
        Role::Tool => {
            for block in blocks {
                if let Block::ToolResult { id, content, .. } = block {
                    out.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                }
            }
        }
    }
    out
}

fn text_of(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One tool call being assembled from deltas.
#[derive(Debug, Default)]
struct ToolCallState {
    id: String,
    name: String,
    args: String,
    extractor: Option<ActExtractor>,
}

/// Turns parsed chunks into [`StreamEvent`]s (pure; tested with recorded fixtures).
#[derive(Debug, Default)]
pub struct ChunkParser {
    splitter: LineSplitter,
    calls: BTreeMap<u64, ToolCallState>,
    stop: Option<StopReason>,
    done: bool,
}

impl ChunkParser {
    /// A fresh parser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            splitter: LineSplitter::new(),
            ..Self::default()
        }
    }

    /// True after `[DONE]`.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Feeds one SSE `data` payload.
    pub fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if data.trim() == "[DONE]" {
            self.done = true;
            out.extend(self.finish());
            return out;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            out.push(StreamEvent::Error(ModelError::other(
                "the provider sent malformed JSON",
            )));
            return out;
        };
        if let Some(err) = chunk.get("error") {
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("provider error");
            out.push(StreamEvent::Error(ModelError::other(message)));
            return out;
        }
        if let Some(choice) = chunk.get("choices").and_then(|c| c.get(0)) {
            let delta = &choice["delta"];
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    out.push(StreamEvent::TextDelta(text.to_owned()));
                    for line in self.splitter.push(text) {
                        if !line.text.trim().is_empty() {
                            out.push(StreamEvent::ActLine(line.text));
                        }
                    }
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let state = self.calls.entry(index).or_default();
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        id.clone_into(&mut state.id);
                    }
                    if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                        state.name.push_str(name);
                    }
                    if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str)
                    {
                        state.args.push_str(args);
                        if state.name == "act" {
                            let extractor = state.extractor.get_or_insert_with(ActExtractor::new);
                            for line in extractor.push(args) {
                                out.push(StreamEvent::ActLine(line.text));
                            }
                        }
                    }
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.stop = Some(match reason {
                    "stop" => StopReason::EndTurn,
                    "length" => StopReason::MaxTokens,
                    "tool_calls" | "function_call" => StopReason::ToolUse,
                    _ => StopReason::Other,
                });
            }
        }
        if let Some(usage) = chunk.get("usage").filter(|u| !u.is_null()) {
            let n = |path: &str| {
                usage
                    .pointer(path)
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
            };
            out.push(StreamEvent::Usage {
                input: n("/prompt_tokens").unwrap_or(0),
                output: n("/completion_tokens").unwrap_or(0),
                cached_input: n("/prompt_tokens_details/cached_tokens")
                    .or_else(|| n("/prompt_cache_hit_tokens"))
                    .unwrap_or(0),
            });
        }
        out
    }

    /// Flushes pending text and tool calls and emits `Done` (also used when a stream ends
    /// without `[DONE]`).
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if let Some(line) = self.splitter.finish() {
            if !line.text.trim().is_empty() {
                out.push(StreamEvent::ActLine(line.text));
            }
        }
        for (_, call) in std::mem::take(&mut self.calls) {
            // A model that wrote `act` without lines streaming (empty extractor) still gets
            // its lines parsed once the arguments are complete.
            if call.name == "act" && call.extractor.is_none() {
                let mut extractor = ActExtractor::new();
                for line in extractor.push(&call.args) {
                    out.push(StreamEvent::ActLine(line.text));
                }
            }
            out.push(StreamEvent::ToolCallDone {
                id: call.id,
                name: call.name,
                args_json: call.args,
            });
        }
        out.push(StreamEvent::Done {
            stop_reason: self.stop.unwrap_or(StopReason::EndTurn),
        });
        out
    }
}

/// State of one streamed turn.
struct TurnStream<S> {
    bytes: S,
    decoder: SseDecoder,
    parser: ChunkParser,
    pending: VecDeque<StreamEvent>,
    cancel: CancellationToken,
    first_deadline: Option<Instant>,
    turn_deadline: Instant,
    finished: bool,
}

impl<S> TurnStream<S>
where
    S: Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin + Send,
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

#[async_trait]
impl ModelAdapter for OpenAiCompatible {
    fn id(&self) -> &ModelId {
        &self.id
    }

    fn caps(&self) -> &Capabilities {
        &self.caps
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ModelError> {
        let body = self.build_body(&req);
        let started = Instant::now();
        // Retry once before anything streamed (no action can have been dispatched yet).
        let response = match self.send_cancellable(&body, &cancel).await {
            Ok(response) => response,
            Err(err) if err.is_retryable() => {
                let wait = match &err {
                    ModelError::RateLimited {
                        retry_after: Some(d),
                    } => (*d).min(MAX_RETRY_WAIT),
                    _ => Duration::from_secs(1),
                };
                tracing::debug!(%err, ?wait, "retrying the model request once");
                tokio::select! {
                    () = cancel.cancelled() => return Err(ModelError::Cancelled),
                    () = tokio::time::sleep(wait) => {}
                }
                self.send_cancellable(&body, &cancel).await?
            }
            Err(err) => return Err(err),
        };
        let state = TurnStream {
            bytes: response.bytes_stream().boxed(),
            decoder: SseDecoder::default(),
            parser: ChunkParser::new(),
            pending: VecDeque::new(),
            cancel,
            first_deadline: Some(started + self.first_token_timeout),
            turn_deadline: started + TURN_TIMEOUT,
            finished: false,
        };
        let stream = futures::stream::unfold(state, |mut state| async move {
            let event = state.next_event().await?;
            Some((event, state))
        });
        Ok(stream.boxed())
    }

    async fn warm(&self) -> Result<(), ModelError> {
        list_models_with(&self.client, &self.base_url, self.api_key.as_deref())
            .await
            .map(|_| ())
    }
}

/// Lists model ids from `GET {base}/models` (OpenAI-compatible servers).
///
/// # Errors
/// Returns [`ModelError`] on network, auth or format errors.
pub async fn list_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>, ModelError> {
    list_models_with(&http_client()?, base_url.trim_end_matches('/'), api_key).await
}

async fn list_models_with(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<String>, ModelError> {
    let mut request = client
        .get(format!("{base_url}/models"))
        .timeout(Duration::from_secs(15));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|err| network_error(&err))?;
    if !response.status().is_success() {
        return Err(http_error(response).await);
    }
    let value: Value = response
        .json()
        .await
        .map_err(|err| ModelError::other(&format!("unexpected /models answer: {err}")))?;
    let mut ids: Vec<String> = value
        .get("data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use jarvis_core::model::Message;

    fn adapter(vendor: &str) -> OpenAiCompatible {
        OpenAiCompatible::new(
            ModelId(format!("{vendor}:m")),
            Capabilities::default(),
            vendor,
            "http://127.0.0.1:1/v1/",
            "m",
            Some("sk-test-key-1234567890".to_owned()),
        )
        .unwrap()
    }

    #[test]
    fn body_has_system_messages_tools_and_images() {
        let mut req = ChatRequest::simple("rules", "task");
        req.tools = ToolMode::ActTool;
        req.temperature = Some(0.2);
        req.messages.push(Message::assistant_text("focus e4"));
        req.messages.push(Message {
            role: Role::User,
            content: vec![
                Block::Text("obs".to_owned()),
                Block::Image {
                    mime: "image/jpeg",
                    data: Bytes::from_static(b"foo"),
                    width: 1,
                    height: 1,
                },
            ],
        });
        let body = adapter("deepseek").build_body(&req);
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "task");
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(
            body["messages"][3]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,Zm9v"
        );
        assert_eq!(body["tools"][0]["function"]["name"], "act");
        assert_eq!(body["thinking"]["type"], "disabled");
        assert!((body["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6);
        let other = adapter("qwen").build_body(&ChatRequest::simple("s", "u"));
        assert!(other.get("thinking").is_none());
        assert!(other.get("tools").is_none());
    }

    #[test]
    fn debug_never_shows_the_key() {
        let text = format!("{:?}", adapter("deepseek"));
        assert!(!text.contains("sk-test"));
        assert!(text.contains("has_key: true"));
    }

    #[test]
    fn http_statuses_map_to_model_errors() {
        assert_eq!(status_error(401, None, ""), ModelError::Auth);
        assert_eq!(
            status_error(429, Some(Duration::from_secs(3)), ""),
            ModelError::RateLimited {
                retry_after: Some(Duration::from_secs(3))
            }
        );
        assert_eq!(status_error(503, None, ""), ModelError::Overloaded);
        assert_eq!(
            status_error(400, None, "This model's maximum context length is 128k"),
            ModelError::ContextTooLong
        );
        let bad = status_error(422, None, "bad key sk-proj-AbCdEf1234567890GhIjKl");
        assert!(matches!(&bad, ModelError::BadRequest(m) if !m.contains("AbCdEf")));
        assert!(matches!(status_error(402, None, ""), ModelError::Other(_)));
    }
}
