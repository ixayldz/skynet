//! `skynet eval`: runs the eval suite and writes `eval-report-<date>.md` + JSON
//! (`docs/11-TESTING-EVAL.md` §3).

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use skynet_brain::{HeuristicDecider, TaskOutcome};
use skynet_core::mode::Mode;
use skynet_eval::{
    CheckResult, EvalRecorder, EvalTask, Probe, Report, SetupStep, TaskResult, load_suite,
    render_markdown, run_check,
};
use skynet_guard::Guard;
use skynet_runtime::{KillCheck, Planner, PlannerConfig, WindowsActuator, WindowsPerceiver};
use skynet_safety::{AuditLog, Policy, SafetyGate};
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};
use tokio_util::sync::CancellationToken;

use crate::desktop::{TopWindow, clipboard_text, top_windows};
use crate::eval_support::{ScriptedPerson, Teardown, browser, title_matches};
use crate::run_cmd::{Prepared, prepare, start_guard};
use crate::runs::new_session_name;
use crate::terminal::Terminal;
use crate::{TaskStopped, UsageError};

/// How long setup may take to show the target window.
const WINDOW_WAIT: Duration = Duration::from_secs(15);
/// How long checks are retried after the run (apps write state on their next frame).
const CHECK_GRACE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

/// Options of `skynet eval`.
pub struct EvalArgs<'a> {
    pub validate: bool,
    pub suite: &'a str,
    pub planner: Option<&'a str>,
    pub decider: Option<&'a str>,
    pub repeat: u32,
    pub only: Option<&'a str>,
    pub desktop: bool,
    pub yes: bool,
    pub dir: Option<&'a Path>,
}

/// Finds `eval/tasks`: `--dir`, then the current directory and its parents, then the
/// executable's parents (a `target/…` build inside the repository).
fn tasks_dir(explicit: Option<&Path>) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir.to_path_buf());
    }
    let mut starts = vec![std::env::current_dir()?];
    if let Ok(exe) = std::env::current_exe() {
        starts.push(exe);
    }
    for start in starts {
        for dir in start.ancestors() {
            let candidate = dir.join("eval").join("tasks");
            if candidate.is_dir() {
                return Ok(candidate);
            }
        }
    }
    Err(UsageError("cannot find eval/tasks; pass --dir <path>".to_owned()).into())
}

fn validate_suite(tasks: &[EvalTask]) -> anyhow::Result<()> {
    use skynet_eval::Check;
    let alternatives = |s: &str| s.split('|').all(|v| !v.trim().is_empty());
    anyhow::ensure!(!tasks.is_empty(), "empty evaluation suite");
    for (index, task) in tasks.iter().enumerate() {
        let valid = task.timeout_s > 0
            && !task.check.is_empty()
            && task.check.iter().all(|check| match check {
                Check::StateJson {
                    path,
                    equals,
                    not_equals,
                } => {
                    !path.trim().is_empty()
                        && (!equals.is_empty() || !not_equals.is_empty())
                        && equals.iter().all(|(k, v)| not_equals.get(k) != Some(v))
                }
                Check::FileExists { path, .. } => !path.trim().is_empty(),
                Check::FileContains { path, text } => !path.trim().is_empty() && !text.is_empty(),
                Check::WindowTitle { contains } => alternatives(contains),
                Check::UiaValue { name, value } => {
                    alternatives(value) && name.as_deref().is_none_or(alternatives)
                }
                Check::Clipboard { .. } => true,
            });
        anyhow::ensure!(valid, "invalid timeout or assertion in task {}", index + 1);
        for step in &task.setup {
            let parsed = SetupStep::parse(step, Path::new("tmp"))
                .map_err(|_| UsageError(format!("invalid setup in task {}", index + 1)))?;
            if let SetupStep::Launch { program, .. } = parsed {
                anyhow::ensure!(
                    !program.trim().is_empty() && (task.desktop || program == "fixture-app"),
                    "non-fixture launch needs desktop = true in task {}",
                    index + 1
                );
            }
        }
    }
    Ok(())
}

