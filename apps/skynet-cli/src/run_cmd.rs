//! `skynet run`, `skynet keys` and `skynet replay` (`docs/10-CONFIG.md` §3–4,
//! `docs/11-TESTING-EVAL.md` §4).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use skynet_brain::{
    Decider, DeciderRisk, HeuristicDecider, ModelDecider, Reflex, ReflexGrammar, TaskOutcome,
};
use skynet_core::config::Config;
use skynet_core::ir::{Point, Rect};
use skynet_core::mode::Mode;
use skynet_core::model::ModelAdapter;
use skynet_core::paths::Paths;
use skynet_core::secrets::{KeyringStore, SecretStore};
use skynet_core::traits::{Overlay, OverlayCmd};
use skynet_guard::Guard;
use skynet_models::{Catalog, ProviderString, Registry, create_adapter, key_env_for};
use skynet_runtime::{
    KillCheck, Planner, PlannerConfig, WindowsActuator, WindowsOverlay, WindowsPerceiver,
};
use skynet_safety::{AuditLog, Policy, SafetyGate};
use skynet_uia::Uia;
use tokio_util::sync::CancellationToken;

use crate::confirm::{ConfirmHub, HubConfirmer};
use crate::runs::{RunRecord, RunWriter, new_session_name};
use crate::terminal::{Terminal, TerminalOverlay, TerminalResponder};
use crate::{EnvironmentError, TaskStopped, UsageError, countdown};

/// How long the target highlight shows before each action (`docs/09-UI.md` §1).
const TARGET_LEAD: Duration = Duration::from_millis(200);

/// Options of `skynet run`.
pub struct RunArgs<'a> {
    pub task: &'a str,
    pub mode: Mode,
    pub planner: Option<&'a str>,
    pub yes: bool,
    pub no_wait: bool,
    pub hwnd: Option<isize>,
    pub decider: Option<&'a str>,
    pub no_overlay: bool,
    pub no_reflex: bool,
    pub no_recipe: bool,
    pub expect_file: Option<&'a Path>,
    pub no_model: bool,
    /// Language of the panel, instead of the saved setting.
    pub language: Option<skynet_core::config::Language>,
}

#[derive(Debug)]
pub(crate) struct NoLocalCommand;
impl std::fmt::Display for NoLocalCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no matching local command or saved routine")
    }
}
impl std::error::Error for NoLocalCommand {}

fn build_adapter(
    provider: &ProviderString,
    catalog: &Catalog,
    registry: &Registry,
    key: Option<String>,
) -> anyhow::Result<Arc<dyn ModelAdapter>> {
    create_adapter(provider, catalog, registry, key).map_err(|err| {
        let hint = match &err {
            skynet_core::model::ModelError::Auth => {
                format!("; store a key with `skynet keys set {}`", provider.vendor)
            }
            _ => String::new(),
        };
        UsageError(format!("cannot use `{provider}`: {err}{hint}")).into()
    })
}

pub(crate) fn catalog(paths: &Paths) -> anyhow::Result<Catalog> {
    Catalog::load(&paths.config_dir().join("vendors.toml"))
        .map_err(|e| UsageError(e.to_string()).into())
}

/// The key for `vendor`: its environment variable first, then the Credential Manager.
pub(crate) fn resolve_key(
    catalog: &Catalog,
    vendor: &str,
    store: &dyn SecretStore,
) -> anyhow::Result<Option<String>> {
    if let Some(var) = key_env_for(catalog, vendor)
        && let Some(value) = std::env::var_os(&var).and_then(|v| v.into_string().ok())
        && !value.is_empty()
    {
        return Ok(Some(value));
    }
    Ok(store
        .get(vendor)
        .map_err(|e| EnvironmentError(e.to_string()))?)
}

/// Paths, config and the models a task needs (`skynet run`, `skynet eval`).
pub(crate) struct Prepared {
    pub paths: Paths,
    pub config: Config,
    pub provider: ProviderString,
    pub adapter: Arc<dyn ModelAdapter>,
    pub decider: Option<Arc<dyn Decider>>,
    pub model_notes: Option<String>,
}

/// Loads optional model notes from `prompts/models/<vendor>.md` under the config dir.
///
/// The vendor name is lowercased by [`ProviderString`] and may come from a custom config
/// value, so only `[A-Za-z0-9_-]` names are looked up (no path separators or `..`).
pub(crate) fn load_model_notes(paths: &Paths, vendor: &str) -> Option<String> {
    if vendor.is_empty()
        || !vendor
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let path = paths
        .config_dir()
        .join("prompts")
        .join("models")
        .join(format!("{vendor}.md"));
    match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => Some(text),
        Ok(_) => None,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            eprintln!(
                "warning: could not read model notes {}: {err}",
                path.display()
            );
            None
        }
    }
}

/// Loads config and keys and builds the planner (and optional decider) adapters.
pub(crate) fn prepare(planner: Option<&str>, decider: Option<&str>) -> anyhow::Result<Prepared> {
    prepare_with(planner, decider, false)
}

/// Never construct a provider client, look up credentials or load fallback models here.
pub(crate) fn prepare_model_free() -> anyhow::Result<Prepared> {
    let paths = Paths::discover()?;
    paths.ensure_dirs()?;
    let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
    Ok(Prepared {
        paths,
        config,
        provider: "local:commands".parse()?,
        // Planner owns a required adapter even for its deterministic run_reflex/run_recipe paths.
        adapter: Arc::new(skynet_models::FakeAdapter::from_script(
            "local:commands",
            "fail \"model use is disabled\"",
            Default::default(),
            0,
        )),
        decider: None,
        model_notes: None,
    })
}

