//! The core: a slowly turning shell of points whose colour, speed and surface follow what
//! Skynet is really doing. Drawn with the egui painter only.

use super::{signal::Phase, theme};
use eframe::egui::{Color32, Mesh, Painter, Pos2, Shape, Stroke, pos2};
use std::f32::consts::TAU;

const POINTS: usize = 640;
const TICKS: usize = 96;

/// How a state moves.
#[derive(Clone, Copy)]
struct Motion {
    /// Turns per second.
    spin: f32,
    /// Height of the surface waves, as a part of the radius.
    swell: f32,
    /// Speed of the surface waves.
    tempo: f32,
    /// Brightness of the light inside.
    heat: f32,
    /// Sideways tearing (errors only).
    tear: f32,
}

const fn motion(phase: Phase) -> Motion {
    let (spin, swell, tempo, heat, tear) = match phase {
        Phase::Idle => (0.025, 0.035, 0.5, 0.35, 0.),
        Phase::Listening => (0.035, 0.13, 3.2, 0.65, 0.),
        Phase::Thinking => (0.11, 0.09, 1.7, 0.7, 0.),
        Phase::Working => (0.17, 0.06, 2.4, 0.95, 0.),
        Phase::Waiting => (0., 0.03, 1., 0.75, 0.),
        Phase::Paused => (0., 0.02, 0.3, 0.3, 0.),
        Phase::Done => (0.03, 0.02, 0.6, 0.8, 0.),
        Phase::Error => (0.01, 0.05, 2., 0.6, 1.),
    };
    Motion {
        spin,
        swell,
        tempo,
        heat,
        tear,
    }
}

pub(super) struct Core {
    points: Vec<[f32; 3]>,
    links: Vec<(usize, usize)>,
    now: Motion,
    tint: [f32; 3],
    turn: f32,
    wave: f32,
}

impl Default for Core {
    fn default() -> Self {
        let points = shell(POINTS);
        let links = links(&points);
        Self {
            points,
            links,
            now: motion(Phase::Idle),
            tint: rgb(theme::tint(Phase::Idle)),
            turn: 0.1,
            wave: 0.,
        }
    }
}

fn rgb(c: Color32) -> [f32; 3] {
    [f32::from(c.r()), f32::from(c.g()), f32::from(c.b())]
}

/// `n` evenly spread points on the unit sphere (golden-angle spiral).
fn shell(n: usize) -> Vec<[f32; 3]> {
    let golden = TAU * (1. - 1. / std::f32::consts::GOLDEN_RATIO);
    (0..n)
        .map(|i| {
            let y = 1. - 2. * (i as f32 + 0.5) / n as f32;
            let ring = (1. - y * y).sqrt();
            let a = golden * i as f32;
            [ring * a.cos(), y, ring * a.sin()]
        })
        .collect()
}

