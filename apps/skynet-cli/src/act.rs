//! `skynet act "<line>"`: snapshot the target window, run one IR line through the safety
//! gate and the executor (`docs/10-CONFIG.md` §4). Dry-run is the default; live modes need
//! working kill-switch hooks.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Instant;

use skynet_core::config::Config;
use skynet_core::ir::{Action, ActionEnvelope, ActionOutcome, ActionSource, ObsId};
use skynet_core::mode::Mode;
use skynet_core::paths::Paths;
use skynet_core::traits::{Actuator, ExecContext};
use skynet_guard::Guard;
use skynet_runtime::{Executor, KillCheck, SettleParams, WindowsActuator, wait_settle};
use skynet_safety::{AuditLog, GateContext, Policy, SafetyGate, VerdictKind};
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};

use crate::{EnvironmentError, UsageError, countdown};

/// Options of one `skynet act` call.
pub struct ActArgs<'a> {
    pub line: &'a str,
    pub hwnd: Option<isize>,
    pub no_wait: bool,
    pub mode: Mode,
    pub yes: bool,
}

/// Parses the action line; blank/comment lines and parse errors are usage errors.
pub fn parse_act_line(line: &str) -> anyhow::Result<Action> {
    match skynet_ir::parse_line(1, line) {
        Ok(Some(action)) => Ok(action),
        Ok(None) => Err(UsageError(
            "the action line is empty or a comment; nothing to do".to_owned(),
        )
        .into()),
        Err(err) => Err(UsageError(err.to_string()).into()),
    }
}

pub fn act(args: &ActArgs<'_>) -> anyhow::Result<()> {
    scoped_act(args, Arc::new(|| false))
}

pub(crate) fn scoped_act(args: &ActArgs<'_>, stop: KillCheck) -> anyhow::Result<()> {
    execute(args, parse_act_line(args.line)?, stop)
}

pub fn input(action: Action) -> anyhow::Result<()> {
    execute(
        &ActArgs {
            line: "input",
            hwnd: None,
            no_wait: false,
            mode: Mode::Drive,
            yes: false,
        },
        action,
        Arc::new(|| false),
    )
}

fn click_window(at: skynet_core::ir::Point) -> anyhow::Result<isize> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    // SAFETY: Both functions only query window handles using a point passed by value.
    let root = unsafe { GetAncestor(WindowFromPoint(POINT { x: at.x, y: at.y }), GA_ROOT) };
    anyhow::ensure!(!root.0.is_null(), "no window at the click position");
    Ok(root.0 as isize)
}

