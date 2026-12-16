//! Eval report: per-task results, success rate and latency percentiles, as Markdown and JSON.

use std::fmt::Write as _;

use serde::Serialize;

use crate::metrics::RunMetrics;

/// Result of one task attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskResult {
    /// Task id.
    pub id: String,
    /// Attempt number (1-based, `--repeat`).
    pub attempt: u32,
    /// Whether every check passed.
    pub success: bool,
    /// Why the task was not run (e.g. desktop task without `--desktop`).
    pub skipped: Option<String>,
    /// How the planner run ended (`done`, `failed: …`, `timeout`, …).
    pub outcome: String,
    /// Check details, `; `-separated.
    pub detail: String,
    /// Wall-clock time of the planner run.
    pub duration_ms: u64,
    /// Model turns.
    pub turns: u32,
    /// Actions executed.
    pub actions: u32,
    /// Input tokens.
    pub input_tokens: u64,
    /// Input tokens served from the provider's prompt cache.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Observation → settled per action.
    pub action_ms: Vec<u64>,
    /// Request → first token per turn.
    pub first_token_ms: Vec<u64>,
}

impl TaskResult {
    /// A result for a task that ran.
    #[must_use]
    pub fn ran(
        id: &str,
        attempt: u32,
        success: bool,
        outcome: String,
        detail: String,
        duration_ms: u64,
        metrics: RunMetrics,
    ) -> Self {
        Self {
            id: id.to_owned(),
            attempt,
            success,
            skipped: None,
            outcome,
            detail,
            duration_ms,
            turns: metrics.turns,
            actions: metrics.actions,
            input_tokens: metrics.input_tokens,
            cached_input_tokens: metrics.cached_input_tokens,
            output_tokens: metrics.output_tokens,
            action_ms: metrics.action_ms,
            first_token_ms: metrics.first_token_ms,
        }
    }

    /// A result for a task that was not run.
    #[must_use]
    pub fn skipped(id: &str, reason: &str) -> Self {
        Self {
            id: id.to_owned(),
            attempt: 1,
            success: false,
            skipped: Some(reason.to_owned()),
            outcome: "skipped".to_owned(),
            detail: String::new(),
            duration_ms: 0,
            turns: 0,
            actions: 0,
            input_tokens: 0,
            cached_input_tokens: 0,
            output_tokens: 0,
            action_ms: Vec::new(),
            first_token_ms: Vec::new(),
        }
    }
}

/// A whole eval run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Suite name.
    pub suite: String,
    /// Planner provider string.
    pub planner: String,
    /// When the run started (RFC 3339).
    pub started: String,
    /// Every attempt, in run order.
    pub results: Vec<TaskResult>,
}

impl Report {
    /// `(passed, ran)`, skipped tasks excluded.
    #[must_use]
    pub fn success_count(&self) -> (usize, usize) {
        let ran: Vec<_> = self
            .results
            .iter()
            .filter(|r| r.skipped.is_none())
            .collect();
        (ran.iter().filter(|r| r.success).count(), ran.len())
    }
}

/// The `pct`-th percentile (nearest rank) of `values`; `None` when empty.
#[must_use]
pub fn percentile(values: &[u64], pct: usize) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    // Nearest rank: the smallest value with at least `pct`% of values at or below it.
    let rank = (sorted.len() * pct.min(100)).div_ceil(100).max(1);
    Some(sorted[rank - 1])
}

fn ms(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |v| v.to_string())
}

