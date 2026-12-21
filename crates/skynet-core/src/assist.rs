//! Marks when Windows may inject input on Skynet's behalf.
//!
//! UI Automation operates some classic controls, menus above all, by injecting mouse and
//! key events itself. Those events carry no Skynet signature, so the input guard would take
//! them for the person's own and pause the task.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

/// Injected events may reach the input hook shortly after the call returned.
const GRACE_MS: u64 = 200;

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static RUNNING: AtomicU32 = AtomicU32::new(0);
static UNTIL_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A UI Automation call that may inject input; ends when dropped.
#[derive(Debug)]
pub struct Assisted(());

/// Starts such a call.
#[must_use]
pub fn begin() -> Assisted {
    LazyLock::force(&START);
    RUNNING.fetch_add(1, Ordering::AcqRel);
    Assisted(())
}

impl Drop for Assisted {
    fn drop(&mut self) {
        UNTIL_MS.fetch_max(now_ms() + GRACE_MS, Ordering::AcqRel);
        RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Whether injected input may come from a running or just finished call.
#[must_use]
pub fn active() -> bool {
    RUNNING.load(Ordering::Acquire) > 0 || now_ms() < UNTIL_MS.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_during_the_call_and_a_short_time_after() {
        assert!(!active());
        let call = begin();
        assert!(active());
        drop(call);
        assert!(active(), "late events still belong to the call");
        std::thread::sleep(std::time::Duration::from_millis(GRACE_MS + 50));
        assert!(!active());
    }
}
