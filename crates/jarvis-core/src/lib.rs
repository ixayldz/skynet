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
pub mod obs;
pub mod paths;
pub mod redact;
pub mod traits;

#[cfg(feature = "fakes")]
pub mod fakes;

pub use error::CoreError;
pub use mode::Mode;
