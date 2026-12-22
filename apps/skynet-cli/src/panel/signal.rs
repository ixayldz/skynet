//! What Skynet is doing right now, for the panel's core. The runner thread already sends
//! every state change to the overlay; the same commands are noted here, so the panel shows
//! real states and never guesses them from text.

use skynet_core::traits::{CompanionState, OverlayCmd};
use std::sync::atomic::{AtomicU8, Ordering};

/// A state the panel can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Listening,
    Thinking,
    Working,
    /// A confirmation is open and waits for the person.
    Waiting,
    Paused,
    Done,
    Error,
}

pub(super) const ALL: [Phase; 8] = [
    Phase::Idle,
    Phase::Listening,
    Phase::Thinking,
    Phase::Working,
    Phase::Waiting,
    Phase::Paused,
    Phase::Done,
    Phase::Error,
];

/// The panel runs one job at a time, so one slot per process is enough.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub(crate) fn set(phase: Phase) {
    CURRENT.store(phase as u8, Ordering::Relaxed);
}

pub(crate) fn get() -> Phase {
    ALL.get(usize::from(CURRENT.load(Ordering::Relaxed)))
        .copied()
        .unwrap_or(Phase::Idle)
}

/// Notes the state an overlay command announces; other commands change nothing.
pub(crate) fn note(cmd: &OverlayCmd) {
    if let Some(phase) = phase_of(cmd) {
        set(phase);
    }
}

fn phase_of(cmd: &OverlayCmd) -> Option<Phase> {
    match cmd {
        OverlayCmd::Companion { state, .. } => Some(match state {
            CompanionState::Idle => Phase::Idle,
            CompanionState::Listening => Phase::Listening,
            CompanionState::Thinking => Phase::Thinking,
            CompanionState::Working => Phase::Working,
            CompanionState::Paused => Phase::Paused,
            CompanionState::Error => Phase::Error,
            CompanionState::Done => Phase::Done,
        }),
        // `seconds: 0` removes the pill.
        OverlayCmd::Confirm { seconds: 0, .. } => Some(Phase::Working),
        OverlayCmd::Confirm { .. } => Some(Phase::Waiting),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::{Point, Rect};

    #[test]
    fn overlay_commands_become_phases() {
        let companion = |state| OverlayCmd::Companion {
            at: Point::new(0, 0),
            state,
        };
        assert_eq!(
            phase_of(&companion(CompanionState::Listening)),
            Some(Phase::Listening)
        );
        assert_eq!(
            phase_of(&companion(CompanionState::Error)),
            Some(Phase::Error)
        );
        let confirm = |seconds| OverlayCmd::Confirm {
            rect: Rect::new(0, 0, 1, 1),
            text: String::new(),
            seconds,
        };
        assert_eq!(phase_of(&confirm(10)), Some(Phase::Waiting));
        assert_eq!(phase_of(&confirm(0)), Some(Phase::Working));
        assert_eq!(phase_of(&OverlayCmd::MicIndicator { on: true }), None);
        for (index, phase) in ALL.into_iter().enumerate() {
            assert_eq!(phase as usize, index, "stored as its index");
        }
    }
}
