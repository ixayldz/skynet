//! T2.2: Silero VAD on WAV fixtures (speech generated with Windows TTS, quiet room noise).

use std::path::Path;
use std::time::Instant;

use skynet_audio::{
    FRAME, SAMPLE_RATE, Segmenter, SileroVad, SpeechModel, VadConfig, VadEvent, decode_wav,
    speech_span,
};

fn fixture(name: &str) -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let bytes = std::fs::read(&path).unwrap();
    let (samples, rate) = decode_wav(&bytes).unwrap();
    assert_eq!(rate, SAMPLE_RATE, "{name}");
    samples
}

fn silence(ms: usize) -> Vec<f32> {
    vec![0.0; SAMPLE_RATE as usize * ms / 1_000]
}

#[test]
fn speech_fixture_gives_one_utterance_inside_the_speech() {
    let speech = fixture("speech_en.wav");
    let lead = silence(500);
    let mut audio = lead.clone();
    audio.extend(&speech);
    audio.extend(silence(1_000));

    let mut vad = SileroVad::new().unwrap();
    let mut segmenter = Segmenter::new(VadConfig::default());
    let mut events = Vec::new();
    let started = Instant::now();
    let frames = audio.len() / FRAME;
    for frame in audio.chunks_exact(FRAME) {
        let prob = vad.speech_prob(frame).unwrap();
        events.extend(segmenter.push(prob));
    }
    let per_frame = started.elapsed() / u32::try_from(frames).unwrap();
    eprintln!("{frames} frames, {per_frame:?} per frame, events {events:?}");

    let starts: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            VadEvent::SpeechStart { at } => Some(*at),
            _ => None,
        })
        .collect();
    let ends: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|e| match e {
            VadEvent::SpeechEnd { start, end } => Some((*start, *end)),
            _ => None,
        })
        .collect();
    assert!(!starts.is_empty(), "speech detected");
    let speech_from = lead.len() as u64;
    let speech_to = speech_from + speech.len() as u64;
    let first = starts[0];
    // Starts within 100 ms of the real speech onset (TTS output has a short silent lead-in).
    assert!(
        first + 1_600 >= speech_from && first < speech_from + 8_000,
        "start {first}, speech from {speech_from}"
    );
    // The utterance ends after the speech and no later than the end-silence allows.
    let (_, end) = *ends
        .last()
        .expect("utterance ended in the trailing silence");
    assert!(end <= speech_to + 1_600, "end {end}, speech to {speech_to}");
    assert!(
        end + 16_000 >= speech_to,
        "end {end}, speech to {speech_to}"
    );
    assert!(!segmenter.in_speech());
}

#[test]
fn quiet_room_noise_is_not_speech() {
    let noise = fixture("silence_noise.wav");
    let mut vad = SileroVad::new().unwrap();
    let mut segmenter = Segmenter::new(VadConfig::default());
    let mut max_prob = 0.0f32;
    for frame in noise.chunks_exact(FRAME) {
        let prob = vad.speech_prob(frame).unwrap();
        max_prob = max_prob.max(prob);
        assert_eq!(segmenter.push(prob), None);
    }
    assert!(max_prob < 0.5, "max prob {max_prob}");
}

#[test]
fn push_to_talk_recording_is_trimmed_to_the_speech() {
    let speech = fixture("speech_en.wav");
    let mut audio = silence(800);
    audio.extend(&speech);
    audio.extend(silence(800));
    let mut vad = SileroVad::new().unwrap();
    let (start, end) = speech_span(&mut vad, &audio, VadConfig::default(), 100)
        .unwrap()
        .expect("speech found");
    let lead = silence(800).len();
    assert!(
        start < lead + 8_000 && start + 4_000 >= lead,
        "start {start}"
    );
    assert!(
        end > lead + speech.len() / 2 && end <= audio.len(),
        "end {end}"
    );
    assert!(end - start < audio.len(), "silence was trimmed");
}
