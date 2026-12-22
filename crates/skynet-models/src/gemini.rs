//! `Gemini` adapter: `POST {base}/models/{model}:streamGenerateContent?alt=sse`
//! (`docs/04-MODEL-ADAPTERS.md` §4.4), checked against the API reference on 2026-12-16.
//!
//! Each SSE event carries a whole `GenerateContentResponse` chunk. Text parts go through the
//! line splitter; a `functionCall` to `act` arrives with complete `args`, so its lines are
//! emitted when the call arrives. Thought parts are skipped. History is sent back as plain
//! text, so no `thoughtSignature` has to be replayed (a missing signature on a replayed
//! function call would end the turn with `MISSING_THOUGHT_SIGNATURE`).

use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use skynet_core::model::{
    Block, Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId, Role,
    StopReason, StreamEvent, ToolMode,
};
use skynet_ir::LineSplitter;
use tokio_util::sync::CancellationToken;

use crate::b64;
use crate::openai_compat::act_tool_schema;
use crate::transport::{
    FIRST_TOKEN_TIMEOUT, SseParser, http_client, http_error, send_connected, send_with_retry,
    turn_stream,
};

/// Google Gemini adapter.
pub struct Gemini {
    id: ModelId,
    caps: Capabilities,
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
    first_token_timeout: Duration,
}

impl std::fmt::Debug for Gemini {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key is never printed.
        f.debug_struct("Gemini")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Gemini {
    /// An adapter for `model` at `base_url` (e.g. `https://generativelanguage.googleapis.com/v1beta`).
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
            model: model.trim_start_matches("models/").to_owned(),
            api_key,
            first_token_timeout: FIRST_TOKEN_TIMEOUT,
        })
    }

    /// Request body for one turn.
    #[must_use]
    pub fn build_body(&self, req: &ChatRequest) -> Value {
        let mut contents: Vec<Value> = Vec::new();
        for message in &req.messages {
            let role = match message.role {
                Role::Assistant => "model",
                Role::User | Role::Tool => "user",
            };
            let parts = convert_parts(&message.content);
            if parts.is_empty() {
                continue;
            }
            match contents.last_mut() {
                Some(last) if last["role"] == role => {
                    if let Some(existing) = last["parts"].as_array_mut() {
                        existing.extend(parts);
                    }
                }
                _ => contents.push(json!({ "role": role, "parts": parts })),
            }
        }
        let mut generation = json!({ "maxOutputTokens": req.max_output_tokens });
        if let Some(t) = req.temperature {
            generation["temperature"] = json!(t);
        }
        if !req.stop.is_empty() {
            generation["stopSequences"] = json!(req.stop);
        }
        if thinks_by_default(&self.model) {
            generation["thinkingConfig"] = json!({ "thinkingLevel": "low" });
        }
        let mut body = json!({ "contents": contents, "generationConfig": generation });
        let system: Vec<Value> = req
            .system
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(json!({ "text": t })),
                _ => None,
            })
            .collect();
        if !system.is_empty() {
            body["systemInstruction"] = json!({ "parts": system });
        }
        if req.tools == ToolMode::ActTool {
            body["tools"] = json!([{ "functionDeclarations": [{
                "name": "act",
                "description": "Run one or more UI actions in order. Prefer element actions (eN) over pixel actions.",
                "parameters": act_tool_schema(),
            }]}]);
            body["toolConfig"] = json!({ "functionCallingConfig": { "mode": "AUTO" } });
        }
        if req.tools == ToolMode::NativeComputerUse {
            // FR-33: Gemini's own computer-use actions, translated to IR lines.
            body["tools"] = json!([{ "computerUse": {
                "environment": crate::computer_use::GEMINI_ENVIRONMENT
            } }]);
        }
        body
    }

    async fn send(&self, body: &Value) -> Result<reqwest::Response, ModelError> {
        let request = self
            .client
            .post(format!(
                "{}/models/{}:streamGenerateContent?alt=sse",
                self.base_url, self.model
            ))
            .header("x-goog-api-key", &self.api_key)
            .json(body);
        let response = send_connected(request).await?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(http_error(response).await)
        }
    }
}

