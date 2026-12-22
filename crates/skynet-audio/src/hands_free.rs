//! Hands-free flow (`docs/08-AUDIO.md` §5): the microphone stays open for the session, the
//! VAD finds where each sentence starts and ends, and every sentence goes to STT. While
//! Skynet speaks, the microphone input is thrown away, so it never hears itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::mic::SAMPLE_RATE;
use crate::ptt::{AudioSource, VoiceEvent, transcribe};
use crate::stt::{LangHint, Stt};
use crate::vad::{FRAME, Segmenter, SpeechModel, VadConfig, VadError, VadEvent};

/// How often new microphone audio is looked at.
const POLL: Duration = Duration::from_millis(100);
/// Echo and room reverb after the last spoken word.
const MUTE_TAIL: Duration = Duration::from_millis(400);
/// Sound kept before and after a sentence.
const PAD: usize = SAMPLE_RATE as usize * 3 / 10;
/// Longest sentence; it is sent then even if the person goes on (the ring holds 30 s).
const MAX_SENTENCE: usize = SAMPLE_RATE as usize * 25;

/// People pause while they think: a sentence only ends after a longer silence than in the
/// segmenter's defaults, and it must be longer than a click.
const SENTENCE: VadConfig = VadConfig {
    threshold: 0.5,
    neg_threshold: 0.35,
    pause_ms: 250,
    end_ms: 800,
    min_speech_ms: 192,
};

/// Tells whether Skynet is speaking right now.
pub type Speaking = Arc<dyn Fn() -> bool + Send + Sync>;

/// Runs the hands-free flow.
pub struct HandsFree {
    source: Arc<dyn AudioSource>,
    stt: Arc<dyn Stt>,
    ear: Ear,
    lang: LangHint,
}

impl HandsFree {
    /// A flow listening to `source`, cutting sentences with `vad` and transcribing with `stt`.
    #[must_use]
    pub fn new(
        source: Arc<dyn AudioSource>,
        stt: Arc<dyn Stt>,
        vad: Box<dyn SpeechModel + Send>,
        lang: LangHint,
    ) -> Self {
        Self {
            source,
            stt,
            ear: Ear::new(vad),
            lang,
        }
    }

