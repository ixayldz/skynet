//! Capability registry (`docs/04-MODEL-ADAPTERS.md` §3): glob rules over provider strings,
//! first match wins, then user overrides from `[models.overrides."<glob>"]`.

use std::collections::BTreeMap;

use serde::Deserialize;
use skynet_core::config::OverrideValue;
use skynet_core::model::{Capabilities, PromptCache, ToolMode, Vision};
use thiserror::Error;

/// The embedded default registry.
pub const DEFAULT_REGISTRY_TOML: &str = include_str!("../registry.toml");

/// The registry or an override is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    /// Malformed TOML.
    #[error("capability registry is invalid: {0}")]
    Parse(String),
    /// A field has a bad value.
    #[error("capability `{field}` for `{rule}`: {message}")]
    Value {
        /// Rule glob.
        rule: String,
        /// Field name.
        field: String,
        /// What is wrong.
        message: String,
    },
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapsPatch {
    vision: Option<toml::Value>,
    tool_mode: Option<String>,
    prompt_cache: Option<String>,
    image_max_edge: Option<u32>,
    max_output_tokens: Option<u32>,
    streaming: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSpec {
    #[serde(rename = "match")]
    pattern: String,
    #[serde(flatten)]
    patch: CapsPatch,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryFile {
    defaults: CapsPatch,
    #[serde(default)]
    model: Vec<RuleSpec>,
}

#[derive(Debug, Clone)]
struct Rule {
    pattern: String,
    patch: CapsPatch,
}

/// Resolves capabilities for provider strings.
#[derive(Debug, Clone)]
pub struct Registry {
    defaults: Capabilities,
    rules: Vec<Rule>,
    overrides: Vec<Rule>,
}

impl Registry {
    /// The embedded registry with no user overrides.
    ///
    /// # Panics
    /// Never: the embedded file is covered by tests.
    #[must_use]
    pub fn builtin() -> Self {
        // invariant: registry.toml is embedded at compile time and parsed in unit tests.
        Self::from_toml(DEFAULT_REGISTRY_TOML).unwrap_or_else(|err| unreachable!("{err}"))
    }

    /// Parses a registry file.
    ///
    /// # Errors
    /// Returns [`RegistryError`] for malformed TOML or bad values.
    pub fn from_toml(text: &str) -> Result<Self, RegistryError> {
        let file: RegistryFile =
            toml::from_str(text).map_err(|err| RegistryError::Parse(err.to_string()))?;
        let defaults = apply(Capabilities::default(), &file.defaults, "[defaults]")?;
        let rules: Vec<Rule> = file
            .model
            .into_iter()
            .map(|spec| Rule {
                pattern: spec.pattern,
                patch: spec.patch,
            })
            .collect();
        for rule in &rules {
            apply(defaults.clone(), &rule.patch, &rule.pattern)?;
        }
        Ok(Self {
            defaults,
            rules,
            overrides: Vec::new(),
        })
    }

    /// Adds `[models.overrides]` from `skynet.toml` (applied after the registry rule).
    ///
    /// # Errors
    /// Returns [`RegistryError::Value`] for unknown keys or bad values.
    pub fn with_overrides(
        mut self,
        overrides: &BTreeMap<String, BTreeMap<String, OverrideValue>>,
    ) -> Result<Self, RegistryError> {
        for (pattern, values) in overrides {
            let mut patch = CapsPatch::default();
            for (key, value) in values {
                let bad = |message: &str| RegistryError::Value {
                    rule: pattern.clone(),
                    field: key.clone(),
                    message: message.to_owned(),
                };
                match (key.as_str(), value) {
                    ("vision", OverrideValue::Bool(b)) => {
                        patch.vision = Some(toml::Value::Boolean(*b));
                    }
                    ("vision", OverrideValue::String(s)) => {
                        patch.vision = Some(toml::Value::String(s.clone()));
                    }
                    ("tool_mode", OverrideValue::String(s)) => patch.tool_mode = Some(s.clone()),
                    ("prompt_cache", OverrideValue::String(s)) => {
                        patch.prompt_cache = Some(s.clone());
                    }
                    ("image_max_edge", OverrideValue::Int(n)) => {
                        patch.image_max_edge =
                            Some(u32::try_from(*n).map_err(|_| bad("out of range"))?);
                    }
                    ("max_output_tokens", OverrideValue::Int(n)) => {
                        patch.max_output_tokens =
                            Some(u32::try_from(*n).map_err(|_| bad("out of range"))?);
                    }
                    ("streaming", OverrideValue::Bool(b)) => patch.streaming = Some(*b),
                    _ => return Err(bad("unknown capability or wrong value type")),
                }
            }
            apply(self.defaults.clone(), &patch, pattern)?;
            self.overrides.push(Rule {
                pattern: pattern.clone(),
                patch,
            });
        }
        Ok(self)
    }

    /// Capabilities for a provider string: defaults, then the first matching rule, then
    /// every matching override in order.
    #[must_use]
    pub fn caps_for(&self, provider: &str) -> Capabilities {
        let mut caps = self.defaults.clone();
        if let Some(rule) = self
            .rules
            .iter()
            .find(|rule| glob_match(&rule.pattern, provider))
        {
            caps =
                apply(caps, &rule.patch, &rule.pattern).unwrap_or_else(|_| self.defaults.clone());
        }
        for rule in self
            .overrides
            .iter()
            .filter(|rule| glob_match(&rule.pattern, provider))
        {
            if let Ok(patched) = apply(caps.clone(), &rule.patch, &rule.pattern) {
                caps = patched;
            }
        }
        caps
    }
}

fn apply(
    mut caps: Capabilities,
    patch: &CapsPatch,
    rule: &str,
) -> Result<Capabilities, RegistryError> {
    let bad = |field: &str, message: String| RegistryError::Value {
        rule: rule.to_owned(),
        field: field.to_owned(),
        message,
    };
    if let Some(vision) = &patch.vision {
        caps.vision = match vision {
            toml::Value::Boolean(true) => Vision::Yes,
            toml::Value::Boolean(false) => Vision::No,
            toml::Value::String(s) if s == "probe" => Vision::Probe,
            other => {
                return Err(bad(
                    "vision",
                    format!("expected true, false or \"probe\", got {other}"),
                ));
            }
        };
    }
    if let Some(mode) = &patch.tool_mode {
        caps.tool_mode = match mode.as_str() {
            "act_tool" => ToolMode::ActTool,
            "line_grammar" => ToolMode::LineGrammar,
            "native_computer_use" => ToolMode::NativeComputerUse,
            other => return Err(bad("tool_mode", format!("unknown mode `{other}`"))),
        };
    }
    if let Some(cache) = &patch.prompt_cache {
        caps.prompt_cache = match cache.as_str() {
            "none" => PromptCache::None,
            "auto" => PromptCache::Auto,
            "explicit" => PromptCache::Explicit,
            other => return Err(bad("prompt_cache", format!("unknown value `{other}`"))),
        };
    }
    if let Some(edge) = patch.image_max_edge {
        caps.image_max_edge = edge;
    }
    if let Some(tokens) = patch.max_output_tokens {
        caps.max_output_tokens = tokens;
    }
    if let Some(streaming) = patch.streaming {
        caps.streaming = streaming;
    }
    Ok(caps)
}

/// Glob with `*` (any run of characters, including none) and `?` (one character).
#[must_use]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_rules() {
        assert!(glob_match("anthropic:*", "anthropic:claude-sonnet-5-5"));
        assert!(glob_match("*", ""));
        assert!(glob_match("ollama:qwen?-vl:*", "ollama:qwen3-vl:8b"));
        assert!(glob_match("*:*-flash", "deepseek:deepseek-flash"));
        assert!(!glob_match("openai:*", "openrouter:openai/x"));
        assert!(!glob_match("a*b", "a"));
    }

    #[test]
    fn builtin_registry_resolves_vendors_and_defaults() {
        let reg = Registry::builtin();
        let anthropic = reg.caps_for("anthropic:claude-sonnet-5-5");
        assert_eq!(anthropic.tool_mode, ToolMode::ActTool);
        assert_eq!(anthropic.prompt_cache, PromptCache::Explicit);
        assert_eq!(anthropic.image_max_edge, 1568);
        assert_eq!(anthropic.max_output_tokens, 1024, "from defaults");
        let deepseek = reg.caps_for("deepseek:deepseek-flash");
        assert_eq!(deepseek.vision, Vision::Yes);
        assert_eq!(deepseek.prompt_cache, PromptCache::Auto);
        let pro = reg.caps_for("deepseek:deepseek-v4-pro");
        assert_eq!(pro.vision, Vision::Probe);
        assert_eq!(deepseek.tool_mode, ToolMode::ActTool);
        assert_eq!(reg.caps_for("ollama:qwen3-vl:8b").vision, Vision::Probe);
        assert_eq!(reg.caps_for("unknown:thing"), Capabilities::default());
    }

    #[test]
    fn first_match_wins() {
        let reg = Registry::from_toml(
            "[defaults]\n[[model]]\nmatch = \"x:special\"\nimage_max_edge = 1\n[[model]]\nmatch = \"x:*\"\nimage_max_edge = 2\n",
        )
        .unwrap();
        assert_eq!(reg.caps_for("x:special").image_max_edge, 1);
        assert_eq!(reg.caps_for("x:other").image_max_edge, 2);
    }

    #[test]
    fn user_overrides_apply_after_the_rule() {
        let mut values = BTreeMap::new();
        values.insert(
            "tool_mode".to_owned(),
            OverrideValue::String("act_tool".to_owned()),
        );
        values.insert("vision".to_owned(), OverrideValue::Bool(false));
        let mut overrides = BTreeMap::new();
        overrides.insert("ollama:*".to_owned(), values);
        let reg = Registry::builtin().with_overrides(&overrides).unwrap();
        let caps = reg.caps_for("ollama:llama4");
        assert_eq!(caps.tool_mode, ToolMode::ActTool);
        assert_eq!(caps.vision, Vision::No);

        let mut bad = BTreeMap::new();
        bad.insert(
            "x:*".to_owned(),
            BTreeMap::from([(
                "tool_mode".to_owned(),
                OverrideValue::String("telepathy".to_owned()),
            )]),
        );
        assert!(Registry::builtin().with_overrides(&bad).is_err());
    }

    #[test]
    fn invalid_registry_values_are_reported() {
        assert!(Registry::from_toml("[defaults]\nvision = \"maybe\"\n").is_err());
        assert!(Registry::from_toml("[defaults]\n[[model]]\nmatch = \"x\"\ntypo = 1\n").is_err());
    }
}