fn convert_parts(blocks: &[Block]) -> Vec<Value> {
    blocks
        .iter()
        .map(|block| match block {
            Block::Text(text) => json!({ "text": text }),
            Block::Image { mime, data, .. } => {
                json!({ "inlineData": { "mimeType": mime, "data": b64::encode(data) } })
            }
            // Function calls/results are replayed as text: no thought signature is needed then.
            Block::ToolCall {
                name, args_json, ..
            } => {
                json!({ "text": format!("[called {name} {args_json}]") })
            }
            Block::ToolResult { content, .. } => json!({ "text": content }),
        })
        .collect()
}

/// Turns `GenerateContentResponse` chunks into [`StreamEvent`]s.
#[derive(Debug, Default)]
pub struct GeminiParser {
    splitter: LineSplitter,
    usage: Option<(u32, u32, u32)>,
    stop: Option<StopReason>,
    blocked: Option<String>,
    calls: u32,
    done: bool,
    /// Size of the screenshot sent with a native computer-use request (FR-33): Gemini's
    /// computer-use coordinates are normalized to 0–999 and scaled to it.
    computer_frame: Option<(u32, u32)>,
    computer_use: bool,
}

impl GeminiParser {
    /// A fresh parser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            splitter: LineSplitter::new(),
            ..Self::default()
        }
    }

    /// Translates Gemini computer-use calls to IR lines, scaled to `frame` (width, height).
    #[must_use]
    pub fn with_computer_use(mut self, frame: Option<(u32, u32)>) -> Self {
        self.computer_use = true;
        self.computer_frame = frame;
        self
    }

    /// Feeds one SSE `data` payload (one response chunk).
    pub fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            out.push(StreamEvent::Error(ModelError::other(
                "the provider sent malformed JSON",
            )));
            return out;
        };
        if let Some(err) = chunk.get("error") {
            let message = err["message"].as_str().unwrap_or("provider error");
            out.push(StreamEvent::Error(match err["code"].as_u64() {
                Some(429) => ModelError::RateLimited { retry_after: None },
                Some(401 | 403) => ModelError::Auth,
                Some(500 | 503) => ModelError::Overloaded,
                _ => ModelError::other(message),
            }));
            return out;
        }
        if let Some(reason) = chunk
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
        {
            self.blocked = Some(reason.to_owned());
        }
        if let Some(candidate) = chunk.get("candidates").and_then(|c| c.get(0)) {
            let parts = candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for part in &parts {
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    out.push(StreamEvent::TextDelta(text.to_owned()));
                    for line in self.splitter.push(text) {
                        if !line.text.trim().is_empty() {
                            out.push(StreamEvent::ActLine(line.text));
                        }
                    }
                }
                if let Some(call) = part.get("functionCall") {
                    self.function_call(call, &mut out);
                }
            }
            if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
                self.stop = Some(match reason {
                    "STOP" if self.calls > 0 => StopReason::ToolUse,
                    "STOP" => StopReason::EndTurn,
                    "MAX_TOKENS" => StopReason::MaxTokens,
                    _ => StopReason::Other,
                });
                if matches!(
                    reason,
                    "SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII"
                ) {
                    self.blocked = Some(reason.to_owned());
                }
            }
        }
        if let Some(usage) = chunk.get("usageMetadata") {
            let n = |key: &str| {
                usage
                    .get(key)
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0)
            };
            self.usage = Some((
                n("promptTokenCount"),
                n("candidatesTokenCount") + n("thoughtsTokenCount"),
                n("cachedContentTokenCount"),
            ));
        }
        out
    }

    fn function_call(&mut self, call: &Value, out: &mut Vec<StreamEvent>) {
        self.calls += 1;
        let name = call["name"].as_str().unwrap_or_default().to_owned();
        let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
        if self.computer_use && name != "act" {
            let lines = match self.computer_frame {
                Some(frame) => crate::computer_use::translate_gemini_lines(&name, &args, frame),
                None if matches!(name.as_str(), "take_screenshot" | "wait" | "wait_5_seconds") => {
                    crate::computer_use::translate_gemini_lines(&name, &args, (1, 1))
                }
                None => vec![format!(
                    "computer.{name} (no screenshot was sent; use look first)"
                )],
            };
            out.extend(lines.into_iter().map(StreamEvent::ActLine));
            return;
        }
        if name == "act" {
            match &args["lines"] {
                Value::Array(lines) => {
                    for line in lines.iter().filter_map(Value::as_str) {
                        out.push(StreamEvent::ActLine(line.to_owned()));
                    }
                }
                Value::String(text) => {
                    for line in text.lines().filter(|l| !l.trim().is_empty()) {
                        out.push(StreamEvent::ActLine(line.to_owned()));
                    }
                }
                _ => {}
            }
        }
        out.push(StreamEvent::ToolCallDone {
            id: call["id"]
                .as_str()
                .map_or_else(|| format!("call-{}", self.calls), str::to_owned),
            name,
            args_json: args.to_string(),
        });
    }

    /// Flushes text, emits usage and `Done` (or the block error).
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        self.done = true;
        if let Some(line) = self.splitter.finish() {
            if !line.text.trim().is_empty() {
                out.push(StreamEvent::ActLine(line.text));
            }
        }
        if let Some((input, output, cached)) = self.usage {
            out.push(StreamEvent::Usage {
                input,
                output,
                cached_input: cached,
            });
        }
        if let Some(reason) = &self.blocked {
            out.push(StreamEvent::Error(ModelError::other(&format!(
                "the model declined this request ({reason})"
            ))));
        } else {
            out.push(StreamEvent::Done {
                stop_reason: self.stop.unwrap_or(StopReason::EndTurn),
            });
        }
        out
    }
}

