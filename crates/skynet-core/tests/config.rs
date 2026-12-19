//! Config acceptance tests (T0.3): defaults with no file, env overrides, TOML loading,
//! and readable validation errors listing every problem.

use std::collections::BTreeMap;
use std::path::Path;

use skynet_core::Mode;
use skynet_core::config::{
    Config, ConfigError, ImagePolicy, Language, OverrideValue, PointerTolerance,
};

fn make_env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn load_toml(toml: &str, env: &BTreeMap<String, String>) -> Result<Config, ConfigError> {
    Config::from_toml(toml, env)
}

fn invalid_errors(result: Result<Config, ConfigError>) -> Vec<String> {
    match result {
        Err(ConfigError::Invalid { errors }) => errors,
        other => panic!("expected ConfigError::Invalid, got {other:?}"),
    }
}

fn assert_has_error(errors: &[String], needle: &str) {
    assert!(
        errors.iter().any(|error| error.contains(needle)),
        "no error containing {needle:?} in {errors:#?}"
    );
}

#[test]
fn defaults_load_with_no_file() {
    let empty_env = BTreeMap::new();
    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("does-not-exist").join("skynet.toml");

    let config = Config::load_with_env(&missing, &empty_env).expect("defaults");
    assert_eq!(config, Config::default());

    assert_eq!(config.language, Language::Auto);
    assert_eq!(config.mode, Mode::Background);
    assert_eq!(config.models.planner, "anthropic:claude-sonnet-5-5");
    assert_eq!(config.models.decider, "heuristic");
    assert_eq!(
        config.models.stt,
        "openai-compatible:whisper-1@https://api.openai.com/v1"
    );
    assert_eq!(config.models.tts, "windows");
    assert_eq!(config.models.fallback_planner, "");
    assert!(config.models.overrides.is_empty());
    assert!(!config.perception.private_mode);
    assert_eq!(config.perception.max_elements, 400);
    assert_eq!(config.perception.max_depth, 12);
    assert_eq!(config.perception.image_policy, ImagePolicy::Auto);
    assert_eq!(config.perception.image_max_edge, 1280);
    assert_eq!(config.perception.jpeg_quality, 75);
    assert_eq!(config.brain.max_turns, 15);
    assert_eq!(config.brain.max_actions, 120);
    assert_eq!(config.brain.turn_timeout_s, 120);
    assert_eq!(config.brain.task_timeout_s, 600);
    assert!(config.brain.speculative_start);
    assert_eq!(config.settle.min_ms, 30);
    assert_eq!(config.settle.quiet_ms, 120);
    assert_eq!(config.settle.max_ms, 3000);
    assert!(config.safety.confirmations);
    assert_eq!(config.safety.confirm_timeout_s, 10);
    assert!((config.safety.risk_threshold - 0.7).abs() < f64::EPSILON);
    assert_eq!(config.safety.pointer_tolerance, PointerTolerance::Normal);
    assert!(!config.safety.allow_drive_mode);
    assert_eq!(config.hotkeys.push_to_talk, "ctrl+space");
    assert_eq!(config.hotkeys.kill, "esc esc");
    assert_eq!(config.audio.input_device, "default");
    assert!(config.audio.tts_enabled);
    assert!(!config.mcp.http_enabled);
    assert_eq!(config.mcp.http_addr, "127.0.0.1:8766");
    assert_eq!(config.logging.level, "info");
}

