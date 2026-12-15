//! Filesystem locations (`docs/10-CONFIG.md` §1).
//!
//! Defaults come from the `directories` crate (`ProjectDirs::from("", "", "Jarvis")`);
//! the `JARVIS_HOME` environment variable overrides every path.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use directories::{BaseDirs, ProjectDirs};

use crate::error::CoreError;

/// Resolved Jarvis directories.
///
/// Config and policy live under the roaming config directory (`%APPDATA%\Jarvis`);
/// logs, runs, audit, recipes, caches and models live under the local data directory
/// (`%LOCALAPPDATA%\Jarvis`). With `JARVIS_HOME` set, both point at that directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl Paths {
    /// Discovers paths from `JARVIS_HOME` or the OS known folders.
    ///
    /// # Errors
    /// Returns an error if neither `JARVIS_HOME` nor the OS directories can be determined.
    pub fn discover() -> Result<Self, CoreError> {
        let env_home = std::env::var_os("JARVIS_HOME").filter(|value| !value.is_empty());
        Self::from_env(env_home)
    }

    /// Like [`Paths::discover`], with the `JARVIS_HOME` value passed explicitly.
    ///
    /// # Errors
    /// Returns an error if `jarvis_home` is `None` and the OS directories cannot be determined.
    pub fn from_env(jarvis_home: Option<OsString>) -> Result<Self, CoreError> {
        if let Some(home) = jarvis_home.filter(|value| !value.is_empty()) {
            return Ok(Self::with_home(PathBuf::from(home)));
        }
        let dirs = ProjectDirs::from("", "", "Jarvis").ok_or_else(|| {
            CoreError::Other(
                "cannot determine the user's config and local app-data directories".to_owned(),
            )
        })?;
        // `ProjectDirs::config_dir()`/`data_local_dir()` append `config`/`data` on Windows,
        // but `docs/10-CONFIG.md` §1 specifies `%APPDATA%\Jarvis` and `%LOCALAPPDATA%\Jarvis`.
        let base = BaseDirs::new().ok_or_else(|| {
            CoreError::Other(
                "cannot determine the user's config and local app-data directories".to_owned(),
            )
        })?;
        let project = dirs.project_path();
        Ok(Self {
            config_dir: base.config_dir().join(project),
            data_dir: base.data_local_dir().join(project),
        })
    }

    /// Uses `home` for both config and data (the `JARVIS_HOME` override layout).
    #[must_use]
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config_dir: home.clone(),
            data_dir: home,
        }
    }

    /// Directory holding `jarvis.toml` and `policy.toml`.
    #[must_use]
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Directory holding logs, runs, audit, recipes, caps cache and models.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `jarvis.toml`.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("jarvis.toml")
    }

    /// `policy.toml`.
    #[must_use]
    pub fn policy_file(&self) -> PathBuf {
        self.config_dir.join("policy.toml")
    }

    /// `logs/`.
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// `logs/jarvis.log` (the daily-rotated log files use this name as their prefix).
    #[must_use]
    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("jarvis.log")
    }

    /// `runs/`.
    #[must_use]
    pub fn runs_dir(&self) -> PathBuf {
        self.data_dir.join("runs")
    }

    /// `runs/<session>.jsonl`.
    #[must_use]
    pub fn run_file(&self, session: &str) -> PathBuf {
        self.runs_dir().join(format!("{session}.jsonl"))
    }

    /// `audit/`.
    #[must_use]
    pub fn audit_dir(&self) -> PathBuf {
        self.data_dir.join("audit")
    }

    /// `audit/<YYYY-MM-DD>.jsonl`.
    #[must_use]
    pub fn audit_file(&self, date: &str) -> PathBuf {
        self.audit_dir().join(format!("{date}.jsonl"))
    }

    /// `recipes/`.
    #[must_use]
    pub fn recipes_dir(&self) -> PathBuf {
        self.data_dir.join("recipes")
    }

    /// `caps.json`.
    #[must_use]
    pub fn caps_file(&self) -> PathBuf {
        self.data_dir.join("caps.json")
    }

    /// `models/`.
    #[must_use]
    pub fn models_dir(&self) -> PathBuf {
        self.data_dir.join("models")
    }

    /// Creates the config, logs, runs, audit and recipes directories if missing.
    ///
    /// # Errors
    /// Returns the first I/O error encountered while creating directories.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            self.config_dir(),
            self.logs_dir().as_path(),
            self.runs_dir().as_path(),
            self.audit_dir().as_path(),
            self.recipes_dir().as_path(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_override_places_everything_under_one_directory() {
        let paths = Paths::from_env(Some(OsString::from(r"D:\jarvis-home"))).unwrap();
        let home = Path::new(r"D:\jarvis-home");
        assert_eq!(paths.config_dir(), home);
        assert_eq!(paths.data_dir(), home);
        assert_eq!(paths.config_file(), home.join("jarvis.toml"));
        assert_eq!(paths.policy_file(), home.join("policy.toml"));
        assert_eq!(paths.logs_dir(), home.join("logs"));
        assert_eq!(paths.log_file(), home.join("logs").join("jarvis.log"));
        assert_eq!(paths.runs_dir(), home.join("runs"));
        assert_eq!(paths.run_file("s1"), home.join("runs").join("s1.jsonl"));
        assert_eq!(
            paths.audit_file("2026-12-15"),
            home.join("audit").join("2026-12-15.jsonl")
        );
        assert_eq!(paths.recipes_dir(), home.join("recipes"));
        assert_eq!(paths.caps_file(), home.join("caps.json"));
        assert_eq!(paths.models_dir(), home.join("models"));
    }

    #[test]
    fn empty_home_is_ignored() {
        let paths = Paths::from_env(Some(OsString::new()));
        // Falls back to the OS directories, which exist on this machine.
        let paths = paths.expect("os directories");
        assert!(paths.config_dir().ends_with("Jarvis"));
        assert!(paths.data_dir().ends_with("Jarvis"));
    }

    #[test]
    fn ensure_dirs_creates_expected_directories() {
        let temp = tempfile::tempdir().expect("tempdir");
        let paths = Paths::with_home(temp.path().join("home"));
        paths.ensure_dirs().expect("create dirs");
        for dir in [
            paths.config_dir().to_path_buf(),
            paths.logs_dir(),
            paths.runs_dir(),
            paths.audit_dir(),
            paths.recipes_dir(),
        ] {
            assert!(dir.is_dir(), "{} should exist", dir.display());
        }
    }
}
