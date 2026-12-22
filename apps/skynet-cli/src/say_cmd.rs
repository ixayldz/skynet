//! `skynet say` and the TTS speaker used by `run`/`listen` (`docs/08-AUDIO.md` §4).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use skynet_audio::{CpalPlayer, OpenAiCompatibleTts, SpeechPipeline, Tts, WindowsSynth};
use skynet_brain::Speaker;
use skynet_core::config::{Config, Language};
use skynet_core::paths::Paths;
use skynet_core::secrets::KeyringStore;
use skynet_models::{Catalog, ProviderString};
use tokio_util::sync::CancellationToken;

use crate::{EnvironmentError, UsageError};

fn lang_code(language: Language) -> &'static str {
    match language {
        Language::Tr => "tr",
        Language::En => "en",
        Language::Auto => "auto",
    }
}

/// The configured TTS, or `None` when speech output is off.
pub(crate) fn build_tts(config: &Config) -> anyhow::Result<Option<Arc<dyn Tts>>> {
    if !config.audio.tts_enabled {
        return Ok(None);
    }
    match config.models.tts.trim() {
        "windows" | "" => {
            let synth = WindowsSynth::new().map_err(|e| EnvironmentError(e.to_string()))?;
            Ok(Some(Arc::new(SpeechPipeline::new(
                Arc::new(synth),
                Arc::new(CpalPlayer),
            ))))
        }
        other => {
            let provider: ProviderString = other
                .parse()
                .map_err(|_| UsageError("invalid TTS provider".to_owned()))?;
            let (base, vendor) = speech_endpoint(&provider)?;
            let key = crate::run_cmd::resolve_key(&Catalog::builtin(), vendor, &KeyringStore)?;
            if vendor == "openai" && key.is_none() {
                return Err(UsageError(
                    "set the speech key with skynet keys set openai".to_owned(),
                )
                .into());
            }
            let tts = OpenAiCompatibleTts::new(base, &provider.model, key)
                .map_err(|e| UsageError(e.to_string()))?;
            Ok(Some(Arc::new(tts)))
        }
    }
}

pub(crate) fn speech_endpoint(
    provider: &ProviderString,
) -> Result<(&str, &'static str), UsageError> {
    const API: &str = "https://api.openai.com/v1";
    let base = provider
        .base_url
        .as_deref()
        .map(|url| url.trim_end_matches('/'));
    match (provider.vendor.as_str(), base) {
        ("openai", None) | ("openai" | "openai-compatible", Some(API)) => Ok((API, "openai")),
        ("openai-compatible", Some(url)) => Ok((url, "openai-compatible")),
        _ => Err(UsageError(
            "for cloud speech use openai:model or openai-compatible:model@https://host/v1"
                .to_owned(),
        )),
    }
}

/// Speaks `say` lines in the background; a new line, `stop` (barge-in) or the `parent`
/// token (kill switch) cancels what is being spoken.
pub(crate) struct TtsSpeaker {
    tts: Arc<dyn Tts>,
    lang: &'static str,
    runtime: tokio::runtime::Handle,
    parent: CancellationToken,
    current: Mutex<CancellationToken>,
    /// Lines being spoken; a replaced line may still be ending.
    active: Arc<()>,
}

impl TtsSpeaker {
    pub(crate) fn new(
        tts: Arc<dyn Tts>,
        language: Language,
        runtime: tokio::runtime::Handle,
        parent: CancellationToken,
    ) -> Self {
        Self {
            tts,
            lang: lang_code(language),
            runtime,
            current: Mutex::new(parent.child_token()),
            parent,
            active: Arc::new(()),
        }
    }

    fn replace_token(&self) -> CancellationToken {
        let fresh = self.parent.child_token();
        let previous = std::mem::replace(
            &mut *self.current.lock().unwrap_or_else(PoisonError::into_inner),
            fresh.clone(),
        );
        previous.cancel();
        fresh
    }
}

impl Speaker for TtsSpeaker {
    fn speak(&self, text: &str) {
        let cancel = self.replace_token();
        let tts = Arc::clone(&self.tts);
        let text = text.to_owned();
        let lang = self.lang;
        // Counted before the task starts, dropped with it however it ends.
        let active = Arc::clone(&self.active);
        self.runtime.spawn(async move {
            let _active = active;
            if let Err(err) = tts.speak(&text, lang, cancel).await {
                eprintln!("skynet: cannot speak: {err}");
            }
        });
    }

    fn stop(&self) {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel();
    }

    fn is_speaking(&self) -> bool {
        Arc::strong_count(&self.active) > 1
    }
}

