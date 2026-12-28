//! T2.3: OpenAI-compatible STT against a mock server (offline).

use std::path::Path;

use skynet_audio::{LangHint, OpenAiCompatibleStt, SAMPLE_RATE, Stt, SttEvent, decode_wav};
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

fn fixture_speech() -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/speech_en.wav");
    let (samples, rate) = decode_wav(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(rate, SAMPLE_RATE);
    samples
}

/// Matches a multipart form field `name` with exactly `value`.
struct FormField(&'static str, &'static str);

impl Match for FormField {
    fn matches(&self, request: &Request) -> bool {
        let body = String::from_utf8_lossy(&request.body);
        body.contains(&format!("name=\"{}\"\r\n\r\n{}\r\n", self.0, self.1))
    }
}

/// Matches a request whose form has no field `name`.
struct NoFormField(&'static str);

impl Match for NoFormField {
    fn matches(&self, request: &Request) -> bool {
        !String::from_utf8_lossy(&request.body).contains(&format!("name=\"{}\"", self.0))
    }
}

/// Matches a WAV file part named `utterance.wav` with 16 kHz audio.
struct WavFile;

impl Match for WavFile {
    fn matches(&self, request: &Request) -> bool {
        let body = &request.body;
        let text = String::from_utf8_lossy(body);
        if !text.contains("name=\"file\"; filename=\"utterance.wav\"")
            || !text.contains("Content-Type: audio/wav")
        {
            return false;
        }
        let Some(start) = body.windows(4).position(|w| w == b"RIFF") else {
            return false;
        };
        let rate = u32::from_le_bytes([
            body[start + 24],
            body[start + 25],
            body[start + 26],
            body[start + 27],
        ]);
        rate == SAMPLE_RATE
    }
}

#[tokio::test]
async fn turkish_hint_is_sent_and_the_final_transcript_returned() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .and(header("authorization", "Bearer sk-test-key"))
        .and(FormField("model", "gpt-4o-mini-transcribe"))
        .and(FormField("language", "tr"))
        .and(FormField("response_format", "json"))
        .and(WavFile)
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "  Arama kutusuna kedi yaz  ",
            "usage": {"type": "tokens", "input_tokens": 14, "output_tokens": 6, "total_tokens": 20}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::new(
        &format!("{}/v1", server.uri()),
        "gpt-4o-mini-transcribe",
        Some("sk-test-key".to_owned()),
    )
    .unwrap();

    let mut session = stt.start(LangHint::Tr).await.unwrap();
    for chunk in fixture_speech().chunks(1_600) {
        session.audio_tx.send(chunk.to_vec()).await.unwrap();
    }
    drop(session.audio_tx);
    let event = session.events.recv().await.unwrap();
    assert_eq!(
        event,
        SttEvent::Final {
            text: "Arama kutusuna kedi yaz".to_owned(),
            lang: "tr".to_owned(),
            confidence: 1.0
        }
    );
    assert!(
        session.events.recv().await.is_none(),
        "one event per utterance"
    );
}

#[tokio::test]
async fn english_auto_detect_uses_the_reported_language() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(NoFormField("language"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "Open the search box and type hello world, then press enter.",
            "languages": [{"code": "en"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // A local server: no key, no Authorization header.
    let stt = OpenAiCompatibleStt::new(&server.uri(), "whisper-1", None).unwrap();
    let event = stt
        .transcribe(&fixture_speech(), LangHint::Auto)
        .await
        .unwrap();
    assert_eq!(
        event,
        SttEvent::Final {
            text: "Open the search box and type hello world, then press enter.".to_owned(),
            lang: "en".to_owned(),
            confidence: 1.0
        }
    );
    let requests = server.received_requests().await.unwrap();
    assert!(requests[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn loopback_warmup_and_audio_never_follow_redirects() {
    let server = MockServer::start().await;
    let destination = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(307).insert_header("location", destination.uri()))
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::new(&format!("{}/v1", server.uri()), "whisper-1", None).unwrap();
    stt.warm().await;
    assert!(
        stt.transcribe(&fixture_speech(), LangHint::Tr)
            .await
            .is_err()
    );
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), 2);
    assert!(
        sent.iter()
            .all(|r| r.headers.get("authorization").is_none())
    );
    assert!(destination.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn errors_are_plain_and_never_contain_the_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"message": "Incorrect API key provided: sk-secr***"}
        })))
        .mount(&server)
        .await;
    let stt =
        OpenAiCompatibleStt::new(&server.uri(), "whisper-1", Some("sk-secret-123".to_owned()))
            .unwrap();
    let mut session = stt.start(LangHint::En).await.unwrap();
    session.audio_tx.send(vec![0.0; 1_600]).await.unwrap();
    drop(session.audio_tx);
    let SttEvent::Error(message) = session.events.recv().await.unwrap() else {
        panic!("expected an error");
    };
    assert!(
        message.contains("401") && message.contains("API key"),
        "{message}"
    );
    assert!(!message.contains("sk-secret"), "{message}");

    let empty = stt.transcribe(&[], LangHint::En).await.unwrap_err();
    assert_eq!(empty, "no audio was recorded");
}

