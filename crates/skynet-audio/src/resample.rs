//! Streaming windowed-sinc resampler and down-mixing to mono.
//!
//! Speech only needs 16 kHz mono; this converts any device rate (44.1/48 kHz, …) with a
//! Hann-windowed sinc low-pass so frequencies above the new Nyquist do not alias.

// Sample positions stay far below 2^52, so u64 → f64 conversions are exact in practice.
#![allow(clippy::cast_precision_loss)]

use std::f64::consts::PI;

/// Half the number of filter taps (taps on each side of the interpolation point).
const HALF_TAPS: usize = 16;

/// Averages interleaved frames of `channels` samples into one mono sample each.
#[must_use]
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    #[allow(clippy::cast_precision_loss)]
    let scale = 1.0 / channels as f32;
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

/// Converts a mono stream from `in_rate` to `out_rate`, chunk by chunk.
#[derive(Debug, Clone)]
pub struct Resampler {
    in_rate: u32,
    out_rate: u32,
    /// Input samples kept for the filter (the window around the next output).
    history: Vec<f32>,
    /// Absolute input index of `history[0]`.
    history_start: u64,
    /// Index of the next output sample.
    next_out: u64,
    /// Low-pass cutoff as a fraction of the input rate (0..0.5).
    cutoff: f64,
}

impl Resampler {
    /// A resampler from `in_rate` Hz to `out_rate` Hz (both > 0).
    #[must_use]
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        // Keep 90% of the lower Nyquist frequency to leave room for the filter's roll-off.
        let cutoff = 0.45 * f64::from(in_rate.min(out_rate)) / f64::from(in_rate);
        Self {
            in_rate,
            out_rate,
            history: Vec::new(),
            history_start: 0,
            next_out: 0,
            cutoff,
        }
    }

    /// True when no conversion is needed.
    #[must_use]
    pub const fn is_passthrough(&self) -> bool {
        self.in_rate == self.out_rate
    }

    /// Feeds `input` and returns every output sample that can be computed so far.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.is_passthrough() {
            return input.to_vec();
        }
        self.history.extend_from_slice(input);
        let available_end = self.history_start + self.history.len() as u64;
        let mut out = Vec::new();
        loop {
            // Position of the next output sample on the input time axis.
            let pos = self.next_out as f64 * f64::from(self.in_rate) / f64::from(self.out_rate);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let center = pos.floor() as u64;
            if center + HALF_TAPS as u64 >= available_end {
                break;
            }
            out.push(self.sample_at(pos, center));
            self.next_out += 1;
        }
        self.trim();
        out
    }

    fn sample_at(&self, pos: f64, center: u64) -> f32 {
        let first = center.saturating_sub(HALF_TAPS as u64 - 1);
        let last = center + HALF_TAPS as u64;
        let mut acc = 0.0f64;
        let mut weight = 0.0f64;
        for index in first..=last {
            let t = pos - index as f64;
            let w = self.kernel(t);
            weight += w;
            if index >= self.history_start {
                #[allow(clippy::cast_possible_truncation)]
                let offset = (index - self.history_start) as usize;
                if let Some(&sample) = self.history.get(offset) {
                    acc += f64::from(sample) * w;
                }
            }
        }
        // Normalize so a constant signal keeps its level (DC gain 1).
        #[allow(clippy::cast_possible_truncation)]
        if weight.abs() > f64::EPSILON {
            (acc / weight) as f32
        } else {
            0.0
        }
    }

    /// Windowed-sinc filter value at distance `t` input samples.
    fn kernel(&self, t: f64) -> f64 {
        let half = HALF_TAPS as f64;
        if t.abs() >= half {
            return 0.0;
        }
        let x = 2.0 * self.cutoff * t;
        let sinc = if x.abs() < 1e-12 {
            1.0
        } else {
            (PI * x).sin() / (PI * x)
        };
        let window = f64::midpoint(1.0, (PI * t / half).cos());
        sinc * window
    }

    /// Drops input samples no future output needs.
    fn trim(&mut self) {
        let pos = self.next_out as f64 * f64::from(self.in_rate) / f64::from(self.out_rate);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let keep_from = (pos.floor() as u64).saturating_sub(HALF_TAPS as u64);
        if keep_from > self.history_start {
            #[allow(clippy::cast_possible_truncation)]
            let drop = ((keep_from - self.history_start) as usize).min(self.history.len());
            self.history.drain(..drop);
            self.history_start += drop as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::cast_possible_truncation)]
    fn sine(freq: f64, rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * PI * freq * i as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    #[allow(clippy::cast_precision_loss)]
    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn mono_averages_channels() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), [0.5, 0.5]);
        assert_eq!(to_mono(&[0.25, 0.75], 1), [0.25, 0.75]);
    }

    #[test]
    fn output_length_follows_the_rate_ratio_across_chunks() {
        let mut resampler = Resampler::new(48_000, 16_000);
        let input = sine(440.0, 48_000, 48_000);
        let mut out = Vec::new();
        for chunk in input.chunks(480) {
            out.extend(resampler.process(chunk));
        }
        // One second in, one second out, minus the filter's look-ahead.
        assert!((15_990..=16_000).contains(&out.len()), "{}", out.len());
        let mut odd = Resampler::new(44_100, 16_000);
        let mut out = Vec::new();
        for chunk in sine(440.0, 44_100, 44_100).chunks(441) {
            out.extend(odd.process(chunk));
        }
        assert!((15_990..=16_000).contains(&out.len()), "{}", out.len());
    }

    #[test]
    fn speech_band_tone_keeps_its_level() {
        let mut resampler = Resampler::new(48_000, 16_000);
        let out = resampler.process(&sine(1_000.0, 48_000, 48_000));
        let level = rms(&out[100..out.len() - 100]);
        assert!(
            (level - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02,
            "{level}"
        );
    }

    #[test]
    fn tones_above_the_new_nyquist_are_filtered_out() {
        let mut resampler = Resampler::new(48_000, 16_000);
        // 12 kHz would alias to 4 kHz at 16 kHz without the low-pass filter.
        let out = resampler.process(&sine(12_000.0, 48_000, 48_000));
        let level = rms(&out[100..out.len() - 100]);
        assert!(level < 0.01, "{level}");
    }

    #[test]
    fn same_rate_is_passthrough() {
        let mut resampler = Resampler::new(16_000, 16_000);
        assert!(resampler.is_passthrough());
        assert_eq!(resampler.process(&[0.1, 0.2]), [0.1, 0.2]);
    }
}
