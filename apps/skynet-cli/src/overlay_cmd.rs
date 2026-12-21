//! `skynet overlay demo`: shows every overlay element for a few seconds so it can be
//! checked by eye (and with `skynet capture`, which must not see it). Draws only; it never
//! sends input.

use std::time::Duration;

use skynet_core::ir::{Point, Rect, Target};
use skynet_core::traits::{CompanionState, Ink, Overlay, OverlayCmd, ToastKind};
use skynet_runtime::WindowsOverlay;

use crate::EnvironmentError;

pub fn demo() -> anyhow::Result<()> {
    let overlay = WindowsOverlay::start(false).map_err(|e| EnvironmentError(e.to_string()))?;
    overlay.on_confirm(|choice| eprintln!("pill clicked: {choice:?}"));
    let step = |label: &str, cmds: Vec<OverlayCmd>, ms: u64| {
        eprintln!("{label}");
        for cmd in cmds {
            overlay.show(cmd);
        }
        std::thread::sleep(Duration::from_millis(ms));
    };
    let (cx, cy) = (600, 400);
    step(
        "companion: listening (follows the pointer) + mic dot",
        vec![
            OverlayCmd::Companion {
                at: Point::new(cx, cy),
                state: CompanionState::Listening,
            },
            OverlayCmd::MicIndicator { on: true },
        ],
        2_000,
    );
    step(
        "companion: thinking",
        vec![
            OverlayCmd::MicIndicator { on: false },
            OverlayCmd::Companion {
                at: Point::new(cx, cy),
                state: CompanionState::Thinking,
            },
        ],
        1_500,
    );
    let target = Rect::new(cx + 200, cy + 80, 140, 36);
    step(
        "target highlight + companion working (moves with a trail)",
        vec![
            OverlayCmd::Target {
                rect: target,
                label: Some("invoke e12".to_owned()),
            },
            OverlayCmd::Companion {
                at: target.center(),
                state: CompanionState::Working,
            },
        ],
        1_500,
    );
    step(
        "guide ink: point, circle, arrow, highlight",
        vec![
            OverlayCmd::Ink(Ink::Point {
                target: Target::At(Point::new(cx - 150, cy + 200)),
                label: Some("Burası".to_owned()),
            }),
            OverlayCmd::Ink(Ink::Circle {
                target: Target::At(Point::new(cx + 150, cy + 220)),
                radius: 40,
            }),
            OverlayCmd::Ink(Ink::Arrow {
                from: Point::new(cx - 300, cy - 100),
                to: Point::new(cx - 120, cy - 20),
            }),
            OverlayCmd::Ink(Ink::Highlight {
                target: Target::Rect(Rect::new(cx + 300, cy - 120, 160, 50)),
            }),
        ],
        2_500,
    );
    step(
        "confirm pill (click Cancel or Now; it never takes focus)",
        vec![OverlayCmd::Confirm {
            rect: target,
            text: "Press Send".to_owned(),
            seconds: 5,
        }],
        5_200,
    );
    step(
        "toast + error shake",
        vec![
            OverlayCmd::Toast {
                text: "Durduruldu".to_owned(),
                kind: ToastKind::Warning,
            },
            OverlayCmd::Companion {
                at: target.center(),
                state: CompanionState::Error,
            },
        ],
        1_500,
    );
    step(
        "done (green check fades)",
        vec![OverlayCmd::Companion {
            at: target.center(),
            state: CompanionState::Done,
        }],
        1_600,
    );
    step("clear", vec![OverlayCmd::Clear], 300);
    Ok(())
}
