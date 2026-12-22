//! Microphone capture, VAD, STT adapters and TTS adapters (`docs/08-AUDIO.md`).
//!
//! T2.1: microphone capture to 16 kHz mono f32 in a 30 s ring buffer.
//! T2.2: Silero VAD v5 (ONNX Runtime, embedded model) and the speech segmenter.
//! T2.3: the `Stt` trait and the OpenAI-compatible transcription adapter.
//! T2.4: the push-to-talk flow (hold → record → trim → transcribe).
//! T2.5: text to speech with Windows voices and cancellable playback.
//! T5.5: streaming playback for realtime voices.

#![warn(clippy::pedantic)]

mod cloud_tts;
mod echo;
mod hands_free;
mod mic;
mod ptt;
mod resample;
mod ring;
mod stream;
mod stt;
mod tts;
mod vad;
mod wav;

pub use cloud_tts::OpenAiCompatibleTts;
pub use echo::EchoCanceller;
pub use hands_free::{HandsFree, Speaking};
pub use mic::{Mic, MicError, RING_SECONDS, SAMPLE_RATE, input_devices};
pub use ptt::{AudioSource, MicSource, PttSignal, PushToTalk, Recording, TAP_MS, VoiceEvent};
pub use resample::{Resampler, to_mono};
pub use ring::RingBuffer;
pub use stream::{StreamPlayer, f32_to_pcm16, pcm16_to_f32};
pub use stt::{
    LangHint, MAX_UTTERANCE_SECONDS, OpenAiCompatibleStt, Stt, SttError, SttEvent, SttSession,
};
#[cfg(windows)]
pub use tts::WindowsSynth;
pub use tts::{
    CpalPlayer, Pcm, Player, SpeechPipeline, Synth, Tts, TtsError, guess_lang, split_sentences,
};
pub use vad::{
    FRAME, Segmenter, SileroVad, SpeechModel, VadConfig, VadError, VadEvent, speech_span,
};
pub use wav::{decode_wav, encode_wav};