/// Like [`prepare`]; with `model_optional` (a reflex command needs no model) a planner
/// that cannot be built is replaced by an inert placeholder instead of failing.
pub(crate) fn prepare_with(
    planner: Option<&str>,
    decider: Option<&str>,
    model_optional: bool,
) -> anyhow::Result<Prepared> {
    let paths = Paths::discover()?;
    paths.ensure_dirs()?;
    let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
    let catalog = catalog(&paths)?;
    let registry = Registry::builtin()
        .with_overrides(&config.models.overrides)
        .map_err(|e| UsageError(e.to_string()))?;
    let provider_text = planner.unwrap_or(&config.models.planner);
    let provider: ProviderString = provider_text
        .parse()
        .map_err(|e: skynet_models::ProviderError| UsageError(e.to_string()))?;
    let key = resolve_key(&catalog, &provider.vendor, &KeyringStore)?;
    let adapter = match build_adapter(&provider, &catalog, &registry, key) {
        Ok(adapter) => adapter,
        Err(_) if model_optional => Arc::new(skynet_models::FakeAdapter::from_script(
            "reflex:none",
            "fail \"no planner model is configured\"",
            skynet_core::model::Capabilities::default(),
            0,
        )) as Arc<dyn ModelAdapter>,
        Err(err) => return Err(err),
    };
    // `[models] fallback_planner`: used when the planner's key is rejected or it is busy.
    let fallback_text = config.models.fallback_planner.trim();
    let adapter = if fallback_text.is_empty() || fallback_text == provider_text.trim() {
        adapter
    } else {
        let built = fallback_text
            .parse::<ProviderString>()
            .map_err(|e| e.to_string())
            .and_then(|fallback| {
                let key = resolve_key(&catalog, &fallback.vendor, &KeyringStore)
                    .map_err(|e| e.to_string())?;
                build_adapter(&fallback, &catalog, &registry, key).map_err(|e| e.to_string())
            });
        match built {
            Ok(fallback) => Arc::new(skynet_models::FallbackAdapter::new(adapter, fallback))
                as Arc<dyn ModelAdapter>,
            Err(err) => {
                eprintln!("warning: the fallback planner `{fallback_text}` is not usable ({err})");
                adapter
            }
        }
    };
    let decider_text = decider.unwrap_or(&config.models.decider).trim();
    let decider: Option<Arc<dyn Decider>> = match decider_text {
        "" | "heuristic" => None,
        text if text.starts_with("local:") => {
            eprintln!("note: local deciders arrive in Phase 4; using the heuristic decider");
            None
        }
        text => {
            let decider_provider: ProviderString = text
                .parse()
                .map_err(|e: skynet_models::ProviderError| UsageError(e.to_string()))?;
            let decider_key = resolve_key(&catalog, &decider_provider.vendor, &KeyringStore)?;
            let decider_adapter =
                build_adapter(&decider_provider, &catalog, &registry, decider_key)?;
            Some(Arc::new(ModelDecider::new(decider_adapter)))
        }
    };

    let model_notes = load_model_notes(&paths, &provider.vendor);
    Ok(Prepared {
        paths,
        config,
        provider,
        adapter,
        decider,
        model_notes,
    })
}

/// Starts the guard for a live mode; refuses when the kill switch cannot be installed
/// (AGENTS.md hard rule). Kill cancels `cancel`; the returned check reports the kill.
pub(crate) fn start_guard(
    config: &Config,
    runtime: &tokio::runtime::Runtime,
    cancel: &CancellationToken,
) -> anyhow::Result<(Guard, KillCheck)> {
    let hotkey: skynet_guard::PttHotkey = config
        .hotkeys
        .push_to_talk
        .parse()
        .map_err(|e: skynet_guard::PttHotkeyError| UsageError(e.to_string()))?;
    let guard = Guard::start_with_hotkey(config.safety.pointer_tolerance, hotkey);
    if !guard.status().is_healthy() {
        return Err(EnvironmentError(format!(
            "live modes need the Esc×2 kill switch, but {}",
            guard.status()
        ))
        .into());
    }
    let kill = guard.kill_switch();
    let mut watch = kill.subscribe();
    let on_kill = cancel.clone();
    runtime.spawn(async move {
        if watch.wait_for(|killed| *killed).await.is_ok() {
            on_kill.cancel();
        }
    });
    Ok((guard, Arc::new(move || kill.is_killed())))
}

/// Counts the user's own input (not Skynet's injected events) from the guard: key presses
/// other than modifiers and Esc, mouse buttons, and moves beyond the pointer tolerance.
/// Drive-mode tasks pause when it changes (FR-52, `docs/02-ARCHITECTURE.md` §6).
pub(crate) fn user_input_counter(
    guard: &Guard,
    runtime: &tokio::runtime::Runtime,
) -> Arc<AtomicU64> {
    let counter = Arc::new(AtomicU64::new(0));
    let mut events = guard.subscribe();
    let count = Arc::clone(&counter);
    runtime.spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if is_user_input(&event) {
                        count.fetch_add(1, Ordering::AcqRel);
                    }
                }
                // Dropped events may have been input: count them, staying on the safe side.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    count.fetch_add(1, Ordering::AcqRel);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    counter
}

/// Whether a guard event is the user taking the keyboard or mouse.
pub(crate) fn is_user_input(event: &skynet_guard::GuardEvent) -> bool {
    use skynet_guard::GuardEvent;
    match event {
        // Shift, Ctrl, Alt (left/right/generic), Win keys and Esc (the kill switch) do not count,
        // so holding the talk key or answering by voice never pauses a task.
        GuardEvent::KeyDown { vk } => {
            !matches!(vk, 0x10 | 0x11 | 0x12 | 0x1B | 0x5B | 0x5C | 0xA0..=0xA5)
        }
        GuardEvent::MouseMove { .. } | GuardEvent::MouseButtonDown { .. } => true,
        _ => false,
    }
}

/// A spoken task: the observation prefetched while the user spoke and the voice clocks.
pub(crate) struct VoiceStart {
    pub steering: skynet_brain::VoiceInterruption,
    pub separate_goal: bool,
    /// This is only the first step of a request the user is still speaking. Nobody is
    /// asked: a step that needs a yes does not run early.
    pub early_run: bool,
    /// The line that ran that way before this task.
    pub already: Option<String>,
    pub speculative: Option<Arc<dyn ModelAdapter>>,
    pub prefetched: Option<skynet_core::obs::Observation>,
    pub clocks: crate::runs::VoiceClocks,
    /// Pointer at push-to-talk release (for "tıkla" / "click").
    pub pointer: Option<Point>,
}

/// The best saved recipe for `task` and its parameter values: template matching first,
/// then the planner model fills the parameters of a near recipe (`docs/07-BRAIN.md` §9).
async fn match_recipe(
    recipes: &[skynet_brain::Recipe],
    task: &str,
    adapter: Option<&dyn ModelAdapter>,
    cancel: &CancellationToken,
) -> Option<(skynet_brain::Recipe, Vec<(String, String)>)> {
    if let Some((recipe, params, _)) = skynet_brain::find_match(recipes, task) {
        return Some((recipe.clone(), params));
    }
    let adapter = adapter?;
    for (recipe, template) in skynet_brain::near_matches(recipes, task) {
        if let Some(params) =
            skynet_brain::extract_params_with_model(adapter, template, &recipe.params, task, cancel)
                .await
        {
            return Some((recipe.clone(), params));
        }
    }
    None
}

