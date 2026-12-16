//! Observation types: UI trees, frames and the observation envelope.
//!
//! Rendering to the text the model sees lives in [`render`] (`docs/03-ACTION-IR.md` §5).

pub mod render;

pub use render::{
    FrameMark, RenderOptions, frame_marks, render_observation, render_observation_diff,
};

use std::time::Instant;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::ir::{ElRef, ObsId, Rect};
use crate::mode::Mode;

/// Value/action patterns available on a UI Automation node, rendered in `[patterns]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    /// `InvokePattern` is available.
    Invoke,
    /// `ValuePattern` is available.
    Set,
    /// `TogglePattern` is available.
    Toggle,
    /// `ExpandCollapsePattern` is available (covers both expand and collapse).
    Expand,
    /// `SelectionItemPattern` is available.
    Select,
    /// `ScrollPattern` is available.
    Scroll,
    /// The element can take keyboard focus.
    Focus,
}

impl Pattern {
    /// The lowercase name shown in `[patterns]`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invoke => "invoke",
            Self::Set => "set",
            Self::Toggle => "toggle",
            Self::Expand => "expand",
            Self::Select => "select",
            Self::Scroll => "scroll",
            Self::Focus => "focus",
        }
    }
}

/// One node of a UI Automation snapshot tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // UIA exposes independent boolean properties; mirroring them is clearer than bitflags.
pub struct UiNode {
    /// Element reference (`eN`) assigned for the observation, in tree order.
    pub el: ElRef,
    /// Nesting depth in the snapshot (0 = root window).
    pub depth: u16,
    /// UIA runtime id, used to re-resolve the element for actions.
    pub runtime_id: Vec<i32>,
    /// Canonical lowercase control type, e.g. `button`, `document`, `window`.
    pub control_type: String,
    /// Accessible name (may be empty).
    pub name: String,
    /// Current value of an edit/document, if any. Never set for password fields.
    pub value: Option<String>,
    /// True for password fields: `value` is always `None` and rendered as `<hidden>`.
    pub is_password: bool,
    /// Available actions, in canonical display order.
    pub patterns: Vec<Pattern>,
    /// Bounding rectangle in physical screen pixels.
    pub bounds: Option<Rect>,
    /// `IsEnabled`.
    pub enabled: bool,
    /// `IsKeyboardFocusable`.
    pub focusable: bool,
    /// `HasKeyboardFocus`.
    pub focused: bool,
    /// `IsOffscreen`.
    pub offscreen: bool,
    /// UIA automation id (may be empty).
    pub automation_id: String,
    /// Window class name (may be empty).
    pub class_name: String,
}

impl UiNode {
    /// Creates a node with sensible defaults: depth 0, enabled, no value, no patterns or bounds.
    #[must_use]
    pub fn new(el: ElRef, control_type: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            el,
            depth: 0,
            runtime_id: Vec::new(),
            control_type: control_type.into(),
            name: name.into(),
            value: None,
            is_password: false,
            patterns: Vec::new(),
            bounds: None,
            enabled: true,
            focusable: false,
            focused: false,
            offscreen: false,
            automation_id: String::new(),
            class_name: String::new(),
        }
    }
}

/// A snapshot of one window's UI Automation tree.
///
/// Nodes are stored in pre-order; `depth` carries the hierarchy and `focus` is an
/// index into `nodes`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UiTree {
    /// Nodes in tree order (pre-order traversal).
    pub nodes: Vec<UiNode>,
    /// Index of the focused node in `nodes`, if any.
    pub focus: Option<usize>,
    /// Title of the target window.
    pub window_title: String,
    /// Process executable name, e.g. `notepad.exe`.
    pub process_name: String,
    /// Process id of the target window.
    pub pid: u32,
    /// Window handle of the target (opaque in core; 0 = none).
    pub hwnd: isize,
}

/// Geometry needed to map frame pixels to physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct FrameGeometry {
    /// Physical screen x of frame pixel (0, 0).
    pub origin_x: i32,
    /// Physical screen y of frame pixel (0, 0).
    pub origin_y: i32,
    /// Physical screen pixels per frame pixel along x.
    pub scale_x: f32,
    /// Physical screen pixels per frame pixel along y.
    pub scale_y: f32,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
}

/// A captured screen frame attached to an observation.
///
/// Equality ignores `captured_at` (a local monotonic timestamp that is not serialized).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    /// Monotonic frame id.
    pub id: u64,
    /// When the frame was captured (local monotonic metadata, not serialized).
    #[serde(skip, default = "Instant::now")]
    pub captured_at: Instant,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Physical screen pixels per frame pixel along x.
    pub scale_x: f32,
    /// Physical screen pixels per frame pixel along y.
    pub scale_y: f32,
    /// Physical screen x of frame pixel (0, 0).
    pub origin_x: i32,
    /// Physical screen y of frame pixel (0, 0).
    pub origin_y: i32,
    /// Encoded JPEG bytes.
    pub jpeg: Bytes,
    /// Whether change detection flagged this frame as different from the previous one.
    pub dirty: bool,
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.width == other.width
            && self.height == other.height
            && self.scale_x == other.scale_x
            && self.scale_y == other.scale_y
            && self.origin_x == other.origin_x
            && self.origin_y == other.origin_y
            && self.jpeg == other.jpeg
            && self.dirty == other.dirty
    }
}

impl Frame {
    /// Extracts the coordinate-mapping geometry.
    #[must_use]
    pub const fn geometry(&self) -> FrameGeometry {
        FrameGeometry {
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            scale_x: self.scale_x,
            scale_y: self.scale_y,
            width: self.width,
            height: self.height,
        }
    }
}

/// Everything the planner knows about the screen at one moment.
///
/// Equality ignores `created_at` (a local monotonic timestamp that is not serialized).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    /// Monotonic observation id.
    pub obs_id: ObsId,
    /// Mode the observation was taken in.
    pub mode: Mode,
    /// UI Automation tree of the target window.
    pub tree: UiTree,
    /// Attached frame (image), if any. When `None`, pixel actions are invalid.
    pub frame: Option<Frame>,
    /// Notes from the previous action (outcome, settle timing, ...).
    pub notes: Vec<String>,
    /// Parse or action errors reported back to the planner.
    pub errors: Vec<String>,
    /// User request or transcript relevant to this observation.
    pub user: Option<String>,
    /// When the observation was built (local monotonic metadata, not serialized).
    #[serde(skip, default = "Instant::now")]
    pub created_at: Instant,
}

impl PartialEq for Observation {
    fn eq(&self, other: &Self) -> bool {
        self.obs_id == other.obs_id
            && self.mode == other.mode
            && self.tree == other.tree
            && self.frame == other.frame
            && self.notes == other.notes
            && self.errors == other.errors
            && self.user == other.user
    }
}

impl Observation {
    /// Creates an observation with no frame, notes, errors or user text.
    #[must_use]
    pub fn new(obs_id: ObsId, mode: Mode, tree: UiTree) -> Self {
        Self {
            obs_id,
            mode,
            tree,
            frame: None,
            notes: Vec::new(),
            errors: Vec::new(),
            user: None,
            created_at: Instant::now(),
        }
    }
}
