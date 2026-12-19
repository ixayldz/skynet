//! Loop guard (`docs/07-BRAIN.md` §4, FR-44).
//!
//! Remembers the last six actions and reports the same action on the same target with an
//! unchanged screen three times.

use std::collections::VecDeque;

/// Ring of recent `(line, target, observation hash)` entries (FR-44).
#[derive(Debug, Clone)]
pub struct LoopGuard {
    ring: VecDeque<Entry>,
    capacity: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    line: String,
    target: String,
    obs_hash: u64,
}

impl LoopGuard {
    /// A guard remembering the last six actions.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ring: VecDeque::with_capacity(6),
            capacity: 6,
        }
    }

    /// Records one action; returns `true` when the last three are identical and the screen
    /// did not change.
    pub fn record(&mut self, line: &str, target: &str, obs_hash: u64) -> bool {
        if self.ring.len() == self.capacity {
            self.ring.pop_front();
        }
        self.ring.push_back(Entry {
            line: line.to_owned(),
            target: target.to_owned(),
            obs_hash,
        });
        self.ring.len() >= 3
            && self.ring.iter().rev().take(3).all(|entry| {
                entry.line == line && entry.target == target && entry.obs_hash == obs_hash
            })
    }
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_guard_triggers_on_three_identical_actions() {
        let mut guard = LoopGuard::new();
        assert!(!guard.record("invoke e2", "e2", 7));
        assert!(!guard.record("invoke e2", "e2", 7));
        assert!(guard.record("invoke e2", "e2", 7));
        assert!(!guard.record("invoke e2", "e2", 8), "screen changed");
    }
}
