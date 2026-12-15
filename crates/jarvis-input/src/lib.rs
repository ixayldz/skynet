//! `SendInput` keyboard and mouse injection, Unicode typing, coordinate mapping and open (ShellExecute).
//!
//! Coordinates accepted by [`Injector`] are physical screen pixels; convert
//! frame pixels with [`frame_to_screen`] first. Every injected event carries
//! [`JARVIS_SIGNATURE`] so the guard's low-level hooks can classify it as ours
//! (`docs/05-WINDOWS-PLATFORM.md` §3–§4).

mod error;
mod inject;
mod keymap;
mod mapping;

pub use error::InputError;
pub use inject::{AbortCheck, Injector};
pub use jarvis_core::JARVIS_SIGNATURE;
pub use mapping::{VirtualScreen, frame_to_screen};
