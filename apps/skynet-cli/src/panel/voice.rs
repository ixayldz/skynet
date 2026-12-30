//! Task page parts for spoken tasks and for turning Drive mode on.

use super::{
    Job, Panel,
    signal::{self, Phase},
    theme, translate,
};
use crate::listen_cmd::{ListenArgs, PanelVoice, listen_in_panel};
use eframe::egui::{Context, RichText, Ui};
use skynet_core::Mode;
use std::{sync::mpsc, thread};
use tokio_util::sync::CancellationToken;

impl Panel {
    /// Drive mode is chosen but not allowed yet, so a task would be refused.
    pub(super) fn drive_blocked(&self) -> bool {
        self.mode == Mode::Drive && !self.options.drive_allowed
    }

    /// Explains Drive mode and turns it on or off. The button is the person's confirmation.
    pub(super) fn drive_setting(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let allowed = self.options.drive_allowed;
        theme::card(theme::LINE).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong(if allowed {
                t("Drive mode is on", "Kontrol modu açık")
            } else {
                t("Drive mode is off", "Kontrol modu kapalı")
            });
            ui.label(t(
                "In Drive mode Skynet moves your mouse and types on your keyboard in the window in front. It pauses when you touch them, and Esc twice stops it. Risky steps still ask.",
                "Kontrol modunda Skynet öndeki pencerede farenizi oynatır ve klavyenizle yazar. Siz dokununca duraklar, iki kez Esc durdurur. Riskli adımlar yine onay ister.",
            ));
            let label = if allowed {
                t("Turn Drive mode off", "Kontrol modunu kapat")
            } else {
                t("Turn Drive mode on", "Kontrol modunu aç")
            };
            if ui.button(label).clicked() {
                if self.desktop.allow_drive(!allowed, true).is_ok() {
                    self.options.drive_allowed = !allowed;
                    self.notice.clear();
                } else {
                    self.notice = t("Settings rejected", "Ayarlar kaydedilemedi").into();
                }
            }
        });
    }

    /// Asks for the microphone and the screen before a push-to-talk session.
    pub(super) fn voice_question(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let hotkey = self.options.settings.push_to_talk.clone();
        let service = self
            .options
            .settings
            .stt
            .rsplit_once('@')
            .map_or_else(
                || {
                    let vendor = self.options.settings.stt.split(':').next();
                    match vendor.unwrap_or_default() {
                        "deepseek" => "api.deepseek.com",
                        "openai" => "api.openai.com",
                        other => other,
                    }
                },
                |(_, url)| url,
            )
            .to_owned();
        theme::card(theme::tint(Phase::Listening)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(t("Speak a task", "Görevi sesle ver")).size(18.));
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.hands_free, false, t("With the key", "Tuşla"));
                ui.selectable_value(&mut self.hands_free, true, t("Without a key", "Tuşsuz sohbet"));
            });
            if self.hands_free {
                hands_free_text(ui, self.tr, &service);
                self.voice_buttons(ui);
                return;
            }
            ui.label(if self.tr {
                format!("{hotkey} tuşunu basılı tutup konuşun, bırakınca görev seçili modda öndeki pencerede başlar.")
            } else {
                format!("Hold {hotkey} and speak. When you release it, the task starts in the chosen mode in the window in front.")
            });
            ui.label(if self.tr {
                format!("Mikrofon yalnızca tuş basılıyken açıktır. Kayıt yazıya çevrilmek için {service} adresine gönderilir. Her sesli görev ayrıca sorulmadan başlar, riskli adımlar yine onay ister. Bitirmek için iki kez Esc'e basın.")
            } else {
                format!("The microphone is on only while the key is held. The recording is sent to {service} to be transcribed. Each spoken task starts without another question, risky steps still ask. Press Esc twice to end.")
            });
            if !self.no_model {
                ui.checkbox(&mut self.early_voice, t(
                    "Start while I speak",
                    "Konuşurken başla",
                ));
                if self.early_voice {
                    ui.label(t(
                        "May send up to three extra audio clips to speech recognition and early text and screen context to the decision and planning models. Extra charges may apply. Opening a known app and scrolling can start while you speak. Everything else waits for release and the final text.",
                        "Ses tanıma servisine en çok üç ek kayıt, karar ve planlama modellerine geçici metin ve ekran bilgisi gönderilebilir. Ek ücret olabilir. Bilinen bir programı açma ve kaydırma siz konuşurken başlayabilir. Diğer her şey tuşu bırakmanızı ve metnin kesinleşmesini bekler.",
                    ));
                }
            }
            self.voice_buttons(ui);
        });
    }

    fn voice_buttons(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        if !self.no_model {
            ui.collapsing(t("Change a running task", "Çalışan görevi değiştir"), |ui| {
                ui.label(t(
                    "Just say what should change: “no, make it blue”, “also add the date”, “never mind”. Without a talk key, add the name Skynet. For a side request say “Skynet, meanwhile, tell me the time”. Previous actions stay in effect.",
                    "Neyin değişeceğini söylemeniz yeter: “hayır, mavi olsun”, “bir de tarihi ekle”, “vazgeç”. Tuşsuz sohbette Skynet adını da söyleyin. Araya iş almak için “Skynet, bu arada saati söyle” deyin. Önceki adımlar geri alınmaz.",
                ));
            });
        }
        ui.horizontal_wrapped(|ui| {
            let start = t(
                "Allow microphone and screen, start",
                "Mikrofona ve ekrana izin ver, başlat",
            );
            if theme::primary(ui, !self.drive_blocked(), start).clicked() {
                self.launch_voice(ui.ctx());
            }
            if ui.button(t("Cancel", "İptal")).clicked() {
                self.voice = false;
            }
        });
    }

    fn launch_voice(&mut self, ctx: &Context) {
        self.voice = false;
        if self.job.is_some() || self.quitting || self.drive_blocked() {
            return;
        }
        self.progress.clear();
        signal::set(Phase::Idle);
        let stop = CancellationToken::new();
        let (sender, updates) = mpsc::channel();
        let host = PanelVoice {
            stop: stop.clone(),
            updates: sender,
            tr: self.tr,
            no_model: self.no_model,
            early_voice: std::mem::take(&mut self.early_voice)
                && !self.hands_free
                && !self.no_model,
        };
        let lang = if self.tr { "tr" } else { "en" };
        let mode = self.mode;
        let hands_free = self.hands_free;
        // Use the service shown during consent, even if the config file changes.
        let stt = self.options.settings.stt.clone();
        let repaint = ctx.clone();
        // The window stays open: it shows what was heard and what is being done.
        let worker = thread::spawn(move || {
            let result = listen_in_panel(
                &ListenArgs {
                    run: true,
                    mode,
                    planner: None,
                    decider: None,
                    stt: Some(&stt),
                    lang: Some(lang),
                    hwnd: None,
                    yes: false,
                    no_overlay: false,
                    hands_free,
                },
                host,
            );
            repaint.request_repaint();
            result
        });
        self.job = Some(Job {
            stop,
            updates,
            worker,
            voice: true,
            hands_free,
        });
    }
}

/// What an open microphone means, before the person allows it.
fn hands_free_text(ui: &mut Ui, tr: bool, service: &str) {
    ui.label(if tr {
        "Konuşun, Skynet yapsın ve cevap versin. Söze \"Skynet\" diye başlayın; cevabından sonra 30 saniye adını söylemeniz gerekmez."
    } else {
        "Speak, and Skynet acts and answers. Start with \"Skynet\"; for 30 seconds after its answer the name is not needed."
    });
    ui.label(if tr {
        format!("Mikrofon oturum bitene kadar açık kalır. Odada duyulan her konuşma, başkalarınınki de, yazıya çevrilmek için {service} adresine gönderilir. Skynet konuşurken dinlemez.")
    } else {
        format!("The microphone stays on until the session ends. All speech in the room, other people's too, is sent to {service} to be transcribed. Skynet does not listen while it speaks.")
    });
    ui.label(if tr {
        "Görevler ayrıca sorulmadan başlar. Riskli adımları yalnızca \"Skynet evet\" ya da tıklama onaylar. Bitirmek için iki kez Esc'e basın."
    } else {
        "Tasks start without another question. Only \"Skynet yes\" or a click approves a risky step. Press Esc twice to end."
    });
}
