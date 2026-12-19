//! Run recording hooks for the six latency clocks (`docs/11-TESTING-EVAL.md` §4).
//!
//! The planner emits [`RunEvent`]s at the points where an observation is built, a request is
//! sent, the first token arrives, an action line is parsed, the action is dispatched, and the
//! UI settles. The CLI turns them into `runs/<session>.jsonl`; tests capture them in memory.

use skynet_core::ir::{ActionOutcome, ObsId};
use skynet_core::mode::Mode;

use crate::task::TaskOutcome;

/// One point of a planner run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    /// A task started.
    RunStarted {
        /// The user's task.
        task: String,
        /// Execution mode.
        mode: Mode,
        /// Provider string of the planner model.
        provider: String,
    },
    /// A fresh observation was built.
    Observation {
        /// Planner turn the observation belongs to.
        turn: u32,
        /// Observation id.
        obs: ObsId,
    },
    /// A prefetched observation (taken while the user was still speaking) was used for
    /// `turn` instead of a fresh one (`docs/07-BRAIN.md` §8).
    ObservationPrefetched {
        /// Planner turn the observation belongs to.
        turn: u32,
        /// Observation id.
        obs: ObsId,
    },
    /// The request of `turn` was sent to the model.
    RequestSent {
        /// Planner turn.
        turn: u32,
    },
    /// The first stream event of `turn` arrived.
    FirstToken {
        /// Planner turn.
        turn: u32,
    },
    /// One complete action line was received.
    LineParsed {
        /// Planner turn.
        turn: u32,
        /// 1-based line number in the streamed reply.
        line: u32,
        /// Raw line grammar text.
        text: String,
    },
    /// The action of `line` passed the gate and is being dispatched.
    Dispatched {
        /// Planner turn.
        turn: u32,
        /// 1-based line number.
        line: u32,
    },
    /// The action of `line` finished executing.
    ActionFinished {
        /// Planner turn.
        turn: u32,
        /// 1-based line number.
        line: u32,
        /// Executor result.
        outcome: ActionOutcome,
    },
    /// The UI settled (or the wait timed out) after the action of `line`.
    Settled {
        /// Planner turn.
        turn: u32,
        /// 1-based line number.
        line: u32,
        /// Whether the UI reached a quiet state.
        settled: bool,
    },
    /// The model reported token usage for `turn`.
    Usage {
        /// Planner turn.
        turn: u32,
        /// Input tokens.
        input: u32,
        /// Output tokens.
        output: u32,
        /// Input tokens served from the prompt cache.
        cached_input: u32,
    },
    /// The task finished.
    Finished {
        /// How it ended.
        outcome: TaskOutcome,
    },
}

/// Receives [`RunEvent`]s. Implementations must be cheap and must not block the planner.
pub trait RunRecorder: Send + Sync {
    /// Records one event.
    fn record(&self, event: RunEvent);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MemoryRecorder {
        events: Mutex<Vec<RunEvent>>,
    }

    impl RunRecorder for MemoryRecorder {
        fn record(&self, event: RunEvent) {
            self.events.lock().expect("recorder mutex").push(event);
        }
    }

    #[test]
    fn recorder_trait_records_events() {
        let concrete = Arc::new(MemoryRecorder::default());
        let recorder: Arc<dyn RunRecorder> = concrete.clone();
        recorder.record(RunEvent::RequestSent { turn: 1 });
        assert_eq!(concrete.events.lock().expect("recorder mutex").len(), 1);
    }
}
