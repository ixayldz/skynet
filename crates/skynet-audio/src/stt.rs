//! Speech to text (`docs/08-AUDIO.md` §3): the [`Stt`] trait and the OpenAI-compatible
//! adapter (`POST {base}/audio/transcriptions` with a WAV of the utterance; streaming
//! partials via `stream=true` when the service supports them). `DeepSeek`'s speech tool
//! (`POST {base}/v1/tools/asr`, checked 2026-12-22) takes the same WAV but no model or
//! language: it detects the language itself.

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

    /// Opens the connection ahead of time, while the person is still speaking. Best effort:
    /// a failure shows up in [`Self::start`].
    async fn warm(&self) {}
}

/// `POST {base}/audio/transcriptions` (`OpenAI`, Groq, local `faster-whisper` servers, …).
#[derive(Clone)]
pub struct OpenAiCompatibleStt {
    client: reqwest::Client,
    base_url: String,
    model: String,
    key: Option<String>,
    /// `DeepSeek`'s own endpoint and form instead of the `OpenAI` ones.
    deepseek: bool,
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
        let url = reqwest::Url::parse(&base_url)
            .map_err(|_| SttError::Config("invalid transcription endpoint".to_owned()))?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || local && url.scheme() == "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(SttError::Config("unsafe transcription endpoint".to_owned()));
        }
        if model.trim().is_empty() {
            return Err(SttError::Config("empty model id".to_owned()));
        }
        let builder = reqwest::Client::builder();
        let builder = if local { builder.no_proxy() } else { builder };
        let client = builder
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| SttError::Config(e.to_string()))?;
        Ok(Self {
            client,
            base_url,
            model: model.trim().to_owned(),
            key: key.filter(|k| !k.trim().is_empty()),
            deepseek: false,
        })
    }

    /// `DeepSeek`'s speech recognition at `base_url` (`https://api.deepseek.com`).
    ///
    /// # Errors
    /// As [`Self::new`].
    pub fn deepseek(base_url: &str, key: Option<String>) -> Result<Self, SttError> {
        Ok(Self {
            deepseek: true,
            ..Self::new(base_url, "asr", key)?
        })
    }

    fn form(
        &self,
        wav: Vec<u8>,
        lang: LangHint,
        stream: bool,
    ) -> Result<reqwest::multipart::Form, String> {
        let file = reqwest::multipart::Part::bytes(wav)
            .file_name("utterance.wav")
            .mime_str("audio/wav")
            .map_err(|e| e.to_string())?;
        if self.deepseek {
            return Ok(reqwest::multipart::Form::new().part("file", file));
        }
        let mut form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("model", self.model.clone())
            .text("response_format", "json");
        if let Some(code) = lang.code() {
            form = form.text("language", code);
        }
        if stream {
            form = form.text("stream", "true");
        }
        Ok(form)
    }

    fn post(&self, form: reqwest::multipart::Form) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(format!(
                "{}/{}",
                self.base_url,
                if self.deepseek {
                    "v1/tools/asr"
                } else {
                    "audio/transcriptions"
                }
            ))
            .multipart(form);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        request
    }

    /// Sends the recording. A connection that is cut while it is being opened is opened again,
    /// up to three times, so a network hiccup does not lose the sentence; nothing was uploaded yet.
    async fn send(
        &self,
        samples: &[f32],
        lang: LangHint,
        stream: bool,
    ) -> Result<reqwest::Response, String> {
        let wav = encode_wav(samples, SAMPLE_RATE);
        let mut again = 3;
        loop {
            let started = std::time::Instant::now();
            let form = self.form(wav.clone(), lang, stream)?;
            match self.post(form).send().await {
                Err(e) if e.is_connect() && again > 0 && started.elapsed().as_secs() < 1 => {
                    again -= 1;
                }
                reply => return reply.map_err(|e| request_failed(&e)),
            }
        }
    }

    /// Transcribes one finished utterance without streaming (`whisper-1` and servers
    /// without `stream=true` support); returns the final transcript.
    ///
    /// # Errors
    /// Returns a plain-language message (never containing the key).
    pub async fn transcribe(&self, samples: &[f32], lang: LangHint) -> Result<SttEvent, String> {
        if samples.is_empty() {
            return Err("no audio was recorded".to_owned());
        }
        let response = self.send(samples, lang, false).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(reply_error(status));
        }
        parse_json_reply(response, lang).await
    }

    /// Whether `stream=true` can return SSE transcription events for this model.
    /// `whisper-1` is final-only on `OpenAI`.
    fn supports_streaming(&self) -> bool {
        !self.deepseek && !self.model.eq_ignore_ascii_case("whisper-1")
    }

    /// Transcribes with `stream=true`, forwarding `SttEvent::Partial` on `partials` and
    /// returning the final transcript. Plain JSON replies and servers that reject
    /// streaming (400/422/501) fall back to [`Self::transcribe`].
    async fn transcribe_streaming(
        &self,
        samples: &[f32],
        lang: LangHint,
        partials: &mpsc::Sender<SttEvent>,
    ) -> Result<SttEvent, String> {
        if samples.is_empty() {
            return Err("no audio was recorded".to_owned());
        }
        let response = self.send(samples, lang, true).await?;
        let status = response.status();
        if matches!(status.as_u16(), 400 | 422 | 501) {
            return self.transcribe(samples, lang).await;
        }
        if !status.is_success() {
            return Err(reply_error(status));
        }
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
        if !is_sse {
            // Servers that ignore `stream=true` (or are older) answer with JSON.
            return parse_json_reply(response, lang).await;
        }
        let mut response = response;
        let mut decoder = SseDecoder::default();
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| format!("speech service stream failed: {}", without_url(&e)))?;
            let Some(chunk) = chunk else { break };
            for data in decoder.push(&chunk) {
                if let Some(event) = on_stream_data(&data, lang, partials)? {
                    return Ok(event);
                }
            }
        }
        if let Some(data) = decoder.finish() {
            if let Some(event) = on_stream_data(&data, lang, partials)? {
                return Ok(event);
            }
        }
        Err("speech service stream ended without a transcript".to_owned())
    }
}

