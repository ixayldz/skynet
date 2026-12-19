//! Vendor catalog (`docs/04-MODEL-ADAPTERS.md` §1a): vendors, regions, curated models with
//! one recommended default, and the key name. Data, not code: `vendors.toml` is embedded and a
//! user file with the same format adds or replaces vendors.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use crate::provider::ProviderString;

/// The embedded catalog.
pub const DEFAULT_VENDORS_TOML: &str = include_str!("../vendors.toml");

/// The catalog is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CatalogError {
    /// Malformed TOML or unknown fields.
    #[error("vendor catalog is invalid: {0}")]
    Parse(String),
    /// A vendor breaks a catalog rule.
    #[error("vendor `{vendor}`: {message}")]
    Vendor {
        /// Vendor id.
        vendor: String,
        /// What is wrong.
        message: String,
    },
    /// The user file could not be read.
    #[error("cannot read {path}: {message}")]
    Io {
        /// File path.
        path: String,
        /// OS error.
        message: String,
    },
}

/// Which adapter talks to a vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    /// Chat Completions compatible.
    OpenaiCompatible,
    /// Anthropic Messages.
    Anthropic,
    /// `OpenAI` Responses.
    OpenaiResponses,
    /// Gemini.
    Gemini,
}

/// A curated model of a vendor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    /// Exact API id.
    pub id: String,
    /// Display name.
    pub label: String,
    /// Short tags such as `fast`, `smart`, `vision`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Pre-selected when the user picks the vendor.
    #[serde(default)]
    pub recommended: bool,
    /// Accepts images.
    #[serde(default)]
    pub vision: bool,
    /// Date the id was confirmed against the vendor (`None` = from research, unconfirmed).
    #[serde(default)]
    pub verified: Option<String>,
}

/// One vendor entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vendor {
    /// Vendor id: the provider-string vendor and the Credential Manager username.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Adapter used.
    pub adapter: AdapterKind,
    /// Environment variable holding the key (empty: no key needed).
    #[serde(default)]
    pub key_env: String,
    /// Official API docs.
    #[serde(default)]
    pub docs: String,
    /// `GET {base}/models` lists models live.
    #[serde(default)]
    pub list_models: bool,
    /// Runs on this computer (no key, no cloud).
    #[serde(default)]
    pub local: bool,
    /// Region name → base URL.
    pub regions: BTreeMap<String, String>,
    /// Region used when the user picks none.
    pub default_region: String,
    /// Curated models.
    #[serde(default)]
    pub models: Vec<CatalogModel>,
}

impl Vendor {
    /// The pre-selected model, if the vendor has curated models.
    #[must_use]
    pub fn recommended(&self) -> Option<&CatalogModel> {
        self.models.iter().find(|m| m.recommended)
    }

    /// Base URL of `region` (or the default region).
    #[must_use]
    pub fn base_url(&self, region: Option<&str>) -> Option<&str> {
        self.regions
            .get(region.unwrap_or(&self.default_region))
            .map(String::as_str)
    }

    /// True when an API key is required.
    #[must_use]
    pub fn needs_key(&self) -> bool {
        !self.local && !self.key_env.is_empty()
    }

    /// The provider string for `model` in `region` (base URL only when not the default).
    #[must_use]
    pub fn provider_string(&self, model: &str, region: Option<&str>) -> ProviderString {
        let base_url = match region {
            Some(r) if r != self.default_region => self.base_url(Some(r)).map(str::to_owned),
            _ => None,
        };
        ProviderString {
            vendor: self.id.clone(),
            model: model.to_owned(),
            base_url,
        }
    }

