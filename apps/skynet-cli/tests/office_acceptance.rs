//! Read-only Office checks on a disconnected disposable Windows desktop.
//! Office can reuse an existing session. The tests never launch or terminate it.
//! Use a fresh Windows account with no personal documents or add-ins. Keep only
//! one fixture open throughout each check. Do not switch documents during a test.
//!
//! 1. In PowerShell at the repo root run these commands for each test.
//!    $env:SKYNET_OFFICE_ID = [guid]::NewGuid().ToString('N')
//!    $stem = "skynet-$env:SKYNET_OFFICE_ID"
//!    $stem
//! 2. In Word create a blank document, type "Fixture", save as `<stem>`.docx
//!    in a local temporary folder, then maximize Word. For Excel instead
//!    create a blank workbook, put "Fixture" in A1, rename its visible
//!    worksheet to "FixtureSheet", save as `<stem>`.xlsx and maximize Excel.
//!    Use the printed stem in place of `<stem>`. Keep the ribbon expanded.
//! 3. In the same PowerShell session run the following (for Excel replace
//!    WINWORD with EXCEL and word_document with excel_sheet).
//!    $p = @(Get-Process -Name WINWORD | Where-Object { $_.MainWindowTitle.Contains($stem) })
//!    if ($p.Count -ne 1) { throw "Expected one fixture" }
//!    $env:SKYNET_OFFICE_HWND = $p[0].MainWindowHandle.ToInt64().ToString()
//!    cargo test -p skynet-cli --test office_acceptance word_document -- --ignored --exact
//! 4. Close the fixture, delete only that temporary document and close this shell.
#![cfg(windows)]

use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia, private_target};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, GetWindowThreadProcessId};

fn fixture_owner(raw: isize, exe: &str, stem: &str) -> anyhow::Result<u32> {
    anyhow::ensure!(
        private_target(SnapshotTarget::Window(raw), Some(exe)).is_some(),
        "fixture executable mismatch"
    );
    let hwnd = HWND(raw as *mut _);
    let mut pid = 0;
    let mut title = [0; 512];
    // SAFETY: These queries only inspect the supplied window and write to local buffers.
    let len = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        GetWindowTextW(hwnd, &mut title)
    };
    anyhow::ensure!(
        pid != 0 && len > 0 && String::from_utf16_lossy(&title[..len as usize]).contains(stem),
        "expected the disposable fixture title"
    );
    Ok(pid)
}

fn snapshot(exe: &str) -> anyhow::Result<skynet_core::obs::UiTree> {
    let id = std::env::var("SKYNET_OFFICE_ID")?;
    anyhow::ensure!(
        id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()),
        "expected a fresh 32-digit hex fixture identifier"
    );
    let stem = format!("skynet-{id}");
    let raw: isize = std::env::var("SKYNET_OFFICE_HWND")?.parse()?;
    anyhow::ensure!(raw > 0, "expected a positive decimal HWND");
    let uia = Uia::spawn()?;
    let pid = fixture_owner(raw, exe, &stem)?;
    let tree = uia.snapshot(
        SnapshotTarget::Window(raw),
        &SnapshotOptions {
            max_depth: 24,
            max_nodes: 2500,
        },
    )?;
    anyhow::ensure!(
        fixture_owner(raw, exe, &stem)? == pid
            && tree.pid == pid
            && tree.hwnd == raw
            && tree.process_name.eq_ignore_ascii_case(exe)
            && tree.window_title.contains(&stem),
        "fixture changed during inspection"
    );
    Ok(tree)
}

#[test]
#[ignore = "requires an operator-provided disposable Word document"]
fn word_document() -> anyhow::Result<()> {
    let tree = snapshot("winword.exe")?;
    anyhow::ensure!(
        tree.nodes.iter().any(|node| !node.is_password
            && !node.offscreen
            && node.enabled
            && node.control_type == "document"),
        "Word did not expose a visible document control"
    );
    Ok(())
}

#[test]
#[ignore = "requires an operator-provided disposable Excel workbook"]
fn excel_sheet() -> anyhow::Result<()> {
    let tree = snapshot("excel.exe")?;
    anyhow::ensure!(
        tree.nodes.iter().any(|node| !node.is_password
            && !node.offscreen
            && node.enabled
            && node.name == "FixtureSheet"),
        "Excel did not expose the named worksheet"
    );
    Ok(())
}
