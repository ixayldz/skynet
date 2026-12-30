//! `SendInput` keyboard and mouse injection, Unicode typing, coordinate mapping and open (ShellExecute).
//!
//! Coordinates accepted by [`Injector`] are physical screen pixels; convert
//! frame pixels with [`frame_to_screen`] first. Every injected event carries
//! [`SKYNET_SIGNATURE`] so the guard's low-level hooks can classify it as ours
//! (`docs/05-WINDOWS-PLATFORM.md` §3–§4).

mod background;
mod error;
mod foreground;
mod inject;
mod integrity;
mod keymap;
mod mapping;
mod open;
mod stroke;

pub use background::{
    is_classic_class, make_lparam, post_caret, post_click, post_text, text_units,
};
pub use error::InputError;
pub use foreground::{bring_to_front, click_reaches, keys_reach};
pub use inject::{AbortCheck, Injector, release_held_input};
pub use integrity::window_is_elevated;
pub use mapping::{VirtualScreen, frame_to_screen};
pub use open::open;
pub use skynet_core::SKYNET_SIGNATURE;
pub use stroke::stroke_path;