#[test]
fn toml_file_loads_and_overrides_defaults() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("skynet.toml");
    std::fs::write(
        &path,
        r#"
language = "tr"
mode = "guide"

[models]
planner = "openai:gpt-5"
decider = "local:decider-q4"
fallback_planner = "openrouter:anthropic/claude-haiku-5-5"

[models.overrides."ollama:*"]
tool_mode = "line_grammar"
vision = true
image_max_edge = 1568

[perception]
private_mode = true
private_app = "OUTLOOK.EXE"
max_elements = 200
image_policy = "always"
jpeg_quality = 80

[brain]
max_turns = 20
speculative_start = false

[settle]
min_ms = 20
quiet_ms = 80
max_ms = 2000

[safety]
risk_threshold = 0.9
pointer_tolerance = "assistive"
allow_drive_mode = true

[hotkeys]
push_to_talk = "alt+space"

[audio]
input_device = "Microphone Array"
tts_enabled = false

[mcp]
http_enabled = true
http_addr = "0.0.0.0:9000"

[logging]
level = "debug"
"#,
    )
    .expect("write config");

    let config = Config::load_with_env(&path, &BTreeMap::new()).expect("valid config");
    assert_eq!(config.language, Language::Tr);
    assert_eq!(config.mode, Mode::Guide);
    assert_eq!(config.models.planner, "openai:gpt-5");
    assert_eq!(config.models.decider, "local:decider-q4");
    assert_eq!(
        config.models.stt,
        "openai-compatible:whisper-1@https://api.openai.com/v1"
    );
    assert_eq!(config.models.tts, "windows");
    assert_eq!(
        config.models.fallback_planner,
        "openrouter:anthropic/claude-haiku-5-5"
    );
    let ollama = config
        .models
        .overrides
        .get("ollama:*")
        .expect("ollama override");
    assert_eq!(
        ollama.get("tool_mode"),
        Some(&OverrideValue::String("line_grammar".to_owned()))
    );
    assert_eq!(ollama.get("vision"), Some(&OverrideValue::Bool(true)));
    assert_eq!(
        ollama.get("image_max_edge"),
        Some(&OverrideValue::Int(1568))
    );
    assert!(config.perception.private_mode);
    assert_eq!(config.perception.private_app, "OUTLOOK.EXE");
    assert_eq!(config.perception.max_elements, 200);
    assert_eq!(config.perception.image_policy, ImagePolicy::Always);
    assert_eq!(config.perception.jpeg_quality, 80);
    assert_eq!(
        config.perception.max_depth, 12,
        "untouched key keeps its default"
    );
    assert_eq!(config.brain.max_turns, 20);
    assert!(!config.brain.speculative_start);
    assert_eq!(config.settle.min_ms, 20);
    assert_eq!(config.settle.quiet_ms, 80);
    assert_eq!(config.settle.max_ms, 2000);
    assert!((config.safety.risk_threshold - 0.9).abs() < 1e-12);
    assert_eq!(config.safety.pointer_tolerance, PointerTolerance::Assistive);
    assert!(config.safety.allow_drive_mode);
    assert_eq!(config.hotkeys.push_to_talk, "alt+space");
    assert_eq!(config.audio.input_device, "Microphone Array");
    assert!(!config.audio.tts_enabled);
    assert!(config.mcp.http_enabled);
    assert_eq!(config.mcp.http_addr, "0.0.0.0:9000");
    assert_eq!(config.logging.level, "debug");
}

#[test]
fn legacy_overrides_are_a_per_key_fallback() {
    let env = make_env(&[
        ("JARVIS_LANGUAGE", "tr"),
        ("SKYNET_LANGUAGE", "en"),
        ("JARVIS_PERCEPTION_MAX_ELEMENTS", "123"),
    ]);
    let config = load_toml("", &env).unwrap();
    assert_eq!(config.language, Language::En);
    assert_eq!(config.perception.max_elements, 123);
}

#[test]
fn env_override_works() {
    let env = make_env(&[
        ("SKYNET_LANGUAGE", "en"),
        ("SKYNET_MODE", "dry-run"),
        ("SKYNET_MODELS_PLANNER", "openai:gpt-5"),
        ("SKYNET_MODELS_TTS", "openai:tts-1"),
        ("SKYNET_PERCEPTION_PRIVATE_MODE", "true"),
        ("SKYNET_PERCEPTION_MAX_ELEMENTS", "50"),
        ("SKYNET_PERCEPTION_IMAGE_POLICY", "never"),
        ("SKYNET_BRAIN_MAX_TURNS", "5"),
        ("SKYNET_SETTLE_QUIET_MS", "80"),
        ("SKYNET_SAFETY_RISK_THRESHOLD", "0.5"),
        ("SKYNET_SAFETY_POINTER_TOLERANCE", "assistive"),
        ("SKYNET_HOTKEYS_PUSH_TO_TALK", "ctrl+alt+space"),
        ("SKYNET_AUDIO_TTS_ENABLED", "false"),
        ("SKYNET_MCP_HTTP_ADDR", "127.0.0.1:9999"),
        ("SKYNET_LOGGING_LEVEL", "warn"),
        ("SKYNET_HOME", r"D:\elsewhere"),
        ("OTHER_PLANNER", "ignored:value"),
    ]);

    // File sets max_elements = 200; the env var must win.
    let config = load_toml("[perception]\nmax_elements = 200\nmax_depth = 10\n", &env)
        .expect("valid config with env overrides");

    assert_eq!(config.language, Language::En);
    assert_eq!(config.mode, Mode::DryRun);
    assert_eq!(config.models.planner, "openai:gpt-5");
    assert_eq!(config.models.tts, "openai:tts-1");
    assert_eq!(
        config.models.stt,
        "openai-compatible:whisper-1@https://api.openai.com/v1"
    );
    assert!(config.perception.private_mode);
    assert_eq!(config.perception.max_elements, 50);
    assert_eq!(config.perception.max_depth, 10);
    assert_eq!(config.perception.image_policy, ImagePolicy::Never);
    assert_eq!(config.brain.max_turns, 5);
    assert_eq!(config.settle.quiet_ms, 80);
    assert!((config.safety.risk_threshold - 0.5).abs() < 1e-12);
    assert_eq!(config.safety.pointer_tolerance, PointerTolerance::Assistive);
    assert_eq!(config.hotkeys.push_to_talk, "ctrl+alt+space");
    assert!(!config.audio.tts_enabled);
    assert_eq!(config.mcp.http_addr, "127.0.0.1:9999");
    assert_eq!(config.logging.level, "warn");
}