    fn validate(&self) -> Result<(), CatalogError> {
        let err = |message: String| CatalogError::Vendor {
            vendor: self.id.clone(),
            message,
        };
        if self.id.is_empty() || self.id.contains(':') || self.id.chars().any(char::is_whitespace) {
            return Err(err("id must be a plain word".to_owned()));
        }
        if !self.regions.contains_key(&self.default_region) {
            return Err(err(format!(
                "default_region `{}` is not in regions",
                self.default_region
            )));
        }
        if let Some(bad) = self
            .regions
            .values()
            .find(|url| !(url.starts_with("http://") || url.starts_with("https://")))
        {
            return Err(err(format!(
                "region URL `{bad}` must start with http:// or https://"
            )));
        }
        let recommended = self.models.iter().filter(|m| m.recommended).count();
        if self.models.is_empty() {
            if !self.list_models {
                return Err(err("needs curated models or list_models = true".to_owned()));
            }
        } else if recommended != 1 {
            return Err(err(format!(
                "exactly one model must be recommended, found {recommended}"
            )));
        }
        if self.models.len() > 5 {
            return Err(err("at most 5 curated models".to_owned()));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogFile {
    #[serde(default)]
    vendor: Vec<Vendor>,
}

/// All vendors in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    vendors: Vec<Vendor>,
}

impl Catalog {
    /// The embedded catalog.
    ///
    /// # Panics
    /// Never: the embedded file is validated by tests.
    #[must_use]
    pub fn builtin() -> Self {
        // invariant: vendors.toml is embedded at compile time and validated in unit tests.
        Self::from_toml(DEFAULT_VENDORS_TOML).unwrap_or_else(|err| unreachable!("{err}"))
    }

    /// Parses and validates a catalog.
    ///
    /// # Errors
    /// Returns [`CatalogError`] for malformed files or rule violations.
    pub fn from_toml(text: &str) -> Result<Self, CatalogError> {
        let file: CatalogFile =
            toml::from_str(text).map_err(|err| CatalogError::Parse(err.to_string()))?;
        for vendor in &file.vendor {
            vendor.validate()?;
        }
        Ok(Self {
            vendors: file.vendor,
        })
    }

    /// Adds the user's vendors: same id replaces, new ids are appended.
    ///
    /// # Errors
    /// Returns [`CatalogError`] when the user file is invalid.
    pub fn merge_user(mut self, text: &str) -> Result<Self, CatalogError> {
        let user = Self::from_toml(text)?;
        for vendor in user.vendors {
            match self.vendors.iter_mut().find(|v| v.id == vendor.id) {
                Some(existing) => *existing = vendor,
                None => self.vendors.push(vendor),
            }
        }
        Ok(self)
    }

    /// The built-in catalog plus `path` when it exists.
    ///
    /// # Errors
    /// Returns [`CatalogError`] when the user file cannot be read or is invalid.
    pub fn load(user_file: &Path) -> Result<Self, CatalogError> {
        match std::fs::read_to_string(user_file) {
            Ok(text) => Self::builtin().merge_user(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::builtin()),
            Err(err) => Err(CatalogError::Io {
                path: user_file.display().to_string(),
                message: err.to_string(),
            }),
        }
    }

    /// Vendors in display order.
    #[must_use]
    pub fn vendors(&self) -> &[Vendor] {
        &self.vendors
    }

    /// A vendor by id.
    #[must_use]
    pub fn vendor(&self, id: &str) -> Option<&Vendor> {
        self.vendors.iter().find(|v| v.id.eq_ignore_ascii_case(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_loads_with_the_requested_vendors() {
        let catalog = Catalog::builtin();
        for id in [
            "deepseek",
            "anthropic",
            "openai",
            "gemini",
            "openrouter",
            "zai",
            "minimax",
            "qwen",
            "ollama",
        ] {
            assert!(catalog.vendor(id).is_some(), "{id}");
        }
        let deepseek = catalog.vendor("deepseek").unwrap();
        assert_eq!(deepseek.recommended().unwrap().id, "deepseek-flash");
        assert_eq!(deepseek.base_url(None), Some("https://api.deepseek.com"));
        assert!(deepseek.needs_key());
        assert!(!catalog.vendor("ollama").unwrap().needs_key());
    }

    #[test]
    fn every_vendor_with_models_has_exactly_one_recommended() {
        for vendor in Catalog::builtin().vendors() {
            if vendor.models.is_empty() {
                assert!(vendor.list_models, "{} must list models live", vendor.id);
            } else {
                assert_eq!(
                    vendor.models.iter().filter(|m| m.recommended).count(),
                    1,
                    "{}",
                    vendor.id
                );
            }
        }
    }

    #[test]
    fn regions_select_base_urls_in_provider_strings() {
        let catalog = Catalog::builtin();
        let qwen = catalog.vendor("qwen").unwrap();
        assert_eq!(
            qwen.provider_string("qwen3.7-plus", None).to_string(),
            "qwen:qwen3.7-plus"
        );
        assert_eq!(
            qwen.provider_string("qwen3.7-plus", Some("beijing"))
                .to_string(),
            "qwen:qwen3.7-plus@https://dashscope.aliyuncs.com/compatible-mode/v1"
        );
        let zai = catalog.vendor("zai").unwrap();
        assert_eq!(
            zai.base_url(Some("coding-plan")),
            Some("https://api.z.ai/api/coding/paas/v4")
        );
    }

    #[test]
    fn user_file_replaces_and_extends_vendors() {
        let user = r#"
[[vendor]]
id = "deepseek"
name = "DeepSeek (mine)"
adapter = "openai_compatible"
key_env = "DEEPSEEK_API_KEY"
default_region = "global"
regions = { global = "https://api.deepseek.com" }
models = [{ id = "deepseek-v4-pro", label = "Pro", recommended = true }]

[[vendor]]
id = "mylab"
name = "My lab server"
adapter = "openai_compatible"
default_region = "lan"
local = true
regions = { lan = "http://192.168.1.20:8000/v1" }
models = [{ id = "lab-7b", label = "Lab 7B", recommended = true }]
"#;
        let catalog = Catalog::builtin().merge_user(user).unwrap();
        let deepseek = catalog.vendor("deepseek").unwrap();
        assert_eq!(deepseek.name, "DeepSeek (mine)");
        assert_eq!(deepseek.recommended().unwrap().id, "deepseek-v4-pro");
        assert_eq!(catalog.vendors().last().unwrap().id, "mylab");
        assert_eq!(
            catalog.vendors().len(),
            Catalog::builtin().vendors().len() + 1
        );
    }

    #[test]
    fn rule_violations_are_explained() {
        let two_recommended = r#"
[[vendor]]
id = "x"
name = "X"
adapter = "openai_compatible"
default_region = "g"
regions = { g = "https://x" }
models = [{ id = "a", label = "A", recommended = true }, { id = "b", label = "B", recommended = true }]
"#;
        assert!(matches!(
            Catalog::from_toml(two_recommended),
            Err(CatalogError::Vendor { .. })
        ));
        let bad_region = r#"
[[vendor]]
id = "x"
name = "X"
adapter = "openai_compatible"
default_region = "missing"
regions = { g = "https://x" }
list_models = true
"#;
        assert!(Catalog::from_toml(bad_region).is_err());
        assert!(Catalog::from_toml("[[vendor]]\nid = \"x\"\ntypo = 1\n").is_err());
    }

    #[test]
    fn missing_user_file_means_builtin() {
        let dir = std::env::temp_dir().join("skynet-no-such-dir-for-test");
        assert_eq!(
            Catalog::load(&dir.join("vendors.toml")).unwrap(),
            Catalog::builtin()
        );
    }
}
