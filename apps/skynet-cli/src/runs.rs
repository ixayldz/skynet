//! `runs/<session>.jsonl` with the six latency clocks (`docs/11-TESTING-EVAL.md` §4).
//!
//! One JSON object is written per action that the model produced. The timestamps are Unix
//! epoch milliseconds; `skynet replay` turns consecutive clocks into per-stage latencies.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use skynet_brain::{RunEvent, RunRecorder};
use skynet_core::ir::ActionOutcome;
use skynet_core::mode::Mode;

/// One action of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// Run file stem.
    pub session: String,
    /// The user's task.
    pub task: String,
    /// Provider string of the planner model.
    pub provider: String,
    /// Execution mode.
    pub mode: Mode,
    /// Planner turn.
    pub turn: u32,
    /// 1-based line number in the streamed reply.
    pub line: u32,
    /// Raw action line.
    pub action: String,
    /// `observed_at`: the observation the model saw was built.
    pub observed_at: Option<u64>,
    /// `sent_at`: the request was sent.
    pub sent_at: Option<u64>,
    /// `first_token_at`: the first stream event arrived.
    pub first_token_at: Option<u64>,
    /// `parsed_at`: the action line was complete.
    pub parsed_at: Option<u64>,
    /// `dispatched_at`: the action was passed to the executor.
    pub dispatched_at: Option<u64>,
    /// `settled_at`: the settle detector finished.
    pub settled_at: Option<u64>,
    /// Executor result (`ok`, `simulated`, `stale`, `refused`, `error`).
    pub outcome: Option<String>,
    /// Voice tasks: the push-to-talk key was released (end of speech).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_end_at: Option<u64>,
    /// Voice tasks: the final transcript arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_transcript_at: Option<u64>,
}

/// Token usage of one planner turn (a separate run-log line, `kind = "usage"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUsage {
    /// Always `usage`.
    pub kind: String,
    /// Run file stem.
    pub session: String,
    /// Planner turn.
    pub turn: u32,
    /// Input tokens.
    pub input: u32,
    /// Output tokens.
    pub output: u32,
    /// Input tokens served from the provider's prompt cache.
    pub cached_input: u32,
}

/// Voice clocks of a spoken task (Unix epoch milliseconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VoiceClocks {
    /// The observation prefetched while the user spoke was ready.
    pub observation_ready_at: Option<u64>,
    /// The push-to-talk key was released.
    pub speech_end_at: Option<u64>,
    /// The final transcript arrived.
    pub final_transcript_at: Option<u64>,
}

/// Writes [`RunEvent`]s as JSONL. Errors are collected and returned by [`RunWriter::finish`].
pub struct RunWriter {
    updates: Option<std::sync::mpsc::Sender<String>>,
    inner: Mutex<Inner>,
}

struct Inner {
    file: BufWriter<File>,
    session: String,
    task: String,
    provider: String,
    mode: Mode,
    observed_at: Option<u64>,
    sent_at: Option<u64>,
    first_token_at: Option<u64>,
    pending: Vec<RunRecord>,
    voice: VoiceClocks,
    error: Option<String>,
}

impl RunWriter {
    /// Creates the file for `session`.
    ///
    /// # Errors
    /// Returns an I/O error when the runs directory is missing or the file cannot be written.
    pub fn new(path: &Path, session: impl Into<String>) -> std::io::Result<Self> {
        let file = BufWriter::new(File::create(path)?);
        Ok(Self {
            updates: None,
            inner: Mutex::new(Inner {
                file,
                session: session.into(),
                task: String::new(),
                provider: String::new(),
                mode: Mode::DryRun,
                observed_at: None,
                sent_at: None,
                first_token_at: None,
                pending: Vec::new(),
                voice: VoiceClocks::default(),
                error: None,
            }),
        })
    }

    pub fn with_progress(mut self, updates: Option<std::sync::mpsc::Sender<String>>) -> Self {
        self.updates = updates;
        self
    }

    /// Adds the voice clocks of a spoken task to every record.
    #[must_use]
    pub fn with_voice(self, voice: VoiceClocks) -> Self {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .voice = voice;
        self
    }

    /// Flushes buffered records and returns the first write error, if any.
    ///
    /// # Errors
    /// Returns the first error from writing or flushing the file.
    pub fn finish(&self) -> std::io::Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.flush_all();
        inner.file.flush()?;
        if let Some(error) = inner.error.take() {
            return Err(std::io::Error::other(error));
        }
        Ok(())
    }
}

