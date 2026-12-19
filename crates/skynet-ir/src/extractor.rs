//! Incremental extractor for the `act` tool's JSON arguments (`docs/03-ACTION-IR.md` §4).
//!
//! Model APIs stream tool-call arguments as raw JSON text deltas
//! (`input_json_delta`, `function_call_arguments.delta`, ...). [`ActExtractor`] consumes
//! those deltas byte by byte and emits every item of the top-level `lines` array as soon
//! as its closing quote arrives, so the executor can start on the first action while the
//! model is still writing the rest. Deltas may split the text anywhere, including inside
//! escape sequences and multibyte UTF-8 characters.

use thiserror::Error;

use crate::splitter::Line;

/// The JSON arguments could not be read as `{"lines": [...]}`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExtractError {
    /// A byte that is not valid JSON at this position.
    #[error("invalid JSON at byte {offset}: {reason}")]
    Invalid {
        /// Byte offset in the whole argument stream.
        offset: usize,
        /// Plain-language reason.
        reason: String,
    },
    /// The stream ended before the JSON value was complete.
    #[error("the tool arguments ended before the JSON was complete")]
    Incomplete,
    /// The JSON was complete but had no `lines` field.
    #[error("the tool arguments have no `lines` field")]
    MissingLines,
}

/// What the parser expects next inside a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Object: a key string or `}`.
    KeyOrEnd,
    /// Object: a key string (after a comma).
    Key,
    /// Object: `:`.
    Colon,
    /// A value (object member value, or array item / `]` when `first` is set).
    Value,
    /// `,` or the closing bracket.
    CommaOrEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Object,
    Array {
        /// This is the top-level `lines` array whose string items are emitted.
        lines: bool,
        /// No item has been read yet (so `]` is allowed in place of a value).
        empty: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lexer {
    /// Between tokens.
    Between,
    /// Inside a string; `escape` after a backslash.
    InString { escape: bool },
    /// Inside `\uXXXX`: hex digits read so far.
    Unicode { digits: u8, value: u16 },
    /// Inside a number or a `true`/`false`/`null` literal.
    Scalar,
}

/// Why the current string is being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StringRole {
    Key,
    Value,
}

/// Streaming extractor for `{"lines": ["...", ...]}`.
#[derive(Debug)]
pub struct ActExtractor {
    stack: Vec<Container>,
    expect: Expect,
    lexer: Lexer,
    role: StringRole,
    /// Raw UTF-8 bytes of the string being read (escapes already decoded).
    text: Vec<u8>,
    /// A high surrogate from `\uD8xx` waiting for its low half.
    pending_high: Option<u16>,
    /// The member key whose value comes next, if it is `lines` at the top level.
    value_is_lines: bool,
    /// Bytes consumed so far (for error offsets).
    offset: usize,
    /// Number of `lines` items emitted so far.
    emitted: u32,
    saw_lines: bool,
    done: bool,
    error: Option<ExtractError>,
}

