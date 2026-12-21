//! CLI tests that never request model credentials or access the interactive desktop.
use std::process::Command;

#[test]
fn validates_bundled_suites_without_a_profile_or_setup() {
    let home = tempfile::tempdir().unwrap();
    for (suite, count) in [
        ("bilingual", 14),
        ("basic", 10),
        ("office", 2),
        ("apps", 26),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_skynet"))
            .env("SKYNET_HOME", home.path())
            .args(["eval", "--suite", suite, "--validate"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("Validated {count} tasks")));
    }
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[test]
fn model_free_unknown_request_stops_without_fallback() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("skynet.toml"),
        "[models]\nplanner = 'missing:planner'\ndecider = 'missing:judge'\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_skynet"))
        .env("SKYNET_HOME", home.path())
        .args([
            "run",
            "--no-model",
            "--no-wait",
            "This request has no local routine",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no matching local command"), "{err}");
}

#[test]
fn invalid_evaluation_cannot_pass_with_an_empty_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let suite = dir.path().join("bad");
    std::fs::create_dir(&suite).unwrap();
    std::fs::write(
        suite.join("bad.toml"),
        r#"
id = "bad"
suite = "bad"
prompt = "read"
check = { kind = "window_title", contains = "Search|" }
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_skynet"))
        .args(["eval", "--suite", "bad", "--validate", "--dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("assertion"));
}
