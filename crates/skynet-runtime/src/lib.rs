//! Runtime glue: the Windows actuator and perceiver, and the wiring that ties perception,
//! safety, brain and execution together (`docs/02-ARCHITECTURE.md`). The only crate that
//! depends on both the brain and the platform crates.

#![warn(clippy::pedantic)]

mod actuator;
mod console;
mod files;
mod perceiver;

pub use actuator::WindowsActuator;
pub use console::read_password;
pub use files::FileWatch;
pub use perceiver::{WindowsPerceiver, private_filter};
pub use skynet_brain::{
    Confirmer, Executor, KillCheck, OPEN_MAX_MS, Planner, PlannerConfig, RunEvent, RunRecorder,
    SettleParams, SettleResult, SettleState, SettleTracker, UserResponder, drive_only, wait_settle,
};
pub use skynet_overlay::{ConfirmChoice, WindowsOverlay};