#[tokio::test]
async fn streamed_events_yield_partials_and_the_final_transcript() {
    let server = MockServer::start().await;
    let sse = concat!(
        ": keep-alive\r\n\r\n",
        "data: {\"type\":\"transcript.text.delta\",\"delta\":\"Arama \"}\r\n\r\n",
        "data: {\"type\":\"transcript.text.segment\",\"segment\":\"ignored\"}\r\n\r\n",
        "data: {\"type\":\"transcript.text.delta\",\"delta\":\"kutusuna kedi yaz\"}\r\n\r\n",
        "data: {\"type\":\"transcript.text.done\",\"text\":\" Arama kutusuna kedi yaz \",\"languages\":[{\"code\":\"tr\"}]}\r\n\r\n",
    );
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(FormField("stream", "true"))
        .and(FormField("language", "tr"))
        .and(WavFile)
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream; charset=utf-8"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::new(&server.uri(), "gpt-4o-mini-transcribe", None).unwrap();
    let mut session = stt.start(LangHint::Tr).await.unwrap();
    session.audio_tx.send(vec![0.1; 16_000]).await.unwrap();
    drop(session.audio_tx);
    let mut events = Vec::new();
    while let Some(event) = session.events.recv().await {
        events.push(event);
    }
    assert_eq!(
        events,
        vec![
            SttEvent::Partial("Arama ".to_owned()),
            SttEvent::Partial("kutusuna kedi yaz".to_owned()),
            SttEvent::Final {
                text: "Arama kutusuna kedi yaz".to_owned(),
                lang: "tr".to_owned(),
                confidence: 1.0,
            },
        ]
    );
}

#[tokio::test]
async fn servers_without_streaming_fall_back_to_a_plain_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(FormField("stream", "true"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": {"message": "Streaming is only supported for gpt-4o-transcribe models"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .and(NoFormField("stream"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "text": "hello world",
            "language": "english"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::new(&server.uri(), "local-whisper", None).unwrap();
    let mut session = stt.start(LangHint::Auto).await.unwrap();
    session.audio_tx.send(vec![0.1; 16_000]).await.unwrap();
    drop(session.audio_tx);
    let first = session.events.recv().await.unwrap();
    assert_eq!(
        first,
        SttEvent::Final {
            text: "hello world".to_owned(),
            lang: "en".to_owned(),
            confidence: 1.0,
        }
    );
    assert!(session.events.recv().await.is_none());
}

#[tokio::test]
async fn a_truncated_stream_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            "data: {\"type\":\"transcript.text.delta\",\"delta\":\"hello\"}\n\n",
            "text/event-stream",
        ))
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::new(&server.uri(), "gpt-4o-transcribe", None).unwrap();
    let mut session = stt.start(LangHint::En).await.unwrap();
    session.audio_tx.send(vec![0.1; 16_000]).await.unwrap();
    drop(session.audio_tx);
    assert_eq!(
        session.events.recv().await.unwrap(),
        SttEvent::Partial("hello".to_owned())
    );
    assert_eq!(
        session.events.recv().await.unwrap(),
        SttEvent::Error("speech service stream ended without a transcript".to_owned())
    );
}

#[tokio::test]
async fn unreachable_server_is_reported() {
    // Port 9 (discard) on localhost is not listening.
    let stt = OpenAiCompatibleStt::new("http://127.0.0.1:9", "whisper-1", None).unwrap();
    let error = stt
        .transcribe(&[0.0; 1_600], LangHint::Auto)
        .await
        .unwrap_err();
    assert!(error.contains("cannot reach"), "{error}");
}
#[test]
fn unsafe_transcription_bases_are_rejected_without_echoing_the_url() {
    for base in [
        "https://private@example.org",
        "https://example.org/?token=private",
        "http://private.example.org",
    ] {
        let err = OpenAiCompatibleStt::new(base, "whisper-1", None).unwrap_err();
        assert!(!err.to_string().contains("private"));
    }
}

#[tokio::test]
async fn deepseek_gets_only_the_file_at_its_own_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/tools/asr"))
        .and(NoFormField("language"))
        .and(NoFormField("model"))
        .and(NoFormField("stream"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "request_id": "r", "text": "Not defterini aç.", "duration_ms": 1500
        })))
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::deepseek(&server.uri(), Some("sk-x".to_owned())).unwrap();
    let mut session = stt.start(LangHint::Tr).await.unwrap();
    session.audio_tx.send(fixture_speech()).await.unwrap();
    drop(session.audio_tx);
    assert_eq!(
        session.events.recv().await,
        Some(SttEvent::Final {
            text: "Not defterini aç.".to_owned(),
            lang: "tr".to_owned(),
            confidence: 1.0
        })
    );
}

#[tokio::test]
async fn warming_up_sends_no_audio_and_hides_failures() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer sk-x"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let stt = OpenAiCompatibleStt::deepseek(&server.uri(), Some("sk-x".to_owned())).unwrap();
    stt.warm().await;
    let sent = server.received_requests().await.unwrap();
    assert!(sent.iter().all(|request| request.body.is_empty()));
    let nobody = OpenAiCompatibleStt::new("http://127.0.0.1:9", "whisper-1", None).unwrap();
    nobody.warm().await;
}
