//! Text to speech (`docs/08-AUDIO.md` §4): the [`Tts`] trait, sentence pipelining, Windows
//! voices (`Windows.Media.SpeechSynthesis`, no network, no key) and playback with `cpal`.
//!
//! Playback runs on our own output stream so `cancel` stops it within one audio buffer
//! (FR-4 barge-in, < 50 ms).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::resample::Resampler;

/// TTS errors (plain language; never secrets).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TtsError {
    /// No installed voice speaks the language.
    #[error(
        "no {lang} voice is installed; add one in Windows Settings > Time & language > Speech > Add voices"
    )]
    NoVoice {
        /// Language code.
        lang: String,
    },
    /// Synthesis failed.
    #[error("speech synthesis failed: {0}")]
    Synthesis(String),
    /// Audio output failed.
    #[error("audio output failed: {0}")]
    Output(String),
}

/// Speaks text.
#[async_trait]
pub trait Tts: Send + Sync {
    /// Speaks `text` in `lang` (`tr`, `en` or `auto`) and returns when done or cancelled.
    ///
    /// # Errors
    /// Fails when no voice fits or audio cannot be produced/played.
    async fn speak(
        &self,
        text: &str,
        lang: &str,
        cancel: CancellationToken,
    ) -> Result<(), TtsError>;
}

/// Mono PCM audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Pcm {
    /// Samples, -1..1.
    pub samples: Vec<f32>,
    /// Sample rate in Hz.
    pub rate: u32,
}

/// Turns text into audio (blocking).
pub trait Synth: Send + Sync {
    /// Synthesizes `text` with a voice for `lang` (`tr`, `en`, …).
    ///
    /// # Errors
    /// [`TtsError::NoVoice`] when no voice fits; [`TtsError::Synthesis`] otherwise.
    fn synthesize(&self, text: &str, lang: &str) -> Result<Pcm, TtsError>;
}

/// Plays audio until done or cancelled.
#[async_trait]
pub trait Player: Send + Sync {
    /// Plays `pcm`; returns `Ok(false)` when cancelled, `Ok(true)` when finished.
    ///
    /// # Errors
    /// Fails when the output device cannot be used.
    async fn play(&self, pcm: Pcm, cancel: &CancellationToken) -> Result<bool, TtsError>;
}

/// Picks `tr` for text with Turkish letters, else `en` (for `lang = auto`).
#[must_use]
pub fn guess_lang(text: &str) -> &'static str {
    if text.chars().any(|c| "çğıöşüÇĞİÖŞÜ".contains(c)) {
        "tr"
    } else {
        "en"
    }
}

/// Splits text into sentences so the first can play while the next is synthesized.
/// Very short pieces are merged with the next one.
#[must_use]
pub fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        let ends = matches!(c, '.' | '!' | '?' | '…' | '\n');
        let boundary = ends && chars.peek().is_none_or(|next| next.is_whitespace());
        if boundary && current.trim().chars().count() >= 12 {
            sentences.push(current.trim().to_owned());
            current.clear();
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        match sentences.last_mut() {
            Some(last) if rest.chars().count() < 12 => {
                last.push(' ');
                last.push_str(rest);
            }
            _ => sentences.push(rest.to_owned()),
        }
    }
    sentences
}

/// Speaks with a [`Synth`] and a [`Player`], one sentence ahead.
pub struct SpeechPipeline {
    synth: Arc<dyn Synth>,
    player: Arc<dyn Player>,
}

impl SpeechPipeline {
    /// A pipeline over `synth` and `player`.
    #[must_use]
    pub fn new(synth: Arc<dyn Synth>, player: Arc<dyn Player>) -> Self {
        Self { synth, player }
    }
}

