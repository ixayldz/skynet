//! Configuration (`docs/10-CONFIG.md` §2): defaults, TOML + env loading and validation.
//!
//! Every key has a default, so a missing file loads the defaults. The file is
//! `skynet.toml` in [`Paths::config_dir`](crate::paths::Paths::config_dir); any
//! key can be overridden by an env var `SKYNET_<SECTION>_<KEY>` (top-level keys
//! use `SKYNET_<KEY>`). All validation errors are collected and reported together.

mod load;

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::mode::Mode;
use crate::paths::Paths;

/// Language for UI text, STT hints and replies (`language = "auto" | "tr" | "en"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Detect from the user's speech.
    #[default]
    Auto,
    /// Turkish.
    Tr,
    /// English.
    En,
}

impl Language {
    /// Names accepted in config files and env vars.
    pub const CHOICES: &'static [&'static str] = &["auto", "tr", "en"];

    /// The lowercase config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tr => "tr",
            Self::En => "en",
        }
    }
}

impl FromStr for Language {
    type Err = crate::CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "tr" => Ok(Self::Tr),
            "en" => Ok(Self::En),
            _ => Err(crate::CoreError::Other(format!(
                "invalid language `{s}` (expected auto, tr or en)"
            ))),
        }
    }
}

/// When frames (images) are attached to observations (`image_policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImagePolicy {
    /// Attach an image when the text tree is not enough.
    #[default]
    Auto,
    /// Always attach an image.
    Always,
    /// Never attach an image.
    Never,
}

impl ImagePolicy {
    /// Names accepted in config files and env vars.
    pub const CHOICES: &'static [&'static str] = &["auto", "always", "never"];
}

/// Pointer tolerance used when resolving clicks (`pointer_tolerance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerTolerance {
    /// Normal: 8 px.
    #[default]
    Normal,
    /// Assistive: 40 px.
    Assistive,
}

impl PointerTolerance {
    /// Names accepted in config files and env vars.
    pub const CHOICES: &'static [&'static str] = &["normal", "assistive"];
}

/// One capability value in `[models.overrides."<glob>"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OverrideValue {
    /// Boolean capability (e.g. `vision = true`).
    Bool(bool),
    /// Integer capability (e.g. `image_max_edge = 1280`).
    Int(i64),
    /// Floating-point capability.
    Float(f64),
    /// String capability (e.g. `tool_mode = "line_grammar"`, `vision = "probe"`).
    String(String),
}

/// `[models]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    /// Provider string of the planner model.
    pub planner: String,
    /// `heuristic`, a provider string, or `local:<onnx model>`.
    pub decider: String,
    /// STT provider string or `local:<model>`.
    pub stt: String,
    /// `windows` or a provider string.
    pub tts: String,
    /// Planner used on Auth/Overloaded errors; empty = none.
    pub fallback_planner: String,
    /// Capability overrides keyed by provider-string glob.
    pub overrides: BTreeMap<String, BTreeMap<String, OverrideValue>>,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            planner: "anthropic:claude-sonnet-5-5".to_owned(),
            decider: "heuristic".to_owned(),
            stt: "openai-compatible:whisper-1@https://api.openai.com/v1".to_owned(),
            tts: "windows".to_owned(),
            fallback_planner: String::new(),
            overrides: BTreeMap::new(),
        }
    }
}

/// `[perception]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerceptionConfig {
    /// Redact the target app's contents from observations (process name in `private_app`).
    pub private_mode: bool,
    /// Process name excluded while `private_mode` is on, e.g. `OUTLOOK.EXE`.
    pub private_app: String,
    /// Maximum number of elements in a snapshot tree.
    pub max_elements: u32,
    /// Maximum snapshot depth.
    pub max_depth: u32,
    /// When frames are attached to observations.
    pub image_policy: ImagePolicy,
    /// Longest edge of an attached image in pixels.
    pub image_max_edge: u32,
    /// JPEG encoder quality (1-100).
    pub jpeg_quality: u8,
}

impl Default for PerceptionConfig {
    fn default() -> Self {
        Self {
            private_mode: false,
            private_app: String::new(),
            max_elements: 400,
            max_depth: 12,
            image_policy: ImagePolicy::Auto,
            image_max_edge: 1280,
            jpeg_quality: 75,
        }
    }
}

/// `[brain]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrainConfig {
    /// Maximum planner turns per task.
    pub max_turns: u32,
    /// Maximum executed actions per task.
    pub max_actions: u32,
    /// Timeout for a single planner turn, in seconds.
    pub turn_timeout_s: u64,
    /// Timeout for a whole task, in seconds.
    pub task_timeout_s: u64,
    /// Start capturing/observing while the user is still speaking.
    pub speculative_start: bool,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            max_turns: 15,
            max_actions: 120,
            turn_timeout_s: 120,
            task_timeout_s: 600,
            speculative_start: true,
        }
    }
}

/// `[settle]` section: settle detector timing (`docs/07-BRAIN.md` §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettleConfig {
    /// Minimum wait after an action before the UI may count as settled.
    pub min_ms: u64,
    /// Quiet period with no UI changes that counts as settled.
    pub quiet_ms: u64,
    /// Upper bound; after this the UI counts as settled regardless.
    pub max_ms: u64,
}

impl Default for SettleConfig {
    fn default() -> Self {
        Self {
            min_ms: 30,
            quiet_ms: 120,
            max_ms: 3000,
        }
    }
}

