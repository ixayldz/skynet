//! Compare local eval runs. Only print numbers and fixed labels from trusted code.
use std::{collections::BTreeMap, fmt::Write as _, fs::File, io::BufReader, path::PathBuf};

use anyhow::{Result, anyhow, ensure};
use serde::Deserialize;
use skynet_eval::percentile;

#[derive(Deserialize)]
struct Run {
    suite: String,
    results: Vec<Attempt>,
}

#[derive(Deserialize)]
struct Attempt {
    id: String,
    attempt: u32,
    success: bool,
    skipped: serde_json::Value,
    duration_ms: u64,
    turns: u32,
    usage_events: u32,
    estimated_planner_usd: Option<f64>,
}

impl Run {
    fn scores(&self) -> Result<BTreeMap<(&str, u32), bool>> {
        ensure!(
            !self.suite.trim().is_empty() && !self.results.is_empty(),
            "empty eval report"
        );
        ensure!(
            !self.suite.trim().eq_ignore_ascii_case("waa"),
            "WAA agent runs lack evaluator scores"
        );
        let mut scores = BTreeMap::new();
        for row in &self.results {
            ensure!(row.skipped.is_null(), "skipped tasks cannot be compared");
            ensure!(
                !row.id.trim().is_empty() && row.attempt > 0,
                "invalid task or attempt"
            );
            ensure!(
                scores
                    .insert((row.id.as_str(), row.attempt), row.success)
                    .is_none(),
                "duplicate task attempt"
            );
        }
        Ok(scores)
    }

    fn cost_per_success(&self, wins: usize) -> Option<f64> {
        let count = u32::try_from(wins).ok().filter(|n| *n > 0)?;
        let mut total = 0.;
        for row in &self.results {
            let cost = row.estimated_planner_usd?;
            if row.turns == 0 || row.usage_events != row.turns || cost < 0. {
                return None;
            }
            total += cost;
        }
        total.is_finite().then_some(total / f64::from(count))
    }
}

fn table(runs: &[Run]) -> Result<String> {
    ensure!(runs.len() >= 2, "provide at least two eval reports");
    let baseline = runs[0].scores()?;
    let mut rows = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        ensure!(run.suite == runs[0].suite, "different eval suites");
        let scores = run.scores()?;
        ensure!(
            scores.keys().eq(baseline.keys()),
            "different task or attempt coverage"
        );
        let wins = scores.values().filter(|&&passed| passed).count();
        let durations: Vec<_> = run.results.iter().map(|r| r.duration_ms).collect();
        let cost = run
            .cost_per_success(wins)
            .map_or_else(|| "unknown".into(), |v| format!("{v:.8}"));
        let regressions = runs[0]
            .results
            .iter()
            .enumerate()
            .filter(|(_, r)| r.success && !scores[&(r.id.as_str(), r.attempt)])
            .map(|(i, _)| (i + 1).to_string())
            .collect::<Vec<_>>();
        let mut line = format!(
            "{}\t{wins}/{}\t{}\t{}\t{cost}",
            index + 1,
            scores.len(),
            percentile(&durations, 50).unwrap_or_default(),
            percentile(&durations, 95).unwrap_or_default()
        );
        if !regressions.is_empty() {
            write!(line, "\t{}", regressions.join(","))?;
        }
        rows.push((std::cmp::Reverse(wins), line));
    }
    rows.sort_by_key(|row| row.0);
    let mut output = String::from(
        "Reports numbered in argument order. Regressions are 1-based result rows in report 1.\nReport\tPassed\tp50 ms\tp95 ms\tPlanner USD/success\tRegressions\n",
    );
    for (_, line) in rows {
        writeln!(output, "{line}")?;
    }
    Ok(output)
}

pub(crate) fn compare(paths: &[PathBuf]) -> Result<()> {
    let runs = paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let file = File::open(path).map_err(|_| anyhow!("cannot open report {}", i + 1))?;
            serde_json::from_reader(BufReader::new(file))
                .map_err(|_| anyhow!("invalid eval report {}", i + 1))
        })
        .collect::<Result<Vec<Run>>>()?;
    print!("{}", table(&runs)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Run {
        serde_json::from_str(r#"{"suite":"basic","results":[
            {"id":"private","attempt":1,"success":true,"skipped":null,"duration_ms":7,"turns":1,"usage_events":1,"estimated_planner_usd":0.1},
            {"id":"private","attempt":2,"success":false,"skipped":null,"duration_ms":9,"turns":1,"usage_events":1,"estimated_planner_usd":0.2}
        ]}"#).unwrap()
    }

    #[test]
    fn ranks_by_passes_and_charges_failed_attempts() {
        let mut better = run();
        better.results[1].success = true;
        better.results[1].usage_events = 0;
        let mut worse = run();
        worse.results.reverse();
        worse.results[1].success = false;
        let text = table(&[run(), better, worse]).unwrap();
        assert!(!text.contains("private"));
        assert!(text.ends_with(
            "2\t2/2\t7\t9\tunknown\n1\t1/2\t7\t9\t0.30000000\n3\t0/2\t7\t9\tunknown\t1\n"
        ));
    }

    #[test]
    fn rejects_incomparable_reports() {
        for change in 0..6 {
            let mut other = run();
            match change {
                0 => other.suite = "other".into(),
                1 => other.results[0].attempt = 2,
                2 => other.results[0].attempt = 3,
                3 => other.results[0].skipped = "skip".into(),
                4 => other.results[0].id = "other".into(),
                _ => other.results.clear(),
            }
            assert!(table(&[run(), other]).is_err());
        }
        let mut waa = run();
        waa.suite = "waa".into();
        assert!(waa.scores().is_err());
    }
}