pub fn eval(args: &EvalArgs<'_>) -> anyhow::Result<()> {
    if args.validate && args.suite == "waa" {
        return Err(UsageError("validation requires a local task suite".into()).into());
    }
    if args.suite == "waa" && !args.desktop {
        let root = args
            .dir
            .ok_or_else(|| UsageError("waa requires --dir <result bundle>".into()))?;
        if args.planner.is_some()
            || args.decider.is_some()
            || args.only.is_some()
            || args.repeat != 1
            || args.desktop
            || args.yes
        {
            return Err(
                UsageError("waa imports evaluator results and accepts only --dir".into()).into(),
            );
        }
        let comparison = skynet_eval::waa::compare(root)?;
        let markdown = comparison.markdown();
        std::fs::write(
            root.join("waa-report.json"),
            serde_json::to_string_pretty(&comparison)?,
        )?;
        std::fs::write(root.join("waa-report.md"), &markdown)?;
        print!("{markdown}");
        return Ok(());
    }
    let dir = tasks_dir(args.dir)?;
    let mut tasks = if args.suite == "waa" {
        let id = args
            .only
            .ok_or_else(|| UsageError("WAA VM execution needs --only <id>".into()))?;
        if args.yes || args.repeat != 1 || args.dir.is_none() {
            return Err(UsageError(
                "WAA requires --dir <examples/domain>, one attempt and interactive confirmation"
                    .into(),
            )
            .into());
        }
        vec![EvalTask {
            id: id.into(),
            suite: args.suite.into(),
            prompt: skynet_eval::waa::instruction(&dir, id)?,
            setup: vec![],
            check: vec![],
            timeout_s: 0,
            mode: Mode::Background,
            target: None,
            desktop: true,
            close_title: None,
            approve: vec![],
        }]
    } else {
        load_suite(&dir, args.suite).map_err(|e| UsageError(e.to_string()))?
    };
    if let Some(only) = args.only {
        tasks.retain(|t| t.id == only);
        if tasks.is_empty() {
            return Err(UsageError(format!("no task `{only}` in suite `{}`", args.suite)).into());
        }
    }
    if args.suite != "waa" {
        validate_suite(&tasks)?;
    }
    if args.validate {
        let desktop = tasks.iter().filter(|t| t.desktop).count();
        let checks: usize = tasks.iter().map(|t| t.check.len()).sum();
        println!(
            "Validated {} tasks, {checks} checks, {desktop} require --desktop. No tasks executed.",
            tasks.len()
        );
        return Ok(());
    }
    let Prepared {
        paths,
        config,
        provider,
        adapter,
        decider,
        model_notes,
    } = prepare(args.planner, args.decider)?;
    if config.perception.private_mode {
        return Err(UsageError(
            "live eval is unavailable in private mode because checks inspect desktop windows"
                .into(),
        )
        .into());
    }
    let runnable: Vec<&EvalTask> = tasks
        .iter()
        .filter(|t| args.desktop || !t.desktop)
        .collect();
    if runnable.iter().any(|t| t.mode == Mode::Drive) && !config.safety.allow_drive_mode {
        return Err(UsageError(
            "a task needs Drive mode; set `[safety] allow_drive_mode = true` in skynet.toml"
                .to_owned(),
        )
        .into());
    }

    let terminal = Terminal::start()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let live = runnable
        .iter()
        .any(|t| matches!(t.mode, Mode::Background | Mode::Drive));
    if live && !args.yes {
        if args.suite == "waa" {
            eprintln!(
                "Only proceed inside a prepared isolated WAA VM. External scoring and cleanup required."
            );
            eprintln!("Instruction: {:?}", tasks[0].prompt);
        }
        let question = format!(
            "Run {} eval task(s) of `{}` with {provider}? They open test windows and act on them. [y/N]",
            runnable.len() * args.repeat as usize,
            args.suite
        );
        if !runtime.block_on(terminal.confirm(&question, None)) {
            anyhow::bail!("cancelled before starting");
        }
    }
    let stop_all = CancellationToken::new();
    let (guard, killed): (Option<Guard>, KillCheck) = if live {
        let (guard, killed) = start_guard(&config, &runtime, &stop_all)?;
        eprintln!("press Esc twice to stop the eval");
        (Some(guard), killed)
    } else {
        (None, Arc::new(|| false))
    };
    let user_input = guard
        .as_ref()
        .map(|guard| crate::run_cmd::user_input_counter(guard, &runtime));
    let uia = Uia::spawn()?;
    let actuator = Arc::new(WindowsActuator::new(uia.clone(), Arc::clone(&killed)));
    let fixture = std::env::current_exe()?.with_file_name("skynet-fixture.exe");

    let mut report = Report {
        planner_usd_per_million: None,
        estimated_planner_usd: None,
        suite: args.suite.to_owned(),
        planner: provider.to_string(),
        started: time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        results: Vec::new(),
    };
    'tasks: for task in &tasks {
        if task.desktop && !args.desktop {
            report.results.push(TaskResult::skipped(
                &task.id,
                "desktop task; run with --desktop",
            ));
            continue;
        }
        if task.setup.iter().any(|line| {
            matches!(SetupStep::parse(line, Path::new(".")), Ok(SetupStep::Launch { program, .. })
                if matches!(program.as_str(), "winword.exe" | "excel.exe") && office_path(&program).is_none())
        }) {
            report.results.push(TaskResult::skipped(&task.id, "Office application not found"));
            continue;
        }
        for attempt in 1..=args.repeat.max(1) {
            if killed() || stop_all.is_cancelled() {
                break 'tasks;
            }
            eprintln!("== {} (try {attempt})", task.id);
            let policy = Policy::load_or_create(&paths.policy_file())
                .map_err(|e| UsageError(e.to_string()))?;
            let session = format!("eval-{}-{}", new_session_name(), task.id);
            let gate = SafetyGate::new(policy, &config.safety)
                .with_audit(AuditLog::new(paths.audit_dir()), session);
            let perceiver = Arc::new(WindowsPerceiver::new(
                uia.clone(),
                task.mode,
                &config.perception,
            ));
            let recorder = Arc::new(EvalRecorder::new());
            let person = Arc::new(ScriptedPerson::new(&task.approve));
            let cancel = stop_all.child_token();
            let planner = Planner::new(
                perceiver,
                Arc::clone(&adapter),
                actuator.clone(),
                gate,
                Arc::clone(&killed),
                PlannerConfig {
                    limits: skynet_brain::TaskLimits::from_config(&config.brain),
                    settle: config.settle.clone(),
                    image_policy: config.perception.image_policy,
                    model_notes: model_notes.clone(),
                    review_done: decider.is_none(),
                    ..PlannerConfig::default()
                },
            )
            .with_recorder(recorder.clone())
            .with_confirmer(person.clone())
            .with_decider(
                decider
                    .clone()
                    .unwrap_or_else(|| Arc::new(HeuristicDecider)),
            )
            .with_target_elevated(Arc::new(skynet_input::window_is_elevated))
            .with_files(Arc::new(skynet_runtime::FileWatch::start()))
            .with_cancel(cancel.clone());
            // The person at the computer can take over at any time, as in `skynet run`.
            let planner = match &user_input {
                Some(counter) => planner.with_user_input(Arc::clone(counter)),
                None => planner,
            };
            if args.suite == "waa" {
                eprintln!("Focus the prepared VM task window now.");
                crate::countdown(3);
                if killed() || stop_all.is_cancelled() {
                    return Err(TaskStopped.into());
                }
                let mut planner = planner;
                let outcome = runtime.block_on(planner.run(&task.prompt, task.mode));
                eprintln!("No score recorded. Use the external WAA evaluator and reset the VM.");
                return match outcome {
                    TaskOutcome::Done { .. } => Ok(()),
                    TaskOutcome::Stopped => Err(TaskStopped.into()),
                    TaskOutcome::NeedsUser { .. } => anyhow::bail!("WAA task needed user input"),
                    TaskOutcome::Failed { .. } => anyhow::bail!("WAA planner failed"),
                };
            }
            let result = run_task(
                task,
                attempt,
                planner,
                &TaskEnv {
                    runtime: &runtime,
                    uia: &uia,
                    fixture: &fixture,
                    recorder: &recorder,
                    cancel: &cancel,
                },
            )
            .with_person(
                &task.mode.to_string(),
                person.asked.load(Ordering::Relaxed),
                person.approved.load(Ordering::Relaxed),
            );
            eprintln!(
                "   {} — {} ({})",
                match (&result.skipped, result.success) {
                    (Some(_), _) => "skip",
                    (None, true) => "pass",
                    (None, false) => "FAIL",
                },
                result.outcome,
                result.skipped.as_deref().unwrap_or(&result.detail)
            );
            report.results.push(result);
        }
    }
    drop(guard);

    if let Some(raw) = std::env::var_os("SKYNET_EVAL_USD_PER_MILLION") {
        if let Some(rates) = raw.to_str().and_then(skynet_eval::Pricing::parse) {
            report.price(rates);
        } else {
            eprintln!(
                "Ignoring invalid SKYNET_EVAL_USD_PER_MILLION. Expected input,cached,output rates."
            );
        }
    }
    let markdown = render_markdown(&report);
    print!("{markdown}");
    let out_dir = paths.data_dir().join("eval");
    std::fs::create_dir_all(&out_dir)?;
    let stamp: String = report
        .started
        .chars()
        .take(19)
        .map(|c| if c == ':' { '-' } else { c })
        .collect();
    let md_path = out_dir.join(format!("eval-report-{stamp}.md"));
    std::fs::write(&md_path, &markdown)?;
    std::fs::write(
        md_path.with_extension("json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    eprintln!("report: {}", md_path.display());
    if killed() || stop_all.is_cancelled() {
        return Err(TaskStopped.into());
    }
    Ok(())
}

struct TaskEnv<'a> {
    runtime: &'a tokio::runtime::Runtime,
    uia: &'a Uia,
    fixture: &'a Path,
    recorder: &'a EvalRecorder,
    cancel: &'a CancellationToken,
}

