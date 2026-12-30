//! Push-to-talk flow (`docs/08-AUDIO.md` §5): key down opens the mic, key up closes it,
//! trims silence with the VAD and sends the utterance to STT. A hold shorter than 250 ms
//! is a tap (the app toggles its panel instead).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::mic::{Mic, MicError, RING_SECONDS, SAMPLE_RATE};
use crate::stt::{LangHint, Stt, SttEvent};
use crate::vad::{SpeechModel, VadConfig, speech_span};

/// Holds shorter than this are taps, not recordings.
pub const TAP_MS: u64 = 250;
/// Most previews of one hold; each one is a paid recognition of everything said so far.
pub const MAX_PREVIEWS: u32 = 3;
/// Padding kept around the speech when trimming.
const TRIM_PAD_MS: u32 = 200;

/// Key events from the guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PttSignal {
    /// The hotkey went down.
    Down,
    /// The hotkey was released.
    Up,
}

/// What the push-to-talk flow reports.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// The mic is open; the user is speaking.
    Listening,
    /// A short tap (< 250 ms): no recording.
    Tap,
    /// The hold contained no speech.
    NoSpeech,
    /// The recording is being transcribed.
    Transcribing {
        /// Seconds of speech sent.
        seconds: f32,
    },
    /// Private, replaceable transcription of a prefix while the key is down.
    Preview(String),
    /// Text from a streaming STT adapter, not final.
    Partial(String),
    /// The final transcript.
    Transcript {
        /// Recognized text.
        text: String,
        /// Language code or `auto`.
        lang: String,
    },
    /// Something failed (mic, VAD or STT); the message never contains secrets.
    Failed(String),
}

/// An open recording.
pub trait Recording: Send {
    /// Position after the newest sample.
    fn position(&self) -> u64;
    /// 16 kHz mono samples since `from`, and how many were dropped.
    fn read_since(&self, from: u64) -> (Vec<f32>, u64);
}

/// Opens recordings (the microphone; a fake in tests).
pub trait AudioSource: Send + Sync {
    /// Opens the input; dropping the recording closes it.
    ///
    /// # Errors
    /// Fails when the device cannot be opened.
    fn open(&self) -> Result<Box<dyn Recording>, MicError>;
}

impl Recording for Mic {
    fn position(&self) -> u64 {
        Mic::position(self)
    }

    fn read_since(&self, from: u64) -> (Vec<f32>, u64) {
        Mic::read_since(self, from)
    }
}

/// The real microphone, by device name (`"default"` or a name substring).
pub struct MicSource {
    device: String,
}

impl MicSource {
    /// A source for `device`.
    #[must_use]
    pub fn new(device: &str) -> Self {
        Self {
            device: device.to_owned(),
        }
    }
}

impl AudioSource for MicSource {
    fn open(&self) -> Result<Box<dyn Recording>, MicError> {
        Ok(Box::new(Mic::open(&self.device)?))
    }
}

/// Runs the push-to-talk flow.
pub struct PushToTalk {
    preview: Option<Arc<AtomicBool>>,
    source: Arc<dyn AudioSource>,
    stt: Arc<dyn Stt>,
    vad: Arc<Mutex<Box<dyn SpeechModel + Send>>>,
    lang: LangHint,
}

impl PushToTalk {
    /// A flow recording from `source`, trimming with `vad` and transcribing with `stt`.
    #[must_use]
    pub fn new(
        source: Arc<dyn AudioSource>,
        stt: Arc<dyn Stt>,
        vad: Box<dyn SpeechModel + Send>,
        lang: LangHint,
    ) -> Self {
        Self {
            preview: None,
            source,
            stt,
            vad: Arc::new(Mutex::new(vad)),
            lang,
        }
    }

    /// Enable previews, at most [`MAX_PREVIEWS`] per hold. The host must authorize each one:
    /// after `Listening`, and again after a `Preview` when it wants to hear more.
    #[must_use]
    pub fn with_preview(mut self, permission: Arc<AtomicBool>) -> Self {
        self.preview = Some(permission);
        self
    }

