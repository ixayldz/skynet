//! Test windows and the simulated person of `skynet eval`: isolated browsers, cleanup that
//! never touches windows the user had open, and scripted answers to confirmations.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use skynet_runtime::Confirmer;
use skynet_safety::GatedAction;
use skynet_uia::{ElementAction, SnapshotOptions, SnapshotTarget, Uia};

use crate::desktop::{close_window, top_windows};

/// How long a browser may take to close its windows before it is ended.
const CLOSE_WAIT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(100);
/// "Don't save" buttons, lowercase.
const DONT_SAVE: [&str; 4] = ["don't save", "don’t save", "kaydetme", "hayır"];

/// Whether `title` contains one of the `|`-separated texts.
pub(crate) fn title_matches(title: &str, pattern: &str) -> bool {
    let title = title.to_lowercase();
    pattern
        .split('|')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| title.contains(&p.to_lowercase()))
}

/// Answers confirmations like the person a task describes: yes to the rules in the task's
/// `approve` list, no to everything else.
#[derive(Default)]
pub(crate) struct ScriptedPerson {
    approve: Vec<String>,
    pub asked: AtomicU32,
    pub approved: AtomicU32,
}

impl ScriptedPerson {
    pub(crate) fn new(approve: &[String]) -> Self {
        Self {
            approve: approve.to_vec(),
            ..Self::default()
        }
    }
}

#[async_trait]
impl Confirmer for ScriptedPerson {
    async fn confirm(&self, gated: &GatedAction) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);
        let yes = gated
            .verdict()
            .rule_id
            .as_ref()
            .is_some_and(|id| self.approve.contains(id));
        if yes {
            self.approved.fetch_add(1, Ordering::Relaxed);
        }
        eprintln!(
            "   confirm {}: {}",
            gated.verdict().rule_id.as_deref().unwrap_or("-"),
            if yes { "yes" } else { "no" }
        );
        yes
    }
}

/// `launch chrome <page>` / `launch edge <page>`: the installed browser and arguments for a
/// separate, empty profile without network access, so the user's own browser is not involved.
pub(crate) fn browser(
    program: &str,
    args: &[String],
    tmp: &Path,
) -> Option<(PathBuf, Vec<String>)> {
    let relative = match program {
        "chrome" => r"Google\Chrome\Application\chrome.exe",
        "edge" => r"Microsoft\Edge\Application\msedge.exe",
        _ => return None,
    };
    let path = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| PathBuf::from(base).join(relative))
        .find(|path| path.is_file())?;
    let page = args.first()?.replace('\\', "/");
    let mut all: Vec<String> = [
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-background-mode",
        "--disable-component-update",
        "--disable-sync",
        "--disable-extensions",
        "--disable-default-apps",
        "--disable-backgrounding-occluded-windows",
        "--disable-features=CalculateNativeWinOcclusion",
        "--host-resolver-rules=MAP * ~NOTFOUND",
        "--proxy-server=http://127.0.0.1:1",
        "--force-renderer-accessibility=complete",
        "--window-size=1000,750",
    ]
    .map(str::to_owned)
    .to_vec();
    all.push(format!("--user-data-dir={}", tmp.join("browser").display()));
    all.push(format!("--app=file:///{page}"));
    Some((path, all))
}

/// Processes and windows a task opened; cleaned up on drop.
pub(crate) struct Teardown {
    pub uia: Uia,
    pub children: Vec<Child>,
    /// Windows with this title are closed, unless they existed before the task.
    pub close_title: Option<String>,
    /// Windows that were open before the task.
    pub before: Vec<isize>,
}

impl Teardown {
    /// A window that the task's cleanup would close, or its target search would pick, is
    /// already open and belongs to the user.
    pub(crate) fn conflict(&self, target: Option<&str>) -> bool {
        let patterns = [self.close_title.as_deref(), target];
        top_windows().iter().any(|window| {
            patterns
                .iter()
                .flatten()
                .any(|pattern| title_matches(&window.title, pattern))
        })
    }

    /// Asks the task's windows to close; returns those it asked.
    fn close_new_windows(&self) -> Vec<isize> {
        let pids: Vec<u32> = self.children.iter().map(Child::id).collect();
        let mut closed = Vec::new();
        for window in top_windows() {
            let named = self
                .close_title
                .as_deref()
                .is_some_and(|title| title_matches(&window.title, title));
            if !self.before.contains(&window.hwnd) && (named || pids.contains(&window.pid)) {
                close_window(window.hwnd);
                closed.push(window.hwnd);
            }
        }
        closed
    }

    /// Answers "save changes?" questions about test documents with "don't save". Ending the
    /// program instead would leave entries in Office's document recovery list.
    fn discard_changes(&self) {
        let pids: Vec<u32> = self.children.iter().map(Child::id).collect();
        for window in top_windows() {
            let ours = pids.contains(&window.pid) && !self.before.contains(&window.hwnd);
            if !ours {
                continue;
            }
            let Ok(tree) = self.uia.snapshot(
                SnapshotTarget::Window(window.hwnd),
                &SnapshotOptions::default(),
            ) else {
                continue;
            };
            let button = tree.nodes.iter().find(|node| {
                node.control_type == "button"
                    && DONT_SAVE.contains(&node.name.replace('&', "").to_lowercase().as_str())
            });
            if let Some(button) = button {
                let _ = self.uia.act(button.el, ElementAction::Invoke);
            }
        }
    }

    /// A started program still runs, or a closed window is still there. Store apps such as
    /// Calculator close their window a moment later, and the next attempt would take it for
    /// the user's window.
    fn running(&mut self, closed: &[isize]) -> bool {
        self.children
            .iter_mut()
            .any(|child| matches!(child.try_wait(), Ok(None)))
            || top_windows()
                .iter()
                .any(|window| closed.contains(&window.hwnd))
    }

    fn wait_for_exit(&mut self, closed: &[isize], limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while self.running(closed) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(POLL);
        }
        true
    }
}

impl Drop for Teardown {
    fn drop(&mut self) {
        let closed = self.close_new_windows();
        // A browser needs a moment to let go of its profile; apps with unsaved test text ask.
        if !self.wait_for_exit(&closed, CLOSE_WAIT / 2) {
            self.discard_changes();
            self.wait_for_exit(&closed, CLOSE_WAIT);
        }
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_patterns_are_case_insensitive_alternatives() {
        assert!(title_matches("Hesap Makinesi", "Calculator|hesap makinesi"));
        assert!(title_matches("note.txt - Notepad", "note.txt"));
        assert!(!title_matches("Skynet Fixture", "Calculator| "));
    }

    #[test]
    fn browsers_get_their_own_offline_profile() {
        assert!(browser("notepad.exe", &["a".into()], Path::new("t")).is_none());
        let Some((_, args)) = browser("chrome", &[r"C:\t\page.html".into()], Path::new(r"C:\t"))
        else {
            return; // Chrome is not installed here.
        };
        assert!(args.contains(&r"--user-data-dir=C:\t\browser".to_owned()));
        assert!(args.contains(&"--app=file:///C:/t/page.html".to_owned()));
        assert!(args.iter().any(|a| a.contains("~NOTFOUND")));
    }
}