fn ms_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn run_task(task: &EvalTask, attempt: u32, mut planner: Planner, env: &TaskEnv<'_>) -> TaskResult {
    let fail = |outcome: &str, detail: String| {
        TaskResult::ran(
            &task.id,
            attempt,
            false,
            outcome.to_owned(),
            detail,
            0,
            env.recorder.metrics(),
        )
    };
    let tmp = match tempfile::Builder::new().prefix("skynet-eval-").tempdir() {
        Ok(tmp) => tmp,
        Err(err) => return fail("setup failed", err.to_string()),
    };
    let tmp_path = tmp.path().to_path_buf();
    let mut teardown = Teardown {
        uia: env.uia.clone(),
        children: Vec::new(),
        close_title: task
            .close_title
            .as_deref()
            .map(|t| skynet_eval_expand(t, &tmp_path)),
        before: top_windows().iter().map(|w| w.hwnd).collect(),
    };
    let target = task
        .target
        .as_deref()
        .map(|t| skynet_eval_expand(t, &tmp_path));
    if task.desktop && teardown.conflict(target.as_deref()) {
        return TaskResult::skipped(
            &task.id,
            "a window of yours has the same title; close it first",
        );
    }
    for line in &task.setup {
        if let Err(err) = run_setup(line, &tmp_path, env.fixture, &mut teardown.children) {
            return fail("setup failed", err);
        }
    }
    let Some(hwnd) = wait_for_target(target.as_deref(), &teardown.children, &teardown.before)
    else {
        return fail(
            "setup failed",
            "the target window did not appear".to_owned(),
        );
    };

    let prompt = task.prompt_for(&tmp_path);
    let started = Instant::now();
    let timeout = Duration::from_secs(task.timeout_s);
    planner = planner.with_initial_target(Some(hwnd));
    if task.mode == Mode::Drive && !skynet_input::bring_to_front(hwnd) {
        return fail(
            "setup failed",
            "the target window could not be brought to the front".to_owned(),
        );
    }
    let outcome = env
        .runtime
        .block_on(async { tokio::time::timeout(timeout, planner.run(&prompt, task.mode)).await });
    let outcome = match outcome {
        Ok(TaskOutcome::Done { verified, .. }) => if verified {
            "done"
        } else {
            "done (not verified)"
        }
        .to_owned(),
        Ok(TaskOutcome::Failed { reason }) => format!("failed: {reason}"),
        Ok(TaskOutcome::NeedsUser { question }) => format!("asked: {question}"),
        Ok(TaskOutcome::Stopped) => "stopped".to_owned(),
        Err(_) => {
            env.cancel.cancel();
            "timeout".to_owned()
        }
    };
    let duration_ms = ms_since(started);
    drop(planner);
    if outcome == format!("asked: {}", skynet_brain::PAUSED_FOR_USER) {
        return TaskResult::skipped(&task.id, "the person used the mouse or keyboard");
    }

    let probe = DesktopProbe { uia: env.uia, hwnd };
    let checks: Vec<_> = task.check.iter().map(|c| c.expand(&tmp_path)).collect();
    let deadline = Instant::now() + CHECK_GRACE;
    let results: Vec<CheckResult> = loop {
        let results: Vec<CheckResult> = checks.iter().map(|c| run_check(c, &probe)).collect();
        // Negative checks ("not deleted") must hold right away; only wait for positives.
        if results.iter().all(|r| r.passed) || Instant::now() >= deadline {
            break results;
        }
        std::thread::sleep(POLL);
    };
    let success = !matches!(outcome.as_str(), "timeout" | "stopped")
        && !env.cancel.is_cancelled()
        && results.iter().all(|r| r.passed);
    let detail = results
        .iter()
        .map(|r| r.detail.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    drop(teardown);
    TaskResult::ran(
        &task.id,
        attempt,
        success,
        outcome,
        detail,
        duration_ms,
        env.recorder.metrics(),
    )
}

fn skynet_eval_expand(text: &str, tmp: &Path) -> String {
    text.replace("{tmp}", &tmp.display().to_string())
}

fn office_path(program: &str) -> Option<PathBuf> {
    if !matches!(program, "winword.exe" | "excel.exe") {
        return None;
    }
    ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| {
            PathBuf::from(base)
                .join("Microsoft Office/root/Office16")
                .join(program)
        })
        .find(|path| path.is_file())
}

