//! Run on a disposable, disconnected Windows desktop with classic Notepad and Edge or Chrome, using
//! cargo test -p skynet-cli --test real_apps -- --ignored
//! A tabbed Notepad broker can reuse an existing process. Never follow it.
#![cfg(windows)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::{PCWSTR, w};

struct Instance(Child);

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn owns(pid: u32, hwnd: HWND) -> bool {
    let mut owner = 0;
    // SAFETY: The API only inspects the handle and writes to the local owner variable.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
    owner == pid
}

fn fixture_window(pid: u32, class: PCWSTR, marker: &str) -> Option<HWND> {
    let mut after = None;
    for _ in 0..128 {
        // SAFETY: Static class string and optional handles are valid for the query.
        let hwnd = unsafe { FindWindowExW(None, after, class, PCWSTR::null()) }.ok()?;
        after = Some(hwnd);
        if !owns(pid, hwnd) {
            continue;
        }
        let mut title = [0; 512];
        // SAFETY: GetWindowTextW receives a writable bounded slice for this child process.
        let len = unsafe { GetWindowTextW(hwnd, &mut title) };
        if len <= 0 || !String::from_utf16_lossy(&title[..len as usize]).contains(marker) {
            continue;
        }
        return owns(pid, hwnd).then_some(hwnd);
    }
    None
}

fn editor(pid: u32, filename: &str) -> Option<isize> {
    let hwnd = fixture_window(pid, w!("Notepad"), filename)?;
    // SAFETY: Limit the lookup to the direct Edit child of this process's window.
    let edit = unsafe { FindWindowExW(Some(hwnd), None, w!("Edit"), PCWSTR::null()) }.ok()?;
    owns(pid, edit).then_some(edit.0 as isize)
}

#[test]
#[ignore = "opens classic Notepad on an isolated Windows test desktop"]
fn notepad_exposes_only_the_temporary_document_under_test() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let id = dir.path().file_name().unwrap().to_string_lossy();
    let stem = format!("skynet-{id}");
    let marker = format!("fixture content {id}");
    let file = dir.path().join(format!("{stem}.txt"));
    std::fs::write(&file, &marker)?;
    let exe = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("notepad.exe");
    let mut instance = Instance(Command::new(exe).arg(file).spawn()?);
    let pid = instance.0.id();
    let uia = Uia::spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        anyhow::ensure!(
            instance.0.try_wait()?.is_none(),
            "Notepad redirected or exited"
        );
        if let Some(hwnd) = editor(pid, &stem)
            && let Ok(tree) = uia.snapshot(
                SnapshotTarget::Window(hwnd),
                &SnapshotOptions {
                    max_depth: 0,
                    max_nodes: 1,
                },
            )
            && tree.pid == pid
            && tree.hwnd == hwnd
            && tree
                .nodes
                .iter()
                .any(|node| !node.is_password && node.value.as_deref() == Some(marker.as_str()))
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!("classic Notepad did not expose the fixture text via UI Automation")
}

fn installed_browser() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|root| {
            let base = PathBuf::from(root);
            [
                base.join(r"Google\Chrome\Application\chrome.exe"),
                base.join(r"Microsoft\Edge\Application\msedge.exe"),
            ]
        })
        .find(|exe| exe.is_file())
}

#[test]
#[ignore = "opens an isolated Chrome or Edge profile on a disconnected Windows test desktop"]
fn cli_reads_local_browser_page() -> anyhow::Result<()> {
    let exe = installed_browser().ok_or_else(|| anyhow::anyhow!("Chrome or Edge required"))?;
    let dir = tempfile::tempdir()?;
    let id = dir.path().file_name().unwrap().to_string_lossy();
    let title = format!("skynet-browser-{id}");
    let marker = format!("Local fixture button {id}");
    let page = dir.path().join("fixture.html");
    std::fs::write(
        &page,
        format!(
            "<!doctype html><meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none'\"><title>{title}</title><button>{marker}</button>"
        ),
    )?;
    let mut profile = std::ffi::OsString::from("--user-data-dir=");
    profile.push(dir.path().join("browser"));
    let mut instance = Instance(
        Command::new(exe)
            .arg(profile)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-background-mode",
                "--disable-component-update",
                "--disable-sync",
                "--disable-extensions",
                "--disable-default-apps",
                "--disable-quic",
                "--host-resolver-rules=MAP * ~NOTFOUND",
                "--proxy-server=http://127.0.0.1:1",
                "--force-renderer-accessibility",
                "--new-window",
            ])
            .arg(page)
            .spawn()?,
    );
    let pid = instance.0.id();
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        anyhow::ensure!(
            instance.0.try_wait()?.is_none(),
            "browser redirected or exited"
        );
        let Some(hwnd) = fixture_window(pid, w!("Chrome_WidgetWin_1"), &title) else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let handle = hwnd.0 as isize;
        let output = Command::new(env!("CARGO_BIN_EXE_skynet"))
            .env("SKYNET_HOME", dir.path().join("skynet"))
            .args(["uia", "dump", "--json", "--hwnd"])
            .arg(handle.to_string())
            .output()?;
        anyhow::ensure!(output.status.success(), "UIA dump failed");
        let tree: skynet_core::obs::UiTree = serde_json::from_slice(&output.stdout)?;
        anyhow::ensure!(
            owns(pid, hwnd)
                && tree.hwnd == handle
                && tree.pid == pid
                && tree.window_title.contains(&title),
            "browser fixture changed during inspection"
        );
        if tree
            .nodes
            .iter()
            .any(|node| !node.is_password && node.control_type == "button" && node.name == marker)
        {
            drop(instance);
            // Renderer processes can briefly retain handles after the browser exits.
            let until = Instant::now() + Duration::from_secs(5);
            while std::fs::remove_dir_all(dir.path().join("browser")).is_err()
                && dir.path().join("browser").exists()
                && Instant::now() < until
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            dir.close()?;
            return Ok(());
        }
    }
    anyhow::bail!("UIA did not expose the fixture button in the launched browser")
}
