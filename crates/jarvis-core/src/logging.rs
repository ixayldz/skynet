//! Tracing setup: stderr + daily-rotated file layer (`docs/10-CONFIG.md` §1, §2 `[logging]`).

use std::io;

use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, fmt, registry};

use crate::error::CoreError;
use crate::paths::Paths;

/// Keeps the non-blocking log writer alive; drop it at shutdown to flush pending lines.
#[derive(Debug)]
pub struct LoggingGuard {
    _file_guard: WorkerGuard,
}

/// Parses a log level string: `trace`, `debug`, `info`, `warn`, `error` or `off` (case-insensitive).
///
/// # Errors
/// Returns a readable error for an unknown level name.
pub fn parse_level(level: &str) -> Result<LevelFilter, CoreError> {
    match level.trim().to_ascii_lowercase().as_str() {
        "trace" => Ok(LevelFilter::TRACE),
        "debug" => Ok(LevelFilter::DEBUG),
        "info" => Ok(LevelFilter::INFO),
        "warn" | "warning" => Ok(LevelFilter::WARN),
        "error" => Ok(LevelFilter::ERROR),
        "off" => Ok(LevelFilter::OFF),
        other => Err(CoreError::Other(format!(
            "invalid log level `{other}` (expected trace, debug, info, warn, error or off)"
        ))),
    }
}

/// Installs the global `tracing` subscriber with a stderr layer and a file layer.
///
/// Log files are written under `paths.logs_dir()` as `jarvis.log.YYYY-MM-DD`, rotated daily
/// with at most 7 files kept. The returned guard must stay alive for the life of the process.
///
/// # Errors
/// Returns an error if the log level is invalid, the log directory cannot be created, or a
/// global subscriber is already installed.
pub fn init_logging(paths: &Paths, level: &str) -> Result<LoggingGuard, CoreError> {
    let filter = parse_level(level)?;
    let logs_dir = paths.logs_dir();
    std::fs::create_dir_all(&logs_dir)?;

    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("jarvis.log")
        .max_log_files(7)
        .build(&logs_dir)
        .map_err(|err| {
            CoreError::Other(format!(
                "cannot open log file in `{}`: {err}",
                logs_dir.display()
            ))
        })?;
    let (non_blocking, file_guard) = tracing_appender::non_blocking(appender);

    let stderr_layer = fmt::layer()
        .with_writer(io::stderr)
        .with_ansi(true)
        .with_filter(filter);
    let file_layer = fmt::layer()
        .with_writer(non_blocking)
        .with_ansi(false)
        .with_filter(filter);

    registry()
        .with(stderr_layer)
        .with(file_layer)
        .try_init()
        .map_err(|err| CoreError::Other(format!("failed to initialise logging: {err}")))?;

    Ok(LoggingGuard {
        _file_guard: file_guard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels() {
        assert_eq!(parse_level("info").unwrap(), LevelFilter::INFO);
        assert_eq!(parse_level(" DEBUG ").unwrap(), LevelFilter::DEBUG);
        assert_eq!(parse_level("warning").unwrap(), LevelFilter::WARN);
        assert_eq!(parse_level("off").unwrap(), LevelFilter::OFF);
        let err = parse_level("loud").unwrap_err().to_string();
        assert!(err.contains("invalid log level `loud`"), "{err}");
    }
}
