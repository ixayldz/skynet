//! Task state, events, effects and limits (`docs/07-BRAIN.md` §3–4).
//!
//! The pure machine's public vocabulary: [`crate::state::TaskMachine`] produces [`Effect`]s
//! and consumes [`TaskEvent`]s.

use std::time::Duration;

use jarvis_core::config::BrainConfig;
use jarvis_core::ir::{Action, ActionEnvelope, ActionOutcome, WaitCond};
use jarvis_core::model::ModelError;
use jarvis_core::obs::Observation;
use jarvis_core::traits::OverlayCmd;
use jarvis_safety::GatedAction;

use crate::settle::SettleResult;

/// Hard limits for one task (`[brain]` in `jarvis.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskLimits {
    /// Maximum planner turns (model calls).
    pub max_turns: u32,
    /// Maximum executed actions.
    pub max_actions: u32,
    /// Timeout for one planner turn.
    pub turn_timeout: Duration,
    /// Timeout for the whole task.
    pub task_timeout: Duration,
}

impl TaskLimits {
    /// Limits from `[brain]`.
    #[must_use]
    pub fn from_config(config: &BrainConfig) -> Self {
        Self {
            max_turns: config.max_turns,
            max_actions: config.max_actions,
            turn_timeout: Duration::from_secs(config.turn_timeout_s),
            task_timeout: Duration::from_secs(config.task_timeout_s),
        }
    }
}

impl Default for TaskLimits {
    fn default() -> Self {
        Self::from_config(&BrainConfig::default())
    }
}

/// How a task ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskOutcome {
    /// The planner said `done` (and verification agreed, unless `verified` is false).
    Done {
        /// One-sentence summary.
        summary: String,
        /// Whether the decider confirmed the goal.
        verified: bool,
    },
    /// The task failed and cannot continue.
    Failed {
        /// Plain-language reason.
        reason: String,
    },
    /// The kill switch or cancellation stopped the task.
    Stopped,
    /// The planner needs an answer from the user.
    NeedsUser {
        /// The question to ask.
        question: String,
    },
}

/// State of the task machine (`docs/07-BRAIN.md` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Not started.
    Idle,
    /// Waiting for the first observation.
    Preparing,
    /// A model turn is streaming.
    Planning,
    /// Actions are executing or settling within a turn.
    Acting,
    /// Waiting for a fresh observation (new turn, replan or verification).
    Observing,
    /// Waiting for the user to approve an action.
    AwaitingConfirm,
    /// Waiting for the user's answer to `ask`.
    AwaitingUser,
    /// Checking the goal after `done`.
    Verifying,
    /// Finished successfully.
    Done,
    /// Finished with an error.
    Failed,
    /// Stopped by the user.
    Stopped,
}

/// Inputs the planner feeds back into the machine.
#[derive(Debug, Clone)]
pub enum TaskEvent {
    /// Start the task.
    Start,
    /// A fresh observation.
    Observation(Observation),
    /// One complete action line from the model.
    Line {
        /// Raw line.
        text: String,
        /// 1-based position in the streamed reply.
        line_no: u32,
    },
    /// The safety gate's decision for the pending action.
    Gated(GatedAction),
    /// The executor's result for the pending action.
    Outcome {
        /// Action that ran.
        action: Action,
        /// What happened.
        outcome: ActionOutcome,
    },
    /// The user approved or rejected a confirmation.
    Confirm(bool),
    /// The UI settled after an action.
    Settled(SettleResult),
    /// A `wait` action finished.
    Waited {
        /// Whether the condition was met.
        ok: bool,
        /// Human-readable note.
        note: String,
    },
    /// The user's answer to `ask`; `None` means no answer (timeout/cancel).
    Answer(Option<String>),
    /// The decider's verification result.
    Verified {
        /// Whether the goal is met.
        met: bool,
        /// Why not, when `met` is false.
        reason: String,
    },
    /// The model stream ended.
    TurnEnded,
    /// The model stream failed.
    ModelError(ModelError),
    /// The perceiver failed.
    ObserveFailed(String),
    /// The task or turn timeout expired.
    TimedOut,
    /// The kill switch fired.
    /// The user used the mouse or keyboard during a Drive-mode task (FR-52): pause.
    UserInput,
    Killed,
}

/// What the planner must do next.
#[derive(Debug, Clone)]
pub enum Effect {
    /// Take an observation (optionally with a frame).
    Observe {
        /// Ask the perceiver for an image too.
        include_frame: bool,
    },
    /// Call the model with the machine's current prompt.
    CallModel,
    /// Run the safety gate for this envelope.
    Gate(ActionEnvelope),
    /// Execute an allowed action.
    Execute(GatedAction),
    /// Ask the user to approve an action.
    Confirm(GatedAction),
    /// Wait for the UI to settle.
    Settle {
        /// Use the longer `open` deadline and require a new window.
        after_open: bool,
        /// Override the maximum wait (`wait settle N`).
        max_ms: Option<u32>,
    },
    /// Wait for a UI condition.
    Wait {
        /// Condition.
        cond: WaitCond,
        /// Maximum wait.
        timeout_ms: u32,
    },
    /// Show something on the overlay.
    Overlay(OverlayCmd),
    /// Show/speak a short reply.
    Speak(String),
    /// Ask the user a question and wait.
    Ask(String),
    /// Verify the goal with the decider.
    Verify,
    /// End the task.
    Finish(TaskOutcome),
}
