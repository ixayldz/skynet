//! What the overlay shows, in physical screen pixels: state, timing and animation.
//! Pure: driven by [`OverlayCmd`]s, `tick(now)` and the pointer position.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use skynet_core::ir::{Point, Rect, Target};
use skynet_core::traits::{CompanionState, Ink, OverlayCmd, ToastKind};

/// How long a target highlight stays.
pub const TARGET_TTL: Duration = Duration::from_millis(1_500);
/// How long guide ink stays (`docs/09-UI.md` §1).
pub const INK_TTL: Duration = Duration::from_secs(20);
/// Toast lifetimes.
pub const TOAST_TTL: Duration = Duration::from_millis(2_500);
/// Error toasts stay longer.
pub const TOAST_ERROR_TTL: Duration = Duration::from_secs(4);
/// Fade-out at the end of a toast or the Done check.
pub const FADE: Duration = Duration::from_millis(300);
/// The Done check is visible this long.
pub const DONE_TTL: Duration = Duration::from_millis(1_200);
/// The Error shake lasts this long.
pub const SHAKE: Duration = Duration::from_millis(400);
/// Offset of the idle companion from the pointer.
const POINTER_OFFSET: f32 = 22.0;
/// Trail length while working.
const TRAIL: usize = 6;

/// A guide-mode shape resolved to screen pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum InkShape {
    /// A pointer at a spot with an optional label.
    Point {
        /// Where.
        at: Point,
        /// Label.
        label: Option<String>,
    },
    /// A circle around a spot.
    Circle {
        /// Center.
        center: Point,
        /// Radius.
        radius: u32,
    },
    /// An arrow.
    Arrow {
        /// Start.
        from: Point,
        /// End (arrow head).
        to: Point,
    },
    /// A highlighted rectangle.
    Highlight {
        /// Bounds.
        rect: Rect,
    },
}

/// The companion orb.
#[derive(Debug, Clone, PartialEq)]
pub struct Companion {
    /// Visual state.
    pub state: CompanionState,
    /// Current position.
    pub pos: (f32, f32),
    /// Where it is heading.
    pub goal: (f32, f32),
    /// Recent positions while moving (newest last).
    pub trail: VecDeque<(f32, f32)>,
    /// When the state last changed.
    pub since: Instant,
}

/// The confirmation pill (drawn in its own clickable window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    /// The element awaiting confirmation.
    pub rect: Rect,
    /// Text such as `Press Send`.
    pub text: String,
    /// When the countdown ends.
    pub deadline: Instant,
    /// Turkish buttons and countdown instead of English ones.
    pub turkish: bool,
}

/// Everything on screen.
#[derive(Debug, Clone)]
pub struct Scene {
    /// Pixels per 96-DPI pixel.
    pub scale: f32,
    /// Turkish pill instead of an English one.
    pub turkish: bool,
    /// Pointer position (for the idle/listening companion).
    pub pointer: Point,
    /// The companion, if shown.
    pub companion: Option<Companion>,
    /// Target highlight and its label, until when.
    pub target: Option<(Rect, Option<String>, Instant)>,
    /// Confirmation pill.
    pub confirm: Option<Confirm>,
    /// Guide ink and until when.
    pub inks: Vec<(InkShape, Instant)>,
    /// Toast: text, kind, until when.
    pub toast: Option<(String, ToastKind, Instant)>,
    /// Red recording dot.
    pub mic: bool,
    /// Work area of the monitor under the pointer (where toasts go).
    pub work_area: Rect,
}

impl Scene {
    /// An empty scene at `scale` (DPI / 96).
    #[must_use]
    pub fn new(scale: f32) -> Self {
        Self {
            scale: scale.max(0.5),
            turkish: false,
            pointer: Point::new(0, 0),
            companion: None,
            target: None,
            confirm: None,
            inks: Vec::new(),
            toast: None,
            mic: false,
            work_area: Rect::new(0, 0, 1920, 1040),
        }
    }

    /// Applies one command.
    pub fn apply(&mut self, cmd: OverlayCmd, now: Instant) {
        match cmd {
            OverlayCmd::Companion { at, state } => self.set_companion(at, state, now),
            OverlayCmd::Target { rect, label } => {
                self.target = Some((rect, label, now + TARGET_TTL));
            }
            OverlayCmd::Confirm { seconds: 0, .. } => self.confirm = None,
            OverlayCmd::Confirm {
                rect,
                text,
                seconds,
            } => {
                self.confirm = Some(Confirm {
                    rect,
                    text,
                    deadline: now + Duration::from_secs(u64::from(seconds.max(1))),
                    turkish: self.turkish,
                });
            }
            OverlayCmd::Ink(ink) => {
                if let Some(shape) = ink_shape(ink) {
                    self.inks.push((shape, now + INK_TTL));
                }
            }
            OverlayCmd::Toast { text, kind } => {
                let text = crate::layout::toast_text(&text);
                if !text.is_empty() {
                    let ttl = if kind == ToastKind::Error {
                        TOAST_ERROR_TTL
                    } else {
                        TOAST_TTL
                    };
                    self.toast = Some((text, kind, now + ttl));
                }
            }
            OverlayCmd::MicIndicator { on } => self.mic = on,
            OverlayCmd::Clear => {
                self.companion = None;
                self.target = None;
                self.confirm = None;
                self.inks.clear();
                self.toast = None;
                self.mic = false;
            }
        }
    }

