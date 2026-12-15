//! Errors returned by the UI Automation client.

use thiserror::Error;

/// Something went wrong while starting the UI Automation thread or taking a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UiaError {
    /// The dedicated UIA thread could not be spawned.
    #[error("failed to spawn the UI Automation thread: {0}")]
    ThreadSpawn(String),
    /// COM could not be initialized on the UIA thread.
    #[error("failed to initialize COM for UI Automation (0x{code:08X})")]
    ComInit {
        /// `HRESULT` returned by `CoInitializeEx`.
        code: i32,
    },
    /// Neither `CUIAutomation8` nor `CUIAutomation` could be created.
    #[error("failed to create the UI Automation client (0x{code:08X})")]
    CreateClient {
        /// `HRESULT` of the failed creation attempts.
        code: i32,
    },
    /// Creating or configuring the cache request failed.
    #[error("failed to configure UI Automation: {0}")]
    Setup(String),
    /// There is no foreground window to snapshot.
    #[error("there is no foreground window")]
    NoForegroundWindow,
    /// The given window handle is not a valid window.
    #[error("window handle {0:#x} is not a valid window")]
    InvalidWindow(isize),
    /// The snapshot itself failed.
    #[error("UI Automation could not snapshot the window: {0}")]
    Snapshot(String),
    /// The UIA worker thread exited.
    #[error("the UI Automation thread stopped")]
    WorkerStopped,
}