#[async_trait]
impl Tts for SpeechPipeline {
    async fn speak(
        &self,
        text: &str,
        lang: &str,
        cancel: CancellationToken,
    ) -> Result<(), TtsError> {
        let lang = if lang.eq_ignore_ascii_case("auto") || lang.is_empty() {
            guess_lang(text).to_owned()
        } else {
            lang.to_ascii_lowercase()
        };
        let mut sentences = split_sentences(text).into_iter();
        let Some(first) = sentences.next() else {
            return Ok(());
        };
        let synthesize = |sentence: String| {
            let synth = Arc::clone(&self.synth);
            let lang = lang.clone();
            tokio::task::spawn_blocking(move || synth.synthesize(&sentence, &lang))
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut next = Some(synthesize(first));
        while let Some(mut job) = next.take() {
            let pcm = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    job.abort();
                    return Ok(());
                }
                result = &mut job => result.map_err(|e| TtsError::Synthesis(e.to_string()))??,
            };
            if cancel.is_cancelled() {
                return Ok(());
            }
            // Start the next sentence while this one plays.
            next = sentences.next().map(&synthesize);
            if !self.player.play(pcm, &cancel).await? {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Plays on the default output device with `cpal`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CpalPlayer;

fn silence_on_cancel(out: &mut [f32], cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        out.fill(0.0);
        return true;
    }
    false
}

struct Playback {
    samples: Vec<f32>,
    pos: usize,
}

#[async_trait]
impl Player for CpalPlayer {
    async fn play(&self, pcm: Pcm, cancel: &CancellationToken) -> Result<bool, TtsError> {
        if cancel.is_cancelled() {
            return Ok(false);
        }
        if pcm.samples.is_empty() {
            return Ok(true);
        }
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| TtsError::Output("no speaker or headphones found".to_owned()))?;
        let supported = device
            .default_output_config()
            .map_err(|e| TtsError::Output(e.to_string()))?;
        if supported.sample_format() != cpal::SampleFormat::F32 {
            return Err(TtsError::Output(format!(
                "output format {} is not supported yet",
                supported.sample_format()
            )));
        }
        let config: cpal::StreamConfig = supported.into();
        let channels = usize::from(config.channels.max(1));
        let samples = Resampler::new(pcm.rate, config.sample_rate).process(&pcm.samples);
        let state = Arc::new(Mutex::new(Playback { samples, pos: 0 }));
        let finished = Arc::new(Notify::new());
        let done = Arc::new(AtomicBool::new(false));
        let (cb_state, cb_finished, cb_done) =
            (Arc::clone(&state), Arc::clone(&finished), Arc::clone(&done));
        let cb_cancel = cancel.clone();
        let stream = device
            .build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    if silence_on_cancel(out, &cb_cancel) {
                        return;
                    }
                    let mut playback = cb_state.lock().unwrap_or_else(PoisonError::into_inner);
                    for frame in out.chunks_mut(channels) {
                        let value = playback.samples.get(playback.pos).copied();
                        frame.fill(value.unwrap_or(0.0));
                        if value.is_some() {
                            playback.pos += 1;
                        }
                    }
                    if playback.pos >= playback.samples.len()
                        && !cb_done.swap(true, Ordering::AcqRel)
                    {
                        cb_finished.notify_one();
                    }
                },
                |err| tracing::warn!(%err, "audio output error"),
                None,
            )
            .map_err(|e| TtsError::Output(e.to_string()))?;
        if cancel.is_cancelled() {
            return Ok(false);
        }
        stream.play().map_err(|e| TtsError::Output(e.to_string()))?;
        let completed = tokio::select! {
            biased;
            () = cancel.cancelled() => false,
            () = finished.notified() => true,
        };
        // Dropping the stream stops the device at once.
        drop(stream);
        Ok(completed)
    }
}

#[cfg(windows)]
pub use windows_synth::WindowsSynth;

#[cfg(windows)]
mod windows_synth {
    use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
    use windows::Storage::Streams::DataReader;
    use windows::Win32::System::Com::CoIncrementMTAUsage;
    use windows::core::HSTRING;

    use super::{Pcm, Synth, TtsError};
    use crate::wav::decode_wav;

    /// Windows voices (`Windows.Media.SpeechSynthesis`); offline, no key.
    #[derive(Debug, Clone, Copy)]
    pub struct WindowsSynth;

    impl WindowsSynth {
        /// Prepares `WinRT` use from any thread (keeps the process MTA alive).
        ///
        /// # Errors
        /// Fails when COM cannot be initialized.
        pub fn new() -> Result<Self, TtsError> {
            // SAFETY: plain COM call; the cookie is intentionally kept for the process life.
            unsafe { CoIncrementMTAUsage() }.map_err(|e| TtsError::Synthesis(e.to_string()))?;
            Ok(Self)
        }

        /// `(display name, language tag)` of every installed voice.
        ///
        /// # Errors
        /// Fails when the voice list cannot be read.
        pub fn voices() -> Result<Vec<(String, String)>, TtsError> {
            let all = SpeechSynthesizer::AllVoices().map_err(synth_err)?;
            let mut out = Vec::new();
            for voice in all {
                out.push((
                    voice.DisplayName().map_err(synth_err)?.to_string_lossy(),
                    voice.Language().map_err(synth_err)?.to_string_lossy(),
                ));
            }
            Ok(out)
        }

        fn voice_for(lang: &str) -> Result<VoiceInformation, TtsError> {
            let wanted = lang.to_ascii_lowercase();
            let all = SpeechSynthesizer::AllVoices().map_err(synth_err)?;
            for voice in all {
                let tag = voice
                    .Language()
                    .map_err(synth_err)?
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if tag == wanted || tag.split('-').next() == Some(wanted.as_str()) {
                    return Ok(voice);
                }
            }
            Err(TtsError::NoVoice {
                lang: lang.to_owned(),
            })
        }
    }

    #[allow(clippy::needless_pass_by_value)] // used as `map_err(synth_err)`
    fn synth_err(err: windows::core::Error) -> TtsError {
        TtsError::Synthesis(err.message())
    }

