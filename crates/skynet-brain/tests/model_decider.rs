//! T1.12: `ModelDecider` with scripted JSON answers; malformed JSON falls back to the heuristic.

use std::sync::Arc;

use skynet_brain::{
    Decider, DeciderRisk, Decision, DecisionContext, DecisionQuestion, ModelDecider,
};
use skynet_core::config::SafetyConfig;
use skynet_core::ir::{Action, ActionEnvelope, ActionOutcome, ActionSource, ElRef, ObsId};
use skynet_core::mode::Mode;
use skynet_core::model::Capabilities;
use skynet_core::obs::{Observation, UiNode, UiTree};
use skynet_models::FakeAdapter;
use skynet_safety::{GateContext, Policy, SafetyGate, VerdictKind};

fn decider(script: &str) -> ModelDecider {
    ModelDecider::new(Arc::new(FakeAdapter::from_script(
        "fake:decider",
        script,
        Capabilities::default(),
        7,
    )))
}

fn ctx(last: Option<ActionOutcome>) -> DecisionContext {
    let tree = UiTree {
        nodes: vec![UiNode::new(ElRef::new(1).unwrap(), "window", "App")],
        ..UiTree::default()
    };
    DecisionContext {
        task: "save the file".to_owned(),
        mode: Mode::Background,
        observation: Observation::new(ObsId(3), Mode::Background, tree),
        last_outcome: last,
    }
}

fn goal() -> DecisionQuestion {
    DecisionQuestion::IsGoalMet {
        task: "save the file".to_owned(),
    }
}

#[tokio::test]
async fn json_answers_are_used() {
    let decider = decider(
        "{\"met\": false, \"reason\": \"the Save dialog is still open\"}\n---\n```json\n{\"met\": true}\n```\n",
    );
    assert_eq!(
        decider
            .decide(goal(), ctx(Some(ActionOutcome::Ok)))
            .await
            .unwrap(),
        Decision::No("the Save dialog is still open".to_owned())
    );
    assert_eq!(
        decider.decide(goal(), ctx(None)).await.unwrap(),
        Decision::Yes,
        "fenced JSON is accepted and overrides the heuristic"
    );
}

#[tokio::test]
async fn malformed_json_and_model_errors_fall_back_to_the_heuristic() {
    let decider = decider("I think it worked!\n---\n!error overloaded\n");
    // Heuristic: last outcome Ok → met.
    assert_eq!(
        decider
            .decide(goal(), ctx(Some(ActionOutcome::Ok)))
            .await
            .unwrap(),
        Decision::Yes
    );
    // Model error → heuristic again: no action → not met.
    assert!(matches!(
        decider.decide(goal(), ctx(None)).await.unwrap(),
        Decision::No(_)
    ));
}

#[tokio::test]
async fn pick_element_returns_an_element_reference() {
    let decider = decider("{\"element\": \"e1\"}\n");
    let answer = decider
        .decide(
            DecisionQuestion::PickElement {
                description: "the window".to_owned(),
            },
            ctx(None),
        )
        .await
        .unwrap();
    assert_eq!(answer, Decision::Element(ElRef::new(1).unwrap()));
}

#[tokio::test]
async fn risk_scores_from_the_decider_raise_confirmations_in_the_gate() {
    let risky: Arc<dyn Decider> =
        Arc::new(decider("{\"risk\": 0.92, \"reason\": \"not asked for\"}\n"));
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default())
        .with_risk(Arc::new(DeciderRisk::new(risky)));
    gate.start_task("t");
    let mut save = UiNode::new(ElRef::new(2).unwrap(), "button", "Save");
    save.enabled = true;
    let tree = UiTree {
        nodes: vec![UiNode::new(ElRef::new(1).unwrap(), "window", "App"), save],
        ..UiTree::default()
    };
    let context = GateContext {
        tree: Some(&tree),
        obs_id: Some(ObsId(1)),
        ..GateContext::new(Mode::Background, "save the file")
    };
    let gated = gate
        .check(
            ActionEnvelope::new(
                Action::Invoke {
                    el: ElRef::new(2).unwrap(),
                },
                ObsId(1),
                ActionSource::User,
                1,
            ),
            &context,
        )
        .await;
    assert_eq!(gated.verdict().kind, VerdictKind::Confirm);
    assert_eq!(gated.verdict().rule_id.as_deref(), Some("risk:score"));
}
