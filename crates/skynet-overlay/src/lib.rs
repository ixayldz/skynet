//! Transparent click-through overlay (`docs/09-UI.md` §1).
//!
//! The scene (companion orb, target highlight, guide ink, toast, mic dot) is drawn
//! anti-aliased with `tiny-skia` + `fontdue` (an installed Windows font) into per-monitor
//! layered windows sized to their content, which never take focus, let clicks through and
//! are excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`), so the model never sees
//! them. The confirmation pill lives in its own small clickable window that still never
//! takes focus. All coordinates are physical screen pixels.

#![warn(clippy::pedantic)]

mod layout;
mod paint;
mod scene;
mod text;
#[cfg(windows)]
mod window;

pub use layout::{toast_rect, toast_text};
pub use paint::{
    PillLayout, content_bounds, intersect, paint, paint_pill, pill_hit, pill_layout, to_bgra,
};
pub use scene::{Companion, Confirm, InkShape, Scene, follows_pointer};
pub use text::{TextFont, TextMask};
#[cfg(windows)]
pub use window::WindowsOverlay;

/// A click on the confirmation pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfirmChoice {
    /// Do it now (skip the countdown).
    Now,
    /// Do not do it.
    Cancel,
}
