//! Drive mode follows the windows its own actions bring to the front, and checks keyboard
//! input against the live focus instead of the older observation.

use std::sync::Arc;

use skynet_brain::{Planner, PlannerConfig, TaskOutcome};
use skynet_core::config::{SafetyConfig, SettleConfig};
use skynet_core::fakes::{FakeActuator, FakePerceiver};
use skynet_core::ir::{ElRef, ObsId};
use skynet_core::mode::Mode;
use skynet_core::model::Capabilities;
use skynet_core::obs::{Observation, UiNode, UiTree};
use skynet_core::traits::LiveFocus;
use skynet_models::FakeAdapter;
use skynet_safety::{Policy, SafetyGate};

const TARGET: isize = 10;

fn node(n: u32, kind: &str, name: &str) -> UiNode {
    UiNode::new(ElRef::new(n).unwrap(), kind, name)
}

fn observation(hwnd: isize) -> Observation {
    let tree = UiTree {
        nodes: vec![node(1, "window", "App"), node(2, "edit", "Body")],
        focus: Some(1),
        window_title: "App".to_owned(),
        process_name: "notepad.exe".to_owned(),
        pid: 5,
        hwnd,
    };
    Observation::new(ObsId(1), Mode::Drive, tree)
}

fn front(hwnd: isize, pid: u32, process: &str) -> LiveFocus {
    LiveFocus {
        hwnd,
        pid,
        process_name: process.to_owned(),
        window_title: "Title".to_owned(),
        node: Some(node(2, "edit", "Body")),
    }
}

/// Runs `script` in Drive mode on [`TARGET`]. The foreground is the target at first and
/// `then` from the first model turn on. Returns the observed windows and the executed ops.
async fn run(script: &str, then: LiveFocus) -> (TaskOutcome, Vec<Option<isize>>, Vec<String>) {
    let perceiver = Arc::new(FakePerceiver::new());
    for hwnd in [TARGET, 11, 11, 11, 11] {
        perceiver.push_observation(observation(hwnd));
    }
    perceiver.set_live_focus(Some(front(TARGET, 5, "notepad.exe")));
    let actuator = Arc::new(FakeActuator::new());
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default());
    gate.start_task("t");
    let switch = Arc::clone(&perceiver);
    let mut planner = Planner::new(
        perceiver.clone(),
        Arc::new(FakeAdapter::from_script(
            "fake:planner",
            script,
            Capabilities::default(),
            64,
        )),
        actuator.clone(),
        gate,
        // Asked before every action: the other window appears once the task is running.
        Arc::new(move || {
            if !switch.requests().is_empty() {
                switch.set_live_focus(Some(then.clone()));
            }
            false
        }),
        PlannerConfig {
            settle: SettleConfig {
                min_ms: 0,
                quiet_ms: 1,
                max_ms: 20,
            },
            ..PlannerConfig::default()
        },
    )
    .with_initial_target(Some(TARGET));
    let outcome = planner.run("write", Mode::Drive).await;
    (
        outcome,
        perceiver.requests().iter().map(|r| r.hwnd).collect(),
        actuator
            .executed()
            .iter()
            .map(|(action, _)| action.op().to_owned())
            .collect(),
    )
}

#[tokio::test]
async fn a_dialog_of_the_same_program_becomes_the_target() {
    let (_, windows, executed) =
        run("keys ctrl+s\n---\ndone \"ok\"", front(11, 5, "notepad.exe")).await;
    assert_eq!(executed, ["keys"]);
    assert_eq!(windows[0], Some(TARGET));
    assert_eq!(windows[1], Some(11), "{windows:?}");
}

#[tokio::test]
async fn another_program_in_front_is_not_read() {
    let (_, windows, _) = run("keys ctrl+s\n---\ndone \"ok\"", front(99, 7, "chat.exe")).await;
    assert_eq!(windows[1], Some(TARGET), "{windows:?}");
}

#[tokio::test]
async fn typing_is_judged_by_the_window_that_receives_it() {
    let (_, _, executed) = run(
        "type \"dir\"\n---\ndone \"ok\"",
        front(99, 7, "WindowsTerminal.exe"),
    )
    .await;
    assert!(
        executed.is_empty(),
        "a terminal took the focus: {executed:?}"
    );
}
