//! Microphone capture, VAD, STT adapters and TTS adapters (`docs/08-AUDIO.md`).
//!
//! T2.1: microphone capture to 16 kHz mono f32 in a 30 s ring buffer.

#![warn(clippy::pedantic)]

mod mic;
mod resample;
mod ring;
mod wav;

pub use mic::{Mic, MicError, RING_SECONDS, SAMPLE_RATE, input_devices};
pub use resample::{Resampler, to_mono};
pub use ring::RingBuffer;
pub use wav::encode_wav;
