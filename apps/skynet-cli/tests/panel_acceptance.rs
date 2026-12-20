//! Manual Windows shell test. Never sends input or addresses another process's windows.
#![cfg(windows)]

use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
            IsWindowVisible, PostMessageW, WM_APP, WM_CLOSE, WM_LBUTTONUP,
        },
    },
    core::BOOL,
};

struct DesktopProcess(Child);

impl Drop for DesktopProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Windows {
    pid: u32,
    panel: Option<HWND>,
    tray: Option<HWND>,
}

fn owner(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: The output pointer is valid for this call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
    // SAFETY: EnumWindows invokes us synchronously with the exclusive reference below.
    let found = unsafe { &mut *(param.0 as *mut Windows) };
    if owner(hwnd) != found.pid {
        return BOOL(1);
    }
    let mut buf = [0; 128];
    // SAFETY: Both calls receive a writable slice and its length via the bindings.
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    if !buf[..len].iter().copied().eq("Skynet".encode_utf16()) {
        return BOOL(1);
    }
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    if buf[..len].iter().copied().eq("SkynetTray".encode_utf16()) {
        found.tray = Some(hwnd);
    } else if visible(hwnd) {
        found.panel = Some(hwnd);
    }
    BOOL(1)
}

fn visible(hwnd: HWND) -> bool {
    // SAFETY: Read-only queries against the enumerated window.
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

impl DesktopProcess {
    fn until<T>(
        &mut self,
        phase: &str,
        mut check: impl FnMut(u32) -> Result<Option<T>>,
    ) -> Result<T> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                anyhow::bail!("Desktop exited during {phase}: {status}");
            }
            if let Some(value) = check(self.0.id())? {
                return Ok(value);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(20),
                "Timed out during {phase}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop and Explorer notification area"]
fn close_to_tray_and_restore() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_skynet-desktop"));
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("SKYNET_") || upper.starts_with("JARVIS_") {
            cmd.env_remove(key);
        }
    }
    let mut child = DesktopProcess(cmd.env("SKYNET_HOME", home.path()).spawn()?);
    let (panel, tray) = child.until("startup", |pid| {
        let mut found = Windows {
            pid,
            panel: None,
            tray: None,
        };
        // SAFETY: The stack allocation lives throughout synchronous enumeration.
        unsafe {
            EnumWindows(
                Some(collect),
                LPARAM(std::ptr::from_mut(&mut found) as isize),
            )?
        };
        Ok(found.panel.zip(found.tray))
    })?;
    ensure!(owner(panel) == child.0.id());
    // SAFETY: Only the test child receives this pointer-free close request.
    unsafe { PostMessageW(Some(panel), WM_CLOSE, WPARAM(0), LPARAM(0))? };
    child.until("hide to tray", |pid| {
        ensure!(owner(panel) == pid && owner(tray) == pid);
        // SAFETY: Verify actual hiding, not just minimization.
        Ok((!unsafe { IsWindowVisible(panel).as_bool() }).then_some(()))
    })?;
    ensure!(owner(tray) == child.0.id());
    // SAFETY: Reproduce the shell notification for icon 1 on the child's SkynetTray
    // window. WM_LBUTTONUP is only callback data, never sent as an input message.
    unsafe {
        PostMessageW(
            Some(tray),
            WM_APP + 1,
            WPARAM(1),
            LPARAM(WM_LBUTTONUP as isize),
        )?
    };
    child.until("restore from tray", |pid| {
        ensure!(owner(panel) == pid && owner(tray) == pid);
        Ok(visible(panel).then_some(()))
    })
}
