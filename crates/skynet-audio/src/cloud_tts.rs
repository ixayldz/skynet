//! Opt-in streaming speech over the OpenAI-compatible audio endpoint.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::{Client, Url, redirect::Policy};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{StreamPlayer, Tts, TtsError, split_sentences};

/// Streams mono signed little-endian PCM at 24 kHz.
pub struct OpenAiCompatibleTts {
    client: Client,
    endpoint: Url,
    key: Option<String>,
    model: String,
}

fn failure(message: &str) -> TtsError {
    TtsError::Synthesis(message.to_owned())
}

impl OpenAiCompatibleTts {
    /// Uses HTTPS or a loopback HTTP server. Redirects are disabled.
    ///
    /// # Errors
    /// Rejects unsafe endpoints and HTTP client initialization errors.
    pub fn new(base: &str, model: &str, key: Option<String>) -> Result<Self, TtsError> {
        let invalid = || failure("invalid speech endpoint");
        let endpoint = Url::parse(&format!("{}/audio/speech", base.trim_end_matches('/')))
            .map_err(|_| invalid())?;
        let local = matches!(
            endpoint.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        if !(endpoint.scheme() == "https" || local && endpoint.scheme() == "http")
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(invalid());
        }
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|_| failure("cannot initialize speech client"))?;
        Ok(Self {
            client,
            endpoint,
            key,
            model: model.to_owned(),
        })
    }

    /// Synthesize a fixed phrase and discard the PCM without starting playback.
    ///
    /// # Errors
    /// Returns an error if the request fails or the PCM response is invalid.
    pub async fn probe(&self) -> Result<(), TtsError> {
        self.stream("Hello.", None).await
    }

    async fn stream(
        &self,
        input: &str,
        tx: Option<&mpsc::Sender<Vec<i16>>>,
    ) -> Result<(), TtsError> {
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .json(&serde_json::json!({
                "input": input, "model": self.model, "voice": "alloy", "response_format": "pcm"
            }));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| failure("speech request failed"))?;
        if !response.status().is_success() {
            return Err(failure(&format!(
                "speech HTTP {}",
                response.status().as_u16()
            )));
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "audio/pcm" | "audio/raw" | "application/octet-stream"
        ) {
            return Err(failure("expected raw PCM speech"));
        }
        let mut low = None;
        let mut received = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("speech stream interrupted"))?
        {
            for block in chunk.chunks(4096) {
                let samples = decode(block, &mut low);
                if !samples.is_empty() {
                    received = true;
                    if let Some(tx) = tx {
                        tx.send(samples)
                            .await
                            .map_err(|_| failure("speech player stopped"))?;
                    }
                }
            }
        }
        if !received || low.is_some() {
            return Err(failure("empty or incomplete PCM speech"));
        }
        Ok(())
    }
}

fn decode(bytes: &[u8], low: &mut Option<u8>) -> Vec<i16> {
    let mut samples = Vec::with_capacity(bytes.len().div_ceil(2));
    for &byte in bytes {
        if let Some(first) = low.take() {
            samples.push(i16::from_le_bytes([first, byte]));
        } else {
            *low = Some(byte);
        }
    }
    samples
}

async fn play(mut rx: mpsc::Receiver<Vec<i16>>) -> Result<(), TtsError> {
    let Some(first) = rx.recv().await else {
        return Ok(());
    };
    let player = tokio::task::spawn_blocking(|| StreamPlayer::start(24_000))
        .await
        .map_err(|_| TtsError::Output("cannot start playback".to_owned()))??;
    player.push_pcm16(&first);
    let mut closed = false;
    loop {
        if player.failed() {
            return Err(TtsError::Output("speech output failed".to_owned()));
        }
        if closed && !player.overlaps_capture(Instant::now(), Duration::ZERO) {
            return Ok(());
        }
        if closed || player.queued_samples() >= 24_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        } else if let Some(samples) = rx.recv().await {
            player.push_pcm16(&samples);
        } else {
            closed = true;
        }
    }
}

#[async_trait]
impl Tts for OpenAiCompatibleTts {
    async fn speak(
        &self,
        text: &str,
        _lang: &str,
        cancel: CancellationToken,
    ) -> Result<(), TtsError> {
        let (tx, rx) = mpsc::channel(4);
        let send = async move {
            for sentence in split_sentences(text) {
                let mut rest = sentence.as_str();
                while !rest.is_empty() {
                    let end = rest.char_indices().nth(4096).map_or(rest.len(), |(i, _)| i);
                    self.stream(&rest[..end], Some(&tx)).await?;
                    rest = &rest[end..];
                }
            }
            Ok(())
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Ok(()),
            result = async { tokio::try_join!(send, play(rx)) } => result.map(|_| ()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };

    #[test]
    fn split_sample_survives_chunk_boundary() {
        let mut low = None;
        assert_eq!(decode(&[0, 128, 255], &mut low), [i16::MIN]);
        assert_eq!(decode(&[127], &mut low), [i16::MAX]);
        assert!(low.is_none());
    }

    #[test]
    fn unsafe_bases_rejected() {
        for base in [
            "http://example.org",
            "https://key@example.org",
            "https://example.org/?key=x",
            "https://example.org/#x",
        ] {
            assert!(OpenAiCompatibleTts::new(base, "tts", None).is_err());
        }
    }

    #[tokio::test]
    async fn provider_errors_do_not_echo_sensitive_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_string("private text"))
            .mount(&server)
            .await;
        let tts = OpenAiCompatibleTts::new(&server.uri(), "tts", Some("secret".into())).unwrap();
        let err = tts
            .speak("private text", "en", CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(err, failure("speech HTTP 401"));
    }

    #[tokio::test]
    async fn streams_pcm_without_audio_hardware() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v1/audio/speech"))
            .and(header("authorization", "Bearer test"))
            .and(body_json(serde_json::json!({"model":"tts","voice":"alloy","input":"Merhaba","response_format":"pcm"})))
            .respond_with(ResponseTemplate::new(200).set_body_raw(vec![1u8,0,255,255], "audio/pcm"))
            .expect(1).mount(&server).await;
        let tts =
            OpenAiCompatibleTts::new(&format!("{}/v1/", server.uri()), "tts", Some("test".into()))
                .unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        tts.stream("Merhaba", Some(&tx)).await.unwrap();
        drop(tx);
        let mut samples = vec![];
        while let Some(block) = rx.recv().await {
            samples.extend(block);
        }
        assert_eq!(samples, [1, -1]);
        let cancel = CancellationToken::new();
        cancel.cancel();
        tts.speak("Merhaba", "tr", cancel).await.unwrap();
    }

    #[tokio::test]
    async fn probe_discards_fixed_phrase_without_playback() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_json(serde_json::json!({"model":"tts","voice":"alloy","input":"Hello.","response_format":"pcm"})))
            .respond_with(ResponseTemplate::new(200).set_body_raw(vec![1u8; 65536], "audio/pcm"))
            .expect(1).mount(&server).await;
        let tts = OpenAiCompatibleTts::new(&server.uri(), "tts", None).unwrap();
        tts.probe().await.unwrap();
    }
}
