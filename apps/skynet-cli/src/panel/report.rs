//! Explicit clipboard export. Only fixed labels, enum values and numbers leave history.
use eframe::egui::Ui;
use skynet_desktop::Row;
use std::fmt::Write;

pub(super) fn button(ui: &mut Ui, rows: &[Row], tr: bool) {
    let t = super::translate(tr);
    if !rows.is_empty()
        && ui
            .button(t("Copy report (Markdown)", "Raporu kopyala (Markdown)"))
            .on_hover_text(t(
                "Only action names, modes, results and timings",
                "Yalnızca eylem adları, modlar, sonuçlar ve süreler",
            ))
            .clicked()
    {
        ui.ctx().copy_text(markdown(rows, tr));
    }
}

const ACTIONS: &[&str] = &[
    "invoke",
    "set",
    "focus",
    "toggle",
    "expand",
    "collapse",
    "select",
    "scroll",
    "click",
    "move",
    "drag",
    "type",
    "keys",
    "hold",
    "release",
    "mcp",
    "open",
    "wait",
    "look",
    "say",
    "ask",
    "note",
    "point",
    "circle",
    "arrow",
    "highlight",
    "clear",
    "done",
    "fail",
];
const RESULTS: &[&str] = &["ok", "simulated", "stale", "error", "refused"];

fn label(value: Option<&str>, allowed: &'static [&'static str]) -> &'static str {
    allowed
        .iter()
        .copied()
        .find(|&s| Some(s) == value)
        .unwrap_or("—")
}

fn elapsed(start: Option<u64>, end: Option<u64>) -> String {
    end.zip(start)
        .and_then(|(b, a)| b.checked_sub(a))
        .map_or_else(|| "—".into(), |ms| ms.to_string())
}

fn markdown(rows: &[Row], tr: bool) -> String {
    let t = super::translate(tr);
    let mut out = String::from(t("# Skynet activity\n\n", "# Skynet işlem geçmişi\n\n"));
    out.push_str(t(
        "Recorded steps only. A done command does not verify task success. Times in ms. — means unavailable.\n\n",
        "Yalnızca kaydedilen adımlar gösterilir. done komutu görev başarısını doğrulamaz. Süreler ms cinsindendir. — veri yok demektir.\n\n",
    ));
    out.push_str(t(
        "| Turn.line | Mode | Action | Result | Observe → send | Send → first token | First token → parse | Parse → dispatch | Dispatch → settle |\n",
        "| Tur.satır | Mod | Eylem | Sonuç | Gözlem → gönderim | Gönderim → ilk token | İlk token → ayrıştırma | Ayrıştırma → yürütme | Yürütme → durulma |\n",
    ));
    out.push_str("|---|---|---|---|---:|---:|---:|---:|---:|\n");
    // The writer may flush a later line while an earlier one awaits settling.
    let mut ordered: Vec<_> = rows.iter().collect();
    ordered.sort_by_key(|r| (r.turn, r.line));
    for r in ordered {
        let _ = writeln!(
            out,
            "| {}.{} | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.turn,
            r.line,
            r.mode,
            label(r.action.split_ascii_whitespace().next(), ACTIONS),
            label(r.outcome.as_deref(), RESULTS),
            elapsed(r.observed_at, r.sent_at),
            elapsed(r.sent_at, r.first_token_at),
            elapsed(r.first_token_at, r.parsed_at),
            elapsed(r.parsed_at, r.dispatched_at),
            elapsed(r.dispatched_at, r.settled_at),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: u32) -> Row {
        Row {
            session: "private".into(),
            task: "private".into(),
            provider: "private".into(),
            mode: skynet_core::Mode::DryRun,
            turn: 2,
            line,
            action: "type private | [link](private)".into(),
            outcome: Some("simulated".into()),
            observed_at: Some(1010),
            sent_at: Some(1020),
            first_token_at: Some(1050),
            parsed_at: Some(1050),
            dispatched_at: Some(1040),
            settled_at: None,
        }
    }

    #[test]
    fn keeps_only_known_labels_and_valid_deltas_in_logical_order() {
        let mut last = row(2);
        last.action = "private|click".into();
        last.outcome = Some("ok\n# private".into());
        for tr in [true, false] {
            let report = markdown(&[row(1)], tr);
            assert!(report.contains("| type | simulated | 10 | 30 | 0 | — | — |"));
            assert!(!report.contains("private"));
            assert!(!report.contains("1010"));
        }
        let report = markdown(&[last, row(1)], false);
        assert!(!report.contains("private"));
        assert!(report.contains("| — | — | 10 |"));
        assert!(report.find("| 2.1 |").unwrap() < report.find("| 2.2 |").unwrap());
    }
}