    fn set_companion(&mut self, at: Point, state: CompanionState, now: Instant) {
        let goal = if follows_pointer(state) {
            self.pointer_spot()
        } else {
            (to_f(at.x), to_f(at.y))
        };
        match &mut self.companion {
            Some(companion) => {
                if companion.state != state {
                    companion.since = now;
                }
                companion.state = state;
                companion.goal = goal;
            }
            None => {
                self.companion = Some(Companion {
                    state,
                    pos: goal,
                    goal,
                    trail: VecDeque::new(),
                    since: now,
                });
            }
        }
    }

    fn pointer_spot(&self) -> (f32, f32) {
        let offset = POINTER_OFFSET * self.scale;
        (to_f(self.pointer.x) + offset, to_f(self.pointer.y) + offset)
    }

    /// Advances animation and drops expired items. Returns true while something moves or
    /// fades, so the window layer keeps a frame timer running only then.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self
            .target
            .as_ref()
            .is_some_and(|(_, _, until)| now >= *until)
        {
            self.target = None;
        }
        self.inks.retain(|(_, until)| now < *until);
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, _, until)| now >= *until)
        {
            self.toast = None;
        }
        if self.confirm.as_ref().is_some_and(|c| now >= c.deadline) {
            self.confirm = None;
        }
        let pointer = self.pointer_spot();
        let mut animating = self.toast.is_some() || self.confirm.is_some();
        if let Some(companion) = &mut self.companion {
            if follows_pointer(companion.state) {
                companion.goal = pointer;
            }
            let (dx, dy) = (
                companion.goal.0 - companion.pos.0,
                companion.goal.1 - companion.pos.1,
            );
            let moving = dx.abs() > 0.5 || dy.abs() > 0.5;
            if moving {
                if companion.state == CompanionState::Working {
                    companion.trail.push_back(companion.pos);
                    while companion.trail.len() > TRAIL {
                        companion.trail.pop_front();
                    }
                }
                // Ease toward the goal: a quarter of the way per frame.
                companion.pos.0 += dx * 0.25;
                companion.pos.1 += dy * 0.25;
            } else {
                companion.pos = companion.goal;
                companion.trail.pop_front();
            }
            let age = now.saturating_duration_since(companion.since);
            match companion.state {
                CompanionState::Done if age >= DONE_TTL => self.companion = None,
                CompanionState::Listening | CompanionState::Thinking | CompanionState::Done => {
                    animating = true;
                }
                CompanionState::Error => animating |= age < SHAKE,
                _ => animating |= moving || !companion.trail.is_empty(),
            }
        }
        animating
    }

    /// True when nothing is visible.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.companion.is_none()
            && self.target.is_none()
            && self.confirm.is_none()
            && self.inks.is_empty()
            && self.toast.is_none()
            && !self.mic
    }
}

/// Idle and Listening sit next to the pointer; other states go to `at`.
#[must_use]
pub const fn follows_pointer(state: CompanionState) -> bool {
    matches!(state, CompanionState::Idle | CompanionState::Listening)
}

/// Guide ink in screen pixels; element targets must be resolved by the brain first.
fn ink_shape(ink: Ink) -> Option<InkShape> {
    let center = |target: &Target| match target {
        Target::At(point) => Some(*point),
        Target::Rect(rect) => Some(rect.center()),
        Target::El(_) => None,
    };
    let shape = match ink {
        Ink::Point { target, label } => InkShape::Point {
            at: center(&target)?,
            label,
        },
        Ink::Circle { target, radius } => InkShape::Circle {
            center: center(&target)?,
            radius: radius.max(4),
        },
        Ink::Arrow { from, to } => InkShape::Arrow { from, to },
        Ink::Highlight { target } => match target {
            Target::Rect(rect) => InkShape::Highlight { rect },
            Target::At(point) => InkShape::Highlight {
                rect: Rect::new(point.x - 16, point.y - 16, 32, 32),
            },
            Target::El(_) => return None,
        },
    };
    Some(shape)
}

