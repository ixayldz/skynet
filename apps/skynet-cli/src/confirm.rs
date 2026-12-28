//! Confirmation flow (`docs/06-SAFETY.md` §4): the overlay pill (Now / Cancel), the
//! terminal (y/N) and a spoken "evet / hayır / yes / no" all answer the same pending
//! confirmation; the first answer wins and a timeout cancels (safe default).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use skynet_brain::{Confirmer, Speaker};
use skynet_core::config::Language;
use skynet_ir::serialize_line;
use skynet_safety::GatedAction;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::terminal::Terminal;

/// Where answers to the pending confirmation come in.
#[derive(Default)]
pub(crate) struct ConfirmHub {
    pending: Mutex<Option<(u64, oneshot::Sender<bool>)>>,
    sequence: std::sync::atomic::AtomicU64,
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
        sender.is_some_and(|(_, sender)| sender.send(approved).is_ok())
    }

    /// Whether a confirmation is waiting for an answer.
    pub(crate) fn is_waiting(&self) -> bool {
        self.pending_id().is_some()
    }

    /// Bind an utterance to the prompt that was open when recording started.
    pub(crate) fn pending_id(&self) -> Option<u64> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|(id, sender)| (!sender.is_closed()).then_some(*id))
    }

    fn open(&self) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let id = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, tx));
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
        (true, false)
            if matches!(words.as_slice(),
                [word] if YES.contains(word)
            ) || matches!(
                words.as_slice(),
                ["yes", "please"] | ["evet", "gönder"] | ["tamam", "yap"] | ["evet", "onaylıyorum"]
            ) =>
        {
            Some(true)
        }
        (false, true) => Some(false),
        _ => None,
    }
}

/// How a spoken yes/no reaches an open confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoiceAnswers {
    /// Nothing listens.
    Off,
    /// While the talk key is held.
    Key,
    /// Hands-free: a yes needs Skynet's name, because anyone in the room can be heard.
    Named,
}

impl VoiceAnswers {
    /// How to answer, for the terminal prompt.
    pub(crate) const fn hint(self) -> &'static str {
        match self {
            Self::Off => "y/N or the pill",
            Self::Key => "y/N, the pill, or hold the talk key and say yes/no",
            Self::Named => "y/N, the pill, or say \"Skynet yes\" / no",
        }
    }
}

/// The question Skynet speaks when TTS is on. It asks for a spoken answer only when
/// something is listening (`skynet listen`); otherwise it points to the pill or terminal.
fn spoken_question(language: Language, voice_answers: VoiceAnswers) -> &'static str {
    match (language, voice_answers) {
        (Language::En, VoiceAnswers::Named) => "Should I do it? Say Skynet yes, or no.",
        (Language::En, VoiceAnswers::Key) => "Should I do it? Hold the talk key and say yes or no.",
        (Language::En, VoiceAnswers::Off) => "Should I do it? Click Now or Cancel.",
        (_, VoiceAnswers::Named) => "Onaylıyor musun? Skynet evet ya da hayır de.",
        (_, VoiceAnswers::Key) => {
            "Onaylıyor musun? Konuşma tuşunu basılı tutup evet ya da hayır de."
        }
        (_, VoiceAnswers::Off) => "Onaylıyor musun? Şimdi ya da İptal'e tıkla.",
    }
}

/// Confirms through the hub (pill, voice) and the terminal at the same time.
pub(crate) struct HubConfirmer {
    hub: Arc<ConfirmHub>,
    terminal: Arc<Terminal>,
    speaker: Option<Arc<dyn Speaker>>,
    language: Language,
    voice_answers: VoiceAnswers,
    timeout: Option<Duration>,
}

