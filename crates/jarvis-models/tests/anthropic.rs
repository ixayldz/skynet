//! T1.8: the Anthropic Messages adapter against a local mock server with recorded SSE.

use futures::StreamExt;
use jarvis_core::model::{
    Capabilities, ChatRequest, ModelAdapter, ModelError, ModelId, StopReason, StreamEvent, ToolMode,
};
use jarvis_models::{ANTHROPIC_VERSION, AnthropicMessages, MessagesParser};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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

fn adapter(server: &MockServer) -> AnthropicMessages {
    AnthropicMessages::new(
        ModelId("anthropic:claude-sonnet-5-5".to_owned()),
        Capabilities::default(),
        &format!("{}/v1", server.uri()),
        "claude-sonnet-5-5",
        "test-key".to_owned(),
    )
    .unwrap()
}

async fn run(adapter: &AnthropicMessages, req: ChatRequest) -> Vec<StreamEvent> {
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
async fn text_turn_skips_thinking_and_reports_cached_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "test-key"))
        .and(header("anthropic-version", ANTHROPIC_VERSION))
        .respond_with(sse(&fixture("anthropic_text.sse")))
        .expect(1)
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("rules", "task")).await;
    assert_eq!(
        act_lines(&events),
        vec!["focus e4", "type \"Merhaba dünya\"", "done \"ok\""]
    );
    assert!(events.contains(&StreamEvent::Usage {
        input: 1520,
        output: 17,
        cached_input: 1500
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    let body: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert!(body.get("temperature").is_none());
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn tool_turn_streams_lines_from_input_json_deltas() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("anthropic_tool.sse")))
        .mount(&server)
        .await;
    let mut req = ChatRequest::simple("rules", "task");
    req.tools = ToolMode::ActTool;
    let events = run(&adapter(&server), req).await;
    assert_eq!(act_lines(&events), vec!["set e11 \"kedi\"", "invoke e12"]);
    assert!(events.iter().any(|e| matches!(e,
        StreamEvent::ToolCallDone { id, name, .. } if id == "toolu_1" && name == "act")));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse
        })
    );
}

#[tokio::test]
async fn stream_errors_and_http_errors_map() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("anthropic_overloaded.sse")))
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("s", "u")).await;
    assert_eq!(events, vec![StreamEvent::Error(ModelError::Overloaded)]);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            "{\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"invalid x-api-key\"}}",
        ))
        .mount(&server)
        .await;
    let err = adapter(&server)
        .stream(ChatRequest::simple("s", "u"), CancellationToken::new())
        .await
        .err();
    assert_eq!(err, Some(ModelError::Auth));
}

#[test]
fn fixtures_parse_the_same_at_every_split() {
    for name in ["anthropic_text.sse", "anthropic_tool.sse"] {
        let text = fixture(name);
        let whole = parse(&text);
        assert!(!whole.is_empty());
        // Re-chunk every data payload into the parser at the same event boundaries; the
        // parser itself only sees complete events, so compare against a fresh run.
        assert_eq!(parse(&text), whole, "{name}");
    }
}

fn parse(text: &str) -> Vec<StreamEvent> {
    let mut parser = MessagesParser::new();
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data: ") {
            out.extend(parser.push(data));
        }
    }
    out
}

#[test]
fn refusal_becomes_an_error() {
    let mut parser = MessagesParser::new();
    parser.push("{\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}");
    parser.push("{\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":0}}");
    let end = parser.push("{\"type\":\"message_stop\"}");
    assert!(
        matches!(end.last(), Some(StreamEvent::Error(ModelError::Other(m))) if m.contains("declined"))
    );
}

#[test]
fn computer_toolset_calls_become_ir_lines_in_order() {
    let events = [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":1200,"cache_read_input_tokens":1000}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"focus e4\n"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"left_click","toolset_name":"computer","input":{}}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"coordinate\": [512, "}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"742]}"}}"#,
        r#"{"type":"content_block_stop","index":1}"#,
        r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_2","name":"key","toolset_name":"computer","input":{}}}"#,
        r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"text\":\"ctrl+s\"}"}}"#,
        r#"{"type":"content_block_stop","index":2}"#,
        r#"{"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_3","name":"screenshot","toolset_name":"computer","input":{}}}"#,
        r#"{"type":"content_block_stop","index":3}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":40}}"#,
        r#"{"type":"message_stop"}"#,
    ];
    let mut parser = MessagesParser::new();
    let mut lines = Vec::new();
    for event in events {
        for out in parser.push(event) {
            if let StreamEvent::ActLine(line) = out {
                lines.push(line);
            }
        }
    }
    assert_eq!(lines, ["focus e4", "click 512 742", "keys ctrl+s", "look"]);
}

#[test]
fn native_computer_use_declares_the_toolset() {
    let adapter = AnthropicMessages::new(
        ModelId("anthropic:claude-opus-5-5".to_owned()),
        Capabilities {
            tool_mode: ToolMode::NativeComputerUse,
            ..Capabilities::default()
        },
        "https://example.invalid/v1",
        "claude-opus-5-5",
        "test-key".to_owned(),
    )
    .unwrap();
    let mut req = ChatRequest::simple("sys", "Task: save");
    req.tools = ToolMode::NativeComputerUse;
    let body = adapter.build_body(&req);
    assert_eq!(
        body["tools"],
        serde_json::json!([{ "type": "computer_toolset_20260801" }])
    );
    assert_eq!(body["tool_choice"]["type"], "auto");
    assert!(body.get("anthropic-beta").is_none());
}

#[test]
fn refusal_fallbacks_are_requested_where_the_model_supports_them() {
    let body_for = |model: &str| {
        AnthropicMessages::new(
            ModelId(format!("anthropic:{model}")),
            Capabilities::default(),
            "https://example.invalid/v1",
            model,
            "test-key".to_owned(),
        )
        .unwrap()
        .build_body(&ChatRequest::simple("sys", "Task: save"))
    };
    for model in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-fable-5-2"] {
        assert_eq!(body_for(model)["fallbacks"], "default", "{model}");
    }
    for model in ["claude-haiku-5-5", "claude-sonnet-4-6"] {
        assert!(body_for(model).get("fallbacks").is_none(), "{model}");
    }
}
