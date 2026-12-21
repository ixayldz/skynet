//! Small Win32 queries for `skynet eval`: top-level windows, closing a window, clipboard text.

use std::ffi::c_void;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::BOOL;

/// A visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
}

/// Windows keeps suspended Store apps as "visible" windows that nobody can see.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a DWORD written into `cloaked`, whose size is passed along.
    let read = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            std::ptr::from_mut(&mut cloaked).cast::<c_void>(),
            4,
        )
    };
    read.is_ok() && cloaked != 0
}

/// Every top-level window with a non-empty title that is on screen.
pub fn top_windows() -> Vec<TopWindow> {
    let mut windows: Vec<TopWindow> = Vec::new();
    // SAFETY: the callback only runs during EnumWindows and receives a pointer to `windows`,
    // which outlives the call.
    unsafe {
        let _ = EnumWindows(
            Some(collect_window),
            LPARAM(std::ptr::from_mut(&mut windows) as isize),
        );
    }
    windows
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `Vec<TopWindow>` pointer passed by `top_windows`.
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<TopWindow>) };
    // SAFETY: plain queries on a window handle supplied by EnumWindows.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || is_cloaked(hwnd) {
            return BOOL(1);
        }
        let mut buffer = [0u16; 512];
        let len = usize::try_from(GetWindowTextW(hwnd, &mut buffer)).unwrap_or(0);
        if len == 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        windows.push(TopWindow {
            hwnd: hwnd.0 as isize,
            pid,
            title: String::from_utf16_lossy(&buffer[..len]),
        });
    }
    BOOL(1)
}

/// Whether texts should be Turkish: the setting, or the language of Windows for `auto`.
pub fn is_turkish(language: skynet_core::config::Language) -> bool {
    use skynet_core::config::Language;
    const PRIMARY_LANGUAGE: u16 = 0x3ff;
    const TURKISH: u16 = 0x1f;
    match language {
        Language::Tr => true,
        Language::En => false,
        // SAFETY: takes no arguments and returns the user's display language.
        Language::Auto => unsafe {
            windows::Win32::Globalization::GetUserDefaultUILanguage() & PRIMARY_LANGUAGE == TURKISH
        },
    }
}

/// The language of texts shown or spoken by Skynet itself; never `Auto`.
pub fn text_language(language: skynet_core::config::Language) -> skynet_core::config::Language {
    use skynet_core::config::Language;
    if is_turkish(language) {
        Language::Tr
    } else {
        Language::En
    }
}

/// The pointer position in physical screen pixels.
pub fn cursor_pos() -> Option<skynet_core::ir::Point> {
    let mut point = windows::Win32::Foundation::POINT::default();
    // SAFETY: plain query into a stack buffer.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&raw mut point) }
        .ok()
        .map(|()| skynet_core::ir::Point::new(point.x, point.y))
}

/// Asks a window to close (`WM_CLOSE`); the app may still show a "save?" prompt.
pub fn close_window(hwnd: isize) {
    // SAFETY: posting WM_CLOSE to a window handle; harmless if it is gone.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut c_void)),
            WM_CLOSE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// The clipboard's Unicode text, if any.
pub fn clipboard_text() -> Option<String> {
    // SAFETY: the clipboard is opened and closed here; the global memory is locked only
    // while it is read and never read past its size.
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(u32::from(CF_UNICODETEXT.0))
            .ok()
            .and_then(|handle: HANDLE| {
                let global = HGLOBAL(handle.0);
                let ptr = GlobalLock(global).cast::<u16>();
                if ptr.is_null() {
                    return None;
                }
                let units = GlobalSize(global) / 2;
                let slice = std::slice::from_raw_parts(ptr, units);
                let len = slice.iter().position(|&u| u == 0).unwrap_or(units);
                let text = String::from_utf16_lossy(&slice[..len]);
                let _ = GlobalUnlock(global);
                Some(text)
            });
        let _ = CloseClipboard();
        text
    }
}