/// Joins every point to its three nearest neighbours, each pair once.
fn links(points: &[[f32; 3]]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (i, a) in points.iter().enumerate() {
        let mut near = [(f32::MAX, i); 3];
        for (j, b) in points.iter().enumerate().filter(|(j, _)| *j != i) {
            let d: f32 = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum();
            if d < near[2].0 {
                near[2] = (d, j);
                near.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
        out.extend(near.map(|(_, j)| (i.min(j), i.max(j))));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// `tint` at `strength` (0..1).
fn light(tint: [f32; 3], strength: f32) -> Color32 {
    let [r, g, b] = tint.map(|v| v as u8);
    Color32::from_rgba_unmultiplied(r, g, b, (strength.clamp(0., 1.) * 255.) as u8)
}

impl Core {
    /// Moves on by `dt` seconds toward the motion and colour of `phase`.
    pub(super) fn advance(&mut self, phase: Phase, dt: f32) {
        let dt = dt.clamp(0., 0.1);
        let goal = motion(phase);
        let k = 1. - (-dt * 4.5).exp();
        let ease = |now: &mut f32, goal: f32| *now += (goal - *now) * k;
        ease(&mut self.now.spin, goal.spin);
        ease(&mut self.now.swell, goal.swell);
        ease(&mut self.now.tempo, goal.tempo);
        ease(&mut self.now.heat, goal.heat);
        ease(&mut self.now.tear, goal.tear);
        for (now, goal) in self.tint.iter_mut().zip(rgb(theme::tint(phase))) {
            ease(now, goal);
        }
        self.turn = (self.turn + self.now.spin * dt).fract();
        self.wave = (self.wave + self.now.tempo * dt) % (TAU * 100.);
    }

    /// Jumps to the resting picture of `phase` (animations are off).
    pub(super) fn settle(&mut self, phase: Phase) {
        self.now = motion(phase);
        self.tint = rgb(theme::tint(phase));
    }

    /// Screen position and depth (-1 back .. 1 front) of every point.
    fn project(&self, center: Pos2, radius: f32) -> Vec<(Pos2, f32)> {
        let (sin, cos) = (self.turn * TAU).sin_cos();
        let (tilt_sin, tilt_cos) = 0.38_f32.sin_cos();
        let w = self.wave;
        self.points
            .iter()
            .map(|&[x, y, z]| {
                let swell = (3.1 * x + w).sin() * (2.7 * y - w * 0.8).sin()
                    + 0.6 * (5.3 * z + 1.9 * y + w * 1.3).sin();
                let r = 1. + self.now.swell * swell;
                let (x, z) = (x * cos + z * sin, z * cos - x * sin);
                let (y, z) = (y * tilt_cos - z * tilt_sin, y * tilt_sin + z * tilt_cos);
                let scale = radius * r * (1. + 0.14 * z);
                // Bands of the shell slip sideways while something is wrong.
                let band = (y * 7.).floor();
                let tear = self.now.tear * 0.16 * (band * 12.9 + (w * 1.5).floor() * 4.1).sin();
                (pos2(center.x + (x + tear) * scale, center.y + y * scale), z)
            })
            .collect()
    }

    pub(super) fn paint(&self, painter: &Painter, center: Pos2, radius: f32) {
        let mut shapes = Vec::with_capacity(POINTS * 2);
        let breath = 0.5 + 0.5 * (self.wave * 0.9).sin();
        let heat = self.now.heat * (0.82 + 0.18 * breath);
        shapes.push(halo(center, radius * 1.9, light(self.tint, 0.13 * heat)));
        shapes.push(halo(center, radius * 0.62, light(self.tint, 0.62 * heat)));
        shapes.push(halo(center, radius * 0.2, light([255.; 3], 0.6 * heat)));

        let seen = self.project(center, radius);
        for &(a, b) in &self.links {
            let depth = (seen[a].1 + seen[b].1) / 2.;
            let front = (depth + 1.) / 2.;
            let strength = 0.03 + 0.2 * front * front;
            shapes.push(Shape::line_segment(
                [seen[a].0, seen[b].0],
                Stroke::new(1., light(self.tint, strength)),
            ));
        }
        let grain = (radius / 150.).clamp(0.6, 1.5);
        for &(at, depth) in &seen {
            let front = (depth + 1.) / 2.;
            shapes.push(Shape::circle_filled(
                at,
                grain * (0.55 + 1.05 * front),
                light(self.tint, 0.12 + 0.88 * front * front),
            ));
        }
        self.dial(&mut shapes, center, radius * 1.36);
        painter.extend(shapes);
    }

    /// The scale around the shell; a lit sector travels along it with the work.
    fn dial(&self, shapes: &mut Vec<Shape>, center: Pos2, radius: f32) {
        let head = (self.turn * 2.).fract();
        let busy = (self.now.spin / 0.17).clamp(0., 1.);
        for i in 0..TICKS {
            let at = i as f32 / TICKS as f32;
            let behind = (head - at).rem_euclid(1.);
            let lit = busy * (1. - behind / 0.3).max(0.);
            let long = if i % 8 == 0 { 0.055 } else { 0.028 };
            let (sin, cos) = (at * TAU - TAU / 4.).sin_cos();
            let end = radius * (1. + long);
            shapes.push(Shape::line_segment(
                [
                    pos2(center.x + cos * radius, center.y + sin * radius),
                    pos2(center.x + cos * end, center.y + sin * end),
                ],
                Stroke::new(1.2, light(self.tint, 0.2 + 0.8 * lit)),
            ));
        }
    }
}

/// A round light that fades to nothing at its edge.
fn halo(center: Pos2, radius: f32, inner: Color32) -> Shape {
    const SIDES: u32 = 48;
    // Three rings follow a soft curve; one linear fade would show its edge.
    const RINGS: [(f32, f32); 3] = [(0.35, 0.55), (0.7, 0.14), (1., 0.)];
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, inner);
    for (at, strength) in RINGS {
        for i in 0..SIDES {
            let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
            mesh.colored_vertex(
                pos2(center.x + cos * radius * at, center.y + sin * radius * at),
                inner.gamma_multiply(strength),
            );
        }
    }
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        mesh.add_triangle(0, 1 + i, 1 + j);
        for ring in 0..2 {
            let (a, b) = (1 + ring * SIDES, 1 + (ring + 1) * SIDES);
            mesh.add_triangle(a + i, b + i, b + j);
            mesh.add_triangle(a + i, b + j, a + j);
        }
    }
    Shape::mesh(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_is_round_and_linked() {
        let core = Core::default();
        assert_eq!(core.points.len(), POINTS);
        for p in &core.points {
            let len: f32 = p.iter().map(|v| v * v).sum();
            assert!((len - 1.).abs() < 1e-3);
        }
        assert!(core.links.iter().all(|(a, b)| a != b));
    }

    #[test]
    fn states_ease_toward_their_colour_and_stay_near_the_centre() {
        let mut core = Core::default();
        for _ in 0..200 {
            core.advance(Phase::Error, 0.05);
        }
        let goal = rgb(theme::tint(Phase::Error));
        assert!(core.tint.iter().zip(goal).all(|(a, b)| (a - b).abs() < 1.));
        for (at, _) in core.project(pos2(0., 0.), 100.) {
            assert!(at.x.hypot(at.y) < 160., "{at:?}");
        }
        core.settle(Phase::Idle);
        assert!(core.now.tear == 0.);
    }
}
