//! Runtime glue: executor, Windows actuator and (later) the task loop that ties perception,
//! safety, brain and execution together (`docs/02-ARCHITECTURE.md`).

#![warn(clippy::pedantic)]

mod actuator;
mod executor;

pub use actuator::WindowsActuator;
pub use executor::{Executor, KillCheck, drive_only};
