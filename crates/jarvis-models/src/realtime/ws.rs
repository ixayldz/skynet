//! The WebSocket under a realtime session: TLS with the Windows root store, the vendor's
//! setup messages, one writer/reader pump, and automatic reconnect for Gemini `goAway`
//! (using `sessionResumption`).

use std::sync::Arc;
use std::time::Duration;

use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
};

use super::{RealtimeConfig, RealtimeEvent, RealtimeInput, RealtimeVendor, gemini};

/// Queue sizes: audio chunks are ~100 ms, so this is seconds of slack.
const QUEUE: usize = 256;
/// How many times a planned reconnect (Gemini `goAway`) is attempted.
const RECONNECT_ATTEMPTS: u32 = 3;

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

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Connection {
    sink: SplitSink<Socket, Message>,
    stream: SplitStream<Socket>,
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
    let connection = open_connection(url, headers, secret).await?;
    let (input_tx, input_rx) = mpsc::channel::<RealtimeInput>(QUEUE);
    let (event_tx, event_rx) = mpsc::channel::<RealtimeEvent>(QUEUE);
    tokio::spawn(run_session(
        connection,
        vendor,
        Arc::new(config.clone()),
        url.to_owned(),
        headers.to_vec(),
        secret.map(str::to_owned),
        input_rx,
        event_tx,
    ));
    Ok(RealtimeSession {
        input: input_tx,
        events: event_rx,
    })
}

async fn open_connection(
    url: &str,
    headers: &[(String, String)],
    secret: Option<&str>,
) -> Result<Connection, RealtimeError> {
    let mut request = url
        .into_client_request()
        .map_err(|e| RealtimeError::Connect(scrub_secret(e.to_string(), secret)))?;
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
        .map_err(|e| RealtimeError::Connect(scrub_secret(e.to_string(), secret)))?;
    let (sink, stream) = socket.split();
    Ok(Connection { sink, stream })
}

/// Opens a replacement connection after a planned disconnect (Gemini `goAway`).
async fn reconnect(
    url: &str,
    headers: &[(String, String)],
    secret: Option<&str>,
) -> Result<Connection, RealtimeError> {
    let mut last = None;
    for attempt in 0..RECONNECT_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
        }
        match open_connection(url, headers, secret).await {
            Ok(connection) => return Ok(connection),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| RealtimeError::Connect("reconnect failed".to_owned())))
}

