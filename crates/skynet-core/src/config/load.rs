//! Raw TOML + env value extraction and validation for [`Config`].
//!
//! Every key is read independently so one invalid value does not hide the others:
//! validation collects a plain-language message per problem before returning.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use figment::Figment;
use figment::providers::{Format, Toml};
use serde_json::{Map, Value};

use super::{
    AudioConfig, BrainConfig, Config, ConfigError, HotkeysConfig, ImagePolicy, Language,
    LoggingConfig, McpConfig, McpServerConfig, ModelsConfig, OverrideValue, PerceptionConfig,
    PointerTolerance, SafetyConfig, SettleConfig,
};
use crate::logging::parse_level;

/// Names of the fixed kill chord.
const KILL_CHORD: &str = "esc esc";

const TOP_KEYS: &[&str] = &[
    "language",
    "mode",
    "models",
    "perception",
    "brain",
    "settle",
    "safety",
    "hotkeys",
    "audio",
    "mcp",
    "logging",
];

const MODELS_KEYS: &[&str] = &[
    "planner",
    "decider",
    "stt",
    "tts",
    "fallback_planner",
    "overrides",
];
const PERCEPTION_KEYS: &[&str] = &[
    "private_mode",
    "private_app",
    "max_elements",
    "max_depth",
    "image_policy",
    "image_max_edge",
    "jpeg_quality",
];
const BRAIN_KEYS: &[&str] = &[
    "max_turns",
    "max_actions",
    "turn_timeout_s",
    "task_timeout_s",
    "speculative_start",
];
const SETTLE_KEYS: &[&str] = &["min_ms", "quiet_ms", "max_ms"];
const SAFETY_KEYS: &[&str] = &[
    "confirmations",
    "confirm_timeout_s",
    "risk_threshold",
    "pointer_tolerance",
    "allow_drive_mode",
];
const HOTKEYS_KEYS: &[&str] = &["push_to_talk", "kill"];
const AUDIO_KEYS: &[&str] = &["input_device", "tts_enabled"];
const MCP_KEYS: &[&str] = &["http_enabled", "http_addr", "servers"];
const LOGGING_KEYS: &[&str] = &["level"];

const SECTION_KEYS: &[(&str, &[&str])] = &[
    ("models", MODELS_KEYS),
    ("perception", PERCEPTION_KEYS),
    ("brain", BRAIN_KEYS),
    ("settle", SETTLE_KEYS),
    ("safety", SAFETY_KEYS),
    ("hotkeys", HOTKEYS_KEYS),
    ("audio", AUDIO_KEYS),
    ("mcp", MCP_KEYS),
    ("logging", LOGGING_KEYS),
];

/// Parses `text` (if any) as TOML, overlays `env`, and validates the result.
pub(super) fn load_text(
    text: Option<&str>,
    source: &str,
    env: &BTreeMap<String, String>,
) -> Result<Config, ConfigError> {
    let root = match text {
        None => Map::new(),
        Some(text) => parse_toml(text, source)?,
    };
    let mut ctx = Ctx {
        root: &root,
        env,
        errors: Vec::new(),
    };
    let config = ctx.build();
    if ctx.errors.is_empty() {
        Ok(config)
    } else {
        Err(ConfigError::Invalid { errors: ctx.errors })
    }
}

fn parse_toml(text: &str, source: &str) -> Result<Map<String, Value>, ConfigError> {
    let value: Value = Figment::new()
        .merge(Toml::string(text))
        .extract()
        .map_err(|err| ConfigError::Parse {
            path: source.to_owned(),
            message: one_line(&err.to_string()),
        })?;
    match value {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        other => Err(ConfigError::Parse {
            path: source.to_owned(),
            message: format!(
                "expected a table at the top level, got {}",
                describe(&other)
            ),
        }),
    }
}

fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("invalid TOML");
    line.to_owned()
}

fn env_name(section: Option<&str>, key: &str) -> String {
    match section {
        Some(section) => format!(
            "SKYNET_{}_{}",
            section.to_ascii_uppercase(),
            key.to_ascii_uppercase()
        ),
        None => format!("SKYNET_{}", key.to_ascii_uppercase()),
    }
}

