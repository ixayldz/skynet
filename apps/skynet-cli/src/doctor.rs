//! `skynet doctor`: environment checks with plain-language fixes (`docs/10-CONFIG.md` §4).
//!
//! Each check produces a [`Check`]; the pure parts (OS build rule, key discovery, report
//! rendering and exit code) are unit tested, the live probes run only from the CLI.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use skynet_capture::{CaptureOptions, CaptureTarget, capture_once};
use skynet_core::config::{Config, PointerTolerance};
use skynet_core::paths::Paths;
use skynet_guard::Guard;
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};

/// Minimum supported Windows build (Windows 10 2004, NFR-9).
pub const MIN_BUILD: u32 = 19041;

/// Provider key environment variables (`docs/10-CONFIG.md` §3), in display order.
pub const KEY_ENV_VARS: [(&str, &str); 9] = [
    ("openai", "OPENAI_API_KEY"),
    ("anthropic", "ANTHROPIC_API_KEY"),
    ("gemini", "GEMINI_API_KEY"),
    ("openrouter", "OPENROUTER_API_KEY"),
    ("openai-compatible", "OPENAI_COMPATIBLE_API_KEY"),
    ("deepseek", "DEEPSEEK_API_KEY"),
    ("zai", "ZAI_API_KEY"),
    ("minimax", "MINIMAX_API_KEY"),
    ("qwen", "DASHSCOPE_API_KEY"),
];

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Works.
    Ok,
    /// Works with a limitation, or not needed yet.
    Warn,
    /// Broken: live modes would fail.
    Fail,
}

/// One doctor line: what was checked, what was found and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Short name, e.g. `UI Automation`.
    pub name: &'static str,
    /// Result.
    pub level: Level,
    /// What was found.
    pub detail: String,
    /// Plain-language fix for warnings and failures.
    pub fix: Option<String>,
    /// True for configuration problems (exit code 2 instead of 3).
    pub config: bool,
}

impl Check {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Ok,
            detail: detail.into(),
            fix: None,
            config: false,
        }
    }

    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
            config: false,
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
            config: false,
        }
    }
}

/// Only send a fixed text request. Keep provider errors and generated text out of diagnostics.
async fn probe(adapter: &dyn skynet_core::model::ModelAdapter, limit: Duration) -> Check {
    use skynet_core::model::{ChatRequest, StreamEvent};
    use tokio_util::sync::CancellationToken;
    let cancel = CancellationToken::new();
    let turn = async {
        let mut request = ChatRequest::simple("Connectivity check.", "Reply with OK.");
        request.max_output_tokens = 32;
        let mut events = adapter.stream(request, cancel.clone()).await?;
        let mut output = false;
        while let Some(event) = std::future::poll_fn(|cx| events.as_mut().poll_next(cx)).await {
            match event {
                StreamEvent::TextDelta(text) | StreamEvent::ActLine(text) => {
                    output |= !text.trim().is_empty()
                }
                StreamEvent::Error(error) => return Err(error),
                StreamEvent::Done { .. } => return Ok(output),
                _ => {}
            }
        }
        Ok(false)
    };
    let result = tokio::time::timeout(limit, turn).await;
    cancel.cancel();
    match result {
        Ok(Ok(true)) => Check::ok("Model", "received a text response"),
        Err(_) => Check::fail(
            "Model",
            "response timed out",
            "check network access or start the local server",
        ),
        Ok(Err(skynet_core::model::ModelError::Auth)) => Check::fail(
            "Model",
            "authentication failed",
            "check the provider key with skynet keys",
        ),
        _ => Check::fail(
            "Model",
            "no complete text response",
            "check model access, quota and endpoint",
        ),
    }
}