/// Setup messages; Gemini opts into session resumption and passes the last handle.
fn setup_messages(
    vendor: RealtimeVendor,
    config: &RealtimeConfig,
    resume_handle: Option<&str>,
) -> Vec<Value> {
    let mut messages = vendor.setup(config);
    if vendor == RealtimeVendor::Gemini {
        for message in &mut messages {
            if let Some(setup) = message.get_mut("setup") {
                setup["sessionResumption"] = match resume_handle {
                    Some(handle) => serde_json::json!({ "handle": handle }),
                    None => serde_json::json!({}),
                };
            }
        }
    }
    messages
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    initial: Connection,
    vendor: RealtimeVendor,
    config: Arc<RealtimeConfig>,
    url: String,
    headers: Vec<(String, String)>,
    secret: Option<String>,
    mut input_rx: mpsc::Receiver<RealtimeInput>,
    event_tx: mpsc::Sender<RealtimeEvent>,
) {
    let mut current = Some(initial);
    let mut resume_handle: Option<String> = None;
    loop {
        let mut conn = match current.take() {
            Some(conn) => conn,
            None => match reconnect(&url, &headers, secret.as_deref()).await {
                Ok(conn) => conn,
                Err(err) => {
                    let _ = event_tx.send(RealtimeEvent::Error(err.to_string())).await;
                    return;
                }
            },
        };
        let mut setup_sent = true;
        for message in setup_messages(vendor, &config, resume_handle.as_deref()) {
            if conn
                .sink
                .send(Message::text(message.to_string()))
                .await
                .is_err()
            {
                setup_sent = false;
                break;
            }
        }
        if !setup_sent {
            let _ = event_tx
                .send(RealtimeEvent::Error(
                    "the realtime connection closed".to_owned(),
                ))
                .await;
            return;
        }
        // Client inputs wait until the server acknowledged the setup (`Ready`).
        let mut setup_complete = false;
        loop {
            tokio::select! {
                input = input_rx.recv(), if setup_complete => {
                    let Some(input) = input else {
                        let _ = conn.sink.send(Message::Close(None)).await;
                        return;
                    };
                    for message in vendor.encode(&input) {
                        if conn.sink.send(Message::text(message.to_string())).await.is_err() {
                            let _ = event_tx
                                .send(RealtimeEvent::Error("the realtime connection closed".to_owned()))
                                .await;
                            return;
                        }
                    }
                }
                frame = conn.stream.next() => {
                    let Some(frame) = frame else {
                        let _ = event_tx
                            .send(RealtimeEvent::Error("the realtime connection closed".to_owned()))
                            .await;
                        return;
                    };
                    let text = match frame {
                        Ok(Message::Text(text)) => text.as_str().to_owned(),
                        // Gemini sends JSON in binary frames.
                        Ok(Message::Binary(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                        Ok(Message::Close(frame)) => {
                            let reason = frame
                                .map(|f| f.reason.as_str().to_owned())
                                .unwrap_or_default();
                            let reason = scrub_secret(reason, secret.as_deref());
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
                    if vendor == RealtimeVendor::Gemini
                        && let Some(handle) = gemini::resumption_handle(&value)
                    {
                        resume_handle = Some(handle);
                    }
                    let mut reconnect_now = false;
                    for event in vendor.decode(&value) {
                        if matches!(event, RealtimeEvent::Ready) {
                            setup_complete = true;
                        }
                        if matches!(event, RealtimeEvent::Reconnecting { .. }) {
                            reconnect_now = true;
                        }
                        if event_tx.send(event).await.is_err() {
                            return;
                        }
                    }
                    if reconnect_now {
                        let _ = conn.sink.send(Message::Close(None)).await;
                        // `current` stays empty: the outer loop reconnects with the handle.
                        break;
                    }
                }
            }
        }
    }
}

fn scrub_secret(text: String, secret: Option<&str>) -> String {
    match secret {
        Some(secret) if !secret.is_empty() => text.replace(secret, "<key>"),
        _ => text,
    }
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
    async fn gemini_go_away_reconnects_with_the_resumption_handle() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept first");
            let mut ws = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("handshake first");
            let setup = ws.next().await.expect("setup first").expect("frame");
            let setup: Value = serde_json::from_str(setup.to_text().expect("text")).expect("json");
            assert!(setup["setup"]["sessionResumption"].is_object());
            assert!(setup["setup"]["sessionResumption"].get("handle").is_none());
            for message in [
                json!({"setupComplete": {}}),
                json!({"sessionResumptionUpdate": {"resumable": true, "newHandle": "h1"}}),
                json!({"goAway": {"timeLeft": "30s"}}),
            ] {
                ws.send(Message::text(message.to_string()))
                    .await
                    .expect("send");
            }
            // The client closes the first socket after `goAway`.
            let _ = ws.next().await;
            drop(ws);

            let (tcp, _) = listener.accept().await.expect("accept second");
            let mut ws = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("handshake second");
            let setup = ws.next().await.expect("setup second").expect("frame");
            let setup: Value = serde_json::from_str(setup.to_text().expect("text")).expect("json");
            assert_eq!(setup["setup"]["sessionResumption"]["handle"], "h1");
            ws.send(Message::text(json!({"setupComplete": {}}).to_string()))
                .await
                .expect("send");
            let audio = ws.next().await.expect("audio").expect("frame");
            let audio: Value = serde_json::from_str(audio.to_text().expect("text")).expect("json");
            assert_eq!(
                audio["realtimeInput"]["audio"]["mimeType"],
                "audio/pcm;rate=16000"
            );
        });
        let mut session = connect_url(
            RealtimeVendor::Gemini,
            &config(),
            &format!("ws://{addr}/ws"),
            &[],
            Some("secret"),
        )
        .await
        .expect("connect");
        assert_eq!(session.events.recv().await, Some(RealtimeEvent::Ready));
        assert_eq!(
            session.events.recv().await,
            Some(RealtimeEvent::Reconnecting {
                time_left: Some("30s".to_owned())
            })
        );
        assert_eq!(session.events.recv().await, Some(RealtimeEvent::Ready));
        session
            .input
            .send(RealtimeInput::Audio(vec![0; 10]))
            .await
            .expect("send");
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
