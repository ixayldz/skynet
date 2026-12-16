//! Native computer-use tools translated to the Action IR (FR-33, `docs/04-MODEL-ADAPTERS.md`
//! §4.2). Anthropic's `computer_toolset_20260801` members (`left_click`, `type`, `key`, …)
//! become ordinary IR lines, so they pass the same parser, safety gate and executor as
//! everything else. Coordinates are in the pixel space of the screenshot we sent, which is
//! the observation frame, so they map 1:1 to IR frame pixels.

use jarvis_core::ir::{Action, Key, MouseButton, Point, WaitCond};
use serde_json::Value;

/// The toolset entry for the `tools` array.
pub const ANTHROPIC_COMPUTER_TOOLSET: &str = "computer_toolset_20260801";
/// `toolset_name` on the model's computer calls.
pub const COMPUTER_TOOLSET_NAME: &str = "computer";
/// Longest wait the IR allows.
const MAX_WAIT_MS: u32 = 30_000;

fn point(value: &Value) -> Option<Point> {
    let array = value.as_array()?;
    let x = i32::try_from(array.first()?.as_i64()?).ok()?;
    let y = i32::try_from(array.get(1)?.as_i64()?).ok()?;
    Some(Point::new(x, y))
}

/// One xdotool-style key name (`Return`, `ctrl`, `Page_Up`, `a`, `F5`) as an IR key.
fn key(name: &str) -> Option<Key> {
    let lower = name.trim().to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "return" | "enter" | "kp_enter" => "enter",
        "escape" | "esc" => "esc",
        "backspace" | "back_space" => "backspace",
        "delete" | "del" => "delete",
        "page_up" | "pageup" | "prior" => "pageup",
        "page_down" | "pagedown" | "next" => "pagedown",
        "control" | "ctrl" | "control_l" | "control_r" => "ctrl",
        "shift" | "shift_l" | "shift_r" => "shift",
        "alt" | "alt_l" | "alt_r" | "option" => "alt",
        "super" | "super_l" | "super_r" | "win" | "meta" | "cmd" | "command" => "win",
        "space" | " " => "space",
        "insert" | "ins" => "insert",
        other => other,
    };
    Key::try_from(canonical.to_owned()).ok()
}

/// A `+`-joined combination ("ctrl+shift+t", "alt+Tab") as IR keys, modifiers first.
fn chord(text: &str) -> Option<Vec<Key>> {
    let keys: Option<Vec<Key>> = text.split('+').map(key).collect();
    keys.filter(|keys| !keys.is_empty())
}

/// Modifiers held around a click or scroll (`text` on those members).
fn modifiers(input: &Value) -> Result<Vec<Key>, String> {
    match input["text"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        None => Ok(Vec::new()),
        Some(text) => chord(text).ok_or_else(|| format!("unknown modifier keys `{text}`")),
    }
}

/// Wraps `inner` in `hold`/`release` for each modifier.
fn with_modifiers(mods: &[Key], inner: Vec<Action>) -> Vec<Action> {
    let mut out: Vec<Action> = mods.iter().map(|k| Action::Hold { key: *k }).collect();
    out.extend(inner);
    out.extend(mods.iter().rev().map(|k| Action::Release { key: *k }));
    out
}

