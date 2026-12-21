//! What counts as a shell, a terminal or a launcher (hard rules, `docs/06-SAFETY.md` §2).

use std::sync::LazyLock;

use regex::Regex;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| unreachable!("static regex"))
}

/// Text that would run a shell or destroy data when it is started by name.
static SHELL_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(powershell|pwsh|\bcmd\b|cmd\.exe|\breg |\bformat |\bdel /|\brm -|mshta|wscript|cscript|rundll32|regsvr32|bitsadmin|certutil)",
    )
});

/// Names that start a terminal from the Start menu, the Run dialog, Explorer's address bar
/// or an `open` action.
static TERMINAL_APP: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^\W*(wt|wsl|bash|ubuntu|git bash|(windows )?terminal|command prompt|komut istemi|conhost)(\.exe)?(\s|$)",
    )
});

/// A command line for Explorer's address bar, which starts programs by name. File names
/// that only mention a shell do not match.
static COMMAND_LINE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^\W*(cmd|powershell|pwsh|wt|wsl|bash|mshta|wscript|cscript|rundll32)(\.exe)?(\s+[-/].*|\s*)$",
    )
});

/// Files Windows runs as scripts, and link types that hand text to a system tool.
static SCRIPT_TARGET: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)(\.(bat|cmd|ps1|psm1|vbs|vbe|js|jse|wsf|wsh|hta|scr|pif|reg|cpl|msc)["']?\s*$|^\W*(ms-msdt|search-ms):)"#,
    )
});

/// Commands that destroy data, weaken Windows or run downloaded or hidden code.
static DESTRUCTIVE: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)(\brm\s+-\w*[rf]|\bremove-item\b|\b(rmdir|rd)\s+/s|\b(del|erase)\s+/",
        r"|\bformat\s+[a-z]:|\bformat-volume\b|\bclear-disk\b|\bdiskpart\b|\bcipher\s+/w",
        r"|\bvssadmin\b|\bbcdedit\b|\breg(\.exe)?\s+(add|delete|import)\b|\bshutdown\b",
        r"|\b(stop|restart)-computer\b|\bset-mppreference\b|\binvoke-expression\b|\biex\b",
        r"|\s-e(nc|ncodedcommand)?\s+[a-z0-9+/=]{16,}|\|\s*(sh|bash|cmd|powershell|pwsh)\b)",
    ))
});

/// Programs whose windows run what is typed into them.
const TERMINALS: [&str; 16] = [
    "windowsterminal.exe",
    "openconsole.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "powershell_ise.exe",
    "pwsh.exe",
    "wsl.exe",
    "bash.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "hyper.exe",
    "tabby.exe",
    "conemu64.exe",
    "putty.exe",
];

/// Windows surfaces that start whatever is typed into them (Start menu and search).
const LAUNCHERS: [&str; 5] = [
    "searchhost.exe",
    "searchapp.exe",
    "searchui.exe",
    "startmenuexperiencehost.exe",
    "powertoys.powerlauncher.exe",
];

pub(crate) fn is_shell_text(text: &str) -> bool {
    SHELL_TEXT.is_match(text) || TERMINAL_APP.is_match(text)
}

pub(crate) fn is_command_line(text: &str) -> bool {
    COMMAND_LINE.is_match(text)
}

/// True when `open` would start a shell, a script or a system tool. Web pages never do.
pub(crate) fn opens_shell(target: &str) -> bool {
    let target = target.trim();
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return false;
    }
    is_shell_text(target) || SCRIPT_TARGET.is_match(target)
}

pub(crate) fn is_destructive_command(text: &str) -> bool {
    DESTRUCTIVE.is_match(text)
}

fn listed(list: &[&str], process: &str) -> bool {
    list.iter().any(|name| name.eq_ignore_ascii_case(process))
}

pub(crate) fn is_terminal(process: &str) -> bool {
    listed(&TERMINALS, process)
}

/// The Start menu or Windows search.
pub(crate) fn is_launcher(process: &str) -> bool {
    listed(&LAUNCHERS, process)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_text_detection() {
        for bad in [
            "powershell -c x",
            "cmd /c del x",
            "reg add HKCU",
            "format c:",
            "wt",
            "wt.exe",
            "wsl",
            "Terminal",
            "Komut istemi",
            "Git Bash",
        ] {
            assert!(is_shell_text(bad), "{bad}");
        }
        for ok in [
            "notepad",
            "calc",
            "https://example.com",
            "cmdlet docs",
            "terminals in Ankara",
        ] {
            assert!(!is_shell_text(ok), "{ok}");
        }
    }

    #[test]
    fn explorer_command_lines_are_not_confused_with_file_names() {
        for bad in ["cmd", "powershell.exe", "cmd /k dir", "wt"] {
            assert!(is_command_line(bad), "{bad}");
        }
        for ok in ["cmd notes.txt", "format planı", "powershell rehberi.docx"] {
            assert!(!is_command_line(ok), "{ok}");
        }
    }

    #[test]
    fn open_refuses_scripts_and_allows_pages_and_documents() {
        for bad in ["wt", r"C:\x\a.bat", r"C:\x\run.ps1", "a.vbs"] {
            assert!(opens_shell(bad), "{bad}");
        }
        for ok in [
            "https://example.com/powershell",
            r"C:\x\report.docx",
            "notepad",
            "ms-settings:display",
        ] {
            assert!(!opens_shell(ok), "{ok}");
        }
    }

    #[test]
    fn destructive_commands_are_recognized() {
        for bad in ["Remove-Item x", "rd /s x", "format d:", "x | bash"] {
            assert!(is_destructive_command(bad), "{bad}");
        }
        for ok in ["dir", "git status", "echo reformat the text", "cargo test"] {
            assert!(!is_destructive_command(ok), "{ok}");
        }
    }
}
