use super::{Desktop, IO, Result};
use serde::{Deserialize, Serialize};
use skynet_core::{Mode, redact::redact};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
};

#[test]
fn only_matching_terminal_metadata_supplies_a_verdict() {
    let temp = tempfile::tempdir().unwrap();
    let paths = super::Paths::with_home(temp.path());
    paths.ensure_dirs().unwrap();
    let file = paths.run_file("test");
    let desktop = Desktop {
        paths,
        store: skynet_core::secrets::MemoryStore::new(),
        catalog: super::Catalog::builtin(),
        live: Default::default(),
    };
    let action = r#"{"session":"test","task":"","provider":"","mode":"drive","turn":1,"line":1,"action":"done","run_result":"verified"}"#;
    for (end, expected) in [
        ("", None),
        (
            r#"{"kind":"finish","session":"other","result":"verified"}"#,
            None,
        ),
        (
            r#"{"kind":"finish","session":"test","result":"private"}"#,
            None,
        ),
        (
            r#"{"kind":"finish","session":"test","result":"unverified"}"#,
            Some("unverified"),
        ),
    ] {
        fs::write(&file, format!("{action}\n{end}")).unwrap();
        let rows = desktop.get_run("test").unwrap();
        assert_eq!(rows[0].run_result.as_deref(), expected);
    }
}

#[derive(Serialize)]
pub struct Run {
    pub id: String,
    pub task: String,
    pub provider: String,
    pub mode: Mode,
}

#[derive(Serialize, Deserialize)]
pub struct Row {
    /// Terminal record on the last returned row, absent in legacy logs.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub run_result: Option<String>,
    pub session: String,
    pub task: String,
    pub provider: String,
    pub mode: Mode,
    pub turn: u32,
    pub line: u32,
    pub action: String,
    pub outcome: Option<String>,
    pub observed_at: Option<u64>,
    pub sent_at: Option<u64>,
    pub first_token_at: Option<u64>,
    pub parsed_at: Option<u64>,
    pub dispatched_at: Option<u64>,
    pub settled_at: Option<u64>,
}

impl<S> Desktop<S> {
    pub fn list_history(&self) -> Result<Vec<Run>> {
        let entries = match fs::read_dir(self.paths.runs_dir()) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(_) => return Err(IO),
        };
        let mut runs = vec![];
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".jsonl")) else {
                continue;
            };
            let mut result = None;
            if let Ok(mut rows) = self.rows(id, &mut result) {
                if let Some(r) = rows.next() {
                    runs.push(Run {
                        id: id.into(),
                        task: r.task,
                        provider: r.provider,
                        mode: r.mode,
                    });
                }
            }
        }
        runs.sort_by(|a, b| b.id.cmp(&a.id));
        Ok(runs)
    }
    pub fn get_run(&self, id: &str) -> Result<Vec<Row>> {
        let mut result = None;
        let mut rows: Vec<_> = self.rows(id, &mut result)?.collect();
        if let Some(last) = rows.last_mut() {
            last.run_result = result;
        }
        Ok(rows)
    }
    fn rows<'a>(
        &self,
        id: &'a str,
        result: &'a mut Option<String>,
    ) -> Result<impl Iterator<Item = Row> + 'a> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(IO);
        }
        let path = self.paths.run_file(id);
        if !path.symlink_metadata().map_err(|_| IO)?.is_file() {
            return Err(IO);
        }
        let file = fs::File::open(path).map_err(|_| IO)?;
        // Skip usage rows and incomplete writes. Bound damaged or oversized files.
        Ok(BufReader::new(file.take(16 * 1024 * 1024))
            .lines()
            .map_while(std::result::Result::ok)
            .filter_map(move |line| {
                #[derive(Deserialize)]
                struct Finish {
                    kind: String,
                    session: String,
                    result: String,
                }
                let Ok(mut r) = serde_json::from_str::<Row>(&line) else {
                    let end: Finish = serde_json::from_str(&line).ok()?;
                    if end.kind == "finish" && end.session == id {
                        *result = match end.result.as_str() {
                            "verified" | "unverified" | "simulated" | "failed" | "stopped"
                            | "needs_user" => Some(end.result),
                            _ => None,
                        };
                    }
                    return None;
                };
                if r.session != id {
                    return None;
                }
                r.task = redact(&r.task);
                *result = None;
                r.action = redact(&r.action);
                r.provider = redact(&r.provider);
                r.outcome = r.outcome.map(|s| redact(&s));
                Some(r)
            }))
    }
}
