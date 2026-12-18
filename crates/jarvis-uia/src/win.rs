//! Win32 helpers for resolving the target window and reading its metadata.

use std::ffi::c_void;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow,
};
use windows::core::PWSTR;

use crate::SnapshotTarget;
use crate::error::UiaError;

/// Metadata about the target window read with Win32 APIs.
pub(crate) struct WindowInfo {
    pub(crate) title: String,
    pub(crate) class_name: String,
    pub(crate) pid: u32,
    pub(crate) process_name: String,
}

impl WindowInfo {
    pub(crate) fn from_hwnd(hwnd: HWND) -> Self {
        let pid = window_pid(hwnd);
        Self {
            title: window_text(hwnd),
            class_name: window_class(hwnd),
            pid,
            process_name: process_name(pid),
        }
    }
}

/// An owned Win32 handle that is closed on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: the handle was returned by OpenProcess and is closed exactly once here.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Resolves a snapshot target to a valid window handle.
pub(crate) fn resolve_hwnd(target: SnapshotTarget) -> Result<HWND, UiaError> {
    let hwnd = match target {
        // SAFETY: GetForegroundWindow takes no arguments and returns null when there is none.
        SnapshotTarget::Foreground => unsafe { GetForegroundWindow() },
        SnapshotTarget::Window(raw) => HWND(raw as *mut c_void),
    };
    if hwnd.0.is_null() {
        return Err(match target {
            SnapshotTarget::Foreground => UiaError::NoForegroundWindow,
            SnapshotTarget::Window(raw) => UiaError::InvalidWindow(raw),
        });
    }
    // SAFETY: `hwnd` is non-null; IsWindow only inspects the window handle.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err(UiaError::InvalidWindow(hwnd.0 as isize));
    }
    Ok(hwnd)
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `hwnd` is a valid window; the call only writes the process id through the out pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn window_text(hwnd: HWND) -> String {
    // SAFETY: `hwnd` is valid; the buffer is sized from GetWindowTextLengthW and passed with its length.
    unsafe {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; length as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut buffer);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..copied as usize])
    }
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: `hwnd` is valid; the fixed-size buffer and its length are passed to GetClassNameW.
    let copied = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..copied as usize])
}

fn process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // SAFETY: `pid` came from a live window; OpenProcess with limited query access only
    // opens a handle, which OwnedHandle closes on drop.
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => OwnedHandle(handle),
        Err(_) => return String::new(),
    };
    let mut buffer = vec![0u16; 1024];
    let mut size = u32::try_from(buffer.len()).unwrap_or(0);
    // SAFETY: the handle is open for PROCESS_QUERY_LIMITED_INFORMATION and the buffer pointer
    // and its size in UTF-16 units are valid for the duration of the call.
    let queried = unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
    };
    if queried.is_err() {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    Path::new(&path)
        .file_name()
        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned())
}

/// Pin the allowed window before reading its title, UIA tree or pixels. A missing
/// process identity, blank allowlist or inaccessible window fails closed.
#[must_use]
pub fn private_target(target: SnapshotTarget, private_app: Option<&str>) -> Option<SnapshotTarget> {
    let Some(app) = private_app else {
        return Some(target);
    };
    let app = app.trim();
    if app.is_empty() {
        return None;
    }
    let hwnd = resolve_hwnd(target).ok()?;
    process_name(window_pid(hwnd))
        .eq_ignore_ascii_case(app)
        .then_some(SnapshotTarget::Window(hwnd.0 as isize))
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[test]
    fn blank_allowlist_blocks_without_touching_the_desktop() {
        assert_eq!(private_target(SnapshotTarget::Foreground, Some(" ")), None);
        assert_eq!(
            private_target(SnapshotTarget::Foreground, None),
            Some(SnapshotTarget::Foreground)
        );
    }
}
