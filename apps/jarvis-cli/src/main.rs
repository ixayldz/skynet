//! `jarvis` command-line interface.

use std::fmt;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use jarvis_core::config::PointerTolerance;
use jarvis_core::ir::{Key, MouseButton, ObsId, Point};
use jarvis_core::mode::Mode;
use jarvis_core::obs::{RenderOptions, render_observation};
use jarvis_guard::Guard;
use jarvis_input::{Injector, InputError};
use jarvis_uia::{SnapshotOptions, SnapshotTarget, Uia, UiaError};
use tokio::sync::broadcast;

/// Jarvis: a fast, model-agnostic voice + screen agent for Windows.
#[derive(Debug, Parser)]
#[command(name = "jarvis", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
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
}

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
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            let environment_error = err.downcast_ref::<UiaError>().is_some()
                || err.downcast_ref::<InputError>().is_some()
                || err.downcast_ref::<EnvironmentError>().is_some();
            if environment_error {
                ExitCode::from(3)
            } else {
                ExitCode::FAILURE
            }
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
        None => Ok(()),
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

fn parse_chord(text: &str) -> anyhow::Result<Vec<Key>> {
    if text.is_empty() {
        anyhow::bail!("the key chord is empty");
    }
    if text == "+" {
        return Ok(vec![Key::Char('+')]);
    }
    let mut keys = Vec::new();
    for part in text.split('+') {
        if part.is_empty() {
            anyhow::bail!("invalid key chord `{text}`");
        }
        keys.push(part.parse::<Key>()?);
    }
    Ok(keys)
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
    }

    #[test]
    fn unescapes_newline_tab_and_backslash() {
        assert_eq!(unescape(r"a\nb\tc\\d"), "a\nb\tc\\d");
        assert_eq!(unescape(r"\x"), r"\x");
        assert_eq!(unescape("düz"), "düz");
    }
}