fn ms(seconds: &Value) -> u32 {
    let seconds = seconds.as_f64().unwrap_or(1.0).clamp(0.0, 300.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ms = (seconds * 1000.0).round() as u32;
    ms.min(MAX_WAIT_MS)
}

fn wait(ms: u32) -> Action {
    Action::Wait {
        cond: WaitCond::Ms(ms),
        timeout_ms: ms,
    }
}

fn required_point(input: &Value, field: &str, member: &str) -> Result<Point, String> {
    point(&input[field]).ok_or_else(|| format!("`{member}` needs `{field}` [x, y]"))
}

/// Translates one computer-toolset call into IR actions.
///
/// # Errors
/// Returns a message (fed back to the model as a parse error) for unknown members or
/// inputs Jarvis cannot express, such as a click without coordinates.
pub fn translate(member: &str, input: &Value) -> Result<Vec<Action>, String> {
    let click = |button: MouseButton, count: u8| -> Result<Vec<Action>, String> {
        let at = required_point(input, "coordinate", member)?;
        Ok(with_modifiers(
            &modifiers(input)?,
            vec![Action::Click { at, button, count }],
        ))
    };
    match member {
        "screenshot" | "cursor_position" => Ok(vec![Action::Look { region: None }]),
        "zoom" => {
            let region = input["region"]
                .as_array()
                .and_then(|r| {
                    let n: Vec<i32> = r
                        .iter()
                        .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                        .collect();
                    (n.len() == 4 && n[2] > n[0] && n[3] > n[1])
                        .then(|| jarvis_core::ir::Rect::new(n[0], n[1], n[2] - n[0], n[3] - n[1]))
                })
                .ok_or("`zoom` needs `region` [x0, y0, x1, y1]")?;
            Ok(vec![Action::Look {
                region: Some(region),
            }])
        }
        "left_click" => click(MouseButton::Left, 1),
        "right_click" => click(MouseButton::Right, 1),
        "middle_click" => click(MouseButton::Middle, 1),
        "double_click" => click(MouseButton::Left, 2),
        "triple_click" => click(MouseButton::Left, 3),
        "left_click_drag" => {
            let from = required_point(input, "start_coordinate", member)?;
            let to = required_point(input, "coordinate", member)?;
            Ok(with_modifiers(
                &modifiers(input)?,
                vec![Action::Drag {
                    from,
                    to,
                    button: MouseButton::Left,
                }],
            ))
        }
        "mouse_move" => Ok(vec![Action::Move {
            at: required_point(input, "coordinate", member)?,
        }]),
        "left_mouse_down" => Ok(vec![Action::HoldMouse {
            button: MouseButton::Left,
        }]),
        "left_mouse_up" => Ok(vec![Action::ReleaseMouse {
            button: MouseButton::Left,
        }]),
        "scroll" => {
            let amount = input["scroll_amount"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(3)
                .clamp(1, 50);
            // IR: +dy is up, +dx is right.
            let (dx, dy) = match input["scroll_direction"].as_str() {
                Some("up") => (0, amount),
                Some("down") => (0, -amount),
                Some("left") => (-amount, 0),
                Some("right") => (amount, 0),
                _ => return Err("`scroll` needs `scroll_direction` up/down/left/right".to_owned()),
            };
            let at = point(&input["coordinate"]);
            Ok(with_modifiers(
                &modifiers(input)?,
                vec![Action::Scroll { at, dx, dy }],
            ))
        }
        "type" => {
            let text = input["text"].as_str().ok_or("`type` needs `text`")?;
            Ok(vec![Action::Type {
                text: text.to_owned(),
            }])
        }
        "key" => {
            let text = input["text"].as_str().ok_or("`key` needs `text`")?;
            let keys = chord(text).ok_or_else(|| format!("unknown key `{text}`"))?;
            let repeat = input["repeat"]
                .as_u64()
                .map_or(1, |n| usize::try_from(n.clamp(1, 100)).unwrap_or(1));
            Ok(std::iter::repeat_n(Action::Keys { chord: keys }, repeat).collect())
        }
        "hold_key" => {
            let text = input["text"].as_str().ok_or("`hold_key` needs `text`")?;
            let keys = chord(text).ok_or_else(|| format!("unknown key `{text}`"))?;
            let mut out: Vec<Action> = keys.iter().map(|k| Action::Hold { key: *k }).collect();
            out.push(wait(ms(&input["duration"])));
            out.extend(keys.iter().rev().map(|k| Action::Release { key: *k }));
            Ok(out)
        }
        "wait" => Ok(vec![wait(ms(&input["duration"]))]),
        other => Err(format!(
            "computer tool `{other}` is not supported by Jarvis"
        )),
    }
}

/// IR lines for one call; an untranslatable call becomes a line that fails to parse with
/// the reason, so the planner reports it back to the model like any other bad line.
#[must_use]
pub fn translate_lines(member: &str, input: &Value) -> Vec<String> {
    match translate(member, input) {
        Ok(actions) => actions.iter().map(jarvis_ir::serialize_line).collect(),
        Err(reason) => vec![format!("computer.{member} ({reason})")],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn lines(member: &str, input: &Value) -> Vec<String> {
        translate_lines(member, input)
    }

    #[test]
    fn clicks_with_buttons_counts_and_modifiers() {
        assert_eq!(
            lines("left_click", &json!({"coordinate": [512, 742]})),
            ["click 512 742"]
        );
        assert_eq!(
            lines("right_click", &json!({"coordinate": [5, 6]})),
            ["click 5 6 right"]
        );
        assert_eq!(
            lines("double_click", &json!({"coordinate": [5, 6]})),
            ["click 5 6 x2"]
        );
        assert_eq!(
            lines("triple_click", &json!({"coordinate": [5, 6]})),
            ["click 5 6 x3"]
        );
        assert_eq!(
            lines(
                "left_click",
                &json!({"coordinate": [5, 6], "text": "ctrl+shift"})
            ),
            [
                "hold ctrl",
                "hold shift",
                "click 5 6",
                "release shift",
                "release ctrl"
            ]
        );
        let no_point = lines("left_click", &json!({}));
        assert_eq!(no_point.len(), 1);
        assert!(
            no_point[0].starts_with("computer.left_click (`left_click` needs"),
            "{no_point:?}"
        );
        assert!(
            jarvis_ir::parse_line(1, &no_point[0]).is_err(),
            "becomes a parse error"
        );
    }

    #[test]
    fn keys_use_ir_names_and_repeat() {
        assert_eq!(lines("key", &json!({"text": "Return"})), ["keys enter"]);
        assert_eq!(lines("key", &json!({"text": "ctrl+s"})), ["keys ctrl+s"]);
        assert_eq!(lines("key", &json!({"text": "alt+Tab"})), ["keys alt+tab"]);
        assert_eq!(
            lines("key", &json!({"text": "Tab", "repeat": 3})),
            ["keys tab", "keys tab", "keys tab"]
        );
        assert_eq!(lines("key", &json!({"text": "super+e"})), ["keys win+e"]);
        assert_eq!(
            lines("key", &json!({"text": "Page_Down"})),
            ["keys pagedown"]
        );
        assert!(lines("key", &json!({"text": "hyper+q"}))[0].starts_with("computer.key"));
        assert_eq!(
            lines("hold_key", &json!({"text": "shift", "duration": 0.5})),
            ["hold shift", "wait ms 500", "release shift"]
        );
    }

    #[test]
    fn scroll_drag_move_type_wait_and_look() {
        assert_eq!(
            lines(
                "scroll",
                &json!({"coordinate": [500, 400], "scroll_direction": "down", "scroll_amount": 3})
            ),
            ["scroll 0 -3 at 500 400"]
        );
        assert_eq!(
            lines(
                "scroll",
                &json!({"scroll_direction": "left", "scroll_amount": 2})
            ),
            ["scroll -2 0"]
        );
        assert_eq!(
            lines(
                "left_click_drag",
                &json!({"start_coordinate": [1, 2], "coordinate": [30, 40]})
            ),
            ["drag 1 2 30 40"]
        );
        assert_eq!(
            lines("mouse_move", &json!({"coordinate": [7, 8]})),
            ["move 7 8"]
        );
        assert_eq!(
            lines("type", &json!({"text": "Merhaba \"Dünya\""})),
            ["type \"Merhaba \\\"Dünya\\\"\""]
        );
        assert_eq!(
            lines("wait", &json!({"duration": 120})),
            ["wait ms 30000"],
            "capped by the IR"
        );
        assert_eq!(lines("screenshot", &json!({})), ["look"]);
        assert_eq!(
            lines("zoom", &json!({"region": [10, 20, 110, 70]})),
            ["look 10 20 100 50"]
        );
        assert_eq!(lines("left_mouse_down", &json!({})), ["hold mouse"]);
        assert_eq!(lines("left_mouse_up", &json!({})), ["release mouse"]);
        assert!(lines("teleport", &json!({}))[0].starts_with("computer.teleport"));
    }

    #[test]
    fn every_translated_line_parses() {
        let calls = [
            ("left_click", json!({"coordinate": [1, 2], "text": "alt"})),
            ("scroll", json!({"scroll_direction": "up"})),
            ("key", json!({"text": "ctrl+shift+Escape"})),
            ("hold_key", json!({"text": "ctrl", "duration": 1})),
            ("zoom", json!({"region": [0, 0, 5, 5]})),
            ("type", json!({"text": "a\nb"})),
        ];
        for (member, input) in calls {
            for line in lines(member, &input) {
                assert!(
                    matches!(jarvis_ir::parse_line(1, &line), Ok(Some(_))),
                    "{member} → {line}"
                );
            }
        }
    }
}
