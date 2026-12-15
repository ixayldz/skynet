//! T0.3 logging setup: file + stderr layers install, a daily-rotated log file is written,
//! and bad levels return a readable error. Kept in its own test binary because
//! `tracing`'s global subscriber can only be installed once per process.

use jarvis_core::logging::init_logging;
use jarvis_core::paths::Paths;

#[test]
fn logging_writes_events_to_a_daily_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let paths = Paths::with_home(temp.path());

    let err = init_logging(&paths, "loud").expect_err("bad level must fail");
    assert!(
        err.to_string().contains("invalid log level `loud`"),
        "{err}"
    );

    let guard = init_logging(&paths, "debug").expect("logging initialises");
    tracing::info!(task = "t1", "hello logging test");
    tracing::debug!("debug detail");
    drop(guard);

    let mut files: Vec<_> = std::fs::read_dir(paths.logs_dir())
        .expect("logs dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("jarvis.log"))
        })
        .collect();
    files.sort();
    assert_eq!(files.len(), 1, "expected one log file, got {files:?}");

    let text = std::fs::read_to_string(&files[0]).expect("read log file");
    assert!(text.contains("hello logging test"), "log text was: {text}");
    assert!(text.contains("debug detail"), "log text was: {text}");
    assert!(
        text.contains("task=\"t1\"") || text.contains("task=t1"),
        "structured field missing: {text}"
    );

    let second = init_logging(&paths, "info").expect_err("second subscriber must fail");
    assert!(
        second.to_string().contains("failed to initialise logging"),
        "{second}"
    );
}
