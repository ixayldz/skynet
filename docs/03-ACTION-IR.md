# 03 — Action IR, Line Grammar, Observation Format

The Action IR is the **only** language between brains (models, reflexes, recipes, MCP) and the executor.
Types live in `skynet-core::ir`; parsing/serialization in `skynet-ir`.

## 1. Identifiers and coordinates

- `ElRef` — `e` + positive integer (`e12`). Valid only for the observation (`obs_id`) it came from.
  The runtime keeps a map `ElRef → ElementKey { runtime_id: Vec<i32>, path: String, bbox: Rect, name, control_type }`.
- `ObsId` — monotonically increasing `u64` per session.
- `Point { x: i32, y: i32 }` — **frame pixels** of the frame attached to the observation (top-left origin).
  The executor maps frame pixels → physical screen pixels → `SendInput` normalized coords (`05-WINDOWS-PLATFORM.md` §4).
  If the action has pixel coordinates but the observation had no frame, the action is rejected.
- `Rect { x, y, w, h }` — same space as `Point`.

## 2. Rust types

```rust
// skynet-core/src/ir.rs
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Action {
    // ---- element actions (preferred) ----
    Invoke   { el: ElRef },                           // InvokePattern / default action
    Set      { el: ElRef, text: String },             // ValuePattern.SetValue (replaces content)
    Focus    { el: ElRef },
    Toggle   { el: ElRef },
    Expand   { el: ElRef },
    Collapse { el: ElRef },
    Select   { el: ElRef },                           // SelectionItemPattern.Select
    ScrollEl { el: ElRef, dx: i32, dy: i32 },         // ScrollPattern; units = "lines"/small increments; +dy = up, +dx = right

    // ---- pixel / raw input actions (fallback) ----
    Click  { at: Point, button: MouseButton, count: u8 },   // count 1..=3
    Move   { at: Point },
    Drag   { from: Point, to: Point, button: MouseButton },
    Draw   { points: Vec<Point>, closed: bool, straight: bool }, // one left-button stroke, 2..=64 points; Drive only
    Scroll { at: Option<Point>, dx: i32, dy: i32 },          // wheel notches; +dy = up, +dx = right (same as ScrollEl)
    Type   { text: String },                                 // Unicode into focused element
    Keys   { chord: Vec<Key> },                              // e.g. [Ctrl, T]
    Hold   { key: Key },  Release { key: Key },
    HoldMouse { button: MouseButton }, ReleaseMouse { button: MouseButton },

    // ---- system ----
    Open  { target: String },                        // app name, path, folder, URL
    Switch { window: String },                       // go on in an open window, by app name or title words; 06-SAFETY §2
    Mcp   { server: String, tool: String, args: String },  // MCP tool call (T5.7); args = JSON object text
    Wait  { cond: WaitCond, timeout_ms: u32 },       // max 30_000

    // ---- perception / dialog ----
    Look  { region: Option<Rect> },                  // ask for an image next turn
    Say   { text: String },                          // speak/show to user
    Ask   { question: String },                      // pause, wait for user answer
    Note  { text: String },                          // planner memory, not shown

    // ---- guide-mode ink (never acts) ----
    Point     { target: Target, label: Option<String> },
    Circle    { target: Target, radius: u32 },
    Arrow     { from: Point, to: Point },
    Highlight { target: Target },
    Clear,

    // ---- control ----
    Done { summary: String },
    Fail { reason: String },
}

pub enum Target { El(ElRef), At(Point), Rect(Rect) }
pub enum MouseButton { Left, Right, Middle }
pub enum WaitCond {
    Settle,                     // screen/UI stops changing (settle detector)
    Ms(u32),                    // plain delay, discouraged
    Gone(ElRef),                // element disappears
    Exists(String),             // an element whose name contains this text appears (case-insensitive)
    Title(String),              // foreground window title contains text
}
pub enum Key { /* Ctrl, Shift, Alt, Win, Enter, Esc, Tab, Backspace, Delete, Home, End, PageUp, PageDown,
                  Up, Down, Left, Right, Space, Insert, F1..F24, Char(char) */ }
```

