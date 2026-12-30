//! Core traits implemented by platform crates, models, brain and fakes,
//! plus the command/context types they exchange.

use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::error::CoreError;
use crate::ir::{Action, ActionOutcome, ObsId, Point, Rect, Target};
use crate::mode::Mode;
use crate::obs::{FrameGeometry, Observation, UiNode};

/// Request passed to [`Perceiver::observe`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ObserveRequest {
    /// Target window; `None` means the foreground window.
    pub hwnd: Option<isize>,
    /// Whether to capture and attach a frame (image) of the target.
    pub include_frame: bool,
}

/// Kind of UI change event, used by the settle detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiChangeKind {
    /// Keyboard focus moved.
    FocusChanged,
    /// The element tree changed.
    StructureChanged,
    /// A watched UIA property changed.
    PropertyChanged,
    /// A top-level window opened.
    WindowOpened,
    /// The captured frame changed.
    FrameChanged,
    /// Anything else.
    Other,
}

/// A change notification. Handlers only publish these; they never call back into UIA.
///
/// Equality compares `kind` only; `at` is a local monotonic timestamp that is not serialized.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct UiChange {
    /// What changed.
    pub kind: UiChangeKind,
    /// When the change was observed (local monotonic metadata, not serialized).
    #[serde(skip, default = "Instant::now")]
    pub at: Instant,
}

impl PartialEq for UiChange {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl UiChange {
    /// Creates a change event stamped with the current time.
    #[must_use]
    pub fn new(kind: UiChangeKind) -> Self {
        Self {
            kind,
            at: Instant::now(),
        }
    }
}

/// What will receive the next key press, read right before a keyboard action is checked.
///
/// The observation a model planned from can be older than earlier actions of the same turn,
/// so its focus may be wrong by the time text is typed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LiveFocus {
    /// The foreground top-level window; 0 when there is none.
    pub hwnd: isize,
    /// Its process id; 0 when unknown.
    pub pid: u32,
    /// Executable name of the foreground window's process.
    pub process_name: String,
    /// Title of the foreground window.
    pub window_title: String,
    /// The element with the keyboard focus; `None` when it could not be read. Its value is
    /// never read.
    pub node: Option<UiNode>,
}

/// Reads the UI state of a window into an [`Observation`].
///
/// Implemented by `skynet-uia` + `skynet-capture` (glued in `skynet-runtime`).
#[async_trait]
pub trait Perceiver: Send + Sync {
    /// Builds an observation of the requested window.
    ///
    /// # Errors
    /// Returns an error if the window cannot be found or snapshotted.
    async fn observe(&self, req: ObserveRequest) -> Result<Observation, CoreError>;

    /// Subscribes to UI change notifications for settle detection.
    fn subscribe_changes(&self) -> broadcast::Receiver<UiChange>;

    /// Finds an open window by app name or words of its title, without reading its content.
    /// The front-most match wins; `.1` counts the others.
    ///
    /// # Errors
    /// Returns why no window can be offered; the text never contains a window title.
    async fn find_window(&self, _name: &str) -> Result<(LiveFocus, usize), String> {
        Err("switching between open windows is not possible here".to_owned())
    }

    /// Reads the live keyboard focus. `None` means this perceiver cannot tell, and the
    /// observation's focus is used instead.
    async fn live_focus(&self) -> Option<LiveFocus> {
        None
    }
}

/// What happened to a file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEvent {
    /// It is new.
    Created,
    /// Its content was written.
    Modified,
    /// It was renamed or moved within a folder.
    Renamed {
        /// Full path before.
        from: String,
    },
    /// It is gone.
    Removed,
}

/// One changed file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// Full path.
    pub path: String,
    /// The latest event, except that a new file stays `Created` while it is written.
    pub event: FileEvent,
    /// It is a folder.
    pub folder: bool,
}

/// Which files changed on this computer while a task ran: evidence for "saved", taken from
/// the file system instead of the model's word. Contents are never read.
///
/// Implemented by `skynet-runtime`; faked for tests.
pub trait FileJournal: Send + Sync {
    /// Forgets earlier changes (a new task starts).
    fn reset(&self);

    /// Changes since the last reset, oldest first, one entry per path.
    fn changes(&self) -> Vec<FileChange>;

    /// False when changes may be missing, so "nothing was saved" cannot be concluded.
    fn complete(&self) -> bool;

    /// A counter that grows with every change.
    fn subscribe(&self) -> watch::Receiver<u64>;

    /// Existing files on the command line of process `pid`: the documents it was opened with.
    fn documents(&self, pid: u32) -> Vec<String>;
}

/// Context for one actuator call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecContext {
    /// Mode the executor runs in.
    pub mode: Mode,
    /// Observation the action refers to.
    pub obs_id: ObsId,
    /// Target window (foreground window at observation time), if known.
    pub hwnd: Option<isize>,
    /// Geometry of the observation's attached frame, if any.
    pub frame: Option<FrameGeometry>,
}

