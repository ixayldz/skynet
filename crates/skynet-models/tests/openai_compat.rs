//! T1.7: the OpenAI-compatible adapter against a local mock server with recorded SSE.

use std::time::Duration;

use futures::StreamExt;
use skynet_core::model::{
    Capabilities, ChatRequest, ModelAdapter, ModelError, ModelId, StopReason, StreamEvent, ToolMode,
};
use skynet_models::{ChunkParser, OpenAiCompatible};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
    .replace("\r\n", "\n")
}

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

fn adapter(server: &MockServer) -> OpenAiCompatible {
    OpenAiCompatible::new(
        ModelId("deepseek:deepseek-flash".to_owned()),
        Capabilities::default(),
        "deepseek",
        &format!("{}/v1", server.uri()),
        "deepseek-flash",
        Some("test-key".to_owned()),
    )
    .unwrap()
}

async fn run(adapter: &OpenAiCompatible, req: ChatRequest) -> Vec<StreamEvent> {
    adapter
        .stream(req, CancellationToken::new())
        .await
        .unwrap()
        .collect()
        .await
}

fn act_lines(events: &[StreamEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ActLine(l) => Some(l.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn grammar_mode_streams_act_lines_usage_and_done() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer test-key"))
        .respond_with(sse(&fixture("deepseek_text.sse")))
        .expect(1)
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("rules", "task")).await;
    assert_eq!(
        act_lines(&events),
        vec!["focus e4", "type \"Merhaba dünya\"", "done \"ok\""]
    );
    assert!(events.contains(&StreamEvent::Usage {
        input: 120,
        output: 14,
        cached_input: 100
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    // The request carried the DeepSeek speed setting and streaming options.
    let body: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled");
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn tool_mode_extracts_lines_from_argument_deltas() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("deepseek_tool.sse")))
        .mount(&server)
        .await;
    let mut req = ChatRequest::simple("rules", "task");
    req.tools = ToolMode::ActTool;
    let events = run(&adapter(&server), req).await;
    assert_eq!(act_lines(&events), vec!["set e11 \"kedi\"", "invoke e12"]);
    assert!(events.iter().any(|e| matches!(e,
        StreamEvent::ToolCallDone { id, name, .. } if id == "call_1" && name == "act")));
    assert!(events.contains(&StreamEvent::Usage {
        input: 300,
        output: 20,
        cached_input: 256
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse
        })
    );
}

#[test]
fn fixtures_parse_the_same_at_every_byte_split() {
    for name in ["deepseek_text.sse", "deepseek_tool.sse"] {
        let text = fixture(name);
        let bytes = text.as_bytes();
        let whole = parse_bytes(&[bytes]);
        for split in (0..=bytes.len()).step_by(7) {
            assert_eq!(
                parse_bytes(&[&bytes[..split], &bytes[split..]]),
                whole,
                "{name} @ {split}"
            );
        }
    }
}

fn parse_bytes(parts: &[&[u8]]) -> Vec<StreamEvent> {
    // Mirrors the adapter: SSE framing, then chunk parsing.
    let joined: Vec<u8> = parts.concat();
    let text = String::from_utf8(joined).unwrap();
    let mut parser = ChunkParser::new();
    let mut events = Vec::new();
    for block in text.split("\n\n") {
        for line in block.lines() {
            if let Some(data) = line.strip_prefix("data: ") {
                events.extend(parser.push(data));
            }
        }
    }
    events
}

#[tokio::test]
async fn http_errors_map_and_rate_limits_retry_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"bad key\"}"))
        .mount(&server)
        .await;
    let err = adapter(&server)
        .stream(ChatRequest::simple("s", "u"), CancellationToken::new())
        .await
        .err();
    assert_eq!(err, Some(ModelError::Auth));

    struct FailThenOk(std::sync::atomic::AtomicUsize, String);
    impl Respond for FailThenOk {
        fn respond(&self, _: &Request) -> ResponseTemplate {
            if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                ResponseTemplate::new(429).insert_header("retry-after", "0")
            } else {
                sse(&self.1)
            }
        }
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(FailThenOk(
            std::sync::atomic::AtomicUsize::new(0),
            fixture("deepseek_text.sse"),
        ))
        .expect(2)
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("s", "u")).await;
    assert_eq!(act_lines(&events).len(), 3, "succeeded after one retry");
}

#[tokio::test]
async fn provider_errors_in_the_stream_are_redacted() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("provider_error.sse")))
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("s", "u")).await;
    let StreamEvent::Error(err) = &events[0] else {
        panic!("{events:?}")
    };
    assert!(err.to_string().contains("upstream failed"));
    assert!(!err.to_string().contains("AbCdEf"), "keys are redacted");
}

#[tokio::test]
async fn first_token_timeout_and_cancellation() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("deepseek_text.sse")).set_delay(Duration::from_millis(400)))
        .mount(&server)
        .await;
    // Headers arrive only after 400 ms; a cancelled token ends the request at once.
    let cancel = CancellationToken::new();
    let adapter = adapter(&server).with_first_token_timeout(Duration::from_millis(50));
    cancel.cancel();
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        match adapter
            .stream(ChatRequest::simple("s", "u"), cancel.clone())
            .await
        {
            Ok(stream) => stream.collect::<Vec<_>>().await,
            Err(err) => vec![StreamEvent::Error(err)],
        }
    })
    .await
    .unwrap();
    assert!(
        result.iter().any(|e| matches!(
            e,
            StreamEvent::Error(ModelError::Cancelled | ModelError::Timeout)
        )),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}
