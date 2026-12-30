//! Deterministic in-memory fakes for core traits (feature `fakes`).
//!
//! These let brain and runtime tests run without a desktop, network or real input.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use tokio::sync::{broadcast, watch};

use crate::error::CoreError;
use crate::ir::{Action, ActionOutcome};
use crate::obs::Observation;
use crate::traits::{
    Actuator, ExecContext, FileChange, FileJournal, LiveFocus, ObserveRequest, Overlay, OverlayCmd,
    Perceiver, UiChange,
};

/// Locks a mutex, recovering the data if a test panicked while holding it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fake perceiver: returns queued observations in order and records requests.
#[derive(Debug)]
pub struct FakePerceiver {
    observations: Mutex<VecDeque<Observation>>,
    requests: Mutex<Vec<ObserveRequest>>,
    focus: Mutex<Option<LiveFocus>>,
    open: Mutex<Option<LiveFocus>>,
    changes: broadcast::Sender<UiChange>,
}

impl FakePerceiver {
    /// Creates an empty fake perceiver with a change channel of capacity 64.
    #[must_use]
    pub fn new() -> Self {
        let (changes, _) = broadcast::channel(64);
        Self {
            observations: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            focus: Mutex::new(None),
            open: Mutex::new(None),
            changes,
        }
    }

    /// Queues an observation to be returned by the next `observe` call.
    pub fn push_observation(&self, obs: Observation) {
        lock(&self.observations).push_back(obs);
    }

    /// Sets the live keyboard focus reported from now on (default: unknown to the perceiver).
    pub fn set_live_focus(&self, focus: Option<LiveFocus>) {
        *lock(&self.focus) = focus;
    }

    /// Lets `find_window` find this window by any name.
    pub fn set_open_window(&self, window: LiveFocus) {
        *lock(&self.open) = Some(window);
    }

    /// Publishes a UI change event to all current subscribers.
    pub fn emit_change(&self, change: UiChange) {
        let _ = self.changes.send(change);
    }

    /// Requests received by `observe` so far, oldest first.
    #[must_use]
    pub fn requests(&self) -> Vec<ObserveRequest> {
        lock(&self.requests).clone()
    }
}

impl Default for FakePerceiver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Perceiver for FakePerceiver {
    async fn observe(&self, req: ObserveRequest) -> Result<Observation, CoreError> {
        lock(&self.requests).push(req);
        let next = lock(&self.observations).pop_front();
        next.ok_or_else(|| {
            CoreError::Other("fake perceiver: no scripted observation left".to_owned())
        })
    }

    fn subscribe_changes(&self) -> broadcast::Receiver<UiChange> {
        self.changes.subscribe()
    }

    async fn find_window(&self, _name: &str) -> Result<(LiveFocus, usize), String> {
        lock(&self.open)
            .clone()
            .map(|window| (window, 0))
            .ok_or_else(|| "no open window has that name".to_owned())
    }

    async fn live_focus(&self) -> Option<LiveFocus> {
        lock(&self.focus).clone()
    }
}

/// Fake actuator: records executed actions, replays scripted outcomes (default `Ok`)
/// and counts `release_all` calls.
#[derive(Debug)]
pub struct FakeActuator {
    outcomes: Mutex<VecDeque<ActionOutcome>>,
    executed: Mutex<Vec<(Action, ExecContext)>>,
    releases: Mutex<u32>,
}

impl FakeActuator {
    /// Creates an actuator that returns `ActionOutcome::Ok` for every action.
    #[must_use]
    pub fn new() -> Self {
        Self {
            outcomes: Mutex::new(VecDeque::new()),
            executed: Mutex::new(Vec::new()),
            releases: Mutex::new(0),
        }
    }

    /// Creates an actuator preloaded with scripted outcomes, consumed in order.
    #[must_use]
    pub fn with_outcomes(outcomes: impl IntoIterator<Item = ActionOutcome>) -> Self {
        Self {
            outcomes: Mutex::new(outcomes.into_iter().collect()),
            ..Self::new()
        }
    }

    /// Appends one scripted outcome.
    pub fn push_outcome(&self, outcome: ActionOutcome) {
        lock(&self.outcomes).push_back(outcome);
    }

    /// All executed `(action, context)` pairs so far, oldest first.
    #[must_use]
    pub fn executed(&self) -> Vec<(Action, ExecContext)> {
        lock(&self.executed).clone()
    }

