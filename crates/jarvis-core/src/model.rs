//! Canonical model request/response types and the [`ModelAdapter`] trait
//! (`docs/04-MODEL-ADAPTERS.md` §2, §7).
//!
//! Every adapter turns a [`ChatRequest`] into a stream of [`StreamEvent`]s and must emit
//! [`StreamEvent::ActLine`] for every complete action line, whether the model wrote the
//! line grammar as text or called the JSON `act` tool.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::redact::redact;

/// A model identity: the provider string it was created from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelId(pub String);

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How the model returns actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolMode {
    /// One JSON tool `act { lines: [string] }` (`docs/03-ACTION-IR.md` §4).
    ActTool,
    /// Plain text in the line grammar.
    LineGrammar,
    /// The vendor's native computer-use tool (Phase 4).
    NativeComputerUse,
}

/// Prompt caching style of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptCache {
    /// No caching.
    None,
    /// The provider caches stable prefixes automatically.
    Auto,
    /// Explicit cache markers on blocks (Anthropic `cache_control`).
    Explicit,
}

/// Whether a model accepts images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Vision {
    /// Images are accepted.
    Yes,
    /// Text only; the planner gets the UI tree only.
    No,
    /// Unknown: probe on first use and cache the answer.
    Probe,
}

/// What a model can do (`docs/04-MODEL-ADAPTERS.md` §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// Image input.
    pub vision: Vision,
    /// Action output style.
    pub tool_mode: ToolMode,
    /// Prompt caching style.
    pub prompt_cache: PromptCache,
    /// Longest image edge to send.
    pub image_max_edge: u32,
    /// Output token cap per turn.
    pub max_output_tokens: u32,
    /// Token streaming support.
    pub streaming: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            vision: Vision::Yes,
            tool_mode: ToolMode::LineGrammar,
            prompt_cache: PromptCache::None,
            image_max_edge: 1280,
            max_output_tokens: 1024,
            streaming: true,
        }
    }
}

/// Message author.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The user (observations, task text).
    User,
    /// The model's earlier turns.
    Assistant,
    /// Tool results.
    Tool,
}

/// One piece of message content.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// Text.
    Text(String),
    /// An encoded image.
    Image {
        /// `image/jpeg` or `image/png`.
        mime: &'static str,
        /// Encoded bytes.
        data: Bytes,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// A tool call the assistant made.
    ToolCall {
        /// Call id.
        id: String,
        /// Tool name (`act`).
        name: String,
        /// JSON arguments.
        args_json: String,
    },
    /// The result returned for a tool call.
    ToolResult {
        /// Id of the call this answers.
        id: String,
        /// Result text.
        content: String,
        /// The call failed.
        is_error: bool,
    },
}

/// One chat message.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Author.
    pub role: Role,
    /// Content blocks in order.
    pub content: Vec<Block>,
}

impl Message {
    /// A user message with one text block.
    #[must_use]
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Block::Text(text.into())],
        }
    }

    /// An assistant message with one text block.
    #[must_use]
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![Block::Text(text.into())],
        }
    }
}

/// A prefix position after which the prompt is stable (for prompt caching).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBreakpoint {
    /// After system block `n` (0-based).
    System(usize),
    /// After message `n` (0-based).
    Message(usize),
}

/// One model turn request.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// System blocks; static prefix first (`docs/04-MODEL-ADAPTERS.md` §6).
    pub system: Vec<Block>,
    /// Conversation so far; the newest observation is last.
    pub messages: Vec<Message>,
    /// How actions come back.
    pub tools: ToolMode,
    /// Output token cap.
    pub max_output_tokens: u32,
    /// Sampling temperature, if set.
    pub temperature: Option<f32>,
    /// Stop sequences.
    pub stop: Vec<String>,
    /// Stable-prefix markers.
    pub cache_hints: Vec<CacheBreakpoint>,
}

impl ChatRequest {
    /// A request with one system text and one user text, in line-grammar mode.
    #[must_use]
    pub fn simple(system: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            system: vec![Block::Text(system.into())],
            messages: vec![Message::user_text(user)],
            tools: ToolMode::LineGrammar,
            max_output_tokens: 1024,
            temperature: None,
            stop: Vec::new(),
            cache_hints: Vec::new(),
        }
    }
}

