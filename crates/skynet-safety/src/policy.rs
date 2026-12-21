//! User policy rules from `policy.toml` (`docs/06-SAFETY.md` §3): first match wins.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};

use regex::Regex;
use serde::Deserialize;
use skynet_core::obs::UiNode;
use thiserror::Error;

use crate::VerdictKind;

/// The default `policy.toml` written on first run (`docs/06-SAFETY.md` §3).
pub const DEFAULT_POLICY_TOML: &str = r#"# Skynet safety policy. Rules are checked in order; the first match wins.
# Hard rules (kill switch, UAC/credential prompts, runaway, shells, terminals) always apply first
# and cannot be changed here. Built-in confirmations for sending, deleting, paying and for Enter
# in message fields apply after these rules. See docs/06-SAFETY.md.
threshold = 0.7          # risk score that requires confirmation
confirm_timeout_s = 10   # default answer when it expires: cancel

[[rule]]
id = "send"
when.element_name_regex = "(?i)^(send|gönder|post|paylaş|publish|yayınla|reply all)$"
when.ops = ["invoke", "click"]
verdict = "confirm"
reason = "sends a message or publishes"

[[rule]]
id = "delete"
when.element_name_regex = '(?i)\b(delete|sil|remove|kaldır|discard|empty (recycle bin|trash))\b'
verdict = "confirm"
reason = "deletes data"

[[rule]]
id = "delete-keys"
when.ops = ["keys"]
when.chord_in = ["shift+delete", "ctrl+d", "delete"]
when.focus_control_type_in = ["list", "listitem", "tree", "treeitem", "dataitem"]
verdict = "confirm"
reason = "deletes items"

[[rule]]
id = "close"
when.ops = ["keys"]
when.chord_in = ["ctrl+w", "ctrl+f4", "alt+f4"]
verdict = "confirm"
reason = "closes a tab or window (unsaved work may be lost)"

[[rule]]
id = "pay"
when.element_name_regex = '(?i)\b(pay|öde|buy|satın al|checkout|place order|sipariş (ver|onayla|tamamla)|subscribe|abone ol)\b'
verdict = "confirm"
reason = "payment"

[[rule]]
id = "system-settings"
when.process_in = ["SystemSettings.exe", "mmc.exe", "regedit.exe", "control.exe"]
when.ops = ["invoke", "set", "toggle", "click", "type", "keys"]
verdict = "confirm"
reason = "changes system settings"
"#;

