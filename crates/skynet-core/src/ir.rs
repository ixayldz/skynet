//! Action IR and element identifiers: the only language between brains and the executor.
//!
//! See `docs/03-ACTION-IR.md` §1–2. The line grammar lives in `skynet-ir`.

use std::fmt;
use std::str::FromStr;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Element reference such as `e12` (an `e` followed by a positive integer).
///
/// Valid only for the observation (`obs_id`) it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ElRef(u32);

impl ElRef {
    /// Creates an element reference from a positive number.
    #[must_use]
    pub fn new(n: u32) -> Option<Self> {
        (n >= 1).then_some(Self(n))
    }

    /// Returns the numeric part of the reference.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for ElRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}", self.0)
    }
}

impl FromStr for ElRef {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || CoreError::InvalidElRef(s.to_owned());
        let digits = s.strip_prefix('e').ok_or_else(invalid)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let n: u32 = digits.parse().map_err(|_| invalid())?;
        Self::new(n).ok_or_else(invalid)
    }
}

impl From<ElRef> for String {
    fn from(el: ElRef) -> Self {
        el.to_string()
    }
}

impl TryFrom<String> for ElRef {
    type Error = CoreError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// Monotonically increasing observation id per session.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ObsId(pub u64);

impl fmt::Display for ObsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A point in **frame pixels** of the frame attached to an observation (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Point {
    /// Horizontal offset in frame pixels.
    pub x: i32,
    /// Vertical offset in frame pixels.
    pub y: i32,
}

impl Point {
    /// Creates a point.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A rectangle in frame pixels (`x`, `y` top-left, width `w`, height `h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width (non-negative).
    pub w: i32,
    /// Height (non-negative).
    pub h: i32,
}

impl Rect {
    /// Creates a rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// The center point of the rectangle.
    #[must_use]
    pub const fn center(&self) -> Point {
        Point {
            x: self.x + self.w / 2,
            y: self.y + self.h / 2,
        }
    }

    /// Whether `p` lies inside the rectangle (right and bottom edges exclusive).
    #[must_use]
    pub const fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.w && p.y < self.y + self.h
    }
}

/// A point, element or rectangle addressed by guide-mode ink and labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    /// An element reference (`eN`).
    El(ElRef),
    /// A frame-pixel point.
    At(Point),
    /// A frame-pixel rectangle.
    Rect(Rect),
}

/// Mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// Primary button.
    #[default]
    Left,
    /// Secondary button.
    Right,
    /// Middle button.
    Middle,
}

/// Condition for the `wait` action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum WaitCond {
    /// The screen/UI stops changing (settle detector).
    Settle,
    /// A plain delay of the given milliseconds (discouraged).
    Ms(u32),
    /// The element disappears.
    Gone(ElRef),
    /// An element whose name contains this text appears (case-insensitive).
    Exists(String),
    /// The foreground window title contains this text.
    Title(String),
}

/// Keyboard key names, function keys and single printable characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Key {
    /// Control modifier.
    Ctrl,
    /// Shift modifier.
    Shift,
    /// Alt modifier.
    Alt,
    /// Windows key.
    Win,
    /// Enter / Return.
    Enter,
    /// Escape.
    Esc,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Space bar.
    Space,
    /// Insert.
    Insert,
    /// Function key F1.
    F1,
    /// Function key F2.
    F2,
    /// Function key F3.
    F3,
    /// Function key F4.
    F4,
    /// Function key F5.
    F5,
    /// Function key F6.
    F6,
    /// Function key F7.
    F7,
    /// Function key F8.
    F8,
    /// Function key F9.
    F9,
    /// Function key F10.
    F10,
    /// Function key F11.
    F11,
    /// Function key F12.
    F12,
    /// Function key F13.
    F13,
    /// Function key F14.
    F14,
    /// Function key F15.
    F15,
    /// Function key F16.
    F16,
    /// Function key F17.
    F17,
    /// Function key F18.
    F18,
    /// Function key F19.
    F19,
    /// Function key F20.
    F20,
    /// Function key F21.
    F21,
    /// Function key F22.
    F22,
    /// Function key F23.
    F23,
    /// Function key F24.
    F24,
    /// A single printable character.
    Char(char),
}

const FUNCTION_KEYS: [Key; 24] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
    Key::F13,
    Key::F14,
    Key::F15,
    Key::F16,
    Key::F17,
    Key::F18,
    Key::F19,
    Key::F20,
    Key::F21,
    Key::F22,
    Key::F23,
    Key::F24,
];

impl Key {
    /// Returns the function key `F1`..=`F24` for `n` in `1..=24`.
    #[must_use]
    pub fn function(n: u8) -> Option<Self> {
        if (1..=24).contains(&n) {
            FUNCTION_KEYS.get(usize::from(n - 1)).copied()
        } else {
            None
        }
    }

