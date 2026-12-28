//! Selected run. Shared stage clocks can repeat across lines, so never total them.
use super::super::{theme, translate};
use super::{duration, report, stages, table};
use eframe::egui::{Color32, RichText, Sense, Ui, vec2};
use skynet_desktop::Row;

pub(super) fn localized(value: &'static str, tr: bool) -> &'static str {
    let t = translate(tr);
    match value {
        "verified" => t("Verified", "Doğrulandı"),
        "unverified" => t("Unverified", "Doğrulanmadı"),
        "stopped" => t("Stopped", "Durduruldu"),
        "failed" => t("Failed", "Başarısız"),
        "needs_user" => t("Needs input", "Yanıt bekliyor"),
        "simulated" => t("Simulated", "Simülasyon"),
        "ok" => t("OK", "Tamam"),
        "error" => t("Error", "Hata"),
        "refused" => t("Refused", "Reddedildi"),
        "stale" => t("Stale", "Güncel değil"),
        _ => t("Unknown", "Bilinmiyor"),
    }
}

const COLORS: [Color32; 5] = [
    Color32::from_rgb(98, 214, 255),
    theme::EMBER,
    Color32::from_rgb(255, 196, 117),
    Color32::from_rgb(183, 155, 255),
    Color32::from_rgb(110, 231, 176),
];

pub(in crate::panel) fn show(ui: &mut Ui, rows: &[Row], tr: bool) -> bool {
    let t = translate(tr);
    let data = report(rows);
    let back = ui
        .horizontal_wrapped(|ui| {
            let back = ui.button(t("Back", "Geri")).clicked();
            ui.label(t("Copy report", "Raporu kopyala"));
            for format in ["Markdown", "HTML", "JSON"] {
                if ui.button(format).clicked() {
                    let text = match format {
                        "JSON" => serde_json::to_string_pretty(&data).unwrap_or_default(),
                        "HTML" => table(&data, tr, true),
                        _ => table(&data, tr, false),
                    };
                    ui.ctx().copy_text(text);
                }
            }
            back
        })
        .inner;
    ui.weak(t(
        "Reports omit task text, arguments and identifiers.",
        "Raporlar görev metnini, parametreleri ve kimlikleri içermez.",
    ));
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.heading(localized(data.result, tr));
        ui.label(format!("{} {}", data.steps.len(), t("steps", "adım")));
    });
    ui.weak(t(
        "Stage durations in ms · — unavailable · lines may share clocks",
        "Aşama süreleri (ms) · — veri yok · satırlar ortak zaman ölçümleri içerebilir",
    ));
    let names = stages(tr);
    ui.horizontal_wrapped(|ui| {
        for (name, color) in names.into_iter().zip(COLORS) {
            ui.colored_label(color, name);
        }
    });
    let max = data
        .steps
        .iter()
        .map(|s| total(&s.stages_ms))
        .max()
        .unwrap_or_default()
        .max(1);
    for s in data.steps {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.monospace(format!("{}.{}", s.turn, s.line));
            ui.label(RichText::new(s.action).strong());
            ui.weak(s.mode.to_string());
            let color = match s.outcome {
                "ok" => COLORS[4],
                "error" | "refused" | "stale" => COLORS[1],
                _ => theme::TEXT,
            };
            ui.colored_label(color, localized(s.outcome, tr));
        });
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.), Sense::hover());
        ui.painter().rect_filled(rect, 2., theme::RAISED);
        let mut x = rect.left();
        ui.horizontal_wrapped(|ui| {
            for ((ms, name), color) in s.stages_ms.into_iter().zip(names).zip(COLORS) {
                let mut bar = rect;
                bar.min.x = x;
                x += rect.width() * (ms.unwrap_or_default() as f32 / max as f32);
                bar.max.x = x;
                if bar.width() > 0. {
                    ui.painter().rect_filled(bar, 1., color);
                }
                ui.colored_label(color, duration(ms)).on_hover_text(name);
            }
        });
    }
    back
}

fn total(stages: &[Option<u64>; 5]) -> u128 {
    stages.iter().flatten().copied().map(u128::from).sum()
}
