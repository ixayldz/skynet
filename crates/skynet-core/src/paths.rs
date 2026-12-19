//! Filesystem locations (`docs/10-CONFIG.md` §1).
//!
//! Defaults come from the `directories` crate (`ProjectDirs::from("", "", "Skynet")`);
//! the `SKYNET_HOME` environment variable overrides every path.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use directories::{BaseDirs, ProjectDirs};

use crate::error::CoreError;

/// Resolved Skynet directories.
///
/// Config and policy live under the roaming config directory (`%APPDATA%\Skynet`);
/// logs, runs, audit, recipes, caches and models live under the local data directory
/// (`%LOCALAPPDATA%\Skynet`). With `SKYNET_HOME` set, both point at that directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    legacy_config_root: Option<PathBuf>,
}

fn prefer(primary: PathBuf, legacy: PathBuf) -> PathBuf {
    if matches!(primary.try_exists(), Ok(false)) && legacy.exists() {
        legacy
    } else {
        primary
    }
}

impl Paths {
    /// Discovers paths from `SKYNET_HOME` or the OS known folders.
    ///
    /// # Errors
    /// Returns an error if neither `SKYNET_HOME` nor the OS directories can be determined.
    pub fn discover() -> Result<Self, CoreError> {
        let env_home = ["SKYNET_HOME", "JARVIS_HOME"]
            .into_iter()
            .find_map(|key| std::env::var_os(key).filter(|value| !value.is_empty()));
        if let Some(home) = env_home {
            return Ok(Self::with_home(home));
        }
        Ok(Self::from_env(None)?.with_legacy_dirs())
    }

    fn with_legacy_dirs(mut self) -> Self {
        let old_config = self.config_dir.with_file_name("Jarvis");
        let old_data = self.data_dir.with_file_name("Jarvis");
        self.config_dir = prefer(self.config_dir, old_config.clone());
        self.data_dir = prefer(self.data_dir, old_data);
        self.legacy_config_root = Some(old_config);
        self
    }

    /// Like [`Paths::discover`], with the `SKYNET_HOME` value passed explicitly.
    ///
    /// # Errors
    /// Returns an error if `skynet_home` is `None` and the OS directories cannot be determined.
    pub fn from_env(skynet_home: Option<OsString>) -> Result<Self, CoreError> {
        if let Some(home) = skynet_home.filter(|value| !value.is_empty()) {
            return Ok(Self::with_home(PathBuf::from(home)));
        }
        let dirs = ProjectDirs::from("", "", "Skynet").ok_or_else(|| {
            CoreError::Other(
                "cannot determine the user's config and local app-data directories".to_owned(),
            )
        })?;
        // `ProjectDirs::config_dir()`/`data_local_dir()` append `config`/`data` on Windows,
        // but `docs/10-CONFIG.md` §1 specifies `%APPDATA%\Skynet` and `%LOCALAPPDATA%\Skynet`.
        let base = BaseDirs::new().ok_or_else(|| {
            CoreError::Other(
                "cannot determine the user's config and local app-data directories".to_owned(),
            )
        })?;
        let project = dirs.project_path();
        Ok(Self {
            config_dir: base.config_dir().join(project),
            data_dir: base.data_local_dir().join(project),
            legacy_config_root: None,
        })
    }

    /// Uses `home` for both config and data (the `SKYNET_HOME` override layout).
    #[must_use]
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config_dir: home.clone(),
            data_dir: home,
            legacy_config_root: None,
        }
    }

    /// Directory holding `skynet.toml` and `policy.toml`.
    #[must_use]
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Directory holding logs, runs, audit, recipes, caps cache and models.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `skynet.toml`.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        let local = prefer(
            self.config_dir.join("skynet.toml"),
            self.config_dir.join("jarvis.toml"),
        );
        if let Some(old) = &self.legacy_config_root {
            return prefer(local, old.join("jarvis.toml"));
        }
        local
    }

    /// `policy.toml`.
    #[must_use]
    pub fn policy_file(&self) -> PathBuf {
        let local = self.config_dir.join("policy.toml");
        if let Some(old) = &self.legacy_config_root {
            return prefer(local, old.join("policy.toml"));
        }
        local
    }

    /// `logs/`.
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// `logs/skynet.log` (the daily-rotated log files use this name as their prefix).
    #[must_use]
    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("skynet.log")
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
    fn discovered_paths_prefer_current_files_and_keep_legacy_policy_and_data() {
        let root = tempfile::tempdir().unwrap();
        let current = Paths {
            config_dir: root.path().join("roaming/Skynet"),
            data_dir: root.path().join("local/Skynet"),
            legacy_config_root: None,
        };
        let old = root.path().join("roaming/Jarvis");
        let old_data = root.path().join("local/Jarvis");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&old_data).unwrap();
        std::fs::write(old.join("jarvis.toml"), "").unwrap();
        std::fs::write(old.join("policy.toml"), "").unwrap();
        let fallback = current.clone().with_legacy_dirs();
        assert_eq!(fallback.config_file(), old.join("jarvis.toml"));
        assert_eq!(fallback.data_dir(), old_data);
        std::fs::create_dir_all(current.config_dir()).unwrap();
        std::fs::write(current.config_file(), "").unwrap();
        let mixed = current.clone().with_legacy_dirs();
        assert_eq!(mixed.config_file(), current.config_file());
        assert_eq!(mixed.policy_file(), old.join("policy.toml"));
        assert_eq!(mixed.data_dir(), old_data);
        current.ensure_dirs().unwrap();
        std::fs::write(current.policy_file(), "").unwrap();
        let both = current.clone().with_legacy_dirs();
        assert_eq!(both.policy_file(), current.policy_file());
        assert_eq!(both.data_dir(), current.data_dir());
    }

    #[test]
    fn explicit_home_recognizes_the_previous_filename_only_as_fallback() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::with_home(root.path());
        let previous = root.path().join("jarvis.toml");
        let current = root.path().join("skynet.toml");
        std::fs::write(&previous, "").unwrap();
        assert_eq!(paths.config_file(), previous);
        std::fs::write(&current, "").unwrap();
        assert_eq!(paths.config_file(), current);
    }

    #[test]
    fn home_override_places_everything_under_one_directory() {
        let paths = Paths::from_env(Some(OsString::from(r"D:\skynet-home"))).unwrap();
        let home = Path::new(r"D:\skynet-home");
        assert_eq!(paths.config_dir(), home);
        assert_eq!(paths.data_dir(), home);
        assert_eq!(paths.config_file(), home.join("skynet.toml"));
        assert_eq!(paths.policy_file(), home.join("policy.toml"));
        assert_eq!(paths.logs_dir(), home.join("logs"));
        assert_eq!(paths.log_file(), home.join("logs").join("skynet.log"));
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
        assert!(paths.config_dir().ends_with("Skynet"));
        assert!(paths.data_dir().ends_with("Skynet"));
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
