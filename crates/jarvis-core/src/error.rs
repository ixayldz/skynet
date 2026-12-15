//! Shared error type for `jarvis-core`.

use thiserror::Error;

/// Errors produced by core types, traits and helpers.
///
/// Messages are lowercase, user-meaningful and never contain secrets.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// An element reference could not be parsed (expected `e` + positive integer).
    #[error("invalid element reference `{0}` (expected `e` followed by a positive integer)")]
    InvalidElRef(String),
    /// A key name could not be parsed.
    #[error("invalid key `{0}`")]
    InvalidKey(String),
    /// A mode name could not be parsed.
    #[error("invalid mode `{0}` (expected dry-run, background, drive or guide)")]
    InvalidMode(String),
    /// Something expected was not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// The operation or value is not supported.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// An I/O operation failed.
    #[error("i/o error: {0}")]
    Io(String),
    /// Serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),
    /// Any other error.
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for CoreError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}
