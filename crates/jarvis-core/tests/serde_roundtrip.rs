//! Serde round-trip tests for every core type, including all `Action` variants.

use std::time::Instant;

use bytes::Bytes;
use jarvis_core::ir::{
    Action, ActionEnvelope, ActionOutcome, ActionSource, ElRef, Key, MouseButton, ObsId, Point,
    Rect, Target, WaitCond,
};
use jarvis_core::mode::Mode;
use jarvis_core::obs::{Frame, FrameGeometry, Observation, Pattern, UiNode, UiTree};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn el(n: u32) -> ElRef {
    ElRef::new(n).expect("positive element ref")
}

fn round_trip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(&back, value, "json was {json}");
}

/// Every `Action` variant, with representative values.
pub fn all_actions() -> Vec<Action> {
    vec![
        Action::Invoke { el: el(1) },
        Action::Set {
            el: el(2),
            text: "Merhaba Ayşe,\nYarın 17:00'de oradayım.".to_owned(),
        },
        Action::Focus { el: el(3) },
        Action::Toggle { el: el(4) },
        Action::Expand { el: el(5) },
        Action::Collapse { el: el(6) },
        Action::Select { el: el(7) },
        Action::ScrollEl {
            el: el(8),
            dx: 0,
            dy: -5,
        },
        Action::Click {
            at: Point::new(10, -20),
            button: MouseButton::Right,
            count: 2,
        },
        Action::Move {
            at: Point::new(100, 200),
        },
        Action::Drag {
            from: Point::new(1, 2),
            to: Point::new(3, 4),
            button: MouseButton::Left,
        },
        Action::Scroll {
            at: Some(Point::new(5, 6)),
            dx: -1,
            dy: 3,
        },
        Action::Scroll {
            at: None,
            dx: 0,
            dy: -5,
        },
        Action::Type {
            text: "ğüşiöç İ\nsecond line\t!".to_owned(),
        },
        Action::Keys {
            chord: vec![Key::Ctrl, Key::Shift, Key::Char('t')],
        },
        Action::Hold { key: Key::Alt },
        Action::Release { key: Key::F24 },
        Action::HoldMouse {
            button: MouseButton::Middle,
        },
        Action::ReleaseMouse {
            button: MouseButton::Left,
        },
        Action::Open {
            target: "notepad".to_owned(),
        },
        Action::Wait {
            cond: WaitCond::Settle,
            timeout_ms: 3000,
        },
        Action::Wait {
            cond: WaitCond::Ms(250),
            timeout_ms: 250,
        },
        Action::Wait {
            cond: WaitCond::Gone(el(9)),
            timeout_ms: 5000,
        },
        Action::Wait {
            cond: WaitCond::Exists("Kaydet".to_owned()),
            timeout_ms: 3000,
        },
        Action::Wait {
            cond: WaitCond::Title("Untitled - Notepad".to_owned()),
            timeout_ms: 3000,
        },
        Action::Look { region: None },
        Action::Look {
            region: Some(Rect::new(0, 0, 640, 360)),
        },
        Action::Say {
            text: "Done".to_owned(),
        },
        Action::Ask {
            question: "Which file?".to_owned(),
        },
        Action::Note {
            text: "remember this".to_owned(),
        },
        Action::Point {
            target: Target::El(el(10)),
            label: Some("here".to_owned()),
        },
        Action::Circle {
            target: Target::At(Point::new(50, 60)),
            radius: 20,
        },
        Action::Arrow {
            from: Point::new(0, 0),
            to: Point::new(10, 10),
        },
        Action::Highlight {
            target: Target::Rect(Rect::new(1, 2, 3, 4)),
        },
        Action::Clear,
        Action::Done {
            summary: "Saved the note.".to_owned(),
        },
        Action::Fail {
            reason: "button not found".to_owned(),
        },
    ]
}

#[test]
fn every_action_variant_round_trips() {
    let actions = all_actions();
    // Guard against adding a variant without a test sample: 31 ops, plus extra Wait/Look/Scroll cases.
    assert_eq!(actions.len(), 37);
    let mut ops: Vec<&str> = actions.iter().map(Action::op).collect();
    ops.sort_unstable();
    ops.dedup();
    assert_eq!(ops.len(), 31, "each op name appears at least once");
    for action in &actions {
        round_trip(action);
    }
}

#[test]
fn action_json_uses_op_tag() {
    let json = serde_json::to_value(Action::Invoke { el: el(4) }).expect("serialize");
    assert_eq!(json, serde_json::json!({ "op": "invoke", "el": "e4" }));
    let json = serde_json::to_value(Action::ScrollEl {
        el: el(2),
        dx: 0,
        dy: -3,
    })
    .expect("serialize");
    assert_eq!(
        json,
        serde_json::json!({ "op": "scroll_el", "el": "e2", "dx": 0, "dy": -3 })
    );
}

