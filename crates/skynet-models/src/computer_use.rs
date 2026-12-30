//! Native computer-use tools translated to the Action IR (FR-33, `docs/04-MODEL-ADAPTERS.md`
//! §4.2). Anthropic's `computer_toolset_20260801` members (`left_click`, `type`, `key`, …)
//! become ordinary IR lines, so they pass the same parser, safety gate and executor as
//! everything else. Coordinates are in the pixel space of the screenshot we sent, which is
//! the observation frame, so they map 1:1 to IR frame pixels.

use serde_json::Value;
use skynet_core::ir::{Action, Key, MouseButton, Point, WaitCond};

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
/// inputs Skynet cannot express, such as a click without coordinates.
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
                        .then(|| skynet_core::ir::Rect::new(n[0], n[1], n[2] - n[0], n[3] - n[1]))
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
            "computer tool `{other}` is not supported by Skynet"
        )),
    }
}

/// IR lines for one call; an untranslatable call becomes a line that fails to parse with
/// the reason, so the planner reports it back to the model like any other bad line.
#[must_use]
pub fn translate_lines(member: &str, input: &Value) -> Vec<String> {
    match translate(member, input) {
        Ok(actions) => actions.iter().map(skynet_ir::serialize_line).collect(),
        Err(reason) => vec![format!("computer.{member} ({reason})")],
    }
}

/// `OpenAI`'s GA computer tool (`tools: [{"type": "computer"}]`, Responses API).
pub const OPENAI_COMPUTER_TOOL: &str = "computer";

/// A key list (`["CTRL", "S"]`, `["Enter"]`) as IR keys.
fn key_list(value: &Value) -> Option<Vec<Key>> {
    let keys: Option<Vec<Key>> = value.as_array()?.iter().map(|k| key(k.as_str()?)).collect();
    keys.filter(|keys| !keys.is_empty())
}

fn xy(input: &Value, fx: &str, fy: &str) -> Option<Point> {
    let x = i32::try_from(input[fx].as_i64()?).ok()?;
    let y = i32::try_from(input[fy].as_i64()?).ok()?;
    Some(Point::new(x, y))
}

/// Pixel scroll distance to wheel notches (about 100 px per notch, at least one).
fn notches(pixels: i64) -> i32 {
    if pixels == 0 {
        return 0;
    }
    let n = (pixels.abs() + 50) / 100;
    let n = i32::try_from(n.clamp(1, 50)).unwrap_or(1);
    if pixels < 0 { -n } else { n }
}

/// Translates one action of an `OpenAI` `computer_call` (`actions[]` entry) into IR actions.
/// Coordinates are screenshot (frame) pixels; `scroll_y` > 0 scrolls down.
///
/// # Errors
/// A message for actions Skynet cannot express (fed back as a parse error).
pub fn translate_openai(action: &Value) -> Result<Vec<Action>, String> {
    let kind = action["type"].as_str().unwrap_or_default();
    let held = match action.get("keys").filter(|k| !k.is_null()) {
        Some(keys) if kind != "keypress" => {
            key_list(keys).ok_or_else(|| format!("unknown held keys {keys}"))?
        }
        _ => Vec::new(),
    };
    let at = || xy(action, "x", "y").ok_or_else(|| format!("`{kind}` needs x and y"));
    let inner = match kind {
        "screenshot" => vec![Action::Look { region: None }],
        "click" => {
            let button = match action["button"].as_str().unwrap_or("left") {
                "left" => MouseButton::Left,
                "right" => MouseButton::Right,
                "wheel" | "middle" => MouseButton::Middle,
                other => return Err(format!("mouse button `{other}` is not supported")),
            };
            vec![Action::Click {
                at: at()?,
                button,
                count: 1,
            }]
        }
        "double_click" => vec![Action::Click {
            at: at()?,
            button: MouseButton::Left,
            count: 2,
        }],
        "move" => vec![Action::Move { at: at()? }],
        "drag" => {
            let path: Vec<Point> = action["path"]
                .as_array()
                .map(|p| p.iter().filter_map(|pt| xy(pt, "x", "y")).collect())
                .unwrap_or_default();
            let (Some(from), Some(to)) = (path.first(), path.last()) else {
                return Err("`drag` needs a path of at least two points".to_owned());
            };
            if path.len() < 2 {
                return Err("`drag` needs a path of at least two points".to_owned());
            }
            if path.len() == 2 {
                vec![Action::Drag {
                    from: *from,
                    to: *to,
                    button: MouseButton::Left,
                }]
            } else {
                vec![Action::Draw {
                    points: thin(&path),
                    closed: false,
                    straight: true,
                }]
            }
        }
        "scroll" => {
            let dx = notches(action["scroll_x"].as_i64().unwrap_or(0));
            // IR: +dy is up; OpenAI's scroll_y > 0 scrolls down.
            let dy = -notches(action["scroll_y"].as_i64().unwrap_or(0));
            vec![Action::Scroll {
                at: xy(action, "x", "y"),
                dx,
                dy,
            }]
        }
        "type" => vec![Action::Type {
            text: action["text"]
                .as_str()
                .ok_or("`type` needs `text`")?
                .to_owned(),
        }],
        "keypress" => vec![Action::Keys {
            chord: key_list(&action["keys"]).ok_or("`keypress` needs known `keys`")?,
        }],
        "wait" => vec![wait(1000)],
        other => {
            return Err(format!(
                "computer action `{other}` is not supported by Skynet"
            ));
        }
    };
    Ok(with_modifiers(&held, inner))
}

