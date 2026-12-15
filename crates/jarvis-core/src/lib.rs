//! Core types for Jarvis: Action IR, observations, traits, config, errors, clocks and the event bus.
//!
//! This crate is pure Rust and contains no Win32 code; platform crates depend on it.

#![warn(clippy::pedantic)]

pub mod clock;
pub mod config;
pub mod error;
pub mod ir;
pub mod logging;
pub mod mode;
pub mod model;
pub mod obs;
pub mod paths;
pub mod redact;
pub mod secrets;
pub mod traits;

#[cfg(feature = "fakes")]
pub mod fakes;

pub use error::CoreError;
pub use mode::Mode;

/// Marker written to `dwExtraInfo` of every event Jarvis injects, so the low-level
/// hooks can tell Jarvis input from real user input (`docs/05-WINDOWS-PLATFORM.md` §3–§4).
pub const JARVIS_SIGNATURE: usize = 0x4A41_5256;
