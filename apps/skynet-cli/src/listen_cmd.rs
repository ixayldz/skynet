//! `skynet listen`: hold the push-to-talk hotkey, speak, release; the transcript is printed
//! and, with `--run`, runs as a task (`docs/08-AUDIO.md` §5, T2.4).

use std::sync::Arc;

use skynet_audio::{LangHint, MicSource, PttSignal, PushToTalk, SileroVad, VoiceEvent};
use skynet_brain::{Reflex, ReflexGrammar, Speaker, first_observe_request};
use skynet_core::config::Language;
use skynet_core::ir::Point;
use skynet_core::mode::Mode;
use skynet_core::traits::{CompanionState, OverlayCmd, ToastKind};
use skynet_guard::GuardEvent;
use skynet_runtime::WindowsPerceiver;
use skynet_uia::Uia;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::confirm::{ConfirmHub, parse_yes_no};
use crate::prefetch::{Partials, Prefetcher};
use crate::run_cmd::{
    Prepared, TaskContext, check_drive_allowed, prepare, report_outcome, start_guard,
};
use crate::stt_cmd::build_stt;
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
    let Prepared {
        paths,
        config,
        provider,
        adapter,
        decider,
        model_notes,
    } = prepare(args.planner, args.decider)?;
    check_drive_allowed(&config, args.mode)?;
    let stt = build_stt(
        args.stt.unwrap_or(&config.models.stt),
        &crate::run_cmd::catalog(&paths)?,
    )?;
    let lang = lang_hint(args.lang, config.language);
    let vad = SileroVad::new().map_err(|e| EnvironmentError(e.to_string()))?;
    let source = Arc::new(MicSource::new(&config.audio.input_device));
    let hotkey = config.hotkeys.push_to_talk.clone();

    let terminal = Terminal::start()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let live = args.run && matches!(args.mode, Mode::Background | Mode::Drive);
    if live && !args.yes {
        let question = format!(
            "Run spoken tasks in {} mode with {provider}? They will act on this computer. [y/N]",
            args.mode
        );
        if !runtime.block_on(terminal.confirm(&question, None)) {
            anyhow::bail!("cancelled before starting");
        }
    }
    // Push-to-talk needs the keyboard hook in every mode; it also arms the kill switch.
    let stop = CancellationToken::new();
    let (guard, killed) = start_guard(&config, &runtime, &stop)?;
    let kill_switch = guard.kill_switch();
    let (signals_tx, signals) = mpsc::channel(8);
    let (events_tx, mut events) = mpsc::channel(8);
    let speaker = TaskContext::speaker(&config, &runtime, &stop);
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
    let (tools, mcp_allow) = if args.run {
        runtime.block_on(crate::mcp_tools::start(&config.mcp))
    } else {
        (None, Vec::new())
    };
    let context = TaskContext {
        updates: None,
        paths,
        config,
        adapter,
        decider,
        terminal,
        uia,
        killed: Arc::clone(&killed),
        screen: TaskContext::screen_overlay(args.no_overlay, &confirm),
        speaker,
        confirm,
        voice_answers: true,
        terminal_answers: true,
        tools,
        mcp_allow,
        user_input: Some(crate::run_cmd::user_input_counter(&guard, &runtime)),
        use_recipes: true,
        no_model: false,
        model_notes,
    };
    let overlay = context.overlay();
    eprintln!(
        "hold {hotkey} and speak; release to {}. Esc twice stops.",
        if args.run {
            "run the task"
        } else {
            "see the transcript"
        }
    );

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
                    let outcome = outcome?;
                    if killed() {
                        return Err(TaskStopped.into());
                    }
                    if let Err(err) = report_outcome(outcome) {
                        eprintln!("{err}");
                    }
                    eprintln!("hold {hotkey} for the next task");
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
                    eprintln!("listening…");
                }
                VoiceEvent::Tap => {
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Idle,
                    });
                    eprintln!("tap: hold the talk key longer to speak");
                }
                VoiceEvent::NoSpeech => {
                    partials = Partials::default();
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    overlay.show(OverlayCmd::Companion {
                        at: Point::new(0, 0),
                        state: CompanionState::Idle,
                    });
                    eprintln!("no speech heard");
                }
                VoiceEvent::Transcribing { seconds } => {
                    overlay.show(OverlayCmd::MicIndicator { on: false });
                    eprintln!("transcribing {seconds:.1} s…");
                }
                VoiceEvent::Partial(text) => {
                    if speculate
                        && running.is_none()
                        && !context.confirm.is_waiting()
                        && let Some(prefetch) = &prefetch
                    {
                        partials.push(&text, prefetch, &context, &stop);
                    }
                    eprintln!("… {text}");
                }
                VoiceEvent::Failed(message) => {
                    partials = Partials::default();
                    overlay.show(OverlayCmd::Toast {
                        text: message.clone(),
                        kind: ToastKind::Error,
                    });
                }
                VoiceEvent::Transcript { text, lang } => {
                    let candidate = std::mem::take(&mut partials);
                    println!("[{lang}] {text}");
                    if context.confirm.is_waiting() {
                        match parse_yes_no(&text) {
                            Some(approved) => {
                                context.confirm.answer(approved);
                                eprintln!(
                                    "{}",
                                    if approved {
                                        "confirmed by voice"
                                    } else {
                                        "cancelled by voice"
                                    }
                                );
                            }
                            None => eprintln!("say yes or no (evet / hayır)"),
                        }
                        continue;
                    }
                    if !args.run {
                        continue;
                    }
                    let reflex = grammar.match_text(&text, std::time::Instant::now());
                    if reflex == Some(Reflex::Kill) {
                        eprintln!("stop");
                        kill_switch.trigger();
                        continue;
                    }
                    if running.is_some() {
                        eprintln!("a task is still running; wait, or press Esc twice to stop it");
                        continue;
                    }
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
                        eprintln!("reflex command: no model call");
                    }
                    let reflex = reflex.map(|reflex| (reflex, pointer));
                    let (mode, hwnd) = (args.mode, args.hwnd);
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
