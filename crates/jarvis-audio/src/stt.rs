//! Speech to text (`docs/08-AUDIO.md` §3): the [`Stt`] trait and the OpenAI-compatible
//! adapter (`POST {base}/audio/transcriptions` with a WAV of the utterance, final only).

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::mic::SAMPLE_RATE;
use crate::wav::encode_wav;

/// Longest utterance sent in one request (also keeps uploads small: 120 s ≈ 3.8 MB WAV).
pub const MAX_UTTERANCE_SECONDS: usize = 120;
/// Whole-request timeout.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Language of the speech, from the `language` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LangHint {
    /// Let the service detect it (short Turkish phrases are often misdetected).
    Auto,
    /// Turkish.
    Tr,
    /// English.
    En,
}

impl LangHint {
    /// ISO-639-1 code, or `None` for auto-detection.
    #[must_use]
    pub const fn code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Tr => Some("tr"),
            Self::En => Some("en"),
        }
    }

    /// Parses `auto`, `tr` or `en` (case-insensitive); anything else is `Auto`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "tr" | "tr-tr" | "turkish" => Self::Tr,
            "en" | "en-us" | "en-gb" | "english" => Self::En,
            _ => Self::Auto,
        }
    }
}

/// Transcript events of one utterance.
#[derive(Debug, Clone, PartialEq)]
pub enum SttEvent {
    /// Text so far (streaming adapters only).
    Partial(String),
    /// The final transcript.
    Final {
        /// Transcribed text.
        text: String,
        /// Detected or hinted language code (`tr`, `en`, …), or `auto` when unknown.
        lang: String,
        /// 0..1; `1.0` when the service reports no confidence.
        confidence: f32,
    },
    /// Transcription failed; the message never contains the API key.
    Error(String),
}

/// One utterance being transcribed: push 16 kHz mono audio into `audio_tx`, drop it when
/// the user stops speaking, then read `events` (ends with `Final` or `Error`).
pub struct SttSession {
    /// Audio chunks (16 kHz mono f32).
    pub audio_tx: mpsc::Sender<Vec<f32>>,
    /// Transcript events.
    pub events: mpsc::Receiver<SttEvent>,
}

/// STT errors when starting a session.
#[derive(Debug, thiserror::Error)]
pub enum SttError {
    /// The adapter is misconfigured.
    #[error("speech recognition is not configured: {0}")]
    Config(String),
}

/// Speech-to-text adapter.
#[async_trait]
pub trait Stt: Send + Sync {
    /// Starts an utterance; see [`SttSession`].
    ///
    /// # Errors
    /// Fails when the adapter cannot start (for example a bad configuration).
    async fn start(&self, lang: LangHint) -> Result<SttSession, SttError>;
}

/// `POST {base}/audio/transcriptions` (`OpenAI`, Groq, local `faster-whisper` servers, …).
#[derive(Clone)]
pub struct OpenAiCompatibleStt {
    client: reqwest::Client,
    base_url: String,
    model: String,
    key: Option<String>,
}

impl std::fmt::Debug for OpenAiCompatibleStt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatibleStt")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("key", &self.key.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct TranscriptionJson {
    text: String,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    languages: Vec<DetectedLanguage>,
}

#[derive(Deserialize)]
struct DetectedLanguage {
    code: String,
}

