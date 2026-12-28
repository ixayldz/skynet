use super::{Desktop, INVALID, ModelChoice, Result, SecretStore, validate_text};
use skynet_core::model::{ChatRequest, StreamEvent};
use skynet_models::{ProviderString, Registry, Vendor, create_adapter, list_vendor_models};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
const LIMIT: Duration = Duration::from_secs(15);
const KEY: &str = "Credential unavailable";
const FAILED: &str = "Model request failed";

/// `DeepSeek`'s speech recognition; it has no model choice.
pub const DEEPSEEK_STT: &str = "deepseek:asr";

/// Fixed, keyless loopback preset for an existing Whisper server.
pub const LOCAL_WHISPER_STT: &str = "openai-compatible:whisper-1@http://127.0.0.1:8000/v1";

pub(super) fn validate_audio(value: &str) -> Result<()> {
    let p: ProviderString = value.parse().map_err(|_| INVALID)?;
    if !p
        .model
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(INVALID);
    }
    match (p.vendor.as_str(), p.base_url.as_deref()) {
        ("openai", None) | ("openai-compatible", Some("https://api.openai.com/v1")) => Ok(()),
        _ => Err(INVALID),
    }
}

impl<S: SecretStore> Desktop<S> {
    pub async fn test_audio(&self, role: &str, provider: &str) -> Result<bool> {
        use skynet_audio::{
            LangHint, OpenAiCompatibleStt, OpenAiCompatibleTts, SAMPLE_RATE, SttEvent,
        };
        const BASE: &str = "https://api.openai.com/v1";
        let models = super::Config::load_with_env(&self.paths.config_file(), &Default::default())
            .map_err(|_| INVALID)?
            .models;
        let saved = match role {
            "stt" => models.stt,
            "tts" => models.tts,
            _ => return Err(INVALID),
        };
        if saved != provider {
            return Err(INVALID);
        }
        #[cfg(windows)]
        if role == "tts" && provider == "windows" {
            return tokio::task::spawn_blocking(|| {
                use skynet_audio::{Synth, WindowsSynth};
                WindowsSynth::new()
                    .and_then(|s| s.synthesize("Hello.", "en"))
                    .map(|pcm| !pcm.samples.is_empty())
                    .map_err(|_| FAILED)
            })
            .await
            .map_err(|_| FAILED)?;
        }
        if role == "stt" && matches!(provider, DEEPSEEK_STT | LOCAL_WHISPER_STT) {
            let stt = if provider == LOCAL_WHISPER_STT {
                let p: ProviderString = provider.parse().map_err(|_| INVALID)?;
                OpenAiCompatibleStt::new(p.base_url.as_deref().ok_or(INVALID)?, &p.model, None)
            } else {
                let vendor = self.catalog.vendor("deepseek").ok_or(INVALID)?;
                let base = vendor.base_url(None).ok_or(INVALID)?;
                OpenAiCompatibleStt::deepseek(base, self.key(vendor)?)
            }
            .map_err(|_| FAILED)?;
            let silence = vec![0.0; SAMPLE_RATE as usize];
            let heard = tokio::time::timeout(LIMIT, stt.transcribe(&silence, LangHint::Auto));
            return Ok(matches!(heard.await, Ok(Ok(SttEvent::Final { .. }))));
        }
        validate_text(provider)?;
        validate_audio(provider)?;
        let p: ProviderString = provider.parse().map_err(|_| INVALID)?;
        let key = self.key(self.catalog.vendor("openai").ok_or(INVALID)?)?;
        tokio::time::timeout(LIMIT, async {
            if role == "stt" {
                let stt = OpenAiCompatibleStt::new(BASE, &p.model, key).map_err(|_| FAILED)?;
                let silence = vec![0.0; SAMPLE_RATE as usize];
                Ok(matches!(
                    stt.transcribe(&silence, LangHint::En).await,
                    Ok(SttEvent::Final { .. })
                ))
            } else {
                let tts = OpenAiCompatibleTts::new(BASE, &p.model, key).map_err(|_| FAILED)?;
                tts.probe().await.map_err(|_| FAILED)?;
                Ok(true)
            }
        })
        .await
        .map_err(|_| FAILED)?
    }

