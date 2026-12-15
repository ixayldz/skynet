//! Brain: executor, settle detector and (next) the planner loop (`docs/07-BRAIN.md`).
//! Depends only on core, ir, safety and models, never on platform crates.

#![warn(clippy::pedantic)]

mod executor;
mod settle;

pub use executor::{Executor, KillCheck, drive_only};
pub use settle::{
    OPEN_MAX_MS, SettleParams, SettleResult, SettleState, SettleTracker, wait_settle,
};
