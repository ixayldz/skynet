//! T1.10: the OpenAI Responses adapter against a local mock server with recorded SSE.

use futures::StreamExt;
use skynet_core::model::{
    Capabilities, ChatRequest, ModelAdapter, ModelError, ModelId, StopReason, StreamEvent, ToolMode,
};
use skynet_models::OpenAiResponses;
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

fn adapter(server: &MockServer) -> OpenAiResponses {
    OpenAiResponses::new(
        ModelId("openai:m".to_owned()),
        Capabilities::default(),
        &format!("{}/v1", server.uri()),
        "m",
        "test-key".to_owned(),
    )
    .unwrap()
}

async fn run(adapter: &OpenAiResponses, req: ChatRequest) -> Vec<StreamEvent> {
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
async fn text_turn_streams_lines_and_cached_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", "Bearer test-key"))
        .respond_with(sse(&fixture("responses_text.sse")))
        .expect(1)
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("rules", "task")).await;
    assert_eq!(
        act_lines(&events),
        vec!["focus e4", "type \"Merhaba dünya\"", "done \"ok\""]
    );
    assert!(events.contains(&StreamEvent::Usage {
        input: 500,
        output: 18,
        cached_input: 384
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
}

#[tokio::test]
async fn function_call_arguments_stream_into_lines() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("responses_tool.sse")))
        .mount(&server)
        .await;
    let mut req = ChatRequest::simple("rules", "task");
    req.tools = ToolMode::ActTool;
    let events = run(&adapter(&server), req).await;
    assert_eq!(act_lines(&events), vec!["set e11 \"kedi\"", "invoke e12"]);
    assert!(events.iter().any(|e| matches!(e,
        StreamEvent::ToolCallDone { id, name, .. } if id == "call_1" && name == "act")));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse
        })
    );
}

#[tokio::test]
async fn failed_responses_and_http_errors_map() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&fixture("responses_failed.sse")))
        .mount(&server)
        .await;
    let events = run(&adapter(&server), ChatRequest::simple("s", "u")).await;
    assert_eq!(events, vec![StreamEvent::Error(ModelError::Overloaded)]);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let err = adapter(&server)
        .stream(ChatRequest::simple("s", "u"), CancellationToken::new())
        .await
        .err();
    assert_eq!(err, Some(ModelError::Auth));
}

#[test]
fn openai_computer_calls_become_ir_lines() {
    let mut parser = skynet_models::ResponsesParser::new();
    let events = parser.push(
        r#"{"type":"response.output_item.done","item":{"type":"computer_call","call_id":"c","actions":[{"type":"click","button":"left","x":5,"y":6},{"type":"type","text":"hi"}]}}"#,
    );
    let lines: Vec<String> = events
        .into_iter()
        .filter_map(|e| match e {
            skynet_core::model::StreamEvent::ActLine(line) => Some(line),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["click 5 6", "type \"hi\""]);
}
