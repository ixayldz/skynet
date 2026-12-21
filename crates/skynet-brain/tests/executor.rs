//! T1.4: mode routing through the executor with a fake actuator.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use skynet_brain::{Executor, drive_only};
use skynet_core::config::SafetyConfig;
use skynet_core::fakes::FakeActuator;
use skynet_core::ir::{
    Action, ActionEnvelope, ActionOutcome, ActionSource, ElRef, Key, MouseButton, ObsId, Point,
    Rect,
};
use skynet_core::mode::Mode;
use skynet_core::obs::{UiNode, UiTree};
use skynet_core::traits::ExecContext;
use skynet_safety::{GateContext, GatedAction, Policy, SafetyGate};

fn el(n: u32) -> ElRef {
    ElRef::new(n).unwrap()
}

fn tree() -> UiTree {
    let mut save = UiNode::new(el(2), "button", "Save");
    save.bounds = Some(Rect::new(10, 10, 80, 30));
    let mut send = UiNode::new(el(3), "button", "Send");
    send.bounds = Some(Rect::new(100, 10, 80, 30));
    UiTree {
        nodes: vec![UiNode::new(el(1), "window", "App"), save, send],
        focus: Some(0),
        window_title: "App".to_owned(),
        process_name: "app.exe".to_owned(),
        pid: 1,
        hwnd: 1,
    }
}

fn gated(action: Action, mode: Mode) -> GatedAction {
    let tree = tree();
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default());
    gate.start_task("t");
    let ctx = GateContext {
        tree: Some(&tree),
        obs_id: Some(ObsId(1)),
        ..GateContext::new(mode, "task")
    };
    gate.check_sync(
        ActionEnvelope::new(action, ObsId(1), ActionSource::User, 1),
        &ctx,
    )
}

struct Harness {
    actuator: Arc<FakeActuator>,
    killed: Arc<AtomicBool>,
    executor: Executor,
}

fn harness() -> Harness {
    let actuator = Arc::new(FakeActuator::new());
    let killed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&killed);
    let executor = Executor::new(
        Arc::clone(&actuator) as Arc<dyn skynet_core::traits::Actuator>,
        Arc::new(move || flag.load(Ordering::SeqCst)),
    );
    Harness {
        actuator,
        killed,
        executor,
    }
}

fn ctx(mode: Mode) -> ExecContext {
    ExecContext::new(mode, ObsId(1))
}

fn drag() -> Action {
    Action::Drag {
        from: Point::new(1, 1),
        to: Point::new(50, 50),
        button: MouseButton::Left,
    }
}

#[tokio::test]
async fn background_runs_element_actions_and_refuses_drive_only_ones() {
    let h = harness();
    let invoke = gated(Action::Invoke { el: el(2) }, Mode::Background);
    assert_eq!(
        h.executor.execute(&invoke, &ctx(Mode::Background)).await,
        ActionOutcome::Ok
    );
    let outcome = h
        .executor
        .execute(&gated(drag(), Mode::Background), &ctx(Mode::Background))
        .await;
    assert!(
        matches!(&outcome, ActionOutcome::Refused(reason) if reason.contains("Drive")),
        "{outcome:?}"
    );
    let executed = h.actuator.executed();
    assert_eq!(
        executed.len(),
        1,
        "only the element action reached the actuator"
    );
    assert_eq!(executed[0].0, Action::Invoke { el: el(2) });
    assert_eq!(executed[0].1.mode, Mode::Background);
}

#[tokio::test]
async fn drive_runs_everything_acting() {
    let h = harness();
    for action in [
        drag(),
        Action::Keys {
            chord: vec![Key::Ctrl, Key::Char('s')],
        },
        Action::Type {
            text: "hi".to_owned(),
        },
    ] {
        let gated = gated(action, Mode::Drive);
        assert_eq!(
            h.executor.execute(&gated, &ctx(Mode::Drive)).await,
            ActionOutcome::Ok
        );
    }
    assert_eq!(h.actuator.executed().len(), 3);
}

#[tokio::test]
async fn dry_run_simulates_without_touching_the_actuator() {
    let h = harness();
    let gated = gated(Action::Invoke { el: el(3) }, Mode::DryRun);
    assert!(gated.is_simulated());
    assert_eq!(
        h.executor.execute(&gated, &ctx(Mode::DryRun)).await,
        ActionOutcome::Simulated
    );
    assert!(h.actuator.executed().is_empty());
}

#[tokio::test]
async fn confirm_and_deny_never_reach_the_actuator_until_approved() {
    let h = harness();
    let send = gated(Action::Invoke { el: el(3) }, Mode::Background);
    let outcome = h.executor.execute(&send, &ctx(Mode::Background)).await;
    assert!(matches!(outcome, ActionOutcome::Refused(_)), "{outcome:?}");
    assert!(h.actuator.executed().is_empty());
    let approved = send.approve().expect("confirm can be approved");
    assert_eq!(
        h.executor.execute(&approved, &ctx(Mode::Background)).await,
        ActionOutcome::Ok
    );
    let denied = gated(Action::Invoke { el: el(3) }, Mode::Guide);
    let outcome = h.executor.execute(&denied, &ctx(Mode::Guide)).await;
    assert!(matches!(outcome, ActionOutcome::Refused(_)));
    assert_eq!(h.actuator.executed().len(), 1);
}

#[tokio::test]
async fn kill_flag_refuses_and_releases_held_input() {
    let h = harness();
    let invoke = gated(Action::Invoke { el: el(2) }, Mode::Drive);
    h.killed.store(true, Ordering::SeqCst);
    let outcome = h.executor.execute(&invoke, &ctx(Mode::Drive)).await;
    assert_eq!(
        outcome,
        ActionOutcome::Refused("stopped by the kill switch".to_owned())
    );
    assert!(h.actuator.executed().is_empty());
    assert_eq!(h.actuator.release_count(), 1);
}

#[tokio::test]
async fn non_acting_actions_are_not_executed() {
    let h = harness();
    let say = gated(
        Action::Say {
            text: "hi".to_owned(),
        },
        Mode::Drive,
    );
    let outcome = h.executor.execute(&say, &ctx(Mode::Drive)).await;
    assert!(matches!(outcome, ActionOutcome::Refused(_)));
    assert!(h.actuator.executed().is_empty());
}

#[tokio::test]
async fn actuator_outcomes_pass_through() {
    let h = harness();
    h.actuator.push_outcome(ActionOutcome::Stale);
    let invoke = gated(Action::Invoke { el: el(2) }, Mode::Background);
    assert_eq!(
        h.executor.execute(&invoke, &ctx(Mode::Background)).await,
        ActionOutcome::Stale
    );
}

#[test]
fn drive_only_set() {
    assert!(drive_only(&drag()));
    assert!(drive_only(&Action::Keys {
        chord: vec![Key::Enter]
    }));
    // Placing the caret in a text field has a message of its own.
    assert!(!drive_only(&Action::Keys {
        chord: vec![Key::Ctrl, Key::End]
    }));
    assert!(!drive_only(&Action::Invoke { el: el(1) }));
    assert!(!drive_only(&Action::Type {
        text: "x".to_owned()
    }));
    assert!(!drive_only(&Action::Click {
        at: Point::new(1, 1),
        button: MouseButton::Left,
        count: 1
    }));
}
