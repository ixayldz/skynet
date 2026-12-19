//! Live check against DeepSeek (needs DEEPSEEK_API_KEY and network). Run by hand:
//! `cargo test -p skynet-models --test live_deepseek -- --ignored --nocapture`.

use std::time::Instant;

use futures::StreamExt;
use skynet_core::model::{ChatRequest, StreamEvent, ToolMode};
use skynet_models::{Catalog, Registry, create_adapter, list_models};
use tokio_util::sync::CancellationToken;

const SYSTEM: &str = "You control a Windows computer through action lines. Reply with action lines only, \
one per line, no explanations. Grammar examples: focus e4 | type \"text\" | invoke e12 | done \"summary\".";

fn key() -> Option<String> {
    std::env::var("DEEPSEEK_API_KEY")
        .ok()
        .filter(|k| !k.is_empty())
}

async fn turn(mode: ToolMode) {
    let Some(key) = key() else {
        println!("DEEPSEEK_API_KEY is not set; skipping");
        return;
    };
    let adapter = create_adapter(
        &"deepseek:deepseek-flash".parse().unwrap(),
        &Catalog::builtin(),
        &Registry::builtin(),
        Some(key),
    )
    .unwrap();
    let mut req = ChatRequest::simple(
        SYSTEM,
        "Observation: e4 edit \"Search\", e12 button \"Search\". Task: search for kedi. \
         Write the actions: focus the field, type kedi, invoke the button, then done.",
    );
    req.tools = mode;
    req.max_output_tokens = 200;
    let started = Instant::now();
    let mut stream = adapter.stream(req, CancellationToken::new()).await.unwrap();
    let mut first_line_ms = None;
    let mut lines = Vec::new();
    let mut usage = None;
    while let Some(event) = stream.next().await {
        match event {
            StreamEvent::ActLine(line) => {
                first_line_ms.get_or_insert(started.elapsed().as_millis());
                lines.push(line);
            }
            StreamEvent::Usage { .. } => usage = Some(event),
            StreamEvent::Error(err) => panic!("model error: {err}"),
            _ => {}
        }
    }
    println!(
        "{mode:?}: first action line after {first_line_ms:?} ms, total {} ms, {usage:?}",
        started.elapsed().as_millis()
    );
    for line in &lines {
        println!("  {line}");
    }
    let parsed = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| {
            matches!(
                skynet_ir::parse_line(u32::try_from(*i).unwrap() + 1, l),
                Ok(Some(_))
            )
        })
        .count();
    assert!(
        parsed >= 3,
        "expected at least 3 valid action lines, got {lines:?}"
    );
}

#[tokio::test]
#[ignore = "calls the real DeepSeek API"]
async fn deepseek_grammar_mode() {
    turn(ToolMode::LineGrammar).await;
}

#[tokio::test]
#[ignore = "calls the real DeepSeek API"]
async fn deepseek_tool_mode() {
    turn(ToolMode::ActTool).await;
}

#[tokio::test]
#[ignore = "calls the real DeepSeek API"]
async fn deepseek_lists_models() {
    let Some(key) = key() else {
        return;
    };
    let models = list_models("https://api.deepseek.com", Some(&key))
        .await
        .unwrap();
    println!("{models:?}");
    assert!(models.iter().any(|m| m == "deepseek-flash"));
}
