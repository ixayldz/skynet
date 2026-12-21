//! Injected-vs-user classification for low-level hook events
//! (`docs/05-WINDOWS-PLATFORM.md` §4).

use skynet_core::SKYNET_SIGNATURE;
use windows::Win32::UI::WindowsAndMessaging::{LLKHF_INJECTED, LLMHF_INJECTED};

/// Who produced a low-level input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSource {
    /// Injected by Skynet itself (`dwExtraInfo == SKYNET_SIGNATURE` and the injected flag),
    /// or by UI Automation while it carries out Skynet's action.
    Ours,
    /// Real user input or input injected by another tool (treated as user input).
    User,
}

/// Classifies a low-level keyboard hook event.
///
/// An event is ours only when the `LLKHF_INJECTED` flag is set **and**
/// `dwExtraInfo` equals [`SKYNET_SIGNATURE`], or `assisted` says that UI Automation may be
/// injecting for us. Injected events from other tools count as user input.
#[must_use]
pub fn classify_keyboard(flags: u32, extra_info: usize, assisted: bool) -> InputSource {
    if flags & LLKHF_INJECTED.0 != 0 && (extra_info == SKYNET_SIGNATURE || assisted) {
        InputSource::Ours
    } else {
        InputSource::User
    }
}

/// Classifies a low-level mouse hook event.
///
/// An event is ours only when the `LLMHF_INJECTED` flag is set **and**
/// `dwExtraInfo` equals [`SKYNET_SIGNATURE`], or `assisted` says that UI Automation may be
/// injecting for us. Injected events from other tools count as user input.
#[must_use]
pub fn classify_mouse(flags: u32, extra_info: usize, assisted: bool) -> InputSource {
    if flags & LLMHF_INJECTED != 0 && (extra_info == SKYNET_SIGNATURE || assisted) {
        InputSource::Ours
    } else {
        InputSource::User
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LLKHF_INJECTED_FLAG: u32 = LLKHF_INJECTED.0;
    const LLMHF_INJECTED_FLAG: u32 = LLMHF_INJECTED;

    #[test]
    fn skynet_injected_keyboard_events_are_ours() {
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, SKYNET_SIGNATURE, false),
            InputSource::Ours
        );
        // Other flags alongside the injected bit do not change the result.
        assert_eq!(
            classify_keyboard(ILLEGAL_FLAG | LLKHF_INJECTED_FLAG, SKYNET_SIGNATURE, false),
            InputSource::Ours
        );
    }

    #[test]
    fn real_and_foreign_keyboard_events_are_user() {
        assert_eq!(classify_keyboard(0, 0, false), InputSource::User);
        assert_eq!(
            classify_keyboard(0, SKYNET_SIGNATURE, false),
            InputSource::User,
            "signature without the injected flag is still real input"
        );
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, 0, false),
            InputSource::User,
            "another tool's injected input counts as user input"
        );
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, SKYNET_SIGNATURE ^ 1, false),
            InputSource::User
        );
    }

    #[test]
    fn skynet_injected_mouse_events_are_ours() {
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, SKYNET_SIGNATURE, false),
            InputSource::Ours
        );
        assert_eq!(
            classify_mouse(ILLEGAL_FLAG | LLMHF_INJECTED_FLAG, SKYNET_SIGNATURE, false),
            InputSource::Ours
        );
    }

    #[test]
    fn real_and_foreign_mouse_events_are_user() {
        assert_eq!(classify_mouse(0, 0, false), InputSource::User);
        assert_eq!(
            classify_mouse(0, SKYNET_SIGNATURE, false),
            InputSource::User
        );
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, 0, false),
            InputSource::User
        );
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, SKYNET_SIGNATURE ^ 1, false),
            InputSource::User
        );
    }

    const ILLEGAL_FLAG: u32 = 0x80;

    #[test]
    fn input_injected_for_an_automation_call_is_ours_and_real_input_never_is() {
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, 0, true),
            InputSource::Ours
        );
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, 0, true),
            InputSource::Ours
        );
        assert_eq!(classify_mouse(0, 0, true), InputSource::User);
        assert_eq!(classify_keyboard(0, 0, true), InputSource::User);
    }
}
