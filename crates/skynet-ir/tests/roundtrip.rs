//! Property round-trip test: `parse_line(serialize_line(action)) == action`
//! (`docs/03-ACTION-IR.md` §3).

use proptest::prelude::*;
use skynet_core::ir::{Action, ElRef, Key, MouseButton, Point, Rect, Target, WaitCond};
use skynet_ir::{parse_line, serialize_line};

fn el() -> impl Strategy<Value = ElRef> {
    (1u32..100_000).prop_map(|n| ElRef::new(n).unwrap())
}

fn point() -> impl Strategy<Value = Point> {
    (any::<i32>(), any::<i32>()).prop_map(|(x, y)| Point::new(x, y))
}

fn rect() -> impl Strategy<Value = Rect> {
    (any::<i32>(), any::<i32>(), any::<i32>(), any::<i32>())
        .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
}

fn button() -> impl Strategy<Value = MouseButton> {
    prop_oneof![
        Just(MouseButton::Left),
        Just(MouseButton::Right),
        Just(MouseButton::Middle),
    ]
}

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(any::<char>(), 0..12).prop_map(|chars| chars.into_iter().collect())
}

fn key() -> impl Strategy<Value = Key> {
    let named = prop_oneof![
        Just(Key::Ctrl),
        Just(Key::Shift),
        Just(Key::Alt),
        Just(Key::Win),
        Just(Key::Enter),
        Just(Key::Esc),
        Just(Key::Tab),
        Just(Key::Backspace),
        Just(Key::Delete),
        Just(Key::Home),
        Just(Key::End),
        Just(Key::PageUp),
        Just(Key::PageDown),
        Just(Key::Up),
        Just(Key::Down),
        Just(Key::Left),
        Just(Key::Right),
        Just(Key::Space),
        Just(Key::Insert),
    ];
    let function = (1u8..=24).prop_map(|n| Key::function(n).unwrap());
    let character = any::<char>()
        .prop_filter("single printable non-whitespace char", |c| {
            !c.is_whitespace() && !c.is_control()
        })
        .prop_map(Key::Char);
    prop_oneof![named, function, character]
}

fn chord() -> impl Strategy<Value = Vec<Key>> {
    prop::collection::vec(key(), 1..6)
}

fn target() -> impl Strategy<Value = Target> {
    prop_oneof![
        el().prop_map(Target::El),
        point().prop_map(Target::At),
        rect().prop_map(Target::Rect),
    ]
}

fn wait_cond() -> impl Strategy<Value = WaitCond> {
    prop_oneof![
        Just(WaitCond::Settle),
        (0u32..=30_000).prop_map(WaitCond::Ms),
        el().prop_map(WaitCond::Gone),
        text().prop_map(WaitCond::Exists),
        text().prop_map(WaitCond::Title),
    ]
}

fn action() -> impl Strategy<Value = Action> {
    let wait = (wait_cond(), 0u32..=30_000)
        .prop_map(|(cond, timeout_ms)| Action::Wait { cond, timeout_ms });
    let leaf = prop_oneof![
        el().prop_map(|el| Action::Invoke { el }),
        (el(), text()).prop_map(|(el, text)| Action::Set { el, text }),
        el().prop_map(|el| Action::Focus { el }),
        el().prop_map(|el| Action::Toggle { el }),
        el().prop_map(|el| Action::Expand { el }),
        el().prop_map(|el| Action::Collapse { el }),
        el().prop_map(|el| Action::Select { el }),
        (el(), any::<i32>(), any::<i32>()).prop_map(|(el, dx, dy)| Action::ScrollEl { el, dx, dy }),
        (point(), button(), 1u8..=3).prop_map(|(at, button, count)| Action::Click {
            at,
            button,
            count
        }),
        point().prop_map(|at| Action::Move { at }),
        (point(), point(), button()).prop_map(|(from, to, button)| Action::Drag {
            from,
            to,
            button
        }),
        (prop::option::of(point()), any::<i32>(), any::<i32>())
            .prop_map(|(at, dx, dy)| Action::Scroll { at, dx, dy }),
        text().prop_map(|text| Action::Type { text }),
        chord().prop_map(|chord| Action::Keys { chord }),
        key().prop_map(|key| Action::Hold { key }),
        key().prop_map(|key| Action::Release { key }),
        button().prop_map(|button| Action::HoldMouse { button }),
        button().prop_map(|button| Action::ReleaseMouse { button }),
        text().prop_map(|target| Action::Open { target }),
        text().prop_map(|window| Action::Switch { window }),
        (
            prop::collection::vec(point(), 2..=Action::MAX_STROKE),
            any::<bool>(),
            any::<bool>()
        )
            .prop_map(|(points, closed, straight)| Action::Draw {
                points,
                closed,
                straight
            }),
        wait,
        prop::option::of(rect()).prop_map(|region| Action::Look { region }),
        text().prop_map(|text| Action::Say { text }),
        text().prop_map(|question| Action::Ask { question }),
        text().prop_map(|text| Action::Note { text }),
        (target(), prop::option::of(text()))
            .prop_map(|(target, label)| Action::Point { target, label }),
        (target(), any::<u32>()).prop_map(|(target, radius)| Action::Circle { target, radius }),
        (point(), point()).prop_map(|(from, to)| Action::Arrow { from, to }),
        target().prop_map(|target| Action::Highlight { target }),
        Just(Action::Clear),
        text().prop_map(|summary| Action::Done { summary }),
        text().prop_map(|reason| Action::Fail { reason }),
    ];
    leaf
}

proptest! {
    #[test]
    fn every_action_round_trips(action in action()) {
        let line = serialize_line(&action);
        let parsed = parse_line(1, &line);
        prop_assert_eq!(parsed, Ok(Some(action)), "line: {}", line);
    }
}
