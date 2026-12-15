//! Injected-vs-user classification for low-level hook events
//! (`docs/05-WINDOWS-PLATFORM.md` §4).

use jarvis_core::JARVIS_SIGNATURE;
use windows::Win32::UI::WindowsAndMessaging::{LLKHF_INJECTED, LLMHF_INJECTED};

/// Who produced a low-level input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSource {
    /// Injected by Jarvis itself (`dwExtraInfo == JARVIS_SIGNATURE` and the injected flag).
    Ours,
    /// Real user input or input injected by another tool (treated as user input).
    User,
}

/// Classifies a low-level keyboard hook event.
///
/// An event is ours only when the `LLKHF_INJECTED` flag is set **and**
/// `dwExtraInfo` equals [`JARVIS_SIGNATURE`]. Injected events from other tools
/// count as user input.
#[must_use]
pub fn classify_keyboard(flags: u32, extra_info: usize) -> InputSource {
    if flags & LLKHF_INJECTED.0 != 0 && extra_info == JARVIS_SIGNATURE {
        InputSource::Ours
    } else {
        InputSource::User
    }
}

/// Classifies a low-level mouse hook event.
///
/// An event is ours only when the `LLMHF_INJECTED` flag is set **and**
/// `dwExtraInfo` equals [`JARVIS_SIGNATURE`]. Injected events from other tools
/// count as user input.
#[must_use]
pub fn classify_mouse(flags: u32, extra_info: usize) -> InputSource {
    if flags & LLMHF_INJECTED != 0 && extra_info == JARVIS_SIGNATURE {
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
    fn jarvis_injected_keyboard_events_are_ours() {
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, JARVIS_SIGNATURE),
            InputSource::Ours
        );
        // Other flags alongside the injected bit do not change the result.
        assert_eq!(
            classify_keyboard(ILLEGAL_FLAG | LLKHF_INJECTED_FLAG, JARVIS_SIGNATURE),
            InputSource::Ours
        );
    }

    #[test]
    fn real_and_foreign_keyboard_events_are_user() {
        assert_eq!(classify_keyboard(0, 0), InputSource::User);
        assert_eq!(
            classify_keyboard(0, JARVIS_SIGNATURE),
            InputSource::User,
            "signature without the injected flag is still real input"
        );
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, 0),
            InputSource::User,
            "another tool's injected input counts as user input"
        );
        assert_eq!(
            classify_keyboard(LLKHF_INJECTED_FLAG, JARVIS_SIGNATURE ^ 1),
            InputSource::User
        );
    }

    #[test]
    fn jarvis_injected_mouse_events_are_ours() {
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, JARVIS_SIGNATURE),
            InputSource::Ours
        );
        assert_eq!(
            classify_mouse(ILLEGAL_FLAG | LLMHF_INJECTED_FLAG, JARVIS_SIGNATURE),
            InputSource::Ours
        );
    }

    #[test]
    fn real_and_foreign_mouse_events_are_user() {
        assert_eq!(classify_mouse(0, 0), InputSource::User);
        assert_eq!(classify_mouse(0, JARVIS_SIGNATURE), InputSource::User);
        assert_eq!(classify_mouse(LLMHF_INJECTED_FLAG, 0), InputSource::User);
        assert_eq!(
            classify_mouse(LLMHF_INJECTED_FLAG, JARVIS_SIGNATURE ^ 1),
            InputSource::User
        );
    }

    const ILLEGAL_FLAG: u32 = 0x80;
}