    /// Handles signals until `signals` closes. Each hold produces `Listening` and then
    /// one of `Tap`, `NoSpeech`, `Transcript` or `Failed` (`Transcribing` comes before a
    /// transcript or an STT failure).
    pub async fn run(
        &self,
        mut signals: mpsc::Receiver<PttSignal>,
        events: mpsc::Sender<VoiceEvent>,
    ) {
        let mut open: Option<(Box<dyn Recording>, u64, Instant)> = None;
        let mut previews = tokio::task::JoinSet::new();
        let mut scheduled = false;
        let mut left = 0;
        loop {
            let signal = tokio::select! {
                biased;
                signal = signals.recv() => match signal {
                    Some(signal) => signal,
                    None => break,
                },
                result = previews.join_next(), if !previews.is_empty() => {
                    if let Some(Ok(Some(text))) = result {
                        let _ = events.try_send(VoiceEvent::Preview(text));
                    }
                    scheduled = open.is_some() && left > 0;
                    continue;
                }
                () = tokio::time::sleep(Duration::from_millis(1500)), if scheduled => {
                    scheduled = false;
                    if let Some((recording, start, _)) = &open
                        && self.preview.as_ref().is_some_and(|p| p.swap(false, Ordering::AcqRel))
                    {
                        left -= 1;
                        let (samples, dropped) = recording.read_since(*start);
                        if dropped == 0 {
                            previews.spawn(recognize_prefix(
                                Arc::clone(&self.vad), Arc::clone(&self.stt), self.lang, samples,
                            ));
                        }
                    }
                    continue;
                }
            };
            match signal {
                PttSignal::Down => {
                    if open.is_some() {
                        continue;
                    }
                    match self.source.open() {
                        Ok(recording) => {
                            let start = recording.position();
                            open = Some((recording, start, Instant::now()));
                            if let Some(permission) = &self.preview {
                                permission.store(false, Ordering::Release);
                                scheduled = true;
                                left = MAX_PREVIEWS;
                            }
                            let stt = Arc::clone(&self.stt);
                            tokio::spawn(async move { stt.warm().await });
                            let _ = events.send(VoiceEvent::Listening).await;
                        }
                        Err(err) => {
                            let _ = events.send(VoiceEvent::Failed(err.to_string())).await;
                        }
                    }
                }
                PttSignal::Up => {
                    let Some((recording, start, since)) = open.take() else {
                        continue;
                    };
                    let held = since.elapsed();
                    let (samples, dropped) = recording.read_since(start);
                    // Close the microphone right away (privacy).
                    drop(recording);
                    scheduled = false;
                    previews = tokio::task::JoinSet::new();
                    let event = self.finish(held, samples, dropped, &events).await;
                    let _ = events.send(event).await;
                }
            }
        }
    }

    async fn finish(
        &self,
        held: Duration,
        samples: Vec<f32>,
        dropped: u64,
        events: &mpsc::Sender<VoiceEvent>,
    ) -> VoiceEvent {
        if held < Duration::from_millis(TAP_MS) {
            return VoiceEvent::Tap;
        }
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "push-to-talk held longer than {RING_SECONDS} s; the start was lost"
            );
        }
        let vad = Arc::clone(&self.vad);
        let trimmed = tokio::task::spawn_blocking(move || {
            let mut model = vad.lock().unwrap_or_else(PoisonError::into_inner);
            speech_span(model.as_mut(), &samples, VadConfig::default(), TRIM_PAD_MS)
                .map(|span| span.map(|(from, to)| samples[from..to].to_vec()))
        })
        .await;
        let speech = match trimmed {
            Ok(Ok(Some(speech))) => speech,
            Ok(Ok(None)) => return VoiceEvent::NoSpeech,
            Ok(Err(err)) => return VoiceEvent::Failed(err.to_string()),
            Err(err) => return VoiceEvent::Failed(format!("VAD task failed: {err}")),
        };
        transcribe(self.stt.as_ref(), self.lang, speech, events).await
    }
}

/// A prefix never publishes ordinary transcription events. Dropping the job on release
/// closes the STT receiver, cancelling the adapter's in-flight HTTP request.
async fn recognize_prefix(
    vad: Arc<Mutex<Box<dyn SpeechModel + Send>>>,
    stt: Arc<dyn Stt>,
    lang: LangHint,
    samples: Vec<f32>,
) -> Option<String> {
    let speech = tokio::task::spawn_blocking(move || {
        let mut model = vad.lock().ok()?;
        let (from, to) =
            speech_span(model.as_mut(), &samples, VadConfig::default(), TRIM_PAD_MS).ok()??;
        Some(samples[from..to].to_vec())
    })
    .await
    .ok()??;
    let mut session = stt.start(lang).await.ok()?;
    session.audio_tx.send(speech).await.ok()?;
    drop(session.audio_tx);
    while let Some(event) = session.events.recv().await {
        match event {
            SttEvent::Final { text, .. } => return Some(text),
            SttEvent::Error(_) => break,
            SttEvent::Partial(_) => {}
        }
    }
    None
}

/// Sends one utterance to `stt` and returns how that ended; progress goes to `events`.
pub(crate) async fn transcribe(
    stt: &dyn Stt,
    lang: LangHint,
    speech: Vec<f32>,
    events: &mpsc::Sender<VoiceEvent>,
) -> VoiceEvent {
    #[allow(clippy::cast_precision_loss)]
    let seconds = speech.len() as f32 / SAMPLE_RATE as f32;
    let _ = events.send(VoiceEvent::Transcribing { seconds }).await;
    let mut session = match stt.start(lang).await {
        Ok(session) => session,
        Err(err) => return VoiceEvent::Failed(err.to_string()),
    };
    if session.audio_tx.send(speech).await.is_err() {
        return VoiceEvent::Failed("speech recognition stopped".to_owned());
    }
    drop(session.audio_tx);
    while let Some(event) = session.events.recv().await {
        match event {
            SttEvent::Partial(text) => {
                // Best-effort, like STT partials: never block the final transcript.
                let _ = events.try_send(VoiceEvent::Partial(text));
            }
            SttEvent::Final { text, lang, .. } => {
                if text.trim().is_empty() {
                    return VoiceEvent::NoSpeech;
                }
                return VoiceEvent::Transcript { text, lang };
            }
            SttEvent::Error(message) => return VoiceEvent::Failed(message),
        }
    }
    VoiceEvent::Failed("speech recognition ended without a result".to_owned())
}
