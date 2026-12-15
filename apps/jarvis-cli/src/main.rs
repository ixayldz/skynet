//! `jarvis` command-line interface.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use jarvis_core::ir::ObsId;
use jarvis_core::mode::Mode;
use jarvis_core::obs::{RenderOptions, render_observation};
use jarvis_uia::{SnapshotOptions, SnapshotTarget, Uia, UiaError};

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
}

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

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            if err.downcast_ref::<UiaError>().is_some() {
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
        None => Ok(()),
    }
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
}
