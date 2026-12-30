//! `skynet listen`: hold the push-to-talk hotkey, speak, release; the transcript is printed
//! and, with `--run`, runs as a task (`docs/08-AUDIO.md` §5, T2.4).

use std::sync::Arc;

#[cfg(debug_assertions)]
use skynet_audio::Recording;
use skynet_audio::{
    AudioSource, HandsFree, LangHint, MicSource, PttSignal, PushToTalk, SileroVad, VoiceEvent,
};
use skynet_brain::{Reflex, ReflexGrammar, Speaker, TaskOutcome, first_observe_request};
use skynet_core::config::Language;
use skynet_core::ir::Point;
use skynet_core::mode::Mode;
use skynet_core::traits::{CompanionState, OverlayCmd, ToastKind};
use skynet_guard::GuardEvent;
use skynet_runtime::WindowsPerceiver;
use skynet_uia::Uia;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::asking::AskHub;
use crate::confirm::{ConfirmHub, VoiceAnswers, parse_yes_no};
use crate::conversation::{self, Conversation, Verdict};
use crate::prefetch::{Partials, Prefetcher};
use crate::run_cmd::{
    Prepared, TaskContext, check_drive_allowed, prepare, prepare_model_free, report_outcome,
    start_guard,
};
use crate::steer::{self, Change};
use crate::stt_cmd::{build_stt, check_stt_key};
use crate::terminal::Terminal;
use crate::{EnvironmentError, TaskStopped};

/// Options of `skynet listen`.
pub struct ListenArgs<'a> {
    pub run: bool,
    pub mode: Mode,
    pub planner: Option<&'a str>,
    pub decider: Option<&'a str>,
    pub stt: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub hwnd: Option<isize>,
    pub yes: bool,
    pub no_overlay: bool,
    /// The microphone stays open and the talk key is not needed.
    pub hands_free: bool,
}

/// The desktop panel hosting a voice session instead of a terminal.
pub(crate) struct PanelVoice {
    /// Ends the session (the Stop button).
    pub stop: CancellationToken,
    /// Status and progress lines, already in the panel's language.
    pub updates: std::sync::mpsc::Sender<String>,
    pub tr: bool,
    /// Quick commands and saved routines only; speech recognition still uses its service.
    pub no_model: bool,
    pub early_voice: bool,
}

