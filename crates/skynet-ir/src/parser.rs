//! Line parser for the action grammar (`docs/03-ACTION-IR.md` §3).

use skynet_core::ir::{Action, ElRef, Key, MouseButton, Point, Rect, Target, WaitCond};

use crate::error::ParseError;

/// Timeout used when a `wait` line omits the trailing millisecond count.
/// Notches of `scroll down` without a number.
const DEFAULT_SCROLL_NOTCHES: i32 = 5;

const DEFAULT_WAIT_TIMEOUT_MS: u32 = 3000;
/// Maximum accepted `wait` timeout in milliseconds (`docs/03-ACTION-IR.md` §2).
const MAX_WAIT_TIMEOUT_MS: u32 = 30_000;

/// Strips model noise (bullets, numbering, surrounding backticks) from a line.
///
/// Returns `None` for lines the parser ignores: blank lines, `#` comments and
/// Markdown code fences. The grammar is case-sensitive: action keywords must
/// be lowercase.
#[must_use]
pub fn strip_noise(line: &str) -> Option<String> {
    let mut text = line.trim();
    if text.is_empty() || text.starts_with('#') || text.starts_with("```") {
        return None;
    }
    if text == "-" || text == "*" {
        return None;
    }
    loop {
        let rest = if let Some(rest) = strip_bullet(text) {
            rest
        } else if let Some(rest) = strip_numbering(text) {
            rest
        } else {
            break;
        };
        text = rest.trim_start();
    }
    // Surrounding backticks around a single action: `` `click 1 2` ``.
    if text.len() >= 2 && text.starts_with('`') && text.ends_with('`') {
        text = text[1..text.len() - 1].trim();
    }
    if text.is_empty() || text.starts_with('#') {
        return None;
    }
    Some(text.to_owned())
}

fn strip_bullet(text: &str) -> Option<&str> {
    let first = text.as_bytes().first().copied()?;
    if first != b'-' && first != b'*' {
        return None;
    }
    let second = text.as_bytes().get(1).copied()?;
    if second == b' ' || second == b'\t' {
        return Some(text[2..].trim_start());
    }
    None
}

fn strip_numbering(text: &str) -> Option<&str> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = text[digits..].strip_prefix('.')?;
    let rest = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?;
    Some(rest.trim_start())
}

/// Parses one line of the action grammar.
///
/// `line_no` is the 1-based line number used in [`ParseError`]s. Blank lines,
/// comments and code fences return `Ok(None)`; malformed lines return the
/// [`ParseError`] and must not stop the rest of the stream from being parsed.
///
/// # Errors
/// Returns [`ParseError`] when the line is not a valid action.
pub fn parse_line(line_no: u32, line: &str) -> Result<Option<Action>, ParseError> {
    let error = |reason: String| ParseError {
        line_no,
        line: line.to_owned(),
        reason,
    };
    let Some(normalized) = strip_noise(line) else {
        return Ok(None);
    };
    // `mcp server.tool {json}`: the arguments are raw JSON, so it skips the tokenizer.
    if let Some(rest) = normalized
        .strip_prefix("mcp")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return parse_mcp(rest).map(Some).map_err(error);
    }
    let tokens = tokenize(&normalized).map_err(&error)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut parser = Parser { tokens, pos: 0 };
    let action = parser.parse_action().map_err(error)?;
    Ok(Some(action))
}

fn is_name(text: &str, extra: &[char]) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || extra.contains(&c))
}

