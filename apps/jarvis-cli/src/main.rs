//! `jarvis` command-line interface.

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use jarvis_capture::{CaptureError, CaptureOptions, CaptureTarget, capture_once};
use jarvis_core::config::PointerTolerance;
use jarvis_core::ir::{Action, ElRef, Key, MouseButton, ObsId, Point};
use jarvis_core::mode::Mode;
use jarvis_core::obs::{RenderOptions, render_observation};
use jarvis_guard::Guard;
use jarvis_input::{Injector, InputError};
use jarvis_uia::{ActOutcome, ElementAction, SnapshotOptions, SnapshotTarget, Uia, UiaError};
use tokio::sync::broadcast;

mod doctor;

/// Jarvis: a fast, model-agnostic voice + screen agent for Windows.
#[derive(Debug, Parser)]
#[command(name = "jarvis", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check the environment (Windows build, DPI, hooks, UI Automation, capture, config, keys).
    Doctor,
    /// UI Automation commands.
    Uia {
        #[command(subcommand)]
        command: UiaCommand,
    },
    /// Raw input injection commands (after a 3 s countdown).
    Input {
        #[command(subcommand)]
        command: InputCommand,
    },
    /// Low-level input hook diagnostics.
    Guard {
        #[command(subcommand)]
        command: GuardCommand,
    },
    /// Snapshot the target window and run one element action line from the line grammar.
    Act {
        /// Action line in the Jarvis line grammar, e.g. `set e4 "deneme"` or `invoke e25`.
        line: String,
        /// Window handle to target instead of the foreground window (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Skip the 3 s countdown before snapshotting.
        #[arg(long)]
        no_wait: bool,
    },
    /// Capture one screen frame, print timings and optionally save it as JPEG.
    Capture {
        /// Write the captured frame as JPEG to this path.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Capture the foreground window instead of the primary monitor.
        #[arg(long)]
        window: bool,
        /// Window handle to capture instead of the primary monitor (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd, conflicts_with = "window")]
        hwnd: Option<isize>,
        /// Skip the 3 s countdown before capturing.
        #[arg(long)]
        no_wait: bool,
    },
}