/// Everything a task needs that outlives one task (`skynet run`, `skynet listen`).
pub(crate) struct TaskContext {
    pub updates: Option<std::sync::mpsc::Sender<String>>,
    pub paths: Paths,
    pub config: Config,
    pub adapter: Arc<dyn ModelAdapter>,
    pub decider: Option<Arc<dyn Decider>>,
    pub terminal: Arc<Terminal>,
    pub uia: Uia,
    pub killed: KillCheck,
    pub screen: Option<Arc<dyn Overlay>>,
    pub speaker: Option<Arc<dyn skynet_brain::Speaker>>,
    /// Pending confirmations, answered by the pill, the terminal or voice.
    pub confirm: Arc<ConfirmHub>,
    /// Whether spoken yes/no answers are heard (`skynet listen`).
    pub voice_answers: crate::confirm::VoiceAnswers,
    /// Match saved recipes before asking the planner (`--no-recipe` turns it off).
    pub use_recipes: bool,
    pub no_model: bool,
    /// Answer the planner's `ask` lines from the terminal; when off (`skynet mcp`) a question
    /// ends the task with `needs_user` so the caller can ask.
    pub terminal_answers: bool,
    /// Tools of the configured MCP servers (`[mcp.servers]`), if any are up.
    pub tools: Option<Arc<dyn skynet_brain::ToolBridge>>,
    /// MCP tools that need no confirmation (`server.tool`).
    pub mcp_allow: Vec<String>,
    /// User input events seen by the guard; Drive-mode tasks pause on a change (FR-52).
    pub user_input: Option<Arc<AtomicU64>>,
    /// Optional planner notes for the vendor (`prompts/models/<vendor>.md`).
    pub model_notes: Option<String>,
    /// Lets the next spoken sentence answer the planner's questions (voice sessions).
    pub ask: Option<Arc<crate::asking::AskHub>>,
    /// Gate and picture shared by all direct action lines (`skynet mcp`, `skynet live`).
    pub direct: crate::line_exec::DirectSession,
    /// Requests of one person that may refer to the one before (`memory.rs`).
    pub conversation: bool,
}

impl TaskContext {
    /// Starts the screen overlay unless `no_overlay` (falls back to terminal-only output);
    /// pill clicks answer `confirm`.
    pub(crate) fn screen_overlay(
        no_overlay: bool,
        confirm: &Arc<ConfirmHub>,
        language: skynet_core::config::Language,
    ) -> Option<Arc<dyn Overlay>> {
        if no_overlay {
            return None;
        }
        match WindowsOverlay::start(crate::desktop::is_turkish(language)) {
            Ok(overlay) => {
                let hub = Arc::clone(confirm);
                overlay.on_confirm(move |choice| {
                    hub.answer(choice == skynet_runtime::ConfirmChoice::Now);
                });
                Some(overlay as Arc<dyn Overlay>)
            }
            Err(err) => {
                eprintln!("warning: no screen overlay ({err}); highlights are off");
                None
            }
        }
    }

    /// The TTS speaker for `say` lines, or `None` when speech output is off or fails.
    /// `stop` (the kill-switch token) silences it as well.
    pub(crate) fn speaker(
        config: &Config,
        runtime: &tokio::runtime::Runtime,
        stop: &CancellationToken,
    ) -> Option<Arc<dyn skynet_brain::Speaker>> {
        match crate::say_cmd::build_tts(config) {
            Ok(Some(tts)) => Some(Arc::new(crate::say_cmd::TtsSpeaker::new(
                tts,
                config.language,
                runtime.handle().clone(),
                stop.clone(),
            ))),
            Ok(None) => None,
            Err(err) => {
                eprintln!("warning: speech output is off ({err})");
                None
            }
        }
    }