/// `server.tool [{json object}]`; the JSON is checked only for its braces here.
fn parse_mcp(rest: &str) -> Result<Action, String> {
    let rest = rest.trim();
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(at) => (&rest[..at], rest[at..].trim()),
        None => (rest, ""),
    };
    let Some((server, tool)) = name.split_once('.') else {
        return Err("expected `mcp <server>.<tool> {json arguments}`".to_owned());
    };
    if !is_name(server, &[]) {
        return Err(format!("invalid MCP server name `{server}`"));
    }
    if !is_name(tool, &['.', '/']) {
        return Err(format!("invalid MCP tool name `{tool}`"));
    }
    let args = if args.is_empty() { "{}" } else { args };
    if !(args.starts_with('{') && args.ends_with('}')) {
        return Err(
            "MCP arguments must be one JSON object, e.g. {\"path\": \"C:\\\\notes.txt\"}"
                .to_owned(),
        );
    }
    Ok(Action::Mcp {
        server: server.to_owned(),
        tool: tool.to_owned(),
        args: args.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Str(String),
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Self::Word(word) => format!("`{word}`"),
            Self::Str(text) => format!("\"{text}\""),
        }
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '#' {
            // Trailing comment outside a string.
            break;
        }
        if c == '"' {
            chars.next();
            let op = match tokens.first() {
                Some(Token::Word(op)) => op.as_str(),
                _ => "",
            };
            // `\n` in `set` may be a real line break, so there a valid string wins.
            let start = chars.clone();
            let raw = (op == "open").then(|| read_raw_path(&mut chars)).flatten();
            let text = match raw {
                Some(path) => path,
                None => read_string(&mut chars).or_else(|err| {
                    chars = start;
                    (op == "set")
                        .then(|| read_raw_path(&mut chars))
                        .flatten()
                        .ok_or(err)
                })?,
            };
            tokens.push(Token::Str(text));
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            tokens.push(Token::Word(word));
        }
    }
    Ok(tokens)
}

