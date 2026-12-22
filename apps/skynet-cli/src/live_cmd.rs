//! `skynet live`: a realtime voice session with OpenAI Realtime or Gemini Live (ROADMAP T5.5,
//! FR-37, `docs/08-AUDIO.md`).
//!
//! The microphone streams to the model while the session runs (mic indicator on); the
//! model's voice plays as it arrives. The model sees the window as UI elements and acts only
//! through an `act` tool whose lines go through the safety gate one by one. Confirmations are
//! answered by the person (pill, terminal, or a spoken yes/no in the user's own transcript),
//! never by the model. The Esc×2 kill switch is required and ends the session.
//!
//! Without `--barge-in` the session is half duplex: while the model speaks, silence is sent
//! instead of the microphone so laptop speakers do not make the model interrupt itself.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use skynet_audio::{Mic, Resampler, SAMPLE_RATE, StreamPlayer, f32_to_pcm16};
use skynet_core::config::{Config, Language};
use skynet_core::ir::{Action, ActionSource, Point};
use skynet_core::mode::Mode;
use skynet_core::paths::Paths;
use skynet_core::secrets::KeyringStore;
use skynet_core::traits::OverlayCmd;
use skynet_models::{
    RealtimeConfig, RealtimeEvent, RealtimeInput, RealtimeVendor, ToolDecl, connect_realtime,
};
use skynet_uia::Uia;
use tokio_util::sync::CancellationToken;

use crate::confirm::{ConfirmHub, parse_yes_no};
use crate::line_exec::{act_line, observe};
use crate::run_cmd::{TaskContext, catalog, check_drive_allowed, resolve_key, start_guard};
use crate::terminal::Terminal;
use crate::{EnvironmentError, TaskStopped, UsageError};

/// Default provider when `--provider` is not given.
const DEFAULT_PROVIDER: &str = "openai";
/// How often microphone audio is sent.
const MIC_TICK: Duration = Duration::from_millis(100);
/// Mic stays muted this long after the model's audio ends (half duplex).
const ECHO_TAIL: Duration = Duration::from_millis(400);

/// Options of `skynet live`.
pub struct LiveArgs<'a> {
    pub provider: Option<&'a str>,
    pub mode: Mode,
    pub hwnd: Option<isize>,
    pub yes: bool,
    pub no_overlay: bool,
    pub voice: Option<&'a str>,
    pub barge_in: bool,
    pub images: bool,
}

/// `vendor[:model]` → vendor and model.
pub(crate) fn parse_provider(text: &str) -> Result<(RealtimeVendor, String), UsageError> {
    let (vendor_text, model) = match text.split_once(':') {
        Some((vendor, model)) if !model.trim().is_empty() => (vendor, Some(model.trim())),
        Some((vendor, _)) => (vendor, None),
        None => (text, None),
    };
    let vendor = RealtimeVendor::from_vendor(vendor_text.trim()).ok_or_else(|| {
        UsageError(format!(
            "live sessions work with `openai[:model]` or `gemini[:model]` (got `{text}`)"
        ))
    })?;
    Ok((
        vendor,
        model.map_or_else(|| vendor.default_model().to_owned(), str::to_owned),
    ))
}

const fn vendor_name(vendor: RealtimeVendor) -> &'static str {
    match vendor {
        RealtimeVendor::OpenAi => "openai",
        RealtimeVendor::Gemini => "gemini",
    }
}

