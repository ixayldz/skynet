//! Builds the adapter for a provider string from the catalog and the registry.

use std::sync::Arc;

use jarvis_core::model::{ModelAdapter, ModelError, ModelId};

use crate::anthropic::AnthropicMessages;
use crate::catalog::{AdapterKind, Catalog, Vendor};
use crate::fake::FakeAdapter;
use crate::gemini::Gemini;
use crate::openai_compat::OpenAiCompatible;
use crate::provider::ProviderString;
use crate::registry::Registry;

/// Seed of the fake adapter's chunking when built from a provider string.
const FAKE_SEED: u64 = 42;

/// Default base URLs of OpenAI-compatible servers that are not in the catalog.
fn builtin_base(vendor: &str) -> Option<&'static str> {
    match vendor {
        "vllm" => Some("http://127.0.0.1:8000/v1"),
        "llamacpp" => Some("http://127.0.0.1:8080/v1"),
        _ => None,
    }
}

/// Environment variable with the key of `vendor` (catalog first, then the §3 names).
#[must_use]
pub fn key_env_for(catalog: &Catalog, vendor: &str) -> Option<String> {
    if let Some(v) = catalog.vendor(vendor) {
        return (!v.key_env.is_empty()).then(|| v.key_env.clone());
    }
    match vendor {
        "openai-compatible" => Some("OPENAI_COMPATIBLE_API_KEY".to_owned()),
        _ => None,
    }
}

/// Creates an adapter for `provider`. `key` is the API key (from the environment or the
/// credential store), never logged.
///
/// # Errors
/// Returns [`ModelError`] for unknown vendors, missing base URLs or keys, unreadable fake
/// scripts, or adapters that are not implemented yet.
pub fn create_adapter(
    provider: &ProviderString,
    catalog: &Catalog,
    registry: &Registry,
    key: Option<String>,
) -> Result<Arc<dyn ModelAdapter>, ModelError> {
    let id = provider.to_string();
    let caps = registry.caps_for(&id);
    if provider.vendor == "fake" {
        let script = std::fs::read_to_string(&provider.model).map_err(|err| {
            ModelError::other(&format!(
                "cannot read fake script {}: {err}",
                provider.model
            ))
        })?;
        return Ok(Arc::new(FakeAdapter::from_script(
            id, &script, caps, FAKE_SEED,
        )));
    }
    let vendor: Option<&Vendor> = catalog.vendor(&provider.vendor);
    let kind = match (vendor, provider.vendor.as_str()) {
        (Some(v), _) => v.adapter,
        (None, "openai-compatible" | "vllm" | "llamacpp") => AdapterKind::OpenaiCompatible,
        (None, other) => {
            return Err(ModelError::other(&format!(
                "unknown vendor `{other}`; run `jarvis models` to see the list"
            )));
        }
    };
    let base_url = provider
        .base_url
        .clone()
        .or_else(|| vendor.and_then(|v| v.base_url(None)).map(str::to_owned))
        .or_else(|| builtin_base(&provider.vendor).map(str::to_owned))
        .ok_or_else(|| {
            ModelError::other(&format!(
                "`{id}` needs a base URL: {}:<model>@http://host:port/v1",
                provider.vendor
            ))
        })?;
    if vendor.is_some_and(Vendor::needs_key) && key.as_deref().is_none_or(str::is_empty) {
        return Err(ModelError::Auth);
    }
    match kind {
        AdapterKind::OpenaiCompatible => Ok(Arc::new(OpenAiCompatible::new(
            ModelId(id),
            caps,
            &provider.vendor,
            &base_url,
            &provider.model,
            key,
        )?)),
        AdapterKind::Anthropic => Ok(Arc::new(AnthropicMessages::new(
            ModelId(id),
            caps,
            &base_url,
            &provider.model,
            key.unwrap_or_default(),
        )?)),
        AdapterKind::Gemini => Ok(Arc::new(Gemini::new(
            ModelId(id),
            caps,
            &base_url,
            &provider.model,
            key.unwrap_or_default(),
        )?)),
        AdapterKind::OpenaiResponses => Err(not_yet("OpenAI Responses", "T1.10")),
    }
}

fn not_yet(name: &str, task: &str) -> ModelError {
    ModelError::other(&format!(
        "the {name} adapter is not implemented yet (ROADMAP {task}); pick another vendor"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(provider: &str, key: Option<&str>) -> Result<Arc<dyn ModelAdapter>, ModelError> {
        create_adapter(
            &provider.parse().unwrap(),
            &Catalog::builtin(),
            &Registry::builtin(),
            key.map(str::to_owned),
        )
    }

    #[test]
    fn builds_openai_compatible_vendors() {
        let deepseek = make("deepseek:deepseek-flash", Some("k")).unwrap();
        assert_eq!(deepseek.id().0, "deepseek:deepseek-flash");
        assert!(
            make("ollama:qwen3-vl:8b", None).is_ok(),
            "local vendors need no key"
        );
        assert!(make("vllm:my/model", None).is_ok());
        assert!(make("openai-compatible:x@http://127.0.0.1:9/v1", None).is_ok());
    }

    #[test]
    fn explains_what_is_missing() {
        assert_eq!(
            make("deepseek:deepseek-flash", None).err(),
            Some(ModelError::Auth)
        );
        assert!(
            matches!(make("openai-compatible:x", None), Err(ModelError::Other(m)) if m.contains("base URL"))
        );
        assert!(
            matches!(make("nope:x", None), Err(ModelError::Other(m)) if m.contains("unknown vendor"))
        );
        assert!(make("anthropic:claude-sonnet-5-5", Some("k")).is_ok());
        assert_eq!(
            make("anthropic:claude-sonnet-5-5", None).err(),
            Some(ModelError::Auth)
        );
        assert!(
            matches!(make("openai:x", Some("k")), Err(ModelError::Other(m)) if m.contains("T1.10"))
        );
    }

    #[test]
    fn key_names_come_from_the_catalog() {
        let catalog = Catalog::builtin();
        assert_eq!(
            key_env_for(&catalog, "qwen").as_deref(),
            Some("DASHSCOPE_API_KEY")
        );
        assert_eq!(key_env_for(&catalog, "ollama"), None);
        assert_eq!(
            key_env_for(&catalog, "openai-compatible").as_deref(),
            Some("OPENAI_COMPATIBLE_API_KEY")
        );
    }
}