pub fn check_model(name: &str) -> Check {
    use skynet_models::{ProviderString, Registry, create_adapter};
    let setup = || -> anyhow::Result<_> {
        let provider: ProviderString = name.parse()?;
        let catalog = crate::run_cmd::catalog(&Paths::discover()?)?;
        let registry = Registry::builtin();
        let key = crate::run_cmd::resolve_key(
            &catalog,
            &provider.vendor,
            &skynet_core::secrets::KeyringStore,
        )?;
        Ok(create_adapter(&provider, &catalog, &registry, key)?)
    };
    let Ok(adapter) = setup() else {
        let mut check = Check::fail(
            "Model",
            "cannot configure probe",
            "use --model vendor:model and check the provider configuration and key",
        );
        check.config = true;
        return check;
    };
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(probe(adapter.as_ref(), Duration::from_secs(15))),
        Err(_) => Check::fail(
            "Model",
            "cannot start runtime",
            "check available system resources",
        ),
    }
}

/// Runs every live check in order.
pub fn run_all(dpi_result: Result<(), String>) -> Vec<Check> {
    let (config, loaded) = check_config();
    let private = loaded.as_ref().map(|cfg| cfg.perception.private_mode);
    let hooks = check_hooks();
    let [uia, capture] = screen_checks(private);
    let mut checks = vec![
        check_os_build(os_build()),
        check_dpi(dpi_result, dpi_is_per_monitor_v2()),
        config,
        hooks,
        uia,
        capture,
        check_keys(|provider, var| {
            use skynet_core::secrets::SecretStore;
            std::env::var_os(var).is_some_and(|value| !value.is_empty())
                || skynet_core::secrets::KeyringStore
                    .get(provider)
                    .ok()
                    .flatten()
                    .is_some()
        }),
        check_microphone(skynet_audio::input_devices().map_err(|err| err.to_string())),
    ];
    if let Some(cfg) = loaded {
        checks.extend(local_model_checks(&cfg.models.stt, &cfg.models.decider));
    }
    checks
}

fn local_model_checks(stt: &str, decider: &str) -> Vec<Check> {
    let mut checks = Vec::new();
    if stt.trim().starts_with("local:") {
        checks.push(Check::warn(
            "Local Whisper",
            "this build cannot transcribe locally, even with weights installed",
            "use an OpenAI-compatible models.stt or run text tasks. For future setup, install LLVM \
             (winget install LLVM.LLVM) and CMake for compilation, then save ggml-large-v3-turbo-q5_0.bin \
             from https://huggingface.co/ggerganov/whisper.cpp/tree/main in %LOCALAPPDATA%\\Skynet\\models \
             (default location).",
        ));
    }
    if decider.trim().starts_with("local:") {
        checks.push(Check::warn(
            "Local ONNX decider",
            "this build lacks ONNX/DirectML integration and uses the heuristic decider",
            "set models.decider = \"heuristic\" or configure a model provider. \
             Installing weights alone cannot enable local decisions.",
        ));
    }
    checks
}

/// Microphone rule: at least one input device (needed only for voice).
#[must_use]
pub fn check_microphone(devices: Result<Vec<String>, String>) -> Check {
    match devices {
        Ok(devices) if !devices.is_empty() => Check::ok(
            "Microphone",
            format!("{} input device(s), e.g. {}", devices.len(), devices[0]),
        ),
        Ok(_) => Check::warn(
            "Microphone",
            "no input device found",
            "plug in a microphone for voice; text tasks work without one",
        ),
        Err(err) => Check::warn(
            "Microphone",
            format!("cannot list input devices ({err})"),
            "check Settings > Privacy > Microphone; text tasks work without one",
        ),
    }
}

/// Renders the report: one line per check, then the fixes, then a summary line.
#[must_use]
pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    for check in checks {
        let tag = match check.level {
            Level::Ok => "[ ok ]",
            Level::Warn => "[warn]",
            Level::Fail => "[FAIL]",
        };
        let _ = writeln!(out, "{tag} {}: {}", check.name, check.detail);
        if let Some(fix) = &check.fix {
            let _ = writeln!(out, "       fix: {fix}");
        }
    }
    let failed = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warned = checks.iter().filter(|c| c.level == Level::Warn).count();
    if failed == 0 {
        let _ = write!(out, "all required checks passed ({warned} warning(s))");
    } else {
        let _ = write!(
            out,
            "{failed} check(s) failed, {warned} warning(s); live modes will refuse to start"
        );
    }
    out
}