pub fn live(args: &LiveArgs<'_>) -> anyhow::Result<()> {
    let (vendor, model) = parse_provider(args.provider.unwrap_or(DEFAULT_PROVIDER))?;
    let paths = Paths::discover()?;
    paths.ensure_dirs()?;
    let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
    check_drive_allowed(&config, args.mode)?;
    let catalog = catalog(&paths)?;
    let Some(key) = resolve_key(&catalog, vendor_name(vendor), &KeyringStore)? else {
        return Err(UsageError(format!(
            "no {0} key; store one with `skynet keys set {0}`",
            vendor_name(vendor)
        ))
        .into());
    };

    let terminal = Terminal::start()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if !args.yes {
        let question = format!(
            "Start a live session with {} ({model}) in {} mode? The microphone stays on and the window \
             Skynet looks at is sent to {}. [y/N]",
            vendor_name(vendor),
            args.mode,
            vendor_name(vendor)
        );
        if !runtime.block_on(terminal.confirm(&question, None)) {
            anyhow::bail!("cancelled before starting");
        }
    }
    let cancel = CancellationToken::new();
    // The session listens and may act: the kill switch is required in every mode.
    let (guard, killed) = start_guard(&config, &runtime, &cancel)?;
    let confirm = ConfirmHub::new();
    let (tools, mcp_allow) = runtime.block_on(crate::mcp_tools::start(&config.mcp));
    let context = TaskContext {
        updates: None,
        screen: TaskContext::screen_overlay(args.no_overlay, &confirm, config.language),
        adapter: Arc::new(skynet_models::FakeAdapter::from_script(
            "live:none",
            "fail \"live sessions do not use the planner\"",
            skynet_core::model::Capabilities::default(),
            0,
        )),
        decider: None,
        paths,
        config,
        terminal,
        uia: Uia::spawn()?,
        killed,
        speaker: None,
        confirm,
        voice_answers: crate::confirm::VoiceAnswers::Off,
        use_recipes: false,
        no_model: false,
        terminal_answers: true,
        tools,
        mcp_allow,
        user_input: Some(crate::run_cmd::user_input_counter(&guard, &runtime)),
        model_notes: None,
        ask: None,
        direct: Default::default(),
        conversation: false,
    };
    let result = runtime.block_on(session(&context, vendor, &model, &key, args, &cancel));
    drop(guard);
    result
}

type ToolFuture<'a> = Pin<Box<dyn Future<Output = RealtimeInput> + 'a>>;