    /// Listens until `events` closes. Each sentence produces `Listening` and then one of
    /// `NoSpeech`, `Transcript` or `Failed`. The microphone closes when this returns.
    pub async fn run(mut self, speaking: Speaking, events: mpsc::Sender<VoiceEvent>) {
        let recording = match self.source.open() {
            Ok(recording) => recording,
            Err(err) => {
                let _ = events.send(VoiceEvent::Failed(err.to_string())).await;
                return;
            }
        };
        let mut cursor = recording.position();
        let mut quiet_until = Instant::now();
        let mut tick = tokio::time::interval(POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = events.closed() => return,
                _ = tick.tick() => {}
            }
            if speaking() {
                quiet_until = Instant::now() + MUTE_TAIL;
            }
            if Instant::now() < quiet_until {
                cursor = recording.position();
                if self.ear.forget() && events.send(VoiceEvent::NoSpeech).await.is_err() {
                    return;
                }
                continue;
            }
            let (samples, dropped) = recording.read_since(cursor);
            cursor += dropped + samples.len() as u64;
            if dropped > 0 {
                tracing::warn!(dropped, "microphone audio was lost");
                if self.ear.forget() && events.send(VoiceEvent::NoSpeech).await.is_err() {
                    return;
                }
            }
            let heard = match self.ear.push(&samples) {
                Ok(heard) => heard,
                Err(err) => {
                    let _ = events.send(VoiceEvent::Failed(err.to_string())).await;
                    return;
                }
            };
            for item in heard {
                let event = match item {
                    Heard::Started => VoiceEvent::Listening,
                    Heard::Sentence(speech) => {
                        transcribe(self.stt.as_ref(), self.lang, speech, &events).await
                    }
                };
                if events.send(event).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// What the ear noticed in new audio.
#[derive(Debug, PartialEq)]
enum Heard {
    Started,
    Sentence(Vec<f32>),
}

/// Cuts a stream of samples into sentences.
struct Ear {
    vad: Box<dyn SpeechModel + Send>,
    segmenter: Segmenter,
    /// Samples not yet given to the VAD (less than one frame after `push`).
    rest: Vec<f32>,
    /// Recent audio; its first sample is number `from` for the segmenter.
    recent: Vec<f32>,
    from: u64,
}

impl Ear {
    fn new(vad: Box<dyn SpeechModel + Send>) -> Self {
        Self {
            vad,
            segmenter: Segmenter::new(SENTENCE),
            rest: Vec::new(),
            recent: Vec::new(),
            from: 0,
        }
    }

    /// Starts over; `true` when that dropped a sentence somebody was saying.
    fn forget(&mut self) -> bool {
        let speaking = self.segmenter.in_speech();
        self.vad.reset();
        self.segmenter = Segmenter::new(SENTENCE);
        self.rest.clear();
        self.recent.clear();
        self.from = 0;
        speaking
    }

    fn push(&mut self, samples: &[f32]) -> Result<Vec<Heard>, VadError> {
        let mut heard = Vec::new();
        self.rest.extend_from_slice(samples);
        let audio = std::mem::take(&mut self.rest);
        let mut frames = audio.chunks_exact(FRAME);
        for frame in &mut frames {
            self.recent.extend_from_slice(frame);
            let prob = self.vad.speech_prob(frame)?;
            match self.segmenter.push(prob) {
                Some(VadEvent::SpeechStart { .. }) => heard.push(Heard::Started),
                Some(VadEvent::SpeechEnd { start, end }) => {
                    let at = |position: u64| {
                        usize::try_from(position.saturating_sub(self.from)).unwrap_or(usize::MAX)
                    };
                    let first = at(start).saturating_sub(PAD).min(self.recent.len());
                    let last = at(end).saturating_add(PAD).min(self.recent.len());
                    heard.push(Heard::Sentence(self.recent[first..last].to_vec()));
                    self.trim();
                }
                _ if self.segmenter.in_speech() => {
                    if self.recent.len() >= MAX_SENTENCE {
                        heard.push(Heard::Sentence(std::mem::take(&mut self.recent)));
                        self.forget();
                    }
                }
                _ => self.trim(),
            }
        }
        self.rest = frames.remainder().to_vec();
        Ok(heard)
    }

    /// Keeps only what the start of the next sentence may need.
    fn trim(&mut self) {
        let keep = PAD + SAMPLE_RATE as usize / 2;
        let old = self.recent.len().saturating_sub(keep);
        // Not at every frame: moving the rest down costs more than the memory.
        if old >= SAMPLE_RATE as usize {
            self.recent.drain(..old);
            self.from += old as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Calls loud frames speech.
    struct Loud;

    impl SpeechModel for Loud {
        fn speech_prob(&mut self, frame: &[f32]) -> Result<f32, VadError> {
            Ok(if frame[0] > 0.1 { 0.9 } else { 0.0 })
        }

        fn reset(&mut self) {}
    }

    fn seconds(value: f32, tenths: usize) -> Vec<f32> {
        vec![value; SAMPLE_RATE as usize / 10 * tenths]
    }

    fn sentences(ear: &mut Ear, audio: &[f32]) -> Vec<usize> {
        audio
            .chunks(1_600)
            .flat_map(|chunk| ear.push(chunk).unwrap())
            .filter_map(|heard| match heard {
                Heard::Sentence(speech) => {
                    Some(speech.iter().filter(|s| **s > 0.1).count() * 10 / SAMPLE_RATE as usize)
                }
                Heard::Started => None,
            })
            .collect()
    }

    #[test]
    fn a_thinking_pause_does_not_cut_a_sentence() {
        let mut ear = Ear::new(Box::new(Loud));
        // Five seconds of silence first, so the audio before a sentence has been trimmed.
        let mut audio = seconds(0., 50);
        audio.extend(seconds(0.5, 10));
        audio.extend(seconds(0., 6));
        audio.extend(seconds(0.5, 10));
        audio.extend(seconds(0., 12));
        audio.extend(seconds(0.5, 5));
        audio.extend(seconds(0., 12));
        assert_eq!(sentences(&mut ear, &audio), [20, 5]);
    }

    #[test]
    fn endless_sound_is_cut_and_clicks_are_ignored() {
        let mut ear = Ear::new(Box::new(Loud));
        assert_eq!(sentences(&mut ear, &seconds(0.5, 260)).len(), 1);
        let mut ear = Ear::new(Box::new(Loud));
        let mut click = seconds(0.5, 1);
        click.extend(seconds(0., 20));
        assert_eq!(sentences(&mut ear, &click), [] as [usize; 0]);
    }

    #[test]
    fn forgetting_reports_an_interrupted_sentence() {
        let mut ear = Ear::new(Box::new(Loud));
        assert!(!ear.forget());
        ear.push(&seconds(0.5, 5)).unwrap();
        assert!(ear.forget());
        assert_eq!(sentences(&mut ear, &seconds(0., 20)), [] as [usize; 0]);
    }
}
