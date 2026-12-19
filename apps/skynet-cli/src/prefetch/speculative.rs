//! Hold an unopened planner stream until the real planner requests the exact same
//! first turn. No executor, tool bridge, or confirmation is available here.
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use skynet_brain::{
    Decision, DecisionContext, DecisionQuestion, PromptBuilder, TaskEvent, TaskLimits, TaskMachine,
};
use skynet_core::model::{
    Block, Capabilities, ChatRequest, EventStream, ModelAdapter, ModelError, ModelId,
};
use tokio::sync::oneshot;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::Prefetcher;
use crate::run_cmd::TaskContext;

#[derive(Default)]
pub(crate) struct Partials {
    text: String,
    pending: Option<(DropGuard, oneshot::Receiver<Held>)>,
    disabled: bool,
}

impl Partials {
    pub(crate) fn push(
        &mut self,
        delta: &str,
        prefetch: &Prefetcher,
        ctx: &TaskContext,
        stop: &CancellationToken,
    ) {
        if self.disabled || delta.is_empty() {
            return;
        }
        self.pending = None;
        if self.text.len().saturating_add(delta.len()) > 4096 {
            self.disabled = true;
            return;
        }
        self.text.push_str(delta);
        let Some(decider) = ctx.decider.clone() else {
            return;
        };
        let Some((observation, _)) = prefetch
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observation
            .clone()
        else {
            return;
        };
        let task = self.text.clone();
        let policy = ctx.config.perception.image_policy;
        let limits = TaskLimits::from_config(&ctx.config.brain);
        let prompt = PromptBuilder::new()
            .with_model_notes(ctx.model_notes.clone())
            .with_image_policy(policy);
        let adapter = Arc::clone(&ctx.adapter);
        let cancel = stop.child_token();
        let (tx, rx) = oneshot::channel();
        self.pending = Some((cancel.clone().drop_guard(), rx));
        tokio::spawn(async move {
            let prepare = async {
                // Coalesce bursts and keep the decider off the critical path.
                tokio::time::sleep(Duration::from_millis(300)).await;
                let question = DecisionQuestion::IsRequestComplete {
                    partial_transcript: task.clone(),
                };
                let context = DecisionContext {
                    task: task.clone(),
                    mode: observation.mode,
                    observation: observation.clone(),
                    last_outcome: None,
                };
                let decision = tokio::time::timeout(
                    Duration::from_millis(800),
                    decider.decide(question, context),
                )
                .await
                .ok()?
                .ok()?;
                if !confident(&decision) {
                    return None;
                }
                let mut machine = TaskMachine::new(
                    task,
                    observation.mode,
                    adapter.id().0.clone(),
                    adapter.caps().clone(),
                    policy,
                    limits,
                    prompt,
                );
                let _ = machine.start();
                let _ = machine.on_event(TaskEvent::Observation(observation));
                let expected = machine.chat_request();
                let mut partial = expected.clone();
                partial
                    .system
                    .push(Block::Text("(user may still be speaking)".to_owned()));
                let stream = adapter.stream(partial, cancel.clone()).await.ok()?;
                Some(Held { expected, stream })
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                result = tokio::time::timeout(Duration::from_secs(5), prepare) => {
                    if let Ok(Some(held)) = result { let _ = tx.send(held); }
                    else { cancel.cancel(); }
                }
            }
        });
    }

    pub(crate) fn finish(
        self,
        text: &str,
        adapter: &Arc<dyn ModelAdapter>,
    ) -> Option<Arc<dyn ModelAdapter>> {
        if self.disabled || self.text != text {
            return None;
        }
        let (guard, mut rx) = self.pending?;
        let held = rx.try_recv().ok()?;
        Some(Arc::new(FirstTurn {
            adapter: Arc::clone(adapter),
            held: Mutex::new(Some((guard, held))),
        }))
    }
}

fn confident(decision: &Decision) -> bool {
    matches!(decision, Decision::Score(score) if (0.8..=1.0).contains(score))
}

struct Held {
    expected: ChatRequest,
    stream: EventStream,
}

struct FirstTurn {
    adapter: Arc<dyn ModelAdapter>,
    held: Mutex<Option<(DropGuard, Held)>>,
}

#[async_trait::async_trait]
impl ModelAdapter for FirstTurn {
    fn id(&self) -> &ModelId {
        self.adapter.id()
    }
    fn caps(&self) -> &Capabilities {
        self.adapter.caps()
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ModelError> {
        let held = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((guard, held)) = held.filter(|(_, held)| held.expected == req) {
            return Ok(held
                .stream
                .take_until(async move {
                    let _guard = guard;
                    cancel.cancelled().await;
                })
                .boxed());
        }
        self.adapter.stream(req, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_scored_complete_answers_start_a_turn() {
        assert!(confident(&Decision::Score(0.8)));
        assert!(!confident(&Decision::Score(0.79)));
        assert!(!confident(&Decision::Score(f32::NAN)));
        assert!(!confident(&Decision::Yes));
    }

    fn ready() -> (Partials, CancellationToken, ChatRequest) {
        let token = CancellationToken::new();
        let (tx, rx) = oneshot::channel();
        let expected = ChatRequest::simple("system", "task and screen");
        let held = Held {
            expected: expected.clone(),
            stream: futures::stream::iter([skynet_core::model::StreamEvent::ActLine(
                "done".to_owned(),
            )])
            .boxed(),
        };
        assert!(tx.send(held).is_ok());
        (
            Partials {
                text: "task".to_owned(),
                pending: Some((token.clone().drop_guard(), rx)),
                disabled: false,
            },
            token,
            expected,
        )
    }

    #[tokio::test]
    async fn only_identical_first_turn_can_consume_held_stream() {
        let adapter: Arc<dyn ModelAdapter> = Arc::new(skynet_models::FakeAdapter::from_script(
            "fake:x",
            "done",
            Capabilities::default(),
            1,
        ));

        let (partials, token, _) = ready();
        assert!(partials.finish("task!", &adapter).is_none());
        assert!(token.is_cancelled());

        let (partials, token, request) = ready();
        let first = partials.finish("task", &adapter).unwrap();
        let mut stream = first
            .stream(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(
            stream.next().await,
            Some(skynet_core::model::StreamEvent::ActLine(_))
        ));

        drop(stream);
        assert!(token.is_cancelled());
        let mut fresh = first
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(
            fresh.next().await,
            Some(skynet_core::model::StreamEvent::TextDelta(_))
        ));
    }

    #[tokio::test]
    async fn changed_screen_cancels_and_starts_fresh() {
        let adapter: Arc<dyn ModelAdapter> = Arc::new(skynet_models::FakeAdapter::from_script(
            "fake:x",
            "done",
            Capabilities::default(),
            1,
        ));

        let (partials, token, _) = ready();
        let first = partials.finish("task", &adapter).unwrap();
        let request = ChatRequest::simple("system", "task and NEW screen");
        let mut fresh = first
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(
            fresh.next().await,
            Some(skynet_core::model::StreamEvent::TextDelta(_))
        ));
        assert!(token.is_cancelled());
    }
}