#[test]
fn env_only_overrides_load_with_no_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("skynet.toml");
    let env = make_env(&[
        ("SKYNET_LANGUAGE", "tr"),
        ("SKYNET_PERCEPTION_MAX_ELEMENTS", "123"),
    ]);
    let config = Config::load_with_env(&path, &env).expect("env only");
    assert_eq!(config.language, Language::Tr);
    assert_eq!(config.perception.max_elements, 123);
    assert_eq!(config.mode, Mode::Background);
}

#[test]
fn invalid_value_gives_readable_error() {
    let env = make_env(&[("SKYNET_PERCEPTION_MAX_ELEMENTS", "abc")]);
    let result = load_toml("", &env);
    assert_eq!(
        result,
        Err(ConfigError::Invalid {
            errors: vec![
                "perception.max_elements (env SKYNET_PERCEPTION_MAX_ELEMENTS): expected an integer, got `abc`"
                    .to_owned()
            ],
        })
    );
    let message = result.unwrap_err().to_string();
    assert!(message.starts_with("invalid configuration:\n"), "{message}");
    assert!(
        message.contains(
            "  - perception.max_elements (env SKYNET_PERCEPTION_MAX_ELEMENTS): expected an integer, got `abc`"
        ),
        "{message}"
    );
}

#[test]
fn all_errors_are_listed_together() {
    let env = make_env(&[
        ("SKYNET_SAFETY_RISK_THRESHOLD", "1.5"),
        ("SKYNET_LOGGING_LEVEL", "loud"),
        ("SKYNET_HOTKEYS_KILL", "ctrl+q"),
        ("SKYNET_MCP_HTTP_ADDR", "not-an-address"),
        ("SKYNET_MODELS_PLANNER", ""),
        ("SKYNET_SETTLE_QUIET_MS", "80"),
    ]);
    let toml = r#"
language = "fr"
unknown_top = 1

[perception]
bogus = true
max_elements = "many"
jpeg_quality = 101

[settle]
max_ms = 40

[models]
decider = "smart"
tts = "espeak"

[models.overrides."bad:*"]
tool_mode = ["not", "scalar"]
"#;
    let errors = invalid_errors(load_toml(toml, &env));

    assert_has_error(&errors, "language: expected one of auto, tr, en (got `fr`)");
    assert_has_error(&errors, "unknown config key `unknown_top`");
    assert_has_error(&errors, "unknown config key `perception.bogus`");
    assert_has_error(
        &errors,
        "perception.max_elements: expected an integer, got `many`",
    );
    assert_has_error(
        &errors,
        "perception.jpeg_quality: must be between 1 and 100, got 101",
    );
    assert_has_error(
        &errors,
        "models.decider: expected `heuristic`, `local:<model>` or a provider string",
    );
    assert_has_error(
        &errors,
        "models.tts: expected `windows` or a provider string",
    );
    assert_has_error(
        &errors,
        "models.overrides.bad:*.tool_mode: expected a string, number or boolean, got a list",
    );
    assert_has_error(
        &errors,
        "safety.risk_threshold (env SKYNET_SAFETY_RISK_THRESHOLD): must be between 0 and 1, got 1.5",
    );
    assert_has_error(
        &errors,
        "logging.level (env SKYNET_LOGGING_LEVEL): expected one of trace, debug, info, warn, error, off (got `loud`)",
    );
    assert_has_error(
        &errors,
        "hotkeys.kill (env SKYNET_HOTKEYS_KILL): is fixed to `esc esc`",
    );
    assert_has_error(
        &errors,
        "mcp.http_addr (env SKYNET_MCP_HTTP_ADDR): expected an address like `127.0.0.1:8766`",
    );
    assert_has_error(
        &errors,
        "models.planner (env SKYNET_MODELS_PLANNER): must not be empty",
    );
    assert_has_error(&errors, "settle.max_ms: must be at least `quiet_ms` (80)");
    // The settle ordering error must not mask later sections' errors.
    assert!(
        errors.len() >= 12,
        "expected every problem listed, got {errors:#?}"
    );
}