#[allow(clippy::cast_precision_loss)]
const fn to_f(value: i32) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    use skynet_core::ir::ElRef;

    use super::*;

    #[test]
    fn items_expire_on_their_own_clocks() {
        let t0 = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Target {
                rect: Rect::new(10, 10, 50, 20),
                label: Some("invoke e3".to_owned()),
            },
            t0,
        );
        scene.apply(
            OverlayCmd::Toast {
                text: "Done".to_owned(),
                kind: ToastKind::Success,
            },
            t0,
        );
        scene.apply(
            OverlayCmd::Ink(Ink::Circle {
                target: Target::At(Point::new(100, 100)),
                radius: 30,
            }),
            t0,
        );
        scene.tick(t0 + Duration::from_millis(1_600));
        assert!(scene.target.is_none());
        assert!(scene.toast.is_some());
        scene.tick(t0 + Duration::from_secs(3));
        assert!(scene.toast.is_none());
        assert_eq!(scene.inks.len(), 1);
        scene.tick(t0 + Duration::from_secs(21));
        assert!(scene.is_empty());
    }

    #[test]
    fn element_ink_is_ignored_until_resolved() {
        let mut scene = Scene::new(1.0);
        let el = ElRef::new(3).unwrap();
        scene.apply(
            OverlayCmd::Ink(Ink::Point {
                target: Target::El(el),
                label: None,
            }),
            Instant::now(),
        );
        assert_eq!(scene.inks, []);
    }

    #[test]
    fn working_companion_eases_to_the_target_with_a_trail() {
        let t0 = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Companion {
                at: Point::new(0, 0),
                state: CompanionState::Working,
            },
            t0,
        );
        scene.apply(
            OverlayCmd::Companion {
                at: Point::new(400, 0),
                state: CompanionState::Working,
            },
            t0,
        );
        assert!(scene.tick(t0));
        let first = scene.companion.as_ref().unwrap().pos.0;
        assert!((first - 100.0).abs() < 0.01, "{first}");
        for frame in 1..60 {
            scene.tick(t0 + Duration::from_millis(16 * frame));
        }
        let companion = scene.companion.as_ref().unwrap();
        assert_eq!(companion.pos, (400.0, 0.0));
        assert!(!scene.tick(t0 + Duration::from_secs(2)), "settled and idle");
    }

    #[test]
    fn idle_and_listening_follow_the_pointer() {
        let t0 = Instant::now();
        let mut scene = Scene::new(2.0);
        scene.pointer = Point::new(100, 200);
        scene.apply(
            OverlayCmd::Companion {
                at: Point::new(9_999, 9_999),
                state: CompanionState::Listening,
            },
            t0,
        );
        let companion = scene.companion.as_ref().unwrap();
        assert_eq!(companion.pos, (144.0, 244.0), "offset scales with DPI");
        assert!(scene.tick(t0), "listening pulses");
    }

    #[test]
    fn done_fades_away_and_clear_removes_everything() {
        let t0 = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Companion {
                at: Point::new(5, 5),
                state: CompanionState::Done,
            },
            t0,
        );
        scene.tick(t0 + DONE_TTL);
        assert!(scene.companion.is_none());
        scene.apply(OverlayCmd::MicIndicator { on: true }, t0);
        scene.apply(
            OverlayCmd::Confirm {
                rect: Rect::new(0, 0, 10, 10),
                text: "Press Send".to_owned(),
                seconds: 10,
            },
            t0,
        );
        assert!(!scene.is_empty());
        scene.apply(OverlayCmd::Clear, t0);
        assert!(scene.is_empty());
    }

    #[test]
    fn the_confirm_pill_ends_at_its_deadline() {
        let t0 = Instant::now();
        let mut scene = Scene::new(1.0);
        scene.apply(
            OverlayCmd::Confirm {
                rect: Rect::new(0, 0, 10, 10),
                text: "Press Delete".to_owned(),
                seconds: 3,
            },
            t0,
        );
        scene.tick(t0 + Duration::from_millis(2_900));
        assert!(scene.confirm.is_some());
        scene.tick(t0 + Duration::from_secs(3));
        assert!(scene.confirm.is_none());
        scene.apply(
            OverlayCmd::Confirm {
                rect: Rect::new(0, 0, 10, 10),
                text: "Press Delete".to_owned(),
                seconds: 9,
            },
            t0,
        );
        scene.apply(
            OverlayCmd::Confirm {
                rect: Rect::new(0, 0, 10, 10),
                text: String::new(),
                seconds: 0,
            },
            t0,
        );
        assert!(scene.confirm.is_none(), "seconds 0 dismisses the pill");
    }
}
