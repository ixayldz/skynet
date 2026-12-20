//! Fixed, single-chord navigation commands. Never type into a dialog whose focus is uncertain.
use std::sync::Arc;

use skynet_core::mode::Mode;
use skynet_uia::{SnapshotTarget, private_target};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::act::{ActArgs, scoped_act};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    #[arg(value_enum)]
    operation: Operation,
    /// Send the shortcut after the countdown. Defaults to a gated dry run.
    #[arg(long)]
    drive: bool,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Operation {
    /// Open Excel's Go To dialog.
    ExcelGoto,
    /// Move to the next Excel worksheet.
    ExcelNextSheet,
    /// Open Word's navigation pane.
    WordFind,
    /// Select the current Word document.
    WordSelectAll,
    /// Open Find in Edge, Chrome or Firefox.
    BrowserFind,
    /// Focus the address bar.
    BrowserAddress,
    /// Switch to the next tab.
    BrowserNextTab,
}

impl Operation {
    fn shortcut(self) -> (&'static [&'static str], &'static str) {
        const EXCEL: &[&str] = &["excel.exe"];
        const WORD: &[&str] = &["winword.exe"];
        const BROWSER: &[&str] = &["msedge.exe", "chrome.exe", "firefox.exe"];
        match self {
            Self::ExcelGoto => (EXCEL, "keys ctrl+g"),
            Self::ExcelNextSheet => (EXCEL, "keys ctrl+pagedown"),
            Self::WordFind => (WORD, "keys ctrl+f"),
            Self::WordSelectAll => (WORD, "keys ctrl+a"),
            Self::BrowserFind => (BROWSER, "keys ctrl+f"),
            Self::BrowserAddress => (BROWSER, "keys ctrl+l"),
            Self::BrowserNextTab => (BROWSER, "keys ctrl+tab"),
        }
    }
}

fn foreground(apps: &[&str]) -> Option<(isize, u32)> {
    let SnapshotTarget::Window(hwnd) = apps
        .iter()
        .find_map(|app| private_target(SnapshotTarget::Foreground, Some(app)))?
    else {
        return None;
    };
    let mut pid = 0;
    // SAFETY: Only queries the current window owner, with a valid output pointer.
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
    (pid != 0).then_some((hwnd, pid))
}

pub(crate) fn run(args: Args) -> anyhow::Result<()> {
    let (apps, line) = args.operation.shortcut();
    eprintln!("Focus {} for {line}", apps.join(" or "));
    crate::countdown(3);
    let target = foreground(apps)
        .ok_or_else(|| anyhow::anyhow!("foreground application does not match this command"))?;
    scoped_act(
        &ActArgs {
            line,
            hwnd: Some(target.0),
            no_wait: true,
            mode: if args.drive {
                Mode::Drive
            } else {
                Mode::DryRun
            },
            yes: false,
        },
        Arc::new(move || foreground(apps) != Some(target)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{Parser, ValueEnum};

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    #[test]
    fn shortcuts_are_single_gated_key_actions_and_drive_is_explicit() {
        for operation in Operation::value_variants() {
            let value = operation.to_possible_value().unwrap();
            assert!(
                !Cli::try_parse_from(["office", value.get_name()])
                    .unwrap()
                    .args
                    .drive
            );
            assert!(
                Cli::try_parse_from(["office", value.get_name(), "--drive"])
                    .unwrap()
                    .args
                    .drive
            );
            let (apps, line) = operation.shortcut();
            assert!(!apps.is_empty());
            assert!(matches!(
                crate::act::parse_act_line(line),
                Ok(skynet_core::ir::Action::Keys { .. })
            ));
        }
        assert!(Cli::try_parse_from(["office", "keys", "ctrl+s"]).is_err());
    }
}