/// One line per attempt plus a summary, for the terminal and `eval-report-<date>.md`.
#[must_use]
pub fn render_markdown(report: &Report) -> String {
    let mut out = String::new();
    let (passed, ran) = report.success_count();
    let rate = (passed * 100).checked_div(ran).unwrap_or(0);
    let _ = writeln!(
        out,
        "# Eval report: {} with {}",
        report.suite, report.planner
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Started {}. Success: **{passed}/{ran} ({rate}%)**.",
        report.started
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| task | try | result | turns | actions | tokens in (cached)/out | p50 action ms | p95 action ms | time ms | outcome | detail |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---|---|---|---|---|---|");
    for r in &report.results {
        let result = match (&r.skipped, r.success) {
            (Some(_), _) => "skip",
            (None, true) => "pass",
            (None, false) => "FAIL",
        };
        let detail = r.skipped.as_deref().unwrap_or(&r.detail);
        let _ = writeln!(
            out,
            "| {} | {} | {result} | {} | {} | {} ({})/{} | {} | {} | {} | {} | {} |",
            r.id,
            r.attempt,
            r.turns,
            r.actions,
            r.input_tokens,
            r.cached_input_tokens,
            r.output_tokens,
            ms(percentile(&r.action_ms, 50)),
            ms(percentile(&r.action_ms, 95)),
            r.duration_ms,
            cell(&r.outcome),
            cell(detail),
        );
    }
    let all_actions: Vec<u64> = report
        .results
        .iter()
        .flat_map(|r| r.action_ms.clone())
        .collect();
    let all_first: Vec<u64> = report
        .results
        .iter()
        .flat_map(|r| r.first_token_ms.clone())
        .collect();
    let tokens_in: u64 = report.results.iter().map(|r| r.input_tokens).sum();
    let tokens_cached: u64 = report.results.iter().map(|r| r.cached_input_tokens).sum();
    let tokens_out: u64 = report.results.iter().map(|r| r.output_tokens).sum();
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Latency: observation→settled per action p50 {} ms, p95 {} ms ({} actions); request→first token p50 {} ms, p95 {} ms.",
        ms(percentile(&all_actions, 50)),
        ms(percentile(&all_actions, 95)),
        all_actions.len(),
        ms(percentile(&all_first, 50)),
        ms(percentile(&all_first, 95)),
    );
    let _ = writeln!(
        out,
        "Tokens: {tokens_in} in ({tokens_cached} from the prompt cache), {tokens_out} out. Cost estimate: not available (the model registry has no prices yet)."
    );
    out
}

/// Keeps a table cell on one line and free of `|`.
fn cell(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c == '|' || c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    if trimmed.chars().count() > 80 {
        let mut cut: String = trimmed.chars().take(79).collect();
        cut.push('…');
        cut
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(action_ms: Vec<u64>) -> RunMetrics {
        RunMetrics {
            turns: 2,
            actions: 3,
            ok_actions: 3,
            input_tokens: 1000,
            output_tokens: 50,
            cached_input_tokens: 0,
            action_ms,
            first_token_ms: vec![400, 600],
        }
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[], 50), None);
        assert_eq!(percentile(&[5], 95), Some(5));
        assert_eq!(percentile(&[4, 1, 3, 2], 50), Some(2));
        assert_eq!(percentile(&[900, 1100], 95), Some(1100));
        assert_eq!(percentile(&(1..=100).collect::<Vec<_>>(), 95), Some(95));
    }

    #[test]
    fn markdown_has_success_rate_table_and_latencies() {
        let report = Report {
            suite: "basic".to_owned(),
            planner: "deepseek:deepseek-flash".to_owned(),
            started: "2026-12-16T10:00:00Z".to_owned(),
            results: vec![
                TaskResult::ran(
                    "fixture-search",
                    1,
                    true,
                    "done".to_owned(),
                    "state matches".to_owned(),
                    2500,
                    metrics(vec![900, 1100]),
                ),
                TaskResult::ran(
                    "fixture-combo",
                    1,
                    false,
                    "failed: a | b\nc".to_owned(),
                    "country = \"Türkiye\"".to_owned(),
                    4000,
                    metrics(vec![1500]),
                ),
                TaskResult::skipped("calculator-12x7", "desktop task; run with --desktop"),
            ],
        };
        assert_eq!(report.success_count(), (1, 2));
        let text = render_markdown(&report);
        assert!(text.contains("Success: **1/2 (50%)**"), "{text}");
        assert!(
            text.contains("| fixture-search | 1 | pass | 2 | 3 | 1000 (0)/50 | 900 | 1100 |"),
            "{text}"
        );
        assert!(text.contains("| calculator-12x7 | 1 | skip |"));
        assert!(
            text.contains("failed: a   b c"),
            "cells stay on one line: {text}"
        );
        assert!(
            text.contains("p50 1100 ms, p95 1500 ms (3 actions)"),
            "{text}"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"skipped\":\"desktop task; run with --desktop\""));
    }
}
