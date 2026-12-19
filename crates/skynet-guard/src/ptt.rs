//! Pure push-to-talk state machine for a `modifier+key` hotkey, default `Ctrl+Space`
//! (`docs/05-WINDOWS-PLATFORM.md` §4, `[hotkeys] push_to_talk`).

use std::fmt;
use std::str::FromStr;

use skynet_core::ir::MouseButton;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_F1, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
};

use crate::GuardEvent;

/// Modifier of the push-to-talk hotkey (either side counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PttModifier {
    /// Ctrl.
    Ctrl,
    /// Alt.
    Alt,
    /// Shift.
    Shift,
    /// Windows key.
    Win,
}

impl PttModifier {
    fn matches(self, vk: u16) -> bool {
        let keys: &[u16] = match self {
            Self::Ctrl => &[VK_CONTROL.0, VK_LCONTROL.0, VK_RCONTROL.0],
            Self::Alt => &[VK_MENU.0, VK_LMENU.0, VK_RMENU.0],
            Self::Shift => &[VK_SHIFT.0, VK_LSHIFT.0, VK_RSHIFT.0],
            Self::Win => &[VK_LWIN.0, VK_RWIN.0],
        };
        keys.contains(&vk)
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Shift => "shift",
            Self::Win => "win",
        }
    }
}

/// The push-to-talk hotkey: an optional modifier plus one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PttHotkey {
    /// Modifier that must be held, if any.
    pub modifier: Option<PttModifier>,
    /// Virtual-key code of the key held while speaking.
    pub key: u16,
}

impl PttHotkey {
    /// `Ctrl+Space`.
    pub const DEFAULT: Self = Self {
        modifier: Some(PttModifier::Ctrl),
        key: VK_SPACE.0,
    };
}

impl Default for PttHotkey {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A `[hotkeys] push_to_talk` value that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid push-to-talk hotkey `{0}`: use [modifier+]key, e.g. ctrl+space, alt+q or f9")]
pub struct PttHotkeyError(pub String);

impl FromStr for PttHotkey {
    type Err = PttHotkeyError;

    /// Parses `ctrl+space`, `alt+q`, `shift+f2`, `f9`, … (case-insensitive). Esc is
    /// reserved for the kill switch.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let err = || PttHotkeyError(text.to_owned());
        let lower = text.trim().to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
        let (modifier, key) = match parts.as_slice() {
            [key] => (None, *key),
            [modifier, key] => {
                let modifier = match *modifier {
                    "ctrl" | "control" => PttModifier::Ctrl,
                    "alt" => PttModifier::Alt,
                    "shift" => PttModifier::Shift,
                    "win" | "windows" => PttModifier::Win,
                    _ => return Err(err()),
                };
                (Some(modifier), *key)
            }
            _ => return Err(err()),
        };
        let key = key_code(key).ok_or_else(err)?;
        if modifier.is_none() && !(VK_F1.0..VK_F1.0 + 24).contains(&key) {
            // A bare letter or Space would be swallowed while typing.
            return Err(err());
        }
        Ok(Self { modifier, key })
    }
}

fn key_code(name: &str) -> Option<u16> {
    let bytes = name.as_bytes();
    match name {
        "space" => Some(VK_SPACE.0),
        _ if bytes.len() == 1 && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) => {
            Some(u16::from(bytes[0].to_ascii_uppercase()))
        }
        _ if name.starts_with('f') => {
            let n: u16 = name[1..].parse().ok()?;
            (1..=24).contains(&n).then(|| VK_F1.0 + n - 1)
        }
        _ => None,
    }
}

impl fmt::Display for PttHotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(modifier) = self.modifier {
            write!(f, "{}+", modifier.name())?;
        }
        match self.key {
            k if k == VK_SPACE.0 => f.write_str("space"),
            k if (VK_F1.0..VK_F1.0 + 24).contains(&k) => write!(f, "f{}", k - VK_F1.0 + 1),
            k => write!(
                f,
                "{}",
                char::from(u8::try_from(k).unwrap_or(b'?')).to_ascii_lowercase()
            ),
        }
    }
}