/// `[safety]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    /// Ask for confirmation on risky actions.
    pub confirmations: bool,
    /// Confirmation countdown, in seconds.
    pub confirm_timeout_s: u64,
    /// Risk score threshold in `0.0..=1.0`.
    pub risk_threshold: f64,
    /// Pointer tolerance for click resolution.
    pub pointer_tolerance: PointerTolerance,
    /// Allow starting in Drive mode.
    pub allow_drive_mode: bool,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            confirmations: true,
            confirm_timeout_s: 10,
            risk_threshold: 0.7,
            pointer_tolerance: PointerTolerance::Normal,
            allow_drive_mode: false,
        }
    }
}

/// `[hotkeys]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysConfig {
    /// Push-to-talk chord, e.g. `ctrl+space`.
    pub push_to_talk: String,
    /// Fixed kill chord `esc esc`; shown for documentation and not changeable.
    pub kill: String,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            push_to_talk: "ctrl+space".to_owned(),
            kill: "esc esc".to_owned(),
        }
    }
}

/// `[audio]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Input device name or `default`.
    pub input_device: String,
    /// Speak replies with TTS.
    pub tts_enabled: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            input_device: "default".to_owned(),
            tts_enabled: true,
        }
    }
}

/// `[mcp]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    /// Enable the HTTP MCP endpoint.
    pub http_enabled: bool,
    /// Listen address `host:port` (the token comes from Credential Manager `Skynet/mcp`).
    pub http_addr: String,
    /// MCP servers whose tools the planner may use (`[mcp.servers.<name>]`, T5.7).
    pub servers: BTreeMap<String, McpServerConfig>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            http_enabled: false,
            http_addr: "127.0.0.1:8766".to_owned(),
            servers: BTreeMap::new(),
        }
    }
}

/// One `[mcp.servers.<name>]` entry: a stdio MCP server Skynet starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    /// Program to start (an `.exe`; for `.cmd` scripts use `cmd` with `/c`).
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Tools that run without a confirmation (`*` for all); every other tool asks first.
    pub allow: Vec<String>,
}

/// `[logging]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// `trace`, `debug`, `info`, `warn`, `error` or `off`.
    pub level: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
        }
    }
}

/// The full `skynet.toml` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Reply/UI language: `auto`, `tr` or `en`.
    pub language: Language,
    /// App default execution mode (the CLI default is always dry-run).
    pub mode: Mode,
    /// Model provider strings and capability overrides.
    pub models: ModelsConfig,
    /// Snapshot and frame limits.
    pub perception: PerceptionConfig,
    /// Planner loop limits.
    pub brain: BrainConfig,
    /// Settle detector timings.
    pub settle: SettleConfig,
    /// Confirmation and risk settings.
    pub safety: SafetyConfig,
    /// Keyboard chords.
    pub hotkeys: HotkeysConfig,
    /// Audio device and TTS settings.
    pub audio: AudioConfig,
    /// MCP server settings.
    pub mcp: McpConfig,
    /// Log level and rotation.
    pub logging: LoggingConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: Language::Auto,
            mode: Mode::Background,
            models: ModelsConfig::default(),
            perception: PerceptionConfig::default(),
            brain: BrainConfig::default(),
            settle: SettleConfig::default(),
            safety: SafetyConfig::default(),
            hotkeys: HotkeysConfig::default(),
            audio: AudioConfig::default(),
            mcp: McpConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

/// Errors returned when loading configuration.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// The config file exists but could not be read.
    #[error("cannot read config file `{path}`: {message}")]
    Read {
        /// File path that failed to read.
        path: String,
        /// Underlying I/O error text.
        message: String,
    },
    /// The config file is not valid TOML.
    #[error("cannot parse config file `{path}`: {message}")]
    Parse {
        /// File path (or `<config>` for in-memory input).
        path: String,
        /// Parser error text.
        message: String,
    },
    /// One or more keys have invalid values, types or names.
    #[error("invalid configuration:\n{}", format_errors(.errors))]
    Invalid {
        /// Every problem found, one plain-language line each.
        errors: Vec<String>,
    },
}

fn format_errors(errors: &[String]) -> String {
    let mut out = String::new();
    for error in errors {
        out.push_str("  - ");
        out.push_str(error);
        out.push('\n');
    }
    out.pop();
    out
}

impl Config {
    /// Loads `skynet.toml` from `paths.config_dir()` with process env overrides.
    ///
    /// A missing file yields the defaults.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the file cannot be read/parsed or any value is invalid.
    pub fn load(paths: &Paths) -> Result<Self, ConfigError> {
        Self::load_file(&paths.config_file())
    }

    /// Loads the config file at `path` (missing = defaults) with process env overrides.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the file cannot be read/parsed or any value is invalid.
    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        let env = process_skynet_env();
        Self::load_with_env(path, &env)
    }

    /// Deterministic loader: `path` (missing = defaults) overlaid with `env`.
    ///
    /// The previous prefix is accepted only for keys without a `SKYNET_` override.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the file cannot be read/parsed or any value is invalid.
    pub fn load_with_env(path: &Path, env: &BTreeMap<String, String>) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(ConfigError::Read {
                    path: path.display().to_string(),
                    message: err.to_string(),
                });
            }
        };
        load::load_text(text.as_deref(), &path.display().to_string(), env)
    }

    /// Loads from in-memory TOML text plus an env map (no filesystem access).
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the TOML cannot be parsed or any value is invalid.
    pub fn from_toml(toml_text: &str, env: &BTreeMap<String, String>) -> Result<Self, ConfigError> {
        load::load_text(Some(toml_text), "<config>", env)
    }
}

fn process_skynet_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            if !key.starts_with("SKYNET_") && !key.starts_with("JARVIS_") {
                return None;
            }
            Some((key, value.to_string_lossy().into_owned()))
        })
        .collect()
}