/// IR lines for an `OpenAI` `computer_call` item (all of its `actions`, in order).
#[must_use]
pub fn translate_openai_lines(item: &Value) -> Vec<String> {
    let actions = item["actions"]
        .as_array()
        .cloned()
        .or_else(|| item.get("action").map(|a| vec![a.clone()]))
        .unwrap_or_default();
    let mut lines = Vec::new();
    for action in &actions {
        match translate_openai(action) {
            Ok(done) => lines.extend(done.iter().map(skynet_ir::serialize_line)),
            Err(reason) => {
                let kind = action["type"].as_str().unwrap_or("action");
                lines.push(format!("computer.{kind} ({reason})"));
                break;
            }
        }
    }
    lines
}

/// Gemini's computer-use tool for the desktop (`tools: [{"computerUse": {...}}]`).
pub const GEMINI_ENVIRONMENT: &str = "ENVIRONMENT_DESKTOP";

/// Translates one Gemini computer-use function call. Coordinates are normalized to
/// 0–999 and scaled to the `frame` (width, height) the model saw. A `safety_decision` of
/// `require_confirmation` becomes an `ask`, so the person decides first.
///
/// # Errors
/// A message for calls Skynet cannot express (fed back as a parse error).
pub fn translate_gemini(
    name: &str,
    args: &Value,
    frame: (u32, u32),
) -> Result<Vec<Action>, String> {
    if args
        .pointer("/safety_decision/decision")
        .and_then(Value::as_str)
        == Some("require_confirmation")
    {
        let why = args
            .pointer("/safety_decision/explanation")
            .and_then(Value::as_str)
            .unwrap_or("the model wants a confirmation");
        return Ok(vec![Action::Ask {
            question: format!("The model wants to `{name}`: {why}. Should I go ahead?"),
        }]);
    }
    let (w, h) = (i64::from(frame.0.max(1)), i64::from(frame.1.max(1)));
    let scale = |fx: &str, fy: &str| -> Result<Point, String> {
        let x = args[fx]
            .as_i64()
            .ok_or_else(|| format!("`{name}` needs `{fx}`"))?;
        let y = args[fy]
            .as_i64()
            .ok_or_else(|| format!("`{name}` needs `{fy}`"))?;
        let px = i32::try_from(x.clamp(0, 999) * w / 1000).unwrap_or(0);
        let py = i32::try_from(y.clamp(0, 999) * h / 1000).unwrap_or(0);
        Ok(Point::new(px, py))
    };
    let click = |button: MouseButton, count: u8| -> Result<Vec<Action>, String> {
        Ok(vec![Action::Click {
            at: scale("x", "y")?,
            button,
            count,
        }])
    };
    match name {
        "click" | "click_at" => click(MouseButton::Left, 1),
        "double_click" => click(MouseButton::Left, 2),
        "triple_click" => click(MouseButton::Left, 3),
        "middle_click" => click(MouseButton::Middle, 1),
        "right_click" => click(MouseButton::Right, 1),
        "move" | "hover_at" => Ok(vec![Action::Move {
            at: scale("x", "y")?,
        }]),
        "mouse_down" => Ok(vec![
            Action::Move {
                at: scale("x", "y")?,
            },
            Action::HoldMouse {
                button: MouseButton::Left,
            },
        ]),
        "mouse_up" => Ok(vec![
            Action::Move {
                at: scale("x", "y")?,
            },
            Action::ReleaseMouse {
                button: MouseButton::Left,
            },
        ]),
        "drag_and_drop" => Ok(vec![Action::Drag {
            from: scale("start_x", "start_y")?,
            to: scale("end_x", "end_y")?,
            button: MouseButton::Left,
        }]),
        "type" | "type_text_at" => {
            let mut out = Vec::new();
            if args.get("x").is_some() && args.get("y").is_some() {
                out.push(Action::Click {
                    at: scale("x", "y")?,
                    button: MouseButton::Left,
                    count: 1,
                });
            }
            out.push(Action::Type {
                text: args["text"]
                    .as_str()
                    .ok_or("`type` needs `text`")?
                    .to_owned(),
            });
            if args["press_enter"].as_bool() == Some(true) {
                out.push(Action::Keys {
                    chord: vec![key("enter").ok_or("enter key")?],
                });
            }
            Ok(out)
        }
        "press_key" => Ok(vec![Action::Keys {
            chord: chord(args["key"].as_str().ok_or("`press_key` needs `key`")?)
                .ok_or("unknown key")?,
        }]),
        "hotkey" | "key_combination" => {
            let keys = key_list(&args["keys"])
                .or_else(|| args["keys"].as_str().and_then(chord))
                .ok_or("`hotkey` needs known `keys`")?;
            Ok(vec![Action::Keys { chord: keys }])
        }
        "key_down" => Ok(vec![Action::Hold {
            key: key(args["key"].as_str().ok_or("`key_down` needs `key`")?).ok_or("unknown key")?,
        }]),
        "key_up" => Ok(vec![Action::Release {
            key: key(args["key"].as_str().ok_or("`key_up` needs `key`")?).ok_or("unknown key")?,
        }]),
        "scroll" | "scroll_at" => {
            let n = notches(args["magnitude_in_pixels"].as_i64().unwrap_or(300)).max(1);
            let (dx, dy) = match args["direction"].as_str() {
                Some("up") => (0, n),
                Some("down") => (0, -n),
                Some("left") => (-n, 0),
                Some("right") => (n, 0),
                _ => return Err("`scroll` needs `direction` up/down/left/right".to_owned()),
            };
            let at = scale("x", "y").ok();
            Ok(vec![Action::Scroll { at, dx, dy }])
        }
        "wait" | "wait_5_seconds" => {
            let seconds = if name == "wait_5_seconds" {
                serde_json::json!(5)
            } else {
                args["seconds"].clone()
            };
            Ok(vec![wait(ms(&seconds))])
        }
        "take_screenshot" => Ok(vec![Action::Look { region: None }]),
        "navigate" => Ok(vec![Action::Open {
            target: args["url"]
                .as_str()
                .ok_or("`navigate` needs `url`")?
                .to_owned(),
        }]),
        "go_back" => Ok(vec![Action::Keys {
            chord: chord("alt+left").ok_or("keys")?,
        }]),
        "go_forward" => Ok(vec![Action::Keys {
            chord: chord("alt+right").ok_or("keys")?,
        }]),
        other => Err(format!(
            "computer action `{other}` is not supported by Skynet"
        )),
    }
}

