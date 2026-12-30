//! What the person says while a task runs (`docs/07-BRAIN.md` §8).
//!
//! Two things can happen to a running planner. It can be parked, so that another task runs
//! first: only at a model wait, where no gate, confirmation, question, tool call or input can
//! be in flight. Or it can be told something: the words wait here and the planner takes them
//! before its next step, wherever it is.
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Longest spoken change that is kept (bytes).
const SAID_MAX: usize = 4096;

#[derive(Default)]
struct State {
    /// The model request in flight, and whether the task may be parked during it.
    waiting: Option<(CancellationToken, bool)>,
    said: Vec<String>,
}

/// One per spoken goal. The session owns and polls the corresponding planner.
#[derive(Clone, Default)]
pub struct VoiceInterruption(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    spoken: Notify,
}

impl VoiceInterruption {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stop the current model request. On its next poll the planner must observe again.
    /// Returns false outside a model wait, including during a saved routine.
    #[must_use]
    pub fn interrupt(&self) -> bool {
        let mut state = self.state();
        if state.waiting.as_ref().is_some_and(|(_, park)| *park)
            && let Some((token, _)) = state.waiting.take()
        {
            token.cancel();
            return true;
        }
        false
    }

    /// Gives the running task the user's new words. An answer the model is still writing is
    /// thrown away; a step that already started finishes first.
    pub fn say(&self, text: &str) {
        let text = text.trim();
        if text.is_empty() || text.len() > SAID_MAX {
            return;
        }
        let mut state = self.state();
        state.said.push(text.to_owned());
        if let Some((token, _)) = state.waiting.take() {
            token.cancel();
        }
        drop(state);
        self.0.spoken.notify_waiters();
    }

    /// Whether something was said that the task has not taken yet.
    #[must_use]
    pub fn has_said(&self) -> bool {
        !self.state().said.is_empty()
    }

    /// Takes what was said since the last call, oldest first.
    #[must_use]
    pub fn take_said(&self) -> Option<String> {
        let said = std::mem::take(&mut self.state().said);
        (!said.is_empty()).then(|| said.join("\n"))
    }

    /// Completes as soon as something was said.
    pub(crate) async fn spoken(&self) {
        loop {
            let next = self.0.spoken.notified();
            tokio::pin!(next);
            next.as_mut().enable();
            if self.has_said() {
                return;
            }
            next.await;
        }
    }

    /// `park`: the task may also be set aside for another one during this wait.
    pub(crate) fn arm(&self, token: &CancellationToken, park: bool) -> Waiting {
        self.state().waiting = Some((token.clone(), park));
        Waiting(self.clone())
    }
}

pub(crate) struct Waiting(VoiceInterruption);

impl Waiting {
    /// Atomically withdraw the offer to interrupt before handling any model output.
    pub(crate) fn interrupted(self) -> bool {
        self.0.state().waiting.take().is_none()
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.state().waiting.take();
    }
}
