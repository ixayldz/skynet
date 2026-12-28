//! Task page: the core with what Skynet says, the command console and the readout.

use super::{Panel, signal::Phase, theme, translate};
use eframe::egui::{
    self, Align, Align2, FontId, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers,
    Panel as Side, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, vec2,
};
use skynet_core::Mode;

/// From this width on the activity gets its own column.
const WIDE: f32 = 900.;

const fn mode_name(mode: Mode, tr: bool) -> &'static str {
    match (mode, tr) {
        (Mode::Guide, false) => "Guide",
        (Mode::Guide, true) => "Rehber",
        (Mode::DryRun, false) => "Dry run",
        (Mode::DryRun, true) => "Deneme",
        (Mode::Background, false) => "Background",
        (Mode::Background, true) => "Arka plan",
        (Mode::Drive, false) => "Drive",
        (Mode::Drive, true) => "Kontrol",
    }
}

const fn mode_effect(mode: Mode, tr: bool) -> &'static str {
    match (mode, tr) {
        (Mode::Drive, false) => "Can use your mouse and keyboard.",
        (Mode::Drive, true) => "Fare ve klavyenizi kullanabilir.",
        (Mode::Background, false) => "Can change the target app in the background.",
        (Mode::Background, true) => "Hedef uygulamada arka planda değişiklik yapabilir.",
        (Mode::DryRun, false) => "Simulates actions without input.",
        (Mode::DryRun, true) => "Girdi göndermeden eylemleri simüle eder.",
        (Mode::Guide, false) => "Shows guidance without input.",
        (Mode::Guide, true) => "Girdi göndermeden yol gösterir.",
    }
}

/// What Skynet says about its state.
const fn line(phase: Phase, tr: bool) -> &'static str {
    match (phase, tr) {
        (Phase::Idle, false) => "What should I do?",
        (Phase::Idle, true) => "Ne yapayım?",
        (Phase::Listening, false) => "I'm listening",
        (Phase::Listening, true) => "Dinliyorum",
        (Phase::Thinking, false) => "Thinking",
        (Phase::Thinking, true) => "Düşünüyorum",
        (Phase::Working, false) => "Working on it",
        (Phase::Working, true) => "Yapıyorum",
        (Phase::Waiting, false) => "Waiting for your approval",
        (Phase::Waiting, true) => "Onayınızı bekliyorum",
        (Phase::Paused, false) => "Paused",
        (Phase::Paused, true) => "Durdum",
        (Phase::Done, false) => "Done",
        (Phase::Done, true) => "Tamamdır",
        (Phase::Error, false) => "I couldn't finish",
        (Phase::Error, true) => "Tamamlayamadım",
    }
}

/// `1.2  invoke e12 · ok`: a step of the action trace rather than a sentence.
fn is_step(text: &str) -> bool {
    text.split_once("  ").is_some_and(|(number, _)| {
        number.split_once('.').is_some_and(|(turn, line)| {
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            digits(turn) && digits(line)
        })
    })
}

