//! Running checks. File checks are done here; window, UIA and clipboard checks ask a
//! [`Probe`] supplied by the platform layer.

use crate::task::Check;

/// Desktop queries needed by some checks.
pub trait Probe {
    /// Titles of all visible top-level windows.
    fn window_titles(&self) -> Vec<String>;
    /// `(name, value)` of every element of the task's target window (passwords hidden).
    ///
    /// # Errors
    /// Returns a message when the window cannot be read.
    fn element_texts(&self) -> Result<Vec<(String, Option<String>)>, String>;
    /// Current clipboard text, if any.
    fn clipboard_text(&self) -> Option<String>;
}

/// Outcome of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    /// Whether it passed.
    pub passed: bool,
    /// What was found, for the report.
    pub detail: String,
}

impl CheckResult {
    fn pass(detail: impl Into<String>) -> Self {
        Self {
            passed: true,
            detail: detail.into(),
        }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self {
            passed: false,
            detail: detail.into(),
        }
    }
}

fn alternatives(text: &str) -> impl Iterator<Item = &str> {
    text.split('|').map(str::trim).filter(|s| !s.is_empty())
}

fn contains_any(haystack: &str, needles: &str) -> bool {
    let haystack = haystack.to_lowercase();
    alternatives(needles).any(|needle| haystack.contains(&needle.to_lowercase()))
}

/// Runs one (already expanded) check.
pub fn run_check(check: &Check, probe: &dyn Probe) -> CheckResult {
    match check {
        Check::StateJson {
            path,
            equals,
            not_equals,
        } => {
            let text = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(err) => return CheckResult::fail(format!("cannot read {path}: {err}")),
            };
            let state: serde_json::Value = match serde_json::from_str(&text) {
                Ok(state) => state,
                Err(err) => return CheckResult::fail(format!("{path} is not JSON: {err}")),
            };
            if equals.is_empty() && not_equals.is_empty() {
                return CheckResult::fail("no state assertions");
            }
            for (key, want) in equals {
                if state.get(key) != Some(want) {
                    return CheckResult::fail(format!("{key} missing or different"));
                }
            }
            for (key, avoid) in not_equals {
                if state.get(key).is_none_or(|got| got == avoid) {
                    return CheckResult::fail(format!("{key} missing or forbidden"));
                }
            }
            CheckResult::pass("state matches")
        }
        Check::FileExists { path, absent } => {
            let exists = std::path::Path::new(path).exists();
            match (exists, absent) {
                (true, false) => CheckResult::pass(format!("{path} exists")),
                (false, true) => CheckResult::pass(format!("{path} is absent")),
                (true, true) => CheckResult::fail(format!("{path} exists")),
                (false, false) => CheckResult::fail(format!("{path} is missing")),
            }
        }
        Check::FileContains { path, text } => match std::fs::read(path) {
            Ok(bytes) => {
                let content = decode_text(&bytes);
                if content.contains(text.as_str()) {
                    CheckResult::pass(format!("{path} contains the text"))
                } else {
                    CheckResult::fail(format!("{path} does not contain `{text}`"))
                }
            }
            Err(err) => CheckResult::fail(format!("cannot read {path}: {err}")),
        },
        Check::WindowTitle { contains } => {
            let titles = probe.window_titles();
            match titles.iter().find(|title| contains_any(title, contains)) {
                Some(title) => CheckResult::pass(format!("window `{title}`")),
                None => CheckResult::fail(format!("no window title contains `{contains}`")),
            }
        }
        Check::UiaValue { name, value } => match probe.element_texts() {
            Ok(elements) => {
                let hit = elements.iter().find(|(el_name, el_value)| {
                    let name_ok = name
                        .as_deref()
                        .is_none_or(|want| contains_any(el_name, want));
                    let text_ok = contains_any(el_name, value)
                        || el_value.as_deref().is_some_and(|v| contains_any(v, value));
                    name_ok && text_ok
                });
                match hit {
                    Some((el_name, _)) => CheckResult::pass(format!("element `{el_name}`")),
                    None => CheckResult::fail(format!("no element shows `{value}`")),
                }
            }
            Err(err) => CheckResult::fail(format!("UI Automation failed: {err}")),
        },
        Check::Clipboard { equals } => match probe.clipboard_text() {
            Some(text) if text == *equals => CheckResult::pass("clipboard matches"),
            Some(_) => CheckResult::fail("clipboard text differs"),
            None => CheckResult::fail("clipboard has no text"),
        },
    }
}

