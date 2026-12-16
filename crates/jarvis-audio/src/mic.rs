//! Microphone capture with `cpal` (WASAPI on Windows): 16 kHz mono f32 into a 30 s ring.
//!
//! The mic is open only while a [`Mic`] exists (privacy, `docs/08-AUDIO.md` §1): drop it
//! as soon as push-to-talk is released.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use crate::resample::{Resampler, to_mono};
use crate::ring::RingBuffer;

/// Sample rate delivered to VAD/STT.
pub const SAMPLE_RATE: u32 = 16_000;
/// Seconds of audio kept in the ring buffer.
pub const RING_SECONDS: usize = 30;

/// Microphone errors.
#[derive(Debug, thiserror::Error)]
pub enum MicError {
    /// No input device (or none with that name).
    #[error("no microphone found{0}")]
    NoDevice(String),
    /// The device or stream could not be opened.
    #[error("cannot open the microphone: {0}")]
    Open(String),
}

/// Names of the available input devices.
///
/// # Errors
/// Fails when the audio system cannot list devices.
pub fn input_devices() -> Result<Vec<String>, MicError> {
    let host = cpal::default_host();
    let devices = host
        .input_devices()
        .map_err(|e| MicError::Open(e.to_string()))?;
    Ok(devices.map(|device| device_name(&device)).collect())
}

fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map_or_else(|_| "unknown device".to_owned(), |d| d.name().to_owned())
}

struct Shared {
    ring: Mutex<RingBuffer>,
    /// RMS level of the latest chunk, as `f32` bits.
    level: AtomicU32,
    failed: AtomicBool,
}

/// An open microphone. Dropping it closes the device.
pub struct Mic {
    _stream: cpal::Stream,
    shared: Arc<Shared>,
    device: String,
    device_rate: u32,
}

impl Mic {
    /// Opens `device` (`"default"` or a name substring, case-insensitive) and starts
    /// recording into the ring buffer.
    ///
    /// # Errors
    /// Fails when no matching device exists or the stream cannot start.
    pub fn open(device: &str) -> Result<Self, MicError> {
        let host = cpal::default_host();
        let device = pick_device(&host, device)?;
        let name = device_name(&device);
        let supported = device
            .default_input_config()
            .map_err(|e| MicError::Open(e.to_string()))?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let device_rate = config.sample_rate;
        let shared = Arc::new(Shared {
            ring: Mutex::new(RingBuffer::new(SAMPLE_RATE as usize * RING_SECONDS)),
            level: AtomicU32::new(0),
            failed: AtomicBool::new(false),
        });
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, config, &shared),
            SampleFormat::I16 => build::<i16>(&device, config, &shared),
            SampleFormat::I32 => build::<i32>(&device, config, &shared),
            SampleFormat::U16 => build::<u16>(&device, config, &shared),
            SampleFormat::F64 => build::<f64>(&device, config, &shared),
            other => Err(MicError::Open(format!("unsupported sample format {other}"))),
        }?;
        stream.play().map_err(|e| MicError::Open(e.to_string()))?;
        tracing::info!(device = %name, rate = device_rate, ?format, "microphone open");
        Ok(Self {
            _stream: stream,
            shared,
            device: name,
            device_rate,
        })
    }

    /// The device's name.
    #[must_use]
    pub fn device(&self) -> &str {
        &self.device
    }

    /// The device's native sample rate (before resampling to 16 kHz).
    #[must_use]
    pub const fn device_rate(&self) -> u32 {
        self.device_rate
    }

    /// Ring position after the newest sample; pass it to [`Mic::read_since`] later.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.shared
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .position()
    }

    /// 16 kHz mono samples recorded since `from`, and how many were already overwritten.
    #[must_use]
    pub fn read_since(&self, from: u64) -> (Vec<f32>, u64) {
        self.shared
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read_since(from)
    }

    /// RMS level (0..1) of the latest audio chunk, for the overlay's listening rings.
    #[must_use]
    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    /// True after the stream reported an error (device unplugged, …).
    #[must_use]
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Relaxed)
    }
}

fn pick_device(host: &cpal::Host, wanted: &str) -> Result<cpal::Device, MicError> {
    let wanted = wanted.trim();
    if wanted.is_empty() || wanted.eq_ignore_ascii_case("default") {
        return host
            .default_input_device()
            .ok_or_else(|| MicError::NoDevice(String::new()));
    }
    let needle = wanted.to_lowercase();
    host.input_devices()
        .map_err(|e| MicError::Open(e.to_string()))?
        .find(|device| device_name(device).to_lowercase().contains(&needle))
        .ok_or_else(|| MicError::NoDevice(format!(" named `{wanted}`")))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, MicError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE);
    let data_shared = Arc::clone(shared);
    let error_shared = Arc::clone(shared);
    let mut converted: Vec<f32> = Vec::new();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                converted.clear();
                converted.extend(data.iter().map(|&s| f32::from_sample(s)));
                let mono = to_mono(&converted, channels);
                let samples = resampler.process(&mono);
                if samples.is_empty() {
                    return;
                }
                data_shared
                    .level
                    .store(rms(&samples).to_bits(), Ordering::Relaxed);
                data_shared
                    .ring
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(&samples);
            },
            move |err| {
                tracing::warn!(%err, "microphone stream error");
                error_shared.failed.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| MicError::Open(e.to_string()))
}

#[allow(clippy::cast_precision_loss)]
fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_of_silence_and_full_scale() {
        assert!(rms(&[]).abs() < f32::EPSILON);
        assert!(rms(&[0.0; 4]).abs() < f32::EPSILON);
        assert!((rms(&[1.0, -1.0]) - 1.0).abs() < 1e-6);
    }

    /// Needs a microphone; run by hand with `cargo test -p jarvis-audio -- --ignored`.
    #[test]
    #[ignore = "uses the real microphone"]
    fn records_one_second_from_the_default_microphone() {
        let mic = Mic::open("default").unwrap();
        let start = mic.position();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let (samples, dropped) = mic.read_since(start);
        assert_eq!(dropped, 0);
        assert!(samples.len() > 12_000, "{} samples", samples.len());
        assert!(!mic.failed());
    }
}
