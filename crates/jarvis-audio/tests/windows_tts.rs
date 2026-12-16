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
