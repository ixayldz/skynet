//! Errors returned while injecting input.

use skynet_core::ir::Key;
use thiserror::Error;

/// Something went wrong while sending input to Windows.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputError {
    /// `SendInput` injected fewer events than requested (often blocked by UIPI).
    #[error("SendInput injected {sent} of {requested} events (error {code})")]
    SendInput {
        /// Number of events Windows accepted.
        sent: u32,
        /// Number of events that were submitted.
        requested: u32,
        /// `GetLastError` value after the call.
        code: u32,
    },
    /// A key chord contained no keys.
    #[error("the key chord is empty")]
    EmptyChord,
    /// The key has no virtual-key code in the current keyboard layout.
    #[error("key `{0}` cannot be mapped to a virtual-key code")]
    UnsupportedKey(Key),
    /// The click count is outside `1..=3`.
    #[error("click count must be 1..=3, got {0}")]
    InvalidClickCount(u8),
    /// Windows reported no usable virtual screen (for example in session 0).
    #[error("the virtual screen has no area")]
    NoVirtualScreen,
    /// Another window came to the front; nothing more was sent.
    #[error("another window came to the front")]
    TargetLost,
    /// The abort check (kill switch) fired; nothing more was sent.
    #[error("input stopped by the kill switch")]
    Aborted,
}
