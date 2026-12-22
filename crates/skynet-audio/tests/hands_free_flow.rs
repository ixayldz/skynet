//! T7.11: hands-free flow with a fake microphone, the real VAD and a fake STT (offline).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use skynet_audio::{
    AudioSource, HandsFree, LangHint, MicError, Recording, SileroVad, Stt, SttError, SttEvent,
    SttSession, VoiceEvent, decode_wav,
};
use tokio::sync::mpsc;

/// Plays its samples in real time from the moment it is opened, then silence.
struct Tape(Vec<f32>);
struct Playing(Vec<f32>, Instant);

impl AudioSource for Tape {
    fn open(&self) -> Result<Box<dyn Recording>, MicError> {
        Ok(Box::new(Playing(self.0.clone(), Instant::now())))
    }
}

impl Recording for Playing {
    fn position(&self) -> u64 {
        u64::try_from(self.1.elapsed().as_millis()).unwrap() * 16
    }

    fn read_since(&self, from: u64) -> (Vec<f32>, u64) {
        let samples = (from..self.position())
            .map(|i| {
                let i = usize::try_from(i).unwrap();
                self.0.get(i).copied().unwrap_or(0.0)
            })
            .collect();
        (samples, 0)
    }
}

struct Echo;

#[async_trait]
impl Stt for Echo {
    async fn start(&self, _lang: LangHint) -> Result<SttSession, SttError> {
        let (audio_tx, mut audio) = mpsc::channel::<Vec<f32>>(8);
        let (tx, events) = mpsc::channel(1);
        tokio::spawn(async move {
            while audio.recv().await.is_some() {}
            let _ = tx
                .send(SttEvent::Final {
                    text: "tamam".to_owned(),
                    lang: "tr".to_owned(),
                    confidence: 1.0,
                })
                .await;
        });
        Ok(SttSession { audio_tx, events })
    }
}

fn tape() -> Arc<Tape> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/speech_en.wav");
    let (speech, _) = decode_wav(&std::fs::read(path).unwrap()).unwrap();
    let mut audio = vec![0.0; 8_000];
    audio.extend(speech);
    Arc::new(Tape(audio))
}

#[tokio::test]
async fn a_spoken_sentence_becomes_a_transcript_without_a_key() {
    let vad = Box::new(SileroVad::new().unwrap());
    let flow = HandsFree::new(tape(), Arc::new(Echo), vad, LangHint::Tr);
    let (tx, mut events) = mpsc::channel(8);
    let task = tokio::spawn(flow.run(Arc::new(|| false), tx));
    let mut seen = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(15), events.recv()).await {
        let last = matches!(event, VoiceEvent::Transcript { .. });
        seen.push(event);
        if last {
            break;
        }
    }
    assert_eq!(seen.first(), Some(&VoiceEvent::Listening));
    assert!(matches!(seen.last(), Some(VoiceEvent::Transcript { text, .. }) if text == "tamam"));
    // Closing the session closes the microphone.
    drop(events);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn nothing_is_heard_while_skynet_speaks() {
    let vad = Box::new(SileroVad::new().unwrap());
    let flow = HandsFree::new(tape(), Arc::new(Echo), vad, LangHint::Tr);
    let (tx, mut events) = mpsc::channel(8);
    let speaking = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&speaking);
    let _task = tokio::spawn(flow.run(Arc::new(move || flag.load(Ordering::SeqCst)), tx));
    let heard = tokio::time::timeout(Duration::from_secs(4), events.recv()).await;
    assert!(heard.is_err(), "{heard:?}");
}
