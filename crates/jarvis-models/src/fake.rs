//! `FakeAdapter` (`docs/04-MODEL-ADAPTERS.md` §4.5): replays a script for tests and demos.
//!
//! Script: sections separated by lines that are exactly `---`, one section per turn. Each
//! section is streamed in small random chunks (seeded RNG) so the line splitter and the JSON
//! extractor are exercised at random boundaries. Directive lines at the top of a section:
//! - `!delay <ms>`: wait before each chunk (simulates a slow model);
//! - `!error <kind>`: the turn fails with `auth`, `rate_limited`, `overloaded`, `network`,
//!   `timeout` or `context_too_long`;
//! - `!tool`: the rest of the section is the JSON arguments of the `act` tool.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use jarvis_core::model::{
    Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId, StopReason,
    StreamEvent,
};
use jarvis_ir::{ActExtractor, LineSplitter};
use tokio_util::sync::CancellationToken;

/// One scripted turn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Turn {
    delay: Option<Duration>,
    error: Option<String>,
    tool: bool,
    body: String,
}

/// A scripted model.
#[derive(Debug)]
pub struct FakeAdapter {
    id: ModelId,
    caps: Capabilities,
    turns: Vec<Turn>,
    next: AtomicUsize,
    seed: u64,
}

impl FakeAdapter {
    /// A fake adapter replaying `script` with chunking seed `seed`.
    #[must_use]
    pub fn from_script(id: impl Into<String>, script: &str, caps: Capabilities, seed: u64) -> Self {
        Self {
            id: ModelId(id.into()),
            caps,
            turns: parse_script(script),
            next: AtomicUsize::new(0),
            seed,
        }
    }

    /// Number of scripted turns.
    #[must_use]
    pub fn turns(&self) -> usize {
        self.turns.len()
    }
}

fn parse_script(script: &str) -> Vec<Turn> {
    let normalized = script.replace("\r\n", "\n");
    let mut sections = Vec::new();
    let mut current = String::new();
    for line in normalized.split_inclusive('\n') {
        if line.trim_end_matches('\n') == "---" {
            sections.push(std::mem::take(&mut current));
        } else {
            current.push_str(line);
        }
    }
    sections.push(current);
    sections
        .into_iter()
        .map(|section| {
            let mut turn = Turn {
                delay: None,
                error: None,
                tool: false,
                body: String::new(),
            };
            let mut body_started = false;
            for line in section.split_inclusive('\n') {
                let trimmed = line.trim();
                if !body_started {
                    if let Some(ms) = trimmed.strip_prefix("!delay ") {
                        turn.delay = ms.trim().parse().ok().map(Duration::from_millis);
                        continue;
                    }
                    if let Some(kind) = trimmed.strip_prefix("!error ") {
                        turn.error = Some(kind.trim().to_owned());
                        continue;
                    }
                    if trimmed == "!tool" {
                        turn.tool = true;
                        continue;
                    }
                    body_started = true;
                }
                turn.body.push_str(line);
            }
            turn
        })
        .collect()
}

fn scripted_error(kind: &str) -> ModelError {
    match kind {
        "auth" => ModelError::Auth,
        "rate_limited" => ModelError::RateLimited {
            retry_after: Some(Duration::from_millis(10)),
        },
        "overloaded" => ModelError::Overloaded,
        "network" => ModelError::network("scripted network failure"),
        "timeout" => ModelError::Timeout,
        "context_too_long" => ModelError::ContextTooLong,
        other => ModelError::other(&format!("scripted error `{other}`")),
    }
}

/// Small deterministic RNG (xorshift64*), enough for chunk sizes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// 1..=max.
    fn chunk_len(&mut self, max: u64) -> usize {
        usize::try_from(self.next() % max + 1).unwrap_or(1)
    }
}

/// Splits text into random chunks of 1..=8 characters (never inside a character).
fn random_chunks(text: &str, seed: u64) -> Vec<String> {
    let mut rng = Rng(seed | 1);
    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let len = rng.chunk_len(8).min(chars.len() - i);
        chunks.push(chars[i..i + len].iter().collect());
        i += len;
    }
    chunks
}

/// Builds the event list of one turn.
fn turn_events(turn: &Turn, chunks: &[String], request_chars: usize) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    if turn.tool {
        let mut extractor = ActExtractor::new();
        for chunk in chunks {
            for line in extractor.push(chunk) {
                events.push(StreamEvent::ActLine(line.text));
            }
        }
        if let Err(err) = extractor.finish() {
            events.push(StreamEvent::Error(ModelError::bad_request(
                &err.to_string(),
            )));
            return events;
        }
        events.push(StreamEvent::ToolCallDone {
            id: "fake-call".to_owned(),
            name: "act".to_owned(),
            args_json: turn.body.trim().to_owned(),
        });
    } else {
        let mut splitter = LineSplitter::new();
        for chunk in chunks {
            events.push(StreamEvent::TextDelta(chunk.clone()));
            for line in splitter.push(chunk) {
                if !line.text.trim().is_empty() {
                    events.push(StreamEvent::ActLine(line.text));
                }
            }
        }
        if let Some(line) = splitter.finish() {
            if !line.text.trim().is_empty() {
                events.push(StreamEvent::ActLine(line.text));
            }
        }
    }
    events.push(StreamEvent::Usage {
        input: u32::try_from(request_chars / 4).unwrap_or(u32::MAX),
        output: u32::try_from(turn.body.chars().count() / 4).unwrap_or(u32::MAX),
        cached_input: 0,
    });
    events.push(StreamEvent::Done {
        stop_reason: if turn.tool {
            StopReason::ToolUse
        } else {
            StopReason::EndTurn
        },
    });
    events
}

