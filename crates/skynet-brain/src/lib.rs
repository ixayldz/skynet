//! Brain: task state machine, planner loop, prompt builder, decider, executor and settle
//! detector (`docs/07-BRAIN.md`). Depends only on core, ir, safety and models, never on
//! platform crates.

#![warn(clippy::pedantic)]

mod actions;
mod decider;
mod evidence;
mod executor;
mod highlight;
mod loop_guard;
mod model_decider;
mod planner;
mod prompt;
mod recipe;
mod reflex;
mod runlog;
mod settle;
mod state;
mod steering;
pub use steering::VoiceInterruption;
mod task;

pub use decider::{Decider, Decision, DecisionContext, DecisionQuestion, HeuristicDecider};
pub use executor::{Executor, KillCheck, drive_only, switches_window};
pub use highlight::{action_screen_rect, screen_ink, screen_target, window_center};
pub use loop_guard::LoopGuard;
pub use model_decider::{DECIDER_TIMEOUT, DeciderRisk, ModelDecider};
pub use planner::{
    Confirmer, Planner, PlannerConfig, Speaker, ToolBridge, UserResponder, first_observe_request,
};
pub use prompt::{LIVE_PROMPT, PLANNER_PROMPT, PromptBuilder, TurnRecord};
pub use recipe::{
    ElementSelector, ExecutedStep, MATCH_THRESHOLD, NEAR_THRESHOLD, Params, Recipe, RecipeMatch,
    RecipeStep, TRUSTED_AFTER, appeared, extract_params, extract_params_with_model, fill_expect,
    fill_step, find_match, near_matches, params_from_reply, record, resolve, selector_for,
};
pub use reflex::{DEFAULT_SCROLL, REPEAT_WINDOW, Reflex, ReflexGrammar, click_at, early_step};
pub use runlog::{RunEvent, RunRecorder};
pub use settle::{
    OPEN_MAX_MS, SettleParams, SettleResult, SettleState, SettleTracker, wait_settle,
};
pub use state::{PAUSED_FOR_USER, TaskMachine};
pub use task::{Effect, TaskEvent, TaskLimits, TaskOutcome, TaskState};
