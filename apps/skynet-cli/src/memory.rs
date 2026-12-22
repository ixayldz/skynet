//! What the last task was about, so the next sentence can refer to it ("do it again for
//! Mehmet"; `docs/07-BRAIN.md` §10). Kept in this process only, for ten minutes.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use skynet_brain::TaskOutcome;
use skynet_core::mode::Mode;
use skynet_core::redact::redact;

const KEPT: Duration = Duration::from_secs(600);
const MAX_CHARS: usize = 600;

static LAST: Mutex<Option<(Instant, String)>> = Mutex::new(None);

/// The last task, if it ended within ten minutes.
pub fn recall() -> Option<String> {
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    fresh(last.as_ref(), Instant::now())
}

fn fresh(last: Option<&(Instant, String)>, now: Instant) -> Option<String> {
    last.filter(|(at, _)| now.saturating_duration_since(*at) < KEPT)
        .map(|(_, text)| text.clone())
}

/// Remembers how `task` ended, instead of the task before it.
pub fn remember(task: &str, mode: Mode, outcome: &TaskOutcome) {
    let text = describe(task, mode, outcome);
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), text));
}

fn describe(task: &str, mode: Mode, outcome: &TaskOutcome) -> String {
    let result = match outcome {
        TaskOutcome::Done { summary, .. } if mode == Mode::DryRun => {
            format!("only simulated, nothing was changed: {summary}")
        }
        TaskOutcome::Done {
            summary,
            verified: true,
        } => format!("done: {summary}"),
        TaskOutcome::Done { summary, .. } => format!("not verified: {summary}"),
        TaskOutcome::Failed { reason } => format!("failed: {reason}"),
        TaskOutcome::NeedsUser { question } => {
            format!("ended with this question to the user: {question}")
        }
        TaskOutcome::Stopped => "the user stopped it".to_owned(),
    };
    let short = |text: &str| redact(text).chars().take(MAX_CHARS).collect::<String>();
    format!("request: {}\nresult: {}", short(task), short(&result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_the_result_honestly_and_without_keys() {
        let done = TaskOutcome::Done {
            summary: "Ayşe'ye yazıldı".to_owned(),
            verified: true,
        };
        assert_eq!(
            describe("Ayşe'ye yaz", Mode::Background, &done),
            "request: Ayşe'ye yaz\nresult: done: Ayşe'ye yazıldı"
        );
        assert!(describe("x", Mode::DryRun, &done).contains("only simulated"));
        let key = "sk-abcdefghijklmnopqrstuvwxyz123456";
        assert!(!describe(key, Mode::Drive, &TaskOutcome::Stopped).contains(key));
    }

    #[test]
    fn forgets_after_ten_minutes() {
        let at = Instant::now();
        let last = (at, "request: x".to_owned());
        assert!(fresh(Some(&last), at + Duration::from_secs(599)).is_some());
        assert!(fresh(Some(&last), at + Duration::from_secs(600)).is_none());
        assert!(fresh(None, at).is_none());
    }
}
