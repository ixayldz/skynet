//! Says why a task or voice session failed: what the person can do about it, then the
//! original reason. Details are redacted and shortened, never dropped.

use super::translate;

/// Longest detail shown in the panel.
const DETAIL_MAX: usize = 400;

/// English and Turkish advice for a failure whose text contains one of the phrases. The
/// first match wins, so specific causes come before general ones.
const ADVICE: &[(&[&str], &str, &str)] = &[
    (
        &["drive mode is off"],
        "Drive mode is off. Turn it on under the task box or in Settings.",
        "Kontrol modu kapalı. Görev kutusunun altından veya Ayarlar'dan açın.",
    ),
    (
        &["speech recognition needs"],
        "Speech recognition has no API key. Add one in Settings > Credential Manager.",
        "Ses tanıma için API anahtarı yok. Ayarlar > Kimlik Bilgisi Yöneticisi bölümünden ekleyin.",
    ),
    (
        &[
            "api key is missing",
            "keys set",
            "was rejected",
            "unauthorized",
        ],
        "The model's API key is missing or was rejected. Add it in Settings > Credential Manager, or choose another model.",
        "Modelin API anahtarı eksik veya reddedildi. Ayarlar > Kimlik Bilgisi Yöneticisi bölümünden ekleyin veya başka bir model seçin.",
    ),
    (
        &["rate limited", "overloaded", "quota", "insufficient"],
        "The model provider is refusing requests for now (limit, load or balance). Try again later or choose another model.",
        "Model sağlayıcısı şu anda istek kabul etmiyor (sınır, yoğunluk veya bakiye). Daha sonra deneyin veya başka bir model seçin.",
    ),
    (
        &["network error", "did not answer in time"],
        "The model could not be reached. Check the internet connection and try again.",
        "Modele ulaşılamadı. İnternet bağlantısını kontrol edip tekrar deneyin.",
    ),
    (
        &["too long for this model"],
        "The window has more content than this model accepts. Choose a model with a larger context.",
        "Penceredeki içerik bu model için fazla uzun. Daha geniş bağlamlı bir model seçin.",
    ),
    (
        &["kill switch, but"],
        "The Esc twice stop key could not be installed, so nothing was started. Close other Skynet windows or key tools and try again.",
        "İki kez Esc ile durdurma kurulamadığı için görev başlatılmadı. Diğer Skynet pencerelerini veya tuş araçlarını kapatıp tekrar deneyin.",
    ),
    (
        &["microphone", "input device"],
        "The microphone could not be used. Check that it is connected and allowed in Windows privacy settings.",
        "Mikrofon kullanılamadı. Bağlı olduğunu ve Windows gizlilik ayarlarında izin verildiğini kontrol edin.",
    ),
    (
        &["select an application outside"],
        "No target window was selected. After starting, click the window to work in within 3 seconds.",
        "Hedef pencere seçilmedi. Başlattıktan sonra 3 saniye içinde çalışılacak pencereye tıklayın.",
    ),
    (
        &["runs as administrator"],
        "The target window runs as administrator, and Skynet does not control such windows.",
        "Hedef pencere yönetici olarak çalışıyor. Skynet bu pencereleri kontrol etmez.",
    ),
    (
        &["paused because you used"],
        "Paused because you used the mouse or keyboard. Start the task again when you are ready.",
        "Fareyi veya klavyeyi kullandığınız için duraklatıldı. Hazır olunca görevi yeniden başlatın.",
    ),
    (
        &["needs your answer"],
        "Skynet has a question. Add the answer to the task and start it again.",
        "Skynet'in bir sorusu var. Yanıtı göreve ekleyip yeniden başlatın.",
    ),
    (
        &[
            "maximum number",
            "task timed out",
            "more than 200 actions",
            "stopped as a runaway",
        ],
        "The task hit a limit before it finished. Split it into smaller steps or raise the limits in Settings.",
        "Görev bitmeden sınıra ulaştı. Görevi küçük adımlara bölün veya Ayarlar'daki sınırları artırın.",
    ),
    (
        &["repeated an action the user cancelled", "you cancelled"],
        "Stopped because you declined a step.",
        "Bir adımı onaylamadığınız için durdu.",
    ),
    (
        &["may already have taken effect"],
        "A confirmed step may already have worked. Check the result before trying again.",
        "Onayladığınız adım zaten gerçekleşmiş olabilir. Tekrar denemeden önce sonucu kontrol edin.",
    ),
    (
        &["private mode"],
        "Private mode hides this window. Choose the allowed app or change private mode.",
        "Gizli mod bu pencereyi okumuyor. İzin verilen uygulamayı seçin veya gizli modu değiştirin.",
    ),
    (
        &["overlay unavailable"],
        "The confirmation window could not be shown, so nothing was started.",
        "Onay penceresi gösterilemediği için görev başlatılmadı.",
    ),
];

/// The failure in the panel's language, with the original reason on a second line.
pub(super) fn explain(error: &anyhow::Error, tr: bool) -> String {
    let t = translate(tr);
    let detail = skynet_core::redact::redact(&format!("{error:#}"));
    let detail = detail.strip_prefix("failed: ").unwrap_or(&detail).trim();
    let lower = detail.to_lowercase();
    let advice = ADVICE
        .iter()
        .find(|(phrases, _, _)| phrases.iter().any(|phrase| lower.contains(phrase)))
        .map_or_else(
            || t("The task could not be completed.", "Görev tamamlanamadı."),
            |(_, en, turkish)| t(en, turkish),
        );
    if detail.is_empty() {
        return advice.to_owned();
    }
    let short: String = detail.chars().take(DETAIL_MAX).collect();
    let more = if short.len() < detail.len() {
        "…"
    } else {
        ""
    };
    format!("{advice}\n{} {short}{more}", t("Reason:", "Neden:"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::model::ModelError;

    #[test]
    fn known_causes_get_advice_and_keep_the_reason() {
        for (reason, tr) in [
            (format!("failed: {}", ModelError::Auth), "API anahtarı"),
            (format!("failed: {}", ModelError::Overloaded), "sağlayıcısı"),
            (format!("failed: {}", ModelError::Timeout), "ulaşılamadı"),
            (format!("failed: {}", ModelError::ContextTooLong), "uzun"),
            (
                "Drive mode is off; set `[safety] allow_drive_mode = true` in skynet.toml".into(),
                "Kontrol modu kapalı",
            ),
            (
                format!("needs your answer: {}", skynet_brain::PAUSED_FOR_USER),
                "duraklatıldı",
            ),
            ("needs your answer: Hangi Ayşe?".into(), "sorusu var"),
        ] {
            let error = anyhow::anyhow!(reason.clone());
            let text = explain(&error, true);
            assert!(text.contains(tr), "{reason}: {text}");
            assert!(text.contains("Neden:"), "{text}");
        }
        assert!(
            explain(&anyhow::anyhow!("needs your answer: Hangi Ayşe?"), true)
                .contains("Hangi Ayşe?")
        );
    }

    #[test]
    fn unknown_causes_show_their_reason_shortened_and_redacted() {
        let secret = format!("sk-{}", "a1".repeat(20));
        let text = explain(
            &anyhow::anyhow!("odd {secret} {}", "word ".repeat(200)),
            false,
        );
        assert!(text.starts_with("The task could not be completed.\nReason: odd"));
        assert!(!text.contains(&secret) && text.ends_with('…'));
        assert!(text.chars().count() < 500);
    }
}
