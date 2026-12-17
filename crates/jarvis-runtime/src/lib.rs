//! Runtime glue: the Windows actuator and perceiver, and the wiring that ties perception,
//! safety, brain and execution together (`docs/02-ARCHITECTURE.md`). The only crate that
//! depends on both the brain and the platform crates.

#![warn(clippy::pedantic)]

mod actuator;
mod console;
mod perceiver;

pub use actuator::WindowsActuator;
pub use console::read_password;
pub use jarvis_brain::{
    Confirmer, Executor, KillCheck, OPEN_MAX_MS, Planner, PlannerConfig, RunEvent, RunRecorder,
    SettleParams, SettleResult, SettleState, SettleTracker, UserResponder, drive_only, wait_settle,
};
pub use jarvis_overlay::{ConfirmChoice, WindowsOverlay};
pub use perceiver::{WindowsPerceiver, private_filter};
