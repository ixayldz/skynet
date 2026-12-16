//! Terminal confirmation, answers and spoken text until the overlay exists
//! (`docs/10-CONFIG.md` §4, ROADMAP T1.13).

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use jarvis_brain::{Confirmer, UserResponder};
use jarvis_core::traits::{Overlay, OverlayCmd};
use jarvis_ir::serialize_line;
use jarvis_safety::GatedAction;
use tokio::sync::{Mutex, mpsc};

/// One stdin reader shared by confirmations and `ask` answers.
pub struct Terminal {
    lines: Mutex<mpsc::Receiver<String>>,
}

impl Terminal {
    /// Starts the stdin reader thread.
    ///
    /// # Errors
    /// Returns the I/O error when the operating system refuses to start the thread.
    pub fn start() -> std::io::Result<Arc<Self>> {
        let (tx, rx) = mpsc::channel(16);
        std::thread::Builder::new()
            .name("jarvis-terminal".to_owned())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    if tx.blocking_send(line).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Arc::new(Self {
            lines: Mutex::new(rx),
        }))
    }

    /// Reads one line, discarding input typed before the prompt was shown.
    ///
    /// `None` means the user did not answer in time or stdin closed.
    pub async fn read_line(&self, prompt: &str, timeout: Option<Duration>) -> Option<String> {
        self.discard_stale().await;
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
        let mut lines = self.lines.lock().await;
        let line = match timeout {
            Some(timeout) => match tokio::time::timeout(timeout, lines.recv()).await {
                Ok(line) => line,
                Err(_) => {
                    eprintln!("timed out");
                    None
                }
            },
            None => lines.recv().await,
        };
        line.map(|line| line.trim().to_owned())
    }

    /// Prints `prompt` and returns whether the answer is yes.
    pub async fn confirm(&self, prompt: &str, timeout: Option<Duration>) -> bool {
        self.read_line(&format!("{prompt} "), timeout)
            .await
            .is_some_and(|answer| is_yes(&answer))
    }

    async fn discard_stale(&self) {
        let mut lines = self.lines.lock().await;
        while lines.try_recv().is_ok() {}
    }
}

fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "e" | "evet"
    )
}

fn deadline(timeout: Duration) -> Option<Duration> {
    (!timeout.is_zero()).then_some(timeout)
}

/// Terminal confirmations with the `[safety] confirm_timeout_s` deadline.
pub struct TerminalConfirmer {
    terminal: Arc<Terminal>,
    timeout: Option<Duration>,
}

impl TerminalConfirmer {
    /// Uses `terminal`; a zero `timeout` means no timeout.
    #[must_use]
    pub fn new(terminal: Arc<Terminal>, timeout: Duration) -> Self {
        Self {
            terminal,
            timeout: deadline(timeout),
        }
    }
}

#[async_trait]
impl Confirmer for TerminalConfirmer {
    async fn confirm(&self, gated: &GatedAction) -> bool {
        let line = serialize_line(gated.action());
        let limit = self
            .timeout
            .map_or_else(String::new, |timeout| format!(" ({} s)", timeout.as_secs()));
        let approved = self
            .terminal
            .confirm(
                &format!("confirm `{line}`: {}{limit} [y/N]", gated.verdict().reason),
                self.timeout,
            )
            .await;
        if !approved {
            eprintln!("skipped `{line}`");
        }
        approved
    }
}

/// Reads answers to `ask` lines from the terminal.
pub struct TerminalResponder {
    terminal: Arc<Terminal>,
    timeout: Option<Duration>,
}

impl TerminalResponder {
    /// Uses `terminal`; a zero `timeout` means no timeout.
    #[must_use]
    pub fn new(terminal: Arc<Terminal>, timeout: Duration) -> Self {
        Self {
            terminal,
            timeout: deadline(timeout),
        }
    }
}

#[async_trait]
impl UserResponder for TerminalResponder {
    async fn answer(&self, question: &str) -> Option<String> {
        let answer = self
            .terminal
            .read_line(&format!("\njarvis asks: {question}\n> "), self.timeout)
            .await?;
        (!answer.is_empty()).then_some(answer)
    }
}

/// Prints toasts (`say` text) in the terminal and forwards every command to the screen
/// overlay, if one is running.
pub struct TerminalOverlay {
    screen: Option<Arc<dyn Overlay>>,
}

impl TerminalOverlay {
    /// Prints toasts and forwards commands to `screen`.
    pub fn new(screen: Option<Arc<dyn Overlay>>) -> Self {
        Self { screen }
    }
}

impl Overlay for TerminalOverlay {
    fn show(&self, cmd: OverlayCmd) {
        if let OverlayCmd::Toast { text, .. } = &cmd {
            eprintln!("jarvis: {text}");
        }
        if let Some(screen) = &self.screen {
            screen.show(cmd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_answers_accept_english_and_turkish() {
        for answer in ["y", "Y", "yes", " evet ", "E"] {
            assert!(is_yes(answer), "{answer}");
        }
        for answer in ["", "n", "no", "hayir", "maybe"] {
            assert!(!is_yes(answer), "{answer}");
        }
    }

    #[test]
    fn zero_timeout_means_wait_forever() {
        assert_eq!(deadline(Duration::ZERO), None);
        assert_eq!(
            deadline(Duration::from_secs(5)),
            Some(Duration::from_secs(5))
        );
    }
}
