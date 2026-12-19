//! Per-task metrics collected from planner [`RunEvent`]s.

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use skynet_brain::{RunEvent, RunRecorder};
use skynet_core::ir::ActionOutcome;

/// Counters and latencies of one planner run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMetrics {
    /// Model turns (requests sent).
    pub turns: u32,
    /// Number of usage events with valid input counts.
    pub usage_events: u32,
    /// Actions executed (any outcome).
    pub actions: u32,
    /// Actions that ended `ok` or `simulated`.
    pub ok_actions: u32,
    /// Input tokens over all turns.
    pub input_tokens: u64,
    /// Output tokens over all turns.
    pub output_tokens: u64,
    /// Cached input tokens over all turns.
    pub cached_input_tokens: u64,
    /// Per action: milliseconds from the turn's observation to the action settling.
    pub action_ms: Vec<u64>,
    /// Per turn: milliseconds from request sent to first token.
    pub first_token_ms: Vec<u64>,
}

#[derive(Default)]
struct State {
    metrics: RunMetrics,
    observed: Option<Instant>,
    sent: Option<Instant>,
}

/// A [`RunRecorder`] that keeps [`RunMetrics`] in memory.
#[derive(Default)]
pub struct EvalRecorder {
    state: Mutex<State>,
}

impl EvalRecorder {
    /// A recorder with no events yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The metrics so far.
    #[must_use]
    pub fn metrics(&self) -> RunMetrics {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .metrics
            .clone()
    }

    /// Records `event` as if it happened at `now` (tests use explicit instants).
    pub fn record_at(&self, event: RunEvent, now: Instant) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let since = |from: Option<Instant>| {
            from.map(|from| u64::try_from(now.duration_since(from).as_millis()).unwrap_or(u64::MAX))
        };
        match event {
            RunEvent::Observation { .. } | RunEvent::ObservationPrefetched { .. } => {
                state.observed = Some(now);
            }
            RunEvent::RequestSent { .. } => {
                state.metrics.turns += 1;
                state.sent = Some(now);
            }
            RunEvent::FirstToken { .. } => {
                if let Some(ms) = since(state.sent) {
                    state.metrics.first_token_ms.push(ms);
                }
            }
            RunEvent::ActionFinished { outcome, .. } => {
                state.metrics.actions += 1;
                if matches!(outcome, ActionOutcome::Ok | ActionOutcome::Simulated) {
                    state.metrics.ok_actions += 1;
                }
            }
            RunEvent::Settled { .. } => {
                if let Some(ms) = since(state.observed) {
                    state.metrics.action_ms.push(ms);
                }
            }
            RunEvent::Usage {
                input,
                output,
                cached_input,
                ..
            } => {
                if input > 0 && cached_input <= input {
                    state.metrics.usage_events += 1;
                }
                state.metrics.input_tokens += u64::from(input);
                state.metrics.output_tokens += u64::from(output);
                state.metrics.cached_input_tokens += u64::from(cached_input);
            }
            RunEvent::RunStarted { .. }
            | RunEvent::LineParsed { .. }
            | RunEvent::Dispatched { .. }
            | RunEvent::Finished { .. } => {}
        }
    }
}

impl RunRecorder for EvalRecorder {
    fn record(&self, event: RunEvent) {
        self.record_at(event, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use skynet_core::ir::ObsId;

    use super::*;

    #[test]
    fn counts_turns_actions_tokens_and_latencies() {
        let recorder = EvalRecorder::new();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        recorder.record_at(
            RunEvent::Observation {
                turn: 1,
                obs: ObsId(1),
            },
            at(0),
        );
        recorder.record_at(RunEvent::RequestSent { turn: 1 }, at(10));
        recorder.record_at(RunEvent::FirstToken { turn: 1 }, at(410));
        recorder.record_at(
            RunEvent::ActionFinished {
                turn: 1,
                line: 1,
                outcome: ActionOutcome::Ok,
            },
            at(600),
        );
        recorder.record_at(
            RunEvent::Settled {
                turn: 1,
                line: 1,
                settled: true,
            },
            at(700),
        );
        recorder.record_at(
            RunEvent::ActionFinished {
                turn: 1,
                line: 2,
                outcome: ActionOutcome::Stale,
            },
            at(800),
        );
        recorder.record_at(
            RunEvent::Usage {
                turn: 1,
                input: 1200,
                output: 30,
                cached_input: 1000,
            },
            at(900),
        );
        let metrics = recorder.metrics();
        assert_eq!(metrics.turns, 1);
        assert_eq!(metrics.usage_events, 1);
        assert_eq!(metrics.actions, 2);
        assert_eq!(metrics.ok_actions, 1);
        assert_eq!(metrics.first_token_ms, [400]);
        assert_eq!(metrics.action_ms, [700]);
        assert_eq!(
            (
                metrics.input_tokens,
                metrics.output_tokens,
                metrics.cached_input_tokens
            ),
            (1200, 30, 1000)
        );
    }
}