impl HubConfirmer {
    /// `timeout` zero means no timeout.
    pub(crate) fn new(
        hub: Arc<ConfirmHub>,
        terminal: Arc<Terminal>,
        speaker: Option<Arc<dyn Speaker>>,
        language: Language,
        voice_answers: VoiceAnswers,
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

/// Asks a yes/no question through every channel the person has: the open pill/voice
/// (`ConfirmHub`), the terminal, and a spoken yes/no while `voice_answers` is on.
///
/// The first answer wins; `timeout` `None` waits forever; a cancelled `cancel` or the
/// timeout cancels (the safe default is `false`). When the speaker is on, the shared
/// spoken question is played and stopped when the answer arrives.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ask_with_hub(
    hub: &ConfirmHub,
    terminal: &Terminal,
    speaker: Option<&Arc<dyn Speaker>>,
    language: Language,
    voice_answers: VoiceAnswers,
    timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
    prompt: &str,
) -> bool {
    let answer = hub.open();
    if let Some(speaker) = speaker {
        speaker.speak(spoken_question(language, voice_answers));
    }
    let deadline = async {
        match timeout {
            Some(timeout) => tokio::time::sleep(timeout).await,
            None => std::future::pending::<()>().await,
        }
    };
    let stopped = async {
        match cancel {
            Some(cancel) => cancel.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    let approved = tokio::select! {
        biased;
        () = stopped => false,
        from_hub = answer => from_hub.unwrap_or(false),
        typed = terminal.confirm(prompt, None) => typed,
        () = deadline => {
            eprintln!("no answer in time; cancelled");
            false
        }
    };
    hub.close();
    if let Some(speaker) = speaker {
        speaker.stop();
    }
    approved
}

#[async_trait]
impl Confirmer for HubConfirmer {
    async fn confirm(&self, gated: &GatedAction) -> bool {
        let line = serialize_line(gated.action());
        let how = self.voice_answers.hint();
        let prompt = format!("confirm `{line}`: {} ({how})", gated.verdict().reason);
        let approved = ask_with_hub(
            &self.hub,
            &self.terminal,
            self.speaker.as_ref(),
            self.language,
            self.voice_answers,
            self.timeout,
            None,
            &prompt,
        )
        .await;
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
        for unclear in [
            "",
            "belki",
            "evet hayır",
            "send the email to Ali",
            "önce şunu yap raporu aç",
            "actually yes but wait",
            "evet yaz",
            "yes do not send",
        ] {
            assert_eq!(parse_yes_no(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn the_spoken_question_asks_for_voice_only_when_listening() {
        assert!(spoken_question(Language::Tr, VoiceAnswers::Key).contains("evet"));
        assert!(!spoken_question(Language::Tr, VoiceAnswers::Off).contains("evet"));
        assert!(!spoken_question(Language::En, VoiceAnswers::Off).contains("yes"));
        assert!(spoken_question(Language::Tr, VoiceAnswers::Named).contains("Skynet evet"));
    }

    #[test]
    fn a_late_transcript_cannot_match_a_new_prompt() {
        let hub = ConfirmHub::new();
        let first = hub.open();
        let spoken = hub.pending_id();
        assert!(spoken.is_some());
        drop(first);
        assert_eq!(hub.pending_id(), None);
        let _later = hub.open();
        assert_ne!(spoken, hub.pending_id());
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

    #[tokio::test]
    async fn ask_with_hub_takes_the_hub_answer_and_times_out_safely() {
        let hub = ConfirmHub::new();
        let terminal = Terminal::detached();
        let answering = ask_with_hub(
            &hub,
            &terminal,
            None,
            Language::En,
            VoiceAnswers::Off,
            Some(Duration::from_secs(5)),
            None,
            "run?",
        );
        let answer = async {
            // The hub is opened before the terminal's first await.
            loop {
                if hub.is_waiting() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            hub.answer(true)
        };
        let (approved, delivered) = tokio::join!(answering, answer);
        assert!(delivered);
        assert!(approved);
        assert!(!hub.is_waiting());

        let timed_out = ask_with_hub(
            &hub,
            &terminal,
            None,
            Language::En,
            VoiceAnswers::Off,
            Some(Duration::from_millis(20)),
            None,
            "run?",
        )
        .await;
        assert!(!timed_out);
        assert!(!hub.is_waiting());
    }

    #[tokio::test]
    async fn ask_with_hub_stops_when_cancelled() {
        let hub = ConfirmHub::new();
        let terminal = Terminal::detached();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let approved = ask_with_hub(
            &hub,
            &terminal,
            None,
            Language::En,
            VoiceAnswers::Off,
            None,
            Some(&cancel),
            "run?",
        )
        .await;
        assert!(!approved);
        assert!(!hub.is_waiting());
    }
}