    impl Synth for WindowsSynth {
        fn synthesize(&self, text: &str, lang: &str) -> Result<Pcm, TtsError> {
            let voice = Self::voice_for(lang)?;
            let synth = SpeechSynthesizer::new().map_err(synth_err)?;
            synth.SetVoice(&voice).map_err(synth_err)?;
            let stream = synth
                .SynthesizeTextToStreamAsync(&HSTRING::from(text))
                .map_err(synth_err)?
                .join()
                .map_err(synth_err)?;
            let size = u32::try_from(stream.Size().map_err(synth_err)?)
                .map_err(|_| TtsError::Synthesis("speech audio is too large".to_owned()))?;
            let reader =
                DataReader::CreateDataReader(&stream.GetInputStreamAt(0).map_err(synth_err)?)
                    .map_err(synth_err)?;
            reader
                .LoadAsync(size)
                .map_err(synth_err)?
                .join()
                .map_err(synth_err)?;
            let mut bytes = vec![0u8; size as usize];
            reader.ReadBytes(&mut bytes).map_err(synth_err)?;
            let (samples, rate) = decode_wav(&bytes).map_err(TtsError::Synthesis)?;
            Ok(Pcm { samples, rate })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    #[test]
    fn cancel_silences_next_buffer_before_stream_drop() {
        let parent = CancellationToken::new();
        let child = parent.child_token();
        let mut buf = [0.5; 8];
        assert!(!silence_on_cancel(&mut buf, &child));
        parent.cancel();
        assert!(silence_on_cancel(&mut buf, &child));
        assert!(buf.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn sentences_split_on_punctuation_and_merge_short_pieces() {
        assert_eq!(
            split_sentences("Arama kutusuna kedi yazdım. Şimdi Search'e basıyorum! Tamam."),
            [
                "Arama kutusuna kedi yazdım.",
                "Şimdi Search'e basıyorum! Tamam."
            ]
        );
        assert_eq!(split_sentences("v1.2 is out"), ["v1.2 is out"]);
        assert_eq!(split_sentences("   "), Vec::<String>::new());
        assert_eq!(split_sentences("Done."), ["Done."]);
    }

    #[test]
    fn auto_language_guess() {
        assert_eq!(guess_lang("Görev tamamlandı"), "tr");
        assert_eq!(guess_lang("Task finished"), "en");
    }

    struct FakeSynth(Mutex<Vec<(String, String)>>);

    impl Synth for FakeSynth {
        fn synthesize(&self, text: &str, lang: &str) -> Result<Pcm, TtsError> {
            if lang == "de" {
                return Err(TtsError::NoVoice {
                    lang: lang.to_owned(),
                });
            }
            self.0
                .lock()
                .unwrap()
                .push((text.to_owned(), lang.to_owned()));
            Ok(Pcm {
                samples: vec![0.0; 10],
                rate: 16_000,
            })
        }
    }

    struct FakePlayer {
        played: Mutex<u32>,
        cancel_after: u32,
    }

    #[async_trait]
    impl Player for FakePlayer {
        async fn play(&self, _pcm: Pcm, cancel: &CancellationToken) -> Result<bool, TtsError> {
            let mut played = self.played.lock().unwrap();
            *played += 1;
            if *played >= self.cancel_after {
                cancel.cancel();
                return Ok(false);
            }
            Ok(true)
        }
    }

    fn pipeline(cancel_after: u32) -> (SpeechPipeline, Arc<FakeSynth>, Arc<FakePlayer>) {
        let synth = Arc::new(FakeSynth(Mutex::new(Vec::new())));
        let player = Arc::new(FakePlayer {
            played: Mutex::new(0),
            cancel_after,
        });
        (
            SpeechPipeline::new(synth.clone(), player.clone()),
            synth,
            player,
        )
    }

    #[tokio::test]
    async fn pipeline_speaks_every_sentence_in_the_guessed_language() {
        let (tts, synth, player) = pipeline(u32::MAX);
        tts.speak(
            "Birinci cümle burada. İkinci cümle de burada.",
            "auto",
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let said = synth.0.lock().unwrap().clone();
        assert_eq!(said.len(), 2);
        assert!(said.iter().all(|(_, lang)| lang == "tr"));
        assert_eq!(*player.played.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn cancelled_synthesis_never_reaches_player() {
        struct CancelSynth(CancellationToken);
        impl Synth for CancelSynth {
            fn synthesize(&self, _: &str, _: &str) -> Result<Pcm, TtsError> {
                self.0.cancel();
                Ok(Pcm {
                    samples: vec![0.5; 10],
                    rate: 16_000,
                })
            }
        }
        let token = CancellationToken::new();
        let (mut tts, _, player) = pipeline(u32::MAX);
        tts.synth = Arc::new(CancelSynth(token.clone()));
        tts.speak("A first sentence. Another sentence.", "en", token)
            .await
            .unwrap();
        assert_eq!(*player.played.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn cancel_stops_before_the_next_sentence() {
        let (tts, _, player) = pipeline(1);
        let text = "One sentence is here. Two sentences are here. Three sentences are here.";
        tokio::time::timeout(
            Duration::from_secs(2),
            tts.speak(text, "en", CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(*player.played.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_missing_voice_is_explained() {
        let (tts, _, _) = pipeline(u32::MAX);
        let err = tts
            .speak("Hallo Welt, wie geht es?", "de", CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Add voices"), "{err}");
    }
}