    /// The saved recipe for `task`, if one matches and the user agrees (asked until it has
    /// run successfully [`skynet_brain::TRUSTED_AFTER`] times) through the pill, the
    /// terminal and, in `listen`, a spoken yes/no.
    async fn pick_recipe(
        &self,
        task: &str,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Option<(skynet_brain::Recipe, Vec<(String, String)>)>> {
        let recipes = crate::recipes_cmd::load_all(&self.paths.recipes_dir());
        let adapter = (!self.no_model).then_some(self.adapter.as_ref());
        let Some((recipe, params)) = match_recipe(&recipes, task, adapter, cancel).await else {
            return Ok(None);
        };
        if recipe.success_count < skynet_brain::TRUSTED_AFTER {
            let example = recipe
                .utterance_examples
                .first()
                .map_or(recipe.id.as_str(), String::as_str);
            let question = format!("Run the saved routine `{example}` (no model call)?");
            let how = self.voice_answers.hint();
            let timeout = Duration::from_secs(15);
            let overlay = self.overlay();
            let pointer = crate::desktop::cursor_pos().unwrap_or(Point::new(0, 0));
            let rect = Rect::new(pointer.x, pointer.y, 1, 1);
            overlay.show(OverlayCmd::Confirm {
                rect,
                text: if crate::desktop::is_turkish(self.config.language) {
                    "Kayıtlı rutin çalıştırılsın mı?"
                } else {
                    "Run the saved routine?"
                }
                .to_owned(),
                seconds: u32::try_from(timeout.as_secs()).unwrap_or(u32::MAX),
            });
            let approved = crate::confirm::ask_with_hub(
                &self.confirm,
                &self.terminal,
                self.speaker.as_ref(),
                crate::desktop::text_language(self.config.language),
                self.voice_answers,
                Some(timeout),
                Some(cancel),
                &format!("{question} ({how})"),
            )
            .await;
            overlay.show(OverlayCmd::Confirm {
                rect,
                text: String::new(),
                seconds: 0,
            });
            if !approved {
                return Err(TaskStopped.into());
            }
        }
        Ok(Some((recipe, params)))
    }

    /// Terminal toasts plus the screen overlay.
    pub(crate) fn overlay(&self) -> Arc<dyn Overlay> {
        Arc::new(TerminalOverlay::new(self.screen.clone()))
    }

    /// Runs one planner task with a fresh gate, perceiver, recorder and run log.
    pub(crate) async fn run_task(
        &self,
        task: &str,
        mode: Mode,
        hwnd: Option<isize>,
        cancel: CancellationToken,
        voice: Option<VoiceStart>,
        reflex: Option<(Reflex, Option<Point>)>,
    ) -> anyhow::Result<TaskOutcome> {
        let planned = reflex.is_none() && !self.no_model;
        let separate_goal = voice.as_ref().is_some_and(|v| v.separate_goal);
        let steering = voice.as_ref().map(|v| v.steering.clone());
        let early_run = voice.as_ref().is_some_and(|v| v.early_run);
        let already = voice.as_ref().and_then(|v| v.already.clone());
        let whole = already.is_none();
        let previous = (self.conversation && planned && !separate_goal)
            .then(crate::memory::recall)
            .flatten();
        // A speculative answer was asked for without the previous task.
        let adapter = voice
            .as_ref()
            .filter(|_| previous.is_none())
            .and_then(|v| v.speculative.clone())
            .unwrap_or_else(|| Arc::clone(&self.adapter));
        let (prefetched, clocks) = match voice {
            Some(voice) => (voice.prefetched, voice.clocks),
            None => (None, crate::runs::VoiceClocks::default()),
        };
        let policy = Policy::load_or_create(&self.paths.policy_file())
            .map_err(|e| UsageError(e.to_string()))?;
        let session = new_session_name();
        let mut gate = SafetyGate::new(policy, &self.config.safety)
            .with_audit(AuditLog::new(self.paths.audit_dir()), session.clone())
            .with_mcp_allow(self.mcp_allow.clone());
        if let Some(decider) = &self.decider {
            gate = gate.with_risk(Arc::new(DeciderRisk::new(Arc::clone(decider))));
        }
        let perceiver = Arc::new(WindowsPerceiver::new(
            self.uia.clone(),
            mode,
            &self.config.perception,
        ));
        let actuator = Arc::new(
            WindowsActuator::new(self.uia.clone(), Arc::clone(&self.killed))
                .with_privacy(&self.config.perception),
        );
        let recorder = Arc::new(
            RunWriter::new(&self.paths.run_file(&session), session.clone())?
                .with_voice(clocks)
                .with_progress(self.updates.clone()),
        );
        let confirm_timeout = Duration::from_secs(self.config.safety.confirm_timeout_s);
        let planner_config = PlannerConfig {
            limits: skynet_brain::TaskLimits::from_config(&self.config.brain),
            settle: self.config.settle.clone(),
            confirm_seconds: u32::try_from(self.config.safety.confirm_timeout_s)
                .unwrap_or(u32::MAX),
            image_policy: self.config.perception.image_policy,
            model_notes: self.model_notes.clone(),
            review_done: self.decider.is_none(),
            language: crate::desktop::text_language(self.config.language),
            previous,
            ..PlannerConfig::default()
        };
        // Reflexes skip the highlight lead: they aim at < 15 ms to the OS event (NFR-1).
        let target_lead = if self.screen.is_some() && reflex.is_none() {
            TARGET_LEAD
        } else {
            Duration::ZERO
        };
        let frames = perceiver.subscribe_frames();
        let mut planner = Planner::new(
            perceiver,
            adapter,
            actuator,
            gate,
            Arc::clone(&self.killed),
            planner_config,
        )
        .with_frames(frames)
        .with_already(already)
        .with_settled_reflex(early_run);
        // The planner's own confirmer refuses everything.
        if !early_run {
            planner = planner.with_confirmer(Arc::new(HubConfirmer::new(
                Arc::clone(&self.confirm),
                Arc::clone(&self.terminal),
                self.speaker.clone(),
                crate::desktop::text_language(self.config.language),
                self.voice_answers,
                confirm_timeout,
            )));
        }
        planner = planner
            .with_responder(if let Some(hub) = &self.ask {
                Arc::new(crate::asking::SpokenResponder {
                    hub: Arc::clone(hub),
                    terminal: self.terminal_answers.then(|| Arc::clone(&self.terminal)),
                    overlay: self.overlay(),
                    speaker: self.speaker.clone(),
                    updates: self.updates.clone(),
                    turkish: crate::desktop::is_turkish(self.config.language),
                    hands_free: self.voice_answers == crate::confirm::VoiceAnswers::Named,
                    wait: crate::asking::ANSWER_WAIT,
                }) as Arc<dyn skynet_runtime::UserResponder>
            } else if self.terminal_answers {
                Arc::new(TerminalResponder::new(
                    Arc::clone(&self.terminal),
                    Duration::ZERO,
                )) as Arc<dyn skynet_runtime::UserResponder>
            } else {
                Arc::new(NoAnswers)
            })
            .with_overlay(self.overlay())
            .with_target_lead(target_lead)
            .with_recorder(recorder.clone())
            .with_decider(
                self.decider
                    .clone()
                    .unwrap_or_else(|| Arc::new(HeuristicDecider)),
            )
            .with_target_elevated(Arc::new(skynet_input::window_is_elevated))
            .with_initial_target(hwnd)
            .with_prefetched_observation(prefetched)
            .with_cancel(cancel.clone());
        if let Some(steering) = steering {
            planner = planner.with_interruption(steering);
        }
        if let Some(speaker) = &self.speaker {
            planner = planner.with_speaker(Arc::clone(speaker));
        }
        if let Some(tools) = &self.tools {
            planner = planner.with_tools(Arc::clone(tools));
        }
        if let Some(counter) = &self.user_input {
            planner = planner.with_user_input(Arc::clone(counter));
        }
        let live = matches!(mode, Mode::Background | Mode::Drive);
        if live && reflex.is_none() && !self.config.perception.private_mode {
            planner = planner.with_files(Arc::new(skynet_runtime::FileWatch::start()));
        }
        // A chosen window may be behind others; real input only reaches the one in front.
        if mode == Mode::Drive
            && let Some(hwnd) = hwnd
            && !tokio::task::spawn_blocking(move || skynet_input::bring_to_front(hwnd)).await?
        {
            eprintln!("warning: the target window could not be brought to the front");
        }
        let started_ms = crate::runs::now_ms();
        let is_reflex = reflex.is_some();
        let mut used_recipe = false;
        let outcome = match reflex {
            Some((reflex, pointer)) => planner.run_reflex(task, reflex, mode, pointer).await,
            None => {
                let routine = if self.use_recipes && whole {
                    self.pick_recipe(task, &cancel).await?
                } else {
                    None
                };
                match routine {
                    Some((recipe, params)) => {
                        used_recipe = true;
                        eprintln!(
                            "recipe: running the saved routine `{}` (no model call)",
                            recipe.id
                        );
                        let outcome = planner.run_recipe(task, &recipe, &params, mode).await;
                        let ok = matches!(outcome, TaskOutcome::Done { verified: true, .. });
                        if live {
                            crate::recipes_cmd::count_run(
                                &self.paths.recipes_dir(),
                                &recipe.id,
                                ok,
                            );
                        }
                        match outcome {
                            // The user changed the task: the planner goes on from here and
                            // knows which steps already ran.
                            TaskOutcome::Failed { .. } | TaskOutcome::Done { .. }
                                if planner.has_said() && !self.no_model =>
                            {
                                used_recipe = false;
                                planner.run(task, mode).await
                            }
                            // A live replay may have partially succeeded. Never repeat it automatically.
                            TaskOutcome::Failed { reason } if !live && !self.no_model => {
                                eprintln!("recipe failed ({reason}); asking the planner instead");
                                used_recipe = false;
                                planner.run(task, mode).await
                            }
                            other => other,
                        }
                    }
                    None if self.no_model => TaskOutcome::Failed {
                        reason: "no matching local command or saved routine".into(),
                    },
                    None => planner.run(task, mode).await,
                }
            }
        };
        if self.use_recipes && !self.no_model && !is_reflex && !used_recipe {
            let created = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            if let Some(recipe) = planner.recipe_for(&outcome, &created) {
                match crate::recipes_cmd::save_recorded(&self.paths.recipes_dir(), recipe) {
                    Ok(id) => {
                        eprintln!("recipe: saved as `{id}` (next time it runs without a model)")
                    }
                    Err(err) => eprintln!("warning: could not save the recipe: {err}"),
                }
            }
        }
        for path in planner.saved_files() {
            eprintln!("file on disk: {path}");
            if let Some(updates) = &self.updates {
                let label = if crate::desktop::is_turkish(self.config.language) {
                    "Diskteki dosya:"
                } else {
                    "File on disk:"
                };
                let _ = updates.send(format!("{label} {path}"));
            }
        }
        if let Err(err) = recorder.finish() {
            eprintln!("warning: could not write the run log: {err}");
        }
        if is_reflex && let Some(ms) = first_dispatch_ms(&self.paths.run_file(&session), started_ms)
        {
            eprintln!("reflex: first successful live dispatch {ms} ms after the command");
        }
        eprintln!("run log: {}", self.paths.run_file(&session).display());
        if self.conversation && planned && !cancel.is_cancelled() {
            crate::memory::remember(planner.goal(), mode, &outcome);
        }
        Ok(outcome)
    }
}

/// Nobody answers `ask` lines: the task ends with the question for the caller.
struct NoAnswers;

#[async_trait::async_trait]
impl skynet_runtime::UserResponder for NoAnswers {
    async fn answer(&self, _question: &str) -> Option<String> {
        None
    }
}

/// Only successful live actions count. Dry runs also produce dispatch timestamps.
fn first_dispatch_ms(path: &Path, started_ms: u64) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .filter_map(|line| serde_json::from_str::<RunRecord>(line).ok())
        .filter(|record| {
            matches!(record.mode, Mode::Background | Mode::Drive)
                && record.outcome.as_deref() == Some("ok")
        })
        .filter_map(|record| record.dispatched_at)
        .min()
        .map(|at| at.saturating_sub(started_ms))
}

