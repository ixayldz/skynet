//! `AnthropicMessages` adapter: `POST {base}/messages` with SSE (`docs/04-MODEL-ADAPTERS.md`
//! §4.2). Checked against the current API reference on 2026-12-16:
//! - `anthropic-version: 2026-10-21`; on this version `temperature`/`top_p`/`top_k` are
//!   rejected with 400, so they are never sent;
//! - forced `tool_choice` (`any`/`tool`) is rejected on current models, so `auto` is used and
//!   the `act` tool sets `eager_input_streaming` so its arguments stream as they are written;
//! - thinking cannot be switched off on every current model; Skynet asks for `effort: low`
//!   (fast, short turns) and ignores thinking blocks in the stream;
//! - consecutive messages of the same role are merged into one message.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use skynet_core::model::{
    Block, CacheBreakpoint, Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError,
    ModelId, PromptCache, Role, StopReason, StreamEvent, ToolMode,
};
use skynet_ir::{ActExtractor, LineSplitter};
use tokio_util::sync::CancellationToken;

use crate::b64;
use crate::openai_compat::act_tool_schema;
use crate::transport::{
    FIRST_TOKEN_TIMEOUT, SseParser, http_client, http_error, network_error, send_with_retry,
    turn_stream,
};

/// API version sent in `anthropic-version`.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

/// Anthropic Messages adapter.
pub struct AnthropicMessages {
    id: ModelId,
    caps: Capabilities,
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
    first_token_timeout: Duration,
}

impl std::fmt::Debug for AnthropicMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key is never printed.
        f.debug_struct("AnthropicMessages")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl AnthropicMessages {
    /// An adapter for `model` at `base_url` (e.g. `https://api.anthropic.com/v1`).
    ///
    /// # Errors
    /// Returns [`ModelError::Other`] when the HTTP client cannot be built.
    pub fn new(
        id: ModelId,
        caps: Capabilities,
        base_url: &str,
        model: &str,
        api_key: String,
    ) -> Result<Self, ModelError> {
        Ok(Self {
            id,
            caps,
            client: http_client()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            api_key,
            first_token_timeout: FIRST_TOKEN_TIMEOUT,
        })
    }

    /// Overrides the first-token timeout.
    #[must_use]
    pub fn with_first_token_timeout(mut self, timeout: Duration) -> Self {
        self.first_token_timeout = timeout;
        self
    }

    /// Request body for one turn.
    #[must_use]
    pub fn build_body(&self, req: &ChatRequest) -> Value {
        let explicit_cache = self.caps.prompt_cache == PromptCache::Explicit;
        let cache = json!({ "type": "ephemeral" });

        let mut system: Vec<Value> = req
            .system
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(json!({ "type": "text", "text": t })),
                _ => None,
            })
            .collect();
        if explicit_cache {
            for hint in &req.cache_hints {
                if let CacheBreakpoint::System(index) = hint {
                    if let Some(block) = system.get_mut(*index) {
                        block["cache_control"] = cache.clone();
                    }
                }
            }
        }

        // Merge consecutive messages of the same role; remember the (message, block) where
        // each input message ended so cache breakpoints land on the right block.
        let mut messages: Vec<Value> = Vec::new();
        let mut ends: Vec<(usize, usize)> = Vec::with_capacity(req.messages.len());
        for message in &req.messages {
            let role = match message.role {
                Role::Assistant => "assistant",
                Role::User | Role::Tool => "user",
            };
            let blocks = convert_blocks(&message.content);
            match messages.last_mut() {
                Some(last) if last["role"] == role => {
                    if let Some(content) = last["content"].as_array_mut() {
                        content.extend(blocks);
                    }
                }
                _ => messages.push(json!({ "role": role, "content": blocks })),
            }
            let last = messages.len() - 1;
            let blocks_now = messages[last]["content"].as_array().map_or(0, Vec::len);
            ends.push((last, blocks_now.saturating_sub(1)));
        }
        if explicit_cache {
            for hint in &req.cache_hints {
                if let CacheBreakpoint::Message(index) = hint {
                    let target = ends.get(*index).and_then(|(m, b)| {
                        messages
                            .get_mut(*m)
                            .and_then(|message| message["content"].as_array_mut())
                            .and_then(|content| content.get_mut(*b))
                    });
                    if let Some(block) = target {
                        block["cache_control"] = cache.clone();
                    }
                }
            }
        }

        let mut body = json!({
            "model": self.model,
            "max_tokens": req.max_output_tokens,
            "stream": true,
            "messages": messages,
        });
        if !system.is_empty() {
            body["system"] = json!(system);
        }
        if !req.stop.is_empty() {
            body["stop_sequences"] = json!(req.stop);
        }
        if uses_effort(&self.model) {
            body["output_config"] = json!({ "effort": "low" });
        }
        if uses_fallbacks(&self.model) {
            // A safety-classifier refusal is re-run server-side on Anthropic's recommended
            // model for that category (header `server-side-fallback-2026-07-01`).
            body["fallbacks"] = json!("default");
        }
        if req.tools == ToolMode::ActTool {
            body["tools"] = json!([{
                "name": "act",
                "description": "Run one or more UI actions in order. Prefer element actions (eN) over pixel actions.",
                "input_schema": act_tool_schema(),
                "eager_input_streaming": true,
            }]);
            body["tool_choice"] = json!({ "type": "auto" });
        }
        if req.tools == ToolMode::NativeComputerUse {
            // FR-33: the model's own computer tools; each call is translated to IR lines.
            // Earlier turns stay text (IR lines), so no tool_result pairs are needed.
            body["tools"] = json!([{ "type": crate::computer_use::ANTHROPIC_COMPUTER_TOOLSET }]);
            body["tool_choice"] = json!({ "type": "auto" });
        }
        body
    }

    async fn send(&self, body: &Value) -> Result<reqwest::Response, ModelError> {
        let response = self
            .client
            .post(format!("{}/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("accept", "text/event-stream");
        let response = if body.get("fallbacks").is_some() {
            response.header("anthropic-beta", SERVER_SIDE_FALLBACK_BETA)
        } else {
            response
        };
        let response = response
            .json(body)
            .send()
            .await
            .map_err(|err| network_error(&err))?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(http_error(response).await)
        }
    }
}

