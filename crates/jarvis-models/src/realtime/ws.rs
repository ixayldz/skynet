//! The WebSocket under a realtime session: TLS with the Windows root store, the vendor's
//! setup messages, then one writer and one reader task.

use std::sync::Arc;

use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use super::{RealtimeConfig, RealtimeEvent, RealtimeInput, RealtimeVendor};

/// Queue sizes: audio chunks are ~100 ms, so this is seconds of slack.
const QUEUE: usize = 256;

/// Why a session could not start.
#[derive(Debug, thiserror::Error)]
pub enum RealtimeError {
    /// TLS setup failed.
    #[error("TLS setup failed: {0}")]
    Tls(String),
    /// The WebSocket handshake failed (bad key, model or network).
    #[error("could not open the realtime session: {0}")]
    Connect(String),
}

/// A running session: send inputs, receive events. Dropping `input` closes the socket.
pub struct RealtimeSession {
    /// Inputs to send.
    pub input: mpsc::Sender<RealtimeInput>,
    /// Events from the server; ends (after an `Error`) when the socket closes.
    pub events: mpsc::Receiver<RealtimeEvent>,
}

/// Opens a session with the vendor's endpoint and `key`.
///
/// # Errors
/// [`RealtimeError`] when TLS or the handshake fails; the message never contains the key.
pub async fn connect(
    vendor: RealtimeVendor,
    config: &RealtimeConfig,
    key: &str,
) -> Result<RealtimeSession, RealtimeError> {
    let (url, headers) = match vendor {
        RealtimeVendor::OpenAi => (
            format!(
                "wss://api.openai.com/v1/realtime?model={}",
                encode_query(&config.model)
            ),
            vec![("Authorization".to_owned(), format!("Bearer {key}"))],
        ),
        // Gemini Live takes the key as a query parameter (official docs, 2026-12).
        RealtimeVendor::Gemini => (
            format!(
                "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={}",
                encode_query(key)
            ),
            Vec::new(),
        ),
    };
    connect_url(vendor, config, &url, &headers, Some(key)).await
}