fn key_path(section: Option<&str>, key: &str) -> String {
    match section {
        Some(section) => format!("{section}.{key}"),
        None => key.to_owned(),
    }
}

/// Short human description of a raw JSON value for error messages.
fn describe(value: &Value) -> String {
    match value {
        Value::Null => "nothing".to_owned(),
        Value::Bool(b) => format!("`{b}`"),
        Value::Number(n) => format!("`{n}`"),
        Value::String(s) => {
            let mut short: String = s.chars().take(40).collect();
            if s.chars().count() > 40 {
                short.push('…');
            }
            format!("`{short}`")
        }
        Value::Array(_) => "a list".to_owned(),
        Value::Object(_) => "a table".to_owned(),
    }
}

struct Ctx<'a> {
    root: &'a Map<String, Value>,
    env: &'a BTreeMap<String, String>,
    errors: Vec<String>,
}

impl Ctx<'_> {
    fn override_for(&self, section: Option<&str>, key: &str) -> Option<(&String, &String)> {
        let name = env_name(section, key);
        self.env.get_key_value(&name).or_else(|| {
            self.env
                .get_key_value(&name.replacen("SKYNET_", "JARVIS_", 1))
        })
    }

    fn raw(&self, section: Option<&str>, key: &str) -> Option<Value> {
        if let Some((_, value)) = self.override_for(section, key) {
            return Some(Value::String(value.clone()));
        }
        let value = match section {
            Some(section) => self.root.get(section)?.as_object()?.get(key)?,
            None => self.root.get(key)?,
        };
        Some(value.clone())
    }

    fn origin(&self, section: Option<&str>, key: &str) -> String {
        if let Some((name, _)) = self.override_for(section, key) {
            format!("{} (env {name})", key_path(section, key))
        } else {
            key_path(section, key)
        }
    }

    fn invalid_at(&mut self, section: Option<&str>, key: &str, message: &str) {
        let label = self.origin(section, key);
        self.errors.push(format!("{label}: {message}"));
    }

    fn invalid_raw(&mut self, path: &str, message: &str) {
        self.errors.push(format!("{path}: {message}"));
    }

    fn boolean(&mut self, section: Option<&str>, key: &str, default: bool) -> bool {
        let Some(value) = self.raw(section, key) else {
            return default;
        };
        match &value {
            Value::Bool(b) => *b,
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" => true,
                "false" => false,
                _ => {
                    self.invalid_at(
                        section,
                        key,
                        &format!("expected `true` or `false`, got {}", describe(&value)),
                    );
                    default
                }
            },
            _ => {
                self.invalid_at(
                    section,
                    key,
                    &format!("expected `true` or `false`, got {}", describe(&value)),
                );
                default
            }
        }
    }

    fn string(&mut self, section: Option<&str>, key: &str, default: &str) -> String {
        let Some(value) = self.raw(section, key) else {
            return default.to_owned();
        };
        match value {
            Value::String(s) => s,
            other => {
                self.invalid_at(
                    section,
                    key,
                    &format!("expected a string, got {}", describe(&other)),
                );
                default.to_owned()
            }
        }
    }

    fn choice(
        &mut self,
        section: Option<&str>,
        key: &str,
        default: &str,
        allowed: &[&str],
    ) -> String {
        let Some(value) = self.raw(section, key) else {
            return default.to_owned();
        };
        if let Value::String(s) = &value {
            let lower = s.trim().to_ascii_lowercase();
            if let Some(matched) = allowed.iter().find(|choice| **choice == lower) {
                return (*matched).to_owned();
            }
        }
        self.invalid_at(
            section,
            key,
            &format!(
                "expected one of {} (got {})",
                allowed.join(", "),
                describe(&value)
            ),
        );
        default.to_owned()
    }

    fn uint(&mut self, section: Option<&str>, key: &str, default: u64, min: u64, max: u64) -> u64 {
        let Some(value) = self.raw(section, key) else {
            return default;
        };
        let parsed = match &value {
            Value::Number(number) => number.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        };
        let Some(number) = parsed else {
            self.invalid_at(
                section,
                key,
                &format!("expected an integer, got {}", describe(&value)),
            );
            return default;
        };
        if number < min || number > max {
            let message = if max == u64::MAX {
                format!("must be at least {min}, got {number}")
            } else {
                format!("must be between {min} and {max}, got {number}")
            };
            self.invalid_at(section, key, &message);
            return default;
        }
        number
    }

    fn u32_field(&mut self, section: &str, key: &str, default: u32, min: u32, max: u32) -> u32 {
        let number = self.uint(
            Some(section),
            key,
            u64::from(default),
            u64::from(min),
            u64::from(max),
        );
        u32::try_from(number).unwrap_or(default)
    }

    fn f64_field(&mut self, section: &str, key: &str, default: f64, min: f64, max: f64) -> f64 {
        let Some(value) = self.raw(Some(section), key) else {
            return default;
        };
        let parsed = match &value {
            Value::Number(number) => number.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let Some(number) = parsed else {
            self.invalid_at(
                Some(section),
                key,
                &format!("expected a number, got {}", describe(&value)),
            );
            return default;
        };
        if !(min..=max).contains(&number) {
            self.invalid_at(
                Some(section),
                key,
                &format!("must be between {min} and {max}, got {number}"),
            );
            return default;
        }
        number
    }

    fn non_empty(&mut self, section: Option<&str>, key: &str, default: &str) -> String {
        let raw = self.string(section, key, default);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if default.is_empty() {
                return String::new();
            }
            self.invalid_at(section, key, "must not be empty");
            return default.to_owned();
        }
        trimmed.to_owned()
    }

    fn provider(
        &mut self,
        section: Option<&str>,
        key: &str,
        default: &str,
        allow_empty: bool,
    ) -> String {
        let raw = self.string(section, key, default);
        let trimmed = raw.trim();
        if trimmed.is_empty() && allow_empty {
            return String::new();
        }
        if trimmed.is_empty() {
            self.invalid_at(section, key, "must not be empty");
            return default.to_owned();
        }
        if is_provider_string(trimmed) {
            return trimmed.to_owned();
        }
        self.invalid_at(
            section,
            key,
            &format!("expected a provider string `vendor:model[@base_url]` (got `{trimmed}`)"),
        );
        default.to_owned()
    }

    fn build(&mut self) -> Config {
        self.check_structure();

        let language_raw = self.choice(None, "language", "auto", Language::CHOICES);
        let language = match language_raw.as_str() {
            "tr" => Language::Tr,
            "en" => Language::En,
            _ => Language::Auto,
        };

        let mode_raw = self.choice(
            None,
            "mode",
            "background",
            &["dry-run", "background", "drive", "guide"],
        );
        let mode = match mode_raw.as_str() {
            "dry-run" => crate::Mode::DryRun,
            "drive" => crate::Mode::Drive,
            "guide" => crate::Mode::Guide,
            _ => crate::Mode::Background,
        };

        let models = self.build_models();
        let perception = self.build_perception();
        let brain = self.build_brain();
        let settle = self.build_settle();
        let safety = self.build_safety();
        let hotkeys = self.build_hotkeys();
        let audio = self.build_audio();
        let mcp = self.build_mcp();
        let logging = self.build_logging();

        Config {
            language,
            mode,
            models,
            perception,
            brain,
            settle,
            safety,
            hotkeys,
            audio,
            mcp,
            logging,
        }
    }

    fn check_structure(&mut self) {
        let mut unknown_top = Vec::new();
        for key in self.root.keys() {
            if !TOP_KEYS.contains(&key.as_str()) {
                unknown_top.push(format!("unknown config key `{key}`"));
            }
        }
        for message in unknown_top {
            self.errors.push(message);
        }
        for (section, allowed) in SECTION_KEYS {
            let Some(value) = self.root.get(*section) else {
                continue;
            };
            let Some(table) = value.as_object() else {
                self.errors.push(format!(
                    "{section}: expected a table, got {}",
                    describe(value)
                ));
                continue;
            };
            for key in table.keys() {
                if !allowed.contains(&key.as_str()) {
                    self.errors
                        .push(format!("unknown config key `{section}.{key}`"));
                }
            }
        }
    }

    fn build_models(&mut self) -> ModelsConfig {
        let planner = self.provider(
            Some("models"),
            "planner",
            "anthropic:claude-sonnet-5-5",
            false,
        );

        let decider_raw = self.string(Some("models"), "decider", "heuristic");
        let decider = self.validate_decider(&decider_raw);

        let stt = self.provider(
            Some("models"),
            "stt",
            "openai-compatible:whisper-1@https://api.openai.com/v1",
            false,
        );

        let tts_raw = self.string(Some("models"), "tts", "windows");
        let tts = self.validate_tts(&tts_raw);

        let fallback_planner = self.provider(Some("models"), "fallback_planner", "", true);
        let overrides = self.read_overrides();

        ModelsConfig {
            planner,
            decider,
            stt,
            tts,
            fallback_planner,
            overrides,
        }
    }

    fn validate_decider(&mut self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed == "heuristic" {
            return trimmed.to_owned();
        }
        if let Some(model) = trimmed.strip_prefix("local:") {
            if model.trim().is_empty() {
                self.invalid_at(
                    Some("models"),
                    "decider",
                    "`local:` needs a model name, e.g. `local:decider-q4`",
                );
                return "heuristic".to_owned();
            }
            return trimmed.to_owned();
        }
        if is_provider_string(trimmed) {
            return trimmed.to_owned();
        }
        self.invalid_at(
            Some("models"),
            "decider",
            &format!(
                "expected `heuristic`, `local:<model>` or a provider string `vendor:model[@base_url]` (got `{trimmed}`)"
            ),
        );
        "heuristic".to_owned()
    }

    fn validate_tts(&mut self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed == "windows" || is_provider_string(trimmed) {
            return trimmed.to_owned();
        }
        self.invalid_at(
            Some("models"),
            "tts",
            &format!("expected `windows` or a provider string `vendor:model[@base_url]` (got `{trimmed}`)"),
        );
        "windows".to_owned()
    }

    fn read_overrides(&mut self) -> BTreeMap<String, BTreeMap<String, OverrideValue>> {
        let Some(value) = self
            .root
            .get("models")
            .and_then(Value::as_object)
            .and_then(|models| models.get("overrides"))
        else {
            return BTreeMap::new();
        };
        let Some(table) = value.as_object() else {
            self.invalid_raw(
                "models.overrides",
                &format!(
                    "expected a table of capability tables, got {}",
                    describe(value)
                ),
            );
            return BTreeMap::new();
        };
        let mut result = BTreeMap::new();
        for (glob, caps) in table {
            let Some(cap_table) = caps.as_object() else {
                self.invalid_raw(
                    &format!("models.overrides.{glob}"),
                    &format!("expected a table, got {}", describe(caps)),
                );
                continue;
            };
            let mut parsed = BTreeMap::new();
            for (cap, raw) in cap_table {
                match override_value(raw) {
                    Some(v) => {
                        parsed.insert(cap.clone(), v);
                    }
                    None => self.invalid_raw(
                        &format!("models.overrides.{glob}.{cap}"),
                        &format!(
                            "expected a string, number or boolean, got {}",
                            describe(raw)
                        ),
                    ),
                }
            }
            result.insert(glob.clone(), parsed);
        }
        result
    }

    fn build_perception(&mut self) -> PerceptionConfig {
        let private_mode = self.boolean(Some("perception"), "private_mode", false);
        let private_app = self.string(Some("perception"), "private_app", "");
        let max_elements = self.u32_field("perception", "max_elements", 400, 1, 100_000);
        let max_depth = self.u32_field("perception", "max_depth", 12, 1, 256);
        let policy_raw = self.choice(
            Some("perception"),
            "image_policy",
            "auto",
            ImagePolicy::CHOICES,
        );
        let image_policy = match policy_raw.as_str() {
            "always" => ImagePolicy::Always,
            "never" => ImagePolicy::Never,
            _ => ImagePolicy::Auto,
        };
        let image_max_edge = self.u32_field("perception", "image_max_edge", 1280, 16, 16_384);
        let quality = self.uint(Some("perception"), "jpeg_quality", 75, 1, 100);
        let jpeg_quality = u8::try_from(quality).unwrap_or(75);
        PerceptionConfig {
            private_mode,
            private_app,
            max_elements,
            max_depth,
            image_policy,
            image_max_edge,
            jpeg_quality,
        }
    }

    fn build_brain(&mut self) -> BrainConfig {
        let max_turns = self.u32_field("brain", "max_turns", 15, 1, 1_000);
        let max_actions = self.u32_field("brain", "max_actions", 120, 1, 10_000);
        let turn_timeout_s = self.uint(Some("brain"), "turn_timeout_s", 120, 1, 86_400);
        let task_timeout_s = self.uint(Some("brain"), "task_timeout_s", 600, 1, 604_800);
        if task_timeout_s < turn_timeout_s {
            self.invalid_at(
                Some("brain"),
                "task_timeout_s",
                &format!("must not be less than `turn_timeout_s` ({turn_timeout_s})"),
            );
        }
        let speculative_start = self.boolean(Some("brain"), "speculative_start", true);
        BrainConfig {
            max_turns,
            max_actions,
            turn_timeout_s,
            task_timeout_s,
            speculative_start,
        }
    }

    fn build_settle(&mut self) -> SettleConfig {
        let min_ms = self.uint(Some("settle"), "min_ms", 30, 0, 60_000);
        let quiet_ms = self.uint(Some("settle"), "quiet_ms", 120, 1, 60_000);
        let max_ms = self.uint(Some("settle"), "max_ms", 3000, 1, 600_000);
        if min_ms > quiet_ms {
            self.invalid_at(
                Some("settle"),
                "quiet_ms",
                &format!("must be at least `min_ms` ({min_ms})"),
            );
        }
        if quiet_ms > max_ms {
            self.invalid_at(
                Some("settle"),
                "max_ms",
                &format!("must be at least `quiet_ms` ({quiet_ms})"),
            );
        }
        SettleConfig {
            min_ms,
            quiet_ms,
            max_ms,
        }
    }

    fn build_safety(&mut self) -> SafetyConfig {
        let confirmations = self.boolean(Some("safety"), "confirmations", true);
        let confirm_timeout_s = self.uint(Some("safety"), "confirm_timeout_s", 10, 1, 300);
        let risk_threshold = self.f64_field("safety", "risk_threshold", 0.7, 0.0, 1.0);
        let tolerance_raw = self.choice(
            Some("safety"),
            "pointer_tolerance",
            "normal",
            PointerTolerance::CHOICES,
        );
        let pointer_tolerance = match tolerance_raw.as_str() {
            "assistive" => PointerTolerance::Assistive,
            _ => PointerTolerance::Normal,
        };
        let allow_drive_mode = self.boolean(Some("safety"), "allow_drive_mode", false);
        SafetyConfig {
            confirmations,
            confirm_timeout_s,
            risk_threshold,
            pointer_tolerance,
            allow_drive_mode,
        }
    }

    fn build_hotkeys(&mut self) -> HotkeysConfig {
        let push_raw = self.string(Some("hotkeys"), "push_to_talk", "ctrl+space");
        let push_trimmed = push_raw.trim();
        let push_to_talk = if push_trimmed.is_empty()
            || push_trimmed.split('+').any(|part| part.trim().is_empty())
        {
            self.invalid_at(
                Some("hotkeys"),
                "push_to_talk",
                &format!("expected a chord such as `ctrl+space` (got `{push_trimmed}`)"),
            );
            "ctrl+space".to_owned()
        } else {
            push_trimmed.to_owned()
        };

        let kill = self.string(Some("hotkeys"), "kill", KILL_CHORD);
        if kill.trim() != KILL_CHORD {
            self.invalid_at(
                Some("hotkeys"),
                "kill",
                &format!(
                    "is fixed to `{KILL_CHORD}` and cannot be changed (got `{}`)",
                    kill.trim()
                ),
            );
        }
        HotkeysConfig {
            push_to_talk,
            kill: KILL_CHORD.to_owned(),
        }
    }

    fn build_audio(&mut self) -> AudioConfig {
        let input_device = self.non_empty(Some("audio"), "input_device", "default");
        let tts_enabled = self.boolean(Some("audio"), "tts_enabled", true);
        AudioConfig {
            input_device,
            tts_enabled,
        }
    }

    fn build_mcp(&mut self) -> McpConfig {
        let http_enabled = self.boolean(Some("mcp"), "http_enabled", false);
        let raw = self.string(Some("mcp"), "http_addr", "127.0.0.1:8766");
        let trimmed = raw.trim();
        let http_addr = if trimmed.parse::<SocketAddr>().is_ok() {
            trimmed.to_owned()
        } else {
            self.invalid_at(
                Some("mcp"),
                "http_addr",
                &format!("expected an address like `127.0.0.1:8766` (got `{trimmed}`)"),
            );
            "127.0.0.1:8766".to_owned()
        };
        let servers = self.read_mcp_servers();
        McpConfig {
            http_enabled,
            http_addr,
            servers,
        }
    }

    fn read_mcp_servers(&mut self) -> BTreeMap<String, McpServerConfig> {
        let Some(value) = self
            .root
            .get("mcp")
            .and_then(Value::as_object)
            .and_then(|mcp| mcp.get("servers"))
        else {
            return BTreeMap::new();
        };
        let Some(table) = value.as_object() else {
            self.invalid_raw(
                "mcp.servers",
                &format!("expected a table of server tables, got {}", describe(value)),
            );
            return BTreeMap::new();
        };
        let mut servers = BTreeMap::new();
        for (name, entry) in table {
            let path = format!("mcp.servers.{name}");
            let valid_name = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !valid_name {
                self.invalid_raw(&path, "server names use only letters, digits, `_` and `-`");
                continue;
            }
            let Some(fields) = entry.as_object() else {
                self.invalid_raw(&path, &format!("expected a table, got {}", describe(entry)));
                continue;
            };
            for key in fields.keys() {
                if !["command", "args", "allow"].contains(&key.as_str()) {
                    self.invalid_raw(
                        &format!("{path}.{key}"),
                        "unknown key (expected command, args, allow)",
                    );
                }
            }
            let command = match fields.get("command") {
                Some(Value::String(command)) if !command.trim().is_empty() => {
                    command.trim().to_owned()
                }
                _ => {
                    self.invalid_raw(&format!("{path}.command"), "expected the program to start");
                    continue;
                }
            };
            let mut list = |key: &str| -> Vec<String> {
                match fields.get(key) {
                    None => Vec::new(),
                    Some(Value::Array(items)) if items.iter().all(Value::is_string) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    Some(other) => {
                        self.invalid_raw(
                            &format!("{path}.{key}"),
                            &format!("expected a list of strings, got {}", describe(other)),
                        );
                        Vec::new()
                    }
                }
            };
            let args = list("args");
            let allow = list("allow");
            servers.insert(
                name.clone(),
                McpServerConfig {
                    command,
                    args,
                    allow,
                },
            );
        }
        servers
    }

    fn build_logging(&mut self) -> LoggingConfig {
        let raw = self.string(Some("logging"), "level", "info");
        let trimmed = raw.trim();
        let level = if parse_level(trimmed).is_ok() {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "warning" {
                "warn".to_owned()
            } else {
                lower
            }
        } else {
            self.invalid_at(
                Some("logging"),
                "level",
                &format!("expected one of trace, debug, info, warn, error, off (got `{trimmed}`)"),
            );
            "info".to_owned()
        };
        LoggingConfig { level }
    }
}

fn override_value(value: &Value) -> Option<OverrideValue> {
    match value {
        Value::Bool(b) => Some(OverrideValue::Bool(*b)),
        Value::String(s) => Some(OverrideValue::String(s.clone())),
        Value::Number(number) => {
            if let Some(i) = number.as_i64() {
                Some(OverrideValue::Int(i))
            } else {
                number.as_f64().map(OverrideValue::Float)
            }
        }
        _ => None,
    }
}

/// Checks the shape of a provider string `vendor:model[@base_url]`.
fn is_provider_string(text: &str) -> bool {
    let Some((vendor, rest)) = text.split_once(':') else {
        return false;
    };
    if vendor.is_empty() || vendor.chars().any(char::is_whitespace) || rest.is_empty() {
        return false;
    }
    match rest.rsplit_once('@') {
        Some((model, base)) => {
            !model.is_empty()
                && !model.chars().any(char::is_whitespace)
                && (base.starts_with("http://") || base.starts_with("https://"))
        }
        None => !rest.chars().any(char::is_whitespace),
    }
}