/// Why the model stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Finished normally.
    EndTurn,
    /// Hit the output token cap.
    MaxTokens,
    /// Called a tool.
    ToolUse,
    /// Hit a stop sequence.
    StopSequence,
    /// Anything else.
    Other,
}

/// Model failures (`docs/04-MODEL-ADAPTERS.md` §2). Messages are redacted on creation
/// paths that take free text ([`ModelError::bad_request`], [`ModelError::network`],
/// [`ModelError::other`]).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModelError {
    /// The key is missing or rejected.
    #[error("the API key is missing or was rejected")]
    Auth,
    /// Too many requests.
    #[error("rate limited by the provider")]
    RateLimited {
        /// Suggested wait.
        retry_after: Option<Duration>,
    },
    /// The provider is overloaded.
    #[error("the provider is overloaded")]
    Overloaded,
    /// The request was invalid.
    #[error("bad request: {0}")]
    BadRequest(String),
    /// The prompt is too long for the model.
    #[error("the prompt is too long for this model")]
    ContextTooLong,
    /// Network failure.
    #[error("network error: {0}")]
    Network(String),
    /// No answer in time.
    #[error("the model did not answer in time")]
    Timeout,
    /// Cancelled (kill switch, barge-in, new task).
    #[error("cancelled")]
    Cancelled,
    /// Anything else.
    #[error("{0}")]
    Other(String),
}

impl ModelError {
    /// A redacted [`ModelError::BadRequest`].
    #[must_use]
    pub fn bad_request(message: &str) -> Self {
        Self::BadRequest(redact(message))
    }

    /// A redacted [`ModelError::Network`].
    #[must_use]
    pub fn network(message: &str) -> Self {
        Self::Network(redact(message))
    }

    /// A redacted [`ModelError::Other`].
    #[must_use]
    pub fn other(message: &str) -> Self {
        Self::Other(redact(message))
    }

    /// Errors worth one retry when no action of the turn was dispatched (§5).
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Network(_) | Self::Overloaded | Self::RateLimited { .. }
        )
    }
}

/// One event of a streamed model turn.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Free text.
    TextDelta(String),
    /// One complete action line (what the brain consumes).
    ActLine(String),
    /// A finished tool call.
    ToolCallDone {
        /// Call id.
        id: String,
        /// Tool name.
        name: String,
        /// Complete JSON arguments.
        args_json: String,
    },
    /// Token usage.
    Usage {
        /// Input tokens.
        input: u32,
        /// Output tokens.
        output: u32,
        /// Input tokens served from the prompt cache.
        cached_input: u32,
    },
    /// The turn ended.
    Done {
        /// Why.
        stop_reason: StopReason,
    },
    /// The turn failed.
    Error(ModelError),
}

/// A streamed model turn.
pub type EventStream = BoxStream<'static, StreamEvent>;

/// Model-agnostic adapter (`docs/04-MODEL-ADAPTERS.md` §2).
#[async_trait]
pub trait ModelAdapter: Send + Sync {
    /// Provider string this adapter was built from.
    fn id(&self) -> &ModelId;

    /// Capabilities from the registry.
    fn caps(&self) -> &Capabilities;

    /// Starts one turn. Cancelling `cancel` ends the stream immediately.
    ///
    /// # Errors
    /// Returns [`ModelError`] when the request cannot be started; errors after the
    /// stream started arrive as [`StreamEvent::Error`].
    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ModelError>;

    /// Opens a connection or primes caches early (optional).
    ///
    /// # Errors
    /// Returns [`ModelError`] when warming fails; callers may ignore it.
    async fn warm(&self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_text_errors_are_redacted() {
        let err = ModelError::bad_request("bad key sk-proj-AbCdEf1234567890GhIjKl");
        assert!(!err.to_string().contains("AbCdEf"));
        assert!(ModelError::network("x").is_retryable());
        assert!(ModelError::Overloaded.is_retryable());
        assert!(!ModelError::Auth.is_retryable());
    }

    #[test]
    fn simple_request_shape() {
        let req = ChatRequest::simple("sys", "hi");
        assert_eq!(req.system, vec![Block::Text("sys".to_owned())]);
        assert_eq!(req.messages[0].role, Role::User);
        assert_eq!(req.tools, ToolMode::LineGrammar);
    }
}