    /// Number of `release_all` calls.
    #[must_use]
    pub fn release_count(&self) -> u32 {
        *lock(&self.releases)
    }
}

impl Default for FakeActuator {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Actuator for FakeActuator {
    async fn execute(
        &self,
        action: &Action,
        ctx: &ExecContext,
    ) -> Result<ActionOutcome, CoreError> {
        lock(&self.executed).push((action.clone(), ctx.clone()));
        let outcome = lock(&self.outcomes)
            .pop_front()
            .unwrap_or(ActionOutcome::Ok);
        Ok(outcome)
    }

    async fn release_all(&self) {
        *lock(&self.releases) += 1;
    }
}

/// Fake overlay: records every command it is shown.
#[derive(Debug, Default)]
pub struct FakeOverlay {
    commands: Mutex<Vec<OverlayCmd>>,
}

impl FakeOverlay {
    /// Creates an empty fake overlay.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Commands shown so far, oldest first.
    #[must_use]
    pub fn commands(&self) -> Vec<OverlayCmd> {
        lock(&self.commands).clone()
    }
}

impl Overlay for FakeOverlay {
    fn show(&self, cmd: OverlayCmd) {
        lock(&self.commands).push(cmd);
    }
}

/// Fake file journal: reports the changes a test pushed.
#[derive(Debug)]
pub struct FakeFileJournal {
    changes: Mutex<Vec<FileChange>>,
    documents: Vec<String>,
    complete: bool,
    version: watch::Sender<u64>,
}

impl FakeFileJournal {
    /// A journal in which every process has `documents` on its command line.
    #[must_use]
    pub fn new<const N: usize>(documents: [&str; N]) -> Self {
        Self {
            changes: Mutex::default(),
            documents: documents.map(str::to_owned).to_vec(),
            complete: true,
            version: watch::channel(0).0,
        }
    }

    /// The same journal, but with changes missing.
    #[must_use]
    pub fn with_gaps(mut self) -> Self {
        self.complete = false;
        self
    }

    /// Reports one more change.
    pub fn push(&self, change: FileChange) {
        lock(&self.changes).push(change);
        self.version.send_modify(|version| *version += 1);
    }
}

impl FileJournal for FakeFileJournal {
    /// Keeps the changes: tests push them before the task starts.
    fn reset(&self) {}

    fn changes(&self) -> Vec<FileChange> {
        lock(&self.changes).clone()
    }

    fn complete(&self) -> bool {
        self.complete
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    fn documents(&self, _pid: u32) -> Vec<String> {
        self.documents.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::ObsId;
    use crate::mode::Mode;
    use crate::obs::UiTree;
    use crate::traits::UiChangeKind;

    #[tokio::test]
    async fn fakes_record_and_replay() {
        let perceiver = FakePerceiver::new();
        let mut rx = perceiver.subscribe_changes();
        perceiver.emit_change(UiChange::new(UiChangeKind::FocusChanged));
        assert_eq!(
            rx.recv().await.expect("change").kind,
            UiChangeKind::FocusChanged
        );

        let obs = Observation::new(ObsId(1), Mode::DryRun, UiTree::default());
        perceiver.push_observation(obs.clone());
        let got = perceiver
            .observe(ObserveRequest::default())
            .await
            .expect("first");
        assert_eq!(got, obs);
        assert!(perceiver.observe(ObserveRequest::default()).await.is_err());
        assert_eq!(perceiver.requests().len(), 2);

        let actuator = FakeActuator::with_outcomes([ActionOutcome::Simulated]);
        let ctx = ExecContext::new(Mode::DryRun, ObsId(1));
        let first = actuator
            .execute(&Action::Clear, &ctx)
            .await
            .expect("execute");
        assert_eq!(first, ActionOutcome::Simulated);
        let second = actuator
            .execute(&Action::Clear, &ctx)
            .await
            .expect("execute");
        assert_eq!(second, ActionOutcome::Ok);
        actuator.release_all().await;
        assert_eq!(actuator.release_count(), 1);
        assert_eq!(actuator.executed().len(), 2);

        let overlay = FakeOverlay::new();
        overlay.show(OverlayCmd::Clear);
        assert_eq!(overlay.commands(), vec![OverlayCmd::Clear]);
    }
}
