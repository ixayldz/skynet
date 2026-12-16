//! `jarvis stt <file.wav>`: transcribe a recording with the configured STT (manual check of
//! `docs/08-AUDIO.md` §3).

use std::path::Path;
use std::time::Instant;

use jarvis_audio::{
    LangHint, OpenAiCompatibleStt, Resampler, SAMPLE_RATE, SileroVad, SttEvent, VadConfig,
    decode_wav, speech_span,
};
use jarvis_core::config::{Config, Language};
use jarvis_core::paths::Paths;
use jarvis_core::secrets::KeyringStore;
use jarvis_models::{Catalog, ProviderString};

use crate::run_cmd::{catalog, resolve_key};
use crate::{EnvironmentError, UsageError};

/// Padding kept around the speech when trimming silence.
const TRIM_PAD_MS: u32 = 200;

/// Builds the STT adapter for a provider string such as
/// `openai-compatible:whisper-1@https://api.openai.com/v1` or `openai:gpt-4o-mini-transcribe`.
pub(crate) fn build_stt(text: &str, catalog: &Catalog) -> anyhow::Result<OpenAiCompatibleStt> {
    if text.trim().starts_with("local:") {
        return Err(UsageError(
            "local speech recognition arrives in T2.8; use an openai-compatible provider"
                .to_owned(),
        )
        .into());
    }
    let provider: ProviderString = text
        .parse()
        .map_err(|e: jarvis_models::ProviderError| UsageError(e.to_string()))?;
    let (base, key_vendor) = if provider.vendor == "openai-compatible" {
        let base = provider.base_url.clone().ok_or_else(|| {
            UsageError("openai-compatible STT needs a base URL: model@https://host/v1".to_owned())
        })?;
        // The OpenAI endpoint uses the OpenAI key; other servers use their own entry.
        let vendor = if base.contains("://api.openai.com") {
            "openai"
        } else {
            "openai-compatible"
        };
        (base, vendor.to_owned())
    } else {
        let vendor = catalog.vendor(&provider.vendor).ok_or_else(|| {
            UsageError(format!(
                "unknown vendor `{}`; see `jarvis models`",
                provider.vendor
            ))
        })?;
        let base = match &provider.base_url {
            Some(base) => base.clone(),
            None => vendor
                .base_url(None)
                .ok_or_else(|| UsageError(format!("vendor `{}` has no base URL", vendor.id)))?
                .to_owned(),
        };
        (base, vendor.id.clone())
    };
    let key = resolve_key(catalog, &key_vendor, &KeyringStore)?;
    OpenAiCompatibleStt::new(&base, &provider.model, key)
        .map_err(|e| UsageError(e.to_string()).into())
}

pub fn stt(
    file: &Path,
    provider: Option<&str>,
    lang: Option<&str>,
    trim: bool,
) -> anyhow::Result<()> {
    let paths = Paths::discover()?;
    let config = Config::load(&paths).map_err(|e| UsageError(e.to_string()))?;
    let catalog = catalog(&paths)?;
    let stt = build_stt(provider.unwrap_or(&config.models.stt), &catalog)?;
    let hint = match lang {
        Some(lang) => LangHint::parse(lang),
        None => match config.language {
            Language::Tr => LangHint::Tr,
            Language::En => LangHint::En,
            Language::Auto => LangHint::Auto,
        },
    };
    let bytes = std::fs::read(file)
        .map_err(|e| UsageError(format!("cannot read {}: {e}", file.display())))?;
    let (mut samples, rate) = decode_wav(&bytes).map_err(UsageError)?;
    if rate != SAMPLE_RATE {
        samples = Resampler::new(rate, SAMPLE_RATE).process(&samples);
    }
    if trim {
        let mut vad = SileroVad::new().map_err(|e| EnvironmentError(e.to_string()))?;
        match speech_span(&mut vad, &samples, VadConfig::default(), TRIM_PAD_MS)
            .map_err(|e| EnvironmentError(e.to_string()))?
        {
            Some((start, end)) => samples = samples[start..end].to_vec(),
            None => {
                println!("no speech found in {}", file.display());
                return Ok(());
            }
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let started = Instant::now();
    let event = runtime.block_on(stt.transcribe(&samples, hint));
    let elapsed = started.elapsed().as_millis();
    match event {
        Ok(SttEvent::Final { text, lang, .. }) => {
            #[allow(clippy::cast_precision_loss)]
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            eprintln!("{seconds:.1} s of audio, language {lang}, {elapsed} ms");
            println!("{text}");
            Ok(())
        }
        Ok(other) => Err(EnvironmentError(format!("unexpected STT event {other:?}")).into()),
        Err(message) => Err(EnvironmentError(message).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_strings_pick_base_url_and_key_vendor() {
        let catalog = Catalog::builtin();
        assert!(
            build_stt(
                "openai-compatible:whisper-1@https://api.openai.com/v1",
                &catalog
            )
            .is_ok()
        );
        assert!(
            build_stt("openai-compatible:whisper-1", &catalog).is_err(),
            "needs a base"
        );
        assert!(build_stt("local:base", &catalog).is_err());
        assert!(build_stt("nosuchvendor:x", &catalog).is_err());
        assert!(build_stt("openai:gpt-4o-mini-transcribe", &catalog).is_ok());
    }
}
