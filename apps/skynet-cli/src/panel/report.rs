//! Explicit clipboard export. Only fixed labels, enum values and numbers leave history.

use skynet_desktop::Row;
use std::fmt::Write;

#[path = "history.rs"]
mod history;
pub(super) use history::show;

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
    "draw",
    "type",
    "keys",
    "hold",
    "release",
    "mcp",
    "open",
    "switch",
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

#[derive(serde::Serialize)]
struct Step {
    turn: u32,
    line: u32,
    mode: skynet_core::Mode,
    action: &'static str,
    outcome: &'static str,
    stages_ms: [Option<u64>; 5],
}

#[derive(serde::Serialize)]
struct Report {
    result: &'static str,
    stages: [&'static str; 5],
    steps: Vec<Step>,
}

fn report(rows: &[Row]) -> Report {
    let mut steps: Vec<_> = rows
        .iter()
        .map(|r| {
            let clocks = [
                r.observed_at,
                r.sent_at,
                r.first_token_at,
                r.parsed_at,
                r.dispatched_at,
                r.settled_at,
            ];
            Step {
                turn: r.turn,
                line: r.line,
                mode: r.mode,
                action: label(r.action.split_ascii_whitespace().next(), ACTIONS),
                outcome: label(r.outcome.as_deref(), RESULTS),
                stages_ms: std::array::from_fn(|i| clocks[i + 1]?.checked_sub(clocks[i]?)),
            }
        })
        .collect();
    steps.sort_by_key(|s| (s.turn, s.line));
    let result = label(
        rows.last().and_then(|r| r.run_result.as_deref()),
        &[
            "verified",
            "unverified",
            "simulated",
            "stopped",
            "failed",
            "needs_user",
        ],
    );
    Report {
        result,
        stages: [
            "observe_send",
            "send_first_token",
            "first_token_parse",
            "parse_dispatch",
            "dispatch_settle",
        ],
        steps,
    }
}

fn duration(ms: Option<u64>) -> String {
    ms.map_or_else(|| "—".into(), |n| n.to_string())
}

fn stages(tr: bool) -> [&'static str; 5] {
    if tr {
        [
            "Gözlem → gönderim",
            "Gönderim → ilk token",
            "İlk token → ayrıştırma",
            "Ayrıştırma → yürütme",
            "Yürütme → durulma",
        ]
    } else {
        [
            "Observe → send",
            "Send → first token",
            "First token → parse",
            "Parse → dispatch",
            "Dispatch → settle",
        ]
    }
}

fn table(report: &Report, tr: bool, html: bool) -> String {
    let t = super::translate(tr);
    let title = t("Skynet activity", "Skynet işlem geçmişi");
    let note = t(
        "Recorded steps only. A done command does not verify task success. Times in ms. — means unavailable.",
        "Yalnızca kaydedilen adımlar gösterilir. done komutu görev başarısını doğrulamaz. Süreler ms cinsindendir. — veri yok demektir.",
    );
    let result = history::localized(report.result, tr);
    let mut out = if html {
        let lang = t("en", "tr");
        format!(
            r#"<!doctype html><html lang="{lang}"><meta charset="utf-8"><title>{title}</title><style>body{{background:#0b0f13;color:#dee7eb;font:16px system-ui;margin:4%}}table{{border-collapse:collapse}}th,td{{padding:.65em;border-bottom:1px solid #36434d;text-align:left}}th{{color:#ff987d}}</style><h1>{title}</h1><p>{result}</p><p>{note}</p><table><thead><tr>"#
        )
    } else {
        format!("# {title}\n\n{result}\n\n{note}\n\n|")
    };
    let headers = if tr {
        ["Tur.satır", "Mod", "Eylem", "Sonuç"]
    } else {
        ["Turn.line", "Mode", "Action", "Result"]
    };
    for name in headers.into_iter().chain(stages(tr)) {
        if html {
            let _ = write!(out, "<th>{name}</th>");
        } else {
            let _ = write!(out, " {name} |");
        }
    }
    out.push_str(if html {
        "</tr></thead><tbody>"
    } else {
        "\n|---|---|---|---|---:|---:|---:|---:|---:|\n"
    });
    for s in &report.steps {
        out.push_str(if html { "<tr>" } else { "|" });
        let cells = [
            format!("{}.{}", s.turn, s.line),
            s.mode.to_string(),
            s.action.into(),
            s.outcome.into(),
        ];
        for value in cells.into_iter().chain(s.stages_ms.map(duration)) {
            if html {
                let _ = write!(out, "<td>{value}</td>");
            } else {
                let _ = write!(out, " {value} |");
            }
        }
        out.push_str(if html { "</tr>" } else { "\n" });
    }
    if html {
        out.push_str("</tbody></table></html>");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: u32) -> Row {
        Row {
            run_result: Some("private".into()),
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
    fn done_never_implies_verified_and_json_preserves_nulls() {
        let mut step = row(1);
        step.run_result = None;
        step.action = "done <script>private</script>".into();
        let legacy = report(&[step]);
        assert_eq!(legacy.result, "—");
        assert!(!table(&legacy, false, true).contains("<script>"));
        let json = serde_json::to_value(&legacy).unwrap();
        assert_eq!(
            json["steps"][0]["stages_ms"],
            serde_json::json!([10, 30, 0, null, null])
        );
    }

    #[test]
    fn keeps_only_known_labels_and_valid_deltas_in_logical_order() {
        let mut last = row(2);
        last.action = "private|click".into();
        last.outcome = Some("ok\n# private".into());
        for tr in [true, false] {
            let data = report(&[row(1)]);
            for body in [
                table(&data, tr, true),
                serde_json::to_string(&data).unwrap(),
            ] {
                assert!(!body.contains("private"));
                assert!(!body.contains("1010"));
            }
            let report = table(&data, tr, false);
            assert!(report.contains("| type | simulated | 10 | 30 | 0 | — | — |"));
            assert!(!report.contains("private"));
            assert!(!report.contains("1010"));
        }
        let report = table(&report(&[last, row(1)]), false, false);
        assert!(!report.contains("private"));
        assert!(report.contains("| — | — | 10 |"));
        assert!(report.find("| 2.1 |").unwrap() < report.find("| 2.2 |").unwrap());
    }
}