#[derive(Debug)]
pub(crate) struct Unverified;
impl std::fmt::Display for Unverified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("task outcome not verified, check the result before retrying")
    }
}
impl std::error::Error for Unverified {}

/// Only a verified completion may produce a successful exit code.
pub(crate) fn report_outcome(outcome: TaskOutcome) -> anyhow::Result<()> {
    match outcome {
        TaskOutcome::Done {
            verified: false, ..
        } => Err(Unverified.into()),
        TaskOutcome::Done {
            summary,
            verified: true,
        } => {
            println!("done: {summary}");
            Ok(())
        }
        TaskOutcome::Failed { reason } => anyhow::bail!("failed: {reason}"),
        TaskOutcome::NeedsUser { question } => anyhow::bail!("needs your answer: {question}"),
        TaskOutcome::Stopped => Err(TaskStopped.into()),
    }
}

/// Refuses Drive mode unless `[safety] allow_drive_mode` is on.
pub(crate) fn check_drive_allowed(config: &Config, mode: Mode) -> anyhow::Result<()> {
    if mode == Mode::Drive && !config.safety.allow_drive_mode {
        return Err(UsageError(
            "Drive mode is off; set `[safety] allow_drive_mode = true` in skynet.toml".to_owned(),
        )
        .into());
    }
    Ok(())
}

pub fn run(args: &RunArgs<'_>) -> anyhow::Result<()> {
    run_controlled(args, CancellationToken::new(), None)
}

pub(crate) fn run_panel(
    args: &RunArgs<'_>,
    cancel: CancellationToken,
    updates: std::sync::mpsc::Sender<String>,
) -> anyhow::Result<()> {
    run_controlled(args, cancel, Some(updates))
}