/// Models often write a Windows path with single backslashes. A string that starts with
/// `X:\` or `%NAME%\` and no second backslash is read as it is, up to the next quote (a path
/// cannot contain one). Consumes nothing when the string is not such a path.
fn read_raw_path(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut ahead = chars.clone();
    let mut text = String::new();
    loop {
        match ahead.next()? {
            '"' => break,
            ch => text.push(ch),
        }
    }
    let (root, rest) = text.split_once('\\')?;
    let drive = root.len() == 2
        && root.ends_with(':')
        && root.starts_with(|c: char| c.is_ascii_alphabetic());
    let variable = root.len() > 2
        && root.starts_with('%')
        && root.ends_with('%')
        && root[1..root.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !(drive || variable) || rest.contains("\\\\") || rest.starts_with('\\') {
        return None;
    }
    *chars = ahead;
    Some(text)
}

fn read_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, String> {
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Ok(text),
            '\\' => match chars.next() {
                Some('"') => text.push('"'),
                Some('\\') => text.push('\\'),
                Some('n') => text.push('\n'),
                Some('t') => text.push('\t'),
                Some(other) => return Err(format!("unknown escape `\\{other}` in string")),
                None => return Err("unterminated string".to_owned()),
            },
            other => text.push(other),
        }
    }
    Err("unterminated string".to_owned())
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_word(&self) -> Option<&str> {
        match self.peek() {
            Some(Token::Word(word)) => Some(word.as_str()),
            _ => None,
        }
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn next_word(&mut self, what: &str) -> Result<String, String> {
        match self.next() {
            Some(Token::Word(word)) => Ok(word),
            Some(other) => Err(format!("expected {what}, found {}", other.describe())),
            None => Err(format!("expected {what}, found end of line")),
        }
    }

    fn next_string(&mut self, what: &str) -> Result<String, String> {
        match self.next() {
            Some(Token::Str(text)) => Ok(text),
            Some(other) => Err(format!(
                "expected {what} (a quoted string), found {}",
                other.describe()
            )),
            None => Err(format!(
                "expected {what} (a quoted string), found end of line"
            )),
        }
    }

    fn next_i32(&mut self, what: &str) -> Result<i32, String> {
        let word = self.next_word(what)?;
        word.parse::<i32>()
            .map_err(|_| format!("invalid {what} `{word}`: expected an integer"))
    }

    fn next_nonneg(&mut self, what: &str) -> Result<u32, String> {
        let word = self.next_word(what)?;
        word.parse::<u32>()
            .map_err(|_| format!("invalid {what} `{word}`: expected a non-negative integer"))
    }

    fn next_el(&mut self, what: &str) -> Result<ElRef, String> {
        let word = self.next_word(what)?;
        parse_el(&word)
    }

    fn finish(&self) -> Result<(), String> {
        match self.peek() {
            None => Ok(()),
            Some(token) => Err(format!("unexpected trailing input {}", token.describe())),
        }
    }

    /// `dx dy`, or a direction with an optional number of wheel notches (`down 5`).
    fn scroll_amount(&mut self, first: &str) -> Result<(i32, i32), String> {
        let (x, y) = match first {
            "up" => (0, 1),
            "down" => (0, -1),
            "left" => (-1, 0),
            "right" => (1, 0),
            _ => {
                let dx = first
                    .parse::<i32>()
                    .map_err(|_| format!("invalid scroll dx `{first}`: expected an integer"))?;
                return Ok((dx, self.next_i32("scroll dy")?));
            }
        };
        let notches = match self.peek_word() {
            None | Some("at") => DEFAULT_SCROLL_NOTCHES,
            Some(_) => i32::try_from(self.next_nonneg("scroll notches")?)
                .map_err(|_| "too many scroll notches".to_owned())?,
        };
        Ok((x * notches, y * notches))
    }

    fn parse_optional_button(&mut self) -> Result<MouseButton, String> {
        if self.at_end() {
            return Ok(MouseButton::Left);
        }
        let word = self.next_word("mouse button")?;
        parse_button(&word)
    }

    fn parse_click_count(&mut self) -> Result<u8, String> {
        let word = self.next_word("click count (x1..x3)")?;
        let Some(rest) = word.strip_prefix('x') else {
            return Err(format!(
                "expected a mouse button or click count `x1`..`x3`, found `{word}`"
            ));
        };
        let digits = if rest.is_empty() {
            self.next_word("click count digit")?
        } else {
            rest.to_owned()
        };
        let count = digits
            .parse::<u8>()
            .map_err(|_| format!("invalid click count `x{digits}`: expected a digit"))?;
        if (1..=3).contains(&count) {
            Ok(count)
        } else {
            Err(format!("click count must be 1..=3, got {count}"))
        }
    }

    fn parse_hold(&mut self, release: bool) -> Result<Action, String> {
        let first = self.next_word("a key or `mouse`")?;
        if first == "mouse" {
            let button = self.parse_optional_button()?;
            Ok(if release {
                Action::ReleaseMouse { button }
            } else {
                Action::HoldMouse { button }
            })
        } else {
            let key = parse_key(&first)?;
            Ok(if release {
                Action::Release { key }
            } else {
                Action::Hold { key }
            })
        }
    }

    fn parse_target(&mut self) -> Result<Target, String> {
        let word = self.next_word("an element reference, a point, or `rect`")?;
        if word == "rect" {
            let x = self.next_i32("rect x")?;
            let y = self.next_i32("rect y")?;
            let w = self.next_i32("rect width")?;
            let h = self.next_i32("rect height")?;
            return Ok(Target::Rect(Rect::new(x, y, w, h)));
        }
        if word.starts_with('e') {
            return Ok(Target::El(parse_el(&word)?));
        }
        let x = word.parse::<i32>().map_err(|_| {
            format!(
                "invalid target `{word}`: expected an element reference, `x y`, or `rect x y w h`"
            )
        })?;
        let y = self.next_i32("target y coordinate")?;
        Ok(Target::At(Point::new(x, y)))
    }

    fn parse_wait(&mut self) -> Result<Action, String> {
        let condition = self.next_word("a wait condition (settle, ms, gone, exists, title)")?;
        let (cond, default_timeout) = match condition.as_str() {
            "settle" => (WaitCond::Settle, DEFAULT_WAIT_TIMEOUT_MS),
            "ms" => {
                let duration = self.next_nonneg("wait duration in ms")?;
                (WaitCond::Ms(duration), duration)
            }
            "gone" => (
                WaitCond::Gone(self.next_el("an element reference")?),
                DEFAULT_WAIT_TIMEOUT_MS,
            ),
            "exists" => (
                WaitCond::Exists(self.next_string("the text to wait for")?),
                DEFAULT_WAIT_TIMEOUT_MS,
            ),
            "title" => (
                WaitCond::Title(self.next_string("the title text")?),
                DEFAULT_WAIT_TIMEOUT_MS,
            ),
            other => return Err(format!("unknown wait condition `{other}`")),
        };
        let timeout_ms = if self.at_end() {
            default_timeout
        } else {
            self.next_nonneg("wait timeout in ms")?
        };
        if timeout_ms > MAX_WAIT_TIMEOUT_MS {
            return Err(format!(
                "wait timeout must be at most {MAX_WAIT_TIMEOUT_MS} ms, got {timeout_ms}"
            ));
        }
        Ok(Action::Wait { cond, timeout_ms })
    }

    fn parse_action(&mut self) -> Result<Action, String> {
        let Some(token) = self.next() else {
            return Err("empty action line".to_owned());
        };
        let keyword = match token {
            Token::Word(word) => word,
            Token::Str(_) => return Err("expected an action keyword, found a string".to_owned()),
        };
        let action = match keyword.as_str() {
            "invoke" => Action::Invoke {
                el: self.next_el("an element reference")?,
            },
            "set" => Action::Set {
                el: self.next_el("an element reference")?,
                text: self.next_string("the new text")?,
            },
            "focus" => Action::Focus {
                el: self.next_el("an element reference")?,
            },
            "toggle" => Action::Toggle {
                el: self.next_el("an element reference")?,
            },
            "expand" => Action::Expand {
                el: self.next_el("an element reference")?,
            },
            "collapse" => Action::Collapse {
                el: self.next_el("an element reference")?,
            },
            "select" => Action::Select {
                el: self.next_el("an element reference")?,
            },
            "scroll" => {
                let first = self.next_word("an element reference or scroll dx")?;
                if first.starts_with('e') {
                    let el = parse_el(&first)?;
                    let second = self.next_word("scroll dx")?;
                    let (dx, dy) = self.scroll_amount(&second)?;
                    Action::ScrollEl { el, dx, dy }
                } else {
                    let (dx, dy) = self.scroll_amount(&first)?;
                    let at = if self.at_end() {
                        None
                    } else {
                        let at_word = self.next_word("`at`")?;
                        if at_word != "at" {
                            return Err(format!("expected `at`, found `{at_word}`"));
                        }
                        let x = self.next_i32("scroll x coordinate")?;
                        let y = self.next_i32("scroll y coordinate")?;
                        Some(Point::new(x, y))
                    };
                    Action::Scroll { at, dx, dy }
                }
            }
            "click" => {
                let x = self.next_i32("click x coordinate")?;
                let y = self.next_i32("click y coordinate")?;
                let mut button = MouseButton::Left;
                let mut count = 1;
                let mut button_seen = false;
                if let Some(word) = self.peek_word() {
                    let starts_with_digit = word.starts_with(|c: char| c.is_ascii_digit());
                    if looks_like_click_count(word) || starts_with_digit {
                        count = self.parse_click_count()?;
                    } else {
                        let word = self.next_word("mouse button")?;
                        button = parse_button(&word)?;
                        button_seen = true;
                    }
                }
                if button_seen && !self.at_end() {
                    count = self.parse_click_count()?;
                }
                Action::Click {
                    at: Point::new(x, y),
                    button,
                    count,
                }
            }
            "move" => Action::Move {
                at: Point::new(
                    self.next_i32("move x coordinate")?,
                    self.next_i32("move y coordinate")?,
                ),
            },
            "drag" => {
                let fx = self.next_i32("drag start x")?;
                let fy = self.next_i32("drag start y")?;
                let tx = self.next_i32("drag end x")?;
                let ty = self.next_i32("drag end y")?;
                let button = self.parse_optional_button()?;
                Action::Drag {
                    from: Point::new(fx, fy),
                    to: Point::new(tx, ty),
                    button,
                }
            }
            "draw" => {
                let mut points = Vec::new();
                while self
                    .peek_word()
                    .is_some_and(|word| word.starts_with(|c: char| c.is_ascii_digit() || c == '-'))
                {
                    points.push(Point::new(
                        self.next_i32("draw x coordinate")?,
                        self.next_i32("draw y coordinate")?,
                    ));
                }
                if !(2..=Action::MAX_STROKE).contains(&points.len()) {
                    return Err(format!(
                        "draw needs 2 to {} points, found {}",
                        Action::MAX_STROKE,
                        points.len()
                    ));
                }
                let (mut closed, mut straight) = (false, false);
                while !self.at_end() {
                    match self.next_word("`closed` or `straight`")?.as_str() {
                        "closed" => closed = true,
                        "straight" => straight = true,
                        other => {
                            return Err(format!(
                                "expected `closed` or `straight`, found `{other}`"
                            ));
                        }
                    }
                }
                Action::Draw {
                    points,
                    closed,
                    straight,
                }
            }
            "type" => Action::Type {
                text: self.next_string("the text to type")?,
            },
            "keys" => {
                let chord = self.next_word("a key chord")?;
                Action::Keys {
                    chord: parse_chord(&chord)?,
                }
            }
            "hold" => self.parse_hold(false)?,
            "release" => self.parse_hold(true)?,
            "open" => Action::Open {
                target: self.next_string("what to open")?,
            },
            "switch" => Action::Switch {
                window: self.next_string("the window to switch to")?,
            },
            "wait" => self.parse_wait()?,
            "look" => {
                let region = if self.at_end() {
                    None
                } else {
                    let x = self.next_i32("region x")?;
                    let y = self.next_i32("region y")?;
                    let w = self.next_i32("region width")?;
                    let h = self.next_i32("region height")?;
                    Some(Rect::new(x, y, w, h))
                };
                Action::Look { region }
            }
            "say" => Action::Say {
                text: self.next_string("the reply text")?,
            },
            "ask" => Action::Ask {
                question: self.next_string("the question")?,
            },
            "note" => Action::Note {
                text: self.next_string("the note text")?,
            },
            "point" => {
                let target = self.parse_target()?;
                let label = if self.at_end() {
                    None
                } else {
                    Some(self.next_string("the optional label")?)
                };
                Action::Point { target, label }
            }
            "circle" => Action::Circle {
                target: self.parse_target()?,
                radius: self.next_nonneg("circle radius")?,
            },
            "arrow" => Action::Arrow {
                from: Point::new(
                    self.next_i32("arrow start x")?,
                    self.next_i32("arrow start y")?,
                ),
                to: Point::new(self.next_i32("arrow end x")?, self.next_i32("arrow end y")?),
            },
            "highlight" => Action::Highlight {
                target: self.parse_target()?,
            },
            "clear" => Action::Clear,
            "done" => Action::Done {
                summary: self.next_string("the completion summary")?,
            },
            "fail" => Action::Fail {
                reason: self.next_string("the failure reason")?,
            },
            other => return Err(format!("unknown action `{other}`")),
        };
        self.finish()?;
        Ok(action)
    }
}

