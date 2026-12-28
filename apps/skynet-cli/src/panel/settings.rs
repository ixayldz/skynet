//! Settings page: preferences, planner, privacy, limits and keys.

use super::{Panel, translate};
use eframe::egui::{self, Ui};
use skynet_core::{
    Mode,
    config::{ImagePolicy, Language},
};

impl Panel {
    pub(super) fn settings(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        self.connections.show(ui, self.tr);
        ui.heading(t("Preferences", "Tercihler"));
        ui.checkbox(
            &mut self.prefs.economy,
            t(
                "Use lower-cost models from the same provider",
                "Aynı sağlayıcının daha ekonomik modellerini kullan",
            ),
        );
        if self.prefs.economy {
            ui.label(t(
                "Optional model ID from this provider, without a provider prefix",
                "Bu sağlayıcıdan isteğe bağlı model kimliği, sağlayıcı öneki olmadan",
            ));
            ui.add(
                egui::TextEdit::singleline(&mut self.prefs.economy_model).hint_text(t(
                    "Automatic selection from catalog",
                    "Katalogdan otomatik seçim",
                )),
            );
        }
        ui.checkbox(
            &mut self.prefs.remember_mode,
            t(
                "Remember Guide or Dry run",
                "Rehber veya Deneme modunu hatırla",
            ),
        );
        ui.heading(t("Planner", "Planlayıcı"));
        ui.label(&self.options.settings.planner);
        for v in &self.options.vendors {
            ui.collapsing(&v.name, |ui| {
                for model in &v.models {
                    for (region, id) in &model.providers {
                        if ui
                            .selectable_label(
                                *id == self.options.settings.planner,
                                format!("{} · {region}", model.label),
                            )
                            .clicked()
                        {
                            self.options.settings.planner.clone_from(id);
                            self.provider.clone_from(&v.id);
                            self.key.clear();
                            self.notice.clear();
                        }
                    }
                }
            });
        }
        ui.heading(t("Speech recognition", "Konuşma tanıma"));
        ui.horizontal_wrapped(|ui| {
            for (id, label) in [
                (skynet_desktop::DEEPSEEK_STT, "DeepSeek"),
                ("openai:gpt-transcribe", "OpenAI"),
                (
                    skynet_desktop::LOCAL_WHISPER_STT,
                    t("Whisper · Local only", "Whisper · Yalnızca yerel"),
                ),
            ] {
                ui.selectable_value(&mut self.options.settings.stt, id.to_owned(), label);
            }
        });
        if self.options.settings.stt == skynet_desktop::LOCAL_WHISPER_STT {
            ui.label(t(
                "Requires a running Whisper server (whisper-1) at http://127.0.0.1:8000/v1. No key or cloud fallback. The planner may still receive the transcript.",
                "http://127.0.0.1:8000/v1 adresinde çalışan bir Whisper sunucusu (whisper-1) gerekir. Anahtar kullanılmaz, buluta geçilmez. Planlayıcı konuşma metnini alabilir.",
            ));
        } else {
            ui.small(t(
                "Uses the same key as that provider's models. The recording is sent there.",
                "O sağlayıcının modelleriyle aynı anahtarı kullanır. Kayıt oraya gönderilir.",
            ));
        }
        self.drive_setting(ui);
        let s = &mut self.options.settings;
        ui.collapsing(t("Privacy and limits", "Gizlilik ve sınırlar"), |ui| {
            if s.confirmations {
                ui.label(t(
                    "Risky actions require confirmation.",
                    "Riskli işlemler onay gerektirir.",
                ));
            } else {
                ui.checkbox(
                    &mut s.confirmations,
                    t("Ask before risky actions", "Riskli işlemlerden önce sor"),
                );
            }
            ui.label(t("Include screenshots", "Ekran görüntüsü ekle"));
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut s.image_policy, ImagePolicy::Never, t("Never", "Asla"));
                ui.selectable_value(
                    &mut s.image_policy,
                    ImagePolicy::Auto,
                    t("When needed", "Gerektiğinde"),
                );
                ui.selectable_value(
                    &mut s.image_policy,
                    ImagePolicy::Always,
                    t("Always", "Her zaman"),
                );
            });
            ui.label(t(
                "Window text can still be included.",
                "Pencere metni yine de gönderilebilir.",
            ));
            ui.horizontal(|ui| {
                ui.label(t("Maximum turns", "En fazla tur"));
                ui.add(egui::DragValue::new(&mut s.max_turns).range(1..=1000));
            });
            ui.horizontal(|ui| {
                ui.label(t("Maximum actions", "En fazla işlem"));
                ui.add(egui::DragValue::new(&mut s.max_actions).range(1..=10000));
            });
            ui.checkbox(
                &mut s.tts_enabled,
                t("Speak replies", "Yanıtları seslendir"),
            );
        });
        if ui
            .button(t("Save settings and language", "Ayarları ve dili kaydet"))
            .clicked()
        {
            let saved = self.desktop.get_settings().and_then(|snapshot| {
                let mut s = snapshot.settings;
                s.language = if self.tr { Language::Tr } else { Language::En };
                s.planner.clone_from(&self.options.settings.planner);
                s.stt.clone_from(&self.options.settings.stt);
                s.confirmations = self.options.settings.confirmations;
                s.image_policy = self.options.settings.image_policy;
                s.max_turns = self.options.settings.max_turns;
                s.max_actions = self.options.settings.max_actions;
                s.tts_enabled = self.options.settings.tts_enabled;
                self.desktop.save_settings(s)
            });
            self.prefs.tr = Some(self.tr);
            self.prefs.guide = self.mode == Mode::Guide;
            self.notice = if saved.is_err() {
                t("Settings rejected", "Ayarlar kaydedilemedi")
            } else if self.prefs.save() {
                t("Settings saved", "Ayarlar kaydedildi")
            } else {
                t("Preferences could not be saved", "Tercihler kaydedilemedi")
            }
            .into();
        }
        ui.separator();
        ui.heading(t("Credential Manager", "Kimlik Bilgisi Yöneticisi"));
        egui::ComboBox::from_label(t("Provider", "Sağlayıcı"))
            .selected_text(&self.provider)
            .show_ui(ui, |ui| {
                for v in self.options.vendors.iter().filter(|v| v.needs_key) {
                    if ui
                        .selectable_value(&mut self.provider, v.id.clone(), &v.name)
                        .changed()
                    {
                        self.key.clear();
                    }
                }
            });
        ui.add(
            egui::TextEdit::singleline(&mut self.key)
                .password(true)
                .hint_text(t("API key", "API anahtarı"))
                .id_salt(&self.provider),
        );
        if ui
            .add_enabled(
                !self.provider.is_empty() && !self.key.trim().is_empty(),
                egui::Button::new(t("Save key", "Anahtarı kaydet")),
            )
            .clicked()
        {
            self.notice = if self.desktop.save_key(&self.provider, &self.key).is_ok() {
                t("Key saved", "Anahtar kaydedildi")
            } else {
                t("Could not save key", "Anahtar kaydedilemedi")
            }
            .into();
            self.key.clear();
        }
        ui.label(&self.notice);
    }
}
