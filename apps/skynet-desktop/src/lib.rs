//! Typed desktop commands. The native host owns paths and credential access.
#![forbid(unsafe_code)]
mod history;
mod policy;
pub use policy::PolicyDocument;
mod microphone;
mod recipes;
pub use recipes::{RecipeDraft, RecipeEntry};
mod models;
pub use history::{Row, Run};
pub use models::{DEEPSEEK_STT, LOCAL_WHISPER_STT};
use serde::{Deserialize, Serialize};
use skynet_core::{
    config::{Config, ImagePolicy, Language, PointerTolerance},
    paths::Paths,
    secrets::{KeyringStore, SecretStore},
};
use skynet_models::Catalog;
use std::{collections::BTreeMap, fs, io::Write};

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "Invalid settings";
const IO: &str = "Cannot access local data";

// API credentials belong in the keyring, never in catalog URLs or editable fields.
fn validate_text(value: &str) -> Result<()> {
    if !skynet_core::redact::find_secrets(value).is_empty()
        || value
            .split_once("://")
            .is_some_and(|(_, endpoint)| endpoint.contains(['@', '?', '#', '%', '=', '\\']))
    {
        return Err(INVALID);
    }
    Ok(())
}

type LiveModels = BTreeMap<(String, String), std::collections::BTreeSet<String>>;

