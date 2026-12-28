//! `skynet` command-line interface.

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use skynet_capture::{CaptureError, CaptureOptions, CaptureTarget, capture_once};
use skynet_core::config::PointerTolerance;
use skynet_core::ir::{Action, Key, MouseButton, ObsId, Point};
use skynet_core::mode::Mode;
use skynet_core::obs::{RenderOptions, render_observation};
use skynet_guard::Guard;
use skynet_input::InputError;
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia, UiaError};
use tokio::sync::broadcast;

mod act;
mod artifact;
mod asking;
mod compare;
mod confirm;
mod connections;
mod conversation;
mod desktop;
mod doctor;
mod eval_cmd;
mod eval_support;
mod integrations;
mod line_exec;
mod listen_cmd;
mod live_cmd;
mod mcp_cmd;
mod mcp_tools;
mod memory;
mod mic_cmd;
mod models_cmd;
mod overlay_cmd;
mod panel;
mod prefetch;
mod recipes_cmd;
mod routing;
mod run_cmd;
mod runs;
mod say_cmd;
mod steer;
mod stt_cmd;
mod terminal;

/// Skynet: a fast, model-agnostic voice + screen agent for Windows.
#[derive(Debug, Parser)]
#[command(name = "skynet", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open the native Windows panel and notification area icon.
    Desktop,
    /// Preview a client connection. Pass --apply to register Skynet with a specific client.
    Connect(connections::Args),
    /// Focus-checked shortcuts for Excel, Word and web browsers.
    Office(integrations::Args),
    /// Check the environment (Windows build, DPI, hooks, UI Automation, capture, config, keys).
    Doctor {
        /// Send a small text-only connectivity probe to this vendor:model (may incur a charge).
        #[arg(long)]
        model: Option<String>,
    },
    /// Run a task with the planner model (dry-run by default; live modes ask first).
    Run {
        /// What to do, in plain words.
        task: String,
        /// dry-run (default), background, drive or guide.
        #[arg(long, default_value = "dry-run")]
        mode: Mode,
        /// Planner provider string, e.g. deepseek:deepseek-flash (default: models.planner).
        #[arg(long)]
        planner: Option<String>,
        /// Skip the "act on this computer?" question for live modes.
        #[arg(long)]
        yes: bool,
        /// Skip the 3 s countdown.
        #[arg(long)]
        no_wait: bool,
        /// Window to work in first instead of the foreground window (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Decider: `heuristic` or a provider string (default: models.decider).
        #[arg(long)]
        decider: Option<String>,
        /// Do not draw the target highlight and toasts on screen.
        #[arg(long)]
        no_overlay: bool,
        /// Always use the planner, even for short reflex commands ("aşağı kaydır").
        #[arg(long)]
        no_reflex: bool,
        /// Do not use or record saved recipes.
        #[arg(long)]
        no_recipe: bool,
        /// Require a new, nonempty file at this absolute local path (live modes, no recipes).
        #[arg(long, value_name = "PATH")]
        expect_file: Option<PathBuf>,
        /// Use only reflexes and matching saved routines. No model, speech service or MCP.
        #[arg(long, conflicts_with_all = ["planner", "decider"])]
        no_model: bool,
    },
    /// Compare matched eval JSON reports locally, without running models or opening apps.
    Compare {
        #[arg(required = true, num_args = 2.., value_name = "REPORT")]
        reports: Vec<PathBuf>,
    },
    /// Saved routines replayed without a model (`%LOCALAPPDATA%\Skynet\recipes`).
    Recipes {
        #[command(subcommand)]
        command: RecipesCommand,
    },
    /// Run an eval suite and write a report (`eval/tasks/<suite>/*.toml`).
    Eval {
        /// Validate the local suite without credentials, models, setup or desktop access.
        #[arg(long, conflicts_with_all = ["planner", "decider", "desktop", "yes"])]
        validate: bool,
        /// Suite name.
        #[arg(long, default_value = "basic")]
        suite: String,
        /// Planner provider string (default: models.planner).
        #[arg(long)]
        planner: Option<String>,
        /// Decider: `heuristic` or a provider string (default: models.decider).
        #[arg(long)]
        decider: Option<String>,
        /// Runs per task.
        #[arg(long, default_value_t = 1)]
        repeat: u32,
        /// Run only this task id.
        #[arg(long)]
        only: Option<String>,
        /// Also run tasks that use your own apps (Notepad, Calculator, Explorer).
        #[arg(long)]
        desktop: bool,
        /// Skip the "act on this computer?" question.
        #[arg(long)]
        yes: bool,
        /// Tasks directory (default: the nearest `eval/tasks`).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Live voice session with OpenAI Realtime or Gemini Live (mic on until Esc twice).
    Live {
        /// `openai[:model]` (default) or `gemini[:model]`.
        #[arg(long)]
        provider: Option<String>,
        /// dry-run (default), guide, background or drive.
        #[arg(long, default_value = "dry-run")]
        mode: Mode,
        /// Window to look at and act in (default: the foreground window at each step).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Skip the "start a live session?" question.
        #[arg(long)]
        yes: bool,
        /// Do not draw on screen (then confirmations need y/N or a spoken yes/no).
        #[arg(long)]
        no_overlay: bool,
        /// Voice name of the provider (e.g. marin, cedar; Puck for Gemini).
        #[arg(long)]
        voice: Option<String>,
        /// Full-duplex microphone with adaptive echo reduction (headphones recommended).
        #[arg(long)]
        barge_in: bool,
        /// Also send screenshots of the window (more tokens).
        #[arg(long)]
        images: bool,
    },
    /// Serve Skynet as an MCP server (stdio; --http for the localhost endpoint).
    Mcp {
        /// Use the client's planner only. Disable Skynet providers, speech and nested MCP.
        #[arg(long, conflicts_with_all = ["planner", "decider"])]
        no_model: bool,
        /// Serve `POST /mcp` on `[mcp] http_addr` (needs `[mcp] http_enabled` and a token).
        #[arg(long)]
        http: bool,
        /// Let MCP clients switch to the live modes (background, drive); needs the kill switch.
        #[arg(long)]
        allow_live: bool,
        /// Starting mode: dry-run (default), guide, background or drive.
        #[arg(long, default_value = "dry-run")]
        mode: Mode,
        /// Planner provider string for run_task (default: models.planner).
        #[arg(long)]
        planner: Option<String>,
        /// Decider: `heuristic` or a provider string (default: models.decider).
        #[arg(long)]
        decider: Option<String>,
        /// No screen overlay (then actions that need confirmation are refused).
        #[arg(long)]
        no_overlay: bool,
    },
    /// Manage API keys in Windows Credential Manager (values are never shown).
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },
    /// Show per-action latencies of a run log (`runs/<session>.jsonl`).
    Replay {
        /// Path of the run log.
        path: PathBuf,
    },
    /// List model vendors, or the models of one vendor (recommended one marked).
    Models {
        /// Vendor id, e.g. deepseek, qwen, zai.
        vendor: Option<String>,
    },
    /// Push-to-talk: hold the hotkey (default Ctrl+Space), speak, release.
    Listen {
        /// Run each transcript as a task (otherwise only print it).
        #[arg(long)]
        run: bool,
        /// dry-run (default), background or drive (with --run).
        #[arg(long, default_value = "dry-run")]
        mode: Mode,
        /// Planner provider string (default: models.planner).
        #[arg(long)]
        planner: Option<String>,
        /// Decider: `heuristic` or a provider string (default: models.decider).
        #[arg(long)]
        decider: Option<String>,
        /// STT provider string (default: models.stt).
        #[arg(long)]
        stt: Option<String>,
        /// Language hint: auto, tr or en (default: the `language` setting).
        #[arg(long)]
        lang: Option<String>,
        /// Window to work in first (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Skip the "act on this computer?" question.
        #[arg(long)]
        yes: bool,
        /// Do not draw highlights and toasts on screen.
        #[arg(long)]
        no_overlay: bool,
        /// Keep the microphone open: say "Skynet, …" instead of holding the talk key.
        #[arg(long, requires = "run")]
        hands_free: bool,
    },
    /// Speak text with a Windows voice.
    Say {
        /// Text to speak.
        text: Option<String>,
        /// Language: tr, en or auto (default: the `language` setting).
        #[arg(long)]
        lang: Option<String>,
        /// Stop after this many milliseconds and print how fast playback stopped.
        #[arg(long)]
        stop_after: Option<u64>,
        /// List installed voices.
        #[arg(long)]
        voices: bool,
    },
    /// Transcribe a WAV recording with the configured speech recognition (models.stt).
    Stt {
        /// 16-bit PCM WAV file (e.g. from `skynet mic record`).
        file: PathBuf,
        /// STT provider string (default: models.stt).
        #[arg(long)]
        stt: Option<String>,
        /// Language hint: auto, tr or en (default: the `language` setting).
        #[arg(long)]
        lang: Option<String>,
        /// Send the whole file instead of trimming silence with the VAD.
        #[arg(long)]
        no_trim: bool,
    },
    /// Overlay commands.
    Overlay {
        #[command(subcommand)]
        command: OverlayCommand,
    },
    /// Microphone commands (the mic is open only while recording).
    Mic {
        #[command(subcommand)]
        command: MicCommand,
    },
    /// UI Automation commands.
    Uia {
        #[command(subcommand)]
        command: UiaCommand,
    },
    /// Gated Drive input commands (after a 3 s countdown).
    Input {
        #[command(subcommand)]
        command: InputCommand,
    },
    /// Low-level input hook diagnostics.
    Guard {
        #[command(subcommand)]
        command: GuardCommand,
    },
    /// Snapshot the target window and run one element action line from the line grammar.
    Act {
        /// Action line in the Skynet line grammar, e.g. `set e4 "deneme"` or `invoke e25`.
        line: String,
        /// Window handle to target instead of the foreground window (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Skip the 3 s countdown before snapshotting.
        #[arg(long)]
        no_wait: bool,
        /// dry-run (default), background, drive or guide.
        #[arg(long, default_value = "dry-run")]
        mode: Mode,
        /// Answer yes to a confirmation prompt (for scripted tests).
        #[arg(long)]
        yes: bool,
    },
    /// Capture one screen frame, print timings and optionally save it as JPEG.
    Capture {
        /// Write the captured frame as JPEG to this path.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Capture the foreground window instead of the primary monitor.
        #[arg(long)]
        window: bool,
        /// Window handle to capture instead of the primary monitor (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd, conflicts_with = "window")]
        hwnd: Option<isize>,
        /// Skip the 3 s countdown before capturing.
        #[arg(long)]
        no_wait: bool,
    },
}

