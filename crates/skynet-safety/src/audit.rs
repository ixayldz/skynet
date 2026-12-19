//! Audit log: one JSON line per gated action (`docs/06-SAFETY.md` §7).
//!
//! Files are `<audit dir>/YYYY-MM-DD.jsonl` (UTC dates) under `%LOCALAPPDATA%\Skynet`, whose
//! default ACL already limits access to the user. Lines are redacted with
//! [`skynet_core::redact::redact`] before they are written.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// One audit record.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditEntry {
    /// UTC timestamp, RFC 3339 with milliseconds.
    pub t: String,
    /// Session id.
    pub session: String,
    /// Task id.
    pub task_id: String,
    /// Who produced the action (`planner:<model>`, `reflex`, ...).
    pub source: String,
    /// The action line (redacted).
    pub line: String,
    /// `allow`, `confirm` or `deny`.
    pub verdict: String,
    /// Reason shown to the user.
    pub reason: String,
    /// Deciding rule.
    pub rule_id: Option<String>,
    /// Risk score, if any.
    pub risk: Option<f32>,
    /// Execution outcome, filled by the executor (`null` at gate time).
    pub outcome: Option<String>,
    /// Gate time in milliseconds.
    pub ms: f64,
}

/// Appends audit entries to daily JSONL files.
#[derive(Debug, Clone)]
pub struct AuditLog {
    dir: PathBuf,
}

impl AuditLog {
    /// Audit log in `dir` (created on first write).
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The directory holding the daily files.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Appends `entry` to today's file.
    ///
    /// # Errors
    /// Returns the I/O error when the file cannot be written.
    pub fn record(&self, entry: &AuditEntry) -> std::io::Result<()> {
        self.record_at(entry, SystemTime::now())
    }

    fn record_at(&self, entry: &AuditEntry, now: SystemTime) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{}.jsonl", utc_date(now)));
        let mut line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
        line.push('\n');
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(line.as_bytes())
    }

    /// Deletes daily files older than `keep_days` days; returns how many were removed.
    ///
    /// # Errors
    /// Returns the I/O error when the directory cannot be listed.
    pub fn prune(&self, keep_days: u64, now: SystemTime) -> std::io::Result<usize> {
        let cutoff = utc_date(now - Duration::from_secs(keep_days * 86_400));
        let mut removed = 0;
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(err),
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(date) = name.strip_suffix(".jsonl") else {
                continue;
            };
            // YYYY-MM-DD strings compare chronologically.
            if date.len() == 10
                && date < cutoff.as_str()
                && std::fs::remove_file(entry.path()).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// `YYYY-MM-DD` of `time` in UTC.
#[must_use]
pub fn utc_date(time: SystemTime) -> String {
    let (y, m, d, ..) = civil(time);
    format!("{y:04}-{m:02}-{d:02}")
}

/// RFC 3339 UTC timestamp with milliseconds, e.g. `2026-12-15T20:30:01.123Z`.
#[must_use]
pub fn utc_timestamp(time: SystemTime) -> String {
    let (y, m, d, hh, mm, ss, ms) = civil(time);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

/// Calendar fields of a UTC time (Howard Hinnant's days-from-civil inverse).
fn civil(time: SystemTime) -> (i64, u32, u32, u64, u64, u64, u32) {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let ms = since.subsec_millis();
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60,
        ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn utc_calendar_conversion() {
        assert_eq!(utc_date(at(0)), "1970-01-01");
        // 2026-12-15T20:30:01Z
        assert_eq!(utc_timestamp(at(1_797_366_601)), "2026-12-15T20:30:01.000Z");
        // Leap day 2024-02-29.
        assert_eq!(utc_date(at(1_709_164_800)), "2024-02-29");
        assert_eq!(utc_date(at(1_709_251_199)), "2024-02-29");
        assert_eq!(utc_date(at(1_709_251_200)), "2024-03-01");
    }

    fn entry() -> AuditEntry {
        AuditEntry {
            t: "2026-12-15T20:30:01.000Z".to_owned(),
            session: "s1".to_owned(),
            task_id: "t1".to_owned(),
            source: "planner:fake:x".to_owned(),
            line: "invoke e3".to_owned(),
            verdict: "confirm".to_owned(),
            reason: "sends a message or publishes".to_owned(),
            rule_id: Some("send".to_owned()),
            risk: None,
            outcome: None,
            ms: 0.1,
        }
    }

    #[test]
    fn records_append_json_lines_to_daily_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit"));
        log.record_at(&entry(), at(1_797_366_601)).unwrap();
        log.record_at(&entry(), at(1_797_366_602)).unwrap();
        let text =
            std::fs::read_to_string(dir.path().join("audit").join("2026-12-15.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let value: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(value["verdict"], "confirm");
        assert_eq!(value["rule_id"], "send");
        assert!(value["outcome"].is_null());
    }

    #[test]
    fn prune_removes_files_older_than_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for name in [
            "2026-11-01.jsonl",
            "2026-11-20.jsonl",
            "2026-12-15.jsonl",
            "notes.txt",
        ] {
            std::fs::write(dir.path().join(name), "{}\n").unwrap();
        }
        let removed = log.prune(30, at(1_797_366_601)).unwrap();
        assert_eq!(removed, 1);
        assert!(!dir.path().join("2026-11-01.jsonl").exists());
        assert!(dir.path().join("2026-11-20.jsonl").exists());
        assert!(dir.path().join("notes.txt").exists());
    }
}