    fn function_number(self) -> Option<u8> {
        FUNCTION_KEYS
            .iter()
            .position(|k| *k == self)
            .and_then(|i| u8::try_from(i + 1).ok())
    }

    /// Whether this key is a modifier (`ctrl`, `shift`, `alt`, `win`).
    #[must_use]
    pub const fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Shift | Self::Alt | Self::Win)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(n) = self.function_number() {
            return write!(f, "f{n}");
        }
        match self {
            Self::Ctrl => f.write_str("ctrl"),
            Self::Shift => f.write_str("shift"),
            Self::Alt => f.write_str("alt"),
            Self::Win => f.write_str("win"),
            Self::Enter => f.write_str("enter"),
            Self::Esc => f.write_str("esc"),
            Self::Tab => f.write_str("tab"),
            Self::Backspace => f.write_str("backspace"),
            Self::Delete => f.write_str("delete"),
            Self::Home => f.write_str("home"),
            Self::End => f.write_str("end"),
            Self::PageUp => f.write_str("pageup"),
            Self::PageDown => f.write_str("pagedown"),
            Self::Up => f.write_str("up"),
            Self::Down => f.write_str("down"),
            Self::Left => f.write_str("left"),
            Self::Right => f.write_str("right"),
            Self::Space => f.write_str("space"),
            Self::Insert => f.write_str("insert"),
            Self::Char('#') => f.write_str("hash"),
            Self::Char('"') => f.write_str("quote"),
            Self::Char(c) => write!(f, "{c}"),
            _ => unreachable!("function keys are handled above"), // invariant: only F1..=F24 remain
        }
    }
}

impl FromStr for Key {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_ascii_lowercase();
        if let Some(key) = named_key(&lower) {
            return Ok(key);
        }
        if let Some(rest) = lower.strip_prefix('f') {
            let valid_digits =
                !rest.is_empty() && rest.len() <= 2 && rest.bytes().all(|b| b.is_ascii_digit());
            if valid_digits && !rest.starts_with('0') {
                if let Ok(n) = rest.parse::<u8>() {
                    if let Some(key) = Self::function(n) {
                        return Ok(key);
                    }
                }
            }
        }
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if !c.is_whitespace() && !c.is_control() => Ok(Self::Char(c)),
            _ => Err(CoreError::InvalidKey(s.to_owned())),
        }
    }
}

fn named_key(lower: &str) -> Option<Key> {
    Some(match lower {
        "ctrl" => Key::Ctrl,
        "shift" => Key::Shift,
        "alt" => Key::Alt,
        "win" => Key::Win,
        "enter" => Key::Enter,
        "esc" => Key::Esc,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "space" => Key::Space,
        "insert" => Key::Insert,
        // `#` starts a comment and `"` starts a string in the line grammar, so
        // those two single-character keys use word aliases that also serialize.
        "hash" => Key::Char('#'),
        "quote" => Key::Char('"'),
        _ => return None,
    })
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.to_string()
    }
}

