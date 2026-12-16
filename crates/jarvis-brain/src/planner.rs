//! The planner loop: drives [`TaskMachine`] over a [`Perceiver`], a [`ModelAdapter`], the
//! safety gate and the [`Executor`] (`docs/07-BRAIN.md` §3–§5, §7).
//!
//! The state machine is pure; this module performs the I/O effects it asks for and feeds the
//! results back. The Windows wiring (`jarvis run`) lives in the runtime/CLI (T1.13).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use jarvis_core::config::SettleConfig;
use jarvis_core::ir::{Action, ActionOutcome, ObsId, WaitCond};
use jarvis_core::mode::Mode;
use jarvis_core::model::{ModelAdapter, ModelError, StreamEvent};
use jarvis_core::obs::{Frame, Observation};
use jarvis_core::traits::{
    Actuator, CompanionState, ExecContext, ObserveRequest, Overlay, OverlayCmd, Perceiver,
    ToastKind,
};
use jarvis_safety::{GateContext, GatedAction, SafetyGate};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::decider::{Decider, Decision, DecisionContext, DecisionQuestion, HeuristicDecider};
use crate::executor::{Executor, KillCheck};
use crate::highlight::{action_screen_rect, screen_ink, window_center};
use crate::prompt::PromptBuilder;
use crate::runlog::{RunEvent, RunRecorder};
use crate::settle::{SettleParams, SettleResult, wait_settle};
use crate::state::TaskMachine;
use crate::task::{Effect, TaskEvent, TaskLimits, TaskOutcome};

/// Asks the user to approve a `Confirm` verdict (terminal in T1.13, overlay in T1.14).
#[async_trait]
pub trait Confirmer: Send + Sync {
    /// Returns `true` when the user approved the action.
    async fn confirm(&self, gated: &GatedAction) -> bool;
}

/// Gets an answer to an `ask` line.
#[async_trait]
pub trait UserResponder: Send + Sync {
    /// Returns the answer, or `None` when there is nobody to answer (timeout/cancel).
    async fn answer(&self, question: &str) -> Option<String>;
}

/// Oldest prefetched observation the first turn may use (a push-to-talk hold is ≤ 30 s).
const PREFETCH_MAX_AGE: Duration = Duration::from_secs(30);

/// What the first turn will observe: the planner's own rule (a frame only when the model
/// has vision), so a prefetch taken while the user speaks can replace it.
#[must_use]
pub fn first_observe_request(
    caps: &jarvis_core::model::Capabilities,
    hwnd: Option<isize>,
) -> ObserveRequest {
    ObserveRequest {
        hwnd,
        include_frame: caps.vision == jarvis_core::model::Vision::Yes,
    }
}

/// Speaks `say` lines aloud (TTS). Must not block: start speaking and return.
pub trait Speaker: Send + Sync {
    /// Starts speaking `text`, replacing anything still being spoken.
    fn speak(&self, text: &str);
    /// Stops speaking at once (barge-in, kill switch).
    fn stop(&self);
}

/// Planner configuration (`[brain]`, `[settle]`).
#[derive(Debug, Clone)]
pub struct PlannerConfig {
    /// Turn/action/time limits.
    pub limits: TaskLimits,
    /// Settle detector timing.
    pub settle: SettleConfig,
    /// Static system prompt.
    pub system_prompt: String,
    /// Optional model-specific static notes.
    pub model_notes: Option<String>,
    /// Countdown shown on the confirmation pill (`[safety] confirm_timeout_s`).
    pub confirm_seconds: u32,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            limits: TaskLimits::default(),
            settle: SettleConfig::default(),
            system_prompt: crate::prompt::PLANNER_PROMPT.to_owned(),
            model_notes: None,
            confirm_seconds: 10,
        }
    }
}

/// Runs planner tasks end to end.
pub struct Planner {
    perceiver: Arc<dyn Perceiver>,
    adapter: Arc<dyn ModelAdapter>,
    executor: Executor,
    gate: SafetyGate,
    decider: Arc<dyn Decider>,
    confirmer: Arc<dyn Confirmer>,
    responder: Arc<dyn UserResponder>,
    speaker: Option<Arc<dyn Speaker>>,
    overlay: Option<Arc<dyn Overlay>>,
    killed: KillCheck,
    cancel: CancellationToken,
    frames: Option<watch::Receiver<Option<Frame>>>,
    recorder: Option<Arc<dyn RunRecorder>>,
    elevated: Option<Arc<dyn Fn(isize) -> bool + Send + Sync>>,
    target_hwnd: Option<isize>,
    initial_hwnd: Option<isize>,
    prefetched: Option<Observation>,
    companion_at: Option<jarvis_core::ir::Point>,
    target_lead: Duration,
    config: PlannerConfig,
    machine: TaskMachine,
}