impl SseParser for GeminiParser {
    fn push(&mut self, data: &str) -> Vec<StreamEvent> {
        GeminiParser::push(self, data)
    }

    /// Gemini has no end marker; the stream simply closes.
    fn is_done(&self) -> bool {
        self.done
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        GeminiParser::finish(self)
    }
}

#[async_trait]
impl ModelAdapter for Gemini {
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
        let mut parser = GeminiParser::new();
        if req.tools == ToolMode::NativeComputerUse {
            parser = parser.with_computer_use(last_image_size(&req));
        }
        Ok(turn_stream(
            response,
            parser,
            cancel,
            started,
            self.first_token_timeout,
        ))
    }
}

/// Width and height of the newest image in the request (the screenshot the model sees).
fn last_image_size(req: &ChatRequest) -> Option<(u32, u32)> {
    req.messages.iter().rev().find_map(|message| {
        message.content.iter().rev().find_map(|block| match block {
            Block::Image { width, height, .. } if *width > 0 && *height > 0 => {
                Some((*width, *height))
            }
            _ => None,
        })
    })
}

/// Gemini 3 and 4 think at `medium` or `high` unless told otherwise. `low` is the lowest
/// level all of them accept (3.8 Flash rejects `minimal`); the Lite models already default to
/// `minimal`, and 2.5 models predate the setting (docs, 2026-12).
fn thinks_by_default(model: &str) -> bool {
    ["gemini-3", "gemini-4", "gemini-helium"]
        .iter()
        .any(|p| model.starts_with(p))
        && !model.contains("lite")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_lowered_only_where_it_is_high_by_default() {
        for model in ["gemini-3.8-flash", "gemini-4-carbon", "gemini-helium"] {
            assert!(thinks_by_default(model), "{model}");
        }
        for model in ["gemini-3.5-flash-lite", "gemini-2.5-flash", "gemini-x"] {
            assert!(!thinks_by_default(model), "{model}");
        }
    }
    use bytes::Bytes;
    use skynet_core::model::Message;

    #[test]
    fn body_uses_gemini_roles_parts_and_tools() {
        let adapter = Gemini::new(
            ModelId("gemini:gemini-x".to_owned()),
            Capabilities::default(),
            "https://generativelanguage.googleapis.com/v1beta/",
            "models/gemini-x",
            "k".to_owned(),
        )
        .unwrap();
        let mut req = ChatRequest::simple("rules", "task");
        req.tools = ToolMode::ActTool;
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
        let body = adapter.build_body(&req);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "rules");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(
            body["contents"][2]["parts"][1]["inlineData"]["data"],
            "Zm9v"
        );
        assert_eq!(body["tools"][0]["functionDeclarations"][0]["name"], "act");
        assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 1024);
        assert_eq!(adapter.model, "gemini-x");
    }
}
