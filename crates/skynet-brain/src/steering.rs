//! The voice loop can park a planner future only at a model wait. No gate,
//! confirmation, user question, tool call or input dispatch can be in flight.
use std::sync::{Arc, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;

/// One per spoken goal. The session owns and polls the corresponding planner.
#[derive(Clone, Default)]
pub struct VoiceInterruption(Arc<Mutex<Option<CancellationToken>>>);

impl VoiceInterruption {
    /// Stop the current model request. On its next poll the planner must observe again.
    /// Returns false outside a model wait, including during a saved routine.
    #[must_use]
    pub fn interrupt(&self) -> bool {
        let token = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(token) = token {
            token.cancel();
            return true;
        }
        false
    }

    pub(crate) fn arm(&self, token: &CancellationToken) -> Waiting {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(token.clone());
        Waiting(self.clone())
    }
}

pub(crate) struct Waiting(VoiceInterruption);

impl Waiting {
    /// Atomically withdraw the offer to interrupt before handling any model output.
    pub(crate) fn interrupted(self) -> bool {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_none()
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}