fn execute(args: &ActArgs<'_>, action: Action, stop: KillCheck) -> anyhow::Result<()> {
    let live = matches!(args.mode, Mode::Background | Mode::Drive);
    let paths = Paths::discover()?;
    let config = Config::load(&paths).map_err(|err| UsageError(err.to_string()))?;
    if args.mode == Mode::Drive && !config.safety.allow_drive_mode {
        return Err(UsageError(
            "Drive mode is off; set `[safety] allow_drive_mode = true` in skynet.toml to allow it"
                .to_owned(),
        )
        .into());
    }
    let policy =
        Policy::load_or_create(&paths.policy_file()).map_err(|err| UsageError(err.to_string()))?;

    // Live modes refuse to start without the kill switch (AGENTS.md hard rule).
    let guard = if live {
        let guard = Guard::start(config.safety.pointer_tolerance);
        if !guard.status().is_healthy() {
            return Err(EnvironmentError(format!(
                "live modes need the Esc×2 kill switch, but {}",
                guard.status()
            ))
            .into());
        }
        Some(guard)
    } else {
        None
    };
    let killed: KillCheck = match &guard {
        Some(guard) => {
            let kill = guard.kill_switch();
            Arc::new(move || kill.is_killed())
        }
        None => Arc::new(|| false),
    };

    let killed: KillCheck = Arc::new(move || killed() || stop());
    if !args.no_wait {
        countdown(3);
    }
    if live {
        eprintln!("mode {}: press Esc twice to stop", args.mode);
    }
    let uia = Uia::spawn()?;
    let target = args
        .hwnd
        .map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
    let drive_click = match &action {
        Action::Click { at, .. } if args.mode == Mode::Drive => Some(*at),
        _ => None,
    };
    let target = if let Some(at) = drive_click {
        let hwnd = click_window(at)?;
        anyhow::ensure!(
            args.hwnd.is_none_or(|expected| expected == hwnd),
            "click outside target window"
        );
        SnapshotTarget::Window(hwnd)
    } else {
        target
    };
    let private = config
        .perception
        .private_mode
        .then_some(config.perception.private_app.as_str());
    let snapshot = |target| -> anyhow::Result<_> {
        anyhow::ensure!(!killed(), "stopped or target changed");
        let target = skynet_uia::private_target(target, private)
            .ok_or_else(|| anyhow::anyhow!("private mode blocks this window"))?;
        let (tree, note) = skynet_runtime::private_filter(
            uia.snapshot(target, &SnapshotOptions::default())?,
            private,
        );
        if let Some(note) = note {
            anyhow::bail!("refused: {note}");
        }
        Ok(tree)
    };
    let started = Instant::now();
    let tree = snapshot(target)?;
    eprintln!(
        "snapshot: {:.1} ms ({} nodes)",
        started.elapsed().as_secs_f64() * 1000.0,
        tree.nodes.len()
    );

    let obs_id = ObsId(1);
    let mut gate = SafetyGate::new(policy, &config.safety).with_audit(
        AuditLog::new(paths.audit_dir()),
        format!("cli-{}", std::process::id()),
    );
    gate.start_task("cli-act");
    gate.note_observation(&tree);
    let target_elevated = tree.hwnd != 0 && skynet_input::window_is_elevated(tree.hwnd);
    let url_host = skynet_safety::url_host(&tree);
    let ctx = GateContext {
        killed: killed(),
        tree: Some(&tree),
        obs_id: Some(obs_id),
        target_elevated,
        url_host: url_host.as_deref(),
        ..GateContext::new(args.mode, args.line)
    };
    let mut gated = gate.check_sync(
        ActionEnvelope::new(action, obs_id, ActionSource::User, 1),
        &ctx,
    );
    let verdict = gated.verdict().clone();
    eprintln!(
        "gate: {}{}: {}",
        verdict.kind,
        verdict
            .rule_id
            .as_deref()
            .map(|id| format!(" ({id})"))
            .unwrap_or_default(),
        verdict.reason
    );
    match verdict.kind {
        VerdictKind::Deny => anyhow::bail!("denied: {}", verdict.reason),
        VerdictKind::Confirm => {
            if !(args.yes || ask_yes_no(&format!("{} — do it? [y/N] ", verdict.reason))?) {
                anyhow::bail!("cancelled: {}", verdict.reason);
            }
            gated = gated
                .approve()
                .map_err(|_| anyhow::anyhow!("internal: confirm could not be approved"))?;
        }
        VerdictKind::Allow => {}
    }

    if let Some(at) = drive_click {
        anyhow::ensure!(click_window(at)? == tree.hwnd, "click target changed");
    } else if args.mode == Mode::Drive
        && matches!(gated.action(), Action::Type { .. } | Action::Keys { .. })
    {
        if verdict.kind == VerdictKind::Confirm && !args.yes {
            countdown(3);
        }
        let current = snapshot(SnapshotTarget::Foreground)?;
        anyhow::ensure!(
            current.hwnd != 0
                && current.hwnd == tree.hwnd
                && current.pid == tree.pid
                && current.focus == tree.focus
                && current.focus.and_then(|i| current.nodes.get(i))
                    == tree.focus.and_then(|i| tree.nodes.get(i)),
            "input target changed"
        );
    }
    let mut changes = uia.subscribe_changes();
    let is_open = matches!(gated.action(), Action::Open { .. });
    let actuator: Arc<dyn Actuator> =
        Arc::new(WindowsActuator::new(uia, Arc::clone(&killed)).with_privacy(&config.perception));
    let executor = Executor::new(actuator, killed);
    let exec_ctx = ExecContext {
        hwnd: (tree.hwnd != 0).then_some(tree.hwnd),
        ..ExecContext::new(args.mode, obs_id)
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(executor.execute(&gated, &exec_ctx));
    if live && outcome == ActionOutcome::Ok {
        let mut params = SettleParams::from_config(&config.settle);
        if is_open {
            params = params.after_open();
        }
        let settle = runtime.block_on(wait_settle(&mut changes, None, params, Instant::now()));
        eprintln!("settle: {settle}");
    }
    drop(guard);
    match outcome {
        ActionOutcome::Ok => {
            println!("ok: {}", args.line);
            Ok(())
        }
        ActionOutcome::Simulated => {
            println!("simulated (dry run): {}", args.line);
            Ok(())
        }
        ActionOutcome::Stale => {
            anyhow::bail!("stale: the element changed; re-observe and try again")
        }
        ActionOutcome::Refused(reason) => anyhow::bail!("refused: {reason}"),
        ActionOutcome::Error(message) => anyhow::bail!("error: {message}"),
    }
}

/// Terminal confirmation until the overlay exists (ROADMAP T1.13).
fn ask_yes_no(prompt: &str) -> anyhow::Result<bool> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "e" | "evet"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ElRef;

    #[test]
    fn parses_any_action_line() {
        assert_eq!(
            parse_act_line("invoke e25").unwrap(),
            Action::Invoke {
                el: ElRef::new(25).unwrap()
            }
        );
        assert!(matches!(
            parse_act_line("click 1 2").unwrap(),
            Action::Click { .. }
        ));
    }

    #[test]
    fn rejects_blank_comment_and_malformed_lines_as_usage_errors() {
        for line in ["", "# note", "invoke e0", "clik e1"] {
            let err = parse_act_line(line).expect_err(line);
            assert!(
                err.downcast_ref::<UsageError>().is_some(),
                "{line}: {err:#}"
            );
        }
    }
}
