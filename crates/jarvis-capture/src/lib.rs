//! Windows.Graphics.Capture screen capture, downscale, JPEG encoding, masking and
//! `WDA_EXCLUDEFROMCAPTURE` exclusion.
//!
//! One capture thread owns the WinRT/Direct3D objects; each captured frame is downscaled
//! on the GPU with a D3D11 pixel shader when needed (longest edge capped by
//! [`CaptureOptions::max_edge`]; CPU `fast_image_resize` fallback), copied to CPU memory,
//! compared with the previous 64×36 grayscale thumbnail (change detection) and encoded as
//! JPEG before it is published on a `watch` channel.
//! See `docs/05-WINDOWS-PLATFORM.md` §1.

mod encode;
mod error;
mod gpu;
mod marks;
mod process;
mod session;
mod thumbnail;
mod wgc;

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

pub use error::CaptureError;
pub use marks::draw_marks;
pub use process::{
    CaptureOptions, DEFAULT_JPEG_QUALITY, DEFAULT_MAX_EDGE, FrameMask, apply_mask_bgra,
    fit_max_edge,
};
pub use session::{Capture, CapturedFrame, FrameStats, capture_once};
pub use thumbnail::{
    ChangeTracker, DEFAULT_CHANGE_THRESHOLD, THUMB_HEIGHT, THUMB_LEN, THUMB_WIDTH, Thumbnail,
};

pub(crate) use session::DriverEvent;

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// The primary monitor.
    PrimaryMonitor,
    /// The foreground window at the time the capture session starts.
    ForegroundWindow,
    /// A specific top-level window handle (raw `HWND` as `isize`).
    Window(isize),
}

/// Excludes a window from screen capture (`WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004+).
///
/// Every Jarvis window (overlay, panel) should call this so it never shows up in its own
/// captured frames.
///
/// # Errors
/// Returns [`CaptureError::InvalidWindow`] for a null handle and
/// [`CaptureError::DisplayAffinity`] when Windows rejects the affinity change.
pub fn exclude_from_capture(hwnd: isize) -> Result<(), CaptureError> {
    if hwnd == 0 {
        return Err(CaptureError::InvalidWindow(hwnd));
    }
    // SAFETY: the handle is passed straight to the Win32 call; no pointers are involved.
    unsafe { SetWindowDisplayAffinity(HWND(hwnd as *mut c_void), WDA_EXCLUDEFROMCAPTURE) }
        .map_err(|err| CaptureError::DisplayAffinity(CaptureError::hresult(&err)))
}

/// Makes the current process per-monitor DPI aware (v2).
///
/// Call once at startup before creating any window so captured coordinates are physical
/// pixels (`docs/05-WINDOWS-PLATFORM.md` §0).
///
/// # Errors
/// Returns [`CaptureError::DpiAwareness`] when Windows refuses the change (for example
/// because the process already has a different DPI awareness).
pub fn enable_per_monitor_dpi_awareness() -> Result<(), CaptureError> {
    // SAFETY: process-wide setting; no pointers are involved.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|err| CaptureError::DpiAwareness(CaptureError::hresult(&err)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusion_rejects_null_handle() {
        assert!(matches!(
            exclude_from_capture(0),
            Err(CaptureError::InvalidWindow(0))
        ));
    }
}