#[test]
fn envelope_and_sources_round_trip() {
    let sources = [
        ActionSource::Reflex,
        ActionSource::Recipe {
            id: "mail-to".to_owned(),
        },
        ActionSource::Planner {
            model: "anthropic:claude-sonnet-5-5".to_owned(),
        },
        ActionSource::Mcp {
            client: "claude-code".to_owned(),
        },
        ActionSource::User,
    ];
    for (i, source) in sources.into_iter().enumerate() {
        let envelope = ActionEnvelope::new(
            Action::Say {
                text: "hi".to_owned(),
            },
            ObsId(i as u64 + 1),
            source,
            u32::try_from(i).expect("small index"),
        );
        round_trip(&envelope);
    }
}

#[test]
fn outcomes_round_trip() {
    for outcome in [
        ActionOutcome::Ok,
        ActionOutcome::Stale,
        ActionOutcome::Refused("needs Drive mode".to_owned()),
        ActionOutcome::Error("boom".to_owned()),
        ActionOutcome::Simulated,
    ] {
        round_trip(&outcome);
    }
}

#[test]
fn identifiers_serialize_as_strings() {
    assert_eq!(
        serde_json::to_string(&el(12)).expect("serialize"),
        "\"e12\""
    );
    let back: ElRef = serde_json::from_str("\"e12\"").expect("deserialize");
    assert_eq!(back, el(12));
    assert!(serde_json::from_str::<ElRef>("\"e0\"").is_err());

    assert_eq!(
        serde_json::to_string(&Key::PageDown).expect("serialize"),
        "\"pagedown\""
    );
    assert_eq!(
        serde_json::to_string(&Key::Char('a')).expect("serialize"),
        "\"a\""
    );
    assert_eq!(
        serde_json::from_str::<Key>("\"f5\"").expect("deserialize"),
        Key::F5
    );
    assert_eq!(serde_json::to_string(&ObsId(7)).expect("serialize"), "7");
}

#[test]
fn target_and_wait_cond_round_trip() {
    for target in [
        Target::El(el(3)),
        Target::At(Point::new(-5, 9)),
        Target::Rect(Rect::new(1, 2, 3, 4)),
    ] {
        round_trip(&target);
    }
    for cond in [
        WaitCond::Settle,
        WaitCond::Ms(100),
        WaitCond::Gone(el(2)),
        WaitCond::Exists("Save".to_owned()),
        WaitCond::Title("Notepad".to_owned()),
    ] {
        round_trip(&cond);
    }
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        round_trip(&button);
    }
}

fn sample_tree() -> UiTree {
    let mut window = UiNode::new(el(1), "window", "Untitled - Notepad");
    window.runtime_id = vec![42, 0];
    window.focusable = true;
    let mut edit = UiNode::new(el(2), "document", "Text editor");
    edit.depth = 1;
    edit.value = Some("Hello".to_owned());
    edit.patterns = vec![
        Pattern::Set,
        Pattern::Scroll,
        Pattern::Focus,
        Pattern::Invoke,
        Pattern::Toggle,
        Pattern::Expand,
        Pattern::Select,
    ];
    edit.bounds = Some(Rect::new(0, 60, 1280, 640));
    edit.focused = true;
    let mut password = UiNode::new(el(3), "edit", "Password");
    password.depth = 1;
    password.is_password = true;
    password.patterns = vec![Pattern::Set, Pattern::Focus];
    UiTree {
        nodes: vec![window, edit, password],
        focus: Some(1),
        window_title: "Untitled - Notepad".to_owned(),
        process_name: "notepad.exe".to_owned(),
        pid: 1234,
        hwnd: 0x1234,
    }
}

#[test]
fn tree_and_frame_round_trip() {
    let tree = sample_tree();
    round_trip(&tree);

    let frame = Frame {
        id: 9,
        captured_at: Instant::now(),
        width: 1280,
        height: 720,
        scale_x: 1.5,
        scale_y: 1.5,
        origin_x: -1920,
        origin_y: 0,
        jpeg: Bytes::from_static(&[0xFF, 0xD8, 0xFF, 0xD9]),
        dirty: true,
    };
    let geometry = frame.geometry();
    assert_eq!(
        geometry,
        FrameGeometry {
            origin_x: -1920,
            origin_y: 0,
            scale_x: 1.5,
            scale_y: 1.5,
            width: 1280,
            height: 720,
        }
    );
    round_trip(&geometry);
}

#[test]
fn observation_round_trips_without_frame() {
    let mut obs = Observation::new(ObsId(17), Mode::Background, sample_tree());
    obs.notes.push("last action \"invoke e7\" ok".to_owned());
    obs.errors.push("line 3: unknown action".to_owned());
    obs.user = Some("kaydet ve kapat".to_owned());
    let value = serde_json::to_value(&obs).expect("serialize");
    assert!(value.get("frame").is_some());
    assert!(value["frame"].is_null());
    let back: Observation = serde_json::from_value(value).expect("deserialize");
    assert_eq!(back, obs);
    for mode in [Mode::DryRun, Mode::Background, Mode::Drive, Mode::Guide] {
        let mut o = Observation::new(ObsId(1), mode, UiTree::default());
        o.tree.nodes.clear();
        round_trip(&o);
    }
}