Every action also travels with metadata:
```rust
pub struct ActionEnvelope {
    pub action: Action,
    pub obs_id: ObsId,             // observation the action refers to
    pub source: ActionSource,      // Reflex | Recipe{id} | Planner{model} | Mcp{client} | User
    pub line_no: u32,              // position in the streamed reply
    pub received_at: Instant,
}
```

## 3. Line grammar (for models without reliable tool calls, and for logs/recipes)

One action per line. Blank lines ignored. Lines starting with `#` are comments (ignored).
Keywords are lowercase. Strings use double quotes with escapes `\"`, `\\`, `\n`, `\t`.
In `open`, a string that starts with `X:\` or `%NAME%\` and has only single backslashes is read as a plain Windows
path, because models often forget to escape it. `set` does the same when the string has an invalid escape.
Because `#` starts a comment and `"` starts a string, the `#` and `"` keys are written with the
word aliases `hash` and `quote` (both in `keys` chords and in `hold`/`release`), and serialize that way.

```ebnf
line      = action [ ws comment ] ;
action    = "invoke" ws el
          | "set" ws el ws string
          | "focus" ws el | "toggle" ws el | "expand" ws el | "collapse" ws el | "select" ws el
          | "scroll" ws el ws int ws int                   (* element scroll dx dy *)
          | "scroll" ws int ws int [ ws "at" ws int ws int ](* wheel at pointer or at x y *)
          | "scroll" [ ws el ] ws ("up"|"down"|"left"|"right") [ ws int ] [ ws "at" ws int ws int ]
                                                          (* wheel notches, default 5; prompts teach this form *)
          | "click" ws int ws int [ ws button ] [ ws "x" digit ]
          | "move" ws int ws int
          | "drag" ws int ws int ws int ws int [ ws button ]
          | "draw" ws int ws int ws int ws int { ws int ws int } { ws ( "closed" | "straight" ) }
          | "switch" ws string
          | "type" ws string
          | "keys" ws chord
          | "hold" ws key | "release" ws key
          | "hold" ws "mouse" [ ws button ] | "release" ws "mouse" [ ws button ]
          | "mcp" ws name "." name [ ws json_object ]      (* MCP tool call, T5.7; raw JSON, not tokenized *)
          | "open" ws string
          | "wait" ws ( "settle" | "ms" | "gone" ws el | "exists" ws string | "title" ws string ) [ ws int ]
          | "look" [ ws int ws int ws int ws int ]
          | "say" ws string | "ask" ws string | "note" ws string
          | "point" ws target [ ws string ]
          | "circle" ws target ws int
          | "arrow" ws int ws int ws int ws int
          | "highlight" ws target
          | "clear"
          | "done" ws string | "fail" ws string ;
el        = "e" digit { digit } ;
target    = el | int ws int | "rect" ws int ws int ws int ws int ;
button    = "left" | "right" | "middle" ;
chord     = key { "+" key } ;                (* ctrl+shift+t, enter, f5, alt+f4 *)
key       = "ctrl" | "shift" | "alt" | "win" | "enter" | "esc" | "tab" | "backspace" | "delete"
          | "home" | "end" | "pageup" | "pagedown" | "up" | "down" | "left" | "right" | "space"
          | "insert" | "f" digit [ digit ] | "hash" | "quote" | single printable char ;
```
`wait` defaults: `wait settle` → timeout 3000 ms; `wait ms N` → N is the duration; other conds → trailing int is timeout.

### Examples
```
focus e4
type "Merhaba Ayşe,\nYarın 17:00'de oradayım."
keys ctrl+s
wait title "Kaydet" 3000
set e21 "not.txt"
invoke e25
done "Saved the note as not.txt"
```

### Parser requirements (`skynet-ir`)
- `LineSplitter`: accepts streamed text chunks, yields complete lines (handles `\r\n`, chunk boundaries inside
  strings and inside multibyte UTF-8 characters).
