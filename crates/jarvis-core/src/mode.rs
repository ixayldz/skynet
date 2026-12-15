//! Execution modes (`docs/02-ARCHITECTURE.md` §6).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// How the executor carries out actions.
///
/// | Mode | Element actions | Pixel actions | Pointer |
/// |---|---|---|---|
/// | `DryRun` | overlay only | overlay only | untouched |
/// | `Background` | UIA patterns on the target element | `PostMessage` if possible | never moves |
/// | `Drive` | UIA patterns, else real input | `SendInput` | moves |
/// | `Guide` | refused | refused | untouched |
///
/// The CLI defaults to [`Mode::DryRun`]; the desktop app defaults to [`Mode::Background`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Simulate only: nothing touches the OS; actions are marked simulated.
    DryRun,
    /// Act through UI Automation / background messages without moving the pointer.
    Background,
    /// Full control with real keyboard and mouse input.
    Drive,
    /// Show only (`say`, `point`, `circle`, `arrow`, `highlight`, `clear`); never act.
    Guide,
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DryRun => "dry-run",
            Self::Background => "background",
            Self::Drive => "drive",
            Self::Guide => "guide",
        })
    }
}

impl FromStr for Mode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "dry-run" => Ok(Self::DryRun),
            "background" => Ok(Self::Background),
            "drive" => Ok(Self::Drive),
            "guide" => Ok(Self::Guide),
            _ => Err(CoreError::InvalidMode(s.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_parse_round_trip() {
        for mode in [Mode::DryRun, Mode::Background, Mode::Drive, Mode::Guide] {
            let text = mode.to_string();
            assert_eq!(text.parse::<Mode>(), Ok(mode));
        }
        assert_eq!(Mode::DryRun.to_string(), "dry-run");
        assert_eq!("dry_run".parse::<Mode>(), Ok(Mode::DryRun));
        assert_eq!("BACKGROUND".parse::<Mode>(), Ok(Mode::Background));
        assert!("turbo".parse::<Mode>().is_err());
    }

    #[test]
    fn serde_uses_kebab_case() {
        let json = serde_json::to_string(&Mode::DryRun).unwrap();
        assert_eq!(json, "\"dry-run\"");
        let back: Mode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, Mode::DryRun);
    }
}
