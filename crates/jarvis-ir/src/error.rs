//! Parse errors for action lines (`docs/03-ACTION-IR.md` §3).

use thiserror::Error;

/// A malformed or unknown action line.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("line {line_no} \"{line}\": {reason}")]
pub struct ParseError {
    /// 1-based position of the line in the streamed reply.
    pub line_no: u32,
    /// The original line as received (before noise stripping).
    pub line: String,
    /// Plain-language reason the line was rejected.
    pub reason: String,
}
