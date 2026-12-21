//! Native control panel. Only an explicit confirmation starts a worker.
pub(crate) mod preferences;
mod problem;
mod routines;
mod runner;
mod schedule;
mod tray;
mod voice;

use eframe::egui::{self, Context, Ui, ViewportCommand as Window};
use skynet_core::{
    Mode,
    config::{ImagePolicy, Language},
};
use skynet_desktop::{Desktop, Snapshot};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Most activity lines kept on screen; a voice session can run for a long time.
const PROGRESS_MAX: usize = 200;

/// Why something failed, in the panel's language.
pub(crate) fn explain(error: &anyhow::Error, tr: bool) -> String {
    problem::explain(error, tr)
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Task,
    Routines,
    Schedule,
    Settings,
    History,
}

struct Job {
    stop: CancellationToken,
    updates: mpsc::Receiver<String>,
    worker: thread::JoinHandle<anyhow::Result<()>>,
}

struct Panel {
    prefs: preferences::Preferences,
    desktop: Desktop,
    options: Snapshot,
    tr: bool,
    tab: Tab,
    task: String,
    expected: String,
    no_model: bool,
    mode: Mode,
    confirm: bool,
    /// The voice session's permission question is open.
    voice: bool,
    job: Option<Job>,
    progress: Vec<String>,
    quitting: bool,
    events: mpsc::Receiver<tray::Event>,
    tray: tray::Tray,
    editor: routines::Editor,
    schedule: schedule::Page,
    checked: Instant,
    pending: Option<String>,
    history: Option<Vec<skynet_desktop::Run>>,
    rows: Option<Vec<skynet_desktop::Row>>,
    provider: String,
    key: String,
    notice: String,
}

