//! Voice activity detection (`docs/08-AUDIO.md` §2): Silero VAD v5 through ONNX Runtime and
//! a segmenter that turns per-frame speech probabilities into speech start/pause/end events.

use crate::mic::SAMPLE_RATE;

/// Samples per VAD frame at 16 kHz (32 ms), as Silero v5 expects.
pub const FRAME: usize = 512;
/// Samples of the previous frame Silero v5 sees before each frame.
const CONTEXT: usize = 64;
/// Silero recurrent state: `[2, 1, 128]`.
const STATE_LEN: usize = 2 * 128;

/// The Silero VAD v5 model (MIT, `models/LICENSE-silero-vad`), embedded in the binary.
static SILERO_MODEL: &[u8] = include_bytes!("../models/silero_vad.onnx");

/// VAD errors.
#[derive(Debug, thiserror::Error)]
pub enum VadError {
    /// ONNX Runtime failed to load or run the model.
    #[error("VAD model error: {0}")]
    Model(String),
}

impl From<ort::Error> for VadError {
    fn from(err: ort::Error) -> Self {
        Self::Model(err.to_string())
    }
}

/// Something that scores 32 ms frames of 16 kHz audio as speech (0..1).
pub trait SpeechModel {
    /// Speech probability of the next `FRAME` samples (frames must be consecutive).
    ///
    /// # Errors
    /// Fails when inference fails.
    fn speech_prob(&mut self, frame: &[f32]) -> Result<f32, VadError>;
    /// Forgets the stream (call between utterances).
    fn reset(&mut self);
}

/// Silero VAD v5 on the CPU (< 1 ms per frame).
pub struct SileroVad {
    session: ort::session::Session,
    state: Vec<f32>,
    context: Vec<f32>,
}

impl SileroVad {
    /// Loads the embedded model.
    ///
    /// # Errors
    /// Fails when ONNX Runtime cannot create the session.
    pub fn new() -> Result<Self, VadError> {
        let session = ort::session::Session::builder()?
            .with_intra_threads(1)?
            .commit_from_memory(SILERO_MODEL)?;
        Ok(Self {
            session,
            state: vec![0.0; STATE_LEN],
            context: vec![0.0; CONTEXT],
        })
    }
}

impl SpeechModel for SileroVad {
    fn speech_prob(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        if frame.len() != FRAME {
            return Err(VadError::Model(format!(
                "a VAD frame is {FRAME} samples, got {}",
                frame.len()
            )));
        }
        let mut input = Vec::with_capacity(CONTEXT + FRAME);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);
        let input = ort::value::Tensor::from_array(([1usize, CONTEXT + FRAME], input))?;
        let state = ort::value::Tensor::from_array(([2usize, 1, 128], self.state.clone()))?;
        let rate = ort::value::Tensor::from_array(([0usize; 0], vec![i64::from(SAMPLE_RATE)]))?;
        let outputs = self.session.run(ort::inputs![
            "input" => input,
            "state" => state,
            "sr" => rate,
        ])?;
        let (_, prob) = outputs["output"].try_extract_tensor::<f32>()?;
        let prob = prob.first().copied().unwrap_or(0.0);
        let (_, next_state) = outputs["stateN"].try_extract_tensor::<f32>()?;
        if next_state.len() == STATE_LEN {
            self.state.copy_from_slice(next_state);
        }
        self.context.copy_from_slice(&frame[FRAME - CONTEXT..]);
        Ok(prob)
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
}

/// Segmenter thresholds (`docs/08-AUDIO.md` §2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadConfig {
    /// Probability at or above which a frame is speech.
    pub threshold: f32,
    /// Probability below which speech counts as stopped (hysteresis).
    pub neg_threshold: f32,
    /// Silence after speech that may end the utterance if the decider agrees.
    pub pause_ms: u32,
    /// Silence after speech that always ends the utterance (hands-free modes).
    pub end_ms: u32,
    /// Speech shorter than this is ignored (clicks, coughs).
    pub min_speech_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            neg_threshold: 0.35,
            pause_ms: 250,
            end_ms: 500,
            min_speech_ms: 96,
        }
    }
}

