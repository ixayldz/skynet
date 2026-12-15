//! Runtime glue: the Windows actuator and perceiver, and the wiring that ties perception,
//! safety, brain and execution together (`docs/02-ARCHITECTURE.md`). The only crate that
//! depends on both the brain and the platform crates.

#![warn(clippy::pedantic)]

mod actuator;

pub use actuator::WindowsActuator;
pub use jarvis_brain::{
    Executor, KillCheck, OPEN_MAX_MS, SettleParams, SettleResult, SettleState, SettleTracker,
    drive_only, wait_settle,
};
