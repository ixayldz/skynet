//! Native control panel. Only an explicit confirmation starts a worker.
mod chrome;
mod core;
mod lens;
pub(crate) mod preferences;
mod problem;
mod report;
mod routines;
mod runner;
mod schedule;
mod settings;
pub(crate) mod signal;
mod stage;
mod theme;
mod tray;
mod voice;

use eframe::egui::{self, Context, Ui, ViewportCommand as Window};
use signal::Phase;
use skynet_core::{Mode, config::Language};
use skynet_desktop::{Desktop, Snapshot};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Most activity lines kept on screen; a voice session can run for a long time.
const PROGRESS_MAX: usize = 200;

/// The core rests after this long without input, so an open panel costs next to nothing.
const REST_AFTER: f64 = 30.;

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
    /// A push-to-talk session rather than one typed task.
    voice: bool,
    /// The microphone stays open instead of following the talk key.
    hands_free: bool,
}

struct Panel {
    lens: Option<lens::Lens>,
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
    /// The microphone stays open instead of following the talk key.
    hands_free: bool,
    early_voice: bool,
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
    core: core::Core,
    console_height: f32,
    /// How the last job ended, until the next one starts.
    ended: Phase,
    /// When the person last touched the panel (egui time).
    touched: f64,
    /// Windows allows animations.
    motion: bool,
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
            .with_inner_size([1080., 720.])
            .with_min_inner_size([420., 500.])
            .with_decorations(false)
            .with_icon(egui::IconData {
                rgba: theme::icon(64),
                width: 64,
                height: 64,
            }),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Skynet",
        native,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let (sender, events) = mpsc::channel();
            let tray = tray::Tray::start(sender, cc.egui_ctx.clone(), tr)?;
            #[allow(unused_mut)]
            let mut panel = Panel {
                lens: None,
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
                hands_free: false,
                early_voice: false,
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
                core: core::Core::default(),
                console_height: 180.,
                ended: Phase::Idle,
                touched: 0.,
                motion: theme::motion_allowed(),
            };
            #[cfg(debug_assertions)]
            panel.preview();
            Ok(Box::new(panel))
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
    /// `SKYNET_PANEL_PREVIEW=<phase number>[,<page number>[,review]]` opens a debug build in a
    /// given state with sample text, to look at the design. Nothing runs.
    #[cfg(debug_assertions)]
    fn preview(&mut self) {
        let Ok(value) = std::env::var("SKYNET_PANEL_PREVIEW") else {
            return;
        };
        let parts: Vec<&str> = value.split(',').collect();
        let number = |i: usize| {
            parts
                .get(i)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0)
        };
        self.tr = true;
        self.ended = signal::ALL.get(number(0)).copied().unwrap_or(Phase::Idle);
        let pages = [
            Tab::Task,
            Tab::Routines,
            Tab::Schedule,
            Tab::History,
            Tab::Settings,
        ];
        self.select(pages.get(number(1)).copied().unwrap_or(Tab::Task));
        if self.ended != Phase::Idle {
            self.progress = [
                "\"Notun sonuna adımı yaz ve kaydet\"",
                "1.1  focus e4 · ok",
                "1.2  keys ctrl+end · ok",
                "1.3  type \"Deniz\" · ok",
                "2.1  keys ctrl+s · ok",
                "Diskteki dosya: C:\\Notlar\\liste.txt",
            ]
            .map(str::to_owned)
            .to_vec();
        }
        self.task = "Notun sonuna adımı yaz ve kaydet".to_owned();
        self.confirm = parts.contains(&"review");
        self.voice = parts.contains(&"voice");
        self.hands_free = self.voice;
    }

    /// Time to the next frame. The core moves only while someone can see it; otherwise the
    /// panel wakes up just for job updates and the schedule.
    fn frame_time(&self, ctx: &Context) -> Duration {
        let (hidden, focused, time) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.minimized.unwrap_or(false) || v.occluded.unwrap_or(false),
                i.focused,
                i.time,
            )
        });
        let working = self.job.is_some();
        let awake = working || (focused && time - self.touched < REST_AFTER);
        if self.motion && awake && !hidden && self.tab == Tab::Task {
            Duration::from_millis(if working { 16 } else { 33 })
        } else if working || self.quitting {
            Duration::from_millis(150)
        } else {
            Duration::from_secs(1)
        }
    }

    fn select(&mut self, tab: Tab) {
        self.lens = None;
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
        signal::set(Phase::Thinking);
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
            voice: false,
            hands_free: false,
        });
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
            self.lens = None;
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
            self.ended = ended(job.stop.is_cancelled(), &result);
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
        ctx.request_repaint_after(self.frame_time(ctx));
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::VOID.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let now = ui.input(|i| {
            if !i.events.is_empty() {
                self.touched = i.time;
            }
            i.stable_dt
        });
        if self.motion {
            self.core.advance(self.phase(), now);
        } else {
            self.core.settle(self.phase());
        }
        let frame = egui::Frame::new().fill(theme::VOID);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let t = translate(self.tr);
            self.title_ui(ui);
            let body = ui.available_rect_before_wrap().shrink2(egui::vec2(20., 0.));
            let mut inner = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body.with_max_y(body.bottom() - 18.))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            let ui = &mut inner;
            self.tabs_ui(ui);
            ui.add_space(6.);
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
            if self.tab == Tab::Task {
                self.task_ui(ui);
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt(self.tab as u8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().min(760.));
                    match self.tab {
                        Tab::Task => {}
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
                                let back = ui
                                    .horizontal_wrapped(|ui| {
                                        let back = ui.button(t("Back", "Geri")).clicked();
                                        report::button(ui, rows, self.tr);
                                        back
                                    })
                                    .inner;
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
        let edge = ui.ctx().content_rect();
        ui.painter().rect_stroke(
            edge,
            0.,
            egui::Stroke::new(1., theme::LINE),
            egui::StrokeKind::Inside,
        );
        chrome::resize_edges(ui.ctx());
    }
}

/// How the panel shows a finished job.
fn ended(cancelled: bool, result: &thread::Result<anyhow::Result<()>>) -> Phase {
    match result {
        _ if cancelled => Phase::Paused,
        Ok(Ok(())) => Phase::Done,
        Ok(Err(error)) if error.is::<crate::TaskStopped>() => Phase::Paused,
        Ok(Err(error)) if error.is::<crate::run_cmd::Unverified>() => Phase::Paused,
        _ => Phase::Error,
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