/// Beta header for server-side refusal fallbacks (`fallbacks: "default"`).
pub const SERVER_SIDE_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// Models with server-side refusal fallbacks (`"default"` form): Fable 5.1/5.2 (and Mythos),
/// Opus 5/5.5 and Sonnet 5.5. Haiku 5.5 has none (a fallback list there is a 400).
fn uses_fallbacks(model: &str) -> bool {
    [
        "claude-fable-5-2",
        "claude-fable-5-1",
        "claude-mythos-5-2",
        "claude-mythos-5-1",
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
    ]
    .contains(&model)
}

/// `output_config.effort` exists on Claude 4.5+ Opus, 4.6+, 5.x and Fable/Mythos models; it is
/// left out for older ones (Haiku 4.5, Sonnet 4.5 and earlier), which reject it.
fn uses_effort(model: &str) -> bool {
    let older = [
        "claude-3",
        "claude-haiku-4-5",
        "claude-sonnet-4-5",
        "claude-opus-4-1",
        "claude-opus-4-0",
        "claude-sonnet-4-0",
    ];
    !older.iter().any(|prefix| model.starts_with(prefix))
}

fn convert_blocks(blocks: &[Block]) -> Vec<Value> {
    blocks
        .iter()
        .map(|block| match block {
            Block::Text(text) => json!({ "type": "text", "text": text }),
            Block::Image { mime, data, .. } => json!({
                "type": "image",
                "source": { "type": "base64", "media_type": mime, "data": b64::encode(data) }
            }),
            Block::ToolCall {
                id,
                name,
                args_json,
            } => json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": serde_json::from_str::<Value>(args_json).unwrap_or_else(|_| json!({})),
            }),
            Block::ToolResult {
                id,
                content,
                is_error,
            } => json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": content,
                "is_error": is_error,
            }),
        })
        .collect()
}

/// What a content block index holds.
#[derive(Debug)]
enum BlockState {
    Text,
    Tool {
        id: String,
        name: String,
        args: String,
        extractor: ActExtractor,
    },
    /// A `computer_toolset` member call (FR-33), translated when complete.
    Computer {
        name: String,
        args: String,
    },
    Other,
}