/// `policy.toml` could not be read or is invalid.
#[derive(Debug, Error)]
pub enum PolicyError {
    /// The file could not be read or written.
    #[error("cannot access {path}: {message}")]
    Io {
        /// File path.
        path: String,
        /// OS error text.
        message: String,
    },
    /// The TOML is malformed or has unknown fields.
    #[error("policy.toml is invalid: {0}")]
    Parse(String),
    /// A rule has a bad regex or verdict.
    #[error("policy rule `{id}`: {message}")]
    Rule {
        /// Rule id.
        id: String,
        /// What is wrong.
        message: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    threshold: Option<f32>,
    confirm_timeout_s: Option<u64>,
    #[serde(default)]
    rule: Vec<RuleSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSpec {
    id: String,
    #[serde(default)]
    when: WhenSpec,
    verdict: String,
    reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WhenSpec {
    ops: Option<Vec<String>>,
    element_name_regex: Option<String>,
    element_control_type_in: Option<Vec<String>>,
    process_in: Option<Vec<String>>,
    window_title_regex: Option<String>,
    text_regex: Option<String>,
    text_contains_newline: Option<bool>,
    chord_in: Option<Vec<String>>,
    focus_control_type_in: Option<Vec<String>>,
    url_host_regex: Option<String>,
}

/// Conditions of one rule; every condition that is set must match.
#[derive(Debug, Clone, Default)]
pub struct RuleWhen {
    /// Action ops (`invoke`, `click`, ...).
    pub ops: Option<Vec<String>>,
    /// Name of the target element.
    pub element_name_regex: Option<Regex>,
    /// Control type of the target element (lowercase).
    pub element_control_type_in: Option<Vec<String>>,
    /// Process of the target window (lowercase).
    pub process_in: Option<Vec<String>>,
    /// Title of the target window.
    pub window_title_regex: Option<Regex>,
    /// Text typed or set.
    pub text_regex: Option<Regex>,
    /// Typed/set text contains a newline.
    pub text_contains_newline: Option<bool>,
    /// Key chord (`shift+delete`).
    pub chord_in: Option<Vec<String>>,
    /// Control type of the focused element (lowercase).
    pub focus_control_type_in: Option<Vec<String>>,
    /// Host of the browser URL, when readable.
    pub url_host_regex: Option<Regex>,
}

/// One user policy rule.
#[derive(Debug, Clone)]
pub struct Rule {
    /// Rule id, reported in verdicts and the audit log.
    pub id: String,
    /// Conditions.
    pub when: RuleWhen,
    /// What to do on a match.
    pub verdict: VerdictKind,
    /// Reason shown to the user.
    pub reason: String,
}

/// Everything a rule can look at for one action.
#[derive(Debug, Default)]
pub(crate) struct MatchInput<'a> {
    pub op: &'a str,
    pub element: Option<&'a UiNode>,
    pub focus: Option<&'a UiNode>,
    pub process: &'a str,
    pub window_title: &'a str,
    pub text: Option<&'a str>,
    pub chord: Option<String>,
    pub url_host: Option<&'a str>,
}

impl Rule {
    pub(crate) fn matches(&self, input: &MatchInput<'_>) -> bool {
        let w = &self.when;
        if let Some(ops) = &w.ops {
            if !ops.iter().any(|op| op == input.op) {
                return false;
            }
        }
        if let Some(re) = &w.element_name_regex {
            if !input.element.is_some_and(|el| name_matches(re, &el.name)) {
                return false;
            }
        }
        if let Some(types) = &w.element_control_type_in {
            if !input
                .element
                .is_some_and(|el| contains_ci(types, &el.control_type))
            {
                return false;
            }
        }
        if let Some(processes) = &w.process_in {
            if !contains_ci(processes, input.process) {
                return false;
            }
        }
        if let Some(re) = &w.window_title_regex {
            if !re.is_match(input.window_title) {
                return false;
            }
        }
        if let Some(re) = &w.text_regex {
            if !input.text.is_some_and(|text| re.is_match(text)) {
                return false;
            }
        }
        if let Some(wanted) = w.text_contains_newline {
            let has_newline = input.text.is_some_and(|text| text.contains('\n'));
            if has_newline != wanted {
                return false;
            }
        }
        if let Some(chords) = &w.chord_in {
            if !input
                .chord
                .as_deref()
                .is_some_and(|chord| contains_ci(chords, chord))
            {
                return false;
            }
        }
        if let Some(types) = &w.focus_control_type_in {
            if !input
                .focus
                .is_some_and(|el| contains_ci(types, &el.control_type))
            {
                return false;
            }
        }
        if let Some(re) = &w.url_host_regex {
            if !input.url_host.is_some_and(|host| re.is_match(host)) {
                return false;
            }
        }
        true
    }
}

/// Regex case folding does not know that `I` is the capital of `ı` in Turkish, so a name is
/// also tried in Turkish lowercase (`KALDIR` → `kaldır`, `SİL` → `sil`).
fn name_matches(re: &Regex, name: &str) -> bool {
    if re.is_match(name) {
        return true;
    }
    let turkish = name.replace('I', "ı").replace('İ', "i").to_lowercase();
    re.is_match(&turkish)
}

fn contains_ci(list: &[String], value: &str) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(value))
}

/// The parsed user policy.
#[derive(Debug, Clone)]
pub struct Policy {
    /// Risk threshold from the file, if set (otherwise `safety.risk_threshold` applies).
    pub threshold: Option<f32>,
    /// Confirmation timeout from the file, if set.
    pub confirm_timeout_s: Option<u64>,
    /// Rules in order.
    pub rules: Vec<Rule>,
}

impl Policy {
    /// The built-in default policy.
    ///
    /// # Panics
    /// Never: the default text is covered by tests.
    #[must_use]
    pub fn default_policy() -> Self {
        // invariant: DEFAULT_POLICY_TOML is a compile-time constant checked by unit tests.
        Self::from_toml(DEFAULT_POLICY_TOML)
            .unwrap_or_else(|err| unreachable!("default policy: {err}"))
    }

    /// Parses a policy from TOML text.
    ///
    /// # Errors
    /// Returns [`PolicyError`] for malformed TOML, unknown fields, bad regexes or verdicts.
    pub fn from_toml(text: &str) -> Result<Self, PolicyError> {
        let file: PolicyFile =
            toml::from_str(text).map_err(|err| PolicyError::Parse(err.to_string()))?;
        let mut rules = Vec::with_capacity(file.rule.len());
        for spec in file.rule {
            rules.push(compile_rule(spec)?);
        }
        Ok(Self {
            threshold: file.threshold,
            confirm_timeout_s: file.confirm_timeout_s,
            rules,
        })
    }

