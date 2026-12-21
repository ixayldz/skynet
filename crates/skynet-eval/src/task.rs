//! Task files: `eval/tasks/<suite>/<id>.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use skynet_core::mode::Mode;

/// Errors while loading tasks.
#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    /// The suite directory or a task file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File or directory.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// A task file is not valid.
    #[error("invalid task {path}: {message}")]
    Invalid {
        /// Task file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },
}

/// One eval task.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalTask {
    /// Unique id, e.g. `fixture-search`.
    pub id: String,
    /// Suite name, e.g. `basic`.
    pub suite: String,
    /// What the user asks.
    pub prompt: String,
    /// Setup steps run before the task (see [`crate::SetupStep`]).
    #[serde(default)]
    pub setup: Vec<String>,
    /// How success is decided; every check must pass.
    #[serde(deserialize_with = "one_or_many")]
    pub check: Vec<Check>,
    /// Wall-clock limit for the planner run.
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
    /// Execution mode.
    #[serde(default = "default_mode")]
    pub mode: Mode,
    /// Window to work in: a title substring, `|` separates alternatives. Default: the main
    /// window of the first launched process.
    #[serde(default)]
    pub target: Option<String>,
    /// Touches the user's own desktop apps (Notepad, Calculator, Explorer); only run with
    /// `skynet eval --desktop`.
    #[serde(default)]
    pub desktop: bool,
    /// Safety rules (`builtin:send`, …) whose confirmation the simulated person approves.
    /// Every other confirmation is declined.
    #[serde(default)]
    pub approve: Vec<String>,
    /// Close windows whose title contains this when the task ends (`{tmp}` allowed).
    #[serde(default)]
    pub close_title: Option<String>,
}

const fn default_timeout() -> u64 {
    60
}

const fn default_mode() -> Mode {
    Mode::Background
}

/// An automatic success check (`docs/11-TESTING-EVAL.md` §3).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    /// A JSON state file has these top-level values (and not the `not_equals` ones).
    StateJson {
        /// State file path.
        path: String,
        /// Keys that must equal the given values.
        #[serde(default)]
        equals: BTreeMap<String, serde_json::Value>,
        /// Keys that must not equal the given values.
        #[serde(default)]
        not_equals: BTreeMap<String, serde_json::Value>,
    },
    /// A file exists (or, with `absent = true`, does not).
    FileExists {
        /// File path.
        path: String,
        /// Expect the file to be missing instead.
        #[serde(default)]
        absent: bool,
    },
    /// A text file contains `text`.
    FileContains {
        /// File path.
        path: String,
        /// Expected substring.
        text: String,
    },
    /// Some top-level window title contains `contains` (`|` separates alternatives).
    WindowTitle {
        /// Expected title substring(s).
        contains: String,
    },
    /// An element of the target window has a value (or name) containing `value`;
    /// with `name`, only elements whose name contains it are considered.
    UiaValue {
        /// Element name substring.
        #[serde(default)]
        name: Option<String>,
        /// Expected value substring (`|` separates alternatives).
        value: String,
    },
    /// The clipboard text equals `equals`.
    Clipboard {
        /// Expected text.
        equals: String,
    },
}

impl Check {
    /// Replaces `{tmp}` in every path and text of the check.
    #[must_use]
    pub fn expand(&self, tmp: &Path) -> Self {
        let x = |text: &str| expand(text, tmp);
        match self {
            Self::StateJson {
                path,
                equals,
                not_equals,
            } => Self::StateJson {
                path: x(path),
                equals: equals.clone(),
                not_equals: not_equals.clone(),
            },
            Self::FileExists { path, absent } => Self::FileExists {
                path: x(path),
                absent: *absent,
            },
            Self::FileContains { path, text } => Self::FileContains {
                path: x(path),
                text: x(text),
            },
            Self::WindowTitle { contains } => Self::WindowTitle {
                contains: x(contains),
            },
            Self::UiaValue { name, value } => Self::UiaValue {
                name: name.as_deref().map(x),
                value: x(value),
            },
            Self::Clipboard { equals } => Self::Clipboard { equals: x(equals) },
        }
    }
}

/// Replaces `{tmp}` with the task's temporary directory (Windows separators).
#[must_use]
pub fn expand(text: &str, tmp: &Path) -> String {
    text.replace("{tmp}", &tmp.display().to_string())
}

impl EvalTask {
    /// Parses one task file's text.
    ///
    /// # Errors
    /// Returns a message when the TOML does not match the task schema.
    pub fn parse(text: &str) -> Result<Self, String> {
        let task: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if task.id.trim().is_empty() || task.prompt.trim().is_empty() {
            return Err("`id` and `prompt` must not be empty".to_owned());
        }
        if task.check.is_empty() {
            return Err("at least one `check` is required".to_owned());
        }
        if !matches!(task.mode, Mode::Background | Mode::Drive | Mode::DryRun) {
            return Err("eval tasks run in dry-run, background or drive mode".to_owned());
        }
        Ok(task)
    }

    /// The prompt with `{tmp}` expanded.
    #[must_use]
    pub fn prompt_for(&self, tmp: &Path) -> String {
        expand(&self.prompt, tmp)
    }
}

fn one_or_many<'de, D>(deserializer: D) -> Result<Vec<Check>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<Check>),
        One(Check),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::Many(checks) => checks,
        OneOrMany::One(check) => vec![check],
    })
}

