//! Pure push-to-talk state machine for the default `Ctrl+Space` hotkey
//! (`docs/05-WINDOWS-PLATFORM.md` §4).

use jarvis_core::ir::MouseButton;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_RCONTROL, VK_SPACE,
};

use crate::GuardEvent;

/// Result of feeding one user key event into [`PttState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PttOutcome {
    /// Event to broadcast (`PttDown`, `PttUp`), if this key changed the PTT state.
    pub event: Option<GuardEvent>,
    /// Whether the hook must swallow this key so the app under it does not see it.
    pub swallow: bool,
}

/// Push-to-talk state machine: Ctrl held + Space pressed starts PTT; Space while
/// Ctrl is held is swallowed. Releasing either key ends PTT.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PttState {
    ctrl_down: bool,
    active: bool,
    space_swallowed: bool,
}

impl PttState {
    /// Creates an idle PTT state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ctrl_down: false,
            active: false,
            space_swallowed: false,
        }
    }

    pub(crate) const fn from_bits(bits: u8) -> Self {
        Self {
            ctrl_down: bits & 1 != 0,
            active: bits & 2 != 0,
            space_swallowed: bits & 4 != 0,
        }
    }

    pub(crate) const fn bits(&self) -> u8 {
        (self.ctrl_down as u8) | ((self.active as u8) << 1) | ((self.space_swallowed as u8) << 2)
    }

    /// Feeds one user key event (`vk` virtual-key code, `down` = key-down or repeat).
    pub fn on_key(&mut self, vk: u16, down: bool) -> PttOutcome {
        let mut outcome = PttOutcome::default();
        if is_control_key(vk) {
            if down {
                self.ctrl_down = true;
            } else {
                self.ctrl_down = false;
                if self.active {
                    self.active = false;
                    outcome.event = Some(GuardEvent::PttUp);
                }
            }
        } else if vk == VK_SPACE.0 {
            if down {
                if self.ctrl_down && !self.active {
                    self.active = true;
                    self.space_swallowed = true;
                    outcome.event = Some(GuardEvent::PttDown);
                }
                if self.space_swallowed {
                    outcome.swallow = true;
                }
            } else {
                if self.space_swallowed {
                    self.space_swallowed = false;
                    outcome.swallow = true;
                    if self.active {
                        self.active = false;
                        outcome.event = Some(GuardEvent::PttUp);
                    }
                }
            }
        }
        outcome
    }
}

fn is_control_key(vk: u16) -> bool {
    vk == VK_CONTROL.0 || vk == VK_LCONTROL.0 || vk == VK_RCONTROL.0
}

/// Virtual-key codes used by the guard, exposed for the CLI's event display.
#[must_use]
pub fn key_name(vk: u16) -> Option<&'static str> {
    match vk {
        v if v == VK_ESCAPE.0 => Some("Esc"),
        v if v == VK_SPACE.0 => Some("Space"),
        v if v == VK_CONTROL.0 || v == VK_LCONTROL.0 || v == VK_RCONTROL.0 => Some("Ctrl"),
        _ => None,
    }
}

/// Human-readable mouse button name for the CLI's event display.
#[must_use]
pub fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u16 = VK_CONTROL.0;
    const RCTRL: u16 = VK_RCONTROL.0;
    const SPACE: u16 = VK_SPACE.0;
    const LETTER_A: u16 = 0x41;

    fn key_down(state: &mut PttState, vk: u16) -> PttOutcome {
        state.on_key(vk, true)
    }

    fn key_up(state: &mut PttState, vk: u16) -> PttOutcome {
        state.on_key(vk, false)
    }

    #[test]
    fn ctrl_space_down_starts_ptt_and_swallows_space() {
        let mut state = PttState::new();
        assert_eq!(key_down(&mut state, CTRL), PttOutcome::default());
        let outcome = key_down(&mut state, SPACE);
        assert_eq!(outcome.event, Some(GuardEvent::PttDown));
        assert!(outcome.swallow);
    }

    #[test]
    fn releasing_space_ends_ptt_and_is_swallowed() {
        let mut state = PttState::new();
        key_down(&mut state, CTRL);
        key_down(&mut state, SPACE);
        let outcome = key_up(&mut state, SPACE);
        assert_eq!(outcome.event, Some(GuardEvent::PttUp));
        assert!(outcome.swallow);
    }

    #[test]
    fn releasing_ctrl_ends_ptt_and_later_space_up_is_still_swallowed() {
        let mut state = PttState::new();
        key_down(&mut state, CTRL);
        key_down(&mut state, SPACE);
        let outcome = key_up(&mut state, CTRL);
        assert_eq!(outcome.event, Some(GuardEvent::PttUp));
        assert!(!outcome.swallow, "Ctrl itself is never swallowed");
        let outcome = key_up(&mut state, SPACE);
        assert_eq!(outcome.event, None);
        assert!(
            outcome.swallow,
            "the swallowed Space up must not leak to the app"
        );
    }

    #[test]
    fn space_without_ctrl_is_passed_through() {
        let mut state = PttState::new();
        let outcome = key_down(&mut state, SPACE);
        assert_eq!(outcome, PttOutcome::default());
        let outcome = key_up(&mut state, SPACE);
        assert_eq!(outcome, PttOutcome::default());
    }

    #[test]
    fn right_ctrl_also_works() {
        let mut state = PttState::new();
        key_down(&mut state, RCTRL);
        let outcome = key_down(&mut state, SPACE);
        assert_eq!(outcome.event, Some(GuardEvent::PttDown));
        assert!(outcome.swallow);
    }

    #[test]
    fn repeated_space_downs_do_not_emit_duplicate_ptt_down() {
        let mut state = PttState::new();
        key_down(&mut state, CTRL);
        assert_eq!(key_down(&mut state, SPACE).event, Some(GuardEvent::PttDown));
        let repeat = key_down(&mut state, SPACE);
        assert_eq!(repeat.event, None);
        assert!(repeat.swallow);
    }

    #[test]
    fn unrelated_keys_do_not_affect_ptt() {
        let mut state = PttState::new();
        assert_eq!(key_down(&mut state, LETTER_A), PttOutcome::default());
        assert_eq!(key_up(&mut state, LETTER_A), PttOutcome::default());
    }

    #[test]
    fn bits_round_trip_all_states() {
        for bits in 0u8..8 {
            assert_eq!(PttState::from_bits(bits).bits(), bits);
        }
    }
}