impl ExecContext {
    /// Creates a context with no target window and no frame.
    #[must_use]
    pub fn new(mode: Mode, obs_id: ObsId) -> Self {
        Self {
            mode,
            obs_id,
            hwnd: None,
            frame: None,
        }
    }
}

/// Carries out actions in the OS.
///
/// Implemented by `skynet-input` + `skynet-uia` element actions (glued in `skynet-runtime`).
#[async_trait]
pub trait Actuator: Send + Sync {
    /// Executes one action in the mode described by `ctx`.
    ///
    /// # Errors
    /// Returns an error only for infrastructure failures; expected per-action
    /// failures are reported as [`ActionOutcome::Stale`], [`ActionOutcome::Refused`]
    /// or [`ActionOutcome::Error`].
    async fn execute(&self, action: &Action, ctx: &ExecContext)
    -> Result<ActionOutcome, CoreError>;

    /// Releases every held key and mouse button (kill switch, panic, user input).
    async fn release_all(&self);
}

/// Model-agnostic adapter trait, defined with the canonical model types in [`crate::model`].
pub use crate::model::ModelAdapter;

/// Shows overlay elements on the user's screen.
///
/// Implemented by `skynet-overlay`; faked for tests.
pub trait Overlay: Send + Sync {
    /// Applies one overlay command.
    fn show(&self, cmd: OverlayCmd);
}

/// State of the companion cursor/orb (`docs/09-UI.md` §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionState {
    /// Follows the pointer, faint.
    Idle,
    /// Pulsing rings by mic level.
    Listening,
    /// Shimmer.
    Thinking,
    /// Moves to the target with a short trail.
    Working,
    /// Amber.
    Paused,
    /// Red, shakes once.
    Error,
    /// Green check, fades.
    Done,
}

/// Guide-mode ink shapes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Ink {
    /// Point at a target with an optional label.
    Point {
        /// Where to point.
        target: Target,
        /// Optional label text.
        label: Option<String>,
    },
    /// Circle a target.
    Circle {
        /// What to circle.
        target: Target,
        /// Radius (frame pixels from the model; the brain scales it to screen pixels).
        radius: u32,
    },
    /// Arrow between two points.
    Arrow {
        /// Start point.
        from: Point,
        /// End point.
        to: Point,
    },
    /// Highlight a target's bounds.
    Highlight {
        /// What to highlight.
        target: Target,
    },
}

/// Severity/kind of a toast message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    /// Neutral information.
    Info,
    /// Positive completion.
    Success,
    /// Something needs attention.
    Warning,
    /// Something failed.
    Error,
}

/// A command for the overlay window (`docs/09-UI.md` §1). All positions are physical
/// screen pixels; the brain resolves element and frame-pixel targets before sending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum OverlayCmd {
    /// Move/update the companion cursor.
    Companion {
        /// Screen position (ignored for `Idle`/`Listening`, which follow the pointer).
        at: Point,
        /// Visual state.
        state: CompanionState,
    },
    /// Highlight an element about to be acted on.
    Target {
        /// Physical-screen rectangle of the target (the overlay draws in screen pixels;
        /// the brain maps element bounds and frame points before sending it).
        rect: Rect,
        /// Optional label, e.g. the action line.
        label: Option<String>,
    },
    /// Show the confirmation pill.
    Confirm {
        /// Screen rectangle of the target.
        rect: Rect,
        /// Text such as `Press Send in 10 s`.
        text: String,
        /// Countdown seconds; `0` removes the pill (the user answered).
        seconds: u32,
    },
    /// Draw a guide-mode ink shape.
    Ink(Ink),
    /// Show a short status message at the bottom center.
    Toast {
        /// Message text.
        text: String,
        /// Visual severity/kind.
        kind: ToastKind,
    },
    /// Show or hide the red recording dot.
    MicIndicator {
        /// Whether the indicator is visible.
        on: bool,
    },
    /// Remove everything from the overlay.
    Clear,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_cmd_serde_round_trip() {
        let cmds = [
            OverlayCmd::Companion {
                at: Point::new(3, 4),
                state: CompanionState::Listening,
            },
            OverlayCmd::Target {
                rect: Rect::new(1, 2, 3, 4),
                label: Some("invoke e7".to_owned()),
            },
            OverlayCmd::Confirm {
                rect: Rect::new(0, 0, 10, 10),
                text: "Press Send in 10 s".to_owned(),
                seconds: 10,
            },
            OverlayCmd::Ink(Ink::Circle {
                target: Target::El("e4".parse().unwrap()),
                radius: 12,
            }),
            OverlayCmd::Toast {
                text: "Stopped".to_owned(),
                kind: ToastKind::Warning,
            },
            OverlayCmd::MicIndicator { on: true },
            OverlayCmd::Clear,
        ];
        for cmd in cmds {
            let json = serde_json::to_string(&cmd).unwrap();
            let back: OverlayCmd = serde_json::from_str(&json).unwrap();
            assert_eq!(back, cmd, "json was {json}");
        }
    }
}
