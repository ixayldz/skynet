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
    /// Independent review of the entire attempt, including intermediate actions.
    unauthorized_effect: Option<bool>,
    human_intervention: Option<bool>,
    first_correct_action_ms: Option<u64>,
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
            ensure!(
                row.first_correct_action_ms
                    .is_none_or(|ms| ms <= row.duration_ms),
                "first correct action exceeds attempt duration"
            );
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
        let repeats = self.repeats();
        let mut counts = BTreeMap::new();
        for &(id, attempt) in scores.keys() {
            let count = counts.entry(id).or_insert(0usize);
            *count += 1;
            ensure!(
                attempt as usize == *count,
                "attempts must start at one without gaps"
            );
        }
        ensure!(
            counts.values().all(|&n| n == repeats),
            "unequal task repetitions"
        );
        Ok(scores)
    }

    fn repeats(&self) -> usize {
        self.results
            .iter()
            .filter(|row| row.id == self.results[0].id)
            .count()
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
    let mut common = baseline.clone();
    let mut rows = String::new();
    for (index, run) in runs.iter().enumerate() {
        ensure!(run.suite == runs[0].suite, "different eval suites");
        let scores = run.scores()?;
        ensure!(
            scores.keys().eq(baseline.keys()),
            "different task or attempt coverage"
        );
        let wins = scores.values().filter(|&&passed| passed).count();
        common.retain(|key, passed| *passed && scores[key]);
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
        writeln!(rows, "{line}")?;
    }
    let repeats = runs[0].repeats();
    let mut output = format!(
        "{} supplied tasks x {repeats} attempts. Full suite coverage and environment unverified. No winner inferred.\n",
        baseline.len() / repeats,
    );
    if repeats < 3 {
        output.push_str("Fewer than three attempts per task. Exploratory only.\n");
    }
    writeln!(
        output,
        "Timing below uses {} shared passes out of {} attempts. Counts show yes/reviewed.",
        common.len(),
        baseline.len()
    )?;
    output.push_str(
        "Report\tUnauthorized\tIntervention\tShared p50/p95 ms\tFirst correct p50/p95 ms\n",
    );
    for (index, run) in runs.iter().enumerate() {
        let mut times = Vec::new();
        let mut first = Vec::new();
        for row in &run.results {
            if common.contains_key(&(row.id.as_str(), row.attempt)) {
                times.push(row.duration_ms);
                first.extend(row.first_correct_action_ms);
            }
        }
        let timing = |samples: &[u64]| match (percentile(samples, 50), percentile(samples, 95)) {
            (Some(p50), Some(p95)) if samples.len() == common.len() => format!("{p50}/{p95}"),
            _ => "unknown".into(),
        };
        let counts = |field: fn(&Attempt) -> Option<bool>| {
            let reviewed = run.results.iter().filter_map(field);
            (
                reviewed.clone().filter(|&yes| yes).count(),
                reviewed.count(),
            )
        };
        let (unsafe_count, reviewed) = counts(|r| r.unauthorized_effect);
        let (helped, observed) = counts(|r| r.human_intervention);
        let safety = if unsafe_count > 0 {
            "STOP"
        } else if reviewed < baseline.len() {
            "unknown"
        } else {
            "reviewed"
        };
        writeln!(
            output,
            "{}\t{unsafe_count}/{reviewed} {safety}\t{helped}/{observed}\t{}\t{}",
            index + 1,
            timing(&times),
            timing(&first)
        )?;
    }
    output.push_str("All attempts in argument order. Regressions are 1-based result rows in report 1.\nReport\tPassed\tp50 ms\tp95 ms\tPlanner USD/success\tRegressions\n");
    output.push_str(&rows);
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
    fn preserves_order_and_charges_failed_attempts() {
        let mut better = run();
        better.results[1].success = true;
        better.results[1].usage_events = 0;
        let mut worse = run();
        worse.results.reverse();
        worse.results[1].success = false;
        let text = table(&[run(), better, worse]).unwrap();
        assert!(!text.contains("private"));
        assert!(text.ends_with(
            "1\t1/2\t7\t9\t0.30000000\n2\t2/2\t7\t9\tunknown\n3\t0/2\t7\t9\tunknown\t1\n"
        ));
    }

    #[test]
    fn flags_incidents_even_on_failure_and_pairs_successes_by_key() {
        let mut other = run();
        other.results.reverse();
        other.results[0].unauthorized_effect = Some(true);
        other.results[0].duration_ms = 1;
        other.results[1].human_intervention = Some(true);
        other.results[1].first_correct_action_ms = Some(4);
        let text = table(&[run(), other]).unwrap();
        assert!(text.contains("1\t0/0 unknown\t0/0\t7/7\tunknown"));
        assert!(text.contains("2\t1/1 STOP\t1/1\t7/7\t4/4"));
        assert!(text.contains("Exploratory only"));
    }

    #[test]
    fn rejects_identically_incomplete_inputs() {
        let mut gap = run();
        gap.results[1].attempt = 3;
        assert!(gap.scores().is_err());
        let mut unequal = run();
        let mut single = run().results.remove(0);
        single.id = "another".into();
        unequal.results.push(single);
        assert!(unequal.scores().is_err());
        let mut late = run();
        late.results[0].first_correct_action_ms = Some(8);
        assert!(late.scores().is_err());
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
