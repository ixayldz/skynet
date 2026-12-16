//! Confirmation flow (`docs/06-SAFETY.md` §4): the overlay pill (Now / Cancel), the
//! terminal (y/N) and a spoken "evet / hayır / yes / no" all answer the same pending
//! confirmation; the first answer wins and a timeout cancels (safe default).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use jarvis_brain::{Confirmer, Speaker};
use jarvis_core::config::Language;
use jarvis_ir::serialize_line;
use jarvis_safety::GatedAction;
use tokio::sync::oneshot;

use crate::terminal::Terminal;

/// Where answers to the pending confirmation come in.
#[derive(Default)]
pub(crate) struct ConfirmHub {
    pending: Mutex<Option<oneshot::Sender<bool>>>,
}

impl ConfirmHub {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Answers the pending confirmation; `false` when nothing was waiting.
    pub(crate) fn answer(&self, approved: bool) -> bool {
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        sender.is_some_and(|sender| sender.send(approved).is_ok())
    }

    /// Whether a confirmation is waiting for an answer.
    pub(crate) fn is_waiting(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|sender| !sender.is_closed())
    }

    fn open(&self) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        rx
    }

    fn close(&self) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// A spoken yes/no, or `None` when the words are not a clear answer.
pub(crate) fn parse_yes_no(text: &str) -> Option<bool> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    const YES: [&str; 9] = [
        "evet",
        "tamam",
        "onaylıyorum",
        "onayla",
        "yap",
        "yes",
        "yeah",
        "ok",
        "okay",
    ];
    const NO: [&str; 9] = [
        "hayır", "hayir", "iptal", "dur", "vazgeç", "no", "nope", "cancel", "stop",
    ];
    let yes = words.iter().any(|w| YES.contains(w));
    let no = words.iter().any(|w| NO.contains(w));
    match (yes, no) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// The question Jarvis speaks when TTS is on. It asks for a spoken answer only when
/// something is listening (`jarvis listen`); otherwise it points to the pill or terminal.
fn spoken_question(language: Language, voice_answers: bool) -> &'static str {
    match (language, voice_answers) {
        (Language::En, true) => "Should I do it? Hold the talk key and say yes or no.",
        (Language::En, false) => "Should I do it? Click Now or Cancel.",
        (_, true) => "Onaylıyor musun? Konuşma tuşunu basılı tutup evet ya da hayır de.",
        (_, false) => "Onaylıyor musun? Şimdi ya da İptal'e tıkla.",
    }
}

/// Confirms through the hub (pill, voice) and the terminal at the same time.
pub(crate) struct HubConfirmer {
    hub: Arc<ConfirmHub>,
    terminal: Arc<Terminal>,
    speaker: Option<Arc<dyn Speaker>>,
    language: Language,
    voice_answers: bool,
    timeout: Option<Duration>,
}

impl HubConfirmer {
    /// `timeout` zero means no timeout.
    pub(crate) fn new(
        hub: Arc<ConfirmHub>,
        terminal: Arc<Terminal>,
        speaker: Option<Arc<dyn Speaker>>,
        language: Language,
        voice_answers: bool,
        timeout: Duration,
    ) -> Self {
        Self {
            hub,
            terminal,
            speaker,
            language,
            voice_answers,
            timeout: (!timeout.is_zero()).then_some(timeout),
        }
    }
}

#[async_trait]
impl Confirmer for HubConfirmer {
    async fn confirm(&self, gated: &GatedAction) -> bool {
        let line = serialize_line(gated.action());
        let answer = self.hub.open();
        if let Some(speaker) = &self.speaker {
            speaker.speak(spoken_question(self.language, self.voice_answers));
        }
        let how = if self.voice_answers {
            "y/N, the pill, or hold the talk key and say yes/no"
        } else {
            "y/N or the pill"
        };
        let prompt = format!("confirm `{line}`: {} ({how})", gated.verdict().reason);
        let deadline = async {
            match self.timeout {
                Some(timeout) => tokio::time::sleep(timeout).await,
                None => std::future::pending::<()>().await,
            }
        };
        let approved = tokio::select! {
            from_hub = answer => from_hub.unwrap_or(false),
            typed = self.terminal.confirm(&prompt, None) => typed,
            () = deadline => {
                eprintln!("no answer in time; cancelled");
                false
            }
        };
        self.hub.close();
        if let Some(speaker) = &self.speaker {
            speaker.stop();
        }
        if !approved {
            eprintln!("skipped `{line}`");
        }
        approved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_answers_in_turkish_and_english() {
        for yes in ["Evet", "evet, gönder", "Tamam yap", "yes please", "OK."] {
            assert_eq!(parse_yes_no(yes), Some(true), "{yes}");
        }
        for no in ["Hayır", "hayir", "iptal et", "dur!", "No.", "cancel that"] {
            assert_eq!(parse_yes_no(no), Some(false), "{no}");
        }
        for unclear in ["", "belki", "evet hayır", "send the email to Ali"] {
            assert_eq!(parse_yes_no(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn the_spoken_question_asks_for_voice_only_when_listening() {
        assert!(spoken_question(Language::Tr, true).contains("evet"));
        assert!(!spoken_question(Language::Tr, false).contains("evet"));
        assert!(!spoken_question(Language::En, false).contains("yes"));
    }

    #[tokio::test]
    async fn the_hub_delivers_one_answer_to_the_waiting_confirmation() {
        let hub = ConfirmHub::new();
        assert!(!hub.is_waiting());
        assert!(!hub.answer(true), "nothing waits yet");
        let rx = hub.open();
        assert!(hub.is_waiting());
        assert!(hub.answer(false));
        assert_eq!(rx.await, Ok(false));
        assert!(!hub.is_waiting());
        assert!(!hub.answer(true), "answered once");
    }
}
