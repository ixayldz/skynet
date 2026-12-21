//! Settle detector (`docs/07-BRAIN.md` §6): "the UI is settled" = no UI change event and no
//! frame change for `quiet_ms`, measured after at least `min_ms` from the action, capped at
//! `max_ms`. Never a fixed sleep (AGENTS.md).
//!
//! [`SettleTracker`] is pure (injected times, unit tested); [`wait_settle`] drives it from
//! the UIA change stream and the capture frame channel.

use std::time::{Duration, Instant};

use skynet_core::config::SettleConfig;
use skynet_core::obs::Frame;
use skynet_core::traits::{UiChange, UiChangeKind};
use tokio::sync::{broadcast, watch};

/// `max_ms` after `open` (a new window may take long to appear).
pub const OPEN_MAX_MS: u64 = 8000;

/// Settle parameters for one wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleParams {
    /// Never report settled before this much time has passed.
    pub min: Duration,
    /// Required quiet period with no changes.
    pub quiet: Duration,
    /// Give up (not settled) after this long.
    pub max: Duration,
    /// Also require a `WindowOpened` event (after `open`).
    pub require_window: bool,
}

impl SettleParams {
    /// Parameters from `[brain.settle]`.
    #[must_use]
    pub fn from_config(config: &SettleConfig) -> Self {
        Self {
            min: Duration::from_millis(config.min_ms),
            quiet: Duration::from_millis(config.quiet_ms),
            max: Duration::from_millis(config.max_ms),
            require_window: false,
        }
    }

    /// Parameters after an `open` action: wait for a new window, up to 8 s.
    #[must_use]
    pub fn after_open(self) -> Self {
        Self {
            max: self.max.max(Duration::from_millis(OPEN_MAX_MS)),
            require_window: true,
            ..self
        }
    }

    /// Overrides `max` (e.g. `wait settle 5000`).
    #[must_use]
    pub fn with_max(self, max: Duration) -> Self {
        Self { max, ..self }
    }
}

/// Outcome of one settle wait; goes into the next observation's notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleResult {
    /// `false` when `max` was reached while things were still changing.
    pub settled: bool,
    /// Time from the action to the decision.
    pub waited_ms: u64,
    /// Number of change events seen.
    pub changes: u32,
}

impl std::fmt::Display for SettleResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.settled {
            write!(
                f,
                "settled in {} ms ({} changes)",
                self.waited_ms, self.changes
            )
        } else {
            write!(
                f,
                "still changing after {} ms ({} changes)",
                self.waited_ms, self.changes
            )
        }
    }
}

/// What the waiter should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleState {
    /// Decided.
    Done(SettleResult),
    /// Wait for more events, at most until this instant.
    WaitUntil(Instant),
}

/// Pure settle logic over change events with injected times.
#[derive(Debug, Clone)]
pub struct SettleTracker {
    params: SettleParams,
    start: Instant,
    last_change: Option<Instant>,
    changes: u32,
    window_opened: bool,
}

impl SettleTracker {
    /// Starts tracking right after an action at `start`.
    #[must_use]
    pub fn new(params: SettleParams, start: Instant) -> Self {
        Self {
            params,
            start,
            last_change: None,
            changes: 0,
            window_opened: false,
        }
    }

    /// Records one change at `at`.
    pub fn on_change(&mut self, kind: UiChangeKind, at: Instant) {
        self.changes = self.changes.saturating_add(1);
        if self.last_change.is_none_or(|last| at > last) {
            self.last_change = Some(at);
        }
        if kind == UiChangeKind::WindowOpened {
            self.window_opened = true;
        }
    }

    /// Decides at `now`, or says how long to wait at most.
    #[must_use]
    pub fn poll(&self, now: Instant) -> SettleState {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.params.max {
            return SettleState::Done(self.result(false, elapsed));
        }
        let quiet_since = self.last_change.unwrap_or(self.start);
        let quiet_until = quiet_since + self.params.quiet;
        let min_until = self.start + self.params.min;
        let ready_at = quiet_until.max(min_until);
        let window_ok = !self.params.require_window || self.window_opened;
        if now >= ready_at && window_ok {
            return SettleState::Done(self.result(true, elapsed));
        }
        let deadline = self.start + self.params.max;
        let wake = if window_ok { ready_at } else { deadline };
        SettleState::WaitUntil(wake.min(deadline))
    }

    fn result(&self, settled: bool, elapsed: Duration) -> SettleResult {
        SettleResult {
            settled,
            waited_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            changes: self.changes,
        }
    }
}

