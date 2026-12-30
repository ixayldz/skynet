//! Grammar, noise stripping and chord parsing tests (`docs/03-ACTION-IR.md` §3).

use skynet_core::ir::{Action, ElRef, Key, MouseButton, Point, Rect, Target, WaitCond};
use skynet_ir::{ParseError, parse_line, serialize_line, strip_noise};

fn el(n: u32) -> ElRef {
    ElRef::new(n).unwrap()
}

fn parse(line: &str) -> Action {
    parse_line(1, line)
        .unwrap_or_else(|err| panic!("`{line}` failed to parse: {err}"))
        .unwrap_or_else(|| panic!("`{line}` was unexpectedly ignored"))
}

fn parse_err(line: &str) -> ParseError {
    let err = parse_line(7, line).expect_err(&format!("`{line}` should fail"));
    assert_eq!(err.line_no, 7);
    assert_eq!(err.line, line);
    err
}

#[test]
fn grammar_examples_from_the_spec_parse() {
    assert_eq!(parse("focus e4"), Action::Focus { el: el(4) });
    assert_eq!(
        parse("type \"Merhaba Ayşe,\\nYarın 17:00'de oradayım.\""),
        Action::Type {
            text: "Merhaba Ayşe,\nYarın 17:00'de oradayım.".to_owned()
        }
    );
    assert_eq!(
        parse("keys ctrl+s"),
        Action::Keys {
            chord: vec![Key::Ctrl, Key::Char('s')]
        }
    );
    assert_eq!(
        parse("wait title \"Kaydet\" 3000"),
        Action::Wait {
            cond: WaitCond::Title("Kaydet".to_owned()),
            timeout_ms: 3000
        }
    );
    assert_eq!(
        parse("set e21 \"not.txt\""),
        Action::Set {
            el: el(21),
            text: "not.txt".to_owned()
        }
    );
    assert_eq!(parse("invoke e25"), Action::Invoke { el: el(25) });
    assert_eq!(
        parse("done \"Saved the note as not.txt\""),
        Action::Done {
            summary: "Saved the note as not.txt".to_owned()
        }
    );
}

#[test]
fn blank_lines_comments_and_fences_are_ignored() {
    for line in [
        "",
        "   ",
        "# comment",
        "  # indented comment",
        "```",
        "```text",
        "```skynet",
        "- ",
    ] {
        assert!(strip_noise(line).is_none_or(|s| s.is_empty()), "{line:?}");
    }
    for line in ["", "   ", "# comment", "```", "```text"] {
        assert_eq!(parse_line(3, line), Ok(None), "{line:?}");
    }
}

#[test]
fn strips_model_noise_before_parsing() {
    let expected = Action::Click {
        at: Point::new(10, 20),
        button: MouseButton::Left,
        count: 1,
    };
    for line in [
        "click 10 20",
        "  click 10 20  ",
        "- click 10 20",
        "* click 10 20",
        "1. click 10 20",
        "12.  click 10 20",
        "`click 10 20`",
        "- `click 10 20`",
        "1. `click 10 20`",
        "click 10 20 # tap the button",
        "click 10 20\t# trailing comment",
        "-\tclick 10 20",
    ] {
        assert_eq!(parse(line), expected, "{line:?}");
    }
}

#[test]
fn trailing_comment_is_not_stripped_inside_a_string() {
    assert_eq!(
        parse("say \"keep # this\" # drop this"),
        Action::Say {
            text: "keep # this".to_owned()
        }
    );
}

#[test]
fn element_actions_parse() {
    assert_eq!(parse("focus e1"), Action::Focus { el: el(1) });
    assert_eq!(parse("toggle e2"), Action::Toggle { el: el(2) });
    assert_eq!(parse("expand e3"), Action::Expand { el: el(3) });
    assert_eq!(parse("collapse e4"), Action::Collapse { el: el(4) });
    assert_eq!(parse("select e5"), Action::Select { el: el(5) });
    assert_eq!(
        parse("set e6 \"hello\""),
        Action::Set {
            el: el(6),
            text: "hello".to_owned()
        }
    );
    assert_eq!(
        parse("scroll e7 0 -3"),
        Action::ScrollEl {
            el: el(7),
            dx: 0,
            dy: -3
        }
    );
}