/// IR lines for one Gemini computer-use call.
#[must_use]
pub fn translate_gemini_lines(name: &str, args: &Value, frame: (u32, u32)) -> Vec<String> {
    match translate_gemini(name, args, frame) {
        Ok(actions) => actions.iter().map(skynet_ir::serialize_line).collect(),
        Err(reason) => vec![format!("computer.{name} ({reason})")],
    }
}

/// At most [`Action::MAX_STROKE`] points of a path, evenly picked, with both ends.
fn thin(path: &[Point]) -> Vec<Point> {
    let last = path.len().saturating_sub(1);
    let kept = path.len().min(Action::MAX_STROKE);
    (0..kept)
        .map(|i| path[i * last / kept.saturating_sub(1).max(1)])
        .collect()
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
            skynet_ir::parse_line(1, &no_point[0]).is_err(),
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
                    matches!(skynet_ir::parse_line(1, &line), Ok(Some(_))),
                    "{member} → {line}"
                );
            }
        }
    }

    #[test]
    fn openai_batched_actions_become_lines_in_order() {
        let item = json!({"type": "computer_call", "call_id": "c", "actions": [
            {"type": "click", "button": "left", "x": 405, "y": 157},
            {"type": "type", "text": "penguin"},
            {"type": "keypress", "keys": ["CTRL", "S"]},
            {"type": "scroll", "x": 10, "y": 20, "scroll_x": 0, "scroll_y": 300},
            {"type": "click", "button": "left", "x": 1, "y": 2, "keys": ["SHIFT"]},
            {"type": "screenshot"}
        ]});
        assert_eq!(
            translate_openai_lines(&item),
            [
                "click 405 157",
                "type \"penguin\"",
                "keys ctrl+s",
                "scroll 0 -3 at 10 20",
                "hold shift",
                "click 1 2",
                "release shift",
                "look"
            ]
        );
        let bad = translate_openai_lines(&json!({"actions": [{"type": "teleport"}]}));
        assert!(bad[0].starts_with("computer.teleport"), "{bad:?}");
        assert!(skynet_ir::parse_line(1, &bad[0]).is_err());
    }

    #[test]
    fn gemini_normalized_coordinates_scale_to_the_frame() {
        let frame = (1280, 720);
        assert_eq!(
            translate_gemini_lines("click", &json!({"x": 500, "y": 500, "intent": "x"}), frame),
            ["click 640 360"]
        );
        assert_eq!(
            translate_gemini_lines("type", &json!({"text": "kedi", "press_enter": true}), frame),
            ["type \"kedi\"", "keys enter"]
        );
        assert_eq!(
            translate_gemini_lines(
                "scroll",
                &json!({"x": 0, "y": 999, "direction": "down"}),
                frame
            ),
            ["scroll 0 -3 at 0 719"]
        );
        assert_eq!(
            translate_gemini_lines("hotkey", &json!({"keys": ["control", "c"]}), frame),
            ["keys ctrl+c"]
        );
        let confirm = translate_gemini_lines(
            "click",
            &json!({"x": 1, "y": 1, "safety_decision": {"decision": "require_confirmation", "explanation": "Pays"}}),
            frame,
        );
        assert!(
            confirm[0].starts_with("ask ") && confirm[0].contains("Pays"),
            "{confirm:?}"
        );
        for line in translate_gemini_lines(
            "drag_and_drop",
            &json!({"start_x": 0, "start_y": 0, "end_x": 999, "end_y": 999}),
            frame,
        ) {
            assert!(skynet_ir::parse_line(1, &line).is_ok(), "{line}");
        }
    }

    #[test]
    fn a_long_drag_path_keeps_its_shape() {
        let path: Vec<_> = (0..200).map(|i| Point::new(i, i * 2)).collect();
        let kept = thin(&path);
        assert_eq!(kept.len(), Action::MAX_STROKE);
        assert_eq!((kept[0], kept[63]), (path[0], path[199]));
        assert_eq!(thin(&path[..3]), path[..3]);
    }
}
