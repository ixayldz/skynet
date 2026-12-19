use super::{Desktop, IO, Result};
use serde::{Deserialize, Serialize};
use skynet_core::{Mode, redact::redact};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
};

#[derive(Serialize)]
pub struct Run {
    pub id: String,
    pub task: String,
    pub provider: String,
    pub mode: Mode,
}

#[derive(Serialize, Deserialize)]
pub struct Row {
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
            if let Ok(mut rows) = self.rows(id) {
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
        Ok(self.rows(id)?.collect())
    }
    fn rows<'a>(&self, id: &'a str) -> Result<impl Iterator<Item = Row> + 'a> {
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
                let mut r: Row = serde_json::from_str(&line).ok()?;
                if r.session != id {
                    return None;
                }
                r.task = redact(&r.task);
                r.action = redact(&r.action);
                r.provider = redact(&r.provider);
                r.outcome = r.outcome.map(|s| redact(&s));
                Some(r)
            }))
    }
}
