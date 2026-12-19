//! T1.9: the Gemini adapter against a local mock server with recorded SSE.

use futures::StreamExt;
use skynet_core::model::{
    Capabilities, ChatRequest, ModelAdapter, ModelError, ModelId, StopReason, StreamEvent, ToolMode,
};
use skynet_models::Gemini;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path, query_param};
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

fn adapter(server: &MockServer) -> Gemini {
    Gemini::new(
        ModelId("gemini:gemini-x".to_owned()),
        Capabilities::default(),
        &format!("{}/v1beta", server.uri()),
        "gemini-x",
        "test-key".to_owned(),
    )
    .unwrap()
}

async fn run(adapter: &Gemini, req: ChatRequest) -> Vec<StreamEvent> {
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
async fn text_turn_skips_thoughts_and_reports_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
        .and(query_param("alt", "sse"))
        .and(header("x-goog-api-key", "test-key"))
        .respond_with(sse(&fixture("gemini_text.sse")))
        .expect(1)
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("rules", "task")).await;
    assert_eq!(
        act_lines(&events),
        vec!["focus e4", "type \"Merhaba dünya\"", "done \"ok\""]
    );
    assert!(events.contains(&StreamEvent::Usage {
        input: 200,
        output: 20,
        cached_input: 128
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
}

#[tokio::test]
async fn function_call_lines_arrive_whole() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("gemini_tool.sse")))
        .mount(&server)
        .await;
    let mut req = ChatRequest::simple("rules", "task");
    req.tools = ToolMode::ActTool;
    let events = run(&adapter(&server), req).await;
    assert_eq!(act_lines(&events), vec!["set e11 \"kedi\"", "invoke e12"]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolCallDone { name, .. } if name == "act"))
    );
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse
        })
    );
}

#[tokio::test]
async fn blocked_prompts_and_http_errors_map() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("gemini_blocked.sse")))
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("s", "u")).await;
    assert!(
        matches!(events.last(), Some(StreamEvent::Error(ModelError::Other(m))) if m.contains("SAFETY"))
    );

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403).set_body_string("{\"error\":{\"code\":403}}"))
        .mount(&server)
        .await;
    let err = adapter(&server)
        .stream(ChatRequest::simple("s", "u"), CancellationToken::new())
        .await
        .err();
    assert_eq!(err, Some(ModelError::Auth));
}

#[test]
fn gemini_computer_use_calls_scale_to_the_sent_screenshot() {
    let mut parser = skynet_models::GeminiParser::new().with_computer_use(Some((1000, 500)));
    let events = parser.push(
        r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"click","args":{"x":500,"y":500,"intent":"search box"}}}]}}]}"#,
    );
    let lines: Vec<String> = events
        .into_iter()
        .filter_map(|e| match e {
            skynet_core::model::StreamEvent::ActLine(line) => Some(line),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["click 500 250"]);
}