/// A bad command line or action line (exit code 2).
#[derive(Debug)]
struct UsageError(String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// An environment problem (exit code 3) that is not a specific platform error.
#[derive(Debug)]
struct EnvironmentError(String);

impl fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EnvironmentError {}

#[derive(Debug, Subcommand)]
enum UiaCommand {
    /// Snapshot a window after a 3 s countdown and print the observation text.
    Dump {
        /// Window handle to snapshot instead of the foreground window (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Print the raw UI tree as JSON instead of the observation text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum InputCommand {
    /// Type Unicode text into the focused control (\n, \t and \\ escapes are interpreted).
    Type {
        /// Text to type.
        text: String,
    },
    /// Press a key chord such as ctrl+shift+t or enter.
    Keys {
        /// Keys joined by '+' (e.g. ctrl+shift+t).
        chord: String,
    },
    /// Click the left mouse button at a physical screen coordinate.
    Click {
        /// Physical screen x coordinate.
        x: i32,
        /// Physical screen y coordinate.
        y: i32,
    },
}

#[derive(Debug, Subcommand)]
enum GuardCommand {
    /// Print live low-level hook events; Esc twice within 1 s prints KILL.
    Test,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // All coordinates are physical pixels (`docs/05-WINDOWS-PLATFORM.md` §0); without this,
    // UIA bounds, input coordinates and captured frames disagree on scaled displays.
    let dpi = jarvis_capture::enable_per_monitor_dpi_awareness().map_err(|err| err.to_string());
    if let (Err(err), false) = (&dpi, matches!(cli.command, Some(Command::Doctor))) {
        eprintln!("warning: {err}");
    }
    if matches!(cli.command, Some(Command::Doctor)) {
        let checks = doctor::run_all(dpi);
        println!("{}", doctor::render(&checks));
        return ExitCode::from(doctor::exit_code(&checks));
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            let code = if err.downcast_ref::<UsageError>().is_some() {
                2
            } else if err.downcast_ref::<UiaError>().is_some()
                || err.downcast_ref::<InputError>().is_some()
                || err.downcast_ref::<CaptureError>().is_some()
                || err.downcast_ref::<EnvironmentError>().is_some()
            {
                3
            } else {
                1
            };
            ExitCode::from(code)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Some(Command::Uia {
            command: UiaCommand::Dump { hwnd, json },
        }) => uia_dump(hwnd, json),
        Some(Command::Input { command }) => match command {
            InputCommand::Type { text } => input_type(&text),
            InputCommand::Keys { chord } => input_keys(&chord),
            InputCommand::Click { x, y } => input_click(x, y),
        },
        Some(Command::Guard {
            command: GuardCommand::Test,
        }) => guard_test(),
        Some(Command::Act {
            line,
            hwnd,
            no_wait,
        }) => act(&line, hwnd, no_wait),
        Some(Command::Capture {
            out,
            window,
            hwnd,
            no_wait,
        }) => capture(out, window, hwnd, no_wait),
        Some(Command::Doctor) => Ok(()),
        None => Ok(()),
    }
}

/// Chooses what `jarvis capture` captures: `--hwnd`, then `--window`, else the primary
/// monitor.
fn capture_target(window: bool, hwnd: Option<isize>) -> CaptureTarget {
    match hwnd {
        Some(hwnd) => CaptureTarget::Window(hwnd),
        None if window => CaptureTarget::ForegroundWindow,
        None => CaptureTarget::PrimaryMonitor,
    }
}

fn capture(
    out: Option<PathBuf>,
    window: bool,
    hwnd: Option<isize>,
    no_wait: bool,
) -> anyhow::Result<()> {
    if !no_wait {
        countdown(3);
    }
    let target = capture_target(window, hwnd);
    let started = Instant::now();
    let captured = capture_once(target, CaptureOptions::default(), Duration::from_secs(5))?;
    let first_frame_ms = started.elapsed().as_secs_f64() * 1000.0;
    let frame = &captured.frame;
    let stats = captured.stats;
    if let Some(path) = &out {
        std::fs::write(path, &frame.jpeg)?;
        println!(
            "ok: wrote {} ({}x{} from {}x{}, {} bytes, jpeg quality {})",
            path.display(),
            frame.width,
            frame.height,
            stats.source_width,
            stats.source_height,
            frame.jpeg.len(),
            CaptureOptions::default().jpeg_quality
        );
    } else {
        println!(
            "ok: captured {}x{} from {}x{} ({} bytes, not saved)",
            frame.width,
            frame.height,
            stats.source_width,
            stats.source_height,
            frame.jpeg.len()
        );
    }
    println!(
        "timing: grab {:.2} ms, prepare {:.2} ms, encode {:.2} ms, total {:.2} ms (session startup + first frame {:.1} ms)",
        stats.grab_ms, stats.prepare_ms, stats.encode_ms, stats.total_ms, first_frame_ms
    );
    Ok(())
}

fn resolve_act(line: &str) -> anyhow::Result<(ElRef, ElementAction)> {
    let action = match jarvis_ir::parse_line(1, line) {
        Ok(Some(action)) => action,
        Ok(None) => {
            return Err(UsageError(
                "the action line is empty or a comment; nothing to do".to_owned(),
            )
            .into());
        }
        Err(err) => return Err(UsageError(err.to_string()).into()),
    };
    ElementAction::from_ir(&action).ok_or_else(|| {
        UsageError(format!(
            "`{line}` is not an element action; `jarvis act` supports invoke, set, focus, toggle, expand, collapse, select and `scroll eN dx dy`"
        ))
        .into()
    })
}

fn act(line: &str, hwnd: Option<isize>, no_wait: bool) -> anyhow::Result<()> {
    let (el, element_action) = resolve_act(line)?;
    if !no_wait {
        countdown(3);
    }
    let uia = Uia::spawn()?;
    let target = hwnd.map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
    let started = Instant::now();
    let tree = uia.snapshot(target, &SnapshotOptions::default())?;
    eprintln!(
        "snapshot: {:.1} ms ({} nodes)",
        started.elapsed().as_secs_f64() * 1000.0,
        tree.nodes.len()
    );
    if !tree.nodes.iter().any(|node| node.el == el) {
        anyhow::bail!(
            "element {el} is not in the current observation ({} nodes); run `jarvis uia dump` to see the current numbering",
            tree.nodes.len()
        );
    }
    let name = element_action.name();
    match uia.act(el, element_action) {
        Ok(ActOutcome::Ok) => {
            println!("ok: {name} {el}");
            Ok(())
        }
        Ok(ActOutcome::Stale(reason)) => {
            anyhow::bail!("stale: {el} {reason}; re-observe before acting")
        }
        Ok(ActOutcome::Unsupported) => {
            anyhow::bail!("unsupported: {el} has no UI Automation pattern for `{name}`")
        }
        Err(UiaError::UnknownElement(el)) => {
            anyhow::bail!("element {el} is not in the current observation")
        }
        Err(UiaError::PasswordField(el)) => anyhow::bail!("refusing to set password field {el}"),
        Err(err) => Err(err.into()),
    }
}

fn guard_test() -> anyhow::Result<()> {
    let guard = Guard::start(PointerTolerance::Normal);
    let status = guard.status().clone();
    if !status.is_healthy() {
        return Err(EnvironmentError(format!("guard hooks failed to install: {status}")).into());
    }
    let mut events = guard.subscribe();
    println!("guard {status}; Esc twice within 1 s triggers KILL (Ctrl+C to stop)");
    loop {
        match events.blocking_recv() {
            Ok(event) => println!("{event}"),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                eprintln!("warning: {skipped} guard events were dropped");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

fn input_type(text: &str) -> anyhow::Result<()> {
    let text = unescape(text);
    countdown(3);
    let mut injector = Injector::new();
    injector.type_text(&text)?;
    eprintln!("typed {} characters", text.chars().count());
    Ok(())
}

fn input_keys(chord: &str) -> anyhow::Result<()> {
    let keys = parse_chord(chord)?;
    countdown(3);
    let mut injector = Injector::new();
    injector.keys(&keys)?;
    eprintln!("sent key chord ({} keys)", keys.len());
    Ok(())
}

fn input_click(x: i32, y: i32) -> anyhow::Result<()> {
    countdown(3);
    let mut injector = Injector::new();
    injector.click(Point::new(x, y), MouseButton::Left, 1)?;
    eprintln!("clicked ({x}, {y})");
    Ok(())
}

/// Parses a chord with the Action IR grammar (`keys <chord>`), so the CLI accepts exactly
/// what models may send (including `ctrl++`).
fn parse_chord(text: &str) -> anyhow::Result<Vec<Key>> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Err(UsageError(format!("invalid key chord `{text}`")).into());
    }
    match jarvis_ir::parse_line(1, &format!("keys {text}")) {
        Ok(Some(Action::Keys { chord })) => Ok(chord),
        Ok(_) => Err(UsageError(format!("invalid key chord `{text}`")).into()),
        Err(err) => Err(UsageError(err.reason).into()),
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn uia_dump(hwnd: Option<isize>, json: bool) -> anyhow::Result<()> {
    countdown(3);
    let uia = Uia::spawn()?;
    let target = hwnd.map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
    let started = Instant::now();
    let tree = uia.snapshot(target, &SnapshotOptions::default())?;
    let elapsed = started.elapsed();
    eprintln!(
        "snapshot: {:.1} ms ({} nodes)",
        elapsed.as_secs_f64() * 1000.0,
        tree.nodes.len()
    );
    if json {
        println!("{}", serde_json::to_string_pretty(&tree)?);
    } else {
        let opts = RenderOptions::new(ObsId(1), Mode::Background);
        println!("{}", render_observation(&tree, &opts));
    }
    Ok(())
}

fn countdown(seconds: u64) {
    for remaining in (1..=seconds).rev() {
        eprintln!("starting in {remaining}s...");
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn parse_hwnd(text: &str) -> Result<isize, String> {
    let parsed = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        text.parse::<u64>()
    };
    let value = parsed.map_err(|_| format!("invalid window handle `{text}`"))?;
    isize::try_from(value).map_err(|_| format!("window handle `{text}` is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decimal_and_hex_window_handles() {
        assert_eq!(parse_hwnd("1234"), Ok(1234));
        assert_eq!(parse_hwnd("0x4D2"), Ok(1234));
        assert_eq!(parse_hwnd("0Xff"), Ok(255));
    }

    #[test]
    fn rejects_invalid_window_handles() {
        assert!(parse_hwnd("").is_err());
        assert!(parse_hwnd("0x").is_err());
        assert!(parse_hwnd("12zz").is_err());
        assert!(parse_hwnd("-1").is_err());
    }

    #[test]
    fn parses_chords_into_keys() {
        assert_eq!(
            parse_chord("ctrl+shift+t").unwrap(),
            vec![Key::Ctrl, Key::Shift, Key::Char('t')]
        );
        assert_eq!(parse_chord("enter").unwrap(), vec![Key::Enter]);
        assert_eq!(parse_chord("+").unwrap(), vec![Key::Char('+')]);
        assert!(parse_chord("").is_err());
        assert!(parse_chord("ctrl+").is_err());
        assert!(parse_chord("ctrl+notakey").is_err());
        assert_eq!(
            parse_chord("ctrl++").unwrap(),
            vec![Key::Ctrl, Key::Char('+')]
        );
        assert!(parse_chord("ctrl # x").is_err());
    }

    #[test]
    fn unescapes_newline_tab_and_backslash() {
        assert_eq!(unescape(r"a\nb\tc\\d"), "a\nb\tc\\d");
        assert_eq!(unescape(r"\x"), r"\x");
        assert_eq!(unescape("düz"), "düz");
    }

    #[test]
    fn resolves_element_action_lines() {
        let (el, action) = resolve_act(r#"set e4 "deneme""#).unwrap();
        assert_eq!(el, ElRef::new(4).unwrap());
        assert_eq!(
            action,
            ElementAction::Set {
                text: "deneme".to_owned()
            }
        );
        let (el, action) = resolve_act("scroll e7 0 -3").unwrap();
        assert_eq!(el, ElRef::new(7).unwrap());
        assert_eq!(action, ElementAction::Scroll { dx: 0, dy: -3 });
        let (el, action) = resolve_act("invoke e25").unwrap();
        assert_eq!(el, ElRef::new(25).unwrap());
        assert_eq!(action, ElementAction::Invoke);
    }

    #[test]
    fn capture_target_prefers_hwnd_then_window_then_monitor() {
        assert_eq!(capture_target(false, None), CaptureTarget::PrimaryMonitor);
        assert_eq!(capture_target(true, None), CaptureTarget::ForegroundWindow);
        assert_eq!(capture_target(false, Some(42)), CaptureTarget::Window(42));
        assert_eq!(capture_target(true, Some(42)), CaptureTarget::Window(42));
    }

    #[test]
    fn rejects_non_element_and_malformed_lines_as_usage_errors() {
        for line in [
            "click 1 2",
            "keys enter",
            "",
            "# note",
            "invoke e0",
            "clik e1",
        ] {
            let err = resolve_act(line).expect_err(line);
            assert!(
                err.downcast_ref::<UsageError>().is_some(),
                "{line}: {err:#}"
            );
        }
    }
}