async fn parse_json_reply(response: reqwest::Response, lang: LangHint) -> Result<SttEvent, String> {
    let body: TranscriptionJson = response
        .json()
        .await
        .map_err(|e| format!("unexpected speech service reply: {}", without_url(&e)))?;
    let detected = body
        .languages
        .first()
        .map(|l| l.code.clone())
        .or_else(|| body.language.as_deref().map(language_code));
    Ok(final_event(&body.text, detected, lang))
}

fn final_event(text: &str, detected: Option<String>, lang: LangHint) -> SttEvent {
    let lang = detected
        .or_else(|| lang.code().map(str::to_owned))
        .unwrap_or_else(|| "auto".to_owned());
    SttEvent::Final {
        text: text.trim().to_owned(),
        lang,
        confidence: 1.0,
    }
}

fn request_failed(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "speech recognition timed out".to_owned()
    } else {
        format!("cannot reach the speech service: {}", without_url(err))
    }
}

fn reply_error(status: reqwest::StatusCode) -> String {
    let hint = match status.as_u16() {
        401 | 403 => " (check the API key)",
        404 => " (does this server implement /audio/transcriptions?)",
        413 => " (the recording is too long)",
        429 => " (rate limited; try again shortly)",
        _ => "",
    };
    format!("speech service answered {status}{hint}")
}

/// One `data:` payload of the transcription event stream (`OpenAI` Audio streaming).
#[derive(Deserialize)]
#[serde(tag = "type")]
enum StreamEvent {
    #[serde(rename = "transcript.text.delta")]
    Delta { delta: String },
    #[serde(rename = "transcript.text.done")]
    Done {
        text: String,
        #[serde(default)]
        languages: Vec<DetectedLanguage>,
        #[serde(default)]
        language: Option<String>,
    },
    #[serde(rename = "error")]
    Error,
    #[serde(other)]
    Other,
}

