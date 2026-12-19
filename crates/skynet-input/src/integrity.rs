//! Process integrity check for UIPI (`docs/05-WINDOWS-PLATFORM.md` §3): a normal-integrity
//! process cannot drive an elevated window, so such targets are refused up front.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Integrity RID of a process token (e.g. 0x2000 medium, 0x3000 high), or `None` when it
/// cannot be read.
fn token_integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: `process` is a valid process handle and `token` a valid out pointer.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) }.ok()?;
    let token = Owned(token);
    let mut buffer = vec![0u8; 256];
    let mut needed = 0u32;
    // SAFETY: the buffer is writable for its length and `needed` receives the size.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            u32::try_from(buffer.len()).unwrap_or(0),
            &raw mut needed,
        )
    }
    .ok()?;
    // SAFETY: GetTokenInformation filled the buffer with a TOKEN_MANDATORY_LABEL whose SID
    // points into the same buffer; the buffer outlives these reads.
    unsafe {
        let label = &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

/// True when the window's process runs at a higher integrity level than Skynet.
///
/// A process whose token cannot be opened from here is treated as elevated (that is what
/// access-denied means for a normal-integrity caller). Returns `false` for unknown windows.
#[must_use]
pub fn window_is_elevated(hwnd: isize) -> bool {
    let mut pid = 0u32;
    // SAFETY: reads the owning process id of a window handle.
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut c_void), Some(&raw mut pid)) };
    if pid == 0 {
        return false;
    }
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
    let Some(own) = token_integrity(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    // SAFETY: opening with limited query rights; the handle is closed by `Owned`.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return true;
    };
    let process = Owned(process);
    token_integrity(process.0).is_none_or(|target| target > own)
}
