# 08 — Audio: Mic, VAD, STT, TTS

Crate: `skynet-audio`. Phase 2.

## 1. Microphone
- Phase 2 start: `cpal` (uses WASAPI on Windows), 16 kHz mono f32 (resample with `rubato` if the device gives
  44.1/48 kHz). Ring buffer 30 s.
- Mic is open **only** while PTT is held or a Live session runs (privacy). Show a mic indicator on the overlay.
- Phase 4 upgrade (P1): raw WASAPI with communications category to get the system echo canceller, so barge-in works
  while TTS plays without headphones. Until then barge-in is reliable only with headphones; document it.

## 2. VAD
- Silero VAD v5 ONNX via `ort` (CPU is enough, < 1 ms per 32 ms frame). Speech prob ≥ 0.5 = speech.
- End of utterance (hands-free modes): 500 ms silence, or 250 ms + decider `IsRequestComplete` = yes.
- In PTT mode, release of the key = end of utterance (VAD only trims silence).
- With early planning enabled (07 §8), an idle session may transcribe one VAD-trimmed snapshot
  1.5 seconds into a hold using the selected STT provider. This can incur extra charges. A preview
  never appears as a transcript or answers a question. Releasing the key cancels outstanding
  preview recognition and starts the usual full recording pass, even if preview recognition failed.

## 3. STT

The panel's **Whisper · Local only** preset saves
`models.stt = "openai-compatible:whisper-1@http://127.0.0.1:8000/v1"`.
Run a trusted, locally processing server with that model alias yourself. Skynet installs
no server or weights. Warm-up and transcription bypass proxies, credentials and redirects.
An unavailable server fails transcription without cloud fallback. This setting covers audio
recognition only. The planner may still receive transcripts and TTS has its own settings.
```rust
#[async_trait::async_trait]
pub trait Stt: Send + Sync {
    /// Push audio while the user speaks; receive partial and final transcripts.
    async fn start(&self, lang: LangHint) -> Result<SttSession>;
}
pub struct SttSession { pub audio_tx: mpsc::Sender<Vec<f32>>, pub events: mpsc::Receiver<SttEvent> }
pub enum SttEvent { Partial(String), Final { text: String, lang: String, confidence: f32 }, Error(String) }
pub enum LangHint { Auto, Tr, En }
```
Implementations (in order):
1. `OpenAiCompatibleStt` — `POST {base}/audio/transcriptions` with a WAV of the utterance. Works with
   OpenAI and local servers that implement the endpoint (e.g. faster-whisper servers). Sends `stream=true`
   for streaming-capable models (`gpt-transcribe`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`): SSE
   `transcript.text.delta` events become `SttEvent::Partial` and `transcript.text.done` the `Final`
   transcript. `whisper-1`, plain JSON replies and servers that reject streaming (400/422/501) fall back
   to the final-only JSON response; partials are best-effort and never block the final result.
   A connection that is cut while it is being opened is opened again, up to three times.
   `deepseek:asr` uses DeepSeek's own tool instead (`POST https://api.deepseek.com/v1/tools/asr`, multipart `file`
   only, checked 2026-12-22): 16-bit WAV up to 8 MiB and 120 s, language detected from 21 languages including
   Turkish, no partials. It needs only the DeepSeek key. Choose it in Settings › Speech recognition.
2. `WhisperLocalStt` (P1) — `whisper-rs` (whisper.cpp), model file chosen in settings (`base`/`small`/`large-v3-turbo`
   class); partials by re-decoding the growing buffer every 500 ms on GPU builds.
3. `StreamingCloudStt` (P2) — realtime transcription over WebSocket (provider-specific).
Language: user setting `tr`, `en` or `auto`. Pass the hint; short Turkish utterances are often mis-detected on `auto`.

## 4. TTS
```rust
#[async_trait::async_trait]
pub trait Tts: Send + Sync {
    async fn speak(&self, text: &str, lang: &str, cancel: CancellationToken) -> Result<()>;
}
```
1. `WindowsTts` — `Windows.Media.SpeechSynthesis.SpeechSynthesizer` (feature `Media_SpeechSynthesis`), pick a voice
   matching the language (Turkish voice if installed: "Microsoft Tolga"; else tell the user how to add it), play via
   `cpal`. No network, no key. Default.
2. `OpenAiCompatibleTts` (P1) — `POST {base}/audio/speech`, stream audio chunks, play as they arrive.
- Long replies: split into sentences and start speaking the first sentence immediately.
- `cancel` stops playback within 50 ms (FR-4 barge-in: PTT down or VAD speech → cancel TTS).

Run the Windows output latency check manually on a machine with a default output device.
`cargo test -p skynet-audio --test windows_tts cpal_playback_stops_quickly_on_cancel -- --ignored --nocapture`
plays silence and measures cancellation through stream teardown. The limit is strictly below 50 ms.
Check audible cutoff separately with `skynet say "Görev tamamlandı." --lang tr --stop-after 700`.

## 5. Push-to-talk flow
```
PttDown (guard) → open mic, start STT session, brain.speculative_start()
audio chunks → STT → Partial → brain.on_partial()
PttUp → close mic → STT Final → brain.on_final(text)
```
If the hold is shorter than 250 ms, treat it as a tap: toggle the panel instead of recording.

Where a transcript goes, in this order: a yes/no answer while a confirmation waits, a stop command, the answer to an
open question of the planner, and only then a new task.

### Hands-free session (T7.11, `skynet listen --run --hands-free`, panel: Sesle söyle › Tuşsuz sohbet)
- Off by default and chosen for each session. The panel says that the microphone stays on and that all speech in the room
  goes to the recognition service. The microphone sign stays on the overlay for the whole session.
