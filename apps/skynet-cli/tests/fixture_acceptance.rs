//! Build fixture-app in the same profile before running this ignored desktop test.
#![cfg(windows)]

use std::fs;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use skynet_core::obs::UiTree;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::HSTRING;

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn expect_success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn expect_refusal(output: Output, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains(reason),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
#[ignore = "opens skynet-fixture on the interactive Windows desktop and installs live hooks"]
fn background_search_and_privacy() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let state = home.path().join("state.json");
    let title = format!("Skynet Fixture {}", std::process::id());
    let cli = std::path::Path::new(env!("CARGO_BIN_EXE_skynet"));
    let mut fixture = Fixture(
        Command::new(cli.with_file_name("skynet-fixture.exe"))
            .args(["--title", &title, "--state-file"])
            .arg(&state)
            .spawn()?,
    );
    let pid = fixture.0.id();
    let title = HSTRING::from(title.as_str());
    let deadline = Instant::now() + Duration::from_secs(20);
    let owned_window = || {
        let mut owner = 0;
        // SAFETY: title stays alive and owner is writable during these synchronous calls.
        unsafe {
            let hwnd = FindWindowW(None, &title).ok()?;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            (owner == pid).then_some(hwnd.0 as isize)
        }
    };
    let hwnd = loop {
        assert!(fixture.0.try_wait()?.is_none(), "fixture exited");
        if let Some(hwnd) = owned_window()
            && state.exists()
        {
            break hwnd;
        }
        assert!(Instant::now() < deadline, "fixture did not initialize");
        std::thread::sleep(Duration::from_millis(50));
    };
    let configure = |app: &str| {
        fs::write(
            home.path().join("skynet.toml"),
            format!("[perception]\nprivate_mode = true\nprivate_app = \"{app}\"\n"),
        )
    };
    configure("skynet-fixture.exe")?;
    // A second, disposable window keeps the target in the background without
    // reading from, activating or injecting input into any user application.
    let cover_state = home.path().join("cover.json");
    let mut cover = Fixture(
        Command::new(cli.with_file_name("skynet-fixture.exe"))
            .args([
                "--title",
                &format!("Skynet Cover {}", std::process::id()),
                "--state-file",
            ])
            .arg(&cover_state)
            .spawn()?,
    );
    // SAFETY: GetForegroundWindow takes no arguments and we only compare handles.
    let foreground = || unsafe { GetForegroundWindow() }.0 as isize;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cover_state.exists() || foreground() == 0 || foreground() == hwnd {
        assert!(cover.0.try_wait()?.is_none(), "cover exited");
        assert!(Instant::now() < deadline, "target still in foreground");
        std::thread::sleep(Duration::from_millis(50));
    }
    let run = |args: &[&str]| {
        assert_eq!(owned_window(), Some(hwnd));
        let mut command = Command::new(cli);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("SKYNET_")
                || key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("JARVIS_")
            {
                command.env_remove(key);
            }
        }
        command
            // A terminal window appearing for the CLI itself would steal focus.
            .creation_flags(CREATE_NO_WINDOW.0)
            .env("SKYNET_HOME", home.path())
            .args(args)
            .arg("--hwnd")
            .arg(hwnd.to_string())
            .output()
            .unwrap()
    };
    let dump = || run(&["uia", "dump", "--json"]);
    let snapshot = || {
        let tree: UiTree = serde_json::from_slice(&expect_success(dump())).unwrap();
        assert_eq!((tree.pid, tree.hwnd), (pid, hwnd));
        tree
    };
    let act = |line: &str| run(&["act", "--mode", "background", "--no-wait", line]);
    let tree = snapshot();
    let search = tree
        .nodes
        .iter()
        .find(|n| n.control_type == "edit" && n.name == "Search" && !n.is_password)
        .expect("Search edit");
    let background_act = |line: &str| {
        let front = foreground();
        assert_ne!(front, 0);
        assert_ne!(front, hwnd);
        expect_success(act(line));
        let after = foreground();
        assert_ne!(after, hwnd, "target became foreground during {line}");
        assert_eq!(after, front, "foreground changed during {line}");
    };
    background_act(&format!("set {} \"Jev\"", search.el));
    let tree = snapshot();
    assert!(
        tree.nodes
            .iter()
            .any(|n| n.name == "Search" && n.value.as_deref() == Some("Jev"))
    );
    let button = tree
        .nodes
        .iter()
        .find(|n| n.control_type == "button" && n.name == "Search")
        .expect("Search button");
    background_act(&format!("invoke {}", button.el));
    let tree = snapshot();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(state)?)?;
    assert_eq!(saved["results"], "Results for Jev");
    let password = tree
        .nodes
        .iter()
        .find(|n| n.control_type == "edit" && n.name == "Password")
        .expect("Password edit");
    assert!(password.is_password && password.value.is_none());
    // Command::output closes stdin. Never approve the credential confirmation.
    expect_refusal(
        act(&format!("set {} \"blocked\"", password.el)),
        "cancelled: credential entry",
    );
    expect_refusal(act(&format!("focus {}", password.el)), "protected field");
    configure("notepad.exe")?;
    expect_refusal(dump(), "private mode blocks this window");
    expect_refusal(
        act(&format!("set {} \"blocked\"", search.el)),
        "private mode blocks this window",
    );
    Ok(())
}
