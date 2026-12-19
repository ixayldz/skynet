//! Compiled-in hard rules (`docs/06-SAFETY.md` §2) and helpers shared by the gate.
//!
//! Hard rules cannot be disabled by settings or user policy.

use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use skynet_core::ir::{Action, Key};

/// Runaway protection: at most this many acting actions per task.
pub const MAX_ACTIONS_PER_TASK: u32 = 200;
/// Runaway protection: at most this many acting actions per second.
pub const MAX_ACTIONS_PER_SECOND: usize = 20;

/// After `keys win+r`, this many following acting actions are checked for shell commands.
const RUN_DIALOG_WINDOW: u8 = 5;

/// Processes Skynet must never act on (UAC, credential prompts, logon, Windows Security).
const PROTECTED_PROCESSES: [&str; 4] = [
    "consent.exe",
    "credentialuibroker.exe",
    "logonui.exe",
    "sechealthui.exe",
];

static PROTECTED_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(windows security|windows güvenliği|user account control|kullanıcı hesabı denetimi)$")
        .unwrap_or_else(|_| unreachable!("static regex"))
});

/// Text that would run a shell or destroy data when typed into the Run dialog.
static SHELL_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(powershell|pwsh|\bcmd\b|cmd\.exe|\breg |\bformat |\bdel /|\brm -|mshta|wscript|cscript|rundll32|regsvr32|bitsadmin|certutil)",
    )
    .unwrap_or_else(|_| unreachable!("static regex"))
});

/// Titles of the Win+R Run dialog (English, Turkish).
static RUN_DIALOG_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(run|çalıştır)$").unwrap_or_else(|_| unreachable!("static regex"))
});

/// True for actions that change something on the computer.
///
/// The non-acting ops are exactly what Guide mode may use: overlay drawing, speech,
/// questions, notes, waiting, looking and finishing.
#[must_use]
pub fn is_acting(action: &Action) -> bool {
    !matches!(
        action,
        Action::Point { .. }
            | Action::Circle { .. }
            | Action::Arrow { .. }
            | Action::Highlight { .. }
            | Action::Clear
            | Action::Say { .. }
            | Action::Ask { .. }
            | Action::Look { .. }
            | Action::Note { .. }
            | Action::Done { .. }
            | Action::Fail { .. }
            | Action::Wait { .. }
    )
}

/// Chord as policy text: lowercase key names joined by `+` (e.g. `shift+delete`).
#[must_use]
pub(crate) fn chord_text(chord: &[Key]) -> String {
    chord
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("+")
}

/// True when the action targets a protected system surface.
pub(crate) fn is_protected_target(process_name: &str, window_title: &str) -> bool {
    let process = process_name.to_ascii_lowercase();
    PROTECTED_PROCESSES.contains(&process.as_str()) || PROTECTED_TITLE.is_match(window_title.trim())
}

pub(crate) fn is_shell_text(text: &str) -> bool {
    SHELL_TEXT.is_match(text)
}

pub(crate) fn is_run_dialog(window_title: &str) -> bool {
    RUN_DIALOG_TITLE.is_match(window_title.trim())
}

/// Counts acting actions per task and per second.
#[derive(Debug, Default)]
pub(crate) struct RateGuard {
    total: u32,
    recent: VecDeque<Instant>,
}

impl RateGuard {
    pub(crate) fn reset(&mut self) {
        self.total = 0;
        self.recent.clear();
    }

    /// Records one acting action at `now`; returns the runaway reason when a limit is crossed.
    pub(crate) fn record(&mut self, now: Instant) -> Option<String> {
        self.total = self.total.saturating_add(1);
        while self
            .recent
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(1))
        {
            self.recent.pop_front();
        }
        self.recent.push_back(now);
        if self.total > MAX_ACTIONS_PER_TASK {
            return Some(format!(
                "more than {MAX_ACTIONS_PER_TASK} actions in one task; stopped as a runaway"
            ));
        }
        if self.recent.len() > MAX_ACTIONS_PER_SECOND {
            return Some(format!(
                "more than {MAX_ACTIONS_PER_SECOND} actions per second; stopped as a runaway"
            ));
        }
        None
    }
}

/// Tracks whether the Run dialog may be open after `keys win+r`.
#[derive(Debug, Default)]
pub(crate) struct RunDialogWatch {
    remaining: u8,
}

impl RunDialogWatch {
    pub(crate) fn reset(&mut self) {
        self.remaining = 0;
    }

    /// Updates the watch for one acting action; returns true when it opens the Run dialog.
    pub(crate) fn observe(&mut self, action: &Action) -> bool {
        if let Action::Keys { chord } = action {
            if chord_text(chord) == "win+r" {
                self.remaining = RUN_DIALOG_WINDOW;
                return true;
            }
        }
        self.remaining = self.remaining.saturating_sub(1);
        false
    }

    pub(crate) fn armed(&self) -> bool {
        self.remaining > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_guard_limits_per_second_and_per_task() {
        let mut guard = RateGuard::default();
        let start = Instant::now();
        for _ in 0..MAX_ACTIONS_PER_SECOND {
            assert_eq!(guard.record(start), None);
        }
        assert!(guard.record(start).is_some(), "21st action in one second");

        let mut guard = RateGuard::default();
        for i in 0..MAX_ACTIONS_PER_TASK {
            let at = start + Duration::from_millis(u64::from(i) * 100);
            assert_eq!(guard.record(at), None, "action {i}");
        }
        assert!(guard.record(start + Duration::from_secs(100)).is_some());
        guard.reset();
        assert_eq!(guard.record(start + Duration::from_secs(200)), None);
    }

    #[test]
    fn protected_targets() {
        assert!(is_protected_target("consent.exe", ""));
        assert!(is_protected_target(
            "CredentialUIBroker.exe",
            "Windows Security"
        ));
        assert!(is_protected_target("explorer.exe", "Windows Güvenliği"));
        assert!(!is_protected_target("notepad.exe", "Untitled - Notepad"));
    }

    #[test]
    fn shell_text_detection() {
        for bad in [
            "powershell -c x",
            "cmd /c del x",
            "reg add HKCU",
            "format c:",
            "rm -rf /",
        ] {
            assert!(is_shell_text(bad), "{bad}");
        }
        for ok in ["notepad", "calc", "https://example.com", "cmdlet docs"] {
            assert!(!is_shell_text(ok), "{ok}");
        }
    }

    #[test]
    fn run_dialog_watch_expires() {
        let mut watch = RunDialogWatch::default();
        assert!(watch.observe(&Action::Keys {
            chord: vec![Key::Win, Key::Char('r')]
        }));
        assert!(watch.armed());
        for _ in 0..RUN_DIALOG_WINDOW {
            watch.observe(&Action::Clear);
        }
        assert!(!watch.armed());
    }
}