impl TryFrom<String> for Key {
    type Error = CoreError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// A single action in the Skynet Action IR (`docs/03-ACTION-IR.md` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Action {
    /// Invoke an element (`InvokePattern` / default action).
    Invoke {
        /// Target element.
        el: ElRef,
    },
    /// Replace an element's value (`ValuePattern.SetValue`).
    Set {
        /// Target element.
        el: ElRef,
        /// New text.
        text: String,
    },
    /// Move keyboard focus to an element.
    Focus {
        /// Target element.
        el: ElRef,
    },
    /// Toggle an element (check box, switch).
    Toggle {
        /// Target element.
        el: ElRef,
    },
    /// Expand a collapsible element.
    Expand {
        /// Target element.
        el: ElRef,
    },
    /// Collapse an expanded element.
    Collapse {
        /// Target element.
        el: ElRef,
    },
    /// Select an item (`SelectionItemPattern.Select`).
    Select {
        /// Target element.
        el: ElRef,
    },
    /// Scroll an element (`ScrollPattern`); units are small increments.
    ScrollEl {
        /// Target element.
        el: ElRef,
        /// Horizontal amount.
        dx: i32,
        /// Vertical amount.
        dy: i32,
    },
    /// Click at a frame-pixel point (`count` 1..=3).
    Click {
        /// Frame-pixel position.
        at: Point,
        /// Button to click.
        button: MouseButton,
        /// Number of clicks.
        count: u8,
    },
    /// Move the pointer to a frame-pixel point.
    Move {
        /// Frame-pixel position.
        at: Point,
    },
    /// Drag from one frame-pixel point to another.
    Drag {
        /// Start point.
        from: Point,
        /// End point.
        to: Point,
        /// Button held during the drag.
        button: MouseButton,
    },
    /// Draw one stroke through frame-pixel points with the left button held
    /// (2..=[`Action::MAX_STROKE`] points).
    Draw {
        /// Points the stroke passes through, in order.
        points: Vec<Point>,
        /// The stroke returns to its first point (a circle, a closed shape).
        closed: bool,
        /// Straight lines with corners instead of a smooth curve.
        straight: bool,
    },
    /// Mouse-wheel scroll, at a point or at the current pointer.
    Scroll {
        /// Optional frame-pixel position; `None` = current pointer.
        at: Option<Point>,
        /// Horizontal notches.
        dx: i32,
        /// Vertical notches.
        dy: i32,
    },
    /// Type Unicode text into the focused element.
    Type {
        /// Text to type.
        text: String,
    },
    /// Press a key chord, e.g. `[Ctrl, T]`.
    Keys {
        /// Keys pressed in order, modifiers first.
        chord: Vec<Key>,
    },
    /// Hold a key down.
    Hold {
        /// Key to hold.
        key: Key,
    },
    /// Release a previously held key.
    Release {
        /// Key to release.
        key: Key,
    },
    /// Hold a mouse button down.
    HoldMouse {
        /// Button to hold.
        button: MouseButton,
    },
    /// Release a previously held mouse button.
    ReleaseMouse {
        /// Button to release.
        button: MouseButton,
    },
    /// Open an app name, path, folder or URL.
    Open {
        /// What to open.
        target: String,
    },
    /// Continue in a window that is already open. The user is asked before it is read.
    Switch {
        /// Its app name or words of its title.
        window: String,
    },
    /// Call a tool of a configured MCP server instead of using the GUI (FR-64).
    Mcp {
        /// Server name from `[mcp.servers.<name>]`.
        server: String,
        /// Tool name.
        tool: String,
        /// Arguments as JSON object text (`{}` when none).
        args: String,
    },
    /// Wait for a condition, at most `timeout_ms` (max 30 000).
    Wait {
        /// Condition to wait for.
        cond: WaitCond,
        /// Timeout in milliseconds.
        timeout_ms: u32,
    },
    /// Ask for an image of the screen (or a region) next turn.
    Look {
        /// Optional region of interest in frame pixels.
        region: Option<Rect>,
    },
    /// Speak/show a reply to the user.
    Say {
        /// Text to say.
        text: String,
    },
    /// Pause and wait for the user's answer.
    Ask {
        /// Question for the user.
        question: String,
    },
    /// Planner memory; not shown to the user.
    Note {
        /// Note text.
        text: String,
    },
    /// Guide-mode ink: point at a target.
    Point {
        /// Where to point.
        target: Target,
        /// Optional label.
        label: Option<String>,
    },
    /// Guide-mode ink: circle a target.
    Circle {
        /// What to circle.
        target: Target,
        /// Radius in frame pixels.
        radius: u32,
    },
    /// Guide-mode ink: arrow between two points.
    Arrow {
        /// Start point.
        from: Point,
        /// End point.
        to: Point,
    },
    /// Guide-mode ink: highlight a target.
    Highlight {
        /// What to highlight.
        target: Target,
    },
    /// Guide-mode ink: remove all drawings.
    Clear,
    /// The task is complete.
    Done {
        /// One-sentence summary in the user's language.
        summary: String,
    },
    /// The task cannot be done.
    Fail {
        /// Why it failed.
        reason: String,
    },
}

impl Action {
    /// Most points of one `draw` stroke.
    pub const MAX_STROKE: usize = 64;

    /// The `snake_case` operation name (matches the serde `op` tag and policy `ops` lists).
    #[must_use]
    pub const fn op(&self) -> &'static str {
        match self {
            Self::Invoke { .. } => "invoke",
            Self::Set { .. } => "set",
            Self::Focus { .. } => "focus",
            Self::Toggle { .. } => "toggle",
            Self::Expand { .. } => "expand",
            Self::Collapse { .. } => "collapse",
            Self::Select { .. } => "select",
            Self::ScrollEl { .. } => "scroll_el",
            Self::Click { .. } => "click",
            Self::Move { .. } => "move",
            Self::Drag { .. } => "drag",
            Self::Draw { .. } => "draw",
            Self::Scroll { .. } => "scroll",
            Self::Type { .. } => "type",
            Self::Keys { .. } => "keys",
            Self::Hold { .. } => "hold",
            Self::Release { .. } => "release",
            Self::HoldMouse { .. } => "hold_mouse",
            Self::ReleaseMouse { .. } => "release_mouse",
            Self::Open { .. } => "open",
            Self::Switch { .. } => "switch",
            Self::Mcp { .. } => "mcp",
            Self::Wait { .. } => "wait",
            Self::Look { .. } => "look",
            Self::Say { .. } => "say",
            Self::Ask { .. } => "ask",
            Self::Note { .. } => "note",
            Self::Point { .. } => "point",
            Self::Circle { .. } => "circle",
            Self::Arrow { .. } => "arrow",
            Self::Highlight { .. } => "highlight",
            Self::Clear => "clear",
            Self::Done { .. } => "done",
            Self::Fail { .. } => "fail",
        }
    }
}