#[allow(clippy::too_many_lines)]
async fn session(
    ctx: &TaskContext,
    vendor: RealtimeVendor,
    model: &str,
    key: &str,
    args: &LiveArgs<'_>,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let mode = args.mode;
    let config = RealtimeConfig {
        model: model.to_owned(),
        instructions: live_instructions(mode, ctx.tools.as_ref()),
        voice: args.voice.map(str::to_owned),
        language: match ctx.config.language {
            Language::Tr => Some("tr".to_owned()),
            Language::En => Some("en".to_owned()),
            Language::Auto => None,
        },
        tools: tools(),
    };
    let mut session = connect_realtime(vendor, &config, key)
        .await
        .map_err(|e| EnvironmentError(e.to_string()))?;
    let player =
        StreamPlayer::start(vendor.output_rate()).map_err(|e| EnvironmentError(e.to_string()))?;
    let mic = Mic::open(&ctx.config.audio.input_device)
        .map_err(|e| EnvironmentError(format!("microphone: {e}")))?;
    let overlay = ctx.overlay();
    overlay.show(OverlayCmd::MicIndicator { on: true });
    eprintln!(
        "live: connecting to {} ({model}); click the window Skynet should look at. Esc twice ends the session.",
        vendor_name(vendor)
    );

    let mut batch_start = Instant::now();
    let mut position = mic.position();
    let mut echo = args.barge_in.then(|| player.enable_echo_cancellation());
    if args.barge_in {
        eprintln!(
            "live: full duplex with adaptive echo reduction. Use headphones if echo persists."
        );
    } else {
        eprintln!(
            "live: half duplex. Microphone audio is muted during playback and its echo tail."
        );
    }
    let mut resampler = Resampler::new(SAMPLE_RATE, vendor.input_rate());
    let mut tick = tokio::time::interval(MIC_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ready = false;
    let mut ever_ready = false;
    let mut model_text = String::new();
    let mut heard = String::new();
    let mut hinted = false;
    let mut tool: Option<ToolFuture<'_>> = None;
    let source = ActionSource::Planner {
        model: format!("live:{}:{model}", vendor_name(vendor)),
    };

    let outcome = loop {
        tokio::select! {
            () = cancel.cancelled() => break Err(TaskStopped.into()),
            _ = tick.tick() => {
                if mic.failed() {
                    break Err(EnvironmentError("the microphone stopped".to_owned()).into());
                }
                if player.failed() {
                    break Err(EnvironmentError("the audio output stopped".to_owned()).into());
                }
                let next_start = Instant::now();
                let (mut samples, lost) = mic.read_since(position);
                position += lost + samples.len() as u64;
                if let Some(filter) = &mut echo {
                    filter.process(&player, &mut samples);
                } else if player.overlaps_capture(batch_start, ECHO_TAIL) {
                    // Keep speaker audio out of the resampler's filter history too.
                    samples.fill(0.0);
                }
                batch_start = next_start;
                if ctx.confirm.is_waiting() {
                    if !hinted {
                        eprintln!("answer with the pill, y/N, or say yes/no (evet/hayır)");
                        hinted = true;
                    }
                } else {
                    hinted = false;
                    heard.clear();
                }
                if !ready {
                    continue;
                }
                let audio = resampler.process(&samples);
                if audio.is_empty() {
                    continue;
                }
                let pcm = f32_to_pcm16(&audio);
                // Drop audio rather than block when the connection is slow.
                let _ = session.input.try_send(RealtimeInput::Audio(pcm));
            }
            result = async {
                match tool.as_mut() {
                    Some(running) => running.await,
                    None => std::future::pending().await,
                }
            } => {
                tool = None;
                if session.input.send(result).await.is_err() {
                    break Err(EnvironmentError("the realtime session closed".to_owned()).into());
                }
            }
            event = session.events.recv() => {
                let Some(event) = event else {
                    break Err(EnvironmentError("the realtime session closed".to_owned()).into());
                };
                match event {
                    RealtimeEvent::Ready => {
                        ready = true;
                        if ever_ready {
                            eprintln!("live: reconnected — listening");
                        } else {
                            ever_ready = true;
                            eprintln!("live: listening — speak");
                        }
                        if let Ok(screen) = observe(ctx, mode, args.hwnd, args.images).await {
                            let _ = session
                                .input
                                .send(RealtimeInput::Screen { text: screen.text, jpeg: screen.jpeg })
                                .await;
                        }
                    }
                    RealtimeEvent::Reconnecting { time_left } => {
                        ready = false;
                        player.clear();
                        model_text.clear();
                        match time_left {
                            Some(left) => {
                                eprintln!("live: the session is ending soon ({left}); reconnecting…");
                            }
                            None => eprintln!("live: reconnecting…"),
                        }
                    }
                    RealtimeEvent::Audio(pcm) => player.push_pcm16(&pcm),
                    RealtimeEvent::Interrupted => player.clear(),
                    RealtimeEvent::ModelTranscript(text) => model_text.push_str(&text),
                    RealtimeEvent::TurnDone => {
                        if !model_text.trim().is_empty() {
                            eprintln!("skynet: {}", model_text.trim());
                        }
                        model_text.clear();
                    }
                    RealtimeEvent::UserTranscript(text) => {
                        eprintln!("you: {}", text.trim());
                        if ctx.confirm.is_waiting() {
                            heard.push(' ');
                            heard.push_str(&text);
                            if let Some(approved) = parse_yes_no(&heard) {
                                ctx.confirm.answer(approved);
                                heard.clear();
                            }
                        }
                    }
                    RealtimeEvent::ToolCall { call_id, name, arguments } => {
                        if tool.is_some() {
                            let busy = RealtimeInput::ToolResult {
                                call_id,
                                name,
                                output: "busy: the previous action is still running; wait for its result".to_owned(),
                                jpeg: None,
                            };
                            let _ = session.input.send(busy).await;
                        } else {
                            let stopped = crate::line_exec::direct_check(
                                Arc::clone(&ctx.killed), mode, ctx.user_input.clone(), cancel.clone(),
                            );
                            tool = Some(Box::pin(run_tool(
                                ctx, mode, args.hwnd, args.images, source.clone(), call_id, name, arguments, stopped, cancel,
                            )));
                        }
                    }
                    RealtimeEvent::Error(message) => eprintln!("live: {message}"),
                }
            }
        }
    };
    player.clear();
    overlay.show(OverlayCmd::MicIndicator { on: false });
    overlay.show(OverlayCmd::Companion {
        at: Point::new(0, 0),
        state: skynet_core::traits::CompanionState::Idle,
    });
    outcome
}

/// The realtime session's instructions plus the catalog of connected MCP tools, if any.
fn live_instructions(mode: Mode, tools: Option<&Arc<dyn skynet_brain::ToolBridge>>) -> String {
    let mut text = format!(
        "{}\nCurrent mode: {mode}. In dry-run, actions are only checked and simulated; in guide mode \
         you only point and explain.",
        skynet_brain::LIVE_PROMPT
    );
    if let Some(tools) = tools {
        text.push_str("\n\n");
        text.push_str(&tools.catalog());
    }
    text
}

fn tools() -> Vec<ToolDecl> {
    vec![
        ToolDecl {
            name: "act".to_owned(),
            description:
                "Do something on the screen: action lines in the Skynet action language, one per \
                          line (see your instructions). Returns what happened and the new screen."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "lines": { "type": "string", "description": "Action lines, one per line, e.g. \"set e11 \\\"kedi\\\"\\ninvoke e12\"." }
                },
                "required": ["lines"]
            }),
        },
        ToolDecl {
            name: "observe".to_owned(),
            description: "Read the current window again as UI elements (eN).".to_owned(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// The action lines in a tool call (`lines` as text or an array of strings).
pub(crate) fn tool_lines(arguments: &Value) -> Vec<String> {
    let lines = match arguments.get("lines") {
        Some(Value::String(text)) => text.lines().map(str::to_owned).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    lines
        .into_iter()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Whether a line only talks (say/ask/note/done/fail): the voice model speaks instead.
fn is_talk(line: &str) -> bool {
    matches!(
        skynet_ir::parse_line(1, line),
        Ok(Some(
            Action::Say { .. }
                | Action::Ask { .. }
                | Action::Note { .. }
                | Action::Done { .. }
                | Action::Fail { .. }
        ))
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_tool(
    ctx: &TaskContext,
    mode: Mode,
    hwnd: Option<isize>,
    images: bool,
    source: ActionSource,
    call_id: String,
    name: String,
    arguments: Value,
    mut stopped: skynet_runtime::KillCheck,
    cancel: &CancellationToken,
) -> RealtimeInput {
    let mut report = Vec::new();
    match name.as_str() {
        "observe" => {}
        "act" => {
            let lines = tool_lines(&arguments);
            if lines.is_empty() {
                report.push("error: `lines` is empty".to_owned());
            }
            for line in lines {
                if stopped() {
                    report.push("stopped: cancelled or the user took control".to_owned());
                    break;
                }
                if is_talk(&line) {
                    report.push(format!("skipped (speak to the user instead): {line}"));
                    continue;
                }
                eprintln!("live: {line}");
                match act_line(ctx, mode, &line, hwnd, source.clone(), &mut stopped, cancel).await {
                    Ok(text) => report.push(text),
                    Err(text) => {
                        report.push(text);
                        report.push("the remaining lines were not run".to_owned());
                        break;
                    }
                }
            }
        }
        other => report.push(format!("error: unknown tool `{other}`")),
    }
    if stopped() {
        return RealtimeInput::ToolResult {
            call_id,
            name,
            output: "Stopped. Wait for the user's next request.".to_owned(),
            jpeg: None,
        };
    }
    let (screen, jpeg) = match observe(ctx, mode, hwnd, images).await {
        Ok(screen) => (screen.text, screen.jpeg),
        Err(err) => (err, None),
    };
    let mut output = report.join("\n");
    if !output.is_empty() {
        output.push_str("\n\n");
    }
    output.push_str(&screen);
    RealtimeInput::ToolResult {
        call_id,
        name,
        output,
        jpeg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_default_their_model() {
        assert_eq!(
            parse_provider("openai").map_err(|e| e.0),
            Ok((RealtimeVendor::OpenAi, "gpt-realtime-2.1".to_owned()))
        );
        assert_eq!(
            parse_provider("gemini:gemini-3.8-live").map_err(|e| e.0),
            Ok((RealtimeVendor::Gemini, "gemini-3.8-live".to_owned()))
        );
        assert!(parse_provider("deepseek:deepseek-flash").is_err());
    }

    #[test]
    fn live_instructions_include_the_mcp_catalog() {
        struct FakeTools;
        #[async_trait::async_trait]
        impl skynet_brain::ToolBridge for FakeTools {
            fn catalog(&self) -> String {
                "MCP tools: fake.read_file".to_owned()
            }

            async fn call(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
                Ok(String::new())
            }
        }
        let base = live_instructions(Mode::DryRun, None);
        assert!(base.contains("Current mode: dry-run"));
        assert!(!base.contains("fake.read_file"), "{base}");
        let with_tools: Arc<dyn skynet_brain::ToolBridge> = Arc::new(FakeTools);
        let text = live_instructions(Mode::Background, Some(&with_tools));
        assert!(text.contains("MCP tools: fake.read_file"), "{text}");
        assert!(text.contains("Current mode: background"));
    }

    #[test]
    fn tool_lines_accept_text_or_lists() {
        assert_eq!(
            tool_lines(&json!({"lines": "set e11 \"kedi\"\n\n  invoke e12 "})),
            ["set e11 \"kedi\"", "invoke e12"]
        );
        assert_eq!(
            tool_lines(&json!({"lines": ["focus e4", " "]})),
            ["focus e4"]
        );
        assert!(tool_lines(&json!({})).is_empty());
    }

    #[test]
    fn talk_lines_are_not_actions() {
        assert!(is_talk("say \"merhaba\""));
        assert!(is_talk("done \"ok\""));
        assert!(!is_talk("invoke e4"));
        assert!(!is_talk("garbage"));
    }
}