/// Opens a session at `url` with extra `headers` (tests use a local `ws://` server).
/// `secret` is scrubbed from every error text.
///
/// # Errors
/// [`RealtimeError`] when TLS or the handshake fails.
pub async fn connect_url(
    vendor: RealtimeVendor,
    config: &RealtimeConfig,
    url: &str,
    headers: &[(String, String)],
    secret: Option<&str>,
) -> Result<RealtimeSession, RealtimeError> {
    let scrub = |text: String| match secret {
        Some(secret) if !secret.is_empty() => text.replace(secret, "<key>"),
        _ => text,
    };
    let mut request = url
        .into_client_request()
        .map_err(|e| RealtimeError::Connect(scrub(e.to_string())))?;
    for (name, value) in headers {
        let value = HeaderValue::from_str(value)
            .map_err(|_| RealtimeError::Connect(format!("invalid value for header {name}")))?;
        let name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| RealtimeError::Connect(format!("invalid header name {name}")))?;
        request.headers_mut().insert(name, value);
    }
    let connector = if url.starts_with("wss://") {
        Some(Connector::Rustls(tls_config()?))
    } else {
        Some(Connector::Plain)
    };
    let (socket, _) = connect_async_tls_with_config(request, None, true, connector)
        .await
        .map_err(|e| RealtimeError::Connect(scrub(e.to_string())))?;
    let (mut sink, mut stream) = socket.split();

    let (input_tx, mut input_rx) = mpsc::channel::<RealtimeInput>(QUEUE);
    let (event_tx, event_rx) = mpsc::channel::<RealtimeEvent>(QUEUE);
    let setup = vendor.setup(config);
    let writer_events = event_tx.clone();
    tokio::spawn(async move {
        for message in setup {
            if sink.send(Message::text(message.to_string())).await.is_err() {
                let _ = writer_events
                    .send(RealtimeEvent::Error(
                        "the realtime connection closed".to_owned(),
                    ))
                    .await;
                return;
            }
        }
        while let Some(input) = input_rx.recv().await {
            for message in vendor.encode(&input) {
                if sink.send(Message::text(message.to_string())).await.is_err() {
                    let _ = writer_events
                        .send(RealtimeEvent::Error(
                            "the realtime connection closed".to_owned(),
                        ))
                        .await;
                    return;
                }
            }
        }
        let _ = sink.send(Message::Close(None)).await;
    });
    let secret = secret.map(str::to_owned);
    tokio::spawn(async move {
        while let Some(message) = stream.next().await {
            let text = match message {
                Ok(Message::Text(text)) => text.as_str().to_owned(),
                // Gemini sends JSON in binary frames.
                Ok(Message::Binary(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                Ok(Message::Close(frame)) => {
                    let reason = frame
                        .map(|f| f.reason.as_str().to_owned())
                        .unwrap_or_default();
                    let reason = match &secret {
                        Some(secret) if !secret.is_empty() => reason.replace(secret, "<key>"),
                        _ => reason,
                    };
                    let _ = event_tx
                        .send(RealtimeEvent::Error(
                            format!("the session closed {reason}").trim_end().to_owned(),
                        ))
                        .await;
                    return;
                }
                Ok(_) => continue,
                Err(err) => {
                    let _ = event_tx
                        .send(RealtimeEvent::Error(format!("connection error: {err}")))
                        .await;
                    return;
                }
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            for event in vendor.decode(&value) {
                if event_tx.send(event).await.is_err() {
                    return;
                }
            }
        }
        let _ = event_tx
            .send(RealtimeEvent::Error(
                "the realtime connection closed".to_owned(),
            ))
            .await;
    });
    Ok(RealtimeSession {
        input: input_tx,
        events: event_rx,
    })
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, RealtimeError> {
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    let (added, _) = roots.add_parsable_certificates(native.certs);
    if added == 0 {
        return Err(RealtimeError::Tls(
            "no trusted root certificates found in the Windows store".to_owned(),
        ));
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| RealtimeError::Tls(e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Percent-encodes a query value (model ids and keys are URL-safe in practice).
fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::TcpListener;

    fn config() -> RealtimeConfig {
        RealtimeConfig {
            model: "gpt-realtime-2.1".to_owned(),
            instructions: "x".to_owned(),
            voice: None,
            language: None,
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn runs_a_session_against_a_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("handshake");
            let setup = ws.next().await.expect("setup").expect("frame");
            let setup: Value = serde_json::from_str(setup.to_text().expect("text")).expect("json");
            assert_eq!(setup["type"], "session.update");
            ws.send(Message::text(
                json!({"type": "session.updated"}).to_string(),
            ))
            .await
            .expect("send");
            let audio = ws.next().await.expect("audio").expect("frame");
            let audio: Value = serde_json::from_str(audio.to_text().expect("text")).expect("json");
            assert_eq!(audio["type"], "input_audio_buffer.append");
            ws.send(Message::text(
                json!({"type": "response.function_call_arguments.done", "call_id": "c", "name": "act", "arguments": "{}"})
                    .to_string(),
            ))
            .await
            .expect("send");
            ws.send(Message::Close(None)).await.expect("close");
        });
        let mut session = connect_url(
            RealtimeVendor::OpenAi,
            &config(),
            &format!("ws://{addr}/v1/realtime"),
            &[("Authorization".to_owned(), "Bearer sk-test".to_owned())],
            Some("sk-test"),
        )
        .await
        .expect("connect");
        assert_eq!(session.events.recv().await, Some(RealtimeEvent::Ready));
        session
            .input
            .send(RealtimeInput::Audio(vec![0; 10]))
            .await
            .expect("send");
        assert!(
            matches!(session.events.recv().await, Some(RealtimeEvent::ToolCall { name, .. }) if name == "act")
        );
        assert!(matches!(
            session.events.recv().await,
            Some(RealtimeEvent::Error(_))
        ));
        server.await.expect("server");
    }

    #[tokio::test]
    async fn connection_errors_never_show_the_key() {
        let err = connect_url(
            RealtimeVendor::Gemini,
            &config(),
            "ws://127.0.0.1:1/ws?key=AIza-secret-key",
            &[],
            Some("AIza-secret-key"),
        )
        .await
        .err()
        .expect("nothing listens on port 1");
        assert!(!err.to_string().contains("AIza-secret-key"), "{err}");
    }

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(encode_query("gpt-realtime-2.1"), "gpt-realtime-2.1");
        assert_eq!(encode_query("a b&c"), "a%20b%26c");
    }
}