/// Result of executing one action (`docs/ROADMAP.md` T1.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum ActionOutcome {
    /// The action was executed.
    Ok,
    /// The element changed or disappeared before the action ran; re-observe.
    Stale,
    /// The action is not allowed in this mode/state for the given reason.
    Refused(String),
    /// Executing the action failed with the given message.
    Error(String),
    /// Dry-run: nothing touched the OS.
    Simulated,
}

/// Where an action came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionSource {
    /// Tier 0 reflex grammar.
    Reflex,
    /// Replayed recipe.
    Recipe {
        /// Recipe id.
        id: String,
    },
    /// A planner model wrote the action.
    Planner {
        /// Provider string of the model, e.g. `fake:script.txt`.
        model: String,
    },
    /// An MCP client requested it.
    Mcp {
        /// Client name.
        client: String,
    },
    /// The user entered it directly.
    User,
}

/// An action plus the metadata it travels with.
///
/// Equality ignores `received_at` (a local monotonic timestamp that is not serialized).
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct ActionEnvelope {
    /// The action itself.
    pub action: Action,
    /// Observation the action refers to.
    pub obs_id: ObsId,
    /// Who produced the action.
    pub source: ActionSource,
    /// Position in the streamed reply.
    pub line_no: u32,
    /// When the action was received (local monotonic metadata, not serialized).
    #[serde(skip, default = "Instant::now")]
    pub received_at: Instant,
}

impl PartialEq for ActionEnvelope {
    fn eq(&self, other: &Self) -> bool {
        self.action == other.action
            && self.obs_id == other.obs_id
            && self.source == other.source
            && self.line_no == other.line_no
    }
}

impl ActionEnvelope {
    /// Creates an envelope stamped with the current time.
    #[must_use]
    pub fn new(action: Action, obs_id: ObsId, source: ActionSource, line_no: u32) -> Self {
        Self {
            action,
            obs_id,
            source,
            line_no,
            received_at: Instant::now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_ref_parses_and_prints() {
        let el: ElRef = "e12".parse().unwrap();
        assert_eq!(el.get(), 12);
        assert_eq!(el.to_string(), "e12");
        for bad in ["", "e", "e0", "e01x", "x1", "E1", "e99999999999999"] {
            assert!(bad.parse::<ElRef>().is_err(), "{bad:?} should be rejected");
        }
        assert_eq!(ElRef::new(0), None);
    }

    #[test]
    fn keys_parse_and_print() {
        let cases = [
            ("ctrl", Key::Ctrl),
            ("PageUp", Key::PageUp),
            ("f5", Key::F5),
            ("F24", Key::F24),
            ("a", Key::Char('a')),
            ("=", Key::Char('=')),
            ("ğ", Key::Char('ğ')),
            ("hash", Key::Char('#')),
            ("quote", Key::Char('"')),
            ("HASH", Key::Char('#')),
        ];
        for (text, key) in cases {
            assert_eq!(text.parse::<Key>().unwrap(), key);
            if !matches!(text, "PageUp" | "F24" | "HASH") {
                assert_eq!(key.to_string(), text.to_ascii_lowercase());
            }
        }
        assert_eq!(Key::PageUp.to_string(), "pageup");
        assert_eq!(Key::F24.to_string(), "f24");
        assert_eq!(Key::Char('#').to_string(), "hash");
        assert_eq!(Key::Char('"').to_string(), "quote");
        for bad in ["", "f0", "f25", "f01", "ab", " ", "control"] {
            assert!(bad.parse::<Key>().is_err(), "{bad:?} should be rejected");
        }
        assert_eq!(Key::function(0), None);
        assert_eq!(Key::function(25), None);
        assert!(Key::Ctrl.is_modifier());
        assert!(!Key::Char('a').is_modifier());
    }

    #[test]
    fn rect_helpers() {
        let r = Rect::new(10, 20, 100, 40);
        assert_eq!(r.center(), Point::new(60, 40));
        assert!(r.contains(Point::new(10, 20)));
        assert!(!r.contains(Point::new(110, 20)));
        assert!(!r.contains(Point::new(10, 60)));
    }
}