impl RunRecorder for RunWriter {
    fn record(&self, event: RunEvent) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // Reborrow so separate fields can be borrowed at the same time.
        let inner = &mut *guard;
        match event {
            RunEvent::RunStarted {
                task,
                mode,
                provider,
            } => {
                inner.flush_all();
                inner.task = task;
                inner.mode = mode;
                inner.provider = provider;
                inner.observed_at = None;
                inner.sent_at = None;
                inner.first_token_at = None;
            }
            RunEvent::Observation { .. } => inner.observed_at = Some(now_ms()),
            RunEvent::ObservationPrefetched { .. } => {
                inner.observed_at = inner.voice.observation_ready_at.or_else(|| Some(now_ms()));
            }
            RunEvent::RequestSent { turn } => {
                inner.sent_at = Some(now_ms());
                inner.first_token_at = None;
                let _ = turn;
            }
            RunEvent::FirstToken { .. } => {
                if inner.first_token_at.is_none() {
                    inner.first_token_at = Some(now_ms());
                }
            }
            RunEvent::LineParsed { turn, line, text } => {
                inner.pending.push(RunRecord {
                    session: inner.session.clone(),
                    task: inner.task.clone(),
                    provider: inner.provider.clone(),
                    mode: inner.mode,
                    turn,
                    line,
                    // Typed text may be personal; key-like strings never reach the file.
                    action: skynet_core::redact::redact(&text),
                    observed_at: inner.observed_at,
                    sent_at: inner.sent_at,
                    first_token_at: inner.first_token_at,
                    parsed_at: Some(now_ms()),
                    dispatched_at: None,
                    settled_at: None,
                    outcome: None,
                    speech_end_at: inner.voice.speech_end_at,
                    final_transcript_at: inner.voice.final_transcript_at,
                });
            }
            RunEvent::Dispatched { turn, line } => {
                if let Some(record) = inner.find_mut(turn, line) {
                    record.dispatched_at = Some(now_ms());
                }
            }
            RunEvent::ActionFinished {
                turn,
                line,
                outcome,
            } => {
                let expects_settle = expects_settle(inner.mode, &outcome);
                if let Some(record) = inner.find_mut(turn, line) {
                    record.outcome = Some(outcome_text(&outcome).to_owned());
                    if let Some(updates) = &self.updates {
                        let _ = updates.send(format!(
                            "{turn}.{line}  {} · {}",
                            record.action,
                            outcome_text(&outcome)
                        ));
                    }
                }
                if !expects_settle {
                    inner.flush_record(turn, line);
                }
            }
            RunEvent::Settled {
                turn,
                line,
                settled: _,
            } => {
                if let Some(record) = inner.find_mut(turn, line) {
                    record.settled_at = Some(now_ms());
                }
                inner.flush_record(turn, line);
            }
            RunEvent::Finished { outcome } => {
                use skynet_brain::TaskOutcome;
                inner.flush_all();
                let result = match outcome {
                    TaskOutcome::Done { .. } if inner.mode == Mode::DryRun => "simulated",
                    TaskOutcome::Done { verified: true, .. } => "verified",
                    TaskOutcome::Done {
                        verified: false, ..
                    } => "unverified",
                    TaskOutcome::Failed { .. } => "failed",
                    TaskOutcome::Stopped => "stopped",
                    TaskOutcome::NeedsUser { .. } => "needs_user",
                };
                inner.write_line(&serde_json::json!({
                    "kind": "finish", "session": inner.session, "result": result
                }));
            }
            RunEvent::Usage {
                turn,
                input,
                output,
                cached_input,
            } => {
                let usage = TurnUsage {
                    kind: "usage".to_owned(),
                    session: inner.session.clone(),
                    turn,
                    input,
                    output,
                    cached_input,
                };
                inner.write_line(&usage);
            }
        }
    }
}

impl Inner {
    fn find_mut(&mut self, turn: u32, line: u32) -> Option<&mut RunRecord> {
        self.pending
            .iter_mut()
            .find(|record| record.turn == turn && record.line == line)
    }

    fn flush_record(&mut self, turn: u32, line: u32) {
        if let Some(index) = self
            .pending
            .iter()
            .position(|record| record.turn == turn && record.line == line)
        {
            let record = self.pending.remove(index);
            self.write(&record);
        }
    }

    fn flush_all(&mut self) {
        for record in std::mem::take(&mut self.pending) {
            self.write(&record);
        }
    }

    fn write(&mut self, record: &RunRecord) {
        self.write_line(record);
    }

    fn write_line(&mut self, record: &impl Serialize) {
        let json = match serde_json::to_string(record) {
            Ok(json) => json,
            Err(error) => {
                self.error.get_or_insert(error.to_string());
                return;
            }
        };
        if let Err(error) = writeln!(self.file, "{json}") {
            self.error.get_or_insert(error.to_string());
        }
    }
}

