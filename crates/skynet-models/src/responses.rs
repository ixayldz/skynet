//! `OpenAiResponses` adapter: `POST {base}/responses` with SSE (`docs/04-MODEL-ADAPTERS.md`
//! §4.3). Event names and item fields were checked against the current reference on
//! 2026-12-16 (`response.output_text.delta`, `response.completed`, `response.incomplete`,
//! `response.failed`, `error`; function-call items with `call_id`, `name`, `arguments`).
//! The argument delta events (`response.output_item.added`,
//! `response.function_call_arguments.delta` with `item_id`/`output_index`/`delta`) follow the
//! long-standing shape; the reference page was too large to confirm them line by line.
//! Requests set `store: false` so conversations are not kept on the provider.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use skynet_core::model::{
    Block, Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId, Role,
    StopReason, StreamEvent, ToolMode,
};
use skynet_ir::{ActExtractor, LineSplitter};
use tokio_util::sync::CancellationToken;

use crate::b64;
use crate::openai_compat::act_tool_schema;
use crate::transport::{
    FIRST_TOKEN_TIMEOUT, SseParser, http_client, http_error, send_connected, send_with_retry,
    turn_stream,
};

/// `OpenAI` Responses adapter.
pub struct OpenAiResponses {
    id: ModelId,
    caps: Capabilities,
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
    first_token_timeout: Duration,
}

impl std::fmt::Debug for OpenAiResponses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key is never printed.
        f.debug_struct("OpenAiResponses")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl OpenAiResponses {
    /// An adapter for `model` at `base_url` (e.g. `https://api.openai.com/v1`).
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

    /// Request body for one turn.
    #[must_use]
    pub fn build_body(&self, req: &ChatRequest) -> Value {
        let instructions: Vec<&str> = req
            .system
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let mut input = Vec::new();
        for message in &req.messages {
            input.extend(convert_message(message.role, &message.content));
        }
        let mut body = json!({
            "model": self.model,
            "input": input,
            "stream": true,
            "store": false,
            "max_output_tokens": req.max_output_tokens,
        });
        if !instructions.is_empty() {
            body["instructions"] = json!(instructions.join("\n\n"));
        }
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if reasons(&self.model) {
            // The default is `medium`: slow, and reasoning counts toward `max_output_tokens`.
            body["reasoning"] = json!({ "effort": "low" });
        }
        if req.tools == ToolMode::ActTool {
            body["tools"] = json!([{
                "type": "function",
                "name": "act",
                "description": "Run one or more UI actions in order. Prefer element actions (eN) over pixel actions.",
                "parameters": act_tool_schema(),
                "strict": false,
            }]);
            body["tool_choice"] = json!("auto");
        }
        if req.tools == ToolMode::NativeComputerUse {
            // FR-33: OpenAI's GA computer tool; each `computer_call` is translated to IR lines.
            body["tools"] = json!([{ "type": crate::computer_use::OPENAI_COMPUTER_TOOL }]);
        }
        body
    }

    async fn send(&self, body: &Value) -> Result<reqwest::Response, ModelError> {
        let request = self
            .client
            .post(format!("{}/responses", self.base_url))
            .bearer_auth(&self.api_key)
            .header("accept", "text/event-stream")
            .json(body);
        let response = send_connected(request).await?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(http_error(response).await)
        }
    }
}

fn convert_message(role: Role, blocks: &[Block]) -> Vec<Value> {
    let mut out = Vec::new();
    let role_name = match role {
        Role::Assistant => "assistant",
        Role::User | Role::Tool => "user",
    };
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            Block::Text(text) => {
                let kind = if role == Role::Assistant {
                    "output_text"
                } else {
                    "input_text"
                };
                parts.push(json!({ "type": kind, "text": text }));
            }
            Block::Image { mime, data, .. } => parts.push(json!({
                "type": "input_image",
                "image_url": format!("data:{mime};base64,{}", b64::encode(data)),
            })),
            Block::ToolCall {
                id,
                name,
                args_json,
            } => out.push(json!({
                "type": "function_call", "call_id": id, "name": name, "arguments": args_json
            })),
            Block::ToolResult { id, content, .. } => out.push(json!({
                "type": "function_call_output", "call_id": id, "output": content
            })),
        }
    }
    if !parts.is_empty() {
        out.insert(
            0,
            json!({ "type": "message", "role": role_name, "content": parts }),
        );
    }
    out
}

#[derive(Debug)]
struct CallState {
    item_id: String,
    call_id: String,
    name: String,
    args: String,
    extractor: ActExtractor,
}

/// Turns Responses API stream events into [`StreamEvent`]s.
#[derive(Debug, Default)]
pub struct ResponsesParser {
    splitter: LineSplitter,
    calls: Vec<CallState>,
    done: bool,
}