/// Handles one SSE data payload; returns the final event when the stream is done.
fn on_stream_data(
    data: &str,
    lang: LangHint,
    partials: &mpsc::Sender<SttEvent>,
) -> Result<Option<SttEvent>, String> {
    if data.trim().is_empty() || data.trim() == "[DONE]" {
        return Ok(None);
    }
    let event: StreamEvent = serde_json::from_str(data)
        .map_err(|e| format!("unexpected speech service stream event: {e}"))?;
    match event {
        StreamEvent::Delta { delta } => {
            // Partials are best-effort; never block the final transcript on a slow reader.
            let _ = partials.try_send(SttEvent::Partial(delta));
            Ok(None)
        }
        StreamEvent::Done {
            text,
            languages,
            language,
        } => {
            let detected = languages
                .first()
                .map(|l| l.code.clone())
                .or_else(|| language.as_deref().map(language_code));
            Ok(Some(final_event(&text, detected, lang)))
        }
        StreamEvent::Error => Err("speech service streamed an error".to_owned()),
        StreamEvent::Other => Ok(None),
    }
}

/// Minimal Server-Sent Events decoder: bytes in, `data` payloads out.
///
/// Handles chunk boundaries anywhere (including inside `\r\n` and multibyte UTF-8),
/// multi-line `data:` fields, `:` comment keep-alives and other fields (ignored).
#[derive(Debug, Default)]
struct SseDecoder {
    buffer: Vec<u8>,
    data: Vec<String>,
}

impl SseDecoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(offset) = self.buffer[start..].iter().position(|&b| b == b'\n') {
            let end = start + offset;
            let mut line = &self.buffer[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let line = String::from_utf8_lossy(line).into_owned();
            start = end + 1;
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                self.data
                    .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
            }
        }
        self.buffer.drain(..start);
        events
    }

    fn finish(&mut self) -> Option<String> {
        if !self.buffer.is_empty() {
            let rest = std::mem::take(&mut self.buffer);
            let line = String::from_utf8_lossy(&rest)
                .trim_end_matches('\r')
                .to_owned();
            if let Some(value) = line.strip_prefix("data:") {
                self.data
                    .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
            }
        }
        if self.data.is_empty() {
            None
        } else {
            let event = self.data.join("\n");
            self.data.clear();
            Some(event)
        }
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
        let (events_tx, events) = mpsc::channel(16);
        let adapter = self.clone();
        tokio::spawn(async move {
            let cap = SAMPLE_RATE as usize * MAX_UTTERANCE_SECONDS;
            let mut samples: Vec<f32> = Vec::new();
            while let Some(chunk) = audio_rx.recv().await {
                let room = cap.saturating_sub(samples.len());
                samples.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            let work = async {
                if adapter.supports_streaming() {
                    adapter
                        .transcribe_streaming(&samples, lang, &events_tx)
                        .await
                } else {
                    adapter.transcribe(&samples, lang).await
                }
            };
            let result = tokio::select! {
                result = work => result,
                // Nobody waits for the text any more (the person went on speaking).
                () = events_tx.closed() => return,
            };
            let event = match result {
                Ok(event) => event,
                Err(message) => SttEvent::Error(message),
            };
            let _ = events_tx.send(event).await;
        });
        Ok(SttSession { audio_tx, events })
    }

    async fn warm(&self) {
        let mut request = self
            .client
            .get(format!("{}/models", self.base_url))
            .timeout(std::time::Duration::from_secs(5));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        // Reading the reply to its end gives the connection back for the recording.
        let ready = match request.send().await {
            Ok(response) => response.bytes().await.map(|_| ()),
            Err(err) => Err(err),
        };
        if let Err(err) = ready {
            tracing::debug!(err = %without_url(&err), "speech service warm-up failed");
        }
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
    fn sse_decoder_handles_split_chunks_and_finish() {
        let stream = ": ping\r\n\r\ndata: {\"a\":\"ğ\"}\r\n\r\ndata: tail";
        let bytes = stream.as_bytes();
        for split in 0..=bytes.len() {
            let mut decoder = SseDecoder::default();
            let mut events = decoder.push(&bytes[..split]);
            events.extend(decoder.push(&bytes[split..]));
            if let Some(last) = decoder.finish() {
                events.push(last);
            }
            assert_eq!(events, vec!["{\"a\":\"ğ\"}", "tail"], "split {split}");
        }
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
