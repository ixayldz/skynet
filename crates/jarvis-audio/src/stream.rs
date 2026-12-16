//! Streaming playback for realtime voices (T5.5): PCM chunks are queued as they arrive and
//! played on one output stream; `clear` drops what is queued (barge-in, Esc×2).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::resample::Resampler;
use crate::tts::TtsError;

/// 16-bit PCM to f32 (-1..1).
#[must_use]
pub fn pcm16_to_f32(samples: &[i16]) -> Vec<f32> {
    samples
        .iter()
        .map(|&s| (f32::from(s) / 32767.0).max(-1.0))
        .collect()
}

/// f32 (-1..1, clamped) to 16-bit PCM.
#[must_use]
pub fn f32_to_pcm16(samples: &[f32]) -> Vec<i16> {
    #[allow(clippy::cast_possible_truncation)]
    samples
        .iter()
        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
        .collect()
}

/// Plays a stream of mono chunks on the default output device.
pub struct StreamPlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    resampler: Mutex<Resampler>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StreamPlayer {
    /// Opens the default output device for chunks at `in_rate` Hz.
    ///
    /// # Errors
    /// [`TtsError::Output`] when there is no usable output device.
    pub fn start(in_rate: u32) -> Result<Self, TtsError> {
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, TtsError>>();
        let (cb_queue, thread_stop) = (Arc::clone(&queue), Arc::clone(&stop));
        // The cpal stream lives on its own thread for its whole life.
        let thread = std::thread::Builder::new()
            .name("jarvis-stream-player".to_owned())
            .spawn(move || {
                let opened = open_stream(cb_queue);
                let stream = match opened {
                    Ok((stream, rate)) => {
                        let _ = ready_tx.send(Ok(rate));
                        stream
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                while !thread_stop.load(Ordering::Acquire) {
                    std::thread::park();
                }
                drop(stream);
            })
            .map_err(|e| TtsError::Output(e.to_string()))?;
        let device_rate = ready_rx
            .recv()
            .map_err(|_| TtsError::Output("the audio output thread stopped".to_owned()))??;
        Ok(Self {
            queue,
            resampler: Mutex::new(Resampler::new(in_rate, device_rate)),
            stop,
            thread: Some(thread),
        })
    }

    /// Queues 16-bit PCM at the rate given to [`StreamPlayer::start`].
    pub fn push_pcm16(&self, samples: &[i16]) {
        let resampled = self
            .resampler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .process(&pcm16_to_f32(samples));
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(resampled);
    }

    /// Drops everything queued; playback goes silent at once.
    pub fn clear(&self) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Whether audio is still queued.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        !self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

impl Drop for StreamPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn open_stream(queue: Arc<Mutex<VecDeque<f32>>>) -> Result<(cpal::Stream, u32), TtsError> {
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
    let rate = config.sample_rate;
    let channels = usize::from(config.channels.max(1));
    let stream = device
        .build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
                for frame in out.chunks_mut(channels) {
                    frame.fill(queue.pop_front().unwrap_or(0.0));
                }
            },
            |err| tracing::warn!(%err, "audio output error"),
            None,
        )
        .map_err(|e| TtsError::Output(e.to_string()))?;
    stream.play().map_err(|e| TtsError::Output(e.to_string()))?;
    Ok((stream, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_round_trips() {
        let samples = [0i16, 1000, -1000, i16::MAX, i16::MIN + 1];
        assert_eq!(f32_to_pcm16(&pcm16_to_f32(&samples)), samples);
        assert_eq!(f32_to_pcm16(&[2.0, -2.0]), [i16::MAX, -i16::MAX]);
    }
}