    // Resolve only exact catalog selections. IPC never supplies an arbitrary destination for a key.
    pub(super) fn provider(&self, id: &str) -> Result<(&Vendor, ProviderString)> {
        for v in self.catalog.vendors().iter().filter(|v| v.id != "fake") {
            for m in &v.models {
                for region in v.regions.keys() {
                    let p = v.provider_string(&m.id, Some(region));
                    if p.to_string() == id {
                        return Ok((v, p));
                    }
                }
            }
        }
        let live = self.live.lock().map_err(|_| FAILED)?;
        for ((vendor, region), ids) in live.iter() {
            let v = self.catalog.vendor(vendor).ok_or(INVALID)?;
            for model in ids {
                let p = v.provider_string(model, Some(region));
                if p.to_string() == id {
                    return Ok((v, p));
                }
            }
        }
        Err(INVALID)
    }

    pub fn save_key(&self, provider: &str, key: &str) -> Result<()> {
        if !self.catalog.vendor(provider).is_some_and(Vendor::needs_key)
            || key.trim().is_empty()
            || key.chars().any(char::is_control)
        {
            return Err(KEY);
        }
        self.store.set(provider, key.trim()).map_err(|_| KEY)
    }

    fn key(&self, v: &Vendor) -> Result<Option<String>> {
        if let Ok(k) = std::env::var(&v.key_env) {
            if !k.is_empty() {
                return Ok(Some(k));
            }
        }
        let key = self.store.get(&v.id).map_err(|_| KEY)?;
        if key.is_none() && v.needs_key() {
            return Err(KEY);
        }
        Ok(key)
    }

    pub async fn list_models(&self, provider: &str, region: &str) -> Result<Vec<ModelChoice>> {
        let v = self.catalog.vendor(provider).ok_or(INVALID)?;
        if !v.list_models || v.id == "fake" {
            return Err(FAILED);
        }
        let url = v.regions.get(region).ok_or(INVALID)?;
        let key = self.key(v)?;
        let ids = tokio::time::timeout(LIMIT, list_vendor_models(v.adapter, url, key.as_deref()))
            .await
            .map_err(|_| FAILED)?
            .map_err(|_| FAILED)?;
        self.remember_models(v, region, ids, key.as_deref())
    }

    // Keep live names only. Reconstruct destinations from the catalog.
    pub(super) fn remember_models(
        &self,
        v: &Vendor,
        region: &str,
        ids: Vec<String>,
        key: Option<&str>,
    ) -> Result<Vec<ModelChoice>> {
        let ids: std::collections::BTreeSet<_> = ids
            .into_iter()
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 200
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
                    && !id.split('/').any(|part| matches!(part, "" | "." | ".."))
                    && !key.is_some_and(|k| !k.is_empty() && id.contains(k))
                    && validate_text(id).is_ok()
            })
            .take(4096)
            .collect();
        let choices = ids
            .iter()
            .map(|id| ModelChoice {
                id: id.clone(),
                label: id.clone(),
                recommended: false,
                providers: [(
                    region.to_owned(),
                    v.provider_string(id, Some(region)).to_string(),
                )]
                .into(),
            })
            .collect();
        self.live
            .lock()
            .map_err(|_| FAILED)?
            .insert((v.id.clone(), region.to_owned()), ids);
        Ok(choices)
    }

    pub async fn test_model(&self, provider: &str) -> Result<bool> {
        let (v, p) = self.provider(provider)?;
        let adapter = create_adapter(&p, &self.catalog, &Registry::builtin(), self.key(v)?)
            .map_err(|_| FAILED)?;
        let cancel = CancellationToken::new();
        let probe = async {
            let mut request = ChatRequest::simple("Connectivity check.", "Reply with OK.");
            request.max_output_tokens = 32;
            let mut events = adapter
                .stream(request, cancel.clone())
                .await
                .map_err(|_| FAILED)?;
            let mut output = false;
            while let Some(event) = std::future::poll_fn(|cx| events.as_mut().poll_next(cx)).await {
                match event {
                    StreamEvent::TextDelta(t) | StreamEvent::ActLine(t) => {
                        output |= !t.trim().is_empty()
                    }
                    StreamEvent::Done { .. } => return Ok(output),
                    StreamEvent::Error(_) => return Err(FAILED),
                    _ => {}
                }
            }
            Err(FAILED)
        };
        let result = tokio::time::timeout(LIMIT, probe).await;
        cancel.cancel();
        result.map_err(|_| FAILED)?
    }
}
