//! Local reminders only. Delivery to a draft never launches a worker.
use eframe::egui::{self, Ui};
use serde::{Deserialize, Serialize};
use skynet_core::{paths::Paths, redact::find_secrets};
use std::{fs, io, path::PathBuf};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime};
use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::Time::{SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime},
};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Reminder {
    text: String,
    at: i64,
    interval_minutes: u32,
    enabled: bool,
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 4096 && find_secrets(text).is_empty()
}

fn valid(item: &Reminder) -> bool {
    valid_text(&item.text) && (0..=253402300799).contains(&item.at)
}

struct Queue {
    file: PathBuf,
    items: Vec<Reminder>,
    pending: Option<usize>,
}

impl Queue {
    fn load(file: PathBuf) -> io::Result<Self> {
        let items: Vec<Reminder> = match fs::read(&file) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| io::ErrorKind::InvalidData)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e),
        };
        if !items.iter().all(valid) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            file,
            items,
            pending: None,
        })
    }

    fn commit(&mut self, items: Vec<Reminder>, pending: Option<usize>) -> io::Result<()> {
        if !items.iter().all(valid) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let dir = self.file.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &items)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.file)?;
        self.items = items;
        self.pending = pending;
        Ok(())
    }

    fn due(&mut self, now: i64) -> Option<String> {
        if self.pending.is_some() {
            return None;
        }
        let (index, item) = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| r.enabled && r.at <= now)
            .min_by_key(|(_, r)| r.at)?;
        self.pending = Some(index);
        Some(item.text.clone())
    }

    fn change(&mut self, index: usize, action: Change) -> io::Result<()> {
        let mut items = self.items.clone();
        let item = &mut items[index];
        let mut pending = self.pending.filter(|i| *i != index);
        match action {
            Change::Edit {
                text,
                at,
                interval_minutes,
            } => {
                item.text = text;
                item.at = at;
                item.interval_minutes = interval_minutes;
            }
            Change::Toggle => item.enabled = !item.enabled,
            Change::Review(now) if item.interval_minutes > 0 => {
                let step = i64::from(item.interval_minutes) * 60;
                item.at += ((now - item.at).max(0) / step + 1) * step;
            }
            Change::Delete | Change::Review(_) => {
                items.remove(index);
                pending = pending.map(|i| if i > index { i - 1 } else { i });
            }
        }
        self.commit(items, pending)
    }
}

enum Change {
    Edit {
        text: String,
        at: i64,
        interval_minutes: u32,
    },
    Toggle,
    Delete,
    Review(i64),
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

// Use Windows' configured time zone, including the rules for the target date.
fn convert(dt: PrimitiveDateTime, to_local: bool) -> Option<PrimitiveDateTime> {
    let src = SYSTEMTIME {
        wYear: dt.year().try_into().ok()?,
        wMonth: dt.month() as u16,
        wDay: dt.day().into(),
        wHour: dt.hour().into(),
        wMinute: dt.minute().into(),
        wSecond: dt.second().into(),
        ..Default::default()
    };
    let mut dst = SYSTEMTIME::default();
    // SAFETY: Both structures live for this synchronous call. None selects the system zone.
    unsafe {
        if to_local {
            SystemTimeToTzSpecificLocalTime(None, &src, &mut dst)
        } else {
            TzSpecificLocalTimeToSystemTime(None, &src, &mut dst)
        }
    }
    .ok()?;
    Date::from_calendar_date(
        dst.wYear.into(),
        Month::try_from(dst.wMonth as u8).ok()?,
        dst.wDay as u8,
    )
    .ok()?
    .with_hms(dst.wHour as u8, dst.wMinute as u8, dst.wSecond as u8)
    .ok()
}

fn local(at: i64) -> Option<PrimitiveDateTime> {
    let utc = OffsetDateTime::from_unix_timestamp(at).ok()?;
    convert(PrimitiveDateTime::new(utc.date(), utc.time()), true)
}

fn next_clock(now: i64, hour: u8, minute: u8) -> Option<i64> {
    let current = local(now)?;
    let mut target = current.date().with_hms(hour, minute, 0).ok()?;
    if target <= current {
        target = target.date().next_day()?.with_time(target.time());
    }
    let at = convert(target, false)?.assume_utc().unix_timestamp();
    (at > now && local(at)? == target).then_some(at)
}

struct Edit {
    index: usize,
    text: String,
    interval: u32,
    reschedule: bool,
    hour: u8,
    minute: u8,
}

impl Edit {
    fn new(index: usize, item: &Reminder) -> Self {
        let dt = local(item.at);
        Self {
            index,
            text: item.text.clone(),
            interval: item.interval_minutes,
            reschedule: false,
            hour: dt.map_or(9, |d| d.hour()),
            minute: dt.map_or(0, |d| d.minute()),
        }
    }
}

pub(super) struct Page {
    edit: Option<Edit>,
    queue: Option<Queue>,
    text: String,
    clock: bool,
    hour: u8,
    minute: u8,
    delay: u32,
    interval: u32,
    failed: bool,
    invalid: bool,
}

impl Default for Page {
    fn default() -> Self {
        let queue = Paths::discover()
            .ok()
            .and_then(|p| Queue::load(p.config_dir().join("schedule.json")).ok());
        Self {
            queue,
            edit: None,
            text: String::new(),
            clock: false,
            hour: 9,
            minute: 0,
            delay: 15,
            interval: 0,
            failed: false,
            invalid: false,
        }
    }
}

impl Page {
    pub(super) fn due(&mut self) -> Option<String> {
        self.queue.as_mut()?.due(now())
    }