/// Waits until the UI settles after an action that finished at `start`.
///
/// Change events come from `changes` (UIA events) and, when given, `frames` (a new frame is
/// only published when change detection saw a difference). Events stamped before `start`
/// are ignored.
pub async fn wait_settle(
    changes: &mut broadcast::Receiver<UiChange>,
    mut frames: Option<&mut watch::Receiver<Option<Frame>>>,
    params: SettleParams,
    start: Instant,
) -> SettleResult {
    let mut tracker = SettleTracker::new(params, start);
    // Sample the same clock as sleep_until, including when Tokio time is paused.
    let now = || tokio::time::Instant::now().into_std();
    loop {
        let wake = match tracker.poll(now()) {
            SettleState::Done(result) => return result,
            SettleState::WaitUntil(at) => at,
        };
        let sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(wake));
        tokio::select! {
            () = sleep => {}
            event = changes.recv() => match event {
                Ok(change) if change.at >= start => tracker.on_change(change.kind, change.at),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    for _ in 0..missed {
                        tracker.on_change(UiChangeKind::Other, now());
                    }
                }
                // No event source left: only the timers decide from here.
                Err(broadcast::error::RecvError::Closed) => {
                    let SettleState::WaitUntil(at) = tracker.poll(now()) else { continue };
                    tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
                }
            },
            frame_changed = async {
                match frames.as_deref_mut() {
                    Some(rx) => rx.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            } => {
                if frame_changed {
                    tracker.on_change(UiChangeKind::FrameChanged, now());
                } else {
                    frames = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> SettleParams {
        SettleParams::from_config(&SettleConfig::default())
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn no_changes_settles_after_the_quiet_period() {
        let start = Instant::now();
        let tracker = SettleTracker::new(params(), start);
        assert_eq!(tracker.poll(start), SettleState::WaitUntil(start + ms(120)));
        assert_eq!(
            tracker.poll(start + ms(120)),
            SettleState::Done(SettleResult {
                settled: true,
                waited_ms: 120,
                changes: 0
            })
        );
    }

    #[test]
    fn min_wait_applies_when_quiet_is_shorter() {
        let start = Instant::now();
        let p = SettleParams {
            quiet: ms(10),
            ..params()
        };
        let tracker = SettleTracker::new(p, start);
        assert_eq!(
            tracker.poll(start + ms(15)),
            SettleState::WaitUntil(start + ms(30))
        );
        assert!(matches!(tracker.poll(start + ms(30)), SettleState::Done(r) if r.settled));
    }

    #[test]
    fn each_change_restarts_the_quiet_period() {
        let start = Instant::now();
        let mut tracker = SettleTracker::new(params(), start);
        tracker.on_change(UiChangeKind::StructureChanged, start + ms(50));
        tracker.on_change(UiChangeKind::PropertyChanged, start + ms(100));
        assert_eq!(
            tracker.poll(start + ms(150)),
            SettleState::WaitUntil(start + ms(220))
        );
        assert_eq!(
            tracker.poll(start + ms(220)),
            SettleState::Done(SettleResult {
                settled: true,
                waited_ms: 220,
                changes: 2
            })
        );
    }

    #[test]
    fn constant_changes_hit_max_unsettled() {
        let start = Instant::now();
        let mut tracker = SettleTracker::new(params(), start);
        for i in 0..300 {
            tracker.on_change(UiChangeKind::FrameChanged, start + ms(i * 10));
        }
        assert_eq!(
            tracker.poll(start + ms(3000)),
            SettleState::Done(SettleResult {
                settled: false,
                waited_ms: 3000,
                changes: 300
            })
        );
    }

    #[test]
    fn after_open_waits_for_a_new_window() {
        let start = Instant::now();
        let mut tracker = SettleTracker::new(params().after_open(), start);
        assert_eq!(
            tracker.poll(start + ms(500)),
            SettleState::WaitUntil(start + ms(8000))
        );
        tracker.on_change(UiChangeKind::WindowOpened, start + ms(900));
        assert_eq!(
            tracker.poll(start + ms(950)),
            SettleState::WaitUntil(start + ms(1020))
        );
        assert!(matches!(tracker.poll(start + ms(1020)), SettleState::Done(r) if r.settled));
        let tracker = SettleTracker::new(params().after_open(), start);
        assert!(matches!(tracker.poll(start + ms(8000)), SettleState::Done(r) if !r.settled));
    }

    #[test]
    fn wait_settle_override_changes_max() {
        let start = Instant::now();
        let mut tracker = SettleTracker::new(params().with_max(ms(500)), start);
        tracker.on_change(UiChangeKind::Other, start + ms(450));
        assert!(matches!(tracker.poll(start + ms(500)), SettleState::Done(r) if !r.settled));
    }

    #[tokio::test(start_paused = true)]
    async fn wait_settle_returns_after_quiet_with_real_events() {
        let (tx, mut rx) = broadcast::channel(16);
        let start = tokio::time::Instant::now().into_std();
        let p = SettleParams {
            min: ms(0),
            quiet: ms(40),
            max: ms(2000),
            require_window: false,
        };
        let sender = tokio::spawn(async move {
            for _ in 0..3 {
                tokio::time::sleep(ms(10)).await;
                tx.send(UiChange {
                    kind: UiChangeKind::PropertyChanged,
                    at: tokio::time::Instant::now().into_std(),
                })
                .unwrap();
            }
            tx
        });
        let result = wait_settle(&mut rx, None, p, start).await;
        let _tx = sender.await.unwrap();
        assert!(result.settled);
        assert_eq!(result.changes, 3);
        assert!(
            result.waited_ms >= 60 && result.waited_ms < 1000,
            "{result:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn frame_changes_count_as_changes() {
        let (_tx, mut rx) = broadcast::channel::<UiChange>(4);
        let (frame_tx, mut frame_rx) = watch::channel(None);
        let p = SettleParams {
            min: ms(0),
            quiet: ms(40),
            max: ms(2000),
            require_window: false,
        };
        let start = tokio::time::Instant::now().into_std();
        let sender = tokio::spawn(async move {
            tokio::time::sleep(ms(10)).await;
            frame_tx.send_replace(None);
            frame_tx
        });
        let result = wait_settle(&mut rx, Some(&mut frame_rx), p, start).await;
        let _frame_tx = sender.await.unwrap();
        assert!(result.settled);
        assert_eq!(result.changes, 1);
    }
}
