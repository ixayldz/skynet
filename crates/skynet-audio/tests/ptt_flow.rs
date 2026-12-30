//! T2.4: push-to-talk flow with a fake microphone and a fake STT (offline).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use skynet_audio::{
    AudioSource, LangHint, MicError, PttSignal, PushToTalk, Recording, SileroVad, Stt, SttError,
    SttEvent, SttSession, VoiceEvent, decode_wav,
};
use tokio::sync::mpsc;

/// What the fake STT received: `(samples, language hint)` per utterance.
type Received = Arc<Mutex<Vec<(usize, LangHint)>>>;

/// A "microphone" whose recording already contains `samples`.
struct FakeSource {
    samples: Vec<f32>,
    opened: Mutex<u32>,
    fail: bool,
}

struct FakeRecording(Vec<f32>);

impl Recording for FakeRecording {
    fn position(&self) -> u64 {
        0
    }

    fn read_since(&self, _from: u64) -> (Vec<f32>, u64) {
        (self.0.clone(), 0)
    }
}

impl AudioSource for FakeSource {
    fn open(&self) -> Result<Box<dyn Recording>, MicError> {
        if self.fail {
            return Err(MicError::NoDevice(String::new()));
        }
        *self.opened.lock().unwrap() += 1;
        Ok(Box::new(FakeRecording(self.samples.clone())))
    }
}

/// Records how much audio it got and the language hint; answers with `replies`.
struct FakeStt {
    replies: Vec<SttEvent>,
    got: Received,
}

#[async_trait]
impl Stt for FakeStt {
    async fn start(&self, lang: LangHint) -> Result<SttSession, SttError> {
        let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<f32>>(8);
        let (events_tx, events) = mpsc::channel(8);
        let replies = self.replies.clone();
        let got = Arc::clone(&self.got);
        tokio::spawn(async move {
            let mut total = 0;
            while let Some(chunk) = audio_rx.recv().await {
                total += chunk.len();
            }
            got.lock().unwrap().push((total, lang));
            for reply in replies {
                if events_tx.send(reply).await.is_err() {
                    break;
                }
            }
        });
        Ok(SttSession { audio_tx, events })
    }
}

fn speech_with_silence() -> (Vec<f32>, usize) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/speech_en.wav");
    let (speech, _) = decode_wav(&std::fs::read(path).unwrap()).unwrap();
    let mut audio = vec![0.0; 16_000];
    audio.extend(&speech);
    audio.extend(vec![0.0; 16_000]);
    (audio, speech.len())
}

fn flow(samples: Vec<f32>, reply: SttEvent, fail: bool) -> (PushToTalk, Arc<FakeSource>, Received) {
    flow_replies(samples, vec![reply], fail)
}

fn flow_replies(
    samples: Vec<f32>,
    replies: Vec<SttEvent>,
    fail: bool,
) -> (PushToTalk, Arc<FakeSource>, Received) {
    let source = Arc::new(FakeSource {
        samples,
        opened: Mutex::new(0),
        fail,
    });
    let got = Arc::new(Mutex::new(Vec::new()));
    let stt = Arc::new(FakeStt {
        replies,
        got: Arc::clone(&got),
    });
    let ptt = PushToTalk::new(
        source.clone(),
        stt,
        Box::new(SileroVad::new().unwrap()),
        LangHint::Tr,
    );
    (ptt, source, got)
}

async fn hold(ptt: PushToTalk, hold_for: Duration) -> Vec<VoiceEvent> {
    let (signals_tx, signals) = mpsc::channel(4);
    let (events_tx, mut events) = mpsc::channel(8);
    let task = tokio::spawn(async move { ptt.run(signals, events_tx).await });
    signals_tx.send(PttSignal::Down).await.unwrap();
    tokio::time::sleep(hold_for).await;
    signals_tx.send(PttSignal::Up).await.unwrap();
    drop(signals_tx);
    task.await.unwrap();
    let mut out = Vec::new();
    while let Some(event) = events.recv().await {
        out.push(event);
    }
    out
}

