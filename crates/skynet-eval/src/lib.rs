//! Eval harness (`docs/11-TESTING-EVAL.md` §3): task files, setup steps, automatic checks,
//! per-task metrics from planner run events, and the Markdown/JSON report.
//!
//! Everything here is platform-free and offline; the CLI (`skynet eval`) supplies the
//! desktop parts through [`Probe`] and runs the planner.

#![warn(clippy::pedantic)]

mod check;
mod metrics;
mod report;
mod setup;
mod task;

pub use check::{CheckResult, Probe, run_check};
pub use metrics::{EvalRecorder, RunMetrics};
pub use report::{Pricing, Report, TaskResult, percentile, render_markdown};
pub use setup::{SetupStep, split_args};
pub use task::{Check, EvalError, EvalTask, load_suite};
pub mod waa;