impl Planner {
    /// Creates a planner with the heuristic decider, a deny-all confirmer and no responder.
    #[must_use]
    pub fn new(
        perceiver: Arc<dyn Perceiver>,
        adapter: Arc<dyn ModelAdapter>,
        actuator: Arc<dyn Actuator>,
        gate: SafetyGate,
        killed: KillCheck,
        config: PlannerConfig,
    ) -> Self {
        let executor = Executor::new(actuator, Arc::clone(&killed));
        let prompt = PromptBuilder::new()
            .with_system(config.system_prompt.clone())
            .with_model_notes(config.model_notes.clone());
        let machine = TaskMachine::new(
            "",
            Mode::DryRun,
            adapter.id().0.clone(),
            adapter.caps().clone(),
            config.limits,
            prompt,
        );
        Self {
            perceiver,
            adapter,
            executor,
            gate,
            decider: Arc::new(HeuristicDecider),
            confirmer: Arc::new(DenyConfirmer),
            responder: Arc::new(NoResponder),
            speaker: None,
            overlay: None,
            killed,
            cancel: CancellationToken::new(),
            frames: None,
            recorder: None,
            elevated: None,
            target_hwnd: None,
            initial_hwnd: None,
            prefetched: None,
            companion_at: None,
            target_lead: Duration::ZERO,
            config,
            machine,
        }
    }

    /// Uses `decider` for verification.
    #[must_use]
    pub fn with_decider(mut self, decider: Arc<dyn Decider>) -> Self {
        self.decider = decider;
        self
    }

    /// Uses `confirmer` for `Confirm` verdicts.
    #[must_use]
    pub fn with_confirmer(mut self, confirmer: Arc<dyn Confirmer>) -> Self {
        self.confirmer = confirmer;
        self
    }

    /// Uses `responder` for `ask` lines.
    #[must_use]
    pub fn with_responder(mut self, responder: Arc<dyn UserResponder>) -> Self {
        self.responder = responder;
        self
    }

    /// Speaks `say` lines with `speaker` (they are also shown as toasts).
    #[must_use]
    pub fn with_speaker(mut self, speaker: Arc<dyn Speaker>) -> Self {
        self.speaker = Some(speaker);
        self
    }

    /// Shows highlights/toasts on `overlay`.
    #[must_use]
    pub fn with_overlay(mut self, overlay: Arc<dyn Overlay>) -> Self {
        self.overlay = Some(overlay);
        self
    }

    /// Shows the target highlight `lead` before each action in Drive/Background
    /// (`docs/09-UI.md` §1: 200 ms). Zero (the default) still highlights, without waiting.
    #[must_use]
    pub fn with_target_lead(mut self, lead: Duration) -> Self {
        self.target_lead = lead;
        self
    }

    /// Also watches capture frames for settle detection.
    #[must_use]
    pub fn with_frames(mut self, frames: watch::Receiver<Option<Frame>>) -> Self {
        self.frames = Some(frames);
        self
    }

