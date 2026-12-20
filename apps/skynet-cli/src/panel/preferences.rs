use serde::{Deserialize, Serialize};
use skynet_core::paths::Paths;
use std::{fs, io::Write, path::Path};

/// Store only explicit choices. A live execution mode is never restored.
#[derive(Default, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Preferences {
    pub tr: Option<bool>,
    pub remember_mode: bool,
    pub guide: bool,
    pub economy: bool,
    pub economy_model: String,
}

impl Preferences {
    pub(crate) fn load() -> Self {
        Paths::discover()
            .ok()
            .and_then(|p| Self::read(p.config_dir()))
            .unwrap_or_default()
    }

    fn read(dir: &Path) -> Option<Self> {
        let file = dir.join("panel.toml");
        let meta = file.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 4096 {
            return None;
        }
        let prefs: Self = toml::from_str(&fs::read_to_string(file).ok()?).ok()?;
        prefs.valid().then_some(prefs)
    }

    fn valid(&self) -> bool {
        self.economy_model.len() <= 128
            && self
                .economy_model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./:".contains(&b))
            && !self.economy_model.contains("://")
            && skynet_core::redact::find_secrets(&self.economy_model).is_empty()
    }

    pub(super) fn save(&self) -> bool {
        Paths::discover().is_ok_and(|p| self.write(p.config_dir()).is_ok())
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        if !self.valid() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(dir.join("panel.toml")).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_roundtrip_without_tasks_secrets_or_live_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Preferences {
            tr: Some(true),
            remember_mode: true,
            guide: true,
            economy: true,
            economy_model: "tiny-v1".into(),
        };
        p.write(dir.path()).unwrap();
        assert_eq!(Preferences::read(dir.path()).unwrap(), p);
        p.economy_model = "sk-exampleonly123".into();
        assert!(p.write(dir.path()).is_err());
        assert_eq!(
            Preferences::read(dir.path()).unwrap().economy_model,
            "tiny-v1"
        );
        fs::write(dir.path().join("panel.toml"), "mode='drive'").unwrap();
        assert!(Preferences::read(dir.path()).is_none());
    }
}
