//! Clocks: a `Clock` trait with system and manually-advanced implementations, plus the session clock.
//!
//! Tests never sleep; they advance a [`ManualClock`] instead (`docs/11-TESTING-EVAL.md` §1).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Source of monotonic time.
pub trait Clock: fmt::Debug + Send + Sync {
    /// Current monotonic time.
    fn now(&self) -> Instant;
}

/// Real monotonic clock backed by [`Instant::now`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Deterministic clock for tests: clones share one offset that only moves when advanced.
#[derive(Debug, Clone)]
pub struct ManualClock {
    base: Instant,
    offset_nanos: Arc<AtomicU64>,
}

impl ManualClock {
    /// Creates a clock starting at the current instant.
    #[must_use]
    pub fn new() -> Self {
        Self {
            base: Instant::now(),
            offset_nanos: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Advances the clock by `by`. All clones observe the change.
    pub fn advance(&self, by: Duration) {
        let nanos = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
        self.offset_nanos.fetch_add(nanos, Ordering::SeqCst);
    }

    /// Advances the clock by `ms` milliseconds.
    pub fn advance_ms(&self, ms: u64) {
        self.advance(Duration::from_millis(ms));
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.base + Duration::from_nanos(self.offset_nanos.load(Ordering::SeqCst))
    }
}

/// Monotonic session clock: measures elapsed time since the session started.
#[derive(Debug, Clone)]
pub struct SessionClock {
    clock: Arc<dyn Clock>,
    start: Instant,
}

impl SessionClock {
    /// Starts a session clock at the current reading of `clock`.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let start = clock.now();
        Self { clock, start }
    }

    /// Instant at which the session started.
    #[must_use]
    pub const fn started_at(&self) -> Instant {
        self.start
    }

    /// Time elapsed since the session started.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.clock.now().saturating_duration_since(self.start)
    }

    /// Time elapsed since the session started, in seconds.
    #[must_use]
    pub fn elapsed_secs(&self) -> f64 {
        self.elapsed().as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_advances_shared_clones() {
        let clock = ManualClock::new();
        let clone = clock.clone();
        let t0 = clock.now();
        clone.advance_ms(250);
        assert_eq!(clock.now().duration_since(t0), Duration::from_millis(250));
        clock.advance(Duration::from_secs(1));
        assert_eq!(clone.now().duration_since(t0), Duration::from_millis(1250));
    }

    #[test]
    fn session_clock_measures_elapsed_with_injected_clock() {
        let clock = Arc::new(ManualClock::new());
        let session = SessionClock::new(clock.clone());
        assert_eq!(session.elapsed(), Duration::ZERO);
        clock.advance_ms(1240);
        assert_eq!(session.elapsed(), Duration::from_millis(1240));
        assert!((session.elapsed_secs() - 1.24).abs() < 1e-9);
        assert_eq!(
            session.started_at(),
            clock
                .now()
                .checked_sub(Duration::from_millis(1240))
                .expect("manual clock moved forward")
        );
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock;
        let a = clock.now();
        let b = clock.now();
        assert!(b >= a);
    }
}