    /// Reports the six latency clocks to `recorder` (`docs/11-TESTING-EVAL.md` §4).
    #[must_use]
    pub fn with_recorder(mut self, recorder: Arc<dyn RunRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Uses `elevated` to fill `GateContext.target_elevated` for a target window.
    #[must_use]
    pub fn with_target_elevated(
        mut self,
        elevated: Arc<dyn Fn(isize) -> bool + Send + Sync>,
    ) -> Self {
        self.elevated = Some(elevated);
        self
    }

    /// Observes `hwnd` first instead of the foreground window (`--hwnd`).
    #[must_use]
    pub fn with_initial_target(mut self, hwnd: Option<isize>) -> Self {
        self.initial_hwnd = hwnd;
        self
    }

    /// Uses `observation` (taken while the user was speaking) for the first turn when it
    /// still fits: same window, a frame if the model wants one, at most 30 s old.
    #[must_use]
    pub fn with_prefetched_observation(mut self, observation: Option<Observation>) -> Self {
        self.prefetched = observation;
        self
    }

    /// Cancels model streams when `cancel` fires (kill switch, barge-in, new task).
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Runs one task to completion.
    pub async fn run(&mut self, task: &str, mode: Mode) -> TaskOutcome {
        let prompt = PromptBuilder::new()
            .with_system(self.config.system_prompt.clone())
            .with_model_notes(self.config.model_notes.clone());
        self.machine = TaskMachine::new(
            task,
            mode,
            self.adapter.id().0.clone(),
            self.adapter.caps().clone(),
            self.config.limits,
            prompt,
        );
        self.target_hwnd = self.initial_hwnd;
        self.gate.start_task(task);
        self.record(RunEvent::RunStarted {
            task: task.to_owned(),
            mode,
            provider: self.adapter.id().0.clone(),
        });
        self.companion_at = None;
        let outcome = self.drive().await;
        let finished = match &outcome {
            TaskOutcome::Done { .. } => CompanionState::Done,
            TaskOutcome::Failed { .. } => CompanionState::Error,
            TaskOutcome::NeedsUser { .. } | TaskOutcome::Stopped => CompanionState::Paused,
        };
        self.companion(finished, None);
        self.record(RunEvent::Finished {
            outcome: outcome.clone(),
        });
        outcome
    }

    async fn drive(&mut self) -> TaskOutcome {
        let started = Instant::now();
        let run_cancel = self.cancel.child_token();
        let mut queue: VecDeque<Effect> = self.machine.start().into();
        while let Some(effect) = queue.pop_front() {
            if (self.killed)() {
                run_cancel.cancel();
                self.machine.on_event(TaskEvent::Killed);
                return self
                    .machine
                    .outcome()
                    .cloned()
                    .unwrap_or(TaskOutcome::Stopped);
            }
            if started.elapsed() > self.config.limits.task_timeout {
                run_cancel.cancel();
                self.machine.on_event(TaskEvent::TimedOut);
                return self
                    .machine
                    .outcome()
                    .cloned()
                    .unwrap_or_else(|| TaskOutcome::Failed {
                        reason: "the task timed out".to_owned(),
                    });
            }
            match effect {
                Effect::Finish(outcome) => return outcome,
                Effect::CallModel => {
                    self.companion(CompanionState::Thinking, None);
                    let effects = self.run_turn(&run_cancel).await;
                    queue.extend(effects);
                }
                Effect::Observe { include_frame } => {
                    let request = ObserveRequest {
                        hwnd: self.target_hwnd,
                        include_frame,
                    };
                    let prefetched = self.take_prefetched(include_frame);
                    let was_prefetched = prefetched.is_some();
                    let result = match prefetched {
                        Some(observation) => Ok(observation),
                        None => self.perceiver.observe(request).await,
                    };
                    match result {
                        Ok(observation) => {
                            if observation.tree.hwnd != 0 {
                                self.target_hwnd = Some(observation.tree.hwnd);
                            }
                            let turn = self.machine.turn();
                            let obs = observation.obs_id;
                            self.record(if was_prefetched {
                                RunEvent::ObservationPrefetched { turn, obs }
                            } else {
                                RunEvent::Observation { turn, obs }
                            });
                            queue
                                .extend(self.machine.on_event(TaskEvent::Observation(observation)));
                        }
                        Err(error) => {
                            queue.extend(
                                self.machine
                                    .on_event(TaskEvent::ObserveFailed(error.to_string())),
                            );
                        }
                    }
                }
                Effect::Settle { after_open, max_ms } => {
                    let result = self.settle(after_open, max_ms).await;
                    queue.extend(self.machine.on_event(TaskEvent::Settled(result)));
                }
                Effect::Wait { cond, timeout_ms } => {
                    let (ok, note) = self.wait(cond, timeout_ms).await;
                    queue.extend(self.machine.on_event(TaskEvent::Waited { ok, note }));
                }
                Effect::Ask(question) => {
                    let answer = self.responder.answer(&question).await;
                    queue.extend(self.machine.on_event(TaskEvent::Answer(answer)));
                }
                Effect::Verify => {
                    let (met, reason) = self.verify().await;
                    queue.extend(self.machine.on_event(TaskEvent::Verified { met, reason }));
                }
                other => {
                    if let TurnControl::Stop(effects) = self.handle_effects(vec![other], None).await
                    {
                        queue.extend(effects);
                    }
                }
            }
        }
        self.machine
            .outcome()
            .cloned()
            .unwrap_or_else(|| TaskOutcome::Failed {
                reason: "the task loop ended without a result".to_owned(),
            })
    }

    async fn run_turn(&mut self, run_cancel: &CancellationToken) -> Vec<Effect> {
        let turn = self.machine.turn();
        let request = self.machine.chat_request();
        let cancel = run_cancel.child_token();
        let deadline = tokio::time::sleep(self.config.limits.turn_timeout);
        tokio::pin!(deadline);
        self.record(RunEvent::RequestSent { turn });
        let stream = tokio::select! {
            biased;
            result = self.adapter.stream(request, cancel.clone()) => result,
            () = &mut deadline => {
                cancel.cancel();
                return self.machine.on_event(TaskEvent::TimedOut);
            }
        };
        let mut stream = match stream {
            Ok(stream) => stream,
            Err(error) => return self.machine.on_event(TaskEvent::ModelError(error)),
        };
        let mut line_no = 0u32;
        let mut first_token = false;
        loop {
            if (self.killed)() {
                cancel.cancel();
                return self.machine.on_event(TaskEvent::Killed);
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    let event = if (self.killed)() {
                        TaskEvent::Killed
                    } else {
                        TaskEvent::ModelError(ModelError::Cancelled)
                    };
                    return self.machine.on_event(event);
                }
                () = &mut deadline => {
                    cancel.cancel();
                    return self.machine.on_event(TaskEvent::TimedOut);
                }
                event = stream.next() => {
                    let Some(event) = event else {
                        return self.machine.on_event(TaskEvent::TurnEnded);
                    };
                    if !first_token {
                        first_token = true;
                        self.record(RunEvent::FirstToken { turn });
                    }
                    match event {
                        StreamEvent::ActLine(text) => {
                            line_no += 1;
                            self.record(RunEvent::LineParsed {
                                turn,
                                line: line_no,
                                text: text.clone(),
                            });
                            let effects = self.machine.on_event(TaskEvent::Line { text, line_no });
                            match self
                                .handle_effects(effects, Some(LineCtx { turn, line: line_no }))
                                .await
                            {
                                TurnControl::Continue => {}
                                TurnControl::Stop(effects) => {
                                    cancel.cancel();
                                    return effects;
                                }
                            }
                        }
                        StreamEvent::Error(error) => {
                            let event = if (self.killed)() {
                                TaskEvent::Killed
                            } else {
                                TaskEvent::ModelError(error)
                            };
                            return self.machine.on_event(event);
                        }
                        StreamEvent::Done { .. } => {
                            return self.machine.on_event(TaskEvent::TurnEnded);
                        }
                        StreamEvent::Usage {
                            input,
                            output,
                            cached_input,
                        } => self.record(RunEvent::Usage {
                            turn,
                            input,
                            output,
                            cached_input,
                        }),
                        _ => {}
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_effects(&mut self, effects: Vec<Effect>, line: Option<LineCtx>) -> TurnControl {
        let mut queue: VecDeque<Effect> = effects.into();
        let mut executed: Option<LineCtx> = None;
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Gate(envelope) => {
                    if let Some(gated) = self.check(envelope).await {
                        queue.extend(self.machine.on_event(TaskEvent::Gated(gated)));
                    } else {
                        queue.extend(self.machine.on_event(TaskEvent::ObserveFailed(
                            "no observation for the safety gate".to_owned(),
                        )));
                    }
                }
                Effect::Execute(gated) => {
                    let action = gated.action().clone();
                    if let Some(ctx) = line {
                        self.record(RunEvent::Dispatched {
                            turn: ctx.turn,
                            line: ctx.line,
                        });
                    }
                    self.show_target(&action).await;
                    let context = self.exec_context();
                    let outcome = self.executor.execute(&gated, &context).await;
                    if matches!(action, Action::Open { .. })
                        && matches!(outcome, ActionOutcome::Ok | ActionOutcome::Simulated)
                    {
                        // `open` brings a new window to the foreground; observe that one next.
                        self.target_hwnd = None;
                    }
                    if let Some(ctx) = line {
                        self.record(RunEvent::ActionFinished {
                            turn: ctx.turn,
                            line: ctx.line,
                            outcome: outcome.clone(),
                        });
                    }
                    executed = (outcome == ActionOutcome::Ok).then_some(line).flatten();
                    queue.extend(
                        self.machine
                            .on_event(TaskEvent::Outcome { action, outcome }),
                    );
                }
                Effect::Confirm(gated) => {
                    let pill = self.show_confirm(&gated);
                    let approved = self.confirmer.confirm(&gated).await;
                    self.gate.record_confirmation(&gated, approved, "user");
                    if let (Some(rect), Some(overlay)) = (pill, &self.overlay) {
                        overlay.show(OverlayCmd::Confirm {
                            rect,
                            text: String::new(),
                            seconds: 0,
                        });
                    }
                    queue.extend(self.machine.on_event(TaskEvent::Confirm(approved)));
                }
                Effect::Settle { after_open, max_ms } => {
                    let result = self.settle(after_open, max_ms).await;
                    if let Some(ctx) = executed.take() {
                        self.record(RunEvent::Settled {
                            turn: ctx.turn,
                            line: ctx.line,
                            settled: result.settled,
                        });
                    }
                    queue.extend(self.machine.on_event(TaskEvent::Settled(result)));
                }
                Effect::Wait { cond, timeout_ms } => {
                    let (ok, note) = self.wait(cond, timeout_ms).await;
                    queue.extend(self.machine.on_event(TaskEvent::Waited { ok, note }));
                }
                Effect::Overlay(cmd) => {
                    if let Some(cmd) = self.screen_cmd(cmd) {
                        if let Some(overlay) = &self.overlay {
                            overlay.show(cmd);
                        }
                    }
                }
                Effect::Speak(text) => {
                    if let Some(speaker) = &self.speaker {
                        speaker.speak(&text);
                    }
                    if let Some(overlay) = &self.overlay {
                        overlay.show(OverlayCmd::Toast {
                            text,
                            kind: ToastKind::Info,
                        });
                    }
                }
                other => {
                    let mut rest = vec![other];
                    rest.extend(queue);
                    return TurnControl::Stop(rest);
                }
            }
        }
        TurnControl::Continue
    }

    async fn check(&mut self, envelope: jarvis_core::ir::ActionEnvelope) -> Option<GatedAction> {
        let killed = (self.killed)();
        let elevated = self.elevated.clone();
        let Self { machine, gate, .. } = self;
        let observation = machine.observation()?;
        gate.note_observation(&observation.tree);
        let target_elevated = elevated.as_ref().is_some_and(|is_elevated| {
            observation.tree.hwnd != 0 && is_elevated(observation.tree.hwnd)
        });
        let context = GateContext {
            mode: machine.mode(),
            killed,
            tree: Some(&observation.tree),
            obs_id: Some(observation.obs_id),
            geometry: observation.frame.as_ref().map(Frame::geometry),
            target_elevated,
            user_task: machine.task(),
            url_host: None,
            now: Instant::now(),
        };
        Some(gate.check(envelope, &context).await)
    }

    /// Highlights where `action` lands, then waits the target lead in acting modes.
    /// The wait is a fixed UX lead for the user to see the target, not a wait for the UI.
    async fn show_target(&mut self, action: &Action) {
        let Some(overlay) = self.overlay.clone() else {
            return;
        };
        let Some(observation) = self.machine.observation() else {
            return;
        };
        let geometry = observation.frame.as_ref().map(Frame::geometry);
        let Some(rect) = action_screen_rect(action, &observation.tree, geometry.as_ref()) else {
            return;
        };
        overlay.show(OverlayCmd::Target {
            rect,
            label: Some(target_label(action)),
        });
        self.companion(CompanionState::Working, Some(rect.center()));
        let acting = matches!(self.machine.mode(), Mode::Drive | Mode::Background);
        if acting && !self.target_lead.is_zero() && !(self.killed)() {
            tokio::select! {
                () = tokio::time::sleep(self.target_lead) => {}
                () = self.cancel.cancelled() => {}
            }
        }
    }

    /// Moves/updates the companion orb: at `at`, else where it was, else the center of the
    /// observed window. Nothing is sent before there is a position.
    fn companion(&mut self, state: CompanionState, at: Option<jarvis_core::ir::Point>) {
        let Some(overlay) = &self.overlay else {
            return;
        };
        let at = at.or(self.companion_at).or_else(|| {
            self.machine
                .observation()
                .and_then(|observation| window_center(&observation.tree))
        });
        if let Some(at) = at {
            self.companion_at = Some(at);
            overlay.show(OverlayCmd::Companion { at, state });
        }
    }

    /// Shows the confirmation pill at the action's target; returns its rectangle.
    fn show_confirm(&self, gated: &GatedAction) -> Option<jarvis_core::ir::Rect> {
        let overlay = self.overlay.as_ref()?;
        let observation = self.machine.observation()?;
        let geometry = observation.frame.as_ref().map(Frame::geometry);
        let action = gated.action();
        let rect = action_screen_rect(action, &observation.tree, geometry.as_ref())
            .or_else(|| observation.tree.nodes.first().and_then(|node| node.bounds))?;
        overlay.show(OverlayCmd::Confirm {
            rect,
            text: confirm_text(action, &observation.tree),
            seconds: self.config.confirm_seconds.max(1),
        });
        Some(rect)
    }

    /// Overlay commands from the model in screen pixels (guide ink targets resolved).
    fn screen_cmd(&self, cmd: OverlayCmd) -> Option<OverlayCmd> {
        match cmd {
            OverlayCmd::Ink(ink) => {
                let observation = self.machine.observation()?;
                let geometry = observation.frame.as_ref().map(Frame::geometry);
                screen_ink(ink, &observation.tree, geometry.as_ref()).map(OverlayCmd::Ink)
            }
            other => Some(other),
        }
    }

    /// The prefetched observation, if it is still usable for this observe request.
    fn take_prefetched(&mut self, include_frame: bool) -> Option<Observation> {
        let observation = self.prefetched.take()?;
        let window_ok = self
            .target_hwnd
            .is_none_or(|hwnd| observation.tree.hwnd == hwnd);
        let frame_ok = !include_frame || observation.frame.is_some();
        let fresh = observation.created_at.elapsed() <= PREFETCH_MAX_AGE;
        (window_ok && frame_ok && fresh).then_some(observation)
    }

    fn exec_context(&self) -> ExecContext {
        let observation = self.machine.observation();
        let obs_id = observation.map_or(ObsId(0), |obs| obs.obs_id);
        let hwnd = observation.and_then(|obs| (obs.tree.hwnd != 0).then_some(obs.tree.hwnd));
        let frame = observation.and_then(|obs| obs.frame.as_ref().map(Frame::geometry));
        ExecContext {
            mode: self.machine.mode(),
            obs_id,
            hwnd,
            frame,
        }
    }

    async fn verify(&self) -> (bool, String) {
        let task = self.machine.task().to_owned();
        let mode = self.machine.mode();
        let Some(observation) = self.machine.observation().cloned() else {
            return (false, "there is no observation to verify".to_owned());
        };
        let context = DecisionContext {
            task: task.clone(),
            mode,
            observation,
            last_outcome: self.machine.last_outcome().cloned(),
        };
        let question = DecisionQuestion::IsGoalMet { task };
        match self.decider.decide(question, context).await {
            Ok(Decision::Yes) => (true, String::new()),
            Ok(Decision::No(reason)) => (false, reason),
            Ok(Decision::Score(score)) => (
                score >= 0.5,
                format!("the decider returned score {score:.2}"),
            ),
            Ok(Decision::Unknown | Decision::Element(_)) => {
                (false, "the decider was not sure".to_owned())
            }
            Err(error) => (false, error.to_string()),
        }
    }

    async fn settle(&self, after_open: bool, max_ms: Option<u32>) -> SettleResult {
        let mut params = SettleParams::from_config(&self.config.settle);
        if after_open {
            params = params.after_open();
        }
        if let Some(max_ms) = max_ms {
            params = params.with_max(Duration::from_millis(u64::from(max_ms)));
        }
        let mut changes = self.perceiver.subscribe_changes();
        let mut frames = self.frames.clone();
        wait_settle(&mut changes, frames.as_mut(), params, Instant::now()).await
    }

    async fn wait(&mut self, cond: WaitCond, timeout_ms: u32) -> (bool, String) {
        let timeout = Duration::from_millis(u64::from(timeout_ms.min(30_000)));
        match cond {
            WaitCond::Settle => {
                let result = self.settle(false, Some(timeout_ms)).await;
                (result.settled, result.to_string())
            }
            WaitCond::Ms(ms) => {
                let ms = ms.min(timeout_ms).min(30_000);
                tokio::time::sleep(Duration::from_millis(u64::from(ms))).await;
                (true, format!("waited {ms} ms"))
            }
            WaitCond::Exists(text) => {
                self.poll_until(timeout, move |observation| {
                    let needle = text.to_lowercase();
                    observation
                        .tree
                        .nodes
                        .iter()
                        .any(|node| node.name.to_lowercase().contains(&needle))
                })
                .await
            }
            WaitCond::Title(text) => {
                self.poll_until(timeout, move |observation| {
                    observation
                        .tree
                        .window_title
                        .to_lowercase()
                        .contains(&text.to_lowercase())
                })
                .await
            }
            WaitCond::Gone(el) => {
                self.poll_until(timeout, move |observation| {
                    observation.tree.nodes.iter().all(|node| node.el != el)
                })
                .await
            }
        }
    }

    async fn poll_until(
        &mut self,
        timeout: Duration,
        mut done: impl FnMut(&Observation) -> bool,
    ) -> (bool, String) {
        let started = Instant::now();
        loop {
            if (self.killed)() {
                return (false, "stopped by the kill switch".to_owned());
            }
            let hwnd = self.target_hwnd;
            let request = ObserveRequest {
                hwnd,
                include_frame: false,
            };
            match self.perceiver.observe(request).await {
                Ok(observation) => {
                    if observation.tree.hwnd != 0 {
                        self.target_hwnd = Some(observation.tree.hwnd);
                    }
                    if done(&observation) {
                        return (true, "the condition was met".to_owned());
                    }
                }
                Err(error) => return (false, error.to_string()),
            }
            if started.elapsed() >= timeout {
                return (
                    false,
                    format!(
                        "the condition was not met within {} ms",
                        timeout.as_millis()
                    ),
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn record(&self, event: RunEvent) {
        if let Some(recorder) = &self.recorder {
            recorder.record(event);
        }
    }
}

/// The line a set of effects came from, for the run recorder.
/// Pill text such as `Press Delete` or `Type into Search`: a verb and the element's name
/// (never typed text).
fn confirm_text(action: &Action, tree: &jarvis_core::obs::UiTree) -> String {
    let verb = match action {
        Action::Invoke { .. } | Action::Keys { .. } => "Press",
        Action::Set { .. } | Action::Type { .. } => "Type into",
        Action::Toggle { .. } => "Toggle",
        Action::Select { .. } => "Select",
        Action::Click { .. } => "Click",
        Action::Open { .. } => "Open",
        _ => "Do",
    };
    let element = crate::actions::element_of(action)
        .and_then(|el| tree.nodes.iter().find(|node| node.el == el))
        .map(|node| node.name.trim())
        .filter(|name| !name.is_empty());
    match (element, action) {
        (Some(name), _) => format!("{verb} {name}"),
        (None, Action::Open { target }) => format!("Open {target}"),
        _ => target_label(action),
    }
}

/// Short highlight label: the verb and its target, never typed text.
fn target_label(action: &Action) -> String {
    let line = jarvis_ir::serialize_line(action);
    let verb = line.split_whitespace().next().unwrap_or_default();
    let target = crate::actions::target_key(action);
    if target.is_empty() {
        verb.to_owned()
    } else {
        format!("{verb} {target}")
    }
}

#[derive(Debug, Clone, Copy)]
struct LineCtx {
    turn: u32,
    line: u32,
}

enum TurnControl {
    Continue,
    Stop(Vec<Effect>),
}

struct DenyConfirmer;

#[async_trait]
impl Confirmer for DenyConfirmer {
    async fn confirm(&self, _gated: &GatedAction) -> bool {
        false
    }
}

struct NoResponder;

#[async_trait]
impl UserResponder for NoResponder {
    async fn answer(&self, _question: &str) -> Option<String> {
        None
    }
}