fn run_controlled(
    args: &RunArgs<'_>,
    cancel: CancellationToken,
    updates: Option<std::sync::mpsc::Sender<String>>,
) -> anyhow::Result<()> {
    let panel = updates.is_some();
    let expected = args
        .expect_file
        .map(|path| crate::artifact::Expected::new(path, args.mode))
        .transpose()?;
    if cancel.is_cancelled() {
        return Err(TaskStopped.into());
    }
    // Tier 0: short commands run without a model call (docs/07-BRAIN.md §2).
    ReflexGrammar::warm();
    let reflex = if args.no_reflex {
        None
    } else {
        ReflexGrammar::new().match_text(args.task, std::time::Instant::now())
    };
    if reflex == Some(Reflex::Kill) {
        anyhow::ensure!(expected.is_none(), "stop cannot create an output file");
        println!("nothing is running to stop");
        return Ok(());
    }
    if reflex.is_some() {
        eprintln!("reflex command: no model call");
    }
    let prefs = crate::panel::preferences::Preferences::load();
    let economy = if !args.no_model && prefs.economy && args.planner.is_none() && reflex.is_none() {
        let paths = Paths::discover()?;
        let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
        let model = prefs.economy_model.trim();
        crate::routing::select(
            &catalog(&paths)?,
            &config,
            args.task,
            (!model.is_empty()).then_some(model),
        )
    } else {
        None
    };
    let Prepared {
        paths,
        mut config,
        provider,
        adapter,
        decider,
        model_notes,
    } = if args.no_model {
        prepare_model_free()?
    } else {
        prepare_with(
            args.planner.or(economy.as_deref()),
            args.decider,
            reflex.is_some(),
        )?
    };
    if let Some(language) = args.language {
        config.language = language;
    }
    if args.no_model && reflex.is_none() {
        anyhow::ensure!(
            !args.no_recipe
                && expected.is_none()
                && skynet_brain::find_match(
                    &crate::recipes_cmd::load_all(&paths.recipes_dir()),
                    args.task
                )
                .is_some(),
            NoLocalCommand
        );
    }

    let live = matches!(args.mode, Mode::Background | Mode::Drive);
    check_drive_allowed(&config, args.mode)?;
    let terminal = if panel {
        Terminal::detached()
    } else {
        Terminal::start()?
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    if live && !panel && !args.yes {
        let question = format!(
            "Run `{}` in {} mode with {provider}? It will act on this computer. [y/N]",
            args.task, args.mode
        );
        if !runtime.block_on(terminal.confirm(&question, None)) {
            anyhow::bail!("cancelled before starting");
        }
    }
    let (guard, killed): (Option<Guard>, KillCheck) = if live || panel {
        let (guard, killed) = start_guard(&config, &runtime, &cancel)?;
        (Some(guard), killed)
    } else {
        (None, Arc::new(|| false))
    };
    let stopped = cancel.clone();
    let killed: KillCheck = Arc::new(move || stopped.is_cancelled() || killed());
    if let Some(tx) = &updates {
        let _ = tx.send(if reflex.is_some() {
            "⚡".to_owned()
        } else {
            format!("{} · {}", provider.vendor, provider.model)
        });
    }
    let speaker = if args.no_model {
        None
    } else {
        TaskContext::speaker(&config, &runtime, &cancel)
    };
    let confirm = ConfirmHub::new();
    let (tools, mcp_allow) = if args.no_model || reflex.is_some() {
        (None, Vec::new())
    } else {
        runtime.block_on(crate::mcp_tools::start(&config.mcp))
    };
    let screen = TaskContext::screen_overlay(args.no_overlay, &confirm, config.language);
    anyhow::ensure!(
        !panel || !live || screen.is_some(),
        "confirmation overlay unavailable"
    );
    let context = TaskContext {
        updates: updates.clone(),
        paths,
        config,
        adapter,
        decider,
        terminal,
        uia: Uia::spawn()?,
        killed,
        screen,
        speaker,
        confirm,
        voice_answers: crate::confirm::VoiceAnswers::Off,
        use_recipes: !args.no_recipe && expected.is_none(),
        no_model: args.no_model,
        terminal_answers: !panel,
        tools,
        mcp_allow,
        user_input: guard
            .as_ref()
            .map(|guard| user_input_counter(guard, &runtime)),
        model_notes,
        ask: None,
        direct: Default::default(),
        conversation: true,
    };
    if panel && !args.no_wait {
        // This is an explicit user target-selection period, not a UI settle wait.
        runtime.block_on(async {
            tokio::select! {
                () = cancel.cancelled()=>Err(anyhow::Error::new(TaskStopped)),
                () = tokio::time::sleep(Duration::from_secs(3))=>Ok(()),
            }
        })?;
    } else if !args.no_wait {
        eprintln!("click the window Skynet should work in (or leave the desktop as is)");
        countdown(3);
    }
    if live {
        eprintln!("mode {}: press Esc twice to stop", args.mode);
    }
    if (context.killed)() {
        return Err(TaskStopped.into());
    }
    let hwnd = if panel && args.hwnd.is_none() {
        Some(crate::panel::selected_window()?)
    } else {
        args.hwnd
    };
    if let Some(check) = &expected {
        check.require_absent()?;
    }
    let outcome = runtime.block_on(context.run_task(
        args.task,
        args.mode,
        hwnd,
        cancel,
        None,
        reflex.map(|reflex| (reflex, crate::desktop::cursor_pos())),
    ))?;
    if matches!(&outcome, TaskOutcome::Done { verified: true, .. })
        && let Some(check) = expected
    {
        if (context.killed)() {
            return Err(TaskStopped.into());
        }
        check.verify()?;
        eprintln!("verified new nonempty output file");
    }
    drop(guard);
    if let Some(tx) = &updates {
        let note = match &outcome {
            TaskOutcome::Done {
                summary,
                verified: true,
            } => summary,
            TaskOutcome::NeedsUser { question } => question,
            _ => "",
        };
        if !note.is_empty() {
            let _ = tx.send(skynet_core::redact::redact(note));
        }
    }
    if args.mode == Mode::DryRun
        && let TaskOutcome::Done {
            verified: true,
            summary,
        } = &outcome
    {
        println!("simulated (dry run): {summary}");
        return Ok(());
    }
    report_outcome(outcome)
}

/// `skynet keys set <vendor>`: reads the key without echo and stores it.
pub fn keys_set(vendor: &str) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let catalog = catalog(&paths)?;
    let known =
        catalog.vendor(vendor).is_some() || vendor == "openai-compatible" || vendor == "mcp";
    if !known {
        return Err(UsageError(format!("unknown vendor `{vendor}`; see `skynet models`")).into());
    }
    let key = skynet_runtime::read_password(&format!("API key for {vendor} (hidden): "))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(UsageError("no key entered; nothing was stored".to_owned()).into());
    }
    KeyringStore
        .set(&vendor.to_ascii_lowercase(), key)
        .map_err(|e| EnvironmentError(e.to_string()))?;
    println!("stored the {vendor} key in Windows Credential Manager (Skynet/{vendor})");
    Ok(())
}

/// `skynet keys delete <vendor>`.
pub fn keys_delete(vendor: &str) -> anyhow::Result<()> {
    KeyringStore
        .delete(&vendor.to_ascii_lowercase())
        .map_err(|e| EnvironmentError(e.to_string()))?;
    println!("removed the stored {vendor} key (if there was one)");
    Ok(())
}

/// `skynet keys list`: names and where each key comes from; never the values.
pub fn keys_list() -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let catalog = catalog(&paths)?;
    print!(
        "{}",
        render_key_list(&catalog, &KeyringStore, &|var| {
            std::env::var_os(var).is_some_and(|v| !v.is_empty())
        })
    );
    Ok(())
}

fn render_key_list(
    catalog: &Catalog,
    store: &dyn SecretStore,
    env_set: &dyn Fn(&str) -> bool,
) -> String {
    let mut out = String::new();
    for vendor in catalog.vendors().iter().filter(|v| v.needs_key()) {
        let from_env = env_set(&vendor.key_env);
        let stored = matches!(store.get(&vendor.id), Ok(Some(_)));
        let source = match (from_env, stored) {
            (true, true) => format!("env {} (overrides stored key)", vendor.key_env),
            (true, false) => format!("env {}", vendor.key_env),
            (false, true) => "Credential Manager".to_owned(),
            (false, false) => "missing".to_owned(),
        };
        let _ = writeln!(out, "{:<12} {source}", vendor.id);
    }
    out
}