impl OpenAiCompatibleStt {
    /// An adapter for `model` at `base_url` (e.g. `https://api.openai.com/v1`); `key` is
    /// sent as a Bearer token when present (local servers usually need none).
    ///
    /// # Errors
    /// Fails when the HTTP client cannot be built or the base URL is empty.
    pub fn new(base_url: &str, model: &str, key: Option<String>) -> Result<Self, SttError> {
        let base_url = base_url.trim().trim_end_matches('/').to_owned();
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            return Err(SttError::Config(format!(
                "base URL `{base_url}` must start with http(s)://"
            )));
        }
        if model.trim().is_empty() {
            return Err(SttError::Config("empty model id".to_owned()));
        }
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| SttError::Config(e.to_string()))?;
        Ok(Self {
            client,
            base_url,
            model: model.trim().to_owned(),
            key: key.filter(|k| !k.trim().is_empty()),
        })
    }

    /// Transcribes one finished utterance.
    ///
    /// # Errors
    /// Returns a plain-language message (never containing the key).
    pub async fn transcribe(&self, samples: &[f32], lang: LangHint) -> Result<SttEvent, String> {
        if samples.is_empty() {
            return Err("no audio was recorded".to_owned());
        }
        let wav = encode_wav(samples, SAMPLE_RATE);
        let file = reqwest::multipart::Part::bytes(wav)
            .file_name("utterance.wav")
            .mime_str("audio/wav")
            .map_err(|e| e.to_string())?;
        let mut form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("model", self.model.clone())
            .text("response_format", "json");
        if let Some(code) = lang.code() {
            form = form.text("language", code);
        }
        let mut request = self
            .client
            .post(format!("{}/audio/transcriptions", self.base_url))
            .multipart(form);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|e| {
            if e.is_timeout() {
                "speech recognition timed out".to_owned()
            } else {
                format!("cannot reach the speech service: {}", without_url(&e))
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            let hint = match status.as_u16() {
                401 | 403 => " (check the API key)",
                404 => " (does this server implement /audio/transcriptions?)",
                413 => " (the recording is too long)",
                429 => " (rate limited; try again shortly)",
                _ => "",
            };
            return Err(format!("speech service answered {status}{hint}"));
        }
        let body: TranscriptionJson = response
            .json()
            .await
            .map_err(|e| format!("unexpected speech service reply: {}", without_url(&e)))?;
        let detected = body
            .languages
            .first()
            .map(|l| l.code.clone())
            .or_else(|| body.language.as_deref().map(language_code));
        let lang = detected
            .or_else(|| lang.code().map(str::to_owned))
            .unwrap_or_else(|| "auto".to_owned());
        Ok(SttEvent::Final {
            text: body.text.trim().to_owned(),
            lang,
            confidence: 1.0,
        })
    }
}

/// `verbose_json` reports names (`turkish`); map the common ones to codes.
fn language_code(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "turkish" => "tr".to_owned(),
        "english" => "en".to_owned(),
        other => other.to_owned(),
    }
}

/// reqwest error text with the URL replaced, so messages stay short and predictable.
fn without_url(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    if let Some(url) = err.url() {
        text = text.replace(url.as_str(), "<url>");
    }
    text
}

#[async_trait]
impl Stt for OpenAiCompatibleStt {
    async fn start(&self, lang: LangHint) -> Result<SttSession, SttError> {
        let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<f32>>(64);
        let (events_tx, events) = mpsc::channel(4);
        let adapter = self.clone();
        tokio::spawn(async move {
            let cap = SAMPLE_RATE as usize * MAX_UTTERANCE_SECONDS;
            let mut samples: Vec<f32> = Vec::new();
            while let Some(chunk) = audio_rx.recv().await {
                let room = cap.saturating_sub(samples.len());
                samples.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            let event = match adapter.transcribe(&samples, lang).await {
                Ok(event) => event,
                Err(message) => SttEvent::Error(message),
            };
            let _ = events_tx.send(event).await;
        });
        Ok(SttSession { audio_tx, events })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_hints_parse_and_map_to_codes() {
        assert_eq!(LangHint::parse("TR"), LangHint::Tr);
        assert_eq!(LangHint::parse("en-US"), LangHint::En);
        assert_eq!(LangHint::parse("auto"), LangHint::Auto);
        assert_eq!(LangHint::parse("de"), LangHint::Auto);
        assert_eq!(LangHint::Tr.code(), Some("tr"));
        assert_eq!(LangHint::Auto.code(), None);
        assert_eq!(language_code("Turkish"), "tr");
    }

    #[test]
    fn config_is_validated_and_debug_hides_the_key() {
        assert!(OpenAiCompatibleStt::new("api.openai.com", "whisper-1", None).is_err());
        assert!(OpenAiCompatibleStt::new("https://x/v1", " ", None).is_err());
        let stt =
            OpenAiCompatibleStt::new("https://x/v1/", "whisper-1", Some("sk-secret".to_owned()))
                .unwrap();
        let debug = format!("{stt:?}");
        assert!(!debug.contains("sk-secret"), "{debug}");
        assert!(debug.contains("https://x/v1\""), "{debug}");
    }
}
