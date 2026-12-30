//! T4.9: latency regression check for Skynet's own overhead (no model, no OS, no sleeps).
//!
//! Each hot path runs with fakes (`FakeAdapter` with no delay, so wall time is pure
//! overhead) and is timed as the median of many runs, divided by the median of a fixed CPU
//! calibration workload measured in the same process. Those machine-independent ratios are
//! compared with `tests/latency_baseline.toml`; a ratio more than 20 % above its baseline
//! fails (ROADMAP T4.9).
//!
//! Run in release (CI does): `cargo test --release -p skynet-brain --test latency -- --ignored`.
//! Refresh the baseline after an intended change:
//! `SKYNET_UPDATE_LATENCY_BASELINE=1 cargo test --release -p skynet-brain --test latency -- --ignored`.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use skynet_brain::{
    Planner, PlannerConfig, PromptBuilder, ReflexGrammar, TaskLimits, TaskOutcome, TurnRecord,
};
use skynet_core::config::{SafetyConfig, SettleConfig};
use skynet_core::fakes::{FakeActuator, FakePerceiver};
use skynet_core::ir::{ElRef, ObsId, Rect};
use skynet_core::mode::Mode;
use skynet_core::model::Capabilities;
use skynet_core::obs::{
    Observation, Pattern, RenderOptions, UiNode, UiTree, render_observation,
    render_observation_diff,
};
use skynet_models::FakeAdapter;
use skynet_safety::{Policy, SafetyGate};

/// Allowed growth over the baseline ratio.
const TOLERANCE: f64 = 1.20;
const WARMUP: usize = 3;
const RUNS: usize = 25;

fn el(n: u32) -> ElRef {
    ElRef::new(n).expect("element")
}

/// A 400-element tree: a window with 20 groups of 19 buttons/edits.
fn big_tree() -> UiTree {
    let mut nodes = vec![UiNode::new(el(1), "window", "Benchmark")];
    let mut n = 2;
    for group in 0..20 {
        let mut pane = UiNode::new(el(n), "group", format!("Group {group}"));
        pane.depth = 1;
        pane.bounds = Some(Rect::new(0, group * 40, 800, 40));
        nodes.push(pane);
        n += 1;
        for item in 0..19 {
            let kind = if item % 3 == 0 { "edit" } else { "button" };
            let mut node = UiNode::new(el(n), kind, format!("Item {group}-{item}"));
            node.depth = 2;
            node.patterns.push(if kind == "edit" {
                Pattern::Set
            } else {
                Pattern::Invoke
            });
            node.bounds = Some(Rect::new(item * 40, group * 40, 38, 38));
            if kind == "edit" {
                node.value = Some(format!("value {item}"));
            }
            nodes.push(node);
            n += 1;
        }
    }
    UiTree {
        nodes,
        focus: Some(2),
        window_title: "Benchmark".to_owned(),
        process_name: "bench.exe".to_owned(),
        pid: 1,
        hwnd: 1,
    }
}

fn gate() -> SafetyGate {
    let mut gate = SafetyGate::new(Policy::default_policy(), &SafetyConfig::default());
    gate.start_task("latency");
    gate
}

fn planner(script: &str, observations: usize) -> Planner {
    let perceiver = FakePerceiver::new();
    for i in 0..observations {
        perceiver.push_observation(Observation::new(
            ObsId(i as u64 + 1),
            Mode::DryRun,
            big_tree(),
        ));
    }
    let adapter = Arc::new(FakeAdapter::from_script(
        "fake:bench",
        script,
        Capabilities::default(),
        7,
    ));
    let config = PlannerConfig {
        limits: TaskLimits::default(),
        settle: SettleConfig {
            min_ms: 0,
            quiet_ms: 1,
            max_ms: 5,
        },
        ..PlannerConfig::default()
    };
    Planner::new(
        Arc::new(perceiver),
        adapter,
        Arc::new(FakeActuator::new()),
        gate(),
        Arc::new(|| false),
        config,
    )
}

fn median(mut samples: Vec<Duration>) -> f64 {
    samples.sort_unstable();
    samples[samples.len() / 2].as_secs_f64()
}

fn time(mut run: impl FnMut()) -> f64 {
    for _ in 0..WARMUP {
        run();
    }
    let samples = (0..RUNS)
        .map(|_| {
            let started = Instant::now();
            run();
            started.elapsed()
        })
        .collect();
    median(samples)
}