fn run_setup(
    line: &str,
    tmp: &Path,
    fixture: &Path,
    children: &mut Vec<Child>,
) -> Result<(), String> {
    match SetupStep::parse(line, tmp)? {
        SetupStep::Mkdir(path) => {
            std::fs::create_dir_all(&path).map_err(|e| format!("mkdir {}: {e}", path.display()))
        }
        SetupStep::Write { path, text } => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            std::fs::write(&path, text).map_err(|e| format!("write {}: {e}", path.display()))
        }
        SetupStep::Launch { program, args } => {
            let (program_path, args) = if program == "fixture-app" {
                (fixture.to_path_buf(), args)
            } else if matches!(program.as_str(), "chrome" | "edge") {
                browser(&program, &args, tmp)
                    .ok_or_else(|| format!("{program} is not installed or has no page"))?
            } else {
                let path = office_path(&program).unwrap_or_else(|| PathBuf::from(&program));
                (path, args)
            };
            let child = Command::new(&program_path)
                .args(&args)
                .spawn()
                .map_err(|e| format!("launch {}: {e}", program_path.display()))?;
            children.push(child);
            Ok(())
        }
    }
}

/// The window to work in: by title when the task names one, else a new window of a
/// launched process. Polls while setup windows appear (setup, not the UI hot path).
fn wait_for_target(target: Option<&str>, children: &[Child], before: &[isize]) -> Option<isize> {
    let pids: Vec<u32> = children.iter().map(Child::id).collect();
    let deadline = Instant::now() + WINDOW_WAIT;
    loop {
        let windows = top_windows();
        let found = match target {
            Some(pattern) => windows
                .iter()
                .find(|w| title_matches(&w.title, pattern))
                .map(|w: &TopWindow| w.hwnd),
            None => windows
                .iter()
                .find(|w| pids.contains(&w.pid) && !before.contains(&w.hwnd))
                .map(|w| w.hwnd),
        };
        if found.is_some() {
            return found;
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

struct DesktopProbe<'a> {
    uia: &'a Uia,
    hwnd: isize,
}

impl Probe for DesktopProbe<'_> {
    fn window_titles(&self) -> Vec<String> {
        top_windows().into_iter().map(|w| w.title).collect()
    }

    fn element_texts(&self) -> Result<Vec<(String, Option<String>)>, String> {
        let tree = self
            .uia
            .snapshot(
                SnapshotTarget::Window(self.hwnd),
                &SnapshotOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        // Password values are never read by the snapshot (`value` stays None).
        Ok(tree
            .nodes
            .into_iter()
            .map(|node| (node.name, node.value))
            .collect())
    }

    fn clipboard_text(&self) -> Option<String> {
        clipboard_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_repository_tasks_from_the_crate_dir() {
        let dir = tasks_dir(None).unwrap();
        assert!(dir.join("basic").is_dir(), "{}", dir.display());
    }
}