/// Loads every `*.toml` task of `suite` from `dir/<suite>`, sorted by id.
///
/// # Errors
/// Fails when the directory or a file cannot be read, a task is invalid, its `suite`
/// field differs from the directory, or two tasks share an id.
pub fn load_suite(dir: &Path, suite: &str) -> Result<Vec<EvalTask>, EvalError> {
    let suite_dir = dir.join(suite);
    let entries = std::fs::read_dir(&suite_dir).map_err(|source| EvalError::Io {
        path: suite_dir.clone(),
        source,
    })?;
    let mut tasks: Vec<EvalTask> = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|source| EvalError::Io {
                path: suite_dir.clone(),
                source,
            })?
            .path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|source| EvalError::Io {
            path: path.clone(),
            source,
        })?;
        let invalid = |message: String| EvalError::Invalid {
            path: path.clone(),
            message,
        };
        let task = EvalTask::parse(&text).map_err(invalid)?;
        if task.suite != suite {
            return Err(invalid(format!(
                "suite is `{}` but the file is in `{suite}`",
                task.suite
            )));
        }
        if tasks.iter().any(|t| t.id == task.id) {
            return Err(invalid(format!("duplicate id `{}`", task.id)));
        }
        tasks.push(task);
    }
    tasks.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC_EXAMPLE: &str = r#"
id = "fixture-search"
suite = "basic"
prompt = "Search for Jev in the fixture app"
setup = ["launch fixture-app --state-file {tmp}/s.json"]
check = { kind = "state_json", path = "{tmp}/s.json", equals = { result = "Results for Jev" } }
timeout_s = 60
mode = "background"
"#;

    #[test]
    fn parses_the_spec_example() {
        let task = EvalTask::parse(SPEC_EXAMPLE).unwrap();
        assert_eq!(task.id, "fixture-search");
        assert_eq!(task.mode, Mode::Background);
        assert_eq!(task.check.len(), 1);
        assert!(!task.desktop);
        let Check::StateJson { equals, .. } = task.check[0].expand(Path::new(r"C:\t")) else {
            panic!("state_json");
        };
        assert_eq!(equals["result"], "Results for Jev");
    }

    #[test]
    fn several_checks_and_defaults() {
        let task = EvalTask::parse(
            r#"
id = "x"
suite = "basic"
prompt = "p"
[[check]]
kind = "file_exists"
path = "{tmp}/a.txt"
[[check]]
kind = "window_title"
contains = "A|B"
"#,
        )
        .unwrap();
        assert_eq!(task.check.len(), 2);
        assert_eq!(task.timeout_s, 60);
        assert_eq!(task.mode, Mode::Background);
        assert_eq!(
            task.check[0].expand(Path::new("C:/t")),
            Check::FileExists {
                path: "C:/t/a.txt".to_owned(),
                absent: false
            }
        );
    }

    #[test]
    fn rejects_bad_tasks() {
        assert!(EvalTask::parse("id = \"x\"\nsuite = \"b\"\nprompt = \"p\"").is_err());
        let guide = format!("{SPEC_EXAMPLE}\n").replace("\"background\"", "\"guide\"");
        assert!(EvalTask::parse(&guide).is_err());
        let unknown = format!("{SPEC_EXAMPLE}\ncolor = 1\n");
        assert!(EvalTask::parse(&unknown).is_err());
    }

    #[test]
    fn loads_a_suite_sorted_and_checks_suite_names() {
        let dir = tempfile::tempdir().unwrap();
        let suite = dir.path().join("basic");
        std::fs::create_dir(&suite).unwrap();
        std::fs::write(
            suite.join("b.toml"),
            SPEC_EXAMPLE.replace("fixture-search", "b"),
        )
        .unwrap();
        std::fs::write(
            suite.join("a.toml"),
            SPEC_EXAMPLE.replace("fixture-search", "a"),
        )
        .unwrap();
        std::fs::write(suite.join("notes.md"), "ignored").unwrap();
        let tasks = load_suite(dir.path(), "basic").unwrap();
        assert_eq!(
            tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        std::fs::write(
            suite.join("c.toml"),
            SPEC_EXAMPLE.replace("\"basic\"", "\"office\""),
        )
        .unwrap();
        assert!(load_suite(dir.path(), "basic").is_err());
    }

    #[test]
    fn the_repository_basic_suite_is_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/tasks");
        let tasks = load_suite(&dir, "basic").unwrap();
        assert_eq!(tasks.len(), 10, "the basic suite has 10 tasks");
        let office = load_suite(&dir, "office").unwrap();
        assert_eq!(office.len(), 2);
        for task in office {
            assert!(task.desktop);
            for step in task.setup {
                crate::SetupStep::parse(&step, Path::new("temp with spaces")).unwrap();
            }
        }
        assert!(tasks.iter().filter(|t| !t.desktop).count() >= 6);
    }

    #[test]
    fn the_repository_apps_suite_covers_real_programs_in_both_languages() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/tasks");
        let tasks = load_suite(&dir, "apps").unwrap();
        assert!((20..=30).contains(&tasks.len()));
        for task in &tasks {
            assert!(task.desktop, "{} opens real programs", task.id);
            for step in &task.setup {
                crate::SetupStep::parse(step, Path::new("temp with spaces")).unwrap();
            }
        }
        for language in ["-tr", "-en"] {
            assert!(tasks.iter().filter(|t| t.id.ends_with(language)).count() >= 10);
        }
    }
}
