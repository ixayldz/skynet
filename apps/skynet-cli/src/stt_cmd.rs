//! `skynet stt <file.wav>`: transcribe a recording with the configured STT (manual check of
//! `docs/08-AUDIO.md` §3).

use std::path::Path;
use std::time::Instant;

use skynet_audio::{
    LangHint, OpenAiCompatibleStt, Resampler, SAMPLE_RATE, SileroVad, SttEvent, VadConfig,
    decode_wav, speech_span,
};
use skynet_core::config::{Config, Language};
use skynet_core::paths::Paths;
use skynet_core::secrets::KeyringStore;
use skynet_models::{Catalog, ProviderString};

use crate::run_cmd::{catalog, resolve_key};
use crate::{EnvironmentError, UsageError};

/// Padding kept around the speech when trimming silence.
const TRIM_PAD_MS: u32 = 200;

/// Fails with advice when the speech service needs a key and none is stored. Without this a
/// voice session would start and only fail after the first sentence.
pub(crate) fn check_stt_key(text: &str, catalog: &Catalog) -> anyhow::Result<()> {
    if text.trim() == skynet_desktop::LOCAL_WHISPER_STT {
        return Ok(());
    }
    let (_, vendor, _) = stt_service(text, catalog)?;
    if catalog.vendor(&vendor).is_some_and(|v| v.needs_key())
        && resolve_key(catalog, &vendor, &KeyringStore)?.is_none()
    {
        return Err(UsageError(format!(
            "speech recognition needs a key for {vendor}; store one with `skynet keys set {vendor}`"
        ))
        .into());
    }
    Ok(())
}

/// Builds the STT adapter for a provider string such as
/// `openai-compatible:whisper-1@https://api.openai.com/v1`, `openai:gpt-transcribe` or
/// `deepseek:asr`.
pub(crate) fn build_stt(text: &str, catalog: &Catalog) -> anyhow::Result<OpenAiCompatibleStt> {
    let (base, key_vendor, model) = stt_service(text, catalog)?;
    let key = if text.trim() == skynet_desktop::LOCAL_WHISPER_STT {
        None
    } else {
        resolve_key(catalog, &key_vendor, &KeyringStore)?
    };
    if key_vendor == "deepseek" {
        return OpenAiCompatibleStt::deepseek(&base, key)
            .map_err(|e| UsageError(e.to_string()).into());
    }
    OpenAiCompatibleStt::new(&base, &model, key).map_err(|e| UsageError(e.to_string()).into())
}

/// Base URL, key name and model of a speech recognition provider string.
fn stt_service(text: &str, catalog: &Catalog) -> anyhow::Result<(String, String, String)> {
    if text.trim().starts_with("local:") {
        return Err(UsageError(
            "embedded speech recognition is unavailable; use an OpenAI-compatible loopback server"
                .to_owned(),
        )
        .into());
    }
    let provider: ProviderString = text
        .parse()
        .map_err(|_| UsageError("invalid STT provider".to_owned()))?;
    let (base, key_vendor) = if matches!(provider.vendor.as_str(), "openai" | "openai-compatible") {
        let (base, vendor) = crate::say_cmd::speech_endpoint(&provider)?;
        (base.to_owned(), vendor.to_owned())
    } else {
        let vendor = catalog.vendor(&provider.vendor).ok_or_else(|| {
            UsageError(format!(
                "unknown vendor `{}`; see `skynet models`",
                provider.vendor
            ))
        })?;
        let base = vendor
            .base_url(None)
            .ok_or_else(|| UsageError(format!("vendor `{}` has no base URL", vendor.id)))?
            .to_owned();
        if provider
            .base_url
            .as_deref()
            .is_some_and(|url| url.trim_end_matches('/') != base.trim_end_matches('/'))
        {
            return Err(UsageError(
                "use openai-compatible for a custom transcription endpoint".to_owned(),
            )
            .into());
        }
        (base, vendor.id.clone())
    };
    Ok((base, key_vendor, provider.model))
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
    fn local_whisper_uses_the_fixed_loopback_service_without_credentials() {
        let catalog = Catalog::builtin();
        let preset = skynet_desktop::LOCAL_WHISPER_STT;
        check_stt_key(preset, &catalog).unwrap();
        let (base, _, model) = stt_service(preset, &catalog).unwrap();
        assert_eq!(base, "http://127.0.0.1:8000/v1");
        assert_eq!(model, "whisper-1");
        let adapter = build_stt(preset, &catalog).unwrap();
        assert!(!format!("{adapter:?}").contains("<set>"));
    }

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
        assert!(build_stt("deepseek:asr", &catalog).is_ok());
        for vendor in ["openai", "deepseek"] {
            assert!(
                build_stt(
                    &format!("{vendor}:model@https://api.openai.com.example.org/v1"),
                    &catalog
                )
                .is_err()
            );
        }
    }
}