/// What a voice session reports while it runs.
#[derive(Debug)]
enum Note<'a> {
    Ready {
        hotkey: &'a str,
        run: bool,
        hands_free: bool,
    },
    /// Only the name was said.
    Called,
    YesNeedsName,
    Listening,
    Tap,
    NoSpeech,
    Transcribing(f32),
    Partial(&'a str),
    Heard {
        text: &'a str,
        lang: &'a str,
    },
    Failed(&'a str),
    Answered(bool),
    AnswerUnclear,
    Reflex,
    Busy,
    Switched(Change),
    /// The first step runs while the person still speaks.
    Early(&'a str),
    /// The words went to the running task.
    Adjusted,
    GivenUp,
    Resuming,
    Abandoned,
    Stale,
    /// Skynet's own window is in front, so there is nothing to work in.
    NoTarget,
    Finished {
        /// The planner's own closing words, shown and spoken.
        reply: Option<&'a str>,
        error: Option<&'a anyhow::Error>,
        hotkey: &'a str,
    },
}

impl Note<'_> {
    /// The panel's text, or `None` when the panel shows this in another way.
    fn panel_text(&self, tr: bool) -> Option<String> {
        let t = |en: &str, turkish: &str| Some(if tr { turkish } else { en }.to_owned());
        match self {
            Self::Ready {
                hands_free: true, ..
            } => t(
                "Listening. Click the target window and speak. Later, start with \"Skynet\".",
                "Dinliyorum. Hedef pencereye tıklayıp konuşun. Sonra söze \"Skynet\" diye başlayın.",
            ),
            Self::Called => t("Yes?", "Efendim?"),
            Self::YesNeedsName => t(
                "To approve, say \"Skynet yes\".",
                "Onaylamak için \"Skynet evet\" deyin.",
            ),
            Self::Ready { hotkey, .. } => Some(if tr {
                format!("Hazır. Hedef pencereye tıklayın, {hotkey} tuşunu basılı tutup konuşun.")
            } else {
                format!("Ready. Click the target window, then hold {hotkey} and speak.")
            }),
            Self::Listening => t("Listening…", "Dinleniyor…"),
            Self::Tap => t(
                "Hold the key longer to speak.",
                "Konuşmak için tuşu daha uzun basılı tutun.",
            ),
            Self::NoSpeech => t("No speech heard.", "Konuşma duyulmadı."),
            Self::Transcribing(_) => t("Transcribing…", "Yazıya çevriliyor…"),
            Self::Partial(_) | Self::Reflex => None,
            Self::Heard { text, .. } => Some(format!("\"{text}\"")),
            Self::Failed(message) => Some(crate::panel::explain(&anyhow::anyhow!("{message}"), tr)),
            Self::Answered(true) => t("Confirmed by voice.", "Sesle onaylandı."),
            Self::Answered(false) => t("Declined by voice.", "Sesle reddedildi."),
            Self::AnswerUnclear => t("Say yes or no.", "Evet ya da hayır deyin."),
            Self::Switched(Change::Replace) => t(
                "Previous task stopped. Starting the correction.",
                "Önceki görev durdu. Düzeltme başlıyor.",
            ),
            Self::Switched(Change::Interlude) => t(
                "Task paused. Handling the new request.",
                "Görev beklemede. Araya alınan iş başlıyor.",
            ),
            Self::Early(step) => Some(if tr {
                format!("Siz konuşurken başladı: {step}")
            } else {
                format!("Started while you speak: {step}")
            }),
            Self::Adjusted => t(
                "Got it. Changing the running task.",
                "Anladım. Süren iş buna göre değişiyor.",
            ),
            Self::GivenUp => t("Task dropped.", "Görev bırakıldı."),
            Self::Resuming => t(
                "Rechecking the original window before continuing.",
                "Devam etmeden önce önceki pencere yeniden kontrol ediliyor.",
            ),
            Self::Abandoned => t(
                "Paused tasks stopped because the new result was uncertain.",
                "Yeni sonuç doğrulanamadı. Bekleyen görevler durduruldu.",
            ),
            Self::Stale => t(
                "Task changed while you spoke. Please repeat.",
                "Siz konuşurken görev değişti. Lütfen tekrarlayın.",
            ),
            Self::Busy => t(
                "Busy with a quick command. Try again in a moment. Esc twice stops all.",
                "Kısa bir komut çalışıyor. Birazdan tekrar deyin. İki kez Esc tümünü durdurur.",
            ),
            Self::NoTarget => t(
                "Click the window to work in first, then speak.",
                "Önce çalışılacak pencereye tıklayın, sonra konuşun.",
            ),
            Self::Finished {
                error: None,
                reply: Some(reply),
                ..
            } => Some((*reply).to_owned()),
            Self::Finished { error: None, .. } => t("Finished", "Tamamlandı"),
            Self::Finished {
                error: Some(error), ..
            } => Some(crate::panel::explain(error, tr)),
        }
    }

    fn print(&self) {
        match self {
            Self::Ready {
                hands_free: true, ..
            } => eprintln!(
                "listening; start with \"Skynet\" unless it just answered. Esc twice stops."
            ),
            Self::Called => eprintln!("yes?"),
            Self::YesNeedsName => eprintln!("say \"Skynet yes\" to approve"),
            Self::Ready { hotkey, run, .. } => eprintln!(
                "hold {hotkey} and speak; release to {}. Esc twice stops.",
                if *run {
                    "run the task"
                } else {
                    "see the transcript"
                }
            ),
            Self::Listening => eprintln!("listening…"),
            Self::Tap => eprintln!("tap: hold the talk key longer to speak"),
            Self::NoSpeech => eprintln!("no speech heard"),
            Self::Transcribing(seconds) => eprintln!("transcribing {seconds:.1} s…"),
            Self::Partial(text) => eprintln!("… {text}"),
            Self::Heard { text, lang } => println!("[{lang}] {text}"),
            // Shown as a toast, which the terminal overlay prints.
            Self::Failed(_) => {}
            Self::Answered(true) => eprintln!("confirmed by voice"),
            Self::Answered(false) => eprintln!("cancelled by voice"),
            Self::AnswerUnclear => eprintln!("say yes or no (evet / hayır)"),
            Self::Reflex => eprintln!("reflex command: no model call"),
            Self::Busy
            | Self::Switched(_)
            | Self::Early(_)
            | Self::Adjusted
            | Self::GivenUp
            | Self::Resuming
            | Self::Abandoned
            | Self::Stale => {
                if let Some(message) = self.panel_text(false) {
                    eprintln!("{message}");
                }
            }
            Self::NoTarget => eprintln!("click the window to work in first"),
            Self::Finished { error, hotkey, .. } => {
                if let Some(error) = error {
                    eprintln!("{error}");
                }
                eprintln!("hold {hotkey} for the next task");
            }
        }
    }
}

/// What the person hears and reads when a task ended well. An unverified result has none:
/// its error text says so instead.
fn reply(outcome: &TaskOutcome, mode: Mode, tr: bool) -> Option<String> {
    let TaskOutcome::Done { summary, verified } = outcome else {
        return None;
    };
    let summary = skynet_core::redact::redact(summary);
    match mode {
        _ if summary.trim().is_empty() => None,
        Mode::DryRun if tr => Some(format!("Deneme: {summary}")),
        Mode::DryRun => Some(format!("Simulated: {summary}")),
        _ => verified.then_some(summary),
    }
}

fn tell(panel: Option<&PanelVoice>, note: &Note<'_>) {
    match panel {
        None => note.print(),
        Some(panel) => {
            if let Some(text) = note.panel_text(panel.tr) {
                let _ = panel.updates.send(text);
            }
        }
    }
}

fn lang_hint(lang: Option<&str>, config: Language) -> LangHint {
    match lang {
        Some(lang) => LangHint::parse(lang),
        None => match config {
            Language::Tr => LangHint::Tr,
            Language::En => LangHint::En,
            Language::Auto => LangHint::Auto,
        },
    }
}

/// Forwards the guard's push-to-talk events as [`PttSignal`]s. Key down also silences
/// Skynet at once (barge-in, FR-4) before the microphone opens, and starts the
/// speculative observation; key up records the end of speech.
async fn bridge(
    mut guard_events: broadcast::Receiver<GuardEvent>,
    signals: mpsc::Sender<PttSignal>,
    speaker: Option<Arc<dyn Speaker>>,
    prefetch: Option<Arc<Prefetcher>>,
) {
    loop {
        let signal = match guard_events.recv().await {
            Ok(GuardEvent::PttDown) => {
                if let Some(speaker) = &speaker {
                    speaker.stop();
                }
                if let Some(prefetch) = &prefetch {
                    prefetch.key_down();
                }
                PttSignal::Down
            }
            Ok(GuardEvent::PttUp) => {
                if let Some(prefetch) = &prefetch {
                    prefetch.key_up();
                }
                PttSignal::Up
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if signals.send(signal).await.is_err() {
            return;
        }
    }
}

/// A spoken task in flight.
type TaskFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = anyhow::Result<skynet_brain::TaskOutcome>> + 'a>,
>;

struct Spoken<'a> {
    task: TaskFuture<'a>,
    steering: skynet_brain::VoiceInterruption,
    cancel: CancellationToken,
}

impl Spoken<'_> {
    /// Drops the task. It ends by itself after the step it is in; the loop reports it.
    fn give_up(&self) {
        self.cancel.cancel();
    }

    /// Only called on a task parked in a model wait. Finish its audit trail.
    async fn stop(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

/// The first, harmless step of a request that is still being spoken.
struct Early<'a> {
    action: skynet_core::ir::Action,
    task: TaskFuture<'a>,
    /// Windows that were open before it.
    before: Vec<isize>,
    /// How it ended, once it did.
    done: Option<anyhow::Result<TaskOutcome>>,
}

impl Early<'_> {
    async fn finish(self) -> anyhow::Result<TaskOutcome> {
        match self.done {
            Some(outcome) => outcome,
            None => self.task.await,
        }
    }
}

/// The one window that was not open before. Windows may keep a new window behind while a
/// key is held, so the window in front can still be the old one.
fn new_window(before: &[isize], now: &[isize]) -> Option<isize> {
    let mut new = now.iter().filter(|hwnd| !before.contains(hwnd));
    new.next().copied().filter(|_| new.next().is_none())
}

fn window_handles() -> Vec<isize> {
    skynet_uia::open_windows().iter().map(|w| w.hwnd).collect()
}

const MAX_PAUSED: usize = 3;

pub fn listen(args: &ListenArgs<'_>) -> anyhow::Result<()> {
    session(args, None)
}

/// A voice session started from the desktop panel, which already asked for permission.
pub(crate) fn listen_in_panel(args: &ListenArgs<'_>, panel: PanelVoice) -> anyhow::Result<()> {
    session(args, Some(&panel))
}

/// The microphone. Debug builds can play a WAV file instead (`SKYNET_MIC_WAV`), to try a
/// whole session without a person.
fn microphone(device: &str) -> anyhow::Result<Arc<dyn AudioSource>> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SKYNET_MIC_WAV") {
        let (samples, _) = skynet_audio::decode_wav(&std::fs::read(path)?)
            .map_err(|e| crate::UsageError(e.to_string()))?;
        return Ok(Arc::new(Tape(Arc::new(samples))));
    }
    Ok(Arc::new(MicSource::new(device)))
}

