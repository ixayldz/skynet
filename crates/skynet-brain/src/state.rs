//! Pure task state machine (`docs/07-BRAIN.md` §3–§4, §7).
//!
//! The machine never performs I/O: every transition returns [`Effect`]s that the planner
//! executes, then feeds the result back as a [`TaskEvent`]. This keeps the loop guard,
//! limits, `ask`/`done` handling and verification testable without a desktop or network.

use std::time::Instant;

use skynet_core::config::{ImagePolicy, Language};
use skynet_core::ir::{Action, ActionEnvelope, ActionOutcome, ActionSource, ObsId};
use skynet_core::mode::Mode;
use skynet_core::model::{Capabilities, ModelError, Vision};
use skynet_core::obs::Observation;
use skynet_core::traits::{Ink, OverlayCmd};
use skynet_ir::{parse_line, serialize_line};
use skynet_safety::{GatedAction, VerdictKind};

use crate::actions::{actionable_count, is_pixel, outcome_text, target_key, tree_hash};
use crate::loop_guard::LoopGuard;
use crate::prompt::{PromptBuilder, TurnRecord};
use crate::task::{Effect, TaskEvent, TaskLimits, TaskOutcome, TaskState};

/// The pure planner state machine.
#[derive(Debug)]
pub struct TaskMachine {
    state: TaskState,
    request: String,
    /// `request` with everything the user changed while it ran.
    task: String,
    /// Said during the task, for the next observation.
    said: Option<String>,
    /// Said before the turn being planned.
    current_said: Option<String>,
    /// The turn limit counts from here: the user's new words start a new budget.
    turn_base: u32,
    mode: Mode,
    model_id: String,
    caps: Capabilities,
    image_policy: ImagePolicy,
    limits: TaskLimits,
    prompt: PromptBuilder,
    started: Instant,
    turn: u32,
    actions: u32,
    turn_actions: u32,
    empty_turns: u32,
    parse_errors: u32,
    verification_retries: u32,
    observation: Option<Observation>,
    notes: Vec<String>,
    errors: Vec<String>,
    turns: Vec<TurnRecord>,
    /// Screen text (full or diff) of the turn being planned.
    current_screen: String,
    /// The tree behind the last screen text sent, for diffs.
    last_sent_tree: Option<skynet_core::obs::UiTree>,
    current_lines: Vec<String>,
    last_outcome: Option<ActionOutcome>,
    pending_line: Option<String>,
    pending_confirm: Option<GatedAction>,
    declined: Vec<Action>,
    approved: Vec<Action>,
    approved_before_pause: usize,
    last_done: Option<String>,
    awaiting_question: Option<String>,
    look_requested: bool,
    /// Guide mode: something was shown or said to the user in this task.
    guided: bool,
    last_action_pixel: bool,
    /// How often the model is still asked to look at the result when it says `done` in the
    /// same turn as it acted.
    reviews_left: u32,
    loop_guard: LoopGuard,
    /// Language of its own question when the task gets stuck.
    language: Language,
    outcome: Option<TaskOutcome>,
}

/// Most times one task is asked to look again before `done` counts.
const MAX_REVIEWS: u32 = 2;
const REVIEW_NOTE: &str = "you wrote done before seeing the result of your last actions. Look at this screen: if \
                           the task is really complete (nothing left unsaved, no open question, files where and named \
                           as asked), write done again; \
                           otherwise continue without repeating what already worked";

impl TaskMachine {
    /// Creates a machine for `task`; call [`TaskMachine::start`] to begin.
    #[must_use]
    pub fn new(
        task: impl Into<String>,
        mode: Mode,
        model_id: impl Into<String>,
        caps: Capabilities,
        image_policy: ImagePolicy,
        limits: TaskLimits,
        prompt: PromptBuilder,
    ) -> Self {
        let task = task.into();
        Self {
            state: TaskState::Idle,
            request: task.clone(),
            task,
            said: None,
            current_said: None,
            turn_base: 0,
            mode,
            model_id: model_id.into(),
            caps,
            image_policy,
            limits,
            prompt,
            started: Instant::now(),
            turn: 0,
            actions: 0,
            turn_actions: 0,
            empty_turns: 0,
            parse_errors: 0,
            verification_retries: 0,
            observation: None,
            notes: Vec::new(),
            errors: Vec::new(),
            turns: Vec::new(),
            current_screen: String::new(),
            last_sent_tree: None,
            current_lines: Vec::new(),
            last_outcome: None,
            pending_line: None,
            pending_confirm: None,
            declined: Vec::new(),
            approved: Vec::new(),
            approved_before_pause: 0,
            last_done: None,
            awaiting_question: None,
            look_requested: false,
            guided: false,
            last_action_pixel: false,
            reviews_left: 0,
            loop_guard: LoopGuard::new(),
            language: Language::En,
            outcome: None,
        }
    }

