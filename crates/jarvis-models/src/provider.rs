//! Provider strings `vendor:model[@base_url]` (`docs/04-MODEL-ADAPTERS.md` §1).
//!
//! Split on the FIRST `:` (model ids may contain `:`, e.g. `ollama:qwen3-vl:8b`) and on the
//! LAST `@` for the base URL (only when what follows looks like an `http(s)://` URL, so
//! model ids containing `@` stay intact).

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// A parsed provider string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderString {
    /// Vendor id, e.g. `anthropic`, `deepseek`, `ollama`.
    pub vendor: String,
    /// Model id as the vendor's API expects it.
    pub model: String,
    /// Base URL override.
    pub base_url: Option<String>,
}

/// A provider string could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid provider string `{input}`: {reason} (expected vendor:model[@https://base/url])")]
pub struct ProviderError {
    /// The text that failed.
    pub input: String,
    /// Why.
    pub reason: &'static str,
}

impl FromStr for ProviderString {
    type Err = ProviderError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let err = |reason| ProviderError {
            input: input.to_owned(),
            reason,
        };
        let text = input.trim();
        let (vendor, rest) = text.split_once(':').ok_or_else(|| err("missing `:`"))?;
        if vendor.is_empty() || vendor.chars().any(char::is_whitespace) {
            return Err(err("empty or invalid vendor"));
        }
        let (model, base_url) = match rest.rsplit_once('@') {
            Some((model, base)) if base.starts_with("http://") || base.starts_with("https://") => {
                (model, Some(base.trim_end_matches('/').to_owned()))
            }
            _ => (rest, None),
        };
        if model.is_empty() || model.chars().any(char::is_whitespace) {
            return Err(err("empty or invalid model"));
        }
        Ok(Self {
            vendor: vendor.to_ascii_lowercase(),
            model: model.to_owned(),
            base_url,
        })
    }
}

impl fmt::Display for ProviderString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vendor, self.model)?;
        if let Some(base) = &self.base_url {
            write!(f, "@{base}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> ProviderString {
        s.parse().unwrap()
    }

    #[test]
    fn parses_every_table_row() {
        for (input, vendor, model, base) in [
            (
                "anthropic:claude-sonnet-5-5",
                "anthropic",
                "claude-sonnet-5-5",
                None,
            ),
            ("openai:gpt-x", "openai", "gpt-x", None),
            ("gemini:gemini-pro", "gemini", "gemini-pro", None),
            (
                "openrouter:anthropic/claude-haiku-5-5",
                "openrouter",
                "anthropic/claude-haiku-5-5",
                None,
            ),
            ("ollama:qwen3-vl:8b", "ollama", "qwen3-vl:8b", None),
            ("lmstudio:local-model", "lmstudio", "local-model", None),
            ("vllm:my/model", "vllm", "my/model", None),
            ("llamacpp:any", "llamacpp", "any", None),
            (
                "openai-compatible:my-model@http://127.0.0.1:8000/v1",
                "openai-compatible",
                "my-model",
                Some("http://127.0.0.1:8000/v1"),
            ),
            (
                "deepseek:deepseek-flash",
                "deepseek",
                "deepseek-flash",
                None,
            ),
            ("zai:glm-5.4", "zai", "glm-5.4", None),
            ("minimax:MiniMax-M4", "minimax", "MiniMax-M4", None),
            ("qwen:qwen3.8-max", "qwen", "qwen3.8-max", None),
            ("fake:script.txt", "fake", "script.txt", None),
        ] {
            let p = parse(input);
            assert_eq!(p.vendor, vendor, "{input}");
            assert_eq!(p.model, model, "{input}");
            assert_eq!(p.base_url.as_deref(), base, "{input}");
            assert_eq!(p.to_string(), input, "round trip {input}");
        }
    }

    #[test]
    fn at_signs_inside_model_ids_are_kept() {
        let p = parse("openai-compatible:team@v2@https://host/v1/");
        assert_eq!(p.model, "team@v2");
        assert_eq!(p.base_url.as_deref(), Some("https://host/v1"));
        let p = parse("vllm:org@model");
        assert_eq!(p.model, "org@model");
        assert_eq!(p.base_url, None);
    }

    #[test]
    fn rejects_malformed_strings() {
        for bad in [
            "",
            "anthropic",
            ":model",
            "anthropic:",
            "an thropic:x",
            "x:a b",
            "x:@https://h",
        ] {
            assert!(bad.parse::<ProviderString>().is_err(), "{bad:?}");
        }
    }
}
