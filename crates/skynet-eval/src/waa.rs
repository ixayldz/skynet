//! Offline `WindowsAgentArena` scoring. Only evaluator scores count as evidence.
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs, io,
    path::Path,
};

#[derive(Debug, Serialize)]
pub struct Comparison {
    models: BTreeMap<String, Scores>,
}

#[derive(Debug, Serialize)]
struct Scores {
    tasks: BTreeMap<String, Option<f64>>,
    mean: Option<f64>,
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && !s.ends_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Read only the selected task instruction from a WAA examples domain directory.
/// Setup commands and evaluator metadata are intentionally ignored.
///
/// # Errors
/// Fails on unsafe IDs, mismatched IDs, empty or unsafe terminal text, or unreadable JSON.
pub fn instruction(domain: &Path, id: &str) -> io::Result<String> {
    #[derive(serde::Deserialize)]
    struct Task {
        id: String,
        instruction: String,
    }
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(io::Error::other("invalid WAA task ID"));
    }
    let task: Task = serde_json::from_slice(&fs::read(domain.join(format!("{id}.json")))?)?;
    if task.id != id
        || task.instruction.trim().is_empty()
        || task.instruction.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(io::Error::other("invalid WAA instruction or mismatched ID"));
    }
    Ok(task.instruction)
}

#[cfg(test)]
#[test]
fn selects_only_the_instruction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a-1.json");
    fs::write(
        &path,
        r#"{"id":"a-1","instruction":"Open File","config":[{"type":"launch"}],"evaluator":{}}"#,
    )
    .unwrap();
    assert_eq!(instruction(dir.path(), "a-1").unwrap(), "Open File");
    for id in ["../a-1", "a-1.json", ""] {
        assert!(instruction(dir.path(), id).is_err());
    }
    for raw in [
        r#"{"id":"x","instruction":"File"}"#,
        r#"{"id":"a-1","instruction":" "}"#,
        r#"{"id":"a-1","instruction":"\u001b[2J"}"#,
    ] {
        fs::write(&path, raw).unwrap();
        assert!(instruction(dir.path(), "a-1").is_err());
    }
}

/// Read a WAA domain manifest and the matching result folders.
/// Missing scores are retained and suppress the model's overall score.
///
/// # Errors
/// Fails on invalid names, duplicate tasks, invalid scores or unreadable files.
pub fn compare(root: &Path) -> io::Result<Comparison> {
    let manifest: BTreeMap<String, Vec<String>> =
        serde_json::from_slice(&fs::read(root.join("test_all.json"))?)?;
    let mut tasks = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (domain, ids) in manifest {
        for id in ids {
            let key = format!("{domain}/{id}");
            if !valid(&domain) || !valid(&id) || !seen.insert(key.to_ascii_lowercase()) {
                return Err(io::Error::other("unsafe or duplicate WAA task"));
            }
            tasks.insert(key);
        }
    }
    if tasks.is_empty() {
        return Err(io::Error::other("empty WAA manifest"));
    }
    let mut models = BTreeMap::new();
    for entry in fs::read_dir(root.join("results"))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !valid(&name) {
            return Err(io::Error::other("invalid WAA model folder name"));
        }
        let mut scores = BTreeMap::new();
        let mut sum = 0.;
        let mut count = 0_u32;
        for key in &tasks {
            let path = entry.path().join(key).join("result.txt");
            let score = match fs::read_to_string(&path) {
                Ok(raw) => {
                    let n = raw
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| (0.0..=1.0).contains(n))
                        .ok_or_else(|| {
                            io::Error::other(format!("invalid score for {name}/{key}"))
                        })?;
                    sum += n;
                    count += 1;
                    Some(n)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            scores.insert(key.clone(), score);
        }
        let mean = (count as usize == scores.len()).then(|| sum / f64::from(count));
        models.insert(
            name,
            Scores {
                tasks: scores,
                mean,
            },
        );
    }
    if models.is_empty() {
        return Err(io::Error::other("no WAA model folders"));
    }
    Ok(Comparison { models })
}

impl Comparison {
    #[must_use]
    pub fn markdown(&self) -> String {
        let mut out = String::from(
            "# WindowsAgentArena evaluator scores\n\n| Model | Scored | Mean score |\n|---|---:|---:|\n",
        );
        for (name, scores) in &self.models {
            let n = scores.tasks.values().flatten().count();
            let mean = scores
                .mean
                .map_or_else(|| "incomplete".to_owned(), |m| format!("{:.2}%", 100. * m));
            let _ = writeln!(out, "| `{name}` | {n}/{} | {mean} |", scores.tasks.len());
        }
        let complete = self.models.values().filter(|s| s.mean.is_some()).count();
        let _ = writeln!(
            out,
            "\n{complete} complete model runs (target ≥ 3).\n\n| Model | Task | Score |\n|---|---|---:|"
        );
        for (name, scores) in &self.models {
            for (key, score) in &scores.tasks {
                let value = score.map_or_else(|| "missing".to_owned(), |s| s.to_string());
                let _ = writeln!(out, "| `{name}` | `{key}` | {value} |");
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_three_models_preserving_partial_credit_and_missing_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("test_all.json"), r#"{"office":["a","b"]}"#).unwrap();
        for model in ["x", "y", "z"] {
            for task in ["a", "b"] {
                let path = root.join("results").join(model).join("office").join(task);
                fs::create_dir_all(&path).unwrap();
                fs::write(
                    path.join("result.txt"),
                    if task == "a" { "1\n" } else { "0.5" },
                )
                .unwrap();
            }
        }
        let report = compare(root).unwrap();
        assert!(report.markdown().contains("3 complete"));
        assert_eq!(report.models["x"].mean, Some(0.75));
        let path = root.join("results/y/office/b/result.txt");
        fs::remove_file(&path).unwrap();
        assert!(compare(root).unwrap().models["y"].mean.is_none());
        for bad in ["NaN", "-1", "1.1", ""] {
            fs::write(&path, bad).unwrap();
            assert!(compare(root).is_err());
        }
        fs::remove_file(path).unwrap();
        for bad in [r#"{"../":["x"]}"#, r#"{"office":["x","X"]}"#, "{}"] {
            fs::write(root.join("test_all.json"), bad).unwrap();
            assert!(compare(root).is_err());
        }
    }
}