#[tokio::test]
async fn authorized_preview_precedes_key_up_and_never_replaces_final_stt() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (audio, _) = speech_with_silence();
    let (ptt, _, got) = flow(
        audio,
        SttEvent::Final {
            text: "open my notes".to_owned(),
            lang: "en".to_owned(),
            confidence: 1.0,
        },
        false,
    );
    let permission = Arc::new(AtomicBool::new(false));
    let ptt = ptt.with_preview(Arc::clone(&permission));
    let (tx, signals) = mpsc::channel(4);
    let (events_tx, mut events) = mpsc::channel(8);
    let task = tokio::spawn(async move { ptt.run(signals, events_tx).await });
    tx.send(PttSignal::Down).await.unwrap();
    assert_eq!(events.recv().await, Some(VoiceEvent::Listening));
    permission.store(true, Ordering::Release);
    let preview = tokio::time::timeout(Duration::from_secs(8), events.recv())
        .await
        .unwrap();
    assert_eq!(
        preview,
        Some(VoiceEvent::Preview("open my notes".to_owned()))
    );
    assert_eq!(got.lock().unwrap().len(), 1);
    assert!(!permission.load(Ordering::Acquire));
    // Without a new permission nothing more is recognized; with one, the prefix is heard again.
    let quiet = tokio::time::timeout(Duration::from_millis(300), events.recv()).await;
    assert!(quiet.is_err());
    permission.store(true, Ordering::Release);
    let more = tokio::time::timeout(Duration::from_secs(8), events.recv()).await;
    assert!(matches!(more, Ok(Some(VoiceEvent::Preview(_)))));
    tx.send(PttSignal::Up).await.unwrap();
    drop(tx);
    task.await.unwrap();
    assert!(matches!(
        events.recv().await,
        Some(VoiceEvent::Transcribing { .. })
    ));
    assert!(matches!(
        events.recv().await,
        Some(VoiceEvent::Transcript { .. })
    ));
    assert_eq!(got.lock().unwrap().len(), 3);
    assert_eq!(events.recv().await, None);
}

#[tokio::test]
async fn a_hold_records_trims_and_transcribes() {
    let (audio, speech_len) = speech_with_silence();
    let total = audio.len();
    let reply = SttEvent::Final {
        text: "arama kutusuna kedi yaz".to_owned(),
        lang: "tr".to_owned(),
        confidence: 1.0,
    };
    let (ptt, source, got) = flow(audio, reply, false);
    let events = hold(ptt, Duration::from_millis(300)).await;
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], VoiceEvent::Listening);
    assert!(matches!(events[1], VoiceEvent::Transcribing { seconds } if seconds > 3.0));
    assert_eq!(
        events[2],
        VoiceEvent::Transcript {
            text: "arama kutusuna kedi yaz".to_owned(),
            lang: "tr".to_owned()
        }
    );
    assert_eq!(*source.opened.lock().unwrap(), 1);
    let got = got.lock().unwrap();
    let (sent, lang) = got[0];
    assert_eq!(lang, LangHint::Tr);
    assert!(
        sent < total,
        "leading/trailing silence trimmed ({sent} of {total})"
    );
    assert!(
        sent + 16_000 >= speech_len,
        "speech kept ({sent}, speech {speech_len})"
    );
}

#[tokio::test]
async fn streamed_partials_are_forwarded_before_the_transcript() {
    let (audio, _) = speech_with_silence();
    let replies = vec![
        SttEvent::Partial("arama".to_owned()),
        SttEvent::Partial("arama kutusuna kedi".to_owned()),
        SttEvent::Final {
            text: "arama kutusuna kedi yaz".to_owned(),
            lang: "tr".to_owned(),
            confidence: 1.0,
        },
    ];
    let (ptt, _, _) = flow_replies(audio, replies, false);
    let events = hold(ptt, Duration::from_millis(300)).await;
    assert_eq!(events.len(), 5, "{events:?}");
    assert_eq!(events[0], VoiceEvent::Listening);
    assert!(matches!(events[1], VoiceEvent::Transcribing { .. }));
    assert_eq!(events[2], VoiceEvent::Partial("arama".to_owned()));
    assert_eq!(
        events[3],
        VoiceEvent::Partial("arama kutusuna kedi".to_owned())
    );
    assert_eq!(
        events[4],
        VoiceEvent::Transcript {
            text: "arama kutusuna kedi yaz".to_owned(),
            lang: "tr".to_owned()
        }
    );
}

#[tokio::test]
async fn a_short_tap_does_not_record() {
    let (audio, _) = speech_with_silence();
    let (ptt, _, got) = flow(audio, SttEvent::Error("unused".to_owned()), false);
    let events = hold(ptt, Duration::from_millis(10)).await;
    assert_eq!(events, [VoiceEvent::Listening, VoiceEvent::Tap]);
    assert!(got.lock().unwrap().is_empty(), "nothing sent to STT");
}

#[tokio::test]
async fn silence_and_failures_are_reported() {
    let (ptt, _, got) = flow(
        vec![0.0; 32_000],
        SttEvent::Error("unused".to_owned()),
        false,
    );
    let events = hold(ptt, Duration::from_millis(300)).await;
    assert_eq!(events, [VoiceEvent::Listening, VoiceEvent::NoSpeech]);
    assert!(got.lock().unwrap().is_empty());

    let (audio, _) = speech_with_silence();
    let (ptt, _, _) = flow(
        audio.clone(),
        SttEvent::Error("speech service answered 401".to_owned()),
        false,
    );
    let events = hold(ptt, Duration::from_millis(300)).await;
    assert_eq!(
        events.last(),
        Some(&VoiceEvent::Failed(
            "speech service answered 401".to_owned()
        ))
    );

    let (ptt, _, _) = flow(audio, SttEvent::Error("unused".to_owned()), true);
    let events = hold(ptt, Duration::from_millis(10)).await;
    assert!(
        matches!(&events[..], [VoiceEvent::Failed(m)] if m.contains("microphone")),
        "{events:?}"
    );
}