- Strip common model noise before parsing: leading `- `, `* `, numbering `1. `, surrounding backticks, code fences
  (```` ``` ```` lines are ignored).
- Unknown or malformed line → `ParseError { line_no, line, reason }`. The planner gets the error back in the next
  observation; **the stream continues** (one bad line does not kill the turn), but after 3 parse errors in one turn
  the turn is stopped.
- Round-trip property: `parse(serialize(a)) == a` for every action (property test with `proptest`).
- `mcp <server>.<tool> [<json object>]` (T5.7, FR-64) calls a tool of a configured MCP server instead of the GUI.
  It is parsed before tokenizing: the rest of the line is kept as raw JSON text (only `{…}` is checked; `#` inside it
  is not a comment), names use `[A-Za-z0-9_-]` (tools also `.` and `/`), no arguments means `{}`. The planner only
  sees this line when servers are connected (the tool catalog is appended to the system prompt). It is an acting
  op: Guide denies it, Dry-run simulates it without calling the server, and the gate confirms it unless the tool is in
  the server's `allow` list (`docs/06-SAFETY.md` §1). The result comes back as a note marked as data.

## 4. JSON tool schema (for models with tool calling)

Expose **one** tool to keep prompts short and cache-friendly:

```json
{
  "name": "act",
  "description": "Run one or more UI actions in order. Prefer element actions (eN) over pixel actions.",
  "input_schema": {
    "type": "object",
    "properties": {
      "lines": {
        "type": "array",
        "items": { "type": "string" },
        "description": "Actions in Skynet line grammar, one per item, e.g. [\"focus e4\", \"type \\\"hi\\\"\"]"
      }
    },
    "required": ["lines"]
  }
}
```
Each item is parsed with the same line parser. Rationale: one grammar, one parser, tiny schema; tool-call JSON only
wraps it. When the model streams tool-call arguments (`input_json_delta` / `function_call_arguments.delta`), the
adapter uses an incremental JSON string extractor to emit each array item as soon as it is closed.

## 5. Observation format (what the model sees)

Text first, compact, stable ordering (so prompt caching and diffs work).

```
[obs 17 t=12.40s] mode=background target="Notepad" window="Untitled - Notepad" focus=e4
screen 1280x720 (frame attached)          # or: "no frame" — then pixel actions are invalid
e1 window "Untitled - Notepad"
 e2 menubar "Application"
  e3 menuitem "File" [expand]
  e5 menuitem "Edit" [expand]
 e4 document "Text editor" value="Hello" [set,focus] @ 0,60,1280,640
 e9 button "Close" [invoke] @ 1235,0,45,30
notes: last action "invoke e7" ok, settled in 120 ms
errors: line 3 "clik 10 10": unknown action "clik"
user: "kaydet ve kapat"
```

Rules:
- One element per line: `eN <control_type> "<name>" [value="…"] [patterns] [@ x,y,w,h]`.
- Indentation (1 space per depth) shows hierarchy. Max depth 12, max 400 elements (configurable). When truncated,
  write `… 37 more under e40` so the model can ask `look` or expand.
- Include only elements that are on screen (`IsOffscreen == false`), enabled or meaningful, and not purely
  decorative (skip unnamed `pane`/`group` with a single child — collapse them).
- `value` is truncated to 200 chars, newlines escaped. **Password fields: `value=<hidden>` always.**
- `[patterns]` = available actions: `invoke, set, toggle, expand, select, scroll, focus`.
- `@ x,y,w,h` bounding box in frame pixels; only when a frame is attached.
- Element numbers are assigned in tree order; numbers are reused across observations **only** when `RuntimeId`
  matches (stable refs make diffs and caching effective).
- Diff mode (Phase 4, T4.2): after the first screen of a task, a screen lists only `changes since the previous observation:` — `+ <full line>` added, `~ <full new line>` changed, `- eN` removed. A full list is sent instead for another window, a truncated tree, or when more than half of the lines change. The planner conversation is append-only (each turn keeps the screen it was sent with), so the model always has the base the diffs refer to and providers can cache every earlier turn.
- Set-of-Marks (Phase 4, T4.3): when a frame is attached it is a JPEG with a box and `eN` label drawn in frame pixels for every rendered element with bounds — the same pruning, depth and element cap as the text above, so image labels and text ids match. Images are sent only when `[perception] image_policy` allows it (`auto` follows `07-BRAIN.md` §4; `always` attaches on every planner observation; `never` sends no frames), and never to models with `vision = false`.