impl Panel {
    pub(super) fn task_ui(&mut self, ui: &mut Ui) {
        let wide = ui.available_width() >= WIDE;
        if wide {
            Side::right("readout")
                .exact_size(300.)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin {
                    left: 20,
                    right: 0,
                    top: 8,
                    bottom: 0,
                }))
                .show(ui, |ui| self.readout(ui));
        }
        // The console is as high as its content was in the last frame, up to a limit.
        let most = ui.available_height() * 0.66;
        let height = self.console_height.clamp(60., most.max(60.));
        Side::bottom("console")
            .exact_size(height)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new())
            .show(ui, |ui| {
                let shown = ScrollArea::vertical()
                    .id_salt("console-scroll")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.set_max_width(ui.available_width().min(720.));
                            ui.with_layout(Layout::top_down(Align::Min), |ui| self.console(ui));
                        });
                    });
                let needed = shown.content_size.y.ceil();
                if (needed - self.console_height).abs() > 0.5 {
                    self.console_height = needed;
                    ui.ctx().request_repaint();
                }
            });
        egui::CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| self.scene(ui, wide));
    }

    /// The core and, below it, the state in words and the newest message.
    fn scene(&mut self, ui: &mut Ui, wide: bool) {
        let phase = self.phase();
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let words = if self.progress.is_empty() { 64. } else { 100. };
        let radius = ((area.height() - words) / 2.95)
            .min(area.width() / 3.1)
            .clamp(0., 190.);
        let painter = ui.painter_at(area.expand(8.));
        if radius >= 34. {
            let center = egui::pos2(area.center().x, area.top() + (area.height() - words) / 2.);
            self.core.paint(&painter, center, radius);
        }
        let mut text = ui.new_child(
            UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(area.left(), (area.bottom() - words).max(area.top())),
                    area.max,
                ))
                .layout(Layout::top_down(Align::Center)),
        );
        text.spacing_mut().item_spacing.y = 4.;
        let t = translate(self.tr);
        let title = match &self.job {
            Some(job) if job.hands_free && phase == Phase::Idle => {
                t("Speak to me", "Konuşabilirsin")
            }
            Some(job) if job.voice && phase == Phase::Idle => {
                t("Hold the key and speak", "Tuşu basılı tutup konuşun")
            }
            _ => line(phase, self.tr),
        };
        text.label(
            RichText::new(title)
                .size(27.)
                .color(if phase == Phase::Idle {
                    theme::TEXT
                } else {
                    theme::tint(phase)
                }),
        );
        let newest = self
            .progress
            .iter()
            .rev()
            .find(|line| !wide || !is_step(line));
        if let Some(newest) = newest {
            text.set_max_width((area.width() - 24.).min(620.));
            text.add(egui::Label::new(RichText::new(newest).color(theme::DIM)).truncate())
                .on_hover_text(newest);
        }
    }

    fn console(&mut self, ui: &mut Ui) {
        if !self.progress.is_empty() && ui.ctx().content_rect().width() < WIDE + 40. {
            let title = translate(self.tr)("Activity", "Etkinlik");
            egui::CollapsingHeader::new(title)
                .id_salt("activity-narrow")
                .show(ui, |ui| {
                    for text in &self.progress {
                        trace(ui, text);
                    }
                });
        }
        if self.quitting {
            ui.spinner();
        } else if self.job.is_some() {
            self.running(ui);
        } else if self.confirm {
            self.review(ui);
        } else if self.voice {
            self.voice_question(ui);
        } else if let Some(lens) = &mut self.lens {
            if lens.closed(ui, self.tr) {
                self.lens = None;
            }
        } else {
            self.compose(ui);
        }
    }

    fn running(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            if theme::primary(ui, true, t("Stop", "Durdur")).clicked() {
                self.stop();
            }
            ui.small(
                RichText::new(t(
                    "or press Esc twice in any window",
                    "ya da herhangi bir pencerede iki kez Esc'e basın",
                ))
                .color(theme::DIM),
            );
        });
    }

    fn compose(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        self.mode_row(ui);
        let blocked = self.drive_blocked();
        let mut review = false;
        let field = Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1., theme::LINE))
            .corner_radius(4)
            .inner_margin(Margin::symmetric(16, 12));
        let shown = field.show(ui, |ui| {
            let input = ui.add(
                egui::TextEdit::multiline(&mut self.task)
                    .font(FontId::proportional(18.))
                    .frame(Frame::NONE)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                    .hint_text(t(
                        "Describe a task for the target window",
                        "Hedef penceredeki görevi yazın",
                    )),
            );
            review =
                input.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.no_model, t("No model", "Modelsiz"))
                    .on_hover_text(t(
                        "Quick commands and saved routines only",
                        "Yalnızca hızlı komutlar ve kayıtlı tarifler",
                    ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = !blocked && !self.task.trim().is_empty();
                    if theme::primary(ui, ready, t("Review task", "Görevi incele")).clicked() {
                        review = true;
                    }
                    review &= ready;
                    if ui
                        .add_enabled(!blocked, egui::Button::new(t("Speak", "Sesle söyle")))
                        .clicked()
                    {
                        self.voice = true;
                    }
                });
            });
            input.has_focus()
        });
        if shown.inner {
            ui.painter().rect_stroke(
                shown.response.rect,
                4.,
                Stroke::new(1., theme::EMBER.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
        }
        if matches!(self.mode, Mode::Background | Mode::Drive) {
            self.output_check(ui);
        } else {
            self.expected.clear();
        }
        if blocked {
            self.drive_setting(ui);
        }
        if review {
            self.confirm = true;
        }
    }

    fn mode_row(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for mode in [Mode::Guide, Mode::DryRun, Mode::Background, Mode::Drive] {
                ui.selectable_value(&mut self.mode, mode, mode_name(mode, self.tr));
            }
            if ui
                .button(translate(self.tr)("What is this?", "Bu ne?"))
                .clicked()
            {
                self.lens = Some(super::lens::Lens::default());
            }
            ui.label(
                RichText::new(mode_effect(self.mode, self.tr))
                    .small()
                    .color(theme::DIM),
            );
        });
    }

    fn output_check(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        ui.collapsing(
            t(
                "Verify a new output file (optional)",
                "Yeni çıktı dosyasını doğrula (isteğe bağlı)",
            ),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.expected)
                        .desired_width(f32::INFINITY)
                        .hint_text(r"C:\Reports\report.xlsx"),
                );
                ui.small(t(
                    "Use an unused local path. Checks creation and size only. Recipes are disabled.",
                    "Kullanılmayan yerel bir yol girin. Yalnızca oluşum ve boyut kontrol edilir. Tarifler kapatılır.",
                ));
            },
        );
    }

    /// The last look before screen access: what will run, where it goes, how to stop it.
    fn review(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        theme::card(theme::tint(Phase::Waiting)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(self.task.trim()).size(18.));
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    mode_name(self.mode, self.tr),
                    mode_effect(self.mode, self.tr)
                ))
                .color(theme::tint(Phase::Waiting)),
            );
            if self.no_model {
                ui.label(t("Skynet uses local controls only. No model, voice service or MCP. Target apps may still use the network.",
                    "Skynet yalnızca yerel denetimleri kullanır. Model, ses hizmeti ve MCP kapalıdır. Hedef uygulama internete erişebilir."));
            } else {
                ui.label(t("Your task, screen images and app text may be sent to the configured models. Hide sensitive content first.",
                    "Görev, ekran görüntüleri ve uygulama metni yapılandırılan modellere gönderilebilir. Önce hassas içeriği gizleyin."));
                ui.small(format!("{} · {}", self.options.settings.planner, self.options.settings.decider));
            }
            ui.label(t("After starting, switch to the target window within 3 seconds. Press Esc twice to stop.",
                "Başlattıktan sonra 3 saniye içinde hedef pencereye geçin. Durdurmak için iki kez Esc tuşuna basın."));
            ui.horizontal_wrapped(|ui| {
                if theme::primary(ui, true, t("Allow screen access and start", "Ekran erişimine izin ver ve başlat")).clicked() {
                    self.launch(ui.ctx());
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    self.confirm = false;
                }
            });
        });
    }

    /// Activity and the settings that are in force, all read from real values.
    fn readout(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let s = &self.options.settings;
        ui.spacing_mut().interact_size.y = 18.;
        let rows = [
            (
                t("Planner", "Planlayıcı"),
                if self.no_model {
                    t("off", "kapalı").to_owned()
                } else {
                    s.planner.clone()
                },
            ),
            (t("Mode", "Mod"), mode_name(self.mode, self.tr).to_owned()),
            (
                t("Risky steps", "Riskli adımlar"),
                if s.confirmations {
                    t("always ask", "her zaman sorar")
                } else {
                    t("do not ask", "sormaz")
                }
                .to_owned(),
            ),
            (t("Talk key", "Konuşma tuşu"), s.push_to_talk.clone()),
        ];
        egui::Grid::new("facts")
            .num_columns(2)
            .spacing(vec2(14., 7.))
            .show(ui, |ui| {
                for (name, value) in rows {
                    ui.label(RichText::new(name).small().color(theme::DIM));
                    ui.add(egui::Label::new(RichText::new(&value).small()).truncate())
                        .on_hover_text(value);
                    ui.end_row();
                }
            });
        ui.add_space(10.);
        ui.label(t("Activity", "Etkinlik"));
        if self.progress.is_empty() {
            ui.small(
                RichText::new(t(
                    "Steps appear here while a task runs.",
                    "Görev çalışırken adımlar burada görünür.",
                ))
                .color(theme::DIM),
            );
            return;
        }
        ScrollArea::vertical()
            .id_salt("activity")
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 7.;
                for text in &self.progress {
                    trace(ui, text);
                }
            });
    }
}

/// One activity line, with a mark that tells steps from messages.
fn trace(ui: &mut Ui, text: &str) {
    let step = is_step(text);
    ui.horizontal_top(|ui| {
        let (mark, _) = ui.allocate_exact_size(vec2(6., 16.), Sense::hover());
        ui.painter().text(
            mark.center(),
            Align2::CENTER_CENTER,
            if step { "›" } else { "·" },
            FontId::monospace(13.),
            if step { theme::EMBER } else { theme::DIM },
        );
        let text = if step {
            RichText::new(text).monospace().color(theme::DIM)
        } else {
            RichText::new(text)
        };
        ui.add(egui::Label::new(text).wrap());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_told_from_messages() {
        assert!(is_step("1.2  invoke e12 · ok"));
        assert!(is_step("10.31  keys ctrl+s · simulated"));
        for message in [
            "Tamamlandı",
            "\"sürüm 1.2  notları\"",
            "1.  bir",
            "1.2 x",
            "",
        ] {
            assert!(!is_step(message), "{message}");
        }
    }
}