#[test]
fn scroll_directions_parse() {
    for (line, same_as) in [
        ("scroll e7 down 3", "scroll e7 0 -3"),
        ("scroll e7 up", "scroll e7 0 5"),
        ("scroll down 12", "scroll 0 -12"),
        ("scroll right 2 at 30 40", "scroll 2 0 at 30 40"),
        ("scroll left at 30 40", "scroll -5 0 at 30 40"),
    ] {
        assert_eq!(parse(line), parse(same_as), "{line}");
    }
    assert!(parse_line(1, "scroll e7 down -3").is_err());
    assert!(parse_line(1, "scroll sideways 3").is_err());
}

#[test]
fn wheel_scroll_forms_parse() {
    assert_eq!(
        parse("scroll 0 -3"),
        Action::Scroll {
            at: None,
            dx: 0,
            dy: -3
        }
    );
    assert_eq!(
        parse("scroll 1 2 at 30 40"),
        Action::Scroll {
            at: Some(Point::new(30, 40)),
            dx: 1,
            dy: 2
        }
    );
    assert_eq!(
        parse("scroll -2 0 at -5 -6"),
        Action::Scroll {
            at: Some(Point::new(-5, -6)),
            dx: -2,
            dy: 0
        }
    );
}

#[test]
fn click_forms_parse() {
    assert_eq!(
        parse("click 10 20"),
        Action::Click {
            at: Point::new(10, 20),
            button: MouseButton::Left,
            count: 1
        }
    );
    assert_eq!(
        parse("click 10 20 right"),
        Action::Click {
            at: Point::new(10, 20),
            button: MouseButton::Right,
            count: 1
        }
    );
    assert_eq!(
        parse("click 10 20 middle x2"),
        Action::Click {
            at: Point::new(10, 20),
            button: MouseButton::Middle,
            count: 2
        }
    );
    assert_eq!(
        parse("click 10 20 x3"),
        Action::Click {
            at: Point::new(10, 20),
            button: MouseButton::Left,
            count: 3
        }
    );
    assert_eq!(
        parse("click 10 20 right x 2"),
        Action::Click {
            at: Point::new(10, 20),
            button: MouseButton::Right,
            count: 2
        }
    );
}

#[test]
fn strokes_and_window_switches_parse() {
    assert_eq!(
        parse("draw 10 20 30 40 50 20 closed"),
        Action::Draw {
            points: vec![Point::new(10, 20), Point::new(30, 40), Point::new(50, 20)],
            closed: true,
            straight: false
        }
    );
    for bad in [
        "draw 1 2",
        "draw 1 2 3",
        "draw 1 2 3 4 round",
        &format!("draw{}", " 1 2".repeat(Action::MAX_STROKE + 1)),
    ] {
        assert!(skynet_ir::parse_line(1, bad).is_err(), "{bad}");
    }
    assert_eq!(
        parse("switch \"Not Defteri\""),
        Action::Switch {
            window: "Not Defteri".to_owned()
        }
    );
}

#[test]
fn mouse_and_keyboard_actions_parse() {
    assert_eq!(
        parse("move 30 40"),
        Action::Move {
            at: Point::new(30, 40)
        }
    );
    assert_eq!(
        parse("drag 1 2 3 4"),
        Action::Drag {
            from: Point::new(1, 2),
            to: Point::new(3, 4),
            button: MouseButton::Left
        }
    );
    assert_eq!(
        parse("drag 1 2 3 4 right"),
        Action::Drag {
            from: Point::new(1, 2),
            to: Point::new(3, 4),
            button: MouseButton::Right
        }
    );
    assert_eq!(
        parse("keys enter"),
        Action::Keys {
            chord: vec![Key::Enter]
        }
    );
    assert_eq!(parse("hold ctrl"), Action::Hold { key: Key::Ctrl });
    assert_eq!(parse("release f5"), Action::Release { key: Key::F5 });
    assert_eq!(
        parse("hold a"),
        Action::Hold {
            key: Key::Char('a')
        }
    );
    assert_eq!(
        parse("hold mouse"),
        Action::HoldMouse {
            button: MouseButton::Left
        }
    );
    assert_eq!(
        parse("release mouse right"),
        Action::ReleaseMouse {
            button: MouseButton::Right
        }
    );
    assert_eq!(
        parse("open \"https://example.com\""),
        Action::Open {
            target: "https://example.com".to_owned()
        }
    );
}