#[test]
fn invalid_toml_is_a_readable_parse_error() {
    let result = load_toml("language = [unclosed\n", &BTreeMap::new());
    match result {
        Err(ConfigError::Parse { path, message }) => {
            assert_eq!(path, "<config>");
            assert!(!message.is_empty());
            assert!(
                !message.contains('\n'),
                "message should be one line: {message:?}"
            );
        }
        other => panic!("expected parse error, got {other:?}"),
    }
    let err = load_toml("language = [unclosed\n", &BTreeMap::new()).unwrap_err();
    let text = err.to_string();
    assert!(
        text.starts_with("cannot parse config file `<config>`:"),
        "{text}"
    );

    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("skynet.toml");
    std::fs::write(&path, "not = valid = toml").expect("write");
    let err = Config::load_with_env(&path, &BTreeMap::new()).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("cannot parse config file"), "{text}");
    assert!(text.contains("skynet.toml"), "{text}");
}

#[test]
fn section_with_wrong_type_is_reported() {
    let errors = invalid_errors(load_toml(
        "perception = 3\n[models]\nplanner = 5\n",
        &BTreeMap::new(),
    ));
    assert_has_error(&errors, "perception: expected a table, got `3`");
    assert_has_error(&errors, "models.planner: expected a string, got `5`");
}

#[test]
fn rounding_and_boolean_env_parsing() {
    let env = make_env(&[
        ("SKYNET_PERCEPTION_PRIVATE_MODE", "yes"),
        ("SKYNET_BRAIN_SPECULATIVE_START", "FALSE"),
        ("SKYNET_MODELS_FALLBACK_PLANNER", ""),
    ]);
    let errors = invalid_errors(load_toml("", &env));
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_has_error(
        &errors,
        "perception.private_mode (env SKYNET_PERCEPTION_PRIVATE_MODE): expected `true` or `false`, got `yes`",
    );

    let env = make_env(&[
        ("SKYNET_BRAIN_SPECULATIVE_START", "FALSE"),
        ("SKYNET_MODELS_FALLBACK_PLANNER", "   "),
    ]);
    let config = load_toml("", &env).expect("valid");
    assert!(!config.brain.speculative_start);
    assert_eq!(config.models.fallback_planner, "");
}

#[test]
fn default_config_round_trips_through_serde() {
    let config = Config {
        language: Language::En,
        safety: skynet_core::config::SafetyConfig {
            pointer_tolerance: PointerTolerance::Assistive,
            ..Default::default()
        },
        ..Config::default()
    };
    let json = serde_json::to_string(&config).expect("serialize");
    let back: Config = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, config);
}

#[test]
fn paths_and_config_use_the_same_home_override() {
    use skynet_core::paths::Paths;
    use std::ffi::OsString;

    let paths = Paths::from_env(Some(OsString::from(r"D:\skynet-config-test"))).expect("paths");
    assert_eq!(
        paths.config_file(),
        Path::new(r"D:\skynet-config-test").join("skynet.toml")
    );
}

#[test]
fn mcp_servers_load_and_validate() {
    let config = load_toml(
        r#"
[mcp.servers.files]
command = "D:\\tools\\mcp-files.exe"
args = ["--root", "C:\\Users\\me\\Documents"]
allow = ["read_file", "list_directory"]

[mcp.servers.git]
command = "cmd"
args = ["/c", "npx", "-y", "some-git-server"]
"#,
        &make_env(&[]),
    )
    .expect("valid");
    let files = &config.mcp.servers["files"];
    assert_eq!(files.args, ["--root", "C:\\Users\\me\\Documents"]);
    assert_eq!(files.allow, ["read_file", "list_directory"]);
    assert!(config.mcp.servers["git"].allow.is_empty());

    let errors = invalid_errors(load_toml(
        r#"
[mcp.servers."bad name"]
command = "x"
[mcp.servers.nocmd]
args = ["a"]
[mcp.servers.badlist]
command = "x"
allow = "read_file"
extra = 1
"#,
        &make_env(&[]),
    ));
    assert_has_error(&errors, "mcp.servers.bad name");
    assert_has_error(&errors, "mcp.servers.nocmd.command");
    assert_has_error(&errors, "mcp.servers.badlist.allow");
    assert_has_error(&errors, "mcp.servers.badlist.extra");
}