pub fn open() -> anyhow::Result<()> {
    let desktop = Desktop::discover().map_err(anyhow::Error::msg)?;
    let options = desktop.get_settings().map_err(anyhow::Error::msg)?;
    let prefs = preferences::Preferences::load();
    let tr = prefs
        .tr
        .unwrap_or(options.settings.language == Language::Tr);
    let mode = if prefs.remember_mode && prefs.guide {
        Mode::Guide
    } else {
        Mode::DryRun
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([580., 660.])
            .with_min_inner_size([390., 460.]),
        ..Default::default()
    };
    eframe::run_native(
        "Skynet",
        native,
        Box::new(move |cc| {
            let (sender, events) = mpsc::channel();
            let tray = tray::Tray::start(sender, cc.egui_ctx.clone(), tr)?;
            Ok(Box::new(Panel {
                desktop,
                options,
                tr,
                prefs,
                tab: Tab::Task,
                task: String::new(),
                expected: String::new(),
                no_model: false,
                mode,
                confirm: false,
                voice: false,
                job: None,
                progress: Vec::new(),
                quitting: false,
                events,
                tray,
                editor: Default::default(),
                schedule: Default::default(),
                checked: Instant::now(),
                pending: None,
                history: None,
                rows: None,
                provider: String::new(),
                key: String::new(),
                notice: String::new(),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("Skynet panel: {e}"))
}

pub(crate) fn selected_window() -> anyhow::Result<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0;
    // SAFETY: the returned handle is only queried and pid is writable for the duration of the call.
    let hwnd = unsafe {
        let hwnd = GetForegroundWindow();
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        hwnd
    };
    anyhow::ensure!(
        pid != 0 && pid != std::process::id(),
        "select an application outside Skynet"
    );
    Ok(hwnd.0 as isize)
}

fn show(ctx: &Context) {
    ctx.send_viewport_cmd(Window::Visible(true));
    ctx.send_viewport_cmd(Window::Minimized(false));
    ctx.send_viewport_cmd(Window::Focus);
}

impl Panel {
    fn select(&mut self, tab: Tab) {
        if self.tab == Tab::Settings {
            self.prefs = preferences::Preferences::load();
        }
        if matches!(tab, Tab::Task | Tab::Settings) {
            match self.desktop.get_settings() {
                Ok(options) => self.options = options,
                Err(_) => {
                    self.notice =
                        translate(self.tr)("Cannot read settings", "Ayarlar okunamadı").into();
                    return;
                }
            }
        }
        self.tab = tab;
        self.confirm = false;
        self.voice = false;
        self.key.clear();
        self.notice.clear();
        if tab == Tab::History {
            self.history = self.desktop.list_history().ok();
            self.rows = None;
        }
    }

    fn stop(&mut self) {
        self.confirm = false;
        self.voice = false;
        if let Some(job) = &self.job {
            job.stop.cancel();
        }
    }

    fn launch(&mut self, ctx: &Context) {
        if self.job.is_some() || self.quitting || !self.confirm || self.task.trim().is_empty() {
            return;
        }
        self.confirm = false;
        self.progress.clear();
        let task = self.task.trim().to_owned();
        let mode = self.mode;
        let no_model = self.no_model;
        let tr = self.tr;
        let expected = (matches!(mode, Mode::Background | Mode::Drive)
            && !self.expected.trim().is_empty())
        .then(|| std::mem::take(&mut self.expected));
        let stop = CancellationToken::new();
        let token = stop.clone();
        let (sender, updates) = mpsc::channel();
        let repaint = ctx.clone();
        ctx.send_viewport_cmd(Window::Minimized(true));
        let worker = thread::spawn(move || {
            let result = runner::start(task, mode, expected, no_model, tr, token, sender);
            repaint.request_repaint();
            result
        });
        self.job = Some(Job {
            stop,
            updates,
            worker,
        });
    }

    fn task_ui(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
        let idle = self.job.is_none() && !self.quitting;
        ui.heading(t("What should I do?", "Ne yapayım?"));
        ui.add_enabled_ui(idle && !self.confirm && !self.voice, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut self.task)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text(t(
                        "Describe a task for the target window",
                        "Hedef penceredeki görevi yazın",
                    )),
            );
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [
                    (Mode::Guide, t("Guide", "Rehber")),
                    (Mode::DryRun, t("Dry run", "Deneme")),
                    (Mode::Background, t("Background", "Arka plan")),
                    (Mode::Drive, t("Drive", "Kontrol")),
                ] {
                    ui.selectable_value(&mut self.mode, mode, label);
                }
            });
            ui.checkbox(&mut self.no_model, t("No model · quick commands and saved routines", "Modelsiz · hızlı komutlar ve kayıtlı tarifler"));
            if matches!(self.mode, Mode::Background | Mode::Drive) {
                ui.label(t("Verify a new output file (optional)", "Yeni çıktı dosyasını doğrula (isteğe bağlı)"));
                ui.add(egui::TextEdit::singleline(&mut self.expected).desired_width(f32::INFINITY)
                    .hint_text(r"C:\Reports\report.xlsx"));
                if !self.expected.is_empty() {
                    ui.small(t("Use an unused local path. Checks creation and size only. Recipes are disabled.",
                        "Kullanılmayan yerel bir yol girin. Yalnızca oluşum ve boyut kontrol edilir. Tarifler kapatılır."));
                }
            } else {
                self.expected.clear();
            }
        });
        ui.label(match self.mode {
            Mode::Drive => t(
                "Can use your mouse and keyboard.",
                "Fare ve klavyenizi kullanabilir.",
            ),
            Mode::Background => t(
                "Can change the target app in the background.",
                "Hedef uygulamada arka planda değişiklik yapabilir.",
            ),
            Mode::DryRun => t(
                "Simulates actions without input.",
                "Girdi göndermeden eylemleri simüle eder.",
            ),
            Mode::Guide => t(
                "Shows guidance without input.",
                "Girdi göndermeden yol gösterir.",
            ),
        });
        if idle && self.drive_blocked() {
            self.drive_setting(ui);
        }
        ui.group(|ui|{
            ui.strong(t("Screen privacy","Ekran gizliliği"));
            if self.no_model {
                ui.label(t("Skynet uses local controls only. No model, voice service or MCP. Target apps may still use the network.",
                    "Skynet yalnızca yerel denetimleri kullanır. Model, ses hizmeti ve MCP kapalıdır. Hedef uygulama internete erişebilir."));
            } else {
            ui.label(t("Your task, screen images and app text may be sent to the configured models. Hide sensitive content first.",
                "Görev, ekran görüntüleri ve uygulama metni yapılandırılan modellere gönderilebilir. Önce hassas içeriği gizleyin."));
            ui.small(format!("{} · {}",self.options.settings.planner,self.options.settings.decider));
            }
            ui.label(t("After starting, switch to the target window within 3 seconds. Press Esc twice to stop.",
                "Başlattıktan sonra 3 saniye içinde hedef pencereye geçin. Durdurmak için iki kez Esc tuşuna basın."));
        });
        if self.confirm {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(t(
                        "Allow screen access and start",
                        "Ekran erişimine izin ver ve başlat",
                    ))
                    .clicked()
                {
                    self.launch(ui.ctx());
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    self.confirm = false;
                }
            });
        } else if ui
            .add_enabled(
                idle && !self.voice && !self.drive_blocked() && !self.task.trim().is_empty(),
                egui::Button::new(t("Review task", "Görevi incele")),
            )
            .clicked()
        {
            self.confirm = true;
        }
        if idle {
            self.voice_ui(ui);
        }
        if !self.progress.is_empty() {
            ui.separator();
            ui.strong(t("Activity", "Etkinlik"));
            for line in self.progress.iter().rev() {
                ui.label(line);
            }
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        let t = translate(self.tr);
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

fn translate(tr: bool) -> impl Fn(&'static str, &'static str) -> &'static str {
    move |en, turkish| if tr { turkish } else { en }
}