/// What the segmenter noticed after a frame. Positions are 16 kHz sample indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    /// Speech started at `at`.
    SpeechStart {
        /// First speech sample.
        at: u64,
    },
    /// `pause_ms` of silence after speech: ask the decider whether the request is complete.
    Pause {
        /// Where the silence began.
        at: u64,
    },
    /// `end_ms` of silence after speech: the utterance is over.
    SpeechEnd {
        /// First speech sample.
        start: u64,
        /// Where the silence began (end of speech).
        end: u64,
    },
}

/// Turns frame probabilities into [`VadEvent`]s.
#[derive(Debug, Clone)]
pub struct Segmenter {
    config: VadConfig,
    /// Samples seen so far.
    position: u64,
    /// Start of the candidate or confirmed speech.
    speech_start: Option<u64>,
    /// Whether `speech_start` has lasted `min_speech_ms`.
    confirmed: bool,
    /// Start of the current silence after speech.
    silence_start: Option<u64>,
    paused: bool,
}

const fn ms_to_samples(ms: u32) -> u64 {
    ms as u64 * SAMPLE_RATE as u64 / 1_000
}

impl Segmenter {
    /// A segmenter at position 0.
    #[must_use]
    pub const fn new(config: VadConfig) -> Self {
        Self {
            config,
            position: 0,
            speech_start: None,
            confirmed: false,
            silence_start: None,
            paused: false,
        }
    }

    /// True while inside confirmed speech (including a short pause).
    #[must_use]
    pub const fn in_speech(&self) -> bool {
        self.confirmed
    }

    /// Feeds the probability of the next frame of `FRAME` samples.
    pub fn push(&mut self, prob: f32) -> Option<VadEvent> {
        let frame_start = self.position;
        self.position += FRAME as u64;
        let speech = prob >= self.config.threshold;
        let silent = prob < self.config.neg_threshold;
        match (self.speech_start, self.confirmed) {
            (None, _) => {
                if speech {
                    self.speech_start = Some(frame_start);
                    return self.confirm_if_long();
                }
                None
            }
            (Some(_), false) => {
                if silent {
                    self.speech_start = None;
                    return None;
                }
                self.confirm_if_long()
            }
            (Some(start), true) => {
                if speech {
                    self.silence_start = None;
                    self.paused = false;
                    return None;
                }
                if !silent {
                    return None;
                }
                let silence = *self.silence_start.get_or_insert(frame_start);
                let silent_for = self.position - silence;
                if silent_for >= ms_to_samples(self.config.end_ms) {
                    self.speech_start = None;
                    self.confirmed = false;
                    self.silence_start = None;
                    self.paused = false;
                    return Some(VadEvent::SpeechEnd {
                        start,
                        end: silence,
                    });
                }
                if !self.paused && silent_for >= ms_to_samples(self.config.pause_ms) {
                    self.paused = true;
                    return Some(VadEvent::Pause { at: silence });
                }
                None
            }
        }
    }

    fn confirm_if_long(&mut self) -> Option<VadEvent> {
        let start = self.speech_start?;
        if self.position - start >= ms_to_samples(self.config.min_speech_ms) {
            self.confirmed = true;
            return Some(VadEvent::SpeechStart { at: start });
        }
        None
    }
}

