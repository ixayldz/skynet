//! Canonical line serializer for the action grammar (`docs/03-ACTION-IR.md` §3).
//!
//! For every action representable in the grammar, `parse_line(_, &serialize_line(&action))`
//! yields the same action back.

use std::fmt::Write as _;

use skynet_core::ir::{Action, MouseButton, Point, Target, WaitCond};

const DEFAULT_WAIT_TIMEOUT_MS: u32 = 3000;

/// Serializes one action into its canonical single line.
#[must_use]
pub fn serialize_line(action: &Action) -> String {
    let mut out = String::new();
    match action {
        Action::Invoke { el } => write_el(&mut out, "invoke", *el),
        Action::Set { el, text } => {
            let _ = write!(out, "set {el} ");
            push_string(&mut out, text);
        }
        Action::Focus { el } => write_el(&mut out, "focus", *el),
        Action::Toggle { el } => write_el(&mut out, "toggle", *el),
        Action::Expand { el } => write_el(&mut out, "expand", *el),
        Action::Collapse { el } => write_el(&mut out, "collapse", *el),
        Action::Select { el } => write_el(&mut out, "select", *el),
        Action::ScrollEl { el, dx, dy } => {
            let _ = write!(out, "scroll {el} {dx} {dy}");
        }
        Action::Click { at, button, count } => {
            let _ = write!(out, "click {} {}", at.x, at.y);
            if *button != MouseButton::Left {
                push_button(&mut out, *button);
            }
            if *count != 1 {
                let _ = write!(out, " x{count}");
            }
        }
        Action::Move { at } => {
            let _ = write!(out, "move {} {}", at.x, at.y);
        }
        Action::Drag { from, to, button } => {
            let _ = write!(out, "drag {} {} {} {}", from.x, from.y, to.x, to.y);
            if *button != MouseButton::Left {
                push_button(&mut out, *button);
            }
        }
        Action::Draw {
            points,
            closed,
            straight,
        } => {
            out.push_str("draw");
            for point in points {
                let _ = write!(out, " {} {}", point.x, point.y);
            }
            if *closed {
                out.push_str(" closed");
            }
            if *straight {
                out.push_str(" straight");
            }
        }
        Action::Switch { window } => {
            out.push_str("switch ");
            push_string(&mut out, window);
        }
        Action::Scroll { at, dx, dy } => {
            let _ = write!(out, "scroll {dx} {dy}");
            if let Some(at) = at {
                let _ = write!(out, " at {} {}", at.x, at.y);
            }
        }
        Action::Type { text } => {
            out.push_str("type ");
            push_string(&mut out, text);
        }
        Action::Keys { chord } => {
            out.push_str("keys ");
            for (index, key) in chord.iter().enumerate() {
                if index > 0 {
                    out.push('+');
                }
                let _ = write!(out, "{key}");
            }
        }
        Action::Hold { key } => {
            let _ = write!(out, "hold {key}");
        }
        Action::Release { key } => {
            let _ = write!(out, "release {key}");
        }
        Action::HoldMouse { button } => {
            out.push_str("hold mouse");
            if *button != MouseButton::Left {
                push_button(&mut out, *button);
            }
        }
        Action::ReleaseMouse { button } => {
            out.push_str("release mouse");
            if *button != MouseButton::Left {
                push_button(&mut out, *button);
            }
        }
        Action::Open { target } => {
            out.push_str("open ");
            push_string(&mut out, target);
        }
        Action::Mcp { server, tool, args } => {
            // Arguments are one JSON object on one line.
            let args = args.replace(['\n', '\r'], " ");
            let _ = write!(out, "mcp {server}.{tool} {}", args.trim());
        }
        Action::Wait { cond, timeout_ms } => serialize_wait(&mut out, cond, *timeout_ms),
        Action::Look { region } => match region {
            Some(rect) => {
                let _ = write!(out, "look {} {} {} {}", rect.x, rect.y, rect.w, rect.h);
            }
            None => out.push_str("look"),
        },
        Action::Say { text } => {
            out.push_str("say ");
            push_string(&mut out, text);
        }
        Action::Ask { question } => {
            out.push_str("ask ");
            push_string(&mut out, question);
        }
        Action::Note { text } => {
            out.push_str("note ");
            push_string(&mut out, text);
        }
        Action::Point { target, label } => {
            out.push_str("point ");
            push_target(&mut out, *target);
            if let Some(label) = label {
                out.push(' ');
                push_string(&mut out, label);
            }
        }
        Action::Circle { target, radius } => {
            out.push_str("circle ");
            push_target(&mut out, *target);
            let _ = write!(out, " {radius}");
        }
        Action::Arrow { from, to } => {
            let _ = write!(out, "arrow {} {} {} {}", from.x, from.y, to.x, to.y);
        }
        Action::Highlight { target } => {
            out.push_str("highlight ");
            push_target(&mut out, *target);
        }
        Action::Clear => out.push_str("clear"),
        Action::Done { summary } => {
            out.push_str("done ");
            push_string(&mut out, summary);
        }
        Action::Fail { reason } => {
            out.push_str("fail ");
            push_string(&mut out, reason);
        }
    }
    out
}

fn write_el(out: &mut String, keyword: &str, el: skynet_core::ir::ElRef) {
    let _ = write!(out, "{keyword} {el}");
}

fn push_button(out: &mut String, button: MouseButton) {
    out.push(' ');
    out.push_str(match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    });
}

fn push_point(out: &mut String, point: Point) {
    let _ = write!(out, "{} {}", point.x, point.y);
}

fn push_target(out: &mut String, target: Target) {
    match target {
        Target::El(el) => {
            let _ = write!(out, "{el}");
        }
        Target::At(point) => push_point(out, point),
        Target::Rect(rect) => {
            let _ = write!(out, "rect {} {} {} {}", rect.x, rect.y, rect.w, rect.h);
        }
    }
}

fn serialize_wait(out: &mut String, cond: &WaitCond, timeout_ms: u32) {
    match cond {
        WaitCond::Settle => {
            out.push_str("wait settle");
            push_timeout(out, timeout_ms, DEFAULT_WAIT_TIMEOUT_MS);
        }
        WaitCond::Ms(duration) => {
            let _ = write!(out, "wait ms {duration}");
            push_timeout(out, timeout_ms, *duration);
        }
        WaitCond::Gone(el) => {
            let _ = write!(out, "wait gone {el}");
            push_timeout(out, timeout_ms, DEFAULT_WAIT_TIMEOUT_MS);
        }
        WaitCond::Exists(text) => {
            out.push_str("wait exists ");
            push_string(out, text);
            push_timeout(out, timeout_ms, DEFAULT_WAIT_TIMEOUT_MS);
        }
        WaitCond::Title(text) => {
            out.push_str("wait title ");
            push_string(out, text);
            push_timeout(out, timeout_ms, DEFAULT_WAIT_TIMEOUT_MS);
        }
    }
}

fn push_timeout(out: &mut String, timeout_ms: u32, default_ms: u32) {
    if timeout_ms != default_ms {
        let _ = write!(out, " {timeout_ms}");
    }
}

/// Writes a double-quoted string with `\"`, `\\`, `\n` and `\t` escapes.
fn push_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
}