fn parse_el(word: &str) -> Result<ElRef, String> {
    word.parse::<ElRef>()
        .map_err(|_| format!("invalid element reference `{word}`: expected e<number>"))
}

fn parse_key(word: &str) -> Result<Key, String> {
    word.parse::<Key>()
        .map_err(|_| format!("unknown key `{word}`"))
}

fn parse_button(word: &str) -> Result<MouseButton, String> {
    match word {
        "left" => Ok(MouseButton::Left),
        "right" => Ok(MouseButton::Right),
        "middle" => Ok(MouseButton::Middle),
        other => Err(format!("unknown mouse button `{other}`")),
    }
}

fn looks_like_click_count(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('x') else {
        return false;
    };
    rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit())
}

/// Parses a `+`-joined key chord such as `ctrl+shift+t` or `ctrl++`
/// (`ctrl` followed by the `+` key).
fn parse_chord(text: &str) -> Result<Vec<Key>, String> {
    if text.is_empty() {
        return Err("the key chord is empty".to_owned());
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keys = Vec::new();
    let mut i = 0;
    loop {
        if chars[i] == '+' {
            keys.push(Key::Char('+'));
            i += 1;
        } else {
            let start = i;
            while i < chars.len() && chars[i] != '+' {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            keys.push(parse_key(&word)?);
        }
        if i == chars.len() {
            break;
        }
        // `+` separates keys; it must be followed by another key.
        if i + 1 >= chars.len() {
            return Err(format!("invalid key chord `{text}`: trailing `+`"));
        }
        i += 1;
    }
    Ok(keys)
}