pub struct Desktop<S = KeyringStore> {
    paths: Paths,
    store: S,
    catalog: Catalog,
    live: std::sync::Mutex<LiveModels>,
}
impl Desktop {
    pub fn discover() -> Result<Self> {
        let paths = Paths::discover().map_err(|_| IO)?;
        let catalog =
            Catalog::load(&paths.config_dir().join("vendors.toml")).map_err(|_| INVALID)?;
        for vendor in catalog.vendors() {
            for url in vendor.regions.values() {
                validate_text(url)?;
            }
            for model in &vendor.models {
                validate_text(&model.id)?;
                if model.id.contains("://") {
                    return Err(INVALID);
                }
            }
        }
        Ok(Self {
            paths,
            store: KeyringStore,
            catalog,
            live: Default::default(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub language: Language,
    pub planner: String,
    pub decider: String,
    pub stt: String,
    pub tts: String,
    pub confirmations: bool,
    pub risk_threshold: f64,
    pub pointer_tolerance: PointerTolerance,
    pub image_policy: ImagePolicy,
    pub private_mode: bool,
    pub private_app: String,
    pub max_turns: u32,
    pub max_actions: u32,
    pub push_to_talk: String,
    pub tts_enabled: bool,
}

impl From<Config> for Settings {
    fn from(c: Config) -> Self {
        Self {
            language: c.language,
            planner: c.models.planner,
            decider: c.models.decider,
            stt: c.models.stt,
            tts: c.models.tts,
            confirmations: c.safety.confirmations,
            risk_threshold: c.safety.risk_threshold,
            pointer_tolerance: c.safety.pointer_tolerance,
            image_policy: c.perception.image_policy,
            private_mode: c.perception.private_mode,
            private_app: c.perception.private_app,
            max_turns: c.brain.max_turns,
            max_actions: c.brain.max_actions,
            push_to_talk: c.hotkeys.push_to_talk,
            tts_enabled: c.audio.tts_enabled,
        }
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    pub settings: Settings,
    /// Drive mode may be used. Changed only through [`Desktop::allow_drive`].
    pub drive_allowed: bool,
    pub vendors: Vec<VendorChoice>,
    pub commands: Vec<&'static str>,
}
#[derive(Serialize)]
pub struct VendorChoice {
    pub id: String,
    pub name: String,
    pub regions: Vec<String>,
    pub default_region: String,
    pub needs_key: bool,
    pub list_models: bool,
    pub models: Vec<ModelChoice>,
}
#[derive(Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    pub recommended: bool,
    pub providers: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub struct LocalPaths {
    pub logs: std::path::PathBuf,
    pub policy: std::path::PathBuf,
}

impl<S: SecretStore> Desktop<S> {
    pub fn local_paths(&self) -> LocalPaths {
        LocalPaths {
            logs: self.paths.logs_dir(),
            policy: self.paths.policy_file(),
        }
    }

    pub fn save_mcp_token(&self, token: &str, confirmed: bool) -> Result<()> {
        // Match skynet_mcp::MIN_TOKEN_LEN and require a printable HTTP bearer value.
        if !confirmed || token.len() < 16 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(INVALID);
        }
        self.store.set("mcp", token).map_err(|_| IO)
    }

    pub fn get_settings(&self) -> Result<Snapshot> {
        // Read the file alone so transient environment overrides never get persisted.
        let config = Config::load_with_env(&self.paths.config_file(), &BTreeMap::new())
            .map_err(|_| INVALID)?;
        validate_text(&config.models.planner)?;
        validate_text(&config.models.decider)?;
        validate_text(&config.models.stt)?;
        validate_text(&config.models.tts)?;
        let vendors = self
            .catalog
            .vendors()
            .iter()
            .map(|v| VendorChoice {
                id: v.id.clone(),
                name: v.name.clone(),
                regions: v.regions.keys().cloned().collect(),
                default_region: v.default_region.clone(),
                needs_key: v.needs_key(),
                list_models: v.list_models,
                models: v
                    .models
                    .iter()
                    .map(|m| ModelChoice {
                        id: m.id.clone(),
                        label: m.label.clone(),
                        recommended: m.recommended,
                        providers: v
                            .regions
                            .keys()
                            .map(|r| (r.clone(), v.provider_string(&m.id, Some(r)).to_string()))
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        Ok(Snapshot {
            drive_allowed: config.safety.allow_drive_mode,
            settings: config.into(),
            vendors,
            commands: vec![
                "get_settings",
                "save_settings",
                "save_key",
                "local_paths",
                "save_mcp_token",
                "get_policy",
                "save_policy",
                "test_model",
                "test_audio",
                "test_microphone",
                "list_models",
                "list_history",
                "list_recipes",
                "update_recipe",
                "get_run",
            ],
        })
    }

    pub fn save_settings(&mut self, s: Settings) -> Result<()> {
        for value in [
            &s.planner,
            &s.decider,
            &s.push_to_talk,
            &s.private_app,
            &s.stt,
            &s.tts,
        ] {
            validate_text(value)?;
        }
        let path = self.paths.config_file();
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return Err(IO),
        };
        let current = Config::from_toml(&text, &BTreeMap::new()).map_err(|_| INVALID)?;
        if (current.safety.confirmations && !s.confirmations)
            || !s.risk_threshold.is_finite()
            || s.risk_threshold > current.safety.risk_threshold
        {
            return Err(INVALID);
        }
        if s.stt != current.models.stt
            && !matches!(s.stt.as_str(), DEEPSEEK_STT | LOCAL_WHISPER_STT)
        {
            models::validate_audio(&s.stt)?;
        }
        if s.tts != current.models.tts && s.tts != "windows" {
            models::validate_audio(&s.tts)?;
        }
        if s.planner != current.models.planner {
            self.provider(&s.planner)?;
        }
        if s.decider != current.models.decider && s.decider != "heuristic" {
            self.provider(&s.decider)?;
        }
        if s.private_mode && s.private_app.trim().is_empty() {
            return Err(INVALID);
        }
        let mut table = text.parse::<toml::Table>().map_err(|_| INVALID)?;
        let mut values = toml::Table::try_from(s).map_err(|_| INVALID)?;
        table.insert("language".into(), values.remove("language").ok_or(INVALID)?);
        for (section, fields) in [
            ("models", &["planner", "decider", "stt", "tts"][..]),
            (
                "safety",
                &["confirmations", "risk_threshold", "pointer_tolerance"],
            ),
            (
                "perception",
                &["private_mode", "private_app", "image_policy"],
            ),
            ("brain", &["max_turns", "max_actions"]),
            ("hotkeys", &["push_to_talk"]),
            ("audio", &["tts_enabled"]),
        ] {
            let target = table
                .entry(section)
                .or_insert_with(|| toml::Value::Table(Default::default()))
                .as_table_mut()
                .ok_or(INVALID)?;
            for &field in fields {
                target.insert(field.into(), values.remove(field).ok_or(INVALID)?);
            }
        }
        self.write_config(&table)
    }

    /// Lets tasks use the mouse and keyboard, or stops them from doing so. Turning it on
    /// needs `confirmed`: the person saw what Drive mode does.
    pub fn allow_drive(&mut self, on: bool, confirmed: bool) -> Result<()> {
        if on && !confirmed {
            return Err(INVALID);
        }
        let text = match fs::read_to_string(self.paths.config_file()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return Err(IO),
        };
        let mut table = text.parse::<toml::Table>().map_err(|_| INVALID)?;
        table
            .entry("safety")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .ok_or(INVALID)?
            .insert("allow_drive_mode".into(), on.into());
        self.write_config(&table)
    }

    /// Replaces the config file after checking that it still loads.
    fn write_config(&self, table: &toml::Table) -> Result<()> {
        let output = toml::to_string_pretty(table).map_err(|_| INVALID)?;
        Config::from_toml(&output, &BTreeMap::new()).map_err(|_| INVALID)?;
        let dir = self.paths.config_dir();
        fs::create_dir_all(dir).map_err(|_| IO)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO)?;
        tmp.write_all(output.as_bytes())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| IO)?;
        tmp.persist(self.paths.config_file()).map_err(|_| IO)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