fn request_chars(req: &ChatRequest) -> usize {
    let text = |blocks: &[jarvis_core::model::Block]| -> usize {
        blocks
            .iter()
            .map(|b| match b {
                jarvis_core::model::Block::Text(t) => t.chars().count(),
                _ => 0,
            })
            .sum()
    };
    text(&req.system) + req.messages.iter().map(|m| text(&m.content)).sum::<usize>()
}

#[async_trait]
impl ModelAdapter for FakeAdapter {
    fn id(&self) -> &ModelId {
        &self.id
    }

    fn caps(&self) -> &Capabilities {
        &self.caps
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ModelError> {
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        let Some(turn) = self.turns.get(index).cloned() else {
            return Err(ModelError::other("the fake script has no more turns"));
        };
        if let Some(kind) = &turn.error {
            return Err(scripted_error(kind));
        }
        let seed = self
            .seed
            .wrapping_add(index as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let chunks = random_chunks(&turn.body, seed);
        let events: VecDeque<StreamEvent> = turn_events(&turn, &chunks, request_chars(&req)).into();
        let delay = turn.delay;
        let stream = futures::stream::unfold(
            (events, cancel, false),
            move |(mut events, cancel, cancelled)| async move {
                if cancelled {
                    return None;
                }
                if cancel.is_cancelled() {
                    return Some((
                        StreamEvent::Error(ModelError::Cancelled),
                        (events, cancel, true),
                    ));
                }
                let event = events.pop_front()?;
                if let Some(delay) = delay {
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = cancel.cancelled() => {
                            return Some((StreamEvent::Error(ModelError::Cancelled), (events, cancel, true)));
                        }
                    }
                }
                Some((event, (events, cancel, false)))
            },
        );
        Ok(stream.boxed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(script: &str, seed: u64) -> FakeAdapter {
        FakeAdapter::from_script("fake:test", script, Capabilities::default(), seed)
    }

    async fn collect(adapter: &FakeAdapter) -> Result<Vec<StreamEvent>, ModelError> {
        let stream = adapter
            .stream(ChatRequest::simple("sys", "task"), CancellationToken::new())
            .await?;
        Ok(stream.collect().await)
    }

    fn act_lines(events: &[StreamEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ActLine(line) => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn script_sections_and_directives() {
        let turns = parse_script(
            "focus e4\n---\n!delay 5\n!tool\n{\"lines\":[\"done \\\"ok\\\"\"]}\n---\n!error rate_limited\n",
        );
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].body, "focus e4\n");
        assert_eq!(turns[1].delay, Some(Duration::from_millis(5)));
        assert!(turns[1].tool);
        assert_eq!(turns[2].error.as_deref(), Some("rate_limited"));
    }

    #[tokio::test]
    async fn streams_the_same_lines_for_any_seed() {
        let script = "focus e4\ntype \"Merhaba dünya 😀\"\n# comment\n\ndone \"ok\"";
        for seed in 0..50 {
            let events = collect(&adapter(script, seed)).await.unwrap();
            assert_eq!(
                act_lines(&events),
                vec![
                    "focus e4",
                    "type \"Merhaba dünya 😀\"",
                    "# comment",
                    "done \"ok\""
                ],
                "seed {seed}"
            );
            let text: String = events
                .iter()
                .filter_map(|e| match e {
                    StreamEvent::TextDelta(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, script);
            assert!(matches!(
                events.last(),
                Some(StreamEvent::Done {
                    stop_reason: StopReason::EndTurn
                })
            ));
        }
    }

    #[tokio::test]
    async fn tool_sections_go_through_the_json_extractor() {
        let script = "!tool\n{\"lines\": [\"focus e4\", \"type \\\"hi\\\"\"]}";
        let events = collect(&adapter(script, 7)).await.unwrap();
        assert_eq!(act_lines(&events), vec!["focus e4", "type \"hi\""]);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::ToolCallDone { name, .. } if name == "act"))
        );
    }

    #[tokio::test]
    async fn turns_advance_and_errors_are_scripted() {
        let fake = adapter("say \"one\"\n---\n!error overloaded\n", 1);
        assert_eq!(
            act_lines(&collect(&fake).await.unwrap()),
            vec!["say \"one\""]
        );
        assert_eq!(collect(&fake).await.unwrap_err(), ModelError::Overloaded);
        assert!(collect(&fake).await.is_err(), "script exhausted");
    }

    #[tokio::test]
    async fn cancellation_ends_the_stream() {
        let fake = adapter("!delay 50\nfocus e1\nfocus e2\nfocus e3\n", 3);
        let cancel = CancellationToken::new();
        let mut stream = fake
            .stream(ChatRequest::simple("s", "u"), cancel.clone())
            .await
            .unwrap();
        let first = stream.next().await;
        assert!(first.is_some());
        cancel.cancel();
        let rest: Vec<StreamEvent> = stream.collect().await;
        assert_eq!(rest, vec![StreamEvent::Error(ModelError::Cancelled)]);
    }
}