/// `skynet replay <runs.jsonl>`: per-action latencies of the six clocks.
pub fn replay(path: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| UsageError(format!("cannot read {}: {e}", path.display())))?;
    let mut records = Vec::new();
    let mut usage = Vec::new();
    for (index, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        if line.contains("\"kind\":\"finish\"") {
            continue;
        }
        if line.contains("\"kind\":\"usage\"") {
            let turn: crate::runs::TurnUsage = serde_json::from_str(line)
                .map_err(|e| UsageError(format!("line {}: {e}", index + 1)))?;
            usage.push(turn);
            continue;
        }
        let record: RunRecord = serde_json::from_str(line)
            .map_err(|e| UsageError(format!("line {}: {e}", index + 1)))?;
        records.push(record);
    }
    print!("{}", render_replay(&records));
    print!("{}", render_cache(&usage));
    Ok(())
}

/// Per-turn input/cached tokens and the share served from the prompt cache on turns ≥ 2
/// (T4.5: a cache-friendly prompt shows cached input from the second turn on).
fn render_cache(usage: &[crate::runs::TurnUsage]) -> String {
    if usage.is_empty() {
        return String::new();
    }
    let mut out = String::from("prompt cache:");
    for turn in usage {
        let _ = write!(out, " t{} {}/{}", turn.turn, turn.cached_input, turn.input);
    }
    let later: Vec<&crate::runs::TurnUsage> = usage.iter().filter(|u| u.turn >= 2).collect();
    let input: u64 = later.iter().map(|u| u64::from(u.input)).sum();
    let cached: u64 = later.iter().map(|u| u64::from(u.cached_input)).sum();
    if let Some(share) = (cached * 100).checked_div(input) {
        let _ = write!(out, "; turns ≥ 2: {share}% of input from the cache");
    }
    out.push('\n');
    out
}

fn span(from: Option<u64>, to: Option<u64>) -> Option<u64> {
    Some(to?.saturating_sub(from?))
}

fn cell(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |v| v.to_string())
}

fn render_replay(records: &[RunRecord]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:>4} {:>4}  {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}  {:<10} action",
        "turn",
        "line",
        "obs→req",
        "req→1st",
        "1st→line",
        "line→run",
        "run→idle",
        "total",
        "outcome"
    );
    let mut totals = Vec::new();
    for r in records {
        let total = span(
            r.observed_at,
            r.settled_at.or(r.dispatched_at).or(r.parsed_at),
        );
        if let Some(t) = total {
            totals.push(t);
        }
        let _ = writeln!(
            out,
            "{:>4} {:>4}  {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}  {:<10} {}",
            r.turn,
            r.line,
            cell(span(r.observed_at, r.sent_at)),
            cell(span(r.sent_at, r.first_token_at)),
            cell(span(r.first_token_at, r.parsed_at)),
            cell(span(r.parsed_at, r.dispatched_at)),
            cell(span(r.dispatched_at, r.settled_at)),
            cell(total),
            r.outcome.as_deref().unwrap_or("-"),
            r.action
        );
    }
    if !totals.is_empty() {
        totals.sort_unstable();
        let p50 = totals[(totals.len() - 1) / 2];
        let p95 = totals[((totals.len() - 1) * 95) / 100];
        let _ = writeln!(
            out,
            "{} actions, total ms p50 {p50}, p95 {p95}",
            totals.len()
        );
    }
    if let Some(voice) = voice_summary(records) {
        out.push_str(&voice);
    }
    out
}