/// Plays 16 kHz samples in real time from the moment it is opened, then silence.
#[cfg(debug_assertions)]
struct Tape(Arc<Vec<f32>>);
#[cfg(debug_assertions)]
struct Playing(Arc<Vec<f32>>, std::time::Instant);

#[cfg(debug_assertions)]
impl AudioSource for Tape {
    fn open(&self) -> Result<Box<dyn Recording>, skynet_audio::MicError> {
        Ok(Box::new(Playing(
            Arc::clone(&self.0),
            std::time::Instant::now(),
        )))
    }
}

#[cfg(debug_assertions)]
impl Recording for Playing {
    fn position(&self) -> u64 {
        u64::try_from(self.1.elapsed().as_millis()).unwrap_or(0) * 16
    }

    fn read_since(&self, from: u64) -> (Vec<f32>, u64) {
        let sample = |i| usize::try_from(i).ok().and_then(|i| self.0.get(i));
        let samples = (from..self.position())
            .map(|i| sample(i).copied().unwrap_or(0.0))
            .collect();
        (samples, 0)
    }
}

/// The window a spoken task works in; an error when Skynet's own window is in front.
fn target(panel: Option<&PanelVoice>, chosen: Option<isize>) -> anyhow::Result<Option<isize>> {
    match (panel, chosen) {
        (Some(_), None) => crate::panel::selected_window().map(Some),
        (_, hwnd) => Ok(hwnd),
    }
}

