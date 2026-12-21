//! Without a model-based decider, `done` in the same turn as an action counts only after the
//! model saw the result.

use std::sync::Arc;

use skynet_brain::{Planner, PlannerConfig, TaskOutcome};
use skynet_core::config::{SafetyConfig, SettleConfig};
use skynet_core::fakes::{FakeActuator, FakePerceiver};
use skynet_core::ir::{ElRef, ObsId};
use skynet_core::mode::Mode;
use skynet_core::model::Capabilities;
use skynet_core::obs::{Observation, UiNode, UiTree};
use skynet_models::FakeAdapter;
use skynet_safety::{Policy, SafetyGate};

async fn run(script: &str, mode: Mode, review_done: bool) -> (TaskOutcome, usize) {
    let perceiver = Arc::new(FakePerceiver::new());
    for _ in 0..8 {
        let node = |n, kind: &str, name: &str| UiNode::new(ElRef::new(n).unwrap(), kind, name);
        let tree = UiTree {
            nodes: vec![node(1, "window", "App"), node(2, "button", "Save")],
            process_name: "app.exe".to_owned(),
            pid: 5,
            hwnd: 9,
            ..UiTree::default()
        };
        perceiver.push_observation(Observation::new(ObsId(1), mode, tree));
    }
    let actuator = Arc::new(FakeActuator::new());
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default());
    gate.start_task("t");
    let adapter = FakeAdapter::from_script("fake:planner", script, Capabilities::default(), 64);
    let config = PlannerConfig {
        settle: SettleConfig {
            min_ms: 0,
            quiet_ms: 1,
            max_ms: 20,
        },
        review_done,
        ..PlannerConfig::default()
    };
    let mut planner = Planner::new(
        perceiver,
        Arc::new(adapter),
        actuator.clone(),
        gate,
        Arc::new(|| false),
        config,
    );
    let outcome = planner.run("save it", mode).await;
    (outcome, actuator.executed().len())
}

#[tokio::test]
async fn an_early_done_continues_when_something_is_missing() {
    let script = "invoke e2\ndone \"saved\"\n---\nfocus e2\n---\ndone \"really saved\"";
    let (outcome, executed) = run(script, Mode::Background, true).await;
    assert_eq!(executed, 2, "the second turn went on working");
    assert!(
        matches!(&outcome, TaskOutcome::Done { summary, verified: true } if summary == "really saved"),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn the_review_is_off_for_dry_runs_and_model_deciders() {
    let script = "invoke e2\ndone \"saved\"\n---\nfail \"asked again\"";
    for (mode, review) in [(Mode::DryRun, true), (Mode::Background, false)] {
        let (outcome, _) = run(script, mode, review).await;
        assert!(
            matches!(&outcome, TaskOutcome::Done { summary, .. } if summary == "saved"),
            "{mode}: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn a_model_that_always_finishes_early_still_ends() {
    // Different actions, so the loop guard stays out of it.
    let script = ["focus e2", "invoke e2", "focus e1"]
        .map(|action| format!("{action}\ndone \"ok\""))
        .join("\n---\n");
    let (outcome, _) = run(&script, Mode::Background, true).await;
    assert!(matches!(outcome, TaskOutcome::Done { .. }), "{outcome:?}");
}
