//! Task page parts for spoken tasks and for turning Drive mode on.

use super::{Job, Panel, translate};
use crate::listen_cmd::{ListenArgs, PanelVoice, listen_in_panel};
use eframe::egui::{self, Context, Ui};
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
        ui.group(|ui| {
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

    pub(super) fn voice_ui(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let hotkey = self.options.settings.push_to_talk.clone();
        let service = self
            .options
            .settings
            .stt
            .rsplit_once('@')
            .map_or(self.options.settings.stt.as_str(), |(_, url)| url)
            .to_owned();
        ui.separator();
        ui.strong(t("Speak a task", "Görevi sesle ver"));
        ui.label(if self.tr {
            format!("{hotkey} tuşunu basılı tutup konuşun, bırakınca görev seçili modda öndeki pencerede başlar.")
        } else {
            format!("Hold {hotkey} and speak. When you release it, the task starts in the chosen mode in the window in front.")
        });
        if !self.voice {
            if ui
                .add_enabled(
                    !self.confirm && !self.drive_blocked(),
                    egui::Button::new(t("Start voice", "Sesli kullanımı başlat")),
                )
                .clicked()
            {
                self.voice = true;
            }
            return;
        }
        ui.group(|ui| {
            ui.label(if self.tr {
                format!("Mikrofon yalnızca tuş basılıyken açıktır. Kayıt yazıya çevrilmek için {service} adresine gönderilir. Her sesli görev ayrıca sorulmadan başlar, riskli adımlar yine onay ister. Bitirmek için iki kez Esc'e basın.")
            } else {
                format!("The microphone is on only while the key is held. The recording is sent to {service} to be transcribed. Each spoken task starts without another question, risky steps still ask. Press Esc twice to end.")
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(t(
                        "Allow microphone and screen, start",
                        "Mikrofona ve ekrana izin ver, başlat",
                    ))
                    .clicked()
                {
                    self.launch_voice(ui.ctx());
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    self.voice = false;
                }
            });
        });
    }

    fn launch_voice(&mut self, ctx: &Context) {
        self.voice = false;
        if self.job.is_some() || self.quitting || self.drive_blocked() {
            return;
        }
        self.progress.clear();
        let stop = CancellationToken::new();
        let (sender, updates) = mpsc::channel();
        let host = PanelVoice {
            stop: stop.clone(),
            updates: sender,
            tr: self.tr,
            no_model: self.no_model,
        };
        let lang = if self.tr { "tr" } else { "en" };
        let mode = self.mode;
        let repaint = ctx.clone();
        // The window stays open: it shows what was heard and what is being done.
        let worker = thread::spawn(move || {
            let result = listen_in_panel(
                &ListenArgs {
                    run: true,
                    mode,
                    planner: None,
                    decider: None,
                    stt: None,
                    lang: Some(lang),
                    hwnd: None,
                    yes: false,
                    no_overlay: false,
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
        });
    }
}
