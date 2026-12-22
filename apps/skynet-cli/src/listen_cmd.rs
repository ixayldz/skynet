//! `skynet listen`: hold the push-to-talk hotkey, speak, release; the transcript is printed
//! and, with `--run`, runs as a task (`docs/08-AUDIO.md` §5, T2.4).

use std::sync::Arc;

use skynet_audio::{LangHint, MicSource, PttSignal, PushToTalk, SileroVad, VoiceEvent};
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
use crate::confirm::{ConfirmHub, parse_yes_no};
use crate::prefetch::{Partials, Prefetcher};
use crate::run_cmd::{
    Prepared, TaskContext, check_drive_allowed, prepare, prepare_model_free, report_outcome,
    start_guard,
};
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
}

/// What a voice session reports while it runs.
#[derive(Debug)]
enum Note<'a> {
    Ready {
        hotkey: &'a str,
        run: bool,
    },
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
            Self::Busy => t(
                "A task is still running. Press Esc twice to stop it.",
                "Bir görev hâlâ çalışıyor. Durdurmak için iki kez Esc'e basın.",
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
            Self::Ready { hotkey, run } => eprintln!(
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
            Self::Busy => {
                eprintln!("a task is still running; wait, or press Esc twice to stop it");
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

pub fn listen(args: &ListenArgs<'_>) -> anyhow::Result<()> {
    session(args, None)
}

/// A voice session started from the desktop panel, which already asked for permission.
pub(crate) fn listen_in_panel(args: &ListenArgs<'_>, panel: PanelVoice) -> anyhow::Result<()> {
    session(args, Some(&panel))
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
    let source = Arc::new(MicSource::new(&config.audio.input_device));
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
        prefetch.clone(),
    ));
    let ptt = PushToTalk::new(source, Arc::new(stt), Box::new(vad), lang);
    runtime.spawn(async move { ptt.run(signals, events_tx).await });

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
        voice_answers: true,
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
    });

    let result: anyhow::Result<()> = runtime.block_on(async {
        // The running task; voice events keep flowing meanwhile, so a spoken yes/no can
        // answer its confirmation (docs/06-SAFETY.md §4).
        let mut running: Option<TaskFuture<'_>> = None;
        let mut grammar = ReflexGrammar::new();
        ReflexGrammar::warm();
        let speculate = context.config.brain.speculative_start
            && context.tools.is_none()
            && context.decider.is_some()
            && std::env::var("SKYNET_SPECULATIVE_START").as_deref() == Ok("1");
        let mut partials = Partials::default();
        loop {
            let event = tokio::select! {
                () = stop.cancelled() => return Err(TaskStopped.into()),
                outcome = async {
                    match running.as_mut() {
                        Some(task) => task.await,
                        None => std::future::pending().await,
                    }
                } => {
                    running = None;
                    if killed() {
                        return Err(TaskStopped.into());
                    }
                    let tr = crate::desktop::is_turkish(context.config.language);
                    let reply = outcome.as_ref().ok().and_then(|o| reply(o, args.mode, tr));
                    // One failed task does not end a session in the panel.
                    let asked = matches!(outcome, Ok(TaskOutcome::NeedsUser { .. }));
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
                    if let Some(speaker) = &context.speaker {
                        // A question was already spoken when it was asked.
                        let spoken = match (&reply, &result) {
                            (Some(reply), _) => Some(reply.clone()),
                            (None, Err(error)) if !asked => Some(crate::panel::explain(error, tr)),
                            _ => None,
                        };
                        if let Some(text) = spoken {
                            speaker.speak(&text);
                        }
                    }
                    tell(&Note::Finished {
                        reply: reply.as_deref(),
                        error: result.as_ref().err(),
                        hotkey: &hotkey,
                    });
                    continue;
                }
                event = events.recv() => event,
            };
            let Some(event) = event else {
                return Err(EnvironmentError("the push-to-talk flow stopped".to_owned()).into());
            };
            match event {
                VoiceEvent::Listening => {
                    partials = Partials::default();
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Listening,
                    });
                    overlay.show(OverlayCmd::MicIndicator { on: true });
                    tell(&Note::Listening);
                }
                VoiceEvent::Tap => {
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Idle,
                    });
                    tell(&Note::Tap);
                }
                VoiceEvent::NoSpeech => {
                    partials = Partials::default();
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Idle,
                    });
                    tell(&Note::NoSpeech);
                }
                VoiceEvent::Transcribing { seconds } => {
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    tell(&Note::Transcribing(seconds));
                }
                VoiceEvent::Partial(text) => {
                    if speculate
                        && running.is_none()
                        && !context.confirm.is_waiting()
                        && let Some(prefetch) = &prefetch
                    {
                        partials.push(&text, prefetch, &context, &stop);
                    }
                    tell(&Note::Partial(&text));
                }
                VoiceEvent::Failed(message) => {
                    partials = Partials::default();
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    tell(&Note::Failed(&message));
                    overlay.show(OverlayCmd::Toast {
                        text: message.clone(),
                        kind: ToastKind::Error,
                    });
                }
                VoiceEvent::Transcript { text, lang } => {
                    let candidate = std::mem::take(&mut partials);
                    tell(&Note::Heard {
                        text: &text,
                        lang: &lang,
                    });
                    if context.confirm.is_waiting() {
                        match parse_yes_no(&text) {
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
                    let reflex = grammar.match_text(&text, std::time::Instant::now());
                    if reflex != Some(Reflex::Kill) && ask.is_waiting() {
                        ask.answer(&text);
                        continue;
                    }
                    if reflex == Some(Reflex::Kill) {
                        eprintln!("stop");
                        kill_switch.trigger();
                        continue;
                    }
                    if running.is_some() {
                        tell(&Note::Busy);
                        continue;
                    }
                    let hwnd = match (panel, args.hwnd) {
                        (Some(_), None) => match crate::panel::selected_window() {
                            Ok(hwnd) => Some(hwnd),
                            Err(_) => {
                                tell(&Note::NoTarget);
                                continue;
                            }
                        },
                        (_, hwnd) => hwnd,
                    };
                    let ctx = &context;
                    let token = stop.child_token();
                    let mut voice = prefetch.as_ref().map(|p| p.take());
                    if let Some(start) = &mut voice
                        && reflex.is_none()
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
                    running = Some(Box::pin(async move {
                        ctx.run_task(&text, mode, hwnd, token, voice, reflex).await
                    }));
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
