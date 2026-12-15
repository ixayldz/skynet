//! `open` action: start a program, document or URL with `ShellExecuteExW`
//! (`docs/05-WINDOWS-PLATFORM.md` §3).

use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

/// Opens `target` (an app name such as `notepad`, a path, or a URL).
///
/// With `activate = false` (Background mode) the new window is shown without taking focus.
///
/// # Errors
/// Returns a plain-language error when Windows cannot open the target.
pub fn open(target: &str, activate: bool) -> Result<(), String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("nothing to open".to_owned());
    }
    let file = HSTRING::from(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: if activate {
            SW_SHOWNORMAL.0
        } else {
            SW_SHOWNOACTIVATE.0
        },
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: `info` is fully initialized and `file` outlives the call.
    unsafe { ShellExecuteExW(&raw mut info) }
        .map_err(|err| format!("Windows could not open `{target}` ({:#010x})", err.code().0))
}
