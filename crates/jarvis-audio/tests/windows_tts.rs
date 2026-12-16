//! T2.5: Windows voices synthesize to memory (no sound is played). Skips languages
//! without an installed voice, so it runs on any machine.
#![cfg(windows)]

use jarvis_audio::{Synth, TtsError, WindowsSynth};

#[test]
fn installed_voices_synthesize_pcm() {
    let synth = WindowsSynth::new().unwrap();
    let voices = WindowsSynth::voices().unwrap();
    eprintln!("voices: {voices:?}");
    let mut spoke = 0;
    for (lang, text) in [("tr", "Görev tamamlandı."), ("en", "Task finished.")] {
        match synth.synthesize(text, lang) {
            Ok(pcm) => {
                eprintln!("{lang}: {} samples at {} Hz", pcm.samples.len(), pcm.rate);
                assert!(pcm.rate >= 8_000);
                assert!(pcm.samples.len() > pcm.rate as usize / 2, "at least 0.5 s");
                let peak = pcm.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                assert!(peak > 0.05, "audible ({peak})");
                spoke += 1;
            }
            Err(TtsError::NoVoice { .. }) => eprintln!("{lang}: no voice installed"),
            Err(other) => panic!("{lang}: {other}"),
        }
    }
    assert_eq!(spoke > 0, !voices.is_empty());
}

#[test]
fn unknown_language_names_the_fix() {
    let synth = WindowsSynth::new().unwrap();
    let err = synth.synthesize("x", "zz").unwrap_err();
    assert!(matches!(err, TtsError::NoVoice { .. }), "{err}");
    assert!(err.to_string().contains("Add voices"));
}

/// Plays silence on the default output and cancels it: measures how fast playback stops.
/// Silent, so nothing is heard; skipped when there is no output device.
#[test]
fn cpal_playback_stops_quickly_on_cancel() {
    use std::time::{Duration, Instant};

    use cpal::traits::HostTrait;
    use jarvis_audio::{CpalPlayer, Pcm, Player};
    use tokio_util::sync::CancellationToken;

    if cpal::default_host().default_output_device().is_none() {
        eprintln!("no output device; skipped");
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let cancel = CancellationToken::new();
    let pcm = Pcm {
        samples: vec![0.0; 16_000 * 5],
        rate: 16_000,
    };
    let (completed, latency) = runtime.block_on(async {
        let playing = CpalPlayer.play(pcm, &cancel);
        tokio::pin!(playing);
        tokio::select! {
            result = &mut playing => (result.unwrap(), Duration::ZERO),
            () = tokio::time::sleep(Duration::from_millis(300)) => {
                let asked = Instant::now();
                cancel.cancel();
                let completed = playing.await.unwrap();
                (completed, asked.elapsed())
            }
        }
    });
    eprintln!("playback stopped {latency:?} after cancel");
    assert!(!completed, "cancelled, not finished");
    assert!(latency < Duration::from_millis(50), "{latency:?}");
}
