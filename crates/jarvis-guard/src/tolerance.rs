//! Mouse-move tolerance accumulator for user-input detection
//! (`docs/05-WINDOWS-PLATFORM.md` §4).

use jarvis_core::config::PointerTolerance;

/// Default (normal) tolerance in physical pixels.
pub const NORMAL_TOLERANCE_PX: i32 = 8;
/// Assistive tolerance in physical pixels.
pub const ASSISTIVE_TOLERANCE_PX: i32 = 40;

/// Converts the config profile to its pixel tolerance.
#[must_use]
pub(crate) fn tolerance_px(profile: PointerTolerance) -> i32 {
    match profile {
        PointerTolerance::Normal => NORMAL_TOLERANCE_PX,
        PointerTolerance::Assistive => ASSISTIVE_TOLERANCE_PX,
    }
}

/// True when the displacement `(dx, dy)` is strictly farther than `tolerance_px`.
#[must_use]
pub(crate) fn exceeds_tolerance(dx: i32, dy: i32, tolerance_px: i32) -> bool {
    let distance_sq = i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy);
    let tolerance = i64::from(tolerance_px.max(0));
    distance_sq > tolerance * tolerance
}

/// Accumulates small mouse movements until they exceed the tolerance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveTolerance {
    tolerance_px: i32,
    dx: i32,
    dy: i32,
}

impl MoveTolerance {
    /// Creates an accumulator for the given tolerance in physical pixels.
    #[must_use]
    pub fn new(tolerance_px: i32) -> Self {
        Self {
            tolerance_px: tolerance_px.max(0),
            dx: 0,
            dy: 0,
        }
    }

    /// The configured tolerance in pixels.
    #[must_use]
    pub fn tolerance_px(&self) -> i32 {
        self.tolerance_px
    }

    /// Adds a movement delta; returns the accumulated displacement when it exceeds
    /// the tolerance and resets the accumulator, otherwise `None`.
    pub fn accumulate(&mut self, dx: i32, dy: i32) -> Option<(i32, i32)> {
        self.dx = self.dx.saturating_add(dx);
        self.dy = self.dy.saturating_add(dy);
        if exceeds_tolerance(self.dx, self.dy, self.tolerance_px) {
            let moved = (self.dx, self.dy);
            self.reset();
            Some(moved)
        } else {
            None
        }
    }

    /// Forgets the accumulated movement.
    pub fn reset(&mut self) {
        self.dx = 0;
        self.dy = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_tolerance_matches_the_profile() {
        assert_eq!(tolerance_px(PointerTolerance::Normal), 8);
        assert_eq!(tolerance_px(PointerTolerance::Assistive), 40);
    }

    #[test]
    fn movement_up_to_the_tolerance_is_ignored() {
        for &(dx, dy) in &[(8, 0), (0, 8), (-8, 0), (0, -8), (5, 5), (-5, 5)] {
            let mut detector = MoveTolerance::new(8);
            assert_eq!(detector.accumulate(dx, dy), None, "({dx}, {dy})");
        }
    }

    #[test]
    fn movement_beyond_the_tolerance_triggers_and_resets() {
        let mut detector = MoveTolerance::new(8);
        assert_eq!(detector.accumulate(9, 0), Some((9, 0)));
        assert_eq!(detector.accumulate(0, -9), Some((0, -9)));
        assert_eq!(detector.accumulate(6, 6), Some((6, 6)));
        // After a trigger the accumulator starts from zero again.
        assert_eq!(detector.accumulate(4, 0), None);
    }

    #[test]
    fn small_steps_accumulate_until_the_tolerance_is_exceeded() {
        let mut detector = MoveTolerance::new(8);
        assert_eq!(detector.accumulate(5, 0), None);
        assert_eq!(detector.accumulate(4, 0), Some((9, 0)));
        // After a trigger the accumulator starts from zero again: 2,2 -> 6,6 > 8.
        assert_eq!(detector.accumulate(2, 2), None);
        assert_eq!(detector.accumulate(2, 2), None);
        assert_eq!(detector.accumulate(2, 2), Some((6, 6)));
        // Opposite steps cancel out.
        assert_eq!(detector.accumulate(6, 0), None);
        assert_eq!(detector.accumulate(-6, 0), None);
    }

    #[test]
    fn assistive_tolerance_allows_larger_movements() {
        let mut detector = MoveTolerance::new(tolerance_px(PointerTolerance::Assistive));
        assert_eq!(detector.accumulate(28, 28), None);
        // 29,29 -> 1682 > 1600.
        assert_eq!(detector.accumulate(1, 1), Some((29, 29)));
    }

    #[test]
    fn zero_tolerance_triggers_on_any_movement_but_not_on_zero() {
        let mut detector = MoveTolerance::new(0);
        assert_eq!(detector.accumulate(0, 0), None);
        assert_eq!(detector.accumulate(1, 0), Some((1, 0)));
        assert_eq!(detector.accumulate(0, -1), Some((0, -1)));
    }

    #[test]
    fn negative_tolerance_is_treated_as_zero() {
        let mut detector = MoveTolerance::new(-5);
        assert_eq!(detector.tolerance_px(), 0);
        assert_eq!(detector.accumulate(0, 0), None);
        assert_eq!(detector.accumulate(0, 1), Some((0, 1)));
    }
}