impl ResponsesParser {
    /// A fresh parser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            splitter: LineSplitter::new(),
            ..Self::default()
        }
    }

    fn call_mut(&mut self, item_id: &str) -> Option<&mut CallState> {
        self.calls.iter_mut().find(|c| c.item_id == item_id)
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
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.output_text.delta" => {
                if let Some(text) = event["delta"].as_str() {
                    out.push(StreamEvent::TextDelta(text.to_owned()));
                    for line in self.splitter.push(text) {
                        if !line.text.trim().is_empty() {
                            out.push(StreamEvent::ActLine(line.text));
                        }
                    }
                }
            }
            "response.output_item.added" => {
                let item = &event["item"];
                if item["type"] == "function_call" {
                    self.calls.push(CallState {
                        item_id: item["id"].as_str().unwrap_or_default().to_owned(),
                        call_id: item["call_id"].as_str().unwrap_or_default().to_owned(),
                        name: item["name"].as_str().unwrap_or_default().to_owned(),
                        args: String::new(),
                        extractor: ActExtractor::new(),
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                let item_id = event["item_id"].as_str().unwrap_or_default().to_owned();
                let delta = event["delta"].as_str().unwrap_or_default().to_owned();
                if let Some(call) = self.call_mut(&item_id) {
                    call.args.push_str(&delta);
                    if call.name == "act" {
                        for line in call.extractor.push(&delta) {
                            out.push(StreamEvent::ActLine(line.text));
                        }
                    }
                }
            }
            "response.output_item.done" if event["item"]["type"] == "computer_call" => {
                for line in crate::computer_use::translate_openai_lines(&event["item"]) {
                    out.push(StreamEvent::ActLine(line));
                }
            }
            "response.completed" | "response.incomplete" => {
                self.done = true;
                out.extend(self.close(&event["response"]));
            }
            "response.failed" => {
                self.done = true;
                let message = event
                    .pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("the response failed");
                out.push(StreamEvent::Error(error_for(
                    event
                        .pointer("/response/error/code")
                        .and_then(Value::as_str),
                    message,
                )));
            }
            "error" => {
                self.done = true;
                let message = event["message"].as_str().unwrap_or("provider error");
                out.push(StreamEvent::Error(error_for(
                    event["code"].as_str(),
                    message,
                )));
            }
            _ => {}
        }
        out
    }

    fn close(&mut self, response: &Value) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if let Some(line) = self.splitter.finish() {
            if !line.text.trim().is_empty() {
                out.push(StreamEvent::ActLine(line.text));
            }
        }
        let had_calls = !self.calls.is_empty();
        for call in std::mem::take(&mut self.calls) {
            out.push(StreamEvent::ToolCallDone {
                id: call.call_id,
                name: call.name,
                args_json: call.args,
            });
        }
        let n = |path: &str| {
            response
                .pointer(path)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        };
        if let Some(input) = n("/usage/input_tokens") {
            out.push(StreamEvent::Usage {
                input,
                output: n("/usage/output_tokens").unwrap_or(0),
                cached_input: n("/usage/input_tokens_details/cached_tokens").unwrap_or(0),
            });
        }
        let stop = match response
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
        {
            Some("max_output_tokens") => StopReason::MaxTokens,
            Some(_) => StopReason::Other,
            None if had_calls => StopReason::ToolUse,
            None => StopReason::EndTurn,
        };
        out.push(StreamEvent::Done { stop_reason: stop });
        out
    }
}

fn error_for(code: Option<&str>, message: &str) -> ModelError {
    match code {
        Some("rate_limit_exceeded") => ModelError::RateLimited { retry_after: None },
        Some("server_error" | "server_is_overloaded") => ModelError::Overloaded,
        Some("context_length_exceeded") => ModelError::ContextTooLong,
        Some("invalid_api_key") => ModelError::Auth,
        _ => ModelError::other(message),
    }
}

impl SseParser for ResponsesParser {
    fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        ResponsesParser::push(self, data)
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        self.done = true;
        self.close(&Value::Null)
    }
}

#[async_trait]
impl ModelAdapter for OpenAiResponses {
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
            ResponsesParser::new(),
            cancel,
            started,
            self.first_token_timeout,
        ))
    }
}

/// GPT-5 and GPT-6 models reason; all of them accept `effort: low` (docs, 2026-12). Older
/// models reject the field.
fn reasons(model: &str) -> bool {
    ["gpt-5", "gpt-6"].iter().any(|p| model.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_models_get_low_effort() {
        for model in ["gpt-6.1-terra", "gpt-6-luna", "gpt-6.2-sol", "gpt-5.4-mini"] {
            assert!(reasons(model), "{model}");
        }
        assert!(!reasons("gpt-4.1"));
    }
    use skynet_core::model::Message;

    #[test]
    fn body_uses_instructions_input_items_and_no_storage() {
        let adapter = OpenAiResponses::new(
            ModelId("openai:m".to_owned()),
            Capabilities::default(),
            "https://api.openai.com/v1/",
            "m",
            "k".to_owned(),
        )
        .unwrap();
        let mut req = ChatRequest::simple("rules", "task");
        req.tools = ToolMode::ActTool;
        req.messages.push(Message::assistant_text("focus e4"));
        let body = adapter.build_body(&req);
        assert_eq!(body["instructions"], "rules");
        assert_eq!(body["store"], false);
        assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(body["input"][1]["role"], "assistant");
        assert_eq!(body["input"][1]["content"][0]["type"], "output_text");
        assert_eq!(body["tools"][0]["name"], "act");
        assert_eq!(body["tools"][0]["strict"], false);
    }
}
