use crate::run_cmd::{RunArgs, run_panel};
use skynet_core::Mode;
use std::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

pub(super) fn start(
    task: String,
    mode: Mode,
    hwnd: Option<isize>,
    stop: CancellationToken,
    updates: Sender<String>,
) -> anyhow::Result<()> {
    // The native review dialog approves starting the task only. The normal safety
    // gate and interactive overlay still handle individual actions.
    run_panel(
        &RunArgs {
            task: &task,
            mode,
            planner: None,
            decider: None,
            hwnd,
            yes: false,
            no_wait: hwnd.is_some(),
            no_overlay: false,
            no_reflex: false,
            no_recipe: false,
        },
        stop,
        updates,
    )
}