#[test]
fn wait_forms_and_defaults_parse() {
    assert_eq!(
        parse("wait settle"),
        Action::Wait {
            cond: WaitCond::Settle,
            timeout_ms: 3000
        }
    );
    assert_eq!(
        parse("wait settle 5000"),
        Action::Wait {
            cond: WaitCond::Settle,
            timeout_ms: 5000
        }
    );
    assert_eq!(
        parse("wait ms 250"),
        Action::Wait {
            cond: WaitCond::Ms(250),
            timeout_ms: 250
        }
    );
    assert_eq!(
        parse("wait ms 250 4000"),
        Action::Wait {
            cond: WaitCond::Ms(250),
            timeout_ms: 4000
        }
    );
    assert_eq!(
        parse("wait gone e9"),
        Action::Wait {
            cond: WaitCond::Gone(el(9)),
            timeout_ms: 3000
        }
    );
    assert_eq!(
        parse("wait gone e9 1200"),
        Action::Wait {
            cond: WaitCond::Gone(el(9)),
            timeout_ms: 1200
        }
    );
    assert_eq!(
        parse("wait exists \"Saved\""),
        Action::Wait {
            cond: WaitCond::Exists("Saved".to_owned()),
            timeout_ms: 3000
        }
    );
    assert_eq!(
        parse("wait title \"x\" 0"),
        Action::Wait {
            cond: WaitCond::Title("x".to_owned()),
            timeout_ms: 0
        }
    );
}

#[test]
fn perception_and_guide_actions_parse() {
    assert_eq!(parse("look"), Action::Look { region: None });
    assert_eq!(
        parse("look 1 2 30 40"),
        Action::Look {
            region: Some(Rect::new(1, 2, 30, 40))
        }
    );
    assert_eq!(
        parse("say \"hi there\""),
        Action::Say {
            text: "hi there".to_owned()
        }
    );
    assert_eq!(
        parse("ask \"which one?\""),
        Action::Ask {
            question: "which one?".to_owned()
        }
    );
    assert_eq!(
        parse("note \"remember this\""),
        Action::Note {
            text: "remember this".to_owned()
        }
    );
    assert_eq!(
        parse("fail \"not found\""),
        Action::Fail {
            reason: "not found".to_owned()
        }
    );
    assert_eq!(
        parse("point e4"),
        Action::Point {
            target: Target::El(el(4)),
            label: None
        }
    );
    assert_eq!(
        parse("point 10 20 \"here\""),
        Action::Point {
            target: Target::At(Point::new(10, 20)),
            label: Some("here".to_owned())
        }
    );
    assert_eq!(
        parse("point rect 1 2 3 4 \"box\""),
        Action::Point {
            target: Target::Rect(Rect::new(1, 2, 3, 4)),
            label: Some("box".to_owned())
        }
    );
    assert_eq!(
        parse("circle e2 24"),
        Action::Circle {
            target: Target::El(el(2)),
            radius: 24
        }
    );
    assert_eq!(
        parse("arrow 0 0 10 20"),
        Action::Arrow {
            from: Point::new(0, 0),
            to: Point::new(10, 20)
        }
    );
    assert_eq!(
        parse("highlight rect -1 -2 3 4"),
        Action::Highlight {
            target: Target::Rect(Rect::new(-1, -2, 3, 4))
        }
    );
    assert_eq!(parse("clear"), Action::Clear);
}

