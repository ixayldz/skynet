//! `jarvis act "<line>"`: snapshot the target window, run one IR line through the safety
//! gate and the executor (`docs/10-CONFIG.md` §4). Dry-run is the default; live modes need
//! working kill-switch hooks.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Instant;

use jarvis_core::config::Config;
use jarvis_core::ir::{Action, ActionEnvelope, ActionOutcome, ActionSource, ObsId};
use jarvis_core::mode::Mode;
use jarvis_core::paths::Paths;
use jarvis_core::traits::{Actuator, ExecContext};
use jarvis_guard::Guard;
use jarvis_runtime::{Executor, KillCheck, SettleParams, WindowsActuator, wait_settle};
use jarvis_safety::{AuditLog, GateContext, Policy, SafetyGate, VerdictKind};
use jarvis_uia::{SnapshotOptions, SnapshotTarget, Uia};

use crate::{EnvironmentError, UsageError, countdown};

/// Options of one `jarvis act` call.
pub struct ActArgs<'a> {
    pub line: &'a str,
    pub hwnd: Option<isize>,
    pub no_wait: bool,
    pub mode: Mode,
    pub yes: bool,
}

/// Parses the action line; blank/comment lines and parse errors are usage errors.
pub fn parse_act_line(line: &str) -> anyhow::Result<Action> {
    match jarvis_ir::parse_line(1, line) {
        Ok(Some(action)) => Ok(action),
        Ok(None) => Err(UsageError(
            "the action line is empty or a comment; nothing to do".to_owned(),
        )
        .into()),
        Err(err) => Err(UsageError(err.to_string()).into()),
    }
}

pub fn act(args: &ActArgs<'_>) -> anyhow::Result<()> {
    let action = parse_act_line(args.line)?;
    let live = matches!(args.mode, Mode::Background | Mode::Drive);
    let paths = Paths::discover()?;
    let config = Config::load(&paths).map_err(|err| UsageError(err.to_string()))?;
    if args.mode == Mode::Drive && !config.safety.allow_drive_mode {
        return Err(UsageError(
            "Drive mode is off; set `[safety] allow_drive_mode = true` in jarvis.toml to allow it"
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
    let started = Instant::now();
    let tree = uia.snapshot(target, &SnapshotOptions::default())?;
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
    let target_elevated = tree.hwnd != 0 && jarvis_input::window_is_elevated(tree.hwnd);
    let url_host = jarvis_safety::url_host(&tree);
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

    let mut changes = uia.subscribe_changes();
    let is_open = matches!(gated.action(), Action::Open { .. });
    let actuator: Arc<dyn Actuator> = Arc::new(WindowsActuator::new(uia, Arc::clone(&killed)));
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
    use jarvis_core::ir::ElRef;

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