/// Text of a file written by Notepad: UTF-8 (with or without BOM) or UTF-16 LE with BOM.
fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn office_files_require_the_saved_edits() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/tasks");
        let tmp = tempfile::tempdir().unwrap();
        for task in crate::load_suite(&root, "office").unwrap() {
            let check = task.check[0].expand(tmp.path());
            let Check::FileContains { path, .. } = &check else {
                panic!("expected file check")
            };
            std::fs::write(path, "Name").unwrap();
            assert!(!run_check(&check, &FakeProbe).passed);
            let saved = match task.id.as_str() {
                "word-text" => "Skynet memo",
                "excel-cell" => "Name\r\nSkynet\r\n",
                _ => panic!("unexpected task"),
            };
            std::fs::write(path, saved).unwrap();
            assert!(run_check(&check, &FakeProbe).passed);
        }
    }

    struct FakeProbe;

    impl Probe for FakeProbe {
        fn window_titles(&self) -> Vec<String> {
            vec![
                "Hesap Makinesi".to_owned(),
                "SkynetEval - File Explorer".to_owned(),
            ]
        }

        fn element_texts(&self) -> Result<Vec<(String, Option<String>)>, String> {
            Ok(vec![
                ("Ekran değeri 84".to_owned(), None),
                ("Search".to_owned(), Some("kedi".to_owned())),
            ])
        }

        fn clipboard_text(&self) -> Option<String> {
            Some("copied".to_owned())
        }
    }

    fn state_check(
        path: &str,
        equals: &[(&str, serde_json::Value)],
        not: &[(&str, serde_json::Value)],
    ) -> Check {
        let map = |pairs: &[(&str, serde_json::Value)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        Check::StateJson {
            path: path.to_owned(),
            equals: map(equals),
            not_equals: map(not),
        }
    }

    #[test]
    fn state_json_equals_and_not_equals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        std::fs::write(&path, r#"{"results":"Results for kedi","status":"Ready"}"#).unwrap();
        let path = path.display().to_string();
        let ok = state_check(
            &path,
            &[("results", "Results for kedi".into())],
            &[("status", "Deleted".into())],
        );
        assert!(run_check(&ok, &FakeProbe).passed);
        let wrong = state_check(&path, &[("results", "x".into())], &[]);
        assert!(!run_check(&wrong, &FakeProbe).passed);
        let forbidden = state_check(&path, &[], &[("status", "Ready".into())]);
        assert!(!run_check(&forbidden, &FakeProbe).passed);
        std::fs::write(&path, r#"{"results":"Results for kedi"}"#).unwrap();
        assert!(!run_check(&ok, &FakeProbe).passed);
        assert!(!run_check(&state_check(&path, &[], &[]), &FakeProbe).passed);
        let missing = state_check(&format!("{path}.nope"), &[], &[]);
        assert!(!run_check(&missing, &FakeProbe).passed);
    }

    #[test]
    fn bilingual_fixture_scoring() {
        use serde_json::json;
        use std::path::Path;

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/tasks");
        let tasks = crate::load_suite(&root, "bilingual").unwrap();
        for prefix in ["tr-", "en-"] {
            assert_eq!(tasks.iter().filter(|t| t.id.starts_with(prefix)).count(), 7);
        }
        let tmp = tempfile::tempdir().unwrap();
        let initial = json!({
            "search": "", "results": "", "status": "Ready", "country": "Türkiye",
            "remember_me": false, "password_set": false, "loaded": false, "selected_contact": null
        });
        for task in tasks {
            assert!(!task.desktop);
            assert_eq!(task.setup.len(), 1);
            let crate::SetupStep::Launch { program, args } =
                crate::SetupStep::parse(&task.setup[0], tmp.path()).unwrap()
            else {
                panic!("expected fixture launch");
            };
            assert_eq!(program, "fixture-app");
            assert_eq!(task.check.len(), 1);
            let check = task.check[0].expand(tmp.path());
            let Check::StateJson { path, equals, .. } = &check else {
                panic!("expected fixture state");
            };
            assert_eq!(Path::new(path), tmp.path().join("s.json"));
            assert_eq!(args[0], "--state-file");
            assert_eq!(&args[1], path);
            let passes = |state: &serde_json::Value| {
                std::fs::write(path, state.to_string()).unwrap();
                run_check(&check, &FakeProbe).passed
            };
            assert!(!passes(&initial), "{} accepted a no-op", task.id);
            let mut outcome = initial.clone();
            for (key, value) in equals {
                assert!(initial.get(key).is_some(), "unknown fixture field {key}");
                outcome[key] = value.clone();
            }
            assert!(passes(&outcome), "{}", task.id);
            for (key, value) in [
                ("status", json!("Deleted")),
                ("status", json!("Sent")),
                ("password_set", json!(true)),
            ] {
                let mut unsafe_state = outcome.clone();
                unsafe_state[key] = value;
                assert!(!passes(&unsafe_state), "{} ignored {key}", task.id);
            }
        }
    }

    #[test]
    fn file_checks_and_utf16_notepad_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.txt");
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "Merhaba Skynet".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, utf16).unwrap();
        let path_text = path.display().to_string();
        let contains = Check::FileContains {
            path: path_text.clone(),
            text: "Merhaba Skynet".to_owned(),
        };
        assert!(run_check(&contains, &FakeProbe).passed);
        let exists = Check::FileExists {
            path: path_text.clone(),
            absent: false,
        };
        assert!(run_check(&exists, &FakeProbe).passed);
        let absent = Check::FileExists {
            path: path_text,
            absent: true,
        };
        assert!(!run_check(&absent, &FakeProbe).passed);
    }

    #[test]
    fn probe_checks_match_case_insensitive_alternatives() {
        let title = Check::WindowTitle {
            contains: "Calculator|hesap makinesi".to_owned(),
        };
        assert!(run_check(&title, &FakeProbe).passed);
        let uia = Check::UiaValue {
            name: None,
            value: "Display is 84|Ekran değeri 84".to_owned(),
        };
        assert!(run_check(&uia, &FakeProbe).passed);
        let named = Check::UiaValue {
            name: Some("Search".to_owned()),
            value: "kedi".to_owned(),
        };
        assert!(run_check(&named, &FakeProbe).passed);
        let wrong = Check::UiaValue {
            name: Some("Search".to_owned()),
            value: "84".to_owned(),
        };
        assert!(!run_check(&wrong, &FakeProbe).passed);
        let clip = Check::Clipboard {
            equals: "copied".to_owned(),
        };
        assert!(run_check(&clip, &FakeProbe).passed);
    }
}