impl Default for ActExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl ActExtractor {
    /// Creates an extractor expecting one JSON object.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stack: Vec::new(),
            expect: Expect::Value,
            lexer: Lexer::Between,
            role: StringRole::Value,
            text: Vec::new(),
            pending_high: None,
            value_is_lines: false,
            offset: 0,
            emitted: 0,
            saw_lines: false,
            done: false,
            error: None,
        }
    }

    /// Feeds one argument delta and returns every `lines` item it completed.
    ///
    /// Items are numbered from 1 in [`Line::line_no`] so parse errors can point at them.
    /// After the first error the rest of the stream is ignored; see [`ActExtractor::finish`].
    pub fn push(&mut self, delta: &str) -> Vec<Line> {
        self.push_bytes(delta.as_bytes())
    }

    /// Byte version of [`ActExtractor::push`].
    pub fn push_bytes(&mut self, delta: &[u8]) -> Vec<Line> {
        let mut out = Vec::new();
        for &byte in delta {
            if self.error.is_some() {
                break;
            }
            if let Err(reason) = self.step(byte, &mut out) {
                self.error = Some(ExtractError::Invalid {
                    offset: self.offset,
                    reason,
                });
                break;
            }
            self.offset += 1;
        }
        out
    }

    /// Ends the stream and reports whether the arguments were complete and valid.
    ///
    /// # Errors
    /// Returns the first [`ExtractError`] seen, [`ExtractError::Incomplete`] when the JSON
    /// did not close, or [`ExtractError::MissingLines`] when it had no `lines` field.
    pub fn finish(self) -> Result<(), ExtractError> {
        if let Some(err) = self.error {
            return Err(err);
        }
        if !self.done {
            return Err(ExtractError::Incomplete);
        }
        if !self.saw_lines {
            return Err(ExtractError::MissingLines);
        }
        Ok(())
    }

    fn step(&mut self, byte: u8, out: &mut Vec<Line>) -> Result<(), String> {
        match self.lexer {
            Lexer::InString { escape: false } => {
                match byte {
                    b'"' => {
                        self.lexer = Lexer::Between;
                        self.flush_surrogate();
                        self.end_string(out);
                    }
                    b'\\' => self.lexer = Lexer::InString { escape: true },
                    0x00..=0x1F => return Err("raw control character in a string".to_owned()),
                    _ => {
                        self.flush_surrogate();
                        self.text.push(byte);
                    }
                }
                Ok(())
            }
            Lexer::InString { escape: true } => {
                let decoded = match byte {
                    b'"' => Some('"'),
                    b'\\' => Some('\\'),
                    b'/' => Some('/'),
                    b'b' => Some('\u{8}'),
                    b'f' => Some('\u{c}'),
                    b'n' => Some('\n'),
                    b'r' => Some('\r'),
                    b't' => Some('\t'),
                    b'u' => None,
                    other => return Err(format!("unknown escape `\\{}`", char::from(other))),
                };
                if let Some(c) = decoded {
                    self.flush_surrogate();
                    self.push_char(c);
                    self.lexer = Lexer::InString { escape: false };
                } else {
                    self.lexer = Lexer::Unicode {
                        digits: 0,
                        value: 0,
                    };
                }
                Ok(())
            }
            Lexer::Unicode { digits, value } => {
                let digit = char::from(byte)
                    .to_digit(16)
                    .ok_or_else(|| "expected 4 hex digits after `\\u`".to_owned())?;
                // invariant: to_digit(16) returns at most 15, which fits in u16.
                let value = (value << 4) | u16::try_from(digit).unwrap_or(0);
                if digits + 1 < 4 {
                    self.lexer = Lexer::Unicode {
                        digits: digits + 1,
                        value,
                    };
                } else {
                    self.unicode_unit(value);
                    self.lexer = Lexer::InString { escape: false };
                }
                Ok(())
            }
            Lexer::Scalar => {
                if is_scalar_byte(byte) {
                    return Ok(());
                }
                self.lexer = Lexer::Between;
                self.after_value();
                self.between(byte)
            }
            Lexer::Between => self.between(byte),
        }
    }

    fn between(&mut self, byte: u8) -> Result<(), String> {
        if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            return Ok(());
        }
        if self.done {
            return Err("unexpected data after the JSON object".to_owned());
        }
        match (self.expect, byte) {
            (Expect::KeyOrEnd | Expect::Key, b'"') => {
                self.start_string(StringRole::Key);
                Ok(())
            }
            (Expect::KeyOrEnd | Expect::CommaOrEnd, b'}') => self.close(Container::Object),
            (Expect::Colon, b':') => {
                self.expect = Expect::Value;
                Ok(())
            }
            (Expect::Value, b']') if self.top_is_empty_array() => self.close_array(),
            (Expect::Value, _) => self.value(byte),
            (Expect::CommaOrEnd, b',') => {
                self.expect = match self.stack.last() {
                    Some(Container::Object) => Expect::Key,
                    _ => Expect::Value,
                };
                Ok(())
            }
            (Expect::CommaOrEnd, b']') => self.close_array(),
            (_, other) => Err(format!("unexpected `{}`", char::from(other))),
        }
    }

    fn value(&mut self, byte: u8) -> Result<(), String> {
        if self.stack.is_empty() && byte != b'{' {
            return Err("the tool arguments must be a JSON object".to_owned());
        }
        let lines_value = self.value_is_lines;
        self.value_is_lines = false;
        if let Some(Container::Array { empty, .. }) = self.stack.last_mut() {
            *empty = false;
        }
        match byte {
            b'{' => {
                self.stack.push(Container::Object);
                self.expect = Expect::KeyOrEnd;
                Ok(())
            }
            b'[' => {
                if lines_value {
                    self.saw_lines = true;
                }
                self.stack.push(Container::Array {
                    lines: lines_value,
                    empty: true,
                });
                self.expect = Expect::Value;
                Ok(())
            }
            b'"' => {
                if lines_value {
                    // Lenient: some models send `"lines": "a\nb"`; split it at the end.
                    self.saw_lines = true;
                    self.value_is_lines = true;
                }
                self.start_string(StringRole::Value);
                Ok(())
            }
            b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                self.lexer = Lexer::Scalar;
                Ok(())
            }
            other => Err(format!(
                "unexpected `{}` where a value belongs",
                char::from(other)
            )),
        }
    }

    fn start_string(&mut self, role: StringRole) {
        self.role = role;
        self.text.clear();
        self.pending_high = None;
        self.lexer = Lexer::InString { escape: false };
    }

    fn end_string(&mut self, out: &mut Vec<Line>) {
        let text = String::from_utf8_lossy(&self.text).into_owned();
        match self.role {
            StringRole::Key => {
                self.value_is_lines = self.stack.len() == 1 && text == "lines";
                self.expect = Expect::Colon;
            }
            StringRole::Value => {
                let in_lines_array = matches!(
                    self.stack.last(),
                    Some(Container::Array { lines: true, .. })
                );
                if in_lines_array {
                    self.emit(text, out);
                } else if self.value_is_lines {
                    self.value_is_lines = false;
                    for line in text.lines() {
                        self.emit(line.to_owned(), out);
                    }
                }
                self.after_value();
            }
        }
    }

    fn emit(&mut self, text: String, out: &mut Vec<Line>) {
        self.emitted += 1;
        out.push(Line {
            line_no: self.emitted,
            text,
        });
    }

    fn after_value(&mut self) {
        self.expect = Expect::CommaOrEnd;
    }

    fn top_is_empty_array(&self) -> bool {
        matches!(
            self.stack.last(),
            Some(Container::Array { empty: true, .. })
        )
    }

    fn close_array(&mut self) -> Result<(), String> {
        match self.stack.last() {
            Some(Container::Array { .. }) => {
                self.stack.pop();
                self.closed();
                Ok(())
            }
            _ => Err("unexpected `]`".to_owned()),
        }
    }

    fn close(&mut self, kind: Container) -> Result<(), String> {
        if self.stack.last() != Some(&kind) {
            return Err("unexpected `}`".to_owned());
        }
        self.stack.pop();
        self.closed();
        Ok(())
    }

    fn closed(&mut self) {
        if self.stack.is_empty() {
            self.done = true;
        }
        self.after_value();
    }

    fn push_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.text
            .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }

    /// Handles one decoded `\uXXXX` code unit, pairing UTF-16 surrogates.
    fn unicode_unit(&mut self, unit: u16) {
        match unit {
            0xD800..=0xDBFF => {
                self.flush_surrogate();
                self.pending_high = Some(unit);
            }
            0xDC00..=0xDFFF => match self.pending_high.take() {
                Some(high) => {
                    let c = char::decode_utf16([high, unit])
                        .next()
                        .and_then(Result::ok)
                        .unwrap_or(char::REPLACEMENT_CHARACTER);
                    self.push_char(c);
                }
                None => self.push_char(char::REPLACEMENT_CHARACTER),
            },
            _ => {
                self.flush_surrogate();
                let c = char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER);
                self.push_char(c);
            }
        }
    }

    /// A high surrogate not followed by a low one becomes U+FFFD.
    fn flush_surrogate(&mut self) {
        if self.pending_high.take().is_some() {
            self.push_char(char::REPLACEMENT_CHARACTER);
        }
    }
}

fn is_scalar_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn emits_each_item_when_its_quote_closes() {
        let mut ex = ActExtractor::new();
        assert_eq!(ex.push(r#"{"lines": ["focus e4", "type \"h"#).len(), 1);
        let rest = ex.push(r#"i\""]}"#);
        assert_eq!(texts(&rest), vec![r#"type "hi""#]);
        assert_eq!(rest[0].line_no, 2);
        assert_eq!(ex.finish(), Ok(()));
    }

    #[test]
    fn missing_lines_and_incomplete_are_reported() {
        let mut ex = ActExtractor::new();
        ex.push(r#"{"other": 1}"#);
        assert_eq!(ex.finish(), Err(ExtractError::MissingLines));
        let mut ex = ActExtractor::new();
        ex.push(r#"{"lines": ["a""#);
        assert_eq!(ex.finish(), Err(ExtractError::Incomplete));
    }
}