/// A bad command line or action line (exit code 2).
#[derive(Debug)]
struct UsageError(String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// The kill switch or cancellation stopped a task (exit code 130).
#[derive(Debug)]
struct TaskStopped;

impl fmt::Display for TaskStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("stopped by the user")
    }
}

impl std::error::Error for TaskStopped {}

#[derive(Debug, Subcommand)]
enum KeysCommand {
    /// Store the key of a vendor (asked without echo).
    Set {
        /// Vendor id, e.g. deepseek.
        vendor: String,
    },
    /// List vendors and where their key comes from.
    List,
    /// Remove a stored key.
    Delete {
        /// Vendor id.
        vendor: String,
    },
}

/// An environment problem (exit code 3) that is not a specific platform error.
#[derive(Debug)]
struct EnvironmentError(String);

impl fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EnvironmentError {}

#[derive(Debug, Subcommand)]
enum RecipesCommand {
    /// List saved recipes.
    List,
    /// Print a recipe file.
    Show {
        /// Recipe id (from `list`).
        id: String,
    },
    /// Delete a recipe.
    Rm {
        /// Recipe id (from `list`).
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum OverlayCommand {
    /// Show every overlay element for ~15 s (draws only, sends no input).
    Demo,
}

#[derive(Debug, Subcommand)]
enum MicCommand {
    /// List input devices.
    List,
    /// Record from the microphone to a 16 kHz mono WAV file.
    Record {
        /// How long to record (1–30 s).
        #[arg(long, default_value_t = 5)]
        seconds: u64,
        /// Output WAV file.
        #[arg(long, default_value = "mic.wav")]
        out: PathBuf,
        /// Device name substring (default: `audio.input_device` from the config).
        #[arg(long)]
        device: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum UiaCommand {
    /// Snapshot a window after a 3 s countdown and print the observation text.
    Dump {
        /// Window handle to snapshot instead of the foreground window (decimal or 0x hex).
        #[arg(long, value_parser = parse_hwnd)]
        hwnd: Option<isize>,
        /// Print the raw UI tree as JSON instead of the observation text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum InputCommand {
    /// Type Unicode text into the focused control (\n, \t and \\ escapes are interpreted).
    Type {
        /// Text to type.
        text: String,
    },
    /// Press a key chord such as ctrl+shift+t or enter.
    Keys {
        /// Keys joined by '+' (e.g. ctrl+shift+t).
        chord: String,
    },
    /// Click the left mouse button at a physical screen coordinate.
    Click {
        /// Physical screen x coordinate.
        #[arg(allow_negative_numbers = true)]
        x: i32,
        /// Physical screen y coordinate.
        #[arg(allow_negative_numbers = true)]
        y: i32,
    },
}

#[derive(Debug, Subcommand)]
enum GuardCommand {
    /// Print live low-level hook events; Esc twice within 1 s prints KILL.
    Test,
}

pub fn cli_main() -> ExitCode {
    entry(Cli::parse())
}

pub fn desktop_main() -> ExitCode {
    let code = entry(Cli {
        command: Some(Command::Desktop),
    });
    if code != ExitCode::SUCCESS {
        use windows::{
            Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
            core::w,
        };
        // SAFETY: ownerless dialog with static, nul-terminated strings. Never display raw errors.
        unsafe {
            let _ = MessageBoxW(
                None,
                w!(
                    "Skynet açılamadı. Tanılama için PowerShell'de skynet.exe doctor komutunu çalıştırın.\n\nSkynet could not start. Run skynet.exe doctor in PowerShell."
                ),
                w!("Skynet"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    code
}

fn entry(cli: Cli) -> ExitCode {
    // NFR-8: a panic in any thread releases every key and button Skynet holds down.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        skynet_input::release_held_input();
        previous(info);
    }));
    // All coordinates are physical pixels (`docs/05-WINDOWS-PLATFORM.md` §0); without this,
    // UIA bounds, input coordinates and captured frames disagree on scaled displays.
    let dpi = skynet_capture::enable_per_monitor_dpi_awareness().map_err(|err| err.to_string());
    if let (Err(err), false) = (&dpi, matches!(cli.command, Some(Command::Doctor { .. }))) {
        eprintln!("warning: {err}");
    }
    if let Some(Command::Doctor { model }) = &cli.command {
        let mut checks = doctor::run_all(dpi);
        if let Some(name) = model {
            checks.push(doctor::check_model(name));
        }
        println!("{}", doctor::render(&checks));
        return ExitCode::from(doctor::exit_code(&checks));
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            let code = if err.downcast_ref::<TaskStopped>().is_some() {
                130
            } else if err.downcast_ref::<UsageError>().is_some() {
                2
            } else if err.downcast_ref::<UiaError>().is_some()
                || err.downcast_ref::<InputError>().is_some()
                || err.downcast_ref::<CaptureError>().is_some()
                || err.downcast_ref::<EnvironmentError>().is_some()
            {
                3
            } else {
                1
            };
            ExitCode::from(code)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Some(Command::Desktop) => panel::open(),
        Some(Command::Connect(args)) => connections::run(args),
        Some(Command::Office(args)) => integrations::run(args),
        Some(Command::Listen {
            run,
            mode,
            planner,
            decider,
            stt,
            lang,
            hwnd,
            yes,
            no_overlay,
            hands_free,
        }) => listen_cmd::listen(&listen_cmd::ListenArgs {
            run,
            mode,
            planner: planner.as_deref(),
            decider: decider.as_deref(),
            stt: stt.as_deref(),
            lang: lang.as_deref(),
            hwnd,
            yes,
            no_overlay,
            hands_free,
        }),
        Some(Command::Say {
            text,
            lang,
            stop_after,
            voices,
        }) => say_cmd::say(text.as_deref(), lang.as_deref(), stop_after, voices),
        Some(Command::Stt {
            file,
            stt,
            lang,
            no_trim,
        }) => stt_cmd::stt(&file, stt.as_deref(), lang.as_deref(), !no_trim),
        Some(Command::Overlay {
            command: OverlayCommand::Demo,
        }) => overlay_cmd::demo(),
        Some(Command::Mic { command }) => match command {
            MicCommand::List => mic_cmd::list(),
            MicCommand::Record {
                seconds,
                out,
                device,
            } => mic_cmd::record(seconds, &out, device.as_deref()),
        },
        Some(Command::Uia {
            command: UiaCommand::Dump { hwnd, json },
        }) => uia_dump(hwnd, json),
        Some(Command::Input { command }) => act::input(input_action(command)?),
        Some(Command::Guard {
            command: GuardCommand::Test,
        }) => guard_test(),
        Some(Command::Act {
            line,
            hwnd,
            no_wait,
            mode,
            yes,
        }) => act::act(&act::ActArgs {
            line: &line,
            hwnd,
            no_wait,
            mode,
            yes,
        }),
        Some(Command::Capture {
            out,
            window,
            hwnd,
            no_wait,
        }) => capture(out, window, hwnd, no_wait),
        Some(Command::Doctor { .. }) => Ok(()),
        Some(Command::Models { vendor }) => models_cmd::models(vendor.as_deref()),
        Some(Command::Run {
            task,
            mode,
            planner,
            yes,
            no_wait,
            hwnd,
            decider,
            no_overlay,
            no_reflex,
            no_recipe,
            expect_file,
            no_model,
        }) => run_cmd::run(&run_cmd::RunArgs {
            no_model,
            expect_file: expect_file.as_deref(),
            task: &task,
            mode,
            planner: planner.as_deref(),
            yes,
            no_wait,
            hwnd,
            decider: decider.as_deref(),
            no_overlay,
            no_reflex,
            no_recipe,
            language: None,
        }),
        Some(Command::Live {
            provider,
            mode,
            hwnd,
            yes,
            no_overlay,
            voice,
            barge_in,
            images,
        }) => live_cmd::live(&live_cmd::LiveArgs {
            provider: provider.as_deref(),
            mode,
            hwnd,
            yes,
            no_overlay,
            voice: voice.as_deref(),
            barge_in,
            images,
        }),
        Some(Command::Mcp {
            no_model,
            http,
            allow_live,
            mode,
            planner,
            decider,
            no_overlay,
        }) => mcp_cmd::mcp(&mcp_cmd::McpArgs {
            no_model,
            http,
            allow_live,
            mode,
            planner: planner.as_deref(),
            decider: decider.as_deref(),
            no_overlay,
        }),
        Some(Command::Recipes { command }) => match command {
            RecipesCommand::List => recipes_cmd::list(),
            RecipesCommand::Show { id } => recipes_cmd::show(&id),
            RecipesCommand::Rm { id } => recipes_cmd::remove(&id),
        },
        Some(Command::Compare { reports }) => compare::compare(&reports),
        Some(Command::Eval {
            validate,
            suite,
            planner,
            decider,
            repeat,
            only,
            desktop,
            yes,
            dir,
        }) => eval_cmd::eval(&eval_cmd::EvalArgs {
            validate,
            suite: &suite,
            planner: planner.as_deref(),
            decider: decider.as_deref(),
            repeat,
            only: only.as_deref(),
            desktop,
            yes,
            dir: dir.as_deref(),
        }),
        Some(Command::Keys { command }) => match command {
            KeysCommand::Set { vendor } => run_cmd::keys_set(&vendor),
            KeysCommand::List => run_cmd::keys_list(),
            KeysCommand::Delete { vendor } => run_cmd::keys_delete(&vendor),
        },
        Some(Command::Replay { path }) => run_cmd::replay(&path),
        None => Ok(()),
    }
}

/// Chooses what `skynet capture` captures: `--hwnd`, then `--window`, else the primary
/// monitor.
fn capture_target(window: bool, hwnd: Option<isize>) -> CaptureTarget {
    match hwnd {
        Some(hwnd) => CaptureTarget::Window(hwnd),
        None if window => CaptureTarget::ForegroundWindow,
        None => CaptureTarget::PrimaryMonitor,
    }
}

fn private_app() -> anyhow::Result<Option<String>> {
    let paths = skynet_core::paths::Paths::discover()?;
    let config =
        skynet_core::config::Config::load(&paths).map_err(|err| UsageError(err.to_string()))?;
    Ok(config
        .perception
        .private_mode
        .then_some(config.perception.private_app))
}

fn permitted_capture(
    target: CaptureTarget,
    private: Option<&str>,
) -> anyhow::Result<CaptureTarget> {
    if private.is_none() {
        return Ok(target);
    }
    let window = match target {
        CaptureTarget::PrimaryMonitor => anyhow::bail!(
            "private mode blocks monitor capture; select the permitted window with --window or --hwnd"
        ),
        CaptureTarget::ForegroundWindow => SnapshotTarget::Foreground,
        CaptureTarget::Window(hwnd) => SnapshotTarget::Window(hwnd),
    };
    match skynet_uia::private_target(window, private) {
        Some(SnapshotTarget::Window(hwnd)) => Ok(CaptureTarget::Window(hwnd)),
        _ => anyhow::bail!("private mode blocks this window"),
    }
}

fn capture(
    out: Option<PathBuf>,
    window: bool,
    hwnd: Option<isize>,
    no_wait: bool,
) -> anyhow::Result<()> {
    if !no_wait {
        countdown(3);
    }
    let private = private_app()?;
    let target = permitted_capture(capture_target(window, hwnd), private.as_deref())?;
    let started = Instant::now();
    let captured = capture_once(target, CaptureOptions::default(), Duration::from_secs(5))?;
    anyhow::ensure!(
        permitted_capture(target, private.as_deref())? == target,
        "capture target changed"
    );
    let first_frame_ms = started.elapsed().as_secs_f64() * 1000.0;
    let frame = &captured.frame;
    let stats = captured.stats;
    if let Some(path) = &out {
        std::fs::write(path, &frame.jpeg)?;
        println!(
            "ok: wrote {} ({}x{} from {}x{}, {} bytes, jpeg quality {})",
            path.display(),
            frame.width,
            frame.height,
            stats.source_width,
            stats.source_height,
            frame.jpeg.len(),
            CaptureOptions::default().jpeg_quality
        );
    } else {
        println!(
            "ok: captured {}x{} from {}x{} ({} bytes, not saved)",
            frame.width,
            frame.height,
            stats.source_width,
            stats.source_height,
            frame.jpeg.len()
        );
    }
    println!(
        "timing: grab {:.2} ms, prepare {:.2} ms, encode {:.2} ms, total {:.2} ms (session startup + first frame {:.1} ms)",
        stats.grab_ms, stats.prepare_ms, stats.encode_ms, stats.total_ms, first_frame_ms
    );
    Ok(())
}

fn guard_test() -> anyhow::Result<()> {
    let guard = Guard::start(PointerTolerance::Normal);
    let status = guard.status().clone();
    if !status.is_healthy() {
        return Err(EnvironmentError(format!("guard hooks failed to install: {status}")).into());
    }
    let mut events = guard.subscribe();
    println!("guard {status}; Esc twice within 1 s triggers KILL (Ctrl+C to stop)");
    loop {
        match events.blocking_recv() {
            Ok(event) => println!("{event}"),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                eprintln!("warning: {skipped} guard events were dropped");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

fn input_action(command: InputCommand) -> anyhow::Result<Action> {
    Ok(match command {
        InputCommand::Type { text } => Action::Type {
            text: unescape(&text),
        },
        InputCommand::Keys { chord } => Action::Keys {
            chord: parse_chord(&chord)?,
        },
        InputCommand::Click { x, y } => Action::Click {
            at: Point::new(x, y),
            button: MouseButton::Left,
            count: 1,
        },
    })
}

#[test]
fn input_maps_to_single_drive_actions() {
    assert_eq!(
        input_action(InputCommand::Type {
            text: r"abc\nkeys enter".into()
        })
        .unwrap(),
        Action::Type {
            text: "abc\nkeys enter".into()
        }
    );
    assert!(
        input_action(InputCommand::Keys {
            chord: "a b".into()
        })
        .is_err()
    );
    assert_eq!(
        input_action(InputCommand::Click { x: -124, y: 45 }).unwrap(),
        Action::Click {
            at: Point::new(-124, 45),
            button: MouseButton::Left,
            count: 1
        }
    );
}
/// Parses a chord with the Action IR grammar (`keys <chord>`), so the CLI accepts exactly
/// what models may send (including `ctrl++`).
fn parse_chord(text: &str) -> anyhow::Result<Vec<Key>> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Err(UsageError(format!("invalid key chord `{text}`")).into());
    }
    match skynet_ir::parse_line(1, &format!("keys {text}")) {
        Ok(Some(Action::Keys { chord })) => Ok(chord),
        Ok(_) => Err(UsageError(format!("invalid key chord `{text}`")).into()),
        Err(err) => Err(UsageError(err.reason).into()),
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn uia_dump(hwnd: Option<isize>, json: bool) -> anyhow::Result<()> {
    countdown(3);
    let uia = Uia::spawn()?;
    let target = hwnd.map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
    let started = Instant::now();
    let private = private_app()?;
    let target = skynet_uia::private_target(target, private.as_deref())
        .ok_or_else(|| anyhow::anyhow!("private mode blocks this window"))?;
    let tree = uia.snapshot(target, &SnapshotOptions::default())?;
    let (tree, note) = skynet_runtime::private_filter(tree, private.as_deref());
    if let Some(note) = note {
        anyhow::bail!("refused: {note}");
    }
    let elapsed = started.elapsed();
    eprintln!(
        "snapshot: {:.1} ms ({} nodes)",
        elapsed.as_secs_f64() * 1000.0,
        tree.nodes.len()
    );
    if json {
        println!("{}", serde_json::to_string_pretty(&tree)?);
    } else {
        let opts = RenderOptions::new(ObsId(1), Mode::Background);
        println!("{}", render_observation(&tree, &opts));
    }
    Ok(())
}

fn countdown(seconds: u64) {
    for remaining in (1..=seconds).rev() {
        eprintln!("starting in {remaining}s...");
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn parse_hwnd(text: &str) -> Result<isize, String> {
    let parsed = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        text.parse::<u64>()
    };
    let value = parsed.map_err(|_| format!("invalid window handle `{text}`"))?;
    isize::try_from(value).map_err(|_| format!("window handle `{text}` is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decimal_and_hex_window_handles() {
        assert_eq!(parse_hwnd("1234"), Ok(1234));
        assert_eq!(parse_hwnd("0x4D2"), Ok(1234));
        assert_eq!(parse_hwnd("0Xff"), Ok(255));
    }

    #[test]
    fn rejects_invalid_window_handles() {
        assert!(parse_hwnd("").is_err());
        assert!(parse_hwnd("0x").is_err());
        assert!(parse_hwnd("12zz").is_err());
        assert!(parse_hwnd("-1").is_err());
    }

    #[test]
    fn parses_chords_into_keys() {
        assert_eq!(
            parse_chord("ctrl+shift+t").unwrap(),
            vec![Key::Ctrl, Key::Shift, Key::Char('t')]
        );
        assert_eq!(parse_chord("enter").unwrap(), vec![Key::Enter]);
        assert_eq!(parse_chord("+").unwrap(), vec![Key::Char('+')]);
        assert!(parse_chord("").is_err());
        assert!(parse_chord("ctrl+").is_err());
        assert!(parse_chord("ctrl+notakey").is_err());
        assert_eq!(
            parse_chord("ctrl++").unwrap(),
            vec![Key::Ctrl, Key::Char('+')]
        );
        assert!(parse_chord("ctrl # x").is_err());
    }

    #[test]
    fn unescapes_newline_tab_and_backslash() {
        assert_eq!(unescape(r"a\nb\tc\\d"), "a\nb\tc\\d");
        assert_eq!(unescape(r"\x"), r"\x");
        assert_eq!(unescape("düz"), "düz");
    }

    #[test]
    fn private_capture_refuses_monitors_and_empty_allowlists() {
        assert!(permitted_capture(CaptureTarget::PrimaryMonitor, Some("notepad.exe")).is_err());
        for target in [CaptureTarget::Window(123), CaptureTarget::ForegroundWindow] {
            assert!(permitted_capture(target, Some(" ")).is_err());
            assert_eq!(permitted_capture(target, None).unwrap(), target);
        }
    }

    #[test]
    fn capture_target_prefers_hwnd_then_window_then_monitor() {
        assert_eq!(capture_target(false, None), CaptureTarget::PrimaryMonitor);
        assert_eq!(capture_target(true, None), CaptureTarget::ForegroundWindow);
        assert_eq!(capture_target(false, Some(42)), CaptureTarget::Window(42));
        assert_eq!(capture_target(true, Some(42)), CaptureTarget::Window(42));
    }
}
