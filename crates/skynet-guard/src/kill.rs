//! Kill switch: two user Esc key-downs within [`KILL_WINDOW_MS`] milliseconds
//! (`docs/05-WINDOWS-PLATFORM.md` §4).

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

/// Maximum time between the two Esc key-downs that triggers the kill switch.
pub const KILL_WINDOW_MS: u64 = 1000;

/// Pure two-press Esc detector with an injected millisecond clock.
///
/// Feed every **user** Esc key-down with its timestamp; returns `true` when the
/// press completes a pair within [`KILL_WINDOW_MS`]. After a pair fires the
/// detector starts over, so a third press begins a new pair.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KillDetector {
    last_esc_ms: Option<u64>,
}

impl KillDetector {
    /// Creates a detector with no pending first press.
    #[must_use]
    pub const fn new() -> Self {
        Self { last_esc_ms: None }
    }

    /// Restores a detector from a previously stored first-press timestamp.
    #[must_use]
    pub(crate) const fn from_last(last: Option<u64>) -> Self {
        Self { last_esc_ms: last }
    }

    /// Timestamp of the pending first press, if any.
    #[must_use]
    pub(crate) const fn last(&self) -> Option<u64> {
        self.last_esc_ms
    }

    /// Records an Esc key-down at `now_ms`; returns `true` when it triggers the kill switch.
    pub fn on_escape_down(&mut self, now_ms: u64) -> bool {
        if let Some(last) = self.last_esc_ms {
            if now_ms.saturating_sub(last) <= KILL_WINDOW_MS {
                self.last_esc_ms = None;
                return true;
            }
        }
        self.last_esc_ms = Some(now_ms);
        false
    }
}

/// Shared kill flag: an atomic checked before every OS event plus a `watch`
/// channel for async consumers.
///
/// `clone`/`Arc` sharing is intended: the guard thread holds one handle, the
/// executor checks [`KillSwitch::is_killed`] before every OS event and async
/// consumers await [`KillSwitch::subscribe`].
#[derive(Debug)]
pub struct KillSwitch {
    killed: AtomicBool,
    tx: watch::Sender<bool>,
}

impl Default for KillSwitch {
    fn default() -> Self {
        Self::new()
    }
}

impl KillSwitch {
    /// Creates a kill switch that has not fired.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self {
            killed: AtomicBool::new(false),
            tx,
        }
    }

    /// Sets the kill flag and notifies watchers. Returns `true` only for the first call.
    pub fn trigger(&self) -> bool {
        if self.killed.swap(true, Ordering::SeqCst) {
            return false;
        }
        let _ = self.tx.send(true);
        true
    }

    /// True once the kill switch has fired.
    #[must_use]
    pub fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    /// A receiver that resolves to `true` when the kill switch fires.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_esc_presses_within_the_window_kill() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(1_000));
        assert!(detector.on_escape_down(1_500));
    }

    #[test]
    fn presses_exactly_at_the_window_boundary_kill() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(0));
        assert!(detector.on_escape_down(KILL_WINDOW_MS));
    }

    #[test]
    fn presses_outside_the_window_do_not_kill() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(0));
        assert!(!detector.on_escape_down(1_001));
        // The second press becomes the new first press.
        assert!(detector.on_escape_down(1_999));
    }

    #[test]
    fn presses_one_and_a_half_seconds_apart_do_not_kill() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(0));
        assert!(!detector.on_escape_down(1_500));
    }

    #[test]
    fn a_third_press_starts_a_new_pair_after_kill() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(0));
        assert!(detector.on_escape_down(500));
        assert!(!detector.on_escape_down(600));
        assert!(!detector.on_escape_down(2_000));
        assert!(detector.on_escape_down(2_400));
    }

    #[test]
    fn detector_survives_a_round_trip_through_its_last_timestamp() {
        let mut detector = KillDetector::new();
        assert!(!detector.on_escape_down(100));
        let restored = KillDetector::from_last(detector.last());
        assert_eq!(restored, detector);
        let mut restored = restored;
        assert!(restored.on_escape_down(300));
        assert_eq!(restored.last(), None);
    }

    #[test]
    fn kill_switch_fires_once() {
        let state = KillSwitch::new();
        assert!(!state.is_killed());
        let mut receiver = state.subscribe();
        assert!(state.trigger());
        assert!(state.is_killed());
        assert!(*receiver.borrow_and_update());
        assert!(receiver.has_changed().is_ok());
        assert!(!state.trigger(), "second trigger must not notify again");
    }
}
