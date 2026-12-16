//! Transparent click-through overlay windows (`docs/09-UI.md` §1).
//!
//! Minimal version (T1.14): a target highlight and a toast, drawn with GDI into two small
//! layered windows that never take focus, let clicks through and are excluded from screen
//! capture (`WDA_EXCLUDEFROMCAPTURE`), so the model never sees them. The other
//! [`OverlayCmd`]s are accepted and ignored until Phase 3 (T3.1).

#![warn(clippy::pedantic)]

mod layout;
#[cfg(windows)]
mod window;

pub use layout::{TargetLayout, target_layout, toast_rect, toast_text};
#[cfg(windows)]
pub use window::WindowsOverlay;