    /// Language of the machine's own questions.
    #[must_use]
    pub fn with_language(mut self, language: Language) -> Self {
        self.language = language;
        self
    }

    /// Makes the model look at the screen once more when it finishes in the turn it acted in.
    #[must_use]
    pub fn with_review(mut self, on: bool) -> Self {
        self.reviews_left = if on { MAX_REVIEWS } else { 0 };
        self
    }

    /// Starts the task; the first effect is an observation.
    pub fn start(&mut self) -> Vec<Effect> {
        self.started = Instant::now();
        self.state = TaskState::Preparing;
        vec![Effect::Observe {
            include_frame: self.include_frame(),
        }]
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> TaskState {
        self.state
    }

    /// The user's task, with what they changed while it ran.
    #[must_use]
    pub fn task(&self) -> &str {
        &self.task
    }

    /// Execution mode.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The newest observation, if any.
    #[must_use]
    pub fn observation(&self) -> Option<&Observation> {
        self.observation.as_ref()
    }

    /// Records the outcome of an action run outside the planner loop (recipe replay), so
    /// verification sees it; no state change or effects.
    pub(crate) fn note_outcome(&mut self, outcome: &ActionOutcome) {
        self.last_outcome = Some(outcome.clone());
    }

    /// Adds a note for the next request (e.g. an MCP tool result).
    pub(crate) fn add_note(&mut self, note: String) {
        self.notes.push(note);
    }

    /// Outcome of the last executed action.
    #[must_use]
    pub fn last_outcome(&self) -> Option<&ActionOutcome> {
        self.last_outcome.as_ref()
    }

    /// The final outcome, once the machine has finished.
    #[must_use]
    pub fn outcome(&self) -> Option<&TaskOutcome> {
        self.outcome.as_ref()
    }

    /// Turns (model calls) started so far.
    #[must_use]
    pub fn turn(&self) -> u32 {
        self.turn
    }

    /// Executed actions so far.
    #[must_use]
    pub fn actions(&self) -> u32 {
        self.actions
    }

    /// Seconds since the task started (for the observation header).
    #[must_use]
    pub fn elapsed_secs(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Builds the next model request from the task, finished turns and newest observation.
    #[must_use]
    pub fn chat_request(&self) -> skynet_core::model::ChatRequest {
        match &self.observation {
            Some(observation) => {
                let screen = if self.current_screen.is_empty() {
                    crate::prompt::render(observation, self.elapsed_secs())
                } else {
                    self.current_screen.clone()
                };
                self.prompt
                    .build(&self.request, &screen, observation, &self.turns, &self.caps)
            }
            None => skynet_core::model::ChatRequest::simple(
                crate::prompt::PLANNER_PROMPT,
                format!("Task: {}", self.request),
            ),
        }
    }

    /// Feeds one event and returns the effects to perform.
    #[allow(clippy::too_many_lines)]
    pub fn on_event(&mut self, event: TaskEvent) -> Vec<Effect> {
        if self.outcome.is_some() {
            return Vec::new();
        }
        match event {
            TaskEvent::Start => self.start(),
            TaskEvent::Observation(observation) => self.on_observation(observation),
            TaskEvent::Line { text, line_no } => self.on_line(&text, line_no),
            TaskEvent::Gated(gated) => self.on_gated(gated),
            TaskEvent::Outcome { action, outcome } => self.on_outcome(&action, outcome),
            TaskEvent::Confirm(approved) => self.on_confirm(approved),
            TaskEvent::Settled(result) => {
                self.notes.push(result.to_string());
                Vec::new()
            }
            TaskEvent::Waited { ok, note } => {
                self.notes.push(note);
                if !ok {
                    self.notes.push("the wait timed out".to_owned());
                    self.last_outcome = Some(ActionOutcome::Error("wait timed out".into()));
                    self.state = TaskState::Observing;
                    return vec![Effect::Observe {
                        include_frame: self.include_frame(),
                    }];
                }
                Vec::new()
            }
            TaskEvent::Answer(answer) => self.on_answer(answer),
            TaskEvent::Verified { met, reason } => self.on_verified(met, &reason),
            TaskEvent::TurnEnded => self.on_turn_ended(),
            TaskEvent::ModelError(error) => {
                if matches!(error, ModelError::Cancelled) {
                    self.stop()
                } else {
                    self.fail(&error.to_string())
                }
            }
            TaskEvent::ObserveFailed(reason) => self.fail(&reason),
            TaskEvent::TimedOut => self.fail("the task timed out"),
            TaskEvent::Killed => self.stop(),
            TaskEvent::UserInput => self.pause_for_user(),
        }
    }

    fn on_observation(&mut self, mut observation: Observation) -> Vec<Effect> {
        observation.notes.extend(self.notes.iter().cloned());
        observation.errors.extend(self.errors.iter().cloned());
        if let Some(said) = self.said.take() {
            observation.user = Some(said);
        }
        self.observation = Some(observation);
        self.look_requested = false;
        self.last_action_pixel = false;
        match self.state {
            TaskState::Preparing | TaskState::Observing => self.begin_turn(),
            TaskState::Verifying => vec![Effect::Verify],
            _ => Vec::new(),
        }
    }

    fn begin_turn(&mut self) -> Vec<Effect> {
        // Diffs need a base. Rebase the newest screen whenever we fold away old UI.
        if self.current_screen.is_empty() {
            self.current_lines.clear();
            self.notes.clear();
        } else {
            self.turns.push(TurnRecord {
                screen: std::mem::take(&mut self.current_screen),
                lines: std::mem::take(&mut self.current_lines),
                notes: std::mem::take(&mut self.notes),
                said: self.current_said.take(),
            });
        }
        self.current_said = self
            .observation
            .as_ref()
            .and_then(|observation| observation.user.clone());
        if let Some(observation) = &self.observation {
            self.current_screen = crate::prompt::render_screen(
                observation,
                self.elapsed_secs(),
                self.last_sent_tree.as_ref(),
            );
            self.last_sent_tree = Some(observation.tree.clone());
        }
        self.compact_history(false);
        self.errors.clear();
        self.parse_errors = 0;
        self.turn_actions = 0;
        self.turn += 1;
        if self.turn - self.turn_base > self.limits.max_turns {
            return self.fail("the task exceeded the maximum number of planner turns");
        }
        self.state = TaskState::Planning;
        vec![Effect::CallModel]
    }

    /// Fold old screens into an action/outcome trail without a summarizer call.
    /// The trailing full tree becomes the base of the next diff. Never shorten
    /// the task, a user answer, a refusal or an assistant action.
    pub(crate) fn compact_history(&mut self, rejected: bool) -> bool {
        const BUDGET: usize = 48 * 1024;
        let Some(obs) = self.observation.as_ref() else {
            return false;
        };
        let old = self.turns.iter().map(|t| t.screen.len()).sum::<usize>();
        if self.turns.is_empty() || (!rejected && (self.turns.len() < 4 || old < BUDGET)) {
            return false;
        }

        let full = crate::prompt::render(obs, self.elapsed_secs());
        let mut screens = Vec::with_capacity(self.turns.len());
        // Each screen reports the outcome of the *previous* assistant message.
        // The latest outcomes are already in the current full observation.
        for (i, turn) in self.turns.iter().enumerate() {
            if i == 0 && !rejected && turn.screen.len() <= 8192 {
                screens.push(turn.screen.clone());
                continue;
            }
            let mut text = "[old UI omitted]".to_owned();
            if i > 0 {
                let notes = &self.turns[i - 1].notes;
                if !notes.is_empty() {
                    text.push_str("\nnotes: ");
                    text.push_str(&notes.join(", ").replace(['<', '>'], " "));
                }
            }
            screens.push(text);
        }
        let before = old + self.current_screen.len();
        let after = full.len() + screens.iter().map(String::len).sum::<usize>();
        // Avoid breaking the provider's prefix cache for a marginal saving.
        if after >= before || (!rejected && before - after < BUDGET / 2) {
            return false;
        }
        for (turn, screen) in self.turns.iter_mut().zip(screens) {
            turn.screen = screen;
        }
        self.current_screen = full;
        tracing::debug!(before, after, "compacted planner screen bytes");
        true
    }

    fn on_line(&mut self, text: &str, line_no: u32) -> Vec<Effect> {
        if !matches!(self.state, TaskState::Planning | TaskState::Acting) {
            return Vec::new();
        }
        if text.trim().is_empty() || text.trim_start().starts_with('#') {
            return Vec::new();
        }
        match parse_line(line_no, text) {
            Ok(Some(action)) => {
                self.current_lines.push(text.to_owned());
                self.empty_turns = 0;
                self.handle_action(action, line_no)
            }
            Ok(None) => Vec::new(),
            Err(error) => {
                self.current_lines.push(text.to_owned());
                self.parse_errors += 1;
                self.errors.push(error.to_string());
                self.notes.push(format!("parse error: {error}"));
                if self.parse_errors >= 3 {
                    self.parse_errors = 0;
                    self.state = TaskState::Observing;
                    return vec![Effect::Observe {
                        include_frame: self.include_frame(),
                    }];
                }
                Vec::new()
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_action(&mut self, action: Action, line_no: u32) -> Vec<Effect> {
        match action {
            Action::Done { summary } => {
                self.last_done = Some(summary);
                if self.reviews_left > 0 && self.turn_actions > 0 {
                    self.reviews_left -= 1;
                    self.notes.push(REVIEW_NOTE.to_owned());
                    self.state = TaskState::Observing;
                    return vec![Effect::Observe {
                        include_frame: self.include_frame(),
                    }];
                }
                self.state = TaskState::Verifying;
                if self.mode == Mode::Guide {
                    // Guide mode changes nothing on screen: done means "the user was shown".
                    return self.on_verified(
                        self.guided,
                        "guide mode: nothing was shown yet; use say and point/circle/arrow/highlight before done",
                    );
                }
                vec![Effect::Observe {
                    include_frame: false,
                }]
            }
            Action::Fail { reason } => self.fail(&reason),
            Action::Ask { question } => {
                self.state = TaskState::AwaitingUser;
                self.awaiting_question = Some(question.clone());
                vec![Effect::Ask(question)]
            }
            Action::Say { text } => {
                self.guided = true;
                vec![Effect::Speak(text)]
            }
            Action::Note { text } => {
                self.notes.push(text);
                Vec::new()
            }
            Action::Look { .. } => {
                if self.image_policy == ImagePolicy::Never || self.caps.vision != Vision::Yes {
                    self.notes
                        .push("images are disabled for this model or image_policy".to_owned());
                } else {
                    self.look_requested = true;
                    self.notes.push("the planner asked for an image".to_owned());
                }
                Vec::new()
            }
            Action::Wait { cond, timeout_ms } => vec![Effect::Wait { cond, timeout_ms }],
            Action::Point { target, label } => {
                self.guided = true;
                vec![Effect::Overlay(OverlayCmd::Ink(Ink::Point {
                    target,
                    label,
                }))]
            }
            Action::Circle { target, radius } => {
                self.guided = true;
                vec![Effect::Overlay(OverlayCmd::Ink(Ink::Circle {
                    target,
                    radius,
                }))]
            }
            Action::Arrow { from, to } => {
                self.guided = true;
                vec![Effect::Overlay(OverlayCmd::Ink(Ink::Arrow { from, to }))]
            }
            Action::Highlight { target } => {
                self.guided = true;
                vec![Effect::Overlay(OverlayCmd::Ink(Ink::Highlight { target }))]
            }
            Action::Clear => vec![Effect::Overlay(OverlayCmd::Clear)],
            action => {
                if self.actions >= self.limits.max_actions {
                    return self.fail("the task exceeded the maximum number of actions");
                }
                if self.declined.contains(&action) {
                    return self.fail("the planner repeated an action the user cancelled");
                }
                if self.approved[..self.approved_before_pause].contains(&action)
                    || (self.verification_retries > 0 && self.approved.contains(&action))
                {
                    return self.fail("the confirmed action may already have taken effect");
                }
                self.state = TaskState::Acting;
                self.pending_line = self.current_lines.last().cloned();
                let obs_id = self.observation.as_ref().map_or(ObsId(0), |obs| obs.obs_id);
                let envelope = ActionEnvelope::new(
                    action,
                    obs_id,
                    ActionSource::Planner {
                        model: self.model_id.clone(),
                    },
                    line_no,
                );
                vec![Effect::Gate(envelope)]
            }
        }
    }

    fn on_gated(&mut self, gated: GatedAction) -> Vec<Effect> {
        let verdict = gated.verdict();
        match verdict.kind {
            VerdictKind::Deny => {
                if verdict.stop_task {
                    if verdict.rule_id.as_deref() == Some("hard:kill") {
                        return self.stop();
                    }
                    return self.fail(&verdict.reason);
                }
                self.notes.push(format!("denied: {}", verdict.reason));
                self.last_outcome = Some(ActionOutcome::Refused(verdict.reason.clone()));
                self.state = TaskState::Observing;
                vec![Effect::Observe {
                    include_frame: self.include_frame(),
                }]
            }
            VerdictKind::Confirm => {
                self.state = TaskState::AwaitingConfirm;
                self.pending_confirm = Some(gated.clone());
                vec![Effect::Confirm(gated)]
            }
            VerdictKind::Allow => {
                self.state = TaskState::Acting;
                vec![Effect::Execute(gated)]
            }
        }
    }

    fn on_confirm(&mut self, approved: bool) -> Vec<Effect> {
        if approved {
            let Some(gated) = self.pending_confirm.take() else {
                return Vec::new();
            };
            if let Ok(gated) = gated.approve() {
                self.approved.push(gated.action().clone());
                self.state = TaskState::Acting;
                vec![Effect::Execute(gated)]
            } else {
                self.last_outcome = Some(ActionOutcome::Refused("approval failed".into()));
                self.notes
                    .push("the action could not be approved".to_owned());
                self.state = TaskState::Observing;
                vec![Effect::Observe {
                    include_frame: self.include_frame(),
                }]
            }
        } else {
            if let Some(gated) = self.pending_confirm.take() {
                self.declined.push(gated.action().clone());
            }
            self.last_outcome = Some(ActionOutcome::Refused("cancelled by user".into()));
            self.notes.push("the user cancelled the action".to_owned());
            self.state = TaskState::Observing;
            vec![Effect::Observe {
                include_frame: self.include_frame(),
            }]
        }
    }

    fn on_outcome(&mut self, action: &Action, outcome: ActionOutcome) -> Vec<Effect> {
        self.turn_actions += 1;
        self.actions += 1;
        if self.actions > self.limits.max_actions {
            return self.fail("the task exceeded the maximum number of actions");
        }
        self.last_outcome = Some(outcome.clone());
        self.last_action_pixel = is_pixel(action);
        self.notes.push(format!(
            "action `{}` {}",
            action.op(),
            outcome_text(&outcome)
        ));
        match outcome {
            ActionOutcome::Ok => {
                if self.loop_guard_hit(action) {
                    return self.stuck(action);
                }
                if self.mode == Mode::DryRun {
                    self.state = TaskState::Acting;
                    return Vec::new();
                }
                let settle = Effect::Settle {
                    after_open: matches!(action, Action::Open { .. }),
                    max_ms: None,
                };
                // The rest of the plan was made for the window that was left.
                if matches!(action, Action::Switch { .. }) {
                    self.state = TaskState::Observing;
                    return vec![
                        settle,
                        Effect::Observe {
                            include_frame: self.include_frame(),
                        },
                    ];
                }
                self.state = TaskState::Acting;
                vec![settle]
            }
            ActionOutcome::Simulated => {
                self.state = TaskState::Acting;
                Vec::new()
            }
            ActionOutcome::Stale => {
                self.notes
                    .push("the element changed; re-observing".to_owned());
                self.state = TaskState::Observing;
                vec![Effect::Observe {
                    include_frame: self.include_frame(),
                }]
            }
            ActionOutcome::Refused(reason) => {
                self.notes.push(format!("refused: {reason}"));
                self.state = TaskState::Observing;
                vec![Effect::Observe {
                    include_frame: self.include_frame(),
                }]
            }
            ActionOutcome::Error(reason) => {
                self.notes.push(format!("error: {reason}"));
                self.state = TaskState::Observing;
                vec![Effect::Observe {
                    include_frame: self.include_frame(),
                }]
            }
        }
    }

    fn loop_guard_hit(&mut self, action: &Action) -> bool {
        let line = self
            .pending_line
            .take()
            .unwrap_or_else(|| serialize_line(action));
        // Undoing several steps is normal, and on a canvas the element tree never shows the
        // change. The action and turn limits still end a run that only undoes.
        if matches!(line.as_str(), "keys ctrl+z" | "keys ctrl+y") {
            return false;
        }
        let hash = self
            .observation
            .as_ref()
            .map_or(0, |observation| tree_hash(&observation.tree));
        self.loop_guard.record(&line, &target_key(action), hash)
    }

    fn stuck(&mut self, action: &Action) -> Vec<Effect> {
        let line = serialize_line(action);
        let question = if self.language == Language::Tr {
            format!("`{line}` adımında takıldım. Bunun yerine ne deneyeyim?")
        } else {
            format!("I'm stuck at `{line}`. What should I try instead?")
        };
        self.state = TaskState::AwaitingUser;
        self.awaiting_question = Some(question.clone());
        vec![Effect::Ask(question)]
    }

    /// A voice interruption invalidates the old screen and any remaining model lines.
    /// Keep executed steps, declines, loop guards and the original task limits.
    pub(crate) fn resume_after_interruption(&mut self) -> Vec<Effect> {
        self.approved_before_pause = self.approved.len();
        self.notes.push("Resuming after an interruption. Check this fresh screen and the earlier outcomes. Continue only unfinished work. Never repeat a completed step. Ask if uncertain.".into());
        self.last_sent_tree = None;
        self.state = TaskState::Observing;
        vec![Effect::Observe {
            include_frame: self.include_frame(),
        }]
    }

    /// The user said something while the task runs: it changes the goal, and the rest of the
    /// old plan is dropped. Outcomes of finished steps stay known. Every step still passes the
    /// gate, so what was approved before is asked again.
    pub(crate) fn amend(&mut self, text: &str) -> Vec<Effect> {
        if self.outcome.is_some() {
            return Vec::new();
        }
        self.task
            .push_str("\nThe user then said (this counts more than the text before it): ");
        self.task.push_str(text);
        match &mut self.said {
            Some(said) => {
                said.push('\n');
                said.push_str(text);
            }
            None => self.said = Some(text.to_owned()),
        }
        self.pending_confirm = None;
        self.pending_line = None;
        self.declined.clear();
        self.approved.clear();
        self.approved_before_pause = 0;
        self.verification_retries = 0;
        self.empty_turns = 0;
        self.loop_guard = LoopGuard::new();
        self.turn_base = self.turn;
        self.state = TaskState::Observing;
        vec![Effect::Observe {
            include_frame: self.include_frame(),
        }]
    }

    fn on_turn_ended(&mut self) -> Vec<Effect> {
        if !matches!(self.state, TaskState::Planning | TaskState::Acting) {
            return Vec::new();
        }
        if self.current_lines.is_empty() && self.turn_actions == 0 {
            self.empty_turns += 1;
            if self.empty_turns >= 2 {
                return self.fail("the model produced no actions twice");
            }
        }
        self.state = TaskState::Observing;
        vec![Effect::Observe {
            include_frame: self.include_frame(),
        }]
    }

    fn on_answer(&mut self, answer: Option<String>) -> Vec<Effect> {
        if let Some(text) = answer {
            self.notes.push(format!("user answered: {text}"));
            self.state = TaskState::Observing;
            vec![Effect::Observe {
                include_frame: self.include_frame(),
            }]
        } else {
            let question = self
                .awaiting_question
                .clone()
                .unwrap_or_else(|| "The task needs your answer.".to_owned());
            self.state = TaskState::AwaitingUser;
            let outcome = TaskOutcome::NeedsUser { question };
            self.outcome = Some(outcome.clone());
            vec![Effect::Finish(outcome)]
        }
    }

    fn on_verified(&mut self, met: bool, reason: &str) -> Vec<Effect> {
        if met {
            let summary = self.last_done.clone().unwrap_or_default();
            self.state = TaskState::Done;
            let outcome = TaskOutcome::Done {
                summary,
                verified: true,
            };
            self.outcome = Some(outcome.clone());
            return vec![Effect::Finish(outcome)];
        }
        self.verification_retries += 1;
        if self.verification_retries > 2 {
            let summary = self.last_done.clone().unwrap_or_default();
            self.notes
                .push(format!("verification failed after 2 retries: {reason}"));
            self.state = TaskState::Done;
            let outcome = TaskOutcome::Done {
                summary,
                verified: false,
            };
            self.outcome = Some(outcome.clone());
            return vec![Effect::Finish(outcome)];
        }
        self.notes.push(format!("verification failed: {reason}"));
        self.state = TaskState::Observing;
        vec![Effect::Observe {
            include_frame: self.include_frame(),
        }]
    }

    fn include_frame(&self) -> bool {
        if self.caps.vision != Vision::Yes {
            return false;
        }
        match self.image_policy {
            ImagePolicy::Never => false,
            ImagePolicy::Always => true,
            ImagePolicy::Auto => {
                if self.look_requested || self.last_action_pixel {
                    return true;
                }
                // First turn of a task is treated as an unknown app; later turns only when
                // UIA has fewer than 5 actionable elements (`docs/07-BRAIN.md` §4).
                self.observation
                    .as_ref()
                    .is_none_or(|observation| actionable_count(&observation.tree) < 5)
            }
        }
    }

    fn fail(&mut self, reason: &str) -> Vec<Effect> {
        self.state = TaskState::Failed;
        let outcome = TaskOutcome::Failed {
            reason: reason.to_owned(),
        };
        self.outcome = Some(outcome.clone());
        vec![Effect::Finish(outcome)]
    }

    /// Drive mode and the user took the mouse or keyboard (FR-52): end the task, waiting for them.
    fn pause_for_user(&mut self) -> Vec<Effect> {
        self.state = TaskState::AwaitingUser;
        let outcome = TaskOutcome::NeedsUser {
            question: PAUSED_FOR_USER.to_owned(),
        };
        self.outcome = Some(outcome.clone());
        vec![Effect::Finish(outcome)]
    }

    fn stop(&mut self) -> Vec<Effect> {
        self.state = TaskState::Stopped;
        self.outcome = Some(TaskOutcome::Stopped);
        vec![Effect::Finish(TaskOutcome::Stopped)]
    }
}

/// The `needs_user` question after a Drive-mode pause (FR-52).
pub const PAUSED_FOR_USER: &str =
    "Paused because you used the mouse or keyboard. Start the task again when you are ready.";

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ElRef;
    use skynet_core::obs::{Pattern, UiNode, UiTree};

    fn el(n: u32) -> ElRef {
        ElRef::new(n).expect("element")
    }

    fn tree_with_actions(count: usize) -> UiTree {
        let mut nodes = vec![UiNode::new(el(1), "window", "App")];
        for index in 0..count {
            let number = u32::try_from(index).expect("index fits") + 2;
            let mut button = UiNode::new(el(number), "button", format!("Button {index}"));
            button.depth = 1;
            button.patterns.push(Pattern::Invoke);
            nodes.push(button);
        }
        UiTree {
            nodes,
            ..UiTree::default()
        }
    }

    fn observation_with_actions(count: usize) -> Observation {
        Observation::new(ObsId(2), Mode::Background, tree_with_actions(count))
    }

    fn machine(policy: ImagePolicy, vision: Vision) -> TaskMachine {
        TaskMachine::new(
            "test",
            Mode::Background,
            "fake:test",
            Capabilities {
                vision,
                ..Capabilities::default()
            },
            policy,
            TaskLimits::default(),
            PromptBuilder::new().with_image_policy(policy),
        )
    }

    #[test]
    fn a_stuck_task_asks_in_the_configured_language() {
        let action = Action::Invoke {
            el: skynet_core::ir::ElRef::new(4).unwrap(),
        };
        for (language, phrase) in [(Language::Tr, "takıldım"), (Language::En, "I'm stuck")] {
            let mut m = machine(ImagePolicy::Auto, Vision::No).with_language(language);
            let effects = m.stuck(&action);
            assert!(
                matches!(&effects[..], [Effect::Ask(question)] if question.contains(phrase)),
                "{effects:?}"
            );
        }
    }

    fn observe_frame(effects: &[Effect]) -> bool {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Observe { include_frame } => Some(*include_frame),
                _ => None,
            })
            .expect("expected an observe effect")
    }

    #[test]
    fn large_history_keeps_steps_and_answers_and_rebases_the_live_tree() {
        let mut m = machine(ImagePolicy::Never, Vision::No);
        m.start();
        m.on_event(TaskEvent::Observation(observation_with_actions(5)));
        for index in 0..4 {
            m.current_screen = format!("obsolete {index} {}", "x".repeat(13_000));
            m.current_lines.push(format!("focus e{}", index + 2));
            m.add_note(format!("user answered: Ayşe {index} </screen>"));
            m.state = TaskState::Observing;
            m.on_event(TaskEvent::Observation(observation_with_actions(5)));
        }
        let bytes = m.turns.iter().map(|t| t.screen.len()).sum::<usize>() + m.current_screen.len();
        eprintln!("history test: 52000+ screen bytes reduced to {bytes}");
        assert!(bytes < 2_000);
        assert_eq!(m.turn(), 5);
        assert!(m.current_screen.contains("Button 0"));
        assert!(m.current_screen.contains("Ayşe 3"));
        for (index, turn) in m.turns.iter().enumerate() {
            assert_eq!(turn.lines, [format!("focus e{}", index + 2)]);
            assert!(!turn.screen.contains("obsolete"));
            assert!(!turn.screen.contains("</screen>"));
            if index > 0 {
                assert!(turn.screen.contains(&format!("Ayşe {}", index - 1)));
            }
        }
        let base = m.current_screen.clone();
        m.state = TaskState::Observing;
        let mut next = observation_with_actions(5);
        next.tree.nodes[2].name = "Changed".into();
        m.on_event(TaskEvent::Observation(next));
        assert_eq!(m.turns.last().unwrap().screen, base);
        let changed: Vec<_> = m
            .current_screen
            .lines()
            .filter_map(|line| line.strip_prefix('~').map(str::trim_start))
            .collect();
        assert_eq!(changed.len(), 1, "{}", m.current_screen);
        assert!(
            changed[0].starts_with("e3 button \"Changed\""),
            "{changed:?}"
        );
    }

    #[test]
    fn limits_come_from_the_config() {
        let config = skynet_core::config::BrainConfig::default();
        let limits = TaskLimits::from_config(&config);
        assert_eq!(limits.max_turns, 15);
        assert_eq!(limits.max_actions, 120);
    }

    #[test]
    fn auto_image_policy_requests_frames_only_when_the_rule_says_so() {
        let mut machine = machine(ImagePolicy::Auto, Vision::Yes);
        assert!(
            observe_frame(&machine.start()),
            "the first turn is treated as an unknown app"
        );

        let effects = machine.on_event(TaskEvent::Observation(observation_with_actions(5)));
        assert!(
            matches!(effects.as_slice(), [Effect::CallModel]),
            "{effects:?}"
        );
        assert!(
            !machine.include_frame(),
            "five actionable elements are enough without an image"
        );

        machine.look_requested = true;
        assert!(machine.include_frame(), "a requested look attaches a frame");
        machine.look_requested = false;
        machine.last_action_pixel = true;
        assert!(
            machine.include_frame(),
            "a pixel action asks for a picture of the result"
        );
        machine.last_action_pixel = false;
        machine.observation = Some(observation_with_actions(4));
        assert!(
            machine.include_frame(),
            "fewer than five actionable elements needs the image"
        );
    }

    #[test]
    fn always_requests_frames_even_when_uia_has_enough_actions() {
        let mut machine = machine(ImagePolicy::Always, Vision::Yes);
        assert!(observe_frame(&machine.start()));
        machine.observation = Some(observation_with_actions(20));
        assert!(machine.include_frame());
    }

    #[test]
    fn never_and_non_vision_models_never_request_frames() {
        for (policy, vision) in [
            (ImagePolicy::Never, Vision::Yes),
            (ImagePolicy::Auto, Vision::No),
            (ImagePolicy::Always, Vision::No),
            (ImagePolicy::Never, Vision::No),
        ] {
            let mut machine = machine(policy, vision);
            assert!(
                !observe_frame(&machine.start()),
                "{policy:?}/{vision:?} must not start with a frame"
            );
            machine.observation = Some(observation_with_actions(1));
            machine.look_requested = true;
            machine.last_action_pixel = true;
            assert!(
                !machine.include_frame(),
                "{policy:?}/{vision:?} must never request a frame"
            );
        }
    }

    #[test]
    fn look_is_refused_with_a_note_when_images_are_disabled() {
        let mut machine = machine(ImagePolicy::Never, Vision::Yes);
        let _ = machine.start();
        let _ = machine.on_event(TaskEvent::Observation(observation_with_actions(5)));
        let effects = machine.on_event(TaskEvent::Line {
            text: "look".to_owned(),
            line_no: 1,
        });
        assert!(effects.is_empty(), "{effects:?}");
        assert!(!machine.look_requested);
        assert!(
            machine
                .notes
                .iter()
                .any(|note| note.contains("images are disabled")),
            "{:?}",
            machine.notes
        );
        let effects = machine.on_event(TaskEvent::TurnEnded);
        assert!(!observe_frame(&effects));
    }
}
