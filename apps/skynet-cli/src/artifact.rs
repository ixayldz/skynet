//! Optional, user-defined postcondition. Never pass the path to the model or read file contents.
use skynet_core::Mode;
use std::fs::{self, Metadata};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, Prefix};

#[derive(Debug, Clone, Copy)]
pub(crate) enum CheckError {
    Invalid,
    Exists,
    Missing,
}

impl CheckError {
    pub(crate) fn message(self, tr: bool) -> &'static str {
        match (self, tr) {
            (Self::Invalid, false) => {
                "use a live mode and a full local file path in an existing folder without links"
            }
            (Self::Invalid, true) => {
                "Canlı modda bağlantı içermeyen mevcut bir klasörde tam yerel dosya yolu girin."
            }
            (Self::Exists, false) => "output already exists, choose a new name before starting",
            (Self::Exists, true) => "Dosya zaten var. Başlatmadan önce yeni bir ad seçin.",
            (Self::Missing, false) => {
                "new nonempty output file could not be verified, check the result before retrying"
            }
            (Self::Missing, true) => {
                "Yeni, boş olmayan dosya doğrulanamadı. Tekrar denemeden önce sonucu kontrol edin."
            }
        }
    }
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message(false))
    }
}
impl std::error::Error for CheckError {}

pub(crate) struct Expected<'a>(&'a Path);

// Reject links, junctions, offline files and cloud placeholders without opening their data.
fn ordinary(meta: &Metadata) -> bool {
    const UNSUPPORTED: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;
    meta.file_attributes() & UNSUPPORTED == 0
}

fn valid_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.ends_with(['.', ' '])
        && !name.contains([':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|s| {
                matches!(
                    s,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

impl<'a> Expected<'a> {
    pub(crate) fn new(path: &'a Path, mode: Mode) -> Result<Self, CheckError> {
        let mut parts = path.components();
        if !matches!(mode, Mode::Background | Mode::Drive)
            || !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || parts.next() != Some(Component::RootDir)
            || path.file_name().is_none()
            || path
                .to_str()
                .is_none_or(|s| s.ends_with(['/', '\\']) || s.split(['/', '\\']).any(|p| p == "."))
            || !parts
                .all(|p| matches!(p, Component::Normal(s) if s.to_str().is_some_and(valid_name)))
        {
            return Err(CheckError::Invalid);
        }
        Ok(Self(path))
    }

    fn parents_ok(&self) -> bool {
        let parents: Vec<_> = self.0.ancestors().skip(1).collect();
        parents
            .iter()
            .rev()
            .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && ordinary(&m)))
    }

    pub(crate) fn require_absent(&self) -> Result<(), CheckError> {
        if !self.parents_ok() {
            return Err(CheckError::Invalid);
        }
        match fs::symlink_metadata(self.0) {
            Ok(_) => Err(CheckError::Exists),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(CheckError::Invalid),
        }
    }

    pub(crate) fn verify(&self) -> Result<(), CheckError> {
        if self.parents_ok()
            && fs::symlink_metadata(self.0)
                .is_ok_and(|m| ordinary(&m) && m.is_file() && m.len() > 0)
        {
            Ok(())
        } else {
            Err(CheckError::Missing)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_creation_without_accepting_existing_empty_or_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("özet.xlsx");
        let check = Expected::new(&path, Mode::Background).unwrap();
        check.require_absent().unwrap();
        assert!(check.verify().is_err());
        fs::write(&path, []).unwrap();
        assert!(check.verify().is_err());
        fs::write(&path, b"data").unwrap();
        check.verify().unwrap();
        assert!(matches!(check.require_absent(), Err(CheckError::Exists)));
        assert!(
            Expected::new(dir.path(), Mode::Drive)
                .unwrap()
                .verify()
                .is_err()
        );
        assert!(Expected::new(&path, Mode::Guide).is_err());
        assert!(Expected::new(&path, Mode::DryRun).is_err());
    }

    #[test]
    fn rejects_ambiguous_paths_and_devices_before_io() {
        for bad in [
            r"\\host\share\out",
            r"\\?\C:\test",
            r"C:report",
            r"..\report",
            r"C:\a\..\b",
            r"C:\a\.",
            r"C:\x:stream",
            r"C:\COM1.txt",
            r"C:\NUL",
            r"C:\report. ",
            r"C:\x\",
        ] {
            assert!(Expected::new(Path::new(bad), Mode::Drive).is_err(), "{bad}");
        }
    }
}