/// Exit code for the report: 0 all required checks pass, 2 only configuration failures,
/// 3 any environment failure (`docs/10-CONFIG.md` §4).
#[must_use]
pub fn exit_code(checks: &[Check]) -> u8 {
    let failures: Vec<&Check> = checks.iter().filter(|c| c.level == Level::Fail).collect();
    if failures.is_empty() {
        0
    } else if failures.iter().all(|c| c.config) {
        2
    } else {
        3
    }
}

/// OS build rule: Windows 10 2004 (19041) or newer.
#[must_use]
pub fn check_os_build(build: Option<(u32, u32, u32)>) -> Check {
    match build {
        Some((major, minor, build)) if build >= MIN_BUILD => {
            let name = if build >= 22000 {
                "Windows 11"
            } else {
                "Windows 10"
            };
            Check::ok("Windows", format!("{name} {major}.{minor} build {build}"))
        }
        Some((major, minor, build)) => Check::fail(
            "Windows",
            format!("{major}.{minor} build {build} is older than build {MIN_BUILD}"),
            "update to Windows 10 version 2004 or newer (Settings > Windows Update)",
        ),
        None => Check::warn(
            "Windows",
            "could not read the Windows version",
            "nothing to do unless other checks fail",
        ),
    }
}

/// DPI rule: the process must be per-monitor v2 aware so all coordinates are physical pixels.
#[must_use]
pub fn check_dpi(enable_result: Result<(), String>, per_monitor_v2: bool) -> Check {
    if per_monitor_v2 {
        return Check::ok("DPI awareness", "per-monitor v2 (physical pixels)");
    }
    let reason = enable_result
        .err()
        .unwrap_or_else(|| "unknown reason".to_owned());
    Check::fail(
        "DPI awareness",
        format!("the process is not per-monitor DPI aware ({reason})"),
        "clicks would miss on scaled displays; run skynet.exe directly, not through a compatibility shim",
    )
}

/// Key rule: names of providers with a key in the environment or Credential Manager
/// (values are never read out).
pub fn check_keys(is_set: impl Fn(&str, &str) -> bool) -> Check {
    let present: Vec<&str> = KEY_ENV_VARS
        .iter()
        .filter(|(provider, var)| is_set(provider, var))
        .map(|(provider, _)| *provider)
        .collect();
    if present.is_empty() {
        Check::warn(
            "Model keys",
            "no API key in the environment or Credential Manager",
            "store one with `skynet keys set <vendor>` (e.g. deepseek), or use a local model \
             (ollama/LM Studio) which needs no key",
        )
    } else {
        Check::ok("Model keys", format!("found: {}", present.join(", ")))
    }
}

fn screen_checks(private: Option<bool>) -> [Check; 2] {
    match private {
        Some(false) => [check_uia(), check_capture()],
        other => {
            let reason = if other.is_some() {
                "skipped in private mode"
            } else {
                "skipped because configuration is unavailable"
            };
            ["UI Automation", "Screen capture"].map(|name| {
                Check::warn(
                    name,
                    reason,
                    "screen diagnostics require a valid configuration with private mode off",
                )
            })
        }
    }
}

fn check_config() -> (Check, Option<Config>) {
    let paths = match Paths::discover() {
        Ok(paths) => paths,
        Err(err) => {
            let mut check = Check::fail(
                "Config",
                format!("cannot find the Skynet folders: {err}"),
                "set SKYNET_HOME to a writable folder",
            );
            check.config = true;
            return (check, None);
        }
    };
    let file = paths.config_file();
    match Config::load(&paths) {
        Ok(config) => {
            let detail = if file.exists() {
                format!("{} is valid", file.display())
            } else {
                format!("no {} yet; using defaults", file.display())
            };
            (Check::ok("Config", detail), Some(config))
        }
        Err(err) => {
            let mut check = Check::fail(
                "Config",
                format!(
                    "{} is invalid:\n         {}",
                    file.display(),
                    indent(&err.to_string())
                ),
                "fix the lines above, or rename the file to start again from the defaults",
            );
            check.config = true;
            (check, None)
        }
    }
}