fn expects_settle(mode: Mode, outcome: &ActionOutcome) -> bool {
    matches!(mode, Mode::Background | Mode::Drive) && *outcome == ActionOutcome::Ok
}

fn outcome_text(outcome: &ActionOutcome) -> &'static str {
    match outcome {
        ActionOutcome::Ok => "ok",
        ActionOutcome::Stale => "stale",
        ActionOutcome::Refused(_) => "refused",
        ActionOutcome::Error(_) => "error",
        ActionOutcome::Simulated => "simulated",
    }
}

/// Unix epoch milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// A run file stem such as `2026-12-15T15-30-12-1234` (UTC, process id appended).
#[must_use]
pub fn new_session_name() -> String {
    let stamp = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "run".to_owned());
    session_from(&stamp, std::process::id())
}

fn session_from(stamp: &str, pid: u32) -> String {
    let compact: String = stamp
        .chars()
        .take(19)
        .map(|c| if c == ':' { '-' } else { c })
        .collect();
    format!("{compact}-{pid}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ObsId;

    fn temp_writer() -> (tempfile::TempDir, std::path::PathBuf, RunWriter) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("run.jsonl");
        let writer = RunWriter::new(&path, "session-1").expect("writer");
        (dir, path, writer)
    }

    fn read_records(path: &Path) -> Vec<RunRecord> {
        std::fs::read_to_string(path)
            .expect("read run file")
            .lines()
            .filter(|line| !line.contains("\"kind\":\"finish\""))
            .map(|line| serde_json::from_str(line).expect("record json"))
            .collect()
    }

    #[test]
    fn dry_run_action_is_written_with_the_six_clocks() {
        let (_dir, path, writer) = temp_writer();
        writer.record(RunEvent::RunStarted {
            task: "open notepad".to_owned(),
            mode: Mode::DryRun,
            provider: "fake:script.txt".to_owned(),
        });
        writer.record(RunEvent::Observation {
            turn: 1,
            obs: ObsId(1),
        });
        writer.record(RunEvent::RequestSent { turn: 1 });
        writer.record(RunEvent::FirstToken { turn: 1 });
        writer.record(RunEvent::LineParsed {
            turn: 1,
            line: 1,
            text: "invoke e4".to_owned(),
        });
        writer.record(RunEvent::Dispatched { turn: 1, line: 1 });
        writer.record(RunEvent::ActionFinished {
            turn: 1,
            line: 1,
            outcome: ActionOutcome::Simulated,
        });
        writer.record(RunEvent::Finished {
            outcome: skynet_brain::TaskOutcome::Done {
                summary: "private summary".to_owned(),
                verified: true,
            },
        });
        writer.finish().expect("finish");
        let records = read_records(&path);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("private summary"));
        assert!(text.contains("\"result\":\"simulated\""));
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.session, "session-1");
        assert_eq!(record.action, "invoke e4");
        assert_eq!(record.mode, Mode::DryRun);
        assert_eq!(record.outcome.as_deref(), Some("simulated"));
        assert!(record.observed_at.is_some());
        assert!(record.sent_at.is_some());
        assert!(record.first_token_at.is_some());
        assert!(record.parsed_at.is_some());
        assert!(record.dispatched_at.is_some());
        assert_eq!(record.settled_at, None);
    }

    #[test]
    fn live_action_waits_for_settled_before_writing() {
        let (_dir, path, writer) = temp_writer();
        writer.record(RunEvent::RunStarted {
            task: "click".to_owned(),
            mode: Mode::Background,
            provider: "fake:x".to_owned(),
        });
        writer.record(RunEvent::Observation {
            turn: 1,
            obs: ObsId(1),
        });
        writer.record(RunEvent::LineParsed {
            turn: 1,
            line: 1,
            text: "invoke e2".to_owned(),
        });
        writer.record(RunEvent::Dispatched { turn: 1, line: 1 });
        writer.record(RunEvent::ActionFinished {
            turn: 1,
            line: 1,
            outcome: ActionOutcome::Ok,
        });
        assert!(read_records(&path).is_empty(), "wait for settle");
        writer.record(RunEvent::Settled {
            turn: 1,
            line: 1,
            settled: true,
        });
        writer.finish().expect("finish");
        let records = read_records(&path);
        assert_eq!(records.len(), 1);
        assert!(records[0].settled_at.is_some());
    }

    #[test]
    fn session_names_are_file_safe() {
        assert_eq!(
            session_from("2026-12-15T15:30:12.123456Z", 42),
            "2026-12-15T15-30-12-42"
        );
        assert_eq!(session_from("bad", 7), "bad-7");
    }
}
