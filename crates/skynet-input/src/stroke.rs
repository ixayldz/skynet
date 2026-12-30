//! Turns the few points of a `draw` action into the pointer positions of one smooth stroke.

use skynet_core::ir::Point;

/// Distance between two pointer positions, in pixels.
const STEP: f64 = 6.0;
/// Most pointer positions of one stroke (about 6 s of drawing).
const MAX_SAMPLES: usize = 2000;

/// Pointer positions along `points`: straight lines, or a Catmull-Rom curve that passes
/// through every point. A closed stroke ends where it began.
#[must_use]
pub fn stroke_path(points: &[Point], closed: bool, straight: bool) -> Vec<Point> {
    let mut knots: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for point in points {
        let knot = (f64::from(point.x), f64::from(point.y));
        if knots.last() != Some(&knot) {
            knots.push(knot);
        }
    }
    if closed && knots.len() > 1 && knots.first() == knots.last() {
        knots.pop();
    }
    let n = knots.len();
    if n < 2 {
        return points.first().copied().into_iter().collect();
    }
    // Two points have no inside, so closing them only draws the line back.
    let segments = if closed { n } else { n - 1 };
    let length: f64 = (0..segments)
        .map(|i| distance(knots[i], knots[(i + 1) % n]))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let step = STEP.max(length / (MAX_SAMPLES - segments) as f64);
    let at = |i: isize| -> (f64, f64) {
        let last = n as isize - 1;
        let index = if closed {
            i.rem_euclid(n as isize)
        } else {
            i.clamp(0, last)
        };
        knots[usize::try_from(index).unwrap_or(0)]
    };
    let mut path = vec![rounded(knots[0])];
    for segment in 0..segments {
        let i = segment as isize;
        let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let steps = (distance(p1, p2) / step).ceil().max(1.0) as u32;
        for s in 1..=steps {
            let t = f64::from(s) / f64::from(steps);
            let point = if straight {
                (p1.0 + (p2.0 - p1.0) * t, p1.1 + (p2.1 - p1.1) * t)
            } else {
                (
                    curve(p0.0, p1.0, p2.0, p3.0, t),
                    curve(p0.1, p1.1, p2.1, p3.1, t),
                )
            };
            let point = rounded(point);
            if path.last() != Some(&point) {
                path.push(point);
            }
        }
    }
    path
}

fn curve(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    0.5 * (2.0 * p1
        + (p2 - p0) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
        + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t * t * t)
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

#[allow(clippy::cast_possible_truncation)]
fn rounded(point: (f64, f64)) -> Point {
    Point::new(point.0.round() as i32, point.1.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(list: &[(i32, i32)]) -> Vec<Point> {
        list.iter().map(|(x, y)| Point::new(*x, *y)).collect()
    }

    #[test]
    fn eight_points_on_a_circle_draw_a_round_closed_circle() {
        let (cx, cy, r) = (500.0, 400.0, 200.0_f64);
        let ring: Vec<Point> = (0..8)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::FRAC_PI_4;
                rounded((cx + r * a.cos(), cy + r * a.sin()))
            })
            .collect();
        let path = stroke_path(&ring, true, false);
        assert_eq!(path.first(), path.last());
        for p in &path {
            let off = distance((f64::from(p.x), f64::from(p.y)), (cx, cy)) - r;
            assert!(off.abs() < 4.0, "{p:?} is {off} off the circle");
        }
        for pair in path.windows(2) {
            let gap = distance(
                (f64::from(pair[0].x), f64::from(pair[0].y)),
                (f64::from(pair[1].x), f64::from(pair[1].y)),
            );
            assert!(gap < 12.0, "a gap of {gap}");
        }
    }

    #[test]
    fn a_curve_passes_through_every_point_and_corners_stay_sharp() {
        let bend = points(&[(0, 0), (100, 80), (200, 0)]);
        let smooth = stroke_path(&bend, false, false);
        assert!(bend.iter().all(|p| smooth.contains(p)));
        let square = points(&[(0, 0), (60, 0), (60, 60), (0, 60)]);
        let path = stroke_path(&square, true, true);
        assert!(square.iter().all(|p| path.contains(p)));
        assert!(path.iter().all(|p| p.x % 60 == 0 || p.y % 60 == 0));
        assert_eq!(path.first(), path.last());
    }

    #[test]
    fn repeated_and_huge_strokes_stay_bounded() {
        assert_eq!(
            stroke_path(&points(&[(5, 5), (5, 5)]), true, false).len(),
            1
        );
        let zigzag: Vec<Point> = (0..64)
            .map(|i| Point::new(if i % 2 == 0 { 0 } else { 8000 }, i * 10))
            .collect();
        assert!(stroke_path(&zigzag, true, false).len() <= MAX_SAMPLES + 1);
    }
}
