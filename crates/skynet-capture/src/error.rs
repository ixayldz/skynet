//! Screen capture error type.

use thiserror::Error;

/// Something went wrong while capturing or processing a screen frame.
#[derive(Debug, Error, Clone)]
pub enum CaptureError {
    /// WinRT could not be initialized on the capture thread.
    #[error("could not initialize WinRT: {0}")]
    WinRt(String),
    /// Direct3D 11 or Windows.Graphics.Capture could not be set up.
    #[error("screen capture is unavailable: {0}")]
    Platform(String),
    /// Nothing is in the foreground to capture.
    #[error("no foreground window to capture")]
    NoForegroundWindow,
    /// The requested window handle does not refer to a window.
    #[error("window handle {0:#x} is not a valid window")]
    InvalidWindow(isize),
    /// No frame arrived before the timeout.
    #[error("timed out after {ms} ms waiting for a captured frame")]
    Timeout {
        /// Timeout in milliseconds.
        ms: u64,
    },
    /// The capture thread exited or failed to answer.
    #[error("the capture thread stopped")]
    WorkerStopped,
    /// A frame had unexpected dimensions or pixel data.
    #[error("invalid captured frame: {0}")]
    InvalidFrame(String),
    /// Downscaling or JPEG encoding failed.
    #[error("frame processing failed: {0}")]
    Processing(String),
    /// A Skynet window could not be excluded from capture.
    #[error("could not exclude window from capture: {0}")]
    DisplayAffinity(String),
    /// The process could not be made per-monitor DPI aware.
    #[error("could not enable per-monitor DPI awareness: {0}")]
    DpiAwareness(String),
}

impl CaptureError {
    /// Formats a Windows error code without relying on its (often empty) message.
    pub(crate) fn hresult(err: &windows::core::Error) -> String {
        format!("HRESULT {:#010x}", err.code().0)
    }
}
