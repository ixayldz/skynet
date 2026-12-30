//! Executor: runs gated actions through an [`Actuator`] according to the mode
//! (`docs/02-ARCHITECTURE.md` §6, ROADMAP T1.4).
//!
//! Only a [`GatedAction`] can reach the actuator, and only when its verdict is Allow. The
//! kill flag is checked before the actuator is called (and again inside the actuator before
//! every OS event).

use std::sync::Arc;

use skynet_core::ir::{Action, ActionOutcome, Key};
use skynet_core::mode::Mode;
use skynet_core::traits::{Actuator, ExecContext};
use skynet_safety::{GatedAction, is_acting};

/// Returns `true` once the kill switch fired.
pub type KillCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Actions that need real keyboard/mouse input and therefore Drive mode.
///
/// Background mode can do element actions through UI Automation, pixel clicks/scrolls and
/// typing through posted messages, and `open`; holding keys, dragging, moving the pointer
/// and key chords need `SendInput`. Only the shortcuts that place the caret in a text field
/// have a message of their own.
#[must_use]
pub fn drive_only(action: &Action) -> bool {
    if let Action::Keys { chord } = action {
        return !places_caret(chord);
    }
    matches!(
        action,
        Action::Move { .. }
            | Action::Drag { .. }
            | Action::Draw { .. }
            | Action::Hold { .. }
            | Action::Release { .. }
            | Action::HoldMouse { .. }
            | Action::ReleaseMouse { .. }
    )
}

/// `ctrl+end`, `ctrl+home` and `ctrl+a`.
fn places_caret(chord: &[Key]) -> bool {
    matches!(
        chord,
        [Key::Ctrl, Key::End | Key::Home | Key::Char('a' | 'A')]
    )
}

/// Shortcuts that leave the current window on purpose: the Windows key and Alt+Tab.
#[must_use]
pub fn switches_window(chord: &[Key]) -> bool {
    chord.contains(&Key::Win) || (chord.contains(&Key::Alt) && chord.contains(&Key::Tab))
}

/// Runs gated actions.
pub struct Executor {
    actuator: Arc<dyn Actuator>,
    killed: KillCheck,
}

impl std::fmt::Debug for Executor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executor").finish_non_exhaustive()
    }
}

impl Executor {
    /// An executor driving `actuator`, stopped by `killed`.
    #[must_use]
    pub fn new(actuator: Arc<dyn Actuator>, killed: KillCheck) -> Self {
        Self { actuator, killed }
    }

    /// Executes one gated action in `ctx.mode`.
    pub async fn execute(&self, gated: &GatedAction, ctx: &ExecContext) -> ActionOutcome {
        if (self.killed)() {
            self.actuator.release_all().await;
            return ActionOutcome::Refused("stopped by the kill switch".to_owned());
        }
        if !gated.is_allowed() {
            return ActionOutcome::Refused(format!(
                "not allowed ({}): {}",
                gated.verdict().kind,
                gated.verdict().reason
            ));
        }
        let action = gated.action();
        if gated.is_simulated() || ctx.mode == Mode::DryRun {
            return ActionOutcome::Simulated;
        }
        if !is_acting(action) {
            return ActionOutcome::Refused(format!(
                "`{}` is handled by the brain or the overlay, not the executor",
                action.op()
            ));
        }
        match ctx.mode {
            Mode::Guide => return ActionOutcome::Refused("guide mode never acts".to_owned()),
            Mode::Background if drive_only(action) && matches!(action, Action::Keys { .. }) => {
                return ActionOutcome::Refused(
                    "this shortcut needs Drive mode (real keyboard input); here only ctrl+end, \
                     ctrl+home and ctrl+a work, in text fields. Use a menu item or button instead"
                        .to_owned(),
                );
            }
            Mode::Background if drive_only(action) => {
                return ActionOutcome::Refused(format!(
                    "`{}` needs Drive mode (real keyboard/mouse input)",
                    action.op()
                ));
            }
            _ => {}
        }
        match self.actuator.execute(action, ctx).await {
            Ok(outcome) => outcome,
            Err(err) => ActionOutcome::Error(skynet_core::redact::redact(&err.to_string())),
        }
    }

    /// Releases held keys and buttons (kill switch, user input in Drive mode, shutdown).
    pub async fn release_all(&self) {
        self.actuator.release_all().await;
    }
}