- `HandsFree` (`hands_free.rs`) reads the microphone every 50 ms and cuts sentences with the VAD: at least 192 ms of
  speech, ended by 800 ms of silence, 25 s at most. The 500 ms of §2 cut people off while they were thinking.
- Recognition does not wait for those 800 ms (T7.12). It starts at the first 250 ms of silence with the sentence so far.
  If the person goes on, that draft is cancelled and the next pause sends the whole sentence again. Nothing of a draft is
  shown, logged or acted on before the sentence is over. Cost: the service may bill each pause of a sentence as well.
- `Stt::warm` opens the connection when speech starts (`GET {base}/models`, no audio), also for the talk key. The planner
  connection is opened then too. The window is read ahead only for a sentence Skynet expects; other sounds never read it.
- While Skynet speaks and 400 ms after, the input is thrown away. So a voice cannot interrupt it here; the talk key does.
- `conversation.rs` decides who is meant. A sentence counts when it has the name ("Skynet, …", "… Skynet"), or when it
  begins within 30 s after the session start, an answer, a question of Skynet, or a press of the talk key. Everything
  else is dropped without being shown or logged. While a task runs only the name, "dur" and an answer to its question
  count. The name alone is answered with "Efendim?".
- Recognition writes the name in several ways ("SkyNet,not", "Sky Net", "Merhabas Kaynet"); the known ones are a list.
- Debug builds play the file in `SKYNET_MIC_WAV` instead of the microphone, to try a whole session without a person.

### Changing a running task (T7.27)

No fixed phrase is needed. What is said while a task runs goes to that task ("hayır, mavi olsun", "bir de tarihi ekle").
"Vazgeç", "boş ver" or "never mind" gives the task up. At a confirmation, a sentence of two or more words that is not a
plain yes refuses that step and changes the task. In a hands-free session the name is needed, except for a sentence that
clearly objects ("hayır, …", "dur, …") within the 30 s window. What the task ended too early to hear becomes the next task.

### Fixed phrases for a separate request (T7.13)

During a planner model wait, start a **complete** new spoken request with one of these phrases.
Hands-free users must include the wake name while a task is running. Open questions and confirmations
still take priority. Speech must start and end within the same task and prompt. Stop cancels the session.

| What happens | Turkish | English |
|---|---|---|
| Stop this goal and start over with a different request | Skynet, düzeltme, Word'ü aç | Skynet, instead, open Word |
| Pause this goal and return after success | Skynet, bu arada, bu pencereyi özetle | Skynet, meanwhile, summarize this window |

Pressing the talk key in push-to-talk mode can cancel a pending model stream before transcription.
The final transcript decides the new goal. A tap, failed recognition or unrelated utterance lets the
planner reobserve. Hands-free interruptions require a final addressed sentence. No premature actions.
A replacement cannot undo earlier changes. Give a complete request because the previous conversation
is left out. A correction affects the active goal only. Up to three parents wait in memory, last in
first out. No suspension during an action, a confirmation, a reflex or routine replay. A failure or
unverified live result stops all parents. Esc twice stops the session. Time and turn limits still apply.
The original planner keeps history and reads the original window again. A different handle, process,
title or newly detected matching file change stops the task. Interrupted work cannot become a recipe.

## 6. Live session (`skynet live`, Phase 5, T5.5)
- `skynet live [--provider openai[:model]|gemini[:model]] [--mode M] [--hwnd H] [--voice V] [--barge-in] [--images]`.
  Asks before starting (`--yes` skips), needs the Esc×2 guard in every mode (it listens and may act), shows the mic
  indicator for the whole session; Esc×2 ends it and silences playback at once.
- Mic: the 16 kHz ring is read every 100 ms, resampled to the provider rate (24 kHz OpenAI, 16 kHz Gemini) and sent
  as PCM16. Half duplex by default: while the model's audio plays (+400 ms) silence is sent instead, so speakers do
  not make the model interrupt itself. Any microphone batch overlapping queued playback or the 400 ms
  tail after the last estimated output frame is muted before resampling, including short bursts between
  polls. This can mute up to one extra batch. `--barge-in` keeps the mic live. A 400 ms rolling reference
  of the samples rendered by this session is aligned with each 40–200 ms capture batch. A 96-tap normalized
  LMS filter suppresses correlated echo if it reduces energy. Weak correlation, unexpected batch sizes
  and missing reference data pass through unchanged. The filter cannot remove unrelated system sounds.
  Test with headphones first. An output device error ends the session.
- Playback: `StreamPlayer` queues 24 kHz chunks on one cpal stream; `Interrupted` clears the queue.
- Screen: the target window (`--hwnd`, else the foreground window at each step) as UI elements, marked as data, at
  the start and after every tool call; `--images` adds a JPEG.
- Tools: `act { lines }` runs IR lines one by one through the safety gate (stops at the first refusal/failure;
  say/ask/done/fail/note lines are skipped — the model speaks instead) and returns the results plus the new screen;
  `observe {}` returns the screen. Configured `[mcp.servers]` tools are listed in the instructions as `mcp server.tool
  {json}` lines, callable through `act` (gated and confirmed like the planner's MCP calls); dry-run only simulates them.
- Confirmations: pill, terminal y/N, or a yes/no in the **user's own** input transcript while a confirmation is open;
  the model can never answer one.
- Reconnect: Gemini Live sessions opt into `sessionResumption`; when the server sends `goAway` the transport opens
  a new socket with the last resumption handle, pauses input until `setupComplete`, and re-sends the screen.
  `skynet live` prints the reconnect and continues (OpenAI sessions still end on socket close).