fn indent(text: &str) -> String {
    text.replace('\n', "\n         ")
}

fn check_hooks() -> Check {
    let guard = Guard::start(PointerTolerance::Normal);
    let status = guard.status().clone();
    drop(guard);
    if status.is_healthy() {
        Check::ok(
            "Keyboard/mouse hooks",
            "installed; the Esc x2 kill switch works",
        )
    } else {
        Check::fail(
            "Keyboard/mouse hooks",
            status.to_string(),
            "security software may block low-level hooks; allow skynet.exe, then run doctor again",
        )
    }
}

fn check_uia() -> Check {
    let uia = match Uia::spawn() {
        Ok(uia) => uia,
        Err(err) => {
            return Check::fail(
                "UI Automation",
                format!("unavailable: {err}"),
                "UI Automation is part of Windows; repair Windows (sfc /scannow) if this persists",
            );
        }
    };
    let started = Instant::now();
    match uia.snapshot(SnapshotTarget::Foreground, &SnapshotOptions::default()) {
        Ok(tree) => Check::ok(
            "UI Automation",
            format!(
                "foreground window read in {:.0} ms ({} elements)",
                started.elapsed().as_secs_f64() * 1000.0,
                tree.nodes.len()
            ),
        ),
        Err(err) => Check::warn(
            "UI Automation",
            format!("client works but the foreground window could not be read: {err}"),
            "normal for some elevated or empty windows; run doctor with a normal app in front",
        ),
    }
}

fn check_capture() -> Check {
    match capture_once(
        CaptureTarget::PrimaryMonitor,
        CaptureOptions::default(),
        Duration::from_secs(5),
    ) {
        Ok(captured) => Check::ok(
            "Screen capture",
            format!(
                "{}x{} frame in {:.1} ms",
                captured.stats.source_width, captured.stats.source_height, captured.stats.total_ms
            ),
        ),
        Err(err) => Check::fail(
            "Screen capture",
            err.to_string(),
            "update the graphics driver; screen capture needs Windows.Graphics.Capture and Direct3D 11",
        ),
    }
}

/// `(major, minor, build)` from `RtlGetVersion` (not subject to manifest version lies).
fn os_build() -> Option<(u32, u32, u32)> {
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: u32::try_from(std::mem::size_of::<OSVERSIONINFOW>()).ok()?,
        ..OSVERSIONINFOW::default()
    };
    // SAFETY: `info` is a valid OSVERSIONINFOW with its size field set.
    let status = unsafe { RtlGetVersion(&raw mut info) };
    status
        .is_ok()
        .then_some((info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber))
}

