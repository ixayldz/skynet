//! Questions of the planner (`ask`) answered by voice, or by terminal where there is one.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use skynet_brain::{Speaker, UserResponder};
use skynet_core::traits::{Overlay, OverlayCmd, ToastKind};
use tokio::sync::oneshot;

use crate::terminal::Terminal;

/// How long a spoken session waits for an answer before the task ends with the question.
pub(crate) const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// The open question of a voice session. The next thing the person says answers it.
#[derive(Default)]
pub(crate) struct AskHub {
    pending: Mutex<Option<oneshot::Sender<String>>>,
    asked_at: Mutex<Option<std::time::Instant>>,
}

impl AskHub {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<oneshot::Sender<String>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_waiting(&self) -> bool {
        self.slot().as_ref().is_some_and(|open| !open.is_closed())
    }

    /// When the open question was asked.
    pub(crate) fn waiting_since(&self) -> Option<std::time::Instant> {
        let at = *self.asked_at.lock().unwrap_or_else(PoisonError::into_inner);
        at.filter(|_| self.is_waiting())
    }

    /// Answers the open question; `false` when there is none.
    pub(crate) fn answer(&self, text: &str) -> bool {
        let open = self.slot().take();
        open.is_some_and(|open| open.send(text.trim().to_owned()).is_ok())
    }

    fn open(&self) -> oneshot::Receiver<String> {
        let (tx, rx) = oneshot::channel();
        *self.slot() = Some(tx);
        *self.asked_at.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(std::time::Instant::now());
        rx
    }
}

/// Shows and speaks the question, then takes the first answer.
pub(crate) struct SpokenResponder {
    pub hub: Arc<AskHub>,
    /// Also answers when there is a terminal (`skynet listen`).
    pub terminal: Option<Arc<Terminal>>,
    pub overlay: Arc<dyn Overlay>,
    pub speaker: Option<Arc<dyn Speaker>>,
    /// The panel's activity list.
    pub updates: Option<std::sync::mpsc::Sender<String>>,
    pub turkish: bool,
    /// The microphone is open, so no key is needed to answer.
    pub hands_free: bool,
    pub wait: Duration,
}

#[async_trait]
impl UserResponder for SpokenResponder {
    async fn answer(&self, question: &str) -> Option<String> {
        let spoken = self.hub.open();
        self.overlay.show(OverlayCmd::Toast {
            text: question.to_owned(),
            kind: ToastKind::Info,
        });
        if let Some(speaker) = &self.speaker {
            speaker.speak(question);
        }
        if let Some(updates) = &self.updates {
            let how = match (self.turkish, self.hands_free) {
                (true, true) => "Yanıtı söyleyin.",
                (true, false) => "Yanıt için konuşma tuşunu basılı tutup söyleyin.",
                (false, true) => "Say the answer.",
                (false, false) => "Hold the talk key and say the answer.",
            };
            let title = if self.turkish { "Soru" } else { "Question" };
            let _ = updates.send(format!("{title}: {question}\n{how}"));
        }
        let typed = async {
            match &self.terminal {
                Some(terminal) => {
                    let prompt =
                        format!("\nskynet asks: {question} (type or hold the talk key)\n> ");
                    match terminal.read_line(&prompt, None).await {
                        Some(line) if !line.is_empty() => Some(line),
                        // Closed or empty input does not answer; the voice still can.
                        _ => std::future::pending().await,
                    }
                }
                None => std::future::pending().await,
            }
        };
        let answer = tokio::select! {
            spoken = spoken => spoken.ok(),
            typed = typed => typed,
            () = tokio::time::sleep(self.wait) => None,
        };
        self.hub.slot().take();
        answer.filter(|text| !text.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use skynet_core::fakes::FakeOverlay;

    use super::*;

    fn responder(hub: &Arc<AskHub>, wait: Duration) -> SpokenResponder {
        SpokenResponder {
            hub: Arc::clone(hub),
            terminal: None,
            overlay: Arc::new(FakeOverlay::new()),
            speaker: None,
            updates: None,
            turkish: true,
            hands_free: false,
            wait,
        }
    }

    #[tokio::test]
    async fn the_next_sentence_answers_the_question_once() {
        let hub = AskHub::new();
        assert!(!hub.answer("nobody asked"));
        let (updates, shown) = std::sync::mpsc::channel();
        let responder = SpokenResponder {
            updates: Some(updates),
            ..responder(&hub, Duration::from_secs(5))
        };
        let say = async {
            while !hub.is_waiting() {
                tokio::task::yield_now().await;
            }
            assert!(hub.answer(" Ayşe Yılmaz "));
        };
        let (answer, ()) = tokio::join!(responder.answer("Hangi Ayşe?"), say);
        assert_eq!(answer.as_deref(), Some("Ayşe Yılmaz"));
        assert!(!hub.is_waiting() && !hub.answer("late"));
        assert!(shown.recv().unwrap().starts_with("Soru: Hangi Ayşe?"));
    }

    #[tokio::test]
    async fn silence_ends_the_question() {
        let hub = AskHub::new();
        let answer = responder(&hub, Duration::from_millis(20))
            .answer("Hangisi?")
            .await;
        assert_eq!(answer, None);
        assert!(!hub.is_waiting());
    }
}
