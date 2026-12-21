//! Core types for Skynet: Action IR, observations, traits, config, errors, clocks and the event bus.
//!
//! This crate is pure Rust and contains no Win32 code; platform crates depend on it.

#![warn(clippy::pedantic)]

pub mod assist;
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

/// Marker written to `dwExtraInfo` of every event Skynet injects, so the low-level
/// hooks can tell Skynet input from real user input (`docs/05-WINDOWS-PLATFORM.md` §3–§4).
pub const SKYNET_SIGNATURE: usize = 0x534B_594E;