fn dpi_is_per_monitor_v2() -> bool {
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext,
    };
    // SAFETY: both calls only compare/read DPI awareness handles.
    unsafe {
        AreDpiAwarenessContextsEqual(
            GetThreadDpiAwarenessContext(),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
    }
    .as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_models_warn_only_when_selected() {
        assert!(local_model_checks("openai-compatible:whisper-1", "heuristic").is_empty());
        let checks = local_model_checks(" local:private-stt ", " local:private-decider ");
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|check| check.level == Level::Warn));
        assert_eq!(exit_code(&checks), 0);
        let report = render(&checks);
        assert!(report.contains("cannot transcribe locally"));
        assert!(report.contains("ggml-large-v3-turbo-q5_0.bin"));
        assert!(report.contains("uses the heuristic decider"));
        assert!(!report.contains("private"));
    }

    #[test]
    fn screen_checks_skip_private_or_unreadable_configuration() {
        for private in [None, Some(true)] {
            for check in screen_checks(private) {
                assert_eq!(check.level, Level::Warn);
                assert!(check.detail.starts_with("skipped"));
            }
        }
    }

    #[test]
    fn invalid_model_is_a_config_error() {
        let check = check_model("");
        assert!(check.config);
    }

    #[tokio::test]
    async fn model_probe_is_bounded_and_does_not_echo_output() {
        for (script, level) in [
            ("sensitive response", Level::Ok),
            ("!error auth", Level::Fail),
            ("!delay 10000\nOK", Level::Fail),
        ] {
            let adapter =
                skynet_models::FakeAdapter::from_script("fake:test", script, Default::default(), 1);
            let check = probe(&adapter, Duration::from_millis(250)).await;
            assert_eq!(check.level, level);
            assert!(!render(&[check]).contains("sensitive"));
        }
    }

    #[test]
    fn os_build_threshold() {
        assert_eq!(check_os_build(Some((10, 0, 19045))).level, Level::Ok);
        assert_eq!(check_os_build(Some((10, 0, 19041))).level, Level::Ok);
        assert!(
            check_os_build(Some((10, 0, 22631)))
                .detail
                .starts_with("Windows 11")
        );
        let old = check_os_build(Some((10, 0, 18363)));
        assert_eq!(old.level, Level::Fail);
        assert!(old.fix.unwrap().contains("2004"));
        assert_eq!(check_os_build(None).level, Level::Warn);
    }

    #[test]
    fn dpi_check_explains_failure() {
        assert_eq!(check_dpi(Ok(()), true).level, Level::Ok);
        let failed = check_dpi(Err("access denied".to_owned()), false);
        assert_eq!(failed.level, Level::Fail);
        assert!(failed.detail.contains("access denied"));
    }

    #[test]
    fn keys_are_listed_by_provider_name_only() {
        let none = check_keys(|_, _| false);
        assert_eq!(none.level, Level::Warn);
        let stored = check_keys(|provider, _| provider == "deepseek");
        assert_eq!(stored.detail, "found: deepseek");
        let some = check_keys(|_, var| {
            var == "ANTHROPIC_API_KEY" || var == "GEMINI_API_KEY" || var == "DASHSCOPE_API_KEY"
        });
        assert_eq!(some.level, Level::Ok);
        assert_eq!(some.detail, "found: anthropic, gemini, qwen");
    }

    #[test]
    fn microphone_check_never_fails_text_use() {
        assert_eq!(
            check_microphone(Ok(vec!["Mic".to_owned()])).level,
            Level::Ok
        );
        assert_eq!(check_microphone(Ok(Vec::new())).level, Level::Warn);
        assert_eq!(
            check_microphone(Err("denied".to_owned())).level,
            Level::Warn
        );
    }

    #[test]
    fn exit_code_distinguishes_config_and_environment() {
        let ok = Check::ok("A", "fine");
        let warn = Check::warn("B", "meh", "do x");
        let mut config = Check::fail("Config", "bad", "fix it");
        config.config = true;
        let env = Check::fail("Hooks", "blocked", "allow it");
        assert_eq!(exit_code(&[ok.clone(), warn.clone()]), 0);
        assert_eq!(exit_code(&[ok.clone(), config.clone()]), 2);
        assert_eq!(exit_code(&[config, env, ok]), 3);
    }

    #[test]
    fn render_shows_tags_fixes_and_summary() {
        let text = render(&[
            Check::ok("Windows", "Windows 10 10.0 build 19045"),
            Check::fail("Screen capture", "no device", "update the driver"),
        ]);
        assert_eq!(
            text,
            "[ ok ] Windows: Windows 10 10.0 build 19045\n\
             [FAIL] Screen capture: no device\n       fix: update the driver\n\
             1 check(s) failed, 0 warning(s); live modes will refuse to start"
        );
    }
}