/// Fixed CPU + allocation work that scales with machine speed like the hot paths do.
fn calibration() {
    let mut words: Vec<String> = (0..20_000u64)
        .map(|i| format!("e{} {}", i.wrapping_mul(2_654_435_761) % 100_003, i % 97))
        .collect();
    words.sort_unstable();
    let joined = words.join("\n");
    black_box(joined.lines().filter(|l| l.contains("e1")).count());
}

fn measure() -> BTreeMap<String, f64> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let calibration = time(calibration);
    let mut results = BTreeMap::new();

    let script =
        "set e3 \"kedi\"\ninvoke e4\n---\ntoggle e5\ninvoke e6\n---\ninvoke e7\ndone \"ok\"";
    let planner_task = time(|| {
        let mut planner = planner(script, 12);
        let outcome = runtime.block_on(planner.run("benchmark task", Mode::DryRun));
        assert!(matches!(outcome, TaskOutcome::Done { .. }), "{outcome:?}");
    });
    results.insert("planner_task_3_turns".to_owned(), planner_task);

    let reflex = time(|| {
        let mut grammar = ReflexGrammar::new();
        let found = grammar
            .match_text("aşağı kaydır 3", Instant::now())
            .expect("reflex");
        let mut planner = planner("", 2).with_prefetched_observation(Some(Observation::new(
            ObsId(1),
            Mode::DryRun,
            big_tree(),
        )));
        let outcome =
            runtime.block_on(planner.run_reflex("aşağı kaydır 3", found, Mode::DryRun, None));
        assert!(matches!(outcome, TaskOutcome::Done { .. }), "{outcome:?}");
    });
    results.insert("reflex_match_and_run".to_owned(), reflex);

    let tree = big_tree();
    let options = RenderOptions::default();
    results.insert(
        "render_400_elements".to_owned(),
        time(|| {
            black_box(render_observation(black_box(&tree), &options));
        }),
    );
    let mut changed = big_tree();
    for node in changed.nodes.iter_mut().skip(5).step_by(40) {
        node.value = Some("changed".to_owned());
    }
    results.insert(
        "render_diff_400_elements".to_owned(),
        time(|| {
            black_box(render_observation_diff(
                black_box(&tree),
                black_box(&changed),
                &options,
            ));
        }),
    );
    let observation = Observation::new(ObsId(9), Mode::Background, big_tree());
    let screen = render_observation(&observation.tree, &options);
    let turns: Vec<TurnRecord> = (0..10)
        .map(|i| TurnRecord {
            screen: screen.clone(),
            lines: vec![format!("invoke e{}", i + 3), "type \"hello\"".to_owned()],
            notes: vec!["action ok".to_owned()],
            said: None,
        })
        .collect();
    let builder = PromptBuilder::new();
    results.insert(
        "prompt_build_10_turns".to_owned(),
        time(|| {
            black_box(builder.build(
                "benchmark",
                &screen,
                &observation,
                &turns,
                &Capabilities::default(),
            ));
        }),
    );

    results
        .into_iter()
        .map(|(name, seconds)| (name, seconds / calibration))
        .collect()
}

fn baseline_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/latency_baseline.toml")
}

#[test]
#[ignore = "timing check; run in release: cargo test --release -p skynet-brain --test latency -- --ignored"]
fn overhead_has_not_grown_more_than_20_percent() {
    let ratios = measure();
    if std::env::var_os("SKYNET_UPDATE_LATENCY_BASELINE").is_some() {
        let mut text = String::from(
            "# Skynet overhead ratios (hot path median / calibration median), release build.\n\
             # Regenerate: SKYNET_UPDATE_LATENCY_BASELINE=1 cargo test --release -p skynet-brain --test latency -- --ignored\n",
        );
        for (name, ratio) in &ratios {
            text.push_str(&format!("{name} = {ratio:.4}\n"));
        }
        std::fs::write(baseline_path(), text).expect("write baseline");
        eprintln!("baseline updated: {ratios:?}");
        return;
    }
    let text = std::fs::read_to_string(baseline_path()).expect("tests/latency_baseline.toml");
    let baseline: BTreeMap<String, f64> = toml::from_str(&text).expect("baseline TOML");
    let mut failures = Vec::new();
    for (name, ratio) in &ratios {
        let Some(base) = baseline.get(name) else {
            failures.push(format!("{name}: no baseline (regenerate the file)"));
            continue;
        };
        let limit = base * TOLERANCE;
        eprintln!("{name:<28} {ratio:>9.4} (baseline {base:.4}, limit {limit:.4})");
        if *ratio > limit {
            failures.push(format!(
                "{name}: {ratio:.4} > {limit:.4} ({:+.0} %)",
                (ratio / base - 1.0) * 100.0
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "latency overhead regressed:\n{}",
        failures.join("\n")
    );
}