/// Turns Messages API stream events into [`StreamEvent`]s (pure; tested with fixtures).
#[derive(Debug, Default)]
pub struct MessagesParser {
    splitter: LineSplitter,
    blocks: Vec<(u64, BlockState)>,
    input_tokens: u32,
    cached_input: u32,
    output_tokens: u32,
    stop: Option<StopReason>,
    refused: bool,
    done: bool,
}

impl MessagesParser {
    /// A fresh parser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            splitter: LineSplitter::new(),
            ..Self::default()
        }
    }

    fn block(&mut self, index: u64) -> Option<&mut BlockState> {
        self.blocks
            .iter_mut()
            .find(|(i, _)| *i == index)
            .map(|(_, b)| b)
    }

    /// Feeds one SSE `data` payload.
    pub fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            out.push(StreamEvent::Error(ModelError::other(
                "the provider sent malformed JSON",
            )));
            return out;
        };
        let u32_at = |v: &Value, path: &str| {
            v.pointer(path)
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
        };
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_start" => {
                let usage = &event["message"]["usage"];
                self.input_tokens = u32_at(usage, "/input_tokens").unwrap_or(0)
                    + u32_at(usage, "/cache_read_input_tokens").unwrap_or(0)
                    + u32_at(usage, "/cache_creation_input_tokens").unwrap_or(0);
                self.cached_input = u32_at(usage, "/cache_read_input_tokens").unwrap_or(0);
            }
            "content_block_start" => {
                let index = event["index"].as_u64().unwrap_or(0);
                let block = &event["content_block"];
                let state = match block["type"].as_str() {
                    Some("text") => {
                        if let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) {
                            self.text(text, &mut out);
                        }
                        BlockState::Text
                    }
                    Some("tool_use")
                        if block["toolset_name"].as_str()
                            == Some(crate::computer_use::COMPUTER_TOOLSET_NAME) =>
                    {
                        BlockState::Computer {
                            name: block["name"].as_str().unwrap_or_default().to_owned(),
                            args: String::new(),
                        }
                    }
                    Some("tool_use") => BlockState::Tool {
                        id: block["id"].as_str().unwrap_or_default().to_owned(),
                        name: block["name"].as_str().unwrap_or_default().to_owned(),
                        args: String::new(),
                        extractor: ActExtractor::new(),
                    },
                    // thinking, redacted_thinking, server tools: not used by Skynet.
                    _ => BlockState::Other,
                };
                self.blocks.push((index, state));
            }
            "content_block_delta" => {
                let index = event["index"].as_u64().unwrap_or(0);
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(text) = delta["text"].as_str() {
                            self.text(text, &mut out);
                        }
                    }
                    Some("input_json_delta") => {
                        let partial = delta["partial_json"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        match self.block(index) {
                            Some(BlockState::Tool {
                                name,
                                args,
                                extractor,
                                ..
                            }) => {
                                args.push_str(&partial);
                                if name == "act" {
                                    for line in extractor.push(&partial) {
                                        out.push(StreamEvent::ActLine(line.text));
                                    }
                                }
                            }
                            Some(BlockState::Computer { args, .. }) => args.push_str(&partial),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = event["index"].as_u64().unwrap_or(0);
                if let Some(position) = self.blocks.iter().position(|(i, _)| *i == index) {
                    let (_, state) = self.blocks.remove(position);
                    match state {
                        BlockState::Tool { id, name, args, .. } => {
                            out.push(StreamEvent::ToolCallDone {
                                id,
                                name,
                                args_json: if args.is_empty() {
                                    "{}".to_owned()
                                } else {
                                    args
                                },
                            });
                        }
                        BlockState::Computer { name, args } => {
                            self.flush_text(&mut out);
                            let input: Value = if args.trim().is_empty() {
                                json!({})
                            } else {
                                serde_json::from_str(&args).unwrap_or_else(|_| json!({}))
                            };
                            for line in crate::computer_use::translate_lines(&name, &input) {
                                out.push(StreamEvent::ActLine(line));
                            }
                        }
                        BlockState::Text => self.flush_text(&mut out),
                        BlockState::Other => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.refused = reason == "refusal";
                    self.stop = Some(match reason {
                        "end_turn" => StopReason::EndTurn,
                        "max_tokens" => StopReason::MaxTokens,
                        "tool_use" => StopReason::ToolUse,
                        "stop_sequence" => StopReason::StopSequence,
                        _ => StopReason::Other,
                    });
                }
                if let Some(output) = u32_at(&event, "/usage/output_tokens") {
                    self.output_tokens = output;
                }
            }
            "message_stop" => {
                self.done = true;
                out.extend(self.finish());
            }
            "error" => {
                let kind = event["error"]["type"].as_str().unwrap_or("");
                let message = event["error"]["message"]
                    .as_str()
                    .unwrap_or("provider error");
                out.push(StreamEvent::Error(match kind {
                    "overloaded_error" => ModelError::Overloaded,
                    "rate_limit_error" => ModelError::RateLimited { retry_after: None },
                    "authentication_error" | "permission_error" => ModelError::Auth,
                    _ => ModelError::other(message),
                }));
            }
            // ping and unknown future events
            _ => {}
        }
        out
    }

    fn text(&mut self, text: &str, out: &mut Vec<StreamEvent>) {
        out.push(StreamEvent::TextDelta(text.to_owned()));
        for line in self.splitter.push(text) {
            if !line.text.trim().is_empty() {
                out.push(StreamEvent::ActLine(line.text));
            }
        }
    }

    fn flush_text(&mut self, out: &mut Vec<StreamEvent>) {
        if let Some(line) = self.splitter.finish() {
            if !line.text.trim().is_empty() {
                out.push(StreamEvent::ActLine(line.text));
            }
        }
    }

    /// Emits usage and `Done` (or the refusal error).
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        self.flush_text(&mut out);
        out.push(StreamEvent::Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            cached_input: self.cached_input,
        });
        if self.refused {
            out.push(StreamEvent::Error(ModelError::other(
                "the model declined this request (stop_reason refusal)",
            )));
        } else {
            out.push(StreamEvent::Done {
                stop_reason: self.stop.unwrap_or(StopReason::EndTurn),
            });
        }
        out
    }
}