/// Speech span of a finished push-to-talk recording, for trimming silence: `(start, end)`
/// sample indices with `pad_ms` kept on both sides, or `None` when there is no speech.
///
/// # Errors
/// Fails when the model fails.
pub fn speech_span(
    model: &mut dyn SpeechModel,
    samples: &[f32],
    config: VadConfig,
    pad_ms: u32,
) -> Result<Option<(usize, usize)>, VadError> {
    model.reset();
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    let min_frames = usize::try_from(ms_to_samples(config.min_speech_ms))
        .unwrap_or(usize::MAX)
        .div_ceil(FRAME)
        .max(1);
    let mut run = 0usize;
    for (index, frame) in samples.chunks_exact(FRAME).enumerate() {
        if model.speech_prob(frame)? >= config.threshold {
            run += 1;
            if run >= min_frames {
                first.get_or_insert((index + 1 - run) * FRAME);
                last = (index + 1) * FRAME;
            }
        } else {
            run = 0;
        }
    }
    let pad = usize::try_from(ms_to_samples(pad_ms)).unwrap_or(0);
    Ok(first.map(|first| (first.saturating_sub(pad), (last + pad).min(samples.len()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(segmenter: &mut Segmenter, probs: &[f32]) -> Vec<VadEvent> {
        probs.iter().filter_map(|&p| segmenter.push(p)).collect()
    }

    const FRAMES_PER_100_MS: usize = 3; // 3 × 32 ms ≈ 100 ms

    #[test]
    fn speech_then_silence_gives_start_pause_end() {
        let mut segmenter = Segmenter::new(VadConfig::default());
        let mut probs = vec![0.0; 5];
        probs.extend([0.9; 10]);
        probs.extend([0.1; 20]);
        let events = feed(&mut segmenter, &probs);
        let frame = FRAME as u64;
        assert_eq!(
            events,
            [
                VadEvent::SpeechStart { at: 5 * frame },
                VadEvent::Pause { at: 15 * frame },
                VadEvent::SpeechEnd {
                    start: 5 * frame,
                    end: 15 * frame
                },
            ]
        );
        assert!(!segmenter.in_speech());
    }

    #[test]
    fn short_clicks_are_ignored() {
        let mut segmenter = Segmenter::new(VadConfig::default());
        let events = feed(&mut segmenter, &[0.0, 0.9, 0.9, 0.0, 0.0, 0.9, 0.0]);
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn hysteresis_keeps_speech_through_uncertain_frames() {
        let mut segmenter = Segmenter::new(VadConfig::default());
        let mut probs = vec![0.9; FRAMES_PER_100_MS * 2];
        // 0.4 is below the start threshold but above the stop threshold.
        probs.extend([0.4; 30]);
        let events = feed(&mut segmenter, &probs);
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(segmenter.in_speech());
    }

    #[test]
    fn resuming_speech_after_a_pause_continues_the_utterance() {
        let mut segmenter = Segmenter::new(VadConfig::default());
        let mut probs = vec![0.9; 6];
        probs.extend([0.1; 9]); // ~288 ms: pause, not end
        probs.extend([0.9; 6]);
        probs.extend([0.1; 16]); // ~512 ms: end
        let events = feed(&mut segmenter, &probs);
        let kinds: Vec<_> = events
            .iter()
            .map(|e| match e {
                VadEvent::SpeechStart { .. } => "start",
                VadEvent::Pause { .. } => "pause",
                VadEvent::SpeechEnd { .. } => "end",
            })
            .collect();
        assert_eq!(kinds, ["start", "pause", "pause", "end"]);
        assert_eq!(
            events[3],
            VadEvent::SpeechEnd {
                start: 0,
                end: 21 * FRAME as u64
            }
        );
    }

    struct Scripted(Vec<f32>, usize);

    impl SpeechModel for Scripted {
        fn speech_prob(&mut self, _frame: &[f32]) -> Result<f32, VadError> {
            let prob = self.0.get(self.1).copied().unwrap_or(0.0);
            self.1 += 1;
            Ok(prob)
        }

        fn reset(&mut self) {
            self.1 = 0;
        }
    }

    #[test]
    fn speech_span_pads_and_clamps() {
        let mut model = Scripted(vec![0.0, 0.0, 0.9, 0.9, 0.9, 0.0, 0.0, 0.0], 0);
        let samples = vec![0.0; FRAME * 8];
        let span = speech_span(&mut model, &samples, VadConfig::default(), 32).unwrap();
        assert_eq!(span, Some((2 * FRAME - 512, 5 * FRAME + 512)));
        let mut silent = Scripted(vec![0.0; 8], 0);
        assert_eq!(
            speech_span(&mut silent, &samples, VadConfig::default(), 32).unwrap(),
            None
        );
    }
}