fn session(args: &ListenArgs<'_>, panel: Option<&PanelVoice>) -> anyhow::Result<()> {
    let no_model = panel.is_some_and(|panel| panel.no_model);
    let Prepared {
        paths,
        mut config,
        provider,
        adapter,
        decider,
        model_notes,
    } = if no_model {
        prepare_model_free()?
    } else {
        prepare(args.planner, args.decider)?
    };
    if let Some(panel) = panel {
        config.language = if panel.tr { Language::Tr } else { Language::En };
    }
    check_drive_allowed(&config, args.mode)?;
    let catalog = crate::run_cmd::catalog(&paths)?;
    let stt_provider = args.stt.unwrap_or(&config.models.stt);
    check_stt_key(stt_provider, &catalog)?;
    let stt = build_stt(stt_provider, &catalog)?;
    let lang = lang_hint(args.lang, config.language);
    let vad = SileroVad::new().map_err(|e| EnvironmentError(e.to_string()))?;
    let source = microphone(&config.audio.input_device)?;
    let hotkey = config.hotkeys.push_to_talk.clone();

    let terminal = if panel.is_some() {
        Terminal::detached()
    } else {
        Terminal::start()?
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let live = args.run && matches!(args.mode, Mode::Background | Mode::Drive);
    if live && panel.is_none() && !args.yes {
        let question = format!(
            "Run spoken tasks in {} mode with {provider}? They will act on this computer. [y/N]",
            args.mode
        );
        if !runtime.block_on(terminal.confirm(&question, None)) {
            anyhow::bail!("cancelled before starting");
        }
    }
    // Push-to-talk needs the keyboard hook in every mode; it also arms the kill switch.
    let stop = panel.map_or_else(CancellationToken::new, |panel| panel.stop.clone());
    let (guard, killed) = start_guard(&config, &runtime, &stop)?;
    let killed: skynet_runtime::KillCheck = {
        let stopped = stop.clone();
        Arc::new(move || stopped.is_cancelled() || killed())
    };
    let kill_switch = guard.kill_switch();
    let (signals_tx, signals) = mpsc::channel(8);
    let (events_tx, mut events) = mpsc::channel(8);
    let speaker = if no_model {
        None
    } else {
        TaskContext::speaker(&config, &runtime, &stop)
    };
    // Only spoken tasks need the speculative observation (nothing is observed otherwise).
    let uia = Uia::spawn()?;
    // Hands-free, `Listening` starts it, and only for a sentence Skynet expects: other
    // sounds in the room never read the screen.
    let prefetch = args.run.then(|| {
        Arc::new(Prefetcher::new(
            Arc::new(WindowsPerceiver::new(
                uia.clone(),
                args.mode,
                &config.perception,
            )),
            Arc::clone(&adapter),
            first_observe_request(adapter.caps(), config.perception.image_policy, args.hwnd),
            runtime.handle().clone(),
        ))
    });
    runtime.spawn(bridge(
        guard.subscribe(),
        signals_tx,
        speaker.clone(),
        prefetch.clone().filter(|_| !args.hands_free),
    ));
    let preview = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stt = Arc::new(stt);
    let mut key = None;
    if args.hands_free {
        let mouth = speaker.clone();
        let speaking = Arc::new(move || mouth.as_ref().is_some_and(|s| s.is_speaking()));
        let flow = HandsFree::new(source, stt, Box::new(vad), lang);
        runtime.spawn(flow.run(speaking, events_tx));
        // The key still silences Skynet, and what follows is meant for it.
        key = Some(signals);
    } else {
        let ptt =
            PushToTalk::new(source, stt, Box::new(vad), lang).with_preview(Arc::clone(&preview));
        runtime.spawn(async move { ptt.run(signals, events_tx).await });
    }

    let confirm = ConfirmHub::new();
    let (tools, mcp_allow) = if args.run && !no_model {
        runtime.block_on(crate::mcp_tools::start(&config.mcp))
    } else {
        (None, Vec::new())
    };
    let screen = TaskContext::screen_overlay(args.no_overlay, &confirm, config.language);
    let ask = AskHub::new();
    anyhow::ensure!(
        panel.is_none() || !live || screen.is_some(),
        "confirmation overlay unavailable"
    );
    let context = TaskContext {
        updates: panel.map(|panel| panel.updates.clone()),
        paths,
        config,
        adapter,
        decider,
        terminal,
        uia,
        killed: Arc::clone(&killed),
        screen,
        speaker,
        confirm,
        voice_answers: if args.hands_free {
            VoiceAnswers::Named
        } else {
            VoiceAnswers::Key
        },
        terminal_answers: panel.is_none(),
        tools,
        mcp_allow,
        user_input: Some(crate::run_cmd::user_input_counter(&guard, &runtime)),
        use_recipes: true,
        no_model,
        model_notes,
        ask: Some(Arc::clone(&ask)),
        direct: Default::default(),
        conversation: true,
    };
    let overlay = context.overlay();
    let tell = |note: &Note<'_>| tell(panel, note);
    tell(&Note::Ready {
        hotkey: &hotkey,
        run: args.run,
        hands_free: args.hands_free,
    });
    let idle = || OverlayCmd::Companion {
        at: Point::new(0, 0),
        state: CompanionState::Idle,
    };
    // A hands-free session listens all the time, so its microphone sign never goes out.
    let mic_off = || {
        if !args.hands_free {
            overlay.show(OverlayCmd::MicIndicator { on: false });
        }
    };
    if args.hands_free {
        overlay.show(OverlayCmd::MicIndicator { on: true });
    }

    let result: anyhow::Result<()> = runtime.block_on(async {
        // The running task; voice events keep flowing meanwhile, so a spoken yes/no can
        // answer its confirmation (docs/06-SAFETY.md §4).
        let mut running: Option<Spoken<'_>> = None;
        let mut paused: Vec<Spoken<'_>> = Vec::new();
        let mut generation = 0_u64;
        let listen_state = |generation| (generation, context.confirm.pending_id(), ask.waiting_since());
        let mut heard_during = listen_state(generation);
        let mut grammar = ReflexGrammar::new();
        ReflexGrammar::warm();
        // Never hands-free: partial text may be somebody else's words.
        let speculate = args.run
            && context.config.brain.speculative_start
            && !context.config.perception.private_mode
            && !no_model
            && !args.hands_free
            && context.tools.is_none()
            && panel.map_or_else(
                || context.decider.is_some()
                    && std::env::var("SKYNET_SPECULATIVE_START").as_deref() == Ok("1"),
                |p| p.early_voice,
            );
        let mut partials = Partials::default();
        let mut early: Option<Early<'_>> = None;
        let mut talk = args
            .hands_free
            .then(|| Conversation::new(std::time::Instant::now()));
        // Whether the sentence being said is shown; other people's words are not.
        let mut shown = true;
        // A deliberate press can stop the model before transcription finishes. Room
        // noise must never cause a hands-free task to lose its turn.
        let mut held = false;
        // Words that came too late for the task they were meant for become the next one.
        let mut late: Option<String> = None;
        loop {
            let again = late.take();
            let trusted = again.is_some();
            if trusted {
                heard_during = listen_state(generation);
            }
            let event = tokio::select! {
                biased;
                () = std::future::ready(()), if trusted => again.map(|text| VoiceEvent::Transcript {
                    text,
                    lang: "auto".to_owned(),
                }),
                () = stop.cancelled() => return Err(TaskStopped.into()),
                outcome = async {
                    match running.as_mut().filter(|_| !held) {
                        Some(task) => task.task.as_mut().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let unheard = running.take().and_then(|task| task.steering.take_said());
                    generation = generation.wrapping_add(1);
                    if killed() {
                        return Err(TaskStopped.into());
                    }
                    let tr = crate::desktop::is_turkish(context.config.language);
                    let reply = outcome.as_ref().ok().and_then(|o| reply(o, args.mode, tr));
                    // One failed task does not end a session in the panel.
                    let asked = matches!(outcome, Ok(TaskOutcome::NeedsUser { .. }));
                    let can_resume = matches!(&outcome, Ok(TaskOutcome::Done { verified: true, .. }))
                        || (args.mode == Mode::DryRun && matches!(&outcome, Ok(TaskOutcome::Done { .. })));
                    if !can_resume && !paused.is_empty() {
                        while let Some(task) = paused.pop() {
                            task.stop().await;
                        }
                        tell(&Note::Abandoned);
                    }
                    let result = match outcome {
                        Err(err) if panel.is_none() => return Err(err),
                        Err(err) => Err(err),
                        Ok(TaskOutcome::Done { summary, .. })
                            if args.mode == Mode::DryRun =>
                        {
                            eprintln!("simulated (dry run): {summary}");
                            Ok(())
                        }
                        Ok(outcome) => report_outcome(outcome),
                    };
                    let mut reading = std::time::Duration::ZERO;
                    if let Some(speaker) = &context.speaker {
                        // A question was already spoken when it was asked.
                        let spoken = match (&reply, &result) {
                            (Some(reply), _) => Some(reply.clone()),
                            (None, Err(error)) if !asked => Some(crate::panel::explain(error, tr)),
                            _ => None,
                        };
                        if let Some(text) = spoken {
                            reading = conversation::reading_time(&text);
                            speaker.speak(&text);
                        }
                    }
                    if let Some(talk) = &mut talk {
                        talk.keep_open(std::time::Instant::now() + reading);
                    }
                    tell(&Note::Finished {
                        reply: reply.as_deref(),
                        error: result.as_ref().err(),
                        hotkey: &hotkey,
                    });
                    if let Some(task) = paused.pop() {
                        tell(&Note::Resuming);
                        running = Some(task);
                        if unheard.is_some() {
                            tell(&Note::Stale);
                        }
                    } else {
                        late = unheard;
                    }
                    continue;
                }
                outcome = async {
                    match early.as_mut().filter(|early| early.done.is_none()) {
                        Some(early) => early.task.as_mut().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(early) = &mut early {
                        early.done = Some(outcome);
                    }
                    continue;
                }
                pressed = async {
                    match key.as_mut() {
                        Some(key) => key.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match (pressed, &mut talk) {
                        (Some(PttSignal::Down), Some(talk)) => {
                            talk.keep_open(std::time::Instant::now());
                        }
                        (None, _) => key = None,
                        _ => {}
                    }
                    continue;
                }
                event = events.recv() => event,
            };
            let Some(event) = event else {
                return Err(EnvironmentError("the microphone stopped".to_owned()).into());
            };
            let was_held = held;
            if !matches!(event, VoiceEvent::Preview(_) | VoiceEvent::Partial(_) | VoiceEvent::Transcribing { .. }) {
                held = false;
            }
            match event {
                VoiceEvent::Listening => {
                    held = !args.hands_free
                        && running.as_ref().is_some_and(|task| task.steering.interrupt());
                    heard_during = listen_state(generation);
                    preview.store(
                        speculate && running.is_none() && !context.confirm.is_waiting()
                            && !ask.is_waiting() && !killed(),
                        std::sync::atomic::Ordering::Release,
                    );
                    partials = Partials::default();
                    early = None;
                    if let Some(talk) = &mut talk {
                        let asked = ask.waiting_since();
                        let expected = talk.speech_began(std::time::Instant::now(), asked);
                        shown = expected && (running.is_none() || asked.is_some());
                        if running.is_none()
                            && let Some(prefetch) = &prefetch
                        {
                            if shown {
                                prefetch.key_down();
                            } else {
                                prefetch.warm();
                            }
                        }
                        if !shown {
                            continue;
                        }
                    }
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Listening,
                    });
                    overlay.show(OverlayCmd::MicIndicator { on: true });
                    tell(&Note::Listening);
                }
                VoiceEvent::Tap => {
                    mic_off();
                    overlay.show(idle());
                    tell(&Note::Tap);
                }
                VoiceEvent::NoSpeech => {
                    partials = Partials::default();
                    mic_off();
                    if !args.hands_free {
                        overlay.show(idle());
                        tell(&Note::NoSpeech);
                    } else if shown && running.is_none() {
                        overlay.show(idle());
                    }
                }
                VoiceEvent::Transcribing { seconds } => {
                    mic_off();
                    if args.hands_free
                        && let Some(prefetch) = &prefetch
                    {
                        prefetch.key_up();
                    }
                    if shown {
                        tell(&Note::Transcribing(seconds));
                    }
                }
                VoiceEvent::Preview(ref text) | VoiceEvent::Partial(ref text) => {
                    let previewed = matches!(event, VoiceEvent::Preview(_));
                    if speculate
                        && running.is_none()
                        && !context.confirm.is_waiting()
                        && !ask.is_waiting()
                        && !killed()
                        && heard_during == listen_state(generation)
                        && let Some(prefetch) = &prefetch
                    {
                        if previewed {
                            partials.preview(text, prefetch, &context, &stop);
                            if live && early.is_none() {
                                if let Some((words, action)) = skynet_brain::early_step(text) {
                                    tell(&Note::Early(&words));
                                    let ctx = &context;
                                    let mode = args.mode;
                                    let hwnd = target(panel, args.hwnd).ok().flatten();
                                    let token = stop.child_token();
                                    let mut start = prefetch.blank();
                                    start.early_run = true;
                                    let step = Reflex::Actions(vec![action.clone()]);
                                    early = Some(Early {
                                        action,
                                        before: window_handles(),
                                        done: None,
                                        task: Box::pin(async move {
                                            ctx.run_task(&words, mode, hwnd, token, Some(start), Some((step, None))).await
                                        }),
                                    });
                                } else {
                                    preview.store(true, std::sync::atomic::Ordering::Release);
                                }
                            }
                        } else {
                            partials.push(text, prefetch, &context, &stop);
                        }
                    }
                    if shown && !previewed && !speculate {
                        tell(&Note::Partial(text));
                    }
                }
                VoiceEvent::Failed(message) => {
                    partials = Partials::default();
                    mic_off();
                    tell(&Note::Failed(&message));
                    overlay.show(OverlayCmd::Toast {
                        text: message.clone(),
                        kind: ToastKind::Error,
                    });
                }
                VoiceEvent::Transcript { text, lang } => {
                    let candidate = std::mem::take(&mut partials);
                    let mut text = text;
                    // Without the talk key, only a sentence with the name is surely for Skynet.
                    let mut addressed = true;
                    if !trusted && let Some(talk) = &mut talk {
                        let words = conversation::strip_name(&text);
                        addressed = words.named;
                        // Its own grammar: this look must not count as a repeated command.
                        let stop = ReflexGrammar::new()
                            .match_text(&words.text, std::time::Instant::now())
                            == Some(Reflex::Kill);
                        let verdict = talk.judge(
                            &words,
                            conversation::Now {
                                confirming: context.confirm.is_waiting(),
                                asking: ask.is_waiting(),
                                running: running.is_some(),
                                stop,
                                objects: steer::objects(&words.text),
                            },
                        );
                        match verdict {
                            Verdict::ForSkynet => {
                                text = words.text;
                                talk.keep_open(std::time::Instant::now());
                            }
                            Verdict::YesNeedsName => {
                                tell(&Note::YesNeedsName);
                                continue;
                            }
                            Verdict::Called | Verdict::Ignore => {
                                if running.is_none() {
                                    overlay.show(idle());
                                }
                                if verdict == Verdict::Called {
                                    tell(&Note::Called);
                                    if let Some(speaker) = &context.speaker {
                                        let tr =
                                            crate::desktop::is_turkish(context.config.language);
                                        speaker.speak(if tr { "Efendim?" } else { "Yes?" });
                                    }
                                    talk.keep_open(std::time::Instant::now());
                                }
                                continue;
                            }
                        }
                    }
                    tell(&Note::Heard {
                        text: &text,
                        lang: &lang,
                    });
                    if args.run && ReflexGrammar::new().match_text(&text, std::time::Instant::now()) == Some(Reflex::Kill) {
                        kill_switch.trigger();
                        continue;
                    }
                    let answer = parse_yes_no(&text);
                    let now = listen_state(generation);
                    // A question that came up while the person spoke is never answered by it.
                    // Words that refuse or change the step are safe: they only decline.
                    let same_task = heard_during.0 == now.0 && now.2.is_none();
                    let over = heard_during.0 != now.0
                        && (heard_during.1, heard_during.2) == (None, None)
                        && running.is_none();
                    let changes = answer != Some(true)
                        && !no_model
                        && steer::says_more(&text)
                        && !steer::gives_up(&text);
                    if heard_during != now && !over && !(same_task && now.1.is_some() && changes) {
                        tell(&Note::Stale);
                        continue;
                    }
                    if context.confirm.is_waiting() {
                        if changes && addressed && let Some(task) = &running {
                            // First the words, so that the task finds them right after the no.
                            task.steering.say(&text);
                            context.confirm.answer(false);
                            tell(&Note::Adjusted);
                            continue;
                        }
                        match answer {
                            Some(approved) => {
                                context.confirm.answer(approved);
                                tell(&Note::Answered(approved));
                            }
                            None => tell(&Note::AnswerUnclear),
                        }
                        continue;
                    }
                    if !args.run {
                        continue;
                    }
                    if ask.is_waiting() {
                        ask.answer(&text);
                        continue;
                    }
                    let mut change = None;
                    if let Some(active) = &running {
                        if steer::gives_up(&text) {
                            active.give_up();
                            tell(&Note::GivenUp);
                            continue;
                        }
                        if no_model {
                            tell(&Note::Busy);
                            continue;
                        }
                        // Setting a task aside is only possible while it waits for the model.
                        // Otherwise the task itself is told, and deals with it.
                        change = steer::parse(&text)
                            .filter(|(kind, _)| {
                                (*kind != Change::Interlude || paused.len() < MAX_PAUSED)
                                    && (was_held || active.steering.interrupt())
                            })
                            .map(|(kind, goal)| (kind, goal.to_owned()));
                        if change.is_none() {
                            active.steering.say(&text);
                            tell(&Note::Adjusted);
                            continue;
                        }
                    }
                    let change = change.map(|(kind, goal)| {
                        text = goal;
                        kind
                    });
                    let Ok(hwnd) = target(panel, args.hwnd) else {
                        tell(&Note::NoTarget);
                        continue;
                    };
                    if let Some(kind) = change {
                        let Some(active) = running.take() else { continue };
                        match kind {
                            Change::Replace => active.stop().await,
                            Change::Interlude => paused.push(active),
                        }
                        tell(&Note::Switched(kind));
                        grammar = ReflexGrammar::new();
                    }
                    let reflex = grammar.match_text(&text, std::time::Instant::now());
                    if reflex == Some(Reflex::Kill) {
                        kill_switch.trigger();
                        continue;
                    }
                    let begun = early.take();
                    let whole = begun.as_ref().is_some_and(|begun| {
                        matches!(&reflex, Some(Reflex::Actions(actions))
                            if actions.as_slice() == std::slice::from_ref(&begun.action))
                    });
                    if whole && let Some(begun) = begun {
                        // The early step was the whole request.
                        generation = generation.wrapping_add(1);
                        running = Some(Spoken {
                            steering: skynet_brain::VoiceInterruption::default(),
                            cancel: stop.child_token(),
                            task: Box::pin(begun.finish()),
                        });
                        continue;
                    }
                    let ctx = &context;
                    let token = stop.child_token();
                    let mut voice = prefetch.as_ref().map(|p| p.take());
                    let steering = skynet_brain::VoiceInterruption::default();
                    if let Some(start) = &mut voice {
                        start.steering = steering.clone();
                        if change.is_some() {
                            start.separate_goal = true;
                            start.prefetched = None;
                            start.clocks.observation_ready_at = None;
                        }
                    }
                    if let Some(start) = &mut voice
                        && reflex.is_none()
                        && begun.is_none()
                        && start.prefetched.is_some()
                    {
                        start.speculative = candidate.finish(&text, &context.adapter);
                    }
                    let pointer = voice
                        .as_ref()
                        .and_then(|v| v.pointer)
                        .or_else(crate::desktop::cursor_pos);
                    if reflex.is_some() {
                        tell(&Note::Reflex);
                    }
                    let reflex = reflex.map(|reflex| (reflex, pointer));
                    let mode = args.mode;
                    generation = generation.wrapping_add(1);
                    running = Some(Spoken {
                        steering,
                        cancel: token.clone(),
                        task: Box::pin(async move {
                            let mut hwnd = hwnd;
                            if let Some(begun) = begun {
                                let line = skynet_ir::serialize_line(&begun.action);
                                let opened = matches!(begun.action, skynet_core::ir::Action::Open { .. });
                                let before = begun.before.clone();
                                let ran = matches!(begun.finish().await, Ok(TaskOutcome::Done { .. }));
                                if let Some(start) = &mut voice {
                                    // What was read before the step is out of date.
                                    start.prefetched = None;
                                    start.clocks.observation_ready_at = None;
                                    start.already = ran.then_some(line);
                                }
                                if ran && opened {
                                    hwnd = tokio::task::spawn_blocking(move || new_window(&before, &window_handles()))
                                        .await
                                        .unwrap_or(None);
                                }
                            }
                            ctx.run_task(&text, mode, hwnd, token, voice, reflex).await
                        }),
                    });
                }
            }
        }
    });
    drop(guard);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_goes_on_in_the_one_window_its_early_step_opened() {
        assert_eq!(super::new_window(&[1, 2], &[1, 3, 2]), Some(3));
        assert_eq!(super::new_window(&[1, 2], &[2, 1]), None);
        assert_eq!(
            super::new_window(&[1], &[1, 3, 4]),
            None,
            "not certain which"
        );
    }

    #[test]
    fn a_reply_never_claims_more_than_happened() {
        let done = |verified| TaskOutcome::Done {
            summary: "Mehmet'e de yazdım.".to_owned(),
            verified,
        };
        let live = Mode::Background;
        assert_eq!(
            reply(&done(true), live, true).unwrap(),
            "Mehmet'e de yazdım."
        );
        assert_eq!(reply(&done(false), live, true), None);
        assert!(
            reply(&done(true), Mode::DryRun, true)
                .unwrap()
                .starts_with("Deneme:")
        );
        assert_eq!(reply(&TaskOutcome::Stopped, live, true), None);
    }

    #[test]
    fn panel_notes_are_localized_and_explain_failures() {
        let heard = Note::Heard {
            text: "aşağı kaydır",
            lang: "tr",
        };
        assert_eq!(heard.panel_text(true).unwrap(), "\"aşağı kaydır\"");
        let ready = Note::Ready {
            hotkey: "ctrl+space",
            run: true,
            hands_free: false,
        };
        assert!(
            ready
                .panel_text(true)
                .unwrap()
                .contains("basılı tutup konuşun")
        );
        assert!(ready.panel_text(false).unwrap().contains("hold ctrl+space"));
        let error = anyhow::anyhow!("failed: the model did not answer in time");
        let finished = Note::Finished {
            reply: None,
            error: Some(&error),
            hotkey: "ctrl+space",
        };
        let text = finished.panel_text(true).unwrap();
        assert!(text.contains("ulaşılamadı") && text.contains("did not answer in time"));
        assert!(Note::Partial("x").panel_text(true).is_none());
    }

    #[test]
    fn language_flag_overrides_the_setting() {
        assert_eq!(lang_hint(Some("tr"), Language::En), LangHint::Tr);
        assert_eq!(lang_hint(None, Language::En), LangHint::En);
        assert_eq!(lang_hint(None, Language::Auto), LangHint::Auto);
    }

    #[tokio::test]
    async fn ptt_down_silences_skynet_before_forwarding() {
        #[derive(Default)]
        struct CountingSpeaker(std::sync::Mutex<u32>);

        impl Speaker for CountingSpeaker {
            fn speak(&self, _text: &str) {}

            fn stop(&self) {
                *self.0.lock().unwrap() += 1;
            }
        }

        let speaker = Arc::new(CountingSpeaker::default());
        let (guard_tx, guard_rx) = broadcast::channel(8);
        let (signals_tx, mut signals) = mpsc::channel(8);
        let task = tokio::spawn(bridge(guard_rx, signals_tx, Some(speaker.clone()), None));
        guard_tx.send(GuardEvent::PttDown).unwrap();
        assert_eq!(signals.recv().await, Some(PttSignal::Down));
        assert_eq!(
            *speaker.0.lock().unwrap(),
            1,
            "stopped before the signal was forwarded"
        );
        guard_tx.send(GuardEvent::PttUp).unwrap();
        assert_eq!(signals.recv().await, Some(PttSignal::Up));
        assert_eq!(*speaker.0.lock().unwrap(), 1, "release does not stop again");
        drop(guard_tx);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn guard_ptt_events_become_signals() {
        let (guard_tx, guard_rx) = broadcast::channel(8);
        let (signals_tx, mut signals) = mpsc::channel(8);
        let task = tokio::spawn(bridge(guard_rx, signals_tx, None, None));
        guard_tx.send(GuardEvent::KeyDown { vk: 0x11 }).unwrap();
        guard_tx.send(GuardEvent::PttDown).unwrap();
        guard_tx.send(GuardEvent::PttUp).unwrap();
        drop(guard_tx);
        assert_eq!(signals.recv().await, Some(PttSignal::Down));
        assert_eq!(signals.recv().await, Some(PttSignal::Up));
        task.await.unwrap();
        assert_eq!(signals.recv().await, None);
    }
}
