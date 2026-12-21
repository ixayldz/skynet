//! Fixed, single-chord navigation commands. Never type into a dialog whose focus is uncertain.
use std::sync::Arc;

use skynet_core::{config::Config, mode::Mode, obs::UiTree, paths::Paths};
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia, private_target};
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
    /// Move to A1 and verify cell focus (Excel'de A1'e git).
    #[value(alias = "excel-baslangic")]
    ExcelHome,
    /// Open Excel's Go To dialog.
    ExcelGoto,
    /// Move to the next Excel worksheet.
    ExcelNextSheet,
    /// Open Word's navigation pane.
    #[value(alias = "word-bul")]
    WordFind,
    /// Select the current Word document.
    WordSelectAll,
    /// Open Find in Edge, Chrome or Firefox.
    #[value(alias = "tarayici-bul")]
    BrowserFind,
    /// Focus the address bar.
    #[value(alias = "tarayici-adres")]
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
            Self::ExcelHome => (EXCEL, "keys ctrl+home"),
            Self::ExcelGoto => (EXCEL, "keys ctrl+g"),
            Self::ExcelNextSheet => (EXCEL, "keys ctrl+pagedown"),
            Self::WordFind => (WORD, "keys ctrl+f"),
            Self::WordSelectAll => (WORD, "keys ctrl+a"),
            Self::BrowserFind => (BROWSER, "keys ctrl+f"),
            Self::BrowserAddress => (BROWSER, "keys ctrl+l"),
            Self::BrowserNextTab => (BROWSER, "keys ctrl+tab"),
        }
    }

    fn expected(self) -> Option<&'static str> {
        match self {
            Self::ExcelHome => Some("A1"),
            Self::WordFind => Some("document search / belgede ara"),
            Self::BrowserFind => Some("page search / sayfada bul"),
            Self::BrowserAddress => Some("address bar / adres çubuğu"),
            _ => None,
        }
    }

    fn matches_focus(self, tree: &UiTree) -> bool {
        let Some(index) = tree.focus else {
            return false;
        };
        let Some(node) = tree.nodes.get(index) else {
            return false;
        };
        if !node.focused
            || node.is_password
            || node.offscreen
            || !node.enabled
            || tree.nodes.iter().filter(|n| n.focused).count() != 1
        {
            return false;
        }
        if matches!(self, Self::ExcelHome) {
            return node.control_type == "dataitem" && node.name.trim().eq_ignore_ascii_case("A1");
        }
        if node.control_type != "edit" {
            return false;
        }
        // A web page or embedded document may expose a lookalike search box.
        let mut depth = node.depth;
        for parent in tree.nodes[..index].iter().rev() {
            if parent.depth < depth {
                if parent.control_type == "document" {
                    return false;
                }
                depth = parent.depth;
            }
        }
        if depth != 0 || node.depth == 0 {
            return false;
        }
        let labels: &[&str] = match self {
            Self::WordFind => &[
                "search document",
                "find in document",
                "belgede ara",
                "belgede bul",
                "belgeyi ara",
            ],
            Self::BrowserFind => &[
                "find",
                "find in page",
                "find on page",
                "bul",
                "sayfada bul",
                "sayfada ara",
            ],
            Self::BrowserAddress => &[
                "address and search bar",
                "address bar",
                "search or enter address",
                "adres ve arama çubuğu",
                "adres çubuğu",
                "arama yapın veya adres girin",
            ],
            _ => return false,
        };
        labels.contains(&node.name.trim().to_lowercase().as_str())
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
    let verification = if args.drive && args.operation.expected().is_some() {
        let config = Config::load(&Paths::discover()?)?;
        let private = config
            .perception
            .private_mode
            .then_some(config.perception.private_app);
        Some((Uia::spawn()?, private))
    } else {
        None
    };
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
    )?;
    if let (Some((uia, private)), Some(expected)) = (verification, args.operation.expected()) {
        let window = SnapshotTarget::Window(target.0);
        anyhow::ensure!(
            foreground(apps) == Some(target)
                && private_target(window, private.as_deref()).is_some(),
            "shortcut sent, target changed or private"
        );
        let (tree, note) = skynet_runtime::private_filter(
            uia.snapshot(window, &SnapshotOptions::default())?,
            private.as_deref(),
        );
        anyhow::ensure!(
            note.is_none()
                && (tree.hwnd, tree.pid) == target
                && foreground(apps) == Some(target)
                && args.operation.matches_focus(&tree),
            "shortcut sent, focus unverified / odak doğrulanamadı ({expected})"
        );
        println!("verified / doğrulandı ({expected})");
    }
    Ok(())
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
    fn focus_requires_visible_unambiguous_native_control() {
        use skynet_core::{ir::ElRef, obs::UiNode};
        for (alias, role, label) in [
            ("excel-baslangic", "dataitem", "A1"),
            ("word-bul", "edit", "Belgede ara"),
            ("tarayici-bul", "edit", "Find in page"),
            ("tarayici-adres", "edit", "Adres ve arama çubuğu"),
        ] {
            let op = Cli::try_parse_from(["office", alias])
                .unwrap()
                .args
                .operation;
            let root = UiNode::new(ElRef::new(1).unwrap(), "window", "");
            let mut field = UiNode::new(ElRef::new(2).unwrap(), role, label);
            field.depth = 1;
            field.focused = true;
            let mut tree = UiTree {
                nodes: vec![root, field],
                focus: Some(1),
                ..UiTree::default()
            };
            assert!(op.matches_focus(&tree));
            tree.nodes[1].is_password = true;
            assert!(!op.matches_focus(&tree));
            tree.nodes[1].is_password = false;
            tree.nodes[0].focused = true;
            assert!(!op.matches_focus(&tree));
            tree.nodes[0].focused = false;
            tree.nodes[1].name.push('!');
            assert!(!op.matches_focus(&tree));
            tree.nodes[1].name.pop();
            if role == "edit" {
                tree.nodes[0].control_type = "document".into();
                assert!(!op.matches_focus(&tree));
            }
        }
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
