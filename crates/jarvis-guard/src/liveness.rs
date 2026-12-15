//! Detects low-level hooks that Windows removed silently.
//!
//! Windows unhooks a low-level hook without telling its owner when a callback exceeds
//! `LowLevelHooksTimeout`. The hook thread's message loop keeps running, so a thread
//! heartbeat alone cannot notice. Instead the hook thread compares the system's last input
//! time (`GetLastInputInfo`) with the newest event its own hooks saw: if Windows registered
//! input that the hooks never received, the hooks are gone and must be reinstalled.

/// Input the hooks did not see for at least this long means the hooks are gone.
///
/// The grace period covers the gap between Windows recording input and our callback running.
pub(crate) const UNSEEN_INPUT_GRACE_MS: u32 = 1000;

/// Returns `true` when the system saw input newer than any hook event, and that input is
/// older than [`UNSEEN_INPUT_GRACE_MS`] at `now_ms`.
///
/// All arguments are `GetTickCount` milliseconds and compared with wrapping arithmetic, so
/// the 49.7-day tick wrap-around is handled.
pub(crate) fn hooks_look_dead(last_input_ms: u32, last_hook_event_ms: u32, now_ms: u32) -> bool {
    // Reinterpreting the wrapped difference as signed gives "how much later", even across the
    // tick wrap-around; differences above 24.8 days never occur between these timestamps.
    #[allow(clippy::cast_possible_wrap)]
    let unseen_by_ms = last_input_ms.wrapping_sub(last_hook_event_ms) as i32;
    #[allow(clippy::cast_possible_wrap)]
    let input_age_ms = now_ms.wrapping_sub(last_input_ms) as i32;
    unseen_by_ms > 0 && input_age_ms >= UNSEEN_INPUT_GRACE_MS as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_that_saw_the_latest_input_are_alive() {
        assert!(!hooks_look_dead(5_000, 5_000, 9_000));
        // The hook saw a later event (e.g. Jarvis's own injected input).
        assert!(!hooks_look_dead(5_000, 5_100, 9_000));
    }

    #[test]
    fn fresh_unseen_input_gets_a_grace_period() {
        assert!(!hooks_look_dead(5_000, 4_000, 5_500));
        assert!(!hooks_look_dead(5_000, 4_000, 5_999));
        assert!(hooks_look_dead(5_000, 4_000, 6_000));
    }

    #[test]
    fn input_the_hooks_never_saw_means_they_are_gone() {
        assert!(hooks_look_dead(10_000, 2_000, 30_000));
    }

    #[test]
    fn tick_wrap_around_is_handled() {
        let before_wrap = u32::MAX - 100;
        let after_wrap = 500;
        // Input after the wrap, hook event before it: unseen input.
        assert!(hooks_look_dead(after_wrap, before_wrap, after_wrap + 2_000));
        // Hook event after the wrap is newer than input before it: alive.
        assert!(!hooks_look_dead(
            before_wrap,
            after_wrap,
            after_wrap + 2_000
        ));
    }
}