/// `skynet say "<text>" [--lang] [--stop-after ms]` or `skynet say --voices`.
pub fn say(
    text: Option<&str>,
    lang: Option<&str>,
    stop_after: Option<u64>,
    voices: bool,
) -> anyhow::Result<()> {
    if voices {
        let list = WindowsSynth::voices().map_err(|e| EnvironmentError(e.to_string()))?;
        if list.is_empty() {
            println!(
                "no voices installed (Windows Settings > Time & language > Speech > Add voices)"
            );
        }
        for (name, tag) in list {
            println!("{tag:<8} {name}");
        }
        return Ok(());
    }
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return Err(UsageError("give the text to speak, or --voices".to_owned()).into());
    };
    let paths = Paths::discover()?;
    let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
    let lang = lang.unwrap_or(lang_code(config.language)).to_owned();
    let tts =
        build_tts(&config)?.ok_or_else(|| UsageError("audio.tts_enabled is false".to_owned()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let result = runtime.block_on(async {
        let speaking = tts.speak(text, &lang, cancel.clone());
        tokio::pin!(speaking);
        let Some(ms) = stop_after else {
            return speaking.await.map(|()| None);
        };
        tokio::select! {
            result = &mut speaking => result.map(|()| None),
            () = tokio::time::sleep(Duration::from_millis(ms)) => {
                let asked = Instant::now();
                cancel.cancel();
                speaking.await.map(|()| Some(asked.elapsed()))
            }
        }
    });
    match result {
        Ok(Some(stop)) => {
            println!(
                "stopped after {} ms; playback ended {:.1} ms after cancel",
                started.elapsed().as_millis(),
                stop.as_secs_f64() * 1_000.0
            );
            Ok(())
        }
        Ok(None) => {
            eprintln!("spoke in {} ms", started.elapsed().as_millis());
            Ok(())
        }
        Err(err) => Err(EnvironmentError(err.to_string()).into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use skynet_audio::TtsError;
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn openai_key_only_for_canonical_base() {
        let custom = "https://api.openai.com.example.org/v1";
        let mut provider: ProviderString = "openai:tts-1".parse().unwrap();
        assert_eq!(speech_endpoint(&provider).unwrap().1, "openai");
        provider.base_url = Some(custom.to_owned());
        assert!(speech_endpoint(&provider).is_err());
        provider.vendor = "openai-compatible".to_owned();
        assert_eq!(
            speech_endpoint(&provider).unwrap(),
            (custom, "openai-compatible")
        );
    }

    /// "Speaks" until cancelled and reports how long cancellation took to arrive.
    struct SlowTts {
        cancelled_at: mpsc::UnboundedSender<Instant>,
    }

    #[async_trait]
    impl Tts for SlowTts {
        async fn speak(
            &self,
            _text: &str,
            _lang: &str,
            cancel: CancellationToken,
        ) -> Result<(), TtsError> {
            tokio::select! {
                () = cancel.cancelled() => {
                    let _ = self.cancelled_at.send(Instant::now());
                }
                () = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            Ok(())
        }
    }

    fn speaker(parent: &CancellationToken) -> (TtsSpeaker, mpsc::UnboundedReceiver<Instant>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let speaker = TtsSpeaker::new(
            Arc::new(SlowTts { cancelled_at: tx }),
            Language::Tr,
            tokio::runtime::Handle::current(),
            parent.clone(),
        );
        (speaker, rx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_silences_within_150_ms() {
        let (speaker, mut cancelled) = speaker(&CancellationToken::new());
        assert!(!speaker.is_speaking());
        speaker.speak("Uzun bir cevap okunuyor.");
        assert!(speaker.is_speaking());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let asked = Instant::now();
        speaker.stop();
        let at = tokio::time::timeout(Duration::from_secs(1), cancelled.recv())
            .await
            .unwrap()
            .unwrap();
        let latency = at.duration_since(asked);
        assert!(latency < Duration::from_millis(150), "{latency:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_line_and_the_kill_switch_cancel_speech() {
        let kill = CancellationToken::new();
        let (speaker, mut cancelled) = speaker(&kill);
        speaker.speak("birinci");
        tokio::time::sleep(Duration::from_millis(30)).await;
        speaker.speak("ikinci");
        tokio::time::timeout(Duration::from_secs(1), cancelled.recv())
            .await
            .unwrap()
            .unwrap();
        kill.cancel();
        tokio::time::timeout(Duration::from_secs(1), cancelled.recv())
            .await
            .unwrap()
            .unwrap();
    }
}
