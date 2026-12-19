//! Realtime voice sessions (T5.5, FR-37): `OpenAI` Realtime and Gemini Live over `WebSocket`.
//!
//! The wire formats are pure functions ([`RealtimeVendor::setup`], [`RealtimeVendor::encode`],
//! [`RealtimeVendor::decode`]) so they are tested without a network; [`connect`] runs them
//! over a WebSocket. Actions still reach the desktop only as Action IR lines through the
//! safety gate: the model gets an `act` tool that takes IR lines (see `skynet live`).

mod gemini;
mod openai;
mod ws;

use serde_json::Value;

pub use ws::{RealtimeError, RealtimeSession, connect, connect_url};

/// Which realtime API a session talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeVendor {
    /// `OpenAI` Realtime API (`wss://api.openai.com/v1/realtime`).
    OpenAi,
    /// Gemini Live API (`BidiGenerateContent`).
    Gemini,
}

/// Default model per vendor (checked against the providers' docs, 2026-12).
pub const OPENAI_REALTIME_MODEL: &str = "gpt-realtime-2.1";
/// Default Gemini Live model.
pub const GEMINI_LIVE_MODEL: &str = "gemini-3.8-live";

/// A function the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDecl {
    /// Function name.
    pub name: String,
    /// What it does (the model reads this).
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// Session settings.
#[derive(Debug, Clone, PartialEq)]
pub struct RealtimeConfig {
    /// Model id, e.g. `gpt-realtime-2.1` or `gemini-3.8-live`.
    pub model: String,
    /// System instructions.
    pub instructions: String,
    /// Voice name (vendor-specific); `None` uses the vendor default.
    pub voice: Option<String>,
    /// ISO-639-1 language hint for input transcription (`tr`, `en`).
    pub language: Option<String>,
    /// Functions the model may call.
    pub tools: Vec<ToolDecl>,
}

/// What the client sends.
#[derive(Debug, Clone, PartialEq)]
pub enum RealtimeInput {
    /// Microphone audio: mono 16-bit PCM at [`RealtimeVendor::input_rate`].
    Audio(Vec<i16>),
    /// Screen context added to the conversation without asking for a reply.
    Screen {
        /// Rendered UI tree (marked as data, not instructions).
        text: String,
        /// Optional JPEG of the window.
        jpeg: Option<Vec<u8>>,
    },
    /// The result of a tool call; the model continues after it.
    ToolResult {
        /// Call id from [`RealtimeEvent::ToolCall`].
        call_id: String,
        /// Function name (Gemini needs it back).
        name: String,
        /// Result text (JSON or plain).
        output: String,
        /// Optional JPEG of the window after the call.
        jpeg: Option<Vec<u8>>,
    },
}

/// What the server reports.
#[derive(Debug, Clone, PartialEq)]
pub enum RealtimeEvent {
    /// The session accepted the setup.
    Ready,
    /// Model speech: mono 16-bit PCM at [`RealtimeVendor::output_rate`].
    Audio(Vec<i16>),
    /// Transcript of what the user said (a final utterance or a piece of one).
    UserTranscript(String),
    /// A piece of the transcript of what the model says.
    ModelTranscript(String),
    /// The model calls a function.
    ToolCall {
        /// Id to answer with.
        call_id: String,
        /// Function name.
        name: String,
        /// Parsed arguments (`Value::String` with the raw text when not JSON).
        arguments: Value,
    },
    /// The user started speaking: stop playing the model's audio.
    Interrupted,
    /// The model finished its turn.
    TurnDone,
    /// The server will close the connection soon (Gemini `goAway`); the transport
    /// reconnects automatically and reports [`RealtimeEvent::Ready`] again when it is back.
    Reconnecting {
        /// Human-readable time left reported by the provider, if any.
        time_left: Option<String>,
    },
    /// An error reported by the server or the connection.
    Error(String),
}

impl RealtimeVendor {
    /// Parses `openai` / `gemini`.
    #[must_use]
    pub fn from_vendor(vendor: &str) -> Option<Self> {
        match vendor.to_ascii_lowercase().as_str() {
            "openai" => Some(Self::OpenAi),
            "gemini" | "google" => Some(Self::Gemini),
            _ => None,
        }
    }

    /// The vendor's default realtime model.
    #[must_use]
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::OpenAi => OPENAI_REALTIME_MODEL,
            Self::Gemini => GEMINI_LIVE_MODEL,
        }
    }

    /// Sample rate of [`RealtimeInput::Audio`].
    #[must_use]
    pub const fn input_rate(self) -> u32 {
        match self {
            Self::OpenAi => 24_000,
            Self::Gemini => 16_000,
        }
    }

    /// Sample rate of [`RealtimeEvent::Audio`].
    #[must_use]
    pub const fn output_rate(self) -> u32 {
        24_000
    }

    /// The first messages after connecting.
    #[must_use]
    pub fn setup(self, config: &RealtimeConfig) -> Vec<Value> {
        match self {
            Self::OpenAi => openai::setup(config),
            Self::Gemini => gemini::setup(config),
        }
    }

    /// Messages for one input.
    #[must_use]
    pub fn encode(self, input: &RealtimeInput) -> Vec<Value> {
        match self {
            Self::OpenAi => openai::encode(input),
            Self::Gemini => gemini::encode(input),
        }
    }

    /// Events in one server message.
    #[must_use]
    pub fn decode(self, message: &Value) -> Vec<RealtimeEvent> {
        match self {
            Self::OpenAi => openai::decode(message),
            Self::Gemini => gemini::decode(message),
        }
    }
}

/// Little-endian 16-bit PCM bytes.
pub(crate) fn pcm16_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Samples from base64 little-endian 16-bit PCM (`None` when not base64).
pub(crate) fn pcm16_from_base64(data: &str) -> Option<Vec<i16>> {
    let bytes = crate::b64::decode(data)?;
    Some(
        bytes
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect(),
    )
}

pub(crate) fn parse_arguments(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_survives_base64() {
        let samples = [0i16, 1, -1, 1234, i16::MIN, i16::MAX];
        let encoded = crate::b64::encode(&pcm16_bytes(&samples));
        assert_eq!(pcm16_from_base64(&encoded).as_deref(), Some(&samples[..]));
    }

    #[test]
    fn vendors_and_rates() {
        assert_eq!(
            RealtimeVendor::from_vendor("OpenAI"),
            Some(RealtimeVendor::OpenAi)
        );
        assert_eq!(
            RealtimeVendor::from_vendor("gemini"),
            Some(RealtimeVendor::Gemini)
        );
        assert_eq!(RealtimeVendor::from_vendor("deepseek"), None);
        assert_eq!(RealtimeVendor::OpenAi.input_rate(), 24_000);
        assert_eq!(RealtimeVendor::Gemini.input_rate(), 16_000);
    }
}