    pub(super) fn has_pending(&self) -> bool {
        self.queue.as_ref().is_some_and(|q| q.pending.is_some())
    }

    pub(super) fn acknowledge(&mut self) -> bool {
        let Some(q) = self.queue.as_mut() else {
            return false;
        };
        let Some(i) = q.pending else { return false };
        self.apply(i, Change::Review(now()));
        !self.failed
    }

    fn apply(&mut self, index: usize, change: Change) {
        let Some(q) = self.queue.as_mut() else { return };
        let count = q.items.len();
        self.failed = q.change(index, change).is_err();
        if !self.failed
            && let Some(edit) = &mut self.edit
        {
            if index == edit.index {
                self.edit = None;
            } else if index < edit.index && q.items.len() < count {
                edit.index -= 1;
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, tr: bool) {
        let t = |en, turkish| if tr { turkish } else { en };
        let Some(q) = self.queue.as_mut() else {
            ui.label(t(
                "Cannot read the schedule. Check schedule.json and restart.",
                "Takvim okunamadı. schedule.json dosyasını kontrol edip yeniden başlatın.",
            ));
            return;
        };
        ui.label(t("Saved locally. On launch, Skynet brings back overdue reminders, once per schedule. Review each draft and confirm before it runs.", "Yerel olarak kaydedilir. Skynet açıldığında geciken her plan için tek hatırlatma gösterir. Çalıştırmadan önce her taslağı inceleyip onaylayın."));
        if let Some(next) = q.items.iter().filter(|r| r.enabled).min_by_key(|r| r.at)
            && let Some(dt) = local(next.at)
        {
            ui.strong(format!(
                "{} {} {:02}:{:02}",
                t("Next due (local)", "Sıradaki (yerel saat)"),
                dt.date(),
                dt.hour(),
                dt.minute()
            ));
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.text)
                .hint_text(t("Task", "Görev"))
                .desired_width(f32::INFINITY),
        );
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.clock, false, t("In minutes", "Dakika sonra"));
            ui.selectable_value(&mut self.clock, true, t("Local time", "Yerel saat"));
            if self.clock {
                ui.add(egui::DragValue::new(&mut self.hour).range(0..=23));
                ui.label(":");
                ui.add(egui::DragValue::new(&mut self.minute).range(0..=59));
            } else {
                ui.add(egui::DragValue::new(&mut self.delay).range(1..=525600));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(t(
                "Repeat in minutes (0 = once)",
                "Tekrar aralığı, dakika (0 = tek sefer)",
            ));
            ui.add(egui::DragValue::new(&mut self.interval).range(0..=525600));
        });
        if ui.button(t("Schedule", "Planla")).clicked() {
            let at = if self.clock {
                next_clock(now(), self.hour, self.minute)
            } else {
                Some(now() + 60 * i64::from(self.delay))
            };
            let item = Reminder {
                text: self.text.trim().to_owned(),
                at: at.unwrap_or(-1),
                interval_minutes: self.interval,
                enabled: true,
            };
            self.invalid = !valid(&item);
            if !self.invalid {
                let mut items = q.items.clone();
                items.push(item);
                self.failed = q.commit(items, q.pending).is_err();
                if !self.failed {
                    self.text.clear();
                }
            }
        }
        if self.invalid {
            ui.label(t(
                "Check the time and enter a task without secrets (max 4096 bytes).",
                "Saati kontrol edin ve gizli bilgi içermeyen bir görev girin (en fazla 4096 bayt).",
            ));
        }
        if self.failed {
            ui.label(t("Could not save changes.", "Değişiklikler kaydedilemedi."));
        }
        let mut change = None;
        for (i, item) in q.items.iter().enumerate() {
            ui.separator();
            if q.pending == Some(i) {
                ui.strong(t(
                    "Waiting for review in Task",
                    "Görev sekmesinde inceleme bekliyor",
                ));
            } else if !item.enabled {
                ui.weak(t("Disabled", "Devre dışı"));
            } else if item.at <= now() {
                ui.strong(t("Due", "Zamanı geldi"));
            }
            ui.label(&item.text);
            ui.horizontal_wrapped(|ui| {
                if let Some(dt) = local(item.at) {
                    ui.label(format!("{} {:02}:{:02}", dt.date(), dt.hour(), dt.minute()));
                }
                if item.interval_minutes > 0 {
                    ui.label(format!("↻ {} {}", item.interval_minutes, t("min", "dk")));
                }
                if self.edit.is_none() && ui.button(t("Edit", "Düzenle")).clicked() {
                    self.edit = Some(Edit::new(i, item));
                }
                if ui
                    .button(if item.enabled {
                        t("Disable", "Devre dışı bırak")
                    } else {
                        t("Enable", "Etkinleştir")
                    })
                    .clicked()
                {
                    change = Some((i, Change::Toggle));
                }
                if ui.button(t("Delete", "Sil")).clicked() {
                    change = Some((i, Change::Delete));
                }
            });
            if let Some(edit) = self.edit.as_mut().filter(|edit| edit.index == i) {
                ui.add(egui::TextEdit::singleline(&mut edit.text).desired_width(f32::INFINITY));
                ui.horizontal_wrapped(|ui| {
                    ui.label(t(
                        "Repeat in minutes (0 = once)",
                        "Tekrar aralığı, dakika (0 = tek sefer)",
                    ));
                    ui.add(egui::DragValue::new(&mut edit.interval).range(0..=525600));
                });
                ui.checkbox(
                    &mut edit.reschedule,
                    t("Move to next local time", "Sonraki yerel saate taşı"),
                );
                let at = if edit.reschedule {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut edit.hour).range(0..=23));
                        ui.label(":");
                        ui.add(egui::DragValue::new(&mut edit.minute).range(0..=59));
                    });
                    next_clock(now(), edit.hour, edit.minute)
                } else {
                    Some(item.at)
                };
                let text = edit.text.trim();
                let ok = at.is_some() && valid_text(text);
                if !ok {
                    ui.label(t("Check the time and enter a task without secrets (max 4096 bytes).","Saati kontrol edin ve gizli bilgi içermeyen bir görev girin (en fazla 4096 bayt)."));
                }
                if ui
                    .add_enabled(
                        ok,
                        egui::Button::new(t("Save changes", "Değişiklikleri kaydet")),
                    )
                    .clicked()
                    && let Some(at) = at
                {
                    change = Some((
                        i,
                        Change::Edit {
                            text: text.to_owned(),
                            at,
                            interval_minutes: edit.interval,
                        },
                    ));
                }
                if ui.button(t("Cancel", "İptal")).clicked() {
                    self.edit = None;
                }
            }
        }
        if let Some((index, action)) = change {
            self.apply(index, action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reminder(text: &str, at: i64, interval_minutes: u32) -> Reminder {
        Reminder {
            text: text.into(),
            at,
            interval_minutes,
            enabled: true,
        }
    }

    #[test]
    fn pending_survives_restart_and_repeats_skip_missed_intervals() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("schedule.json");
        let mut q = Queue::load(file.clone())?;
        q.commit(
            vec![reminder("later", 110, 0), reminder("first", 100, 2)],
            None,
        )?;
        assert_eq!(q.due(99), None);
        assert_eq!(q.due(110).as_deref(), Some("first"));
        assert_eq!(q.due(111), None);
        let mut q = Queue::load(file.clone())?;
        assert_eq!(q.due(400).as_deref(), Some("first"));
        q.change(1, Change::Review(400))?;
        assert_eq!(q.due(400).as_deref(), Some("later"));
        q.change(0, Change::Review(400))?;
        let mut q = Queue::load(file)?;
        assert_eq!(q.due(459), None);
        assert_eq!(q.due(460).as_deref(), Some("first"));
        Ok(())
    }

    #[test]
    fn deletion_and_toggle_preserve_pending_identity() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut q = Queue::load(dir.path().join("schedule.json"))?;
        q.commit(
            vec![reminder("other", 90, 0), reminder("pending", 10, 0)],
            None,
        )?;
        assert_eq!(q.due(100).as_deref(), Some("pending"));
        q.change(0, Change::Delete)?;
        assert_eq!(q.pending, Some(0));
        q.change(0, Change::Toggle)?;
        assert_eq!(q.pending, None);
        assert_eq!(q.due(100), None);
        q.change(0, Change::Toggle)?;
        assert_eq!(q.due(101).as_deref(), Some("pending"));
        Ok(())
    }

    #[test]
    fn editing_replaces_pending_text_and_preserves_disabled_state() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("schedule.json");
        let mut q = Queue::load(file.clone())?;
        q.commit(vec![reminder("original", 10, 0)], None)?;
        assert_eq!(q.due(20).as_deref(), Some("original"));
        q.change(
            0,
            Change::Edit {
                text: "updated".into(),
                at: 100,
                interval_minutes: 15,
            },
        )?;
        assert_eq!(q.pending, None);
        assert_eq!(q.due(99), None);
        assert_eq!(q.due(100).as_deref(), Some("updated"));
        q.change(0, Change::Toggle)?;
        q.change(
            0,
            Change::Edit {
                text: "disabled".into(),
                at: 200,
                interval_minutes: 30,
            },
        )?;
        let mut q = Queue::load(file)?;
        assert_eq!(q.items.len(), 1);
        assert_eq!(q.items[0].interval_minutes, 30);
        assert_eq!(q.due(300), None);
        q.change(0, Change::Toggle)?;
        assert_eq!(q.due(300).as_deref(), Some("disabled"));
        Ok(())
    }

    #[test]
    fn failed_edit_retains_pending_reminder() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut q = Queue::load(dir.path().join("schedule.json"))?;
        q.commit(vec![reminder("original", 10, 0)], None)?;
        assert_eq!(q.due(20).as_deref(), Some("original"));
        assert!(
            q.change(
                0,
                Change::Edit {
                    text: "sk-1234567890abcdef".into(),
                    at: 100,
                    interval_minutes: 1
                }
            )
            .is_err()
        );
        assert_eq!(q.pending, Some(0));
        assert_eq!(q.items[0].text, "original");
        Ok(())
    }

    #[test]
    fn secret_rejection_preserves_last_save() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("schedule.json");
        let mut q = Queue::load(file.clone())?;
        q.commit(vec![reminder("safe", 90, 0)], None)?;
        let original = fs::read(&file)?;
        for prefix in ["sk-", "Authorization: Bearer ", "x-api-key: "] {
            let text = format!("{prefix}{}", "X".repeat(16));
            assert!(q.commit(vec![reminder(&text, 20, 0)], None).is_err());
        }
        assert_eq!(fs::read(file)?, original);
        assert_eq!(q.due(100).as_deref(), Some("safe"));
        Ok(())
    }
}
