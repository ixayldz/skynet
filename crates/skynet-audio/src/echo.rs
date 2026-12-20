//! Batch delay estimation and normalized LMS for 16 kHz Live microphone audio.

use std::collections::VecDeque;

use crate::{SAMPLE_RATE, StreamPlayer};

const HISTORY: usize = 6400; // 400 ms, including the current capture batch.
const TAPS: usize = 96;
const LEAD: usize = 16;

pub(crate) struct Reference {
    samples: VecDeque<f32>,
    phase: u64,
}

impl Reference {
    pub(crate) fn new() -> Self {
        Self {
            samples: VecDeque::from(vec![0.0; HISTORY]),
            phase: 0,
        }
    }

    // Cheap decimation on the output thread. Keep the phase across callbacks.
    pub(crate) fn record(&mut self, sample: f32, rate: u32) {
        self.phase += u64::from(SAMPLE_RATE);
        let rate = u64::from(rate.max(1));
        for _ in 0..(self.phase / rate).min(4) {
            self.samples.pop_front();
            self.samples.push_back(sample);
        }
        self.phase %= rate;
    }

    pub(crate) fn copy_into(&self, output: &mut Vec<f32>) {
        let (first, second) = self.samples.as_slices();
        output.extend_from_slice(first);
        output.extend_from_slice(second);
    }
}

/// Adaptive echo filter for one Live session.
pub struct EchoCanceller {
    history: Vec<f32>,
    weights: [f32; TAPS],
}

impl EchoCanceller {
    pub(crate) fn new() -> Self {
        Self {
            history: Vec::with_capacity(HISTORY),
            weights: [0.0; TAPS],
        }
    }

    /// Reduce correlated playback in a 16 kHz mono capture batch.
    pub fn process(&mut self, player: &StreamPlayer, mic: &mut [f32]) {
        player.snapshot(&mut self.history);
        self.filter(mic);
    }

    fn filter(&mut self, mic: &mut [f32]) {
        let Some(start) = align(&self.history, mic) else {
            self.weights.fill(0.0);
            return;
        };
        // Anchor the dominant path at a fixed tap even when device clocks drift.
        // Train a candidate and only accept it if the batch energy falls.
        let mut candidate = self.weights;
        let mut cleaned = Vec::with_capacity(mic.len());
        for (i, &sample) in mic.iter().enumerate() {
            let end = start + i + LEAD + 1;
            let window = &self.history[end - TAPS..end];
            let residual = sample - dot(&candidate, window);
            let step = 0.45 * residual / (0.001 + dot(window, window));
            for (weight, &x) in candidate.iter_mut().zip(window) {
                *weight += step * x;
            }
            cleaned.push(residual);
        }
        if dot(&cleaned, &cleaned) < dot(mic, mic) {
            self.weights = candidate;
            mic.copy_from_slice(&cleaned);
        } else {
            self.weights.fill(0.0);
        }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn align(history: &[f32], mic: &[f32]) -> Option<usize> {
    if !(640..=3200).contains(&mic.len())
        || history.len() != HISTORY
        || !history.iter().any(|x| x.abs() > 0.001)
    {
        return None;
    }
    // Search every lag using a sparse subset, then require strong full-rate
    // correlation before touching the mic. Unrelated near-end speech passes through.
    let mut best = 0.0;
    let mut offset = None;
    for start in TAPS..=HISTORY - mic.len() - LEAD {
        let mut cross = 0.0;
        let mut energy = 0.0001;
        for i in (0..mic.len()).step_by(7) {
            let x = history[start + i];
            cross += x * mic[i];
            energy += x * x;
        }
        let score = cross * cross / energy;
        if score > best {
            best = score;
            offset = Some(start);
        }
    }
    let start = offset?;
    let x = &history[start..start + mic.len()];
    let cross = dot(x, mic);
    (cross * cross > 0.25 * (dot(x, x) + 0.0001) * dot(mic, mic)).then_some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(mut seed: u32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                f32::from(seed.to_be_bytes()[0]) / 256.0 - 0.5
            })
            .collect()
    }

    #[test]
    fn attenuates_delayed_render_and_reflection() {
        let mut reference = Reference::new();
        let source = noise(43, HISTORY);
        for &sample in &source {
            for _ in 0..3 {
                reference.record(sample, 48_000);
            }
        }
        let mut filter = EchoCanceller::new();
        reference.copy_into(&mut filter.history);
        let mut mic: Vec<_> = (3600..5200)
            .map(|i| 0.6 * source[i] - 0.2 * source[i - 37])
            .collect();
        let original = dot(&mic, &mic);
        filter.filter(&mut mic);
        assert!(dot(&mic, &mic) < original * 0.15);
    }

    #[test]
    fn near_end_dominates_and_silence_resets_filter() {
        let mut filter = EchoCanceller::new();
        filter.history = noise(18, HISTORY);
        let mut mic = noise(89, 1600);
        for (sample, x) in mic.iter_mut().zip(&filter.history[3400..]) {
            *sample += 0.2 * x;
        }
        let original = mic.clone();
        filter.filter(&mut mic);
        assert_eq!(original, mic);
        filter.weights[3] = 0.6;
        filter.history.fill(0.0);
        filter.filter(&mut mic);
        assert!(filter.weights.iter().all(|&x| x.abs() < f32::EPSILON));
        assert_eq!(original, mic);
    }
}