/// Result of feeding one user key event into [`PttState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PttOutcome {
    /// Event to broadcast (`PttDown`, `PttUp`), if this key changed the PTT state.
    pub event: Option<GuardEvent>,
    /// Whether the hook must swallow this key so the app under it does not see it.
    pub swallow: bool,
}

/// Push-to-talk state machine: modifier held + key pressed starts PTT; the key is
/// swallowed while it belongs to PTT. Releasing either key ends PTT.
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

    /// Feeds one user key event for the default `Ctrl+Space` hotkey.
    pub fn on_key(&mut self, vk: u16, down: bool) -> PttOutcome {
        self.on_key_for(&PttHotkey::DEFAULT, vk, down)
    }

    /// Feeds one user key event (`vk` virtual-key code, `down` = key-down or repeat).
    pub fn on_key_for(&mut self, hotkey: &PttHotkey, vk: u16, down: bool) -> PttOutcome {
        let mut outcome = PttOutcome::default();
        let held = |state: &Self| hotkey.modifier.is_none() || state.ctrl_down;
        if hotkey.modifier.is_some_and(|m| m.matches(vk)) {
            if down {
                self.ctrl_down = true;
            } else {
                self.ctrl_down = false;
                if self.active {
                    self.active = false;
                    outcome.event = Some(GuardEvent::PttUp);
                }
            }
        } else if vk == hotkey.key {
            if down {
                if held(self) && !self.active {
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
    fn hotkeys_parse_display_and_reject_unsafe_choices() {
        assert_eq!(
            "ctrl+space".parse::<PttHotkey>().unwrap(),
            PttHotkey::DEFAULT
        );
        let alt_q: PttHotkey = " Alt+Q ".parse().unwrap();
        assert_eq!(alt_q.modifier, Some(PttModifier::Alt));
        assert_eq!(alt_q.key, 0x51);
        assert_eq!(alt_q.to_string(), "alt+q");
        let f9: PttHotkey = "f9".parse().unwrap();
        assert_eq!((f9.modifier, f9.key), (None, VK_F1.0 + 8));
        assert_eq!(f9.to_string(), "f9");
        for bad in [
            "space",
            "q",
            "ctrl+esc",
            "hyper+space",
            "ctrl+shift+space",
            "f25",
            "",
        ] {
            assert!(bad.parse::<PttHotkey>().is_err(), "{bad}");
        }
    }

    #[test]
    fn custom_hotkeys_drive_the_state_machine() {
        let alt_q: PttHotkey = "alt+q".parse().unwrap();
        let mut state = PttState::new();
        assert_eq!(state.on_key_for(&alt_q, CTRL, true), PttOutcome::default());
        assert_eq!(
            state.on_key_for(&alt_q, 0x51, true),
            PttOutcome::default(),
            "Ctrl is not Alt"
        );
        state.on_key_for(&alt_q, 0x51, false);
        state.on_key_for(&alt_q, VK_LMENU.0, true);
        let down = state.on_key_for(&alt_q, 0x51, true);
        assert_eq!(down.event, Some(GuardEvent::PttDown));
        assert!(down.swallow);
        let up = state.on_key_for(&alt_q, 0x51, false);
        assert_eq!(up.event, Some(GuardEvent::PttUp));

        let f9: PttHotkey = "f9".parse().unwrap();
        let mut state = PttState::new();
        let down = state.on_key_for(&f9, f9.key, true);
        assert_eq!(down.event, Some(GuardEvent::PttDown));
        assert_eq!(
            state.on_key_for(&f9, f9.key, false).event,
            Some(GuardEvent::PttUp)
        );
    }

    #[test]
    fn bits_round_trip_all_states() {
        for bits in 0u8..8 {
            assert_eq!(PttState::from_bits(bits).bits(), bits);
        }
    }
}