    /// Loads `path`, writing [`DEFAULT_POLICY_TOML`] there first when it does not exist.
    ///
    /// # Errors
    /// Returns [`PolicyError`] when the file cannot be read/written or is invalid.
    pub fn load_or_create(path: &Path) -> Result<Self, PolicyError> {
        let io = |err: std::io::Error| PolicyError::Io {
            path: path.display().to_string(),
            message: err.to_string(),
        };
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::write(path, DEFAULT_POLICY_TOML).map_err(io)?;
        }
        let text = std::fs::read_to_string(path).map_err(io)?;
        Self::from_toml(&text)
    }

    pub(crate) fn first_match(&self, input: &MatchInput<'_>) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.matches(input))
    }
}

/// Most patterns kept compiled; a policy file has a handful.
const COMPILED_MAX: usize = 256;

/// Compiles `pattern` once per process. The policy file is read again for every task and
/// every MCP line, and compiling its patterns costs more than all other gate work.
fn compiled(pattern: &str) -> Result<Regex, regex::Error> {
    static COMPILED: LazyLock<Mutex<HashMap<String, Regex>>> = LazyLock::new(Mutex::default);
    let mut cache = COMPILED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(regex) = cache.get(pattern) {
        return Ok(regex.clone());
    }
    let regex = Regex::new(pattern)?;
    if cache.len() < COMPILED_MAX {
        cache.insert(pattern.to_owned(), regex.clone());
    }
    Ok(regex)
}

fn compile_rule(spec: RuleSpec) -> Result<Rule, PolicyError> {
    let id = spec.id;
    let err = |message: String| PolicyError::Rule {
        id: id.clone(),
        message,
    };
    let regex = |field: &str, pattern: Option<String>| -> Result<Option<Regex>, PolicyError> {
        pattern
            .map(|p| compiled(&p).map_err(|e| err(format!("{field}: {e}"))))
            .transpose()
    };
    let verdict = match spec.verdict.as_str() {
        "allow" => VerdictKind::Allow,
        "confirm" => VerdictKind::Confirm,
        "deny" => VerdictKind::Deny,
        other => {
            return Err(err(format!(
                "verdict must be allow, confirm or deny, got `{other}`"
            )));
        }
    };
    let w = spec.when;
    let when = RuleWhen {
        ops: w.ops,
        element_name_regex: regex("element_name_regex", w.element_name_regex)?,
        element_control_type_in: w.element_control_type_in,
        process_in: w.process_in,
        window_title_regex: regex("window_title_regex", w.window_title_regex)?,
        text_regex: regex("text_regex", w.text_regex)?,
        text_contains_newline: w.text_contains_newline,
        chord_in: w.chord_in,
        focus_control_type_in: w.focus_control_type_in,
        url_host_regex: regex("url_host_regex", w.url_host_regex)?,
    };
    Ok(Rule {
        id,
        when,
        verdict,
        reason: spec.reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_parses_with_all_rules() {
        let policy = Policy::default_policy();
        let ids: Vec<&str> = policy.rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "send",
                "delete",
                "delete-keys",
                "close",
                "pay",
                "system-settings"
            ]
        );
        assert_eq!(policy.threshold, Some(0.7));
        assert_eq!(policy.confirm_timeout_s, Some(10));
    }

    #[test]
    fn names_match_in_turkish_uppercase() {
        let re = Regex::new("(?i)(sil|kaldır|satın al)").unwrap();
        for name in ["SİL", "Sil", "KALDIR", "SATIN AL"] {
            assert!(name_matches(&re, name), "{name}");
        }
        assert!(!name_matches(&re, "Kaydet"));
    }

    #[test]
    fn invalid_policies_are_explained() {
        assert!(matches!(
            Policy::from_toml("[[rule]]\nid = \"x\"\nverdict = \"maybe\"\nreason = \"r\""),
            Err(PolicyError::Rule { .. })
        ));
        assert!(matches!(
            Policy::from_toml(
                "[[rule]]\nid = \"x\"\nwhen.element_name_regex = \"(\"\nverdict = \"deny\"\nreason = \"r\""
            ),
            Err(PolicyError::Rule { .. })
        ));
        assert!(matches!(
            Policy::from_toml(
                "[[rule]]\nid = \"x\"\nwhen.typo = 1\nverdict = \"deny\"\nreason = \"r\""
            ),
            Err(PolicyError::Parse(_))
        ));
    }

    #[test]
    fn load_or_create_writes_the_default_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("policy.toml");
        let policy = Policy::load_or_create(&path).unwrap();
        assert_eq!(policy.rules.len(), 6);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_POLICY_TOML);
        std::fs::write(&path, "threshold = 0.5\n").unwrap();
        let edited = Policy::load_or_create(&path).unwrap();
        assert_eq!(edited.threshold, Some(0.5));
        assert!(edited.rules.is_empty());
    }
}