impl SseParser for MessagesParser {
    fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        MessagesParser::push(self, data)
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        MessagesParser::finish(self)
    }
}

#[async_trait]
impl ModelAdapter for AnthropicMessages {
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
        let response = send_with_retry(|| self.send(&body), &cancel).await?;
        Ok(turn_stream(
            response,
            MessagesParser::new(),
            cancel,
            started,
            self.first_token_timeout,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use skynet_core::model::Message;

    fn adapter(model: &str) -> AnthropicMessages {
        let caps = Capabilities {
            prompt_cache: PromptCache::Explicit,
            ..Capabilities::default()
        };
        AnthropicMessages::new(
            ModelId(format!("anthropic:{model}")),
            caps,
            "https://api.anthropic.com/v1/",
            model,
            "test-key".to_owned(),
        )
        .unwrap()
    }

    #[test]
    fn body_merges_roles_caches_prefixes_and_never_sends_temperature() {
        let mut req = ChatRequest::simple("rules", "task");
        req.temperature = Some(0.2);
        req.tools = ToolMode::ActTool;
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
        req.cache_hints = vec![CacheBreakpoint::System(0), CacheBreakpoint::Message(0)];
        let body = adapter("claude-sonnet-5-5").build_body(&req);
        assert!(
            body.get("temperature").is_none(),
            "2026-10-21 rejects temperature"
        );
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "two user messages merged");
        let content = messages[0]["content"].as_array().unwrap();
        assert_eq!(content[0]["text"], "task");
        assert_eq!(content[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(content[2]["source"]["data"], "Zm9v");
        assert_eq!(body["tools"][0]["eager_input_streaming"], true);
        assert_eq!(body["tool_choice"]["type"], "auto");
        assert_eq!(body["output_config"]["effort"], "low");
        assert!(
            adapter("claude-haiku-4-5")
                .build_body(&req)
                .get("output_config")
                .is_none()
        );
    }

    #[test]
    fn debug_hides_the_key() {
        assert!(!format!("{:?}", adapter("claude-sonnet-5-5")).contains("test-key"));
    }
}