#[test]
fn string_escapes_parse() {
    assert_eq!(
        parse(r#"say "a\"b\\c\nd\te""#),
        Action::Say {
            text: "a\"b\\c\nd\te".to_owned()
        }
    );
    assert_eq!(
        parse("type \"ğüşiöç İ 😀\""),
        Action::Type {
            text: "ğüşiöç İ 😀".to_owned()
        }
    );
    assert_eq!(
        parse("say \"\""),
        Action::Say {
            text: String::new()
        }
    );
}

#[test]
fn chords_parse_with_plus_keys() {
    let chord = |text: &str| match parse(&format!("keys {text}")) {
        Action::Keys { chord } => chord,
        other => panic!("unexpected action {other:?}"),
    };
    assert_eq!(
        chord("ctrl+shift+t"),
        vec![Key::Ctrl, Key::Shift, Key::Char('t')]
    );
    assert_eq!(chord("alt+f4"), vec![Key::Alt, Key::F4]);
    assert_eq!(chord("f24"), vec![Key::F24]);
    assert_eq!(chord("+"), vec![Key::Char('+')]);
    assert_eq!(chord("ctrl++"), vec![Key::Ctrl, Key::Char('+')]);
    assert_eq!(chord("+++"), vec![Key::Char('+'), Key::Char('+')]);
    assert_eq!(
        chord("ctrl+++a"),
        vec![Key::Ctrl, Key::Char('+'), Key::Char('a')]
    );
    assert_eq!(
        chord("ctrl+a++"),
        vec![Key::Ctrl, Key::Char('a'), Key::Char('+')]
    );
    // `#` and `"` are grammar delimiters, so their keys use the word aliases.
    assert_eq!(chord("hash+quote"), vec![Key::Char('#'), Key::Char('"')]);
    assert_eq!(
        chord("ctrl+hash+shift+quote"),
        vec![Key::Ctrl, Key::Char('#'), Key::Shift, Key::Char('"')]
    );
    assert_eq!(
        parse("hold hash"),
        Action::Hold {
            key: Key::Char('#')
        }
    );
    assert_eq!(
        parse("release quote"),
        Action::Release {
            key: Key::Char('"')
        }
    );
}

#[test]
fn malformed_lines_report_helpful_reasons() {
    let cases = [
        ("clik 10 10", "unknown action `clik`"),
        ("INVOKE e1", "unknown action `INVOKE`"),
        ("invoke", "expected an element reference"),
        ("invoke e0", "invalid element reference `e0`"),
        ("invoke efoo", "invalid element reference `efoo`"),
        ("set e1 notquoted", "expected the new text"),
        ("set e1 \"unterminated", "unterminated string"),
        (r#"say "bad \x escape""#, "unknown escape"),
        ("click 1", "expected click y coordinate"),
        ("click 1 2 left x0", "click count must be 1..=3"),
        ("click 1 2 x4", "click count must be 1..=3"),
        ("click 1 2 side", "unknown mouse button `side`"),
        ("click 1 2 3", "expected a mouse button or click count"),
        ("move a b", "invalid move x coordinate"),
        ("scroll e1 1", "expected scroll dy"),
        ("scroll 1 2 at 3", "expected scroll y coordinate"),
        ("scroll 1 2 3", "expected `at`"),
        ("keys", "expected a key chord"),
        ("keys ctrl+", "trailing `+`"),
        ("keys nope", "unknown key `nope`"),
        ("keys ab", "unknown key `ab`"),
        ("hold", "expected a key or `mouse`"),
        ("hold nosuchkey", "unknown key"),
        ("release mouse sideways", "unknown mouse button"),
        ("wait", "expected a wait condition"),
        ("wait forever", "unknown wait condition `forever`"),
        ("wait exists", "expected the text to wait for"),
        ("wait settle 50000", "wait timeout must be at most 30000 ms"),
        ("wait ms 40000", "wait timeout must be at most 30000 ms"),
        ("circle e1 -3", "invalid circle radius"),
        ("circle e1", "expected circle radius"),
        ("point nowhere", "invalid target `nowhere`"),
        ("point rect 1 2 3", "expected rect height"),
        ("point e1 5", "expected the optional label"),
        ("look 1 2 3", "expected region height"),
        ("clear now", "unexpected trailing input `now`"),
        ("invoke e1 e2", "unexpected trailing input `e2`"),
        ("\"invoke e1\"", "expected an action keyword"),
        (r#"say "unterminated\"#, "unterminated string"),
    ];
    for (line, needle) in cases {
        let err = parse_err(line);
        assert!(
            err.reason.contains(needle),
            "line {line:?}: reason {:?} lacks {needle:?}",
            err.reason
        );
    }
}

#[test]
fn error_display_includes_line_number_and_line() {
    let err = parse_err("clik 10 10");
    assert_eq!(
        err.to_string(),
        "line 7 \"clik 10 10\": unknown action `clik`"
    );
}

#[test]
fn serialized_line_is_canonical() {
    let cases = [
        (Action::Focus { el: el(4) }, "focus e4"),
        (Action::Invoke { el: el(25) }, "invoke e25"),
        (
            Action::ScrollEl {
                el: el(7),
                dx: 0,
                dy: -3,
            },
            "scroll e7 0 -3",
        ),
        (
            Action::Scroll {
                at: None,
                dx: 0,
                dy: -3,
            },
            "scroll 0 -3",
        ),
        (
            Action::Scroll {
                at: Some(Point::new(5, 6)),
                dx: 0,
                dy: -3,
            },
            "scroll 0 -3 at 5 6",
        ),
        (
            Action::Click {
                at: Point::new(1, 2),
                button: MouseButton::Left,
                count: 1,
            },
            "click 1 2",
        ),
        (
            Action::Click {
                at: Point::new(1, 2),
                button: MouseButton::Right,
                count: 1,
            },
            "click 1 2 right",
        ),
        (
            Action::Click {
                at: Point::new(1, 2),
                button: MouseButton::Left,
                count: 2,
            },
            "click 1 2 x2",
        ),
        (
            Action::Click {
                at: Point::new(1, 2),
                button: MouseButton::Middle,
                count: 3,
            },
            "click 1 2 middle x3",
        ),
        (
            Action::Drag {
                from: Point::new(1, 2),
                to: Point::new(3, 4),
                button: MouseButton::Left,
            },
            "drag 1 2 3 4",
        ),
        (
            Action::Drag {
                from: Point::new(1, 2),
                to: Point::new(3, 4),
                button: MouseButton::Right,
            },
            "drag 1 2 3 4 right",
        ),
        (
            Action::HoldMouse {
                button: MouseButton::Left,
            },
            "hold mouse",
        ),
        (
            Action::ReleaseMouse {
                button: MouseButton::Middle,
            },
            "release mouse middle",
        ),
        (
            Action::Keys {
                chord: vec![Key::Ctrl, Key::Shift, Key::Char('t')],
            },
            "keys ctrl+shift+t",
        ),
        (
            Action::Keys {
                chord: vec![Key::Ctrl, Key::Char('+')],
            },
            "keys ctrl++",
        ),
        (
            Action::Keys {
                chord: vec![Key::Char('+')],
            },
            "keys +",
        ),
        (
            Action::Keys {
                chord: vec![Key::Char('#'), Key::Char('"')],
            },
            "keys hash+quote",
        ),
        (
            Action::Wait {
                cond: WaitCond::Settle,
                timeout_ms: 3000,
            },
            "wait settle",
        ),
        (
            Action::Wait {
                cond: WaitCond::Settle,
                timeout_ms: 500,
            },
            "wait settle 500",
        ),
        (
            Action::Wait {
                cond: WaitCond::Ms(250),
                timeout_ms: 250,
            },
            "wait ms 250",
        ),
        (
            Action::Wait {
                cond: WaitCond::Ms(250),
                timeout_ms: 4000,
            },
            "wait ms 250 4000",
        ),
        (
            Action::Wait {
                cond: WaitCond::Title("Kaydet".to_owned()),
                timeout_ms: 3000,
            },
            "wait title \"Kaydet\"",
        ),
        (
            Action::Wait {
                cond: WaitCond::Exists("x".to_owned()),
                timeout_ms: 1200,
            },
            "wait exists \"x\" 1200",
        ),
        (Action::Look { region: None }, "look"),
        (
            Action::Look {
                region: Some(Rect::new(1, 2, 3, 4)),
            },
            "look 1 2 3 4",
        ),
        (
            Action::Point {
                target: Target::El(el(4)),
                label: Some("label".to_owned()),
            },
            "point e4 \"label\"",
        ),
        (
            Action::Point {
                target: Target::At(Point::new(1, 2)),
                label: None,
            },
            "point 1 2",
        ),
        (
            Action::Circle {
                target: Target::Rect(Rect::new(1, 2, 3, 4)),
                radius: 12,
            },
            "circle rect 1 2 3 4 12",
        ),
        (
            Action::Highlight {
                target: Target::El(el(2)),
            },
            "highlight e2",
        ),
        (
            Action::Arrow {
                from: Point::new(1, 2),
                to: Point::new(3, 4),
            },
            "arrow 1 2 3 4",
        ),
        (Action::Clear, "clear"),
        (
            Action::Say {
                text: "a\"b\\c\nd\te".to_owned(),
            },
            r#"say "a\"b\\c\nd\te""#,
        ),
        (
            Action::Type {
                text: "ğ 😀".to_owned(),
            },
            "type \"ğ 😀\"",
        ),
        (
            Action::Done {
                summary: "ok".to_owned(),
            },
            "done \"ok\"",
        ),
        (
            Action::Fail {
                reason: "no".to_owned(),
            },
            "fail \"no\"",
        ),
        (
            Action::Open {
                target: "notepad".to_owned(),
            },
            "open \"notepad\"",
        ),
        (
            Action::Ask {
                question: "q?".to_owned(),
            },
            "ask \"q?\"",
        ),
        (
            Action::Note {
                text: "n".to_owned(),
            },
            "note \"n\"",
        ),
        (Action::Hold { key: Key::Ctrl }, "hold ctrl"),
        (
            Action::Release {
                key: Key::Char('+'),
            },
            "release +",
        ),
    ];
    for (action, line) in cases {
        assert_eq!(serialize_line(&action), line, "{action:?}");
        assert_eq!(parse(line), action, "{line}");
    }
}

#[test]
fn mcp_lines_keep_raw_json_arguments() {
    assert_eq!(
        parse(r#"mcp files.read_file {"path": "C:\\notes #1.txt"}"#),
        Action::Mcp {
            server: "files".to_owned(),
            tool: "read_file".to_owned(),
            args: r#"{"path": "C:\\notes #1.txt"}"#.to_owned(),
        }
    );
    assert_eq!(
        parse("- mcp calendar.list_events"),
        Action::Mcp {
            server: "calendar".to_owned(),
            tool: "list_events".to_owned(),
            args: "{}".to_owned(),
        }
    );
    let action = parse(r#"mcp git.status {"repo": "D:/skynet"}"#);
    assert_eq!(parse(&serialize_line(&action)), action);
    for bad in [
        "mcp",
        "mcp files",
        "mcp .read {}",
        "mcp files.read [1]",
        "mcp fi les.read {}",
        "mcp files.read \"x\"",
    ] {
        parse_err(bad);
    }
    parse_err("mcpx e1");
}

#[test]
fn plain_windows_paths_need_no_escaping() {
    for (written, meant) in [
        (r"D:\jarvis\target\new", r"D:\jarvis\target\new"),
        (r"D:\temp", r"D:\temp"),
        (r"D:\", r"D:\"),
        (r"D:\\temp\\new", r"D:\temp\new"),
        (
            r"%USERPROFILE%\Desktop\a.txt",
            r"%USERPROFILE%\Desktop\a.txt",
        ),
    ] {
        assert_eq!(
            parse(&format!("open \"{written}\"")),
            Action::Open {
                target: meant.to_owned()
            }
        );
    }
    assert_eq!(
        parse(r#"set e4 "%USERPROFILE%\Desktop\a.txt""#),
        Action::Set {
            el: el(4),
            text: r"%USERPROFILE%\Desktop\a.txt".to_owned()
        }
    );
    // A valid escape in `set` and any escape in `type` keep their meaning.
    assert_eq!(
        parse(r#"set e4 "D:\nsecond line""#),
        Action::Set {
            el: el(4),
            text: "D:\nsecond line".to_owned()
        }
    );
    parse_err(r#"type "D:\jarvis""#);
}