impl eframe::App for Panel {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let t = translate(self.tr);
        while let Ok(event) = self.events.try_recv() {
            match event {
                tray::Event::Show => show(ctx),
                tray::Event::Stop => self.stop(),
                tray::Event::Mode(mode) if self.job.is_none() => {
                    self.select(Tab::Task);
                    self.mode = mode;
                    show(ctx);
                }
                tray::Event::Mode(_) => {}
                tray::Event::Settings => {
                    self.select(Tab::Settings);
                    show(ctx);
                }
                tray::Event::Quit => self.quitting = true,
            }
        }
        if !self.quitting && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(Window::CancelClose);
            ctx.send_viewport_cmd(Window::Visible(false));
        }
        if self.quitting {
            self.stop();
            if self.job.is_none() {
                ctx.send_viewport_cmd(Window::Close);
                return;
            }
            ctx.send_viewport_cmd(Window::CancelClose);
        }
        if let Some(job) = &self.job {
            self.progress.extend(job.updates.try_iter());
            let extra = self.progress.len().saturating_sub(PROGRESS_MAX);
            self.progress.drain(..extra);
        }
        if self.job.as_ref().is_some_and(|j| j.worker.is_finished())
            && let Some(job) = self.job.take()
        {
            let result = job.worker.join();
            self.progress.extend(job.updates.try_iter());
            let line: String = if job.stop.is_cancelled() {
                t("Stopped", "Durduruldu")
            } else if matches!(result, Ok(Ok(()))) {
                t("Finished", "Tamamlandı")
            } else if let Ok(Err(ref error)) = result
                && error.is::<crate::run_cmd::Unverified>()
            {
                t(
                    "Outcome unverified. Check the result before retrying.",
                    "Sonuç doğrulanamadı. Tekrar denemeden önce sonucu kontrol edin.",
                )
            } else if let Ok(Err(ref error)) = result
                && error.is::<crate::run_cmd::NoLocalCommand>()
            {
                t(
                    "No matching quick command or enabled routine. Try “scroll down”.",
                    "Eşleşen hızlı komut veya etkin tarif yok. “Aşağı kaydır” komutunu deneyin.",
                )
            } else if let Ok(Err(ref error)) = result
                && error.is::<crate::TaskStopped>()
            {
                t("Stopped", "Durduruldu")
            } else if let Ok(Err(ref error)) = result
                && let Some(check) = error.downcast_ref::<crate::artifact::CheckError>()
            {
                check.message(self.tr)
            } else if let Ok(Err(ref error)) = result {
                self.progress.push(explain(error, self.tr));
                ""
            } else {
                t(
                    "Skynet stopped unexpectedly. Check the result before retrying.",
                    "Skynet beklenmedik şekilde durdu. Tekrar denemeden önce sonucu kontrol edin.",
                )
            }
            .into();
            if !line.is_empty() {
                self.progress.push(line);
            }
            if !self.quitting {
                show(ctx);
            }
        }
        if self.checked.elapsed() >= Duration::from_secs(1) {
            self.checked = Instant::now();
            if self.pending.is_none() && self.job.is_none() && !self.quitting {
                self.pending = self.schedule.due();
                if self.pending.is_some() {
                    show(ctx);
                }
            }
        }
        ctx.request_repaint_after(if self.job.is_some() || self.quitting {
            Duration::from_millis(150)
        } else {
            Duration::from_secs(1)
        });
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8., 9.);
            ui.spacing_mut().interact_size.y = 30.;
            let t = translate(self.tr);
            ui.horizontal_wrapped(|ui| {
                ui.heading("Skynet");
                if self.job.is_some() {
                    ui.spinner();
                    if ui.button(t("Stop", "Durdur")).clicked() {
                        self.stop();
                    }
                } else {
                    ui.weak(t("Ready", "Hazır"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t("Hide to tray", "Tepsiye gizle")).clicked() {
                        ui.ctx().send_viewport_cmd(Window::Visible(false));
                    }
                    if ui.button(t("TR", "EN")).clicked() {
                        self.tr = !self.tr;
                        self.tray.set_language(self.tr);
                    }
                });
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (Tab::Task, t("Task", "Görev")),
                    (Tab::Routines, t("Routines", "Rutinler")),
                    (Tab::Schedule, t("Schedule", "Zamanlama")),
                    (Tab::History, t("History", "Geçmiş")),
                    (Tab::Settings, t("Settings", "Ayarlar")),
                ] {
                    if ui.selectable_label(self.tab == tab, label).clicked() {
                        self.select(tab);
                    }
                }
            });
            ui.separator();
            if self.pending.is_some()
                && self.job.is_none()
                && ui
                    .button(if self.task.is_empty() {
                        t("Review scheduled task", "Zamanlanmış görevi incele")
                    } else {
                        t(
                            "Replace draft with scheduled task",
                            "Taslağı zamanlanmış görevle değiştir",
                        )
                    })
                    .clicked()
                && self.schedule.acknowledge()
            {
                self.select(Tab::Task);
                self.expected.clear();
                self.task = self.pending.take().unwrap_or_default();
            }
            egui::ScrollArea::vertical()
                .id_salt(self.tab as u8)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match self.tab {
                        Tab::Task => self.task_ui(ui),
                        Tab::Settings => {
                            ui.add_enabled_ui(self.job.is_none(), |ui| self.settings(ui));
                        }
                        Tab::Routines => {
                            ui.add_enabled_ui(self.job.is_none(), |ui| {
                                self.editor.show(ui, &mut self.desktop, self.tr)
                            });
                        }
                        Tab::Schedule => {
                            self.schedule.show(ui, self.tr);
                            if !self.schedule.has_pending() {
                                self.pending = None;
                            }
                        }
                        Tab::History => {
                            if let Some(rows) = &self.rows {
                                let back = ui.button(t("Back", "Geri")).clicked();
                                for row in rows {
                                    ui.label(format!(
                                        "{}.{}  {} · {}",
                                        row.turn,
                                        row.line,
                                        row.action,
                                        row.outcome.as_deref().unwrap_or("–")
                                    ));
                                }
                                if back {
                                    self.rows = None;
                                }
                            } else if let Some(runs) = &self.history {
                                if runs.is_empty() {
                                    ui.label(t("No runs yet", "Henüz görev yok"));
                                }
                                for run in runs {
                                    if ui
                                        .button(format!(
                                            "{} · {} · {}",
                                            run.mode, run.provider, run.task
                                        ))
                                        .clicked()
                                    {
                                        self.rows = self.desktop.get_run(&run.id).ok();
                                        if self.rows.is_none() {
                                            self.notice =
                                                t("Run unavailable", "Kayıt bulunamadı").into();
                                        }
                                    }
                                }
                                ui.label(&self.notice);
                            } else {
                                ui.label(t("History unavailable", "Geçmiş okunamadı"));
                            }
                        }
                    }
                });
        });
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.stop();
        let mut prefs = preferences::Preferences::load();
        if prefs.remember_mode && matches!(self.mode, Mode::Guide | Mode::DryRun) {
            prefs.guide = self.mode == Mode::Guide;
            let _ = prefs.save();
        }
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }
}