/// Voice tasks: speech end → transcript → first action, and whether the observation was
/// ready before the transcript (speculative start, `docs/07-BRAIN.md` §8).
fn voice_summary(records: &[RunRecord]) -> Option<String> {
    let first = records.iter().find(|r| r.speech_end_at.is_some())?;
    let speech_end = first.speech_end_at?;
    let first_action = records
        .iter()
        .filter(|r| r.speech_end_at == Some(speech_end))
        .filter_map(|r| r.dispatched_at)
        .min();
    let transcript = first.final_transcript_at;
    let ready_early = match (first.observed_at, transcript) {
        (Some(observed), Some(transcript)) => {
            if observed <= transcript {
                "yes"
            } else {
                "no"
            }
        }
        _ => "unknown",
    };
    Some(format!(
        "voice: speech end→transcript {} ms, transcript→first action {} ms, speech end→first action {} ms; observation ready before transcript: {ready_early}\n",
        cell(span(Some(speech_end), transcript)),
        cell(span(transcript, first_action)),
        cell(span(Some(speech_end), first_action)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_notes_load_from_the_config_dir_only_for_safe_vendors() {
        let dir = std::env::temp_dir().join(format!(
            "skynet-notes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = Paths::from_env(Some(dir.clone().into_os_string())).unwrap();
        let models = paths.config_dir().join("prompts").join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("deepseek.md"), "Use short lines.\n").unwrap();
        std::fs::write(models.join("empty.md"), "  \n").unwrap();
        assert_eq!(
            load_model_notes(&paths, "deepseek").as_deref(),
            Some("Use short lines.\n")
        );
        assert_eq!(load_model_notes(&paths, "openai"), None);
        assert_eq!(load_model_notes(&paths, "empty"), None);
        assert_eq!(load_model_notes(&paths, "../prompts/models/deepseek"), None);
        assert_eq!(load_model_notes(&paths, "deep/seek"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_real_user_input_pauses_drive_mode() {
        use skynet_guard::GuardEvent;
        for vk in [0x11u16, 0xA2, 0x10, 0x12, 0x5B, 0x1B] {
            assert!(!is_user_input(&GuardEvent::KeyDown { vk }), "{vk:#x}");
        }
        assert!(is_user_input(&GuardEvent::KeyDown { vk: 0x41 }));
        assert!(is_user_input(&GuardEvent::MouseMove { dx: 20, dy: 0 }));
        assert!(!is_user_input(&GuardEvent::PttDown));
        assert!(!is_user_input(&GuardEvent::Kill));
    }
    use skynet_core::secrets::MemoryStore;

    #[test]
    fn key_list_shows_sources_never_values() {
        let store = MemoryStore::new();
        store.set("qwen", "sk-secret-value").unwrap();
        let text = render_key_list(&Catalog::builtin(), &store, &|var| {
            var == "DEEPSEEK_API_KEY"
        });
        assert!(
            text.lines()
                .any(|l| l.starts_with("deepseek") && l.contains("env DEEPSEEK_API_KEY"))
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("qwen") && l.contains("Credential Manager"))
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("anthropic") && l.contains("missing"))
        );
        assert!(!text.contains("ollama"), "local vendors need no key");
        assert!(!text.contains("sk-secret"));
    }

    #[test]
    fn env_key_wins_over_stored_key() {
        let store = MemoryStore::new();
        store.set("deepseek", "stored").unwrap();
        let catalog = Catalog::builtin();
        // Without the env var set in this process the stored key is used.
        if std::env::var_os("DEEPSEEK_API_KEY").is_none() {
            assert_eq!(
                resolve_key(&catalog, "deepseek", &store)
                    .unwrap()
                    .as_deref(),
                Some("stored")
            );
        }
        assert_eq!(resolve_key(&catalog, "ollama", &store).unwrap(), None);
    }

    fn record(turn: u32, clocks: [u64; 6]) -> RunRecord {
        RunRecord {
            session: "s".to_owned(),
            task: "t".to_owned(),
            provider: "fake:x".to_owned(),
            mode: Mode::Background,
            turn,
            line: 1,
            action: "invoke e2".to_owned(),
            observed_at: Some(clocks[0]),
            sent_at: Some(clocks[1]),
            first_token_at: Some(clocks[2]),
            parsed_at: Some(clocks[3]),
            dispatched_at: Some(clocks[4]),
            settled_at: Some(clocks[5]),
            outcome: Some("ok".to_owned()),
            speech_end_at: None,
            final_transcript_at: None,
        }
    }

    #[test]
    fn first_live_dispatch_excludes_simulation_and_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.jsonl");
        let mut row = record(1, [0, 0, 0, 0, 65, 75]);
        for (mode, result, expected) in [
            (Mode::DryRun, "simulated", None),
            (Mode::Guide, "ok", None),
            (Mode::Drive, "refused", None),
            (Mode::Background, "ok", Some(15)),
        ] {
            row.mode = mode;
            row.outcome = Some(result.to_owned());
            std::fs::write(&path, serde_json::to_string(&row).unwrap()).unwrap();
            assert_eq!(first_dispatch_ms(&path, 50), expected);
        }
    }

    #[test]
    fn replay_reports_the_prompt_cache_share_after_the_first_turn() {
        let usage = |turn, input, cached| crate::runs::TurnUsage {
            kind: "usage".to_owned(),
            session: "s".to_owned(),
            turn,
            input,
            output: 20,
            cached_input: cached,
        };
        let text = render_cache(&[
            usage(1, 2000, 0),
            usage(2, 2200, 1800),
            usage(3, 2400, 2000),
        ]);
        assert_eq!(
            text,
            "prompt cache: t1 0/2000 t2 1800/2200 t3 2000/2400; turns ≥ 2: 82% of input from the cache\n"
        );
        assert_eq!(render_cache(&[]), "");
    }

    #[test]
    fn replay_reports_voice_end_to_first_action() {
        let mut first = record(1, [400, 900, 1300, 1350, 1360, 1500]);
        first.speech_end_at = Some(500);
        first.final_transcript_at = Some(1_100);
        let mut second = record(1, [400, 900, 1300, 1600, 1610, 1700]);
        second.line = 2;
        second.speech_end_at = Some(500);
        second.final_transcript_at = Some(1_100);
        let text = render_replay(&[first, second]);
        assert!(
            text.contains("speech end→transcript 600 ms, transcript→first action 260 ms, speech end→first action 860 ms; observation ready before transcript: yes"),
            "{text}"
        );
        assert!(!render_replay(&[record(1, [0; 6])]).contains("voice:"));
    }

    #[test]
    fn replay_table_has_stage_latencies_and_percentiles() {
        let text = render_replay(&[
            record(1, [0, 30, 530, 560, 565, 700]),
            record(2, [1000, 1020, 1400, 1450, 1455, 1600]),
        ]);
        let first = text.lines().nth(1).unwrap();
        for value in ["30", "500", "135", "700", "invoke e2"] {
            assert!(first.contains(value), "{value} in {first}");
        }
        assert!(
            text.contains("2 actions, total ms p50 600, p95 600"),
            "{text}"
        );
    }

    #[test]
    fn unverified_result_never_reports_success() {
        let outcome = TaskOutcome::Done {
            summary: "submitted".into(),
            verified: false,
        };
        assert!(report_outcome(outcome).unwrap_err().is::<Unverified>());
    }

    fn recipe_with_param() -> skynet_brain::Recipe {
        skynet_brain::Recipe {
            id: "app-search".to_owned(),
            utterance_examples: vec!["Search for {param_1}".to_owned()],
            params: vec!["param_1".to_owned()],
            steps: Vec::new(),
            app: "app.exe".to_owned(),
            created: "t".to_owned(),
            success_count: 0,
            fail_count: 0,
        }
    }

    #[tokio::test]
    async fn recipe_match_falls_back_to_the_model_only_for_near_requests() {
        let recipes = [recipe_with_param()];
        let cancel = CancellationToken::new();
        let never = skynet_models::FakeAdapter::from_script(
            "fake:never",
            "!error auth",
            skynet_core::model::Capabilities::default(),
            7,
        );
        let (recipe, params) = match_recipe(&recipes, "Search for kedi", Some(&never), &cancel)
            .await
            .expect("the template matches without a model call");
        assert_eq!(recipe.id, "app-search");
        assert_eq!(params, [("param_1".to_owned(), "kedi".to_owned())]);

        let model = skynet_models::FakeAdapter::from_script(
            "fake:extract",
            "```json\n{\"param_1\": \"köpek\"}\n```",
            skynet_core::model::Capabilities::default(),
            7,
        );
        assert!(
            match_recipe(&recipes, "Search for kedi", None, &cancel)
                .await
                .is_some()
        );
        assert!(
            match_recipe(&recipes, "Please, search for köpek now", None, &cancel)
                .await
                .is_none()
        );
        let (recipe, params) = match_recipe(
            &recipes,
            "Please, search for köpek now",
            Some(&model),
            &cancel,
        )
        .await
        .expect("a near request asks the model for the parameters");
        assert_eq!(recipe.id, "app-search");
        assert_eq!(params, [("param_1".to_owned(), "köpek".to_owned())]);
        assert!(
            match_recipe(&recipes, "hava nasıl", Some(&model), &cancel)
                .await
                .is_none(),
            "unrelated requests do not reach the model"
        );
    }
}
