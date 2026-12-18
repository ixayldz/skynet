//! Element actions in Background mode (`docs/05-WINDOWS-PLATFORM.md` §2).
//!
//! The pure parts (freshness check, scroll plan, IR conversion) are separated from the
//! live UI Automation calls so they can be unit tested offline. Drive-mode fallbacks
//! (clicking the bounding box, focus + select all + typing, wheel scrolling) belong to
//! the executor and are reported here as [`ActOutcome::Unsupported`].

use std::fmt;

use jarvis_core::ir::{Action, ElRef, Rect};
use jarvis_core::obs::UiNode;
use windows::Win32::UI::Accessibility::{
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount, ScrollAmount_NoAmount, ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement,
    UIA_E_ELEMENTNOTAVAILABLE, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_LegacyIAccessiblePatternId, UIA_RuntimeIdPropertyId, UIA_ScrollPatternId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::core::BSTR;

use crate::com::{OwnedVariant, rect_to_rect, variant_to_i32_array};
use crate::error::UiaError;

/// An element action that can be performed through UI Automation in Background mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementAction {
    /// Invoke the element (`InvokePattern`, fallback `LegacyIAccessible.DoDefaultAction`).
    Invoke,
    /// Replace the element's value (`ValuePattern.SetValue`).
    Set {
        /// New text.
        text: String,
    },
    /// Move keyboard focus to the element (`SetFocus`).
    Focus,
    /// Toggle a check box or switch (`TogglePattern`, fallback invoke).
    Toggle,
    /// Expand a collapsible element (`ExpandCollapsePattern`, fallback invoke).
    Expand,
    /// Collapse a collapsible element (`ExpandCollapsePattern`, fallback invoke).
    Collapse,
    /// Select an item (`SelectionItemPattern`, fallback invoke).
    Select,
    /// Scroll by small increments (`ScrollPattern`, repeated small increments/decrements).
    Scroll {
        /// Horizontal amount in small increments (positive scrolls right).
        dx: i32,
        /// Vertical amount in small increments (positive scrolls up, as for the wheel).
        dy: i32,
    },
}

impl ElementAction {
    /// Returns the lowercase name used in logs and CLI output.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Invoke => "invoke",
            Self::Set { .. } => "set",
            Self::Focus => "focus",
            Self::Toggle => "toggle",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Select => "select",
            Self::Scroll { .. } => "scroll",
        }
    }

    /// Converts an element action from the Action IR; returns `None` for non-element actions.
    #[must_use]
    pub fn from_ir(action: &Action) -> Option<(ElRef, Self)> {
        Some(match action {
            Action::Invoke { el } => (*el, Self::Invoke),
            Action::Set { el, text } => (*el, Self::Set { text: text.clone() }),
            Action::Focus { el } => (*el, Self::Focus),
            Action::Toggle { el } => (*el, Self::Toggle),
            Action::Expand { el } => (*el, Self::Expand),
            Action::Collapse { el } => (*el, Self::Collapse),
            Action::Select { el } => (*el, Self::Select),
            Action::ScrollEl { el, dx, dy } => (*el, Self::Scroll { dx: *dx, dy: *dy }),
            _ => return None,
        })
    }
}

/// Why a cached element is no longer safe to act on (FR-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReason {
    /// The element disappeared or could not be read any more.
    Gone,
    /// The element was disabled.
    Disabled,
    /// The element's runtime id no longer matches the observation.
    IdentityChanged,
    /// The element's bounding rectangle moved by 30 px or more.
    Moved {
        /// Horizontal movement in physical pixels.
        dx: i32,
        /// Vertical movement in physical pixels.
        dy: i32,
    },
    /// The element's bounds could not be compared with the observation.
    BoundsUnavailable,
}

impl fmt::Display for StaleReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("disappeared"),
            Self::Disabled => f.write_str("is disabled"),
            Self::IdentityChanged => f.write_str("changed identity"),
            Self::Moved { dx, dy } => write!(f, "moved by {dx}, {dy} px"),
            Self::BoundsUnavailable => f.write_str("bounds are unavailable"),
        }
    }
}

/// Result of attempting an element action through UI Automation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActOutcome {
    /// The action ran through a UI Automation pattern.
    Ok,
    /// The element must be re-observed (FR-23): it disappeared, was disabled, changed
    /// identity or moved 30 px or more.
    Stale(StaleReason),
    /// No UI Automation pattern could perform the action; the caller may try a Drive-mode
    /// fallback (click, type or wheel) or refuse the action.
    Unsupported,
}

/// Bounding-box movement at or above this many physical pixels makes an element stale.
pub(crate) const MAX_BBOX_MOVE_PX: i32 = 30;

/// Maximum small-increment steps performed per axis for one scroll action.
pub(crate) const MAX_SCROLL_STEPS: u32 = 100;

/// One small-increment scroll step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollStep {
    /// One step right (+1) or left (-1).
    Horizontal(i8),
    /// One step up (+1) or down (-1), matching the wheel convention of the Action IR.
    Vertical(i8),
}

/// UIA `(horizontal, vertical)` scroll amounts for one step.
///
/// UIA increments move the view right/down, so a vertical step *up* is a small decrement.
pub(crate) fn step_amounts(step: ScrollStep) -> (ScrollAmount, ScrollAmount) {
    match step {
        ScrollStep::Horizontal(dir) if dir > 0 => {
            (ScrollAmount_SmallIncrement, ScrollAmount_NoAmount)
        }
        ScrollStep::Horizontal(_) => (ScrollAmount_SmallDecrement, ScrollAmount_NoAmount),
        ScrollStep::Vertical(dir) if dir > 0 => {
            (ScrollAmount_NoAmount, ScrollAmount_SmallDecrement)
        }
        ScrollStep::Vertical(_) => (ScrollAmount_NoAmount, ScrollAmount_SmallIncrement),
    }
}

/// Returns the freshness failure for a cached element, or `None` when it is still fresh.
///
/// The element is fresh when it is enabled, its runtime id equals the one captured in the
/// observation, and its bounding rectangle origin moved by less than 30 px on both axes.
pub(crate) fn freshness(
    stored_runtime_id: &[i32],
    current_runtime_id: &[i32],
    stored_bounds: Option<Rect>,
    current_bounds: Option<Rect>,
    current_enabled: bool,
) -> Option<StaleReason> {
    if !current_enabled {
        return Some(StaleReason::Disabled);
    }
    if stored_runtime_id.is_empty() || stored_runtime_id != current_runtime_id {
        return Some(StaleReason::IdentityChanged);
    }
    match (stored_bounds, current_bounds) {
        (None, None) => None,
        (Some(stored), Some(current)) => {
            let dx = current.x.saturating_sub(stored.x);
            let dy = current.y.saturating_sub(stored.y);
            if dx.unsigned_abs() >= MAX_BBOX_MOVE_PX.unsigned_abs()
                || dy.unsigned_abs() >= MAX_BBOX_MOVE_PX.unsigned_abs()
            {
                Some(StaleReason::Moved { dx, dy })
            } else {
                None
            }
        }
        _ => Some(StaleReason::BoundsUnavailable),
    }
}

/// Converts `dx`/`dy` small increments into clamped scroll steps (horizontal first, then
/// vertical).
pub(crate) fn scroll_plan(dx: i32, dy: i32) -> Vec<ScrollStep> {
    let mut steps = Vec::new();
    let horizontal = dx.unsigned_abs().min(MAX_SCROLL_STEPS);
    let horizontal_dir = if dx < 0 { -1 } else { 1 };
    steps.extend((0..horizontal).map(|_| ScrollStep::Horizontal(horizontal_dir)));
    let vertical = dy.unsigned_abs().min(MAX_SCROLL_STEPS);
    let vertical_dir = if dy < 0 { -1 } else { 1 };
    steps.extend((0..vertical).map(|_| ScrollStep::Vertical(vertical_dir)));
    steps
}

/// Performs `action` on a live element captured in the most recent snapshot.
///
/// Runs on the UI Automation thread only. The element is re-validated right before acting;
/// pattern failures fall back as described in `docs/05-WINDOWS-PLATFORM.md` §2.
pub(crate) fn perform(
    element: &IUIAutomationElement,
    node: &UiNode,
    action: &ElementAction,
) -> Result<ActOutcome, UiaError> {
    if node.is_password {
        return Err(UiaError::PasswordField(node.el));
    }
    if let Err(reason) = check_fresh(element, node) {
        return Ok(ActOutcome::Stale(reason));
    }
    let strict = matches!(action, ElementAction::Set { .. })
        || crate::snapshot::requires_password_flag(node);
    if crate::snapshot::currently_protected(element, strict) {
        return Err(UiaError::PasswordField(node.el));
    }
    let attempt = match action {
        ElementAction::Invoke => try_invoke(element),
        ElementAction::Set { text } => try_set(element, text),
        ElementAction::Focus => try_focus(element),
        ElementAction::Toggle => try_toggle(element),
        ElementAction::Expand => try_expand_collapse(element, true),
        ElementAction::Collapse => try_expand_collapse(element, false),
        ElementAction::Select => try_select(element),
        ElementAction::Scroll { dx, dy } => try_scroll(element, *dx, *dy),
    };
    Ok(match attempt {
        Attempt::Done => ActOutcome::Ok,
        Attempt::Gone => ActOutcome::Stale(StaleReason::Gone),
        Attempt::Unsupported => ActOutcome::Unsupported,
    })
}

/// Internal result of one UI Automation pattern attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attempt {
    Done,
    Gone,
    Unsupported,
}

fn check_fresh(element: &IUIAutomationElement, node: &UiNode) -> Result<(), StaleReason> {
    // SAFETY: `element` is a live UIA element owned by this thread; the live reads below
    // return an error only if the element disappeared, which counts as stale.
    unsafe {
        let enabled = element
            .CurrentIsEnabled()
            .map_err(|_| StaleReason::Gone)?
            .as_bool();
        let variant = element
            .GetCurrentPropertyValue(UIA_RuntimeIdPropertyId)
            .map_err(|_| StaleReason::Gone)?;
        let variant = OwnedVariant(variant);
        let current_runtime_id = variant_to_i32_array(&variant.0);
        let current_bounds = element
            .CurrentBoundingRectangle()
            .ok()
            .and_then(rect_to_rect);
        freshness(
            &node.runtime_id,
            &current_runtime_id,
            node.bounds,
            current_bounds,
            enabled,
        )
        .map_or(Ok(()), Err)
    }
}

fn is_gone(err: &windows::core::Error) -> bool {
    err.code().0 == UIA_E_ELEMENTNOTAVAILABLE as i32
}

fn log_call_error(action: &str, err: &windows::core::Error) {
    tracing::debug!(
        action,
        code = format!("{:#010x}", err.code().0),
        "ui automation call failed"
    );
}

fn handle_call_error(action: &str, err: &windows::core::Error) -> Attempt {
    if is_gone(err) {
        Attempt::Gone
    } else {
        log_call_error(action, err);
        Attempt::Unsupported
    }
}

fn try_invoke(element: &IUIAutomationElement) -> Attempt {
    // SAFETY: `element` is live on this thread; both patterns are optional and any error is
    // mapped to an outcome or fallback.
    unsafe {
        if let Ok(pattern) =
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            match pattern.Invoke() {
                Ok(()) => return Attempt::Done,
                Err(err) if is_gone(&err) => return Attempt::Gone,
                Err(err) => {
                    log_call_error("invoke", &err);
                }
            }
        }
        if let Ok(legacy) = element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
            UIA_LegacyIAccessiblePatternId,
        ) {
            match legacy.DoDefaultAction() {
                Ok(()) => return Attempt::Done,
                Err(err) => {
                    if let Attempt::Gone = handle_call_error("legacy default action", &err) {
                        return Attempt::Gone;
                    }
                }
            }
        }
    }
    Attempt::Unsupported
}

fn try_set(element: &IUIAutomationElement, text: &str) -> Attempt {
    // SAFETY: `element` is live on this thread; `value` outlives the SetValue call.
    unsafe {
        let Ok(pattern) =
            element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        else {
            return Attempt::Unsupported;
        };
        let value = BSTR::from(text);
        match pattern.SetValue(&value) {
            Ok(()) => Attempt::Done,
            Err(err) => handle_call_error("set value", &err),
        }
    }
}

fn try_focus(element: &IUIAutomationElement) -> Attempt {
    // SAFETY: `element` is live on this thread.
    unsafe {
        match element.SetFocus() {
            Ok(()) => Attempt::Done,
            Err(err) => handle_call_error("set focus", &err),
        }
    }
}

fn try_toggle(element: &IUIAutomationElement) -> Attempt {
    // SAFETY: `element` is live on this thread; TogglePattern may be absent.
    unsafe {
        if let Ok(pattern) =
            element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        {
            match pattern.Toggle() {
                Ok(()) => return Attempt::Done,
                Err(err) if is_gone(&err) => return Attempt::Gone,
                Err(err) => {
                    log_call_error("toggle", &err);
                }
            }
        }
    }
    try_invoke(element)
}

fn try_expand_collapse(element: &IUIAutomationElement, expand: bool) -> Attempt {
    // SAFETY: `element` is live on this thread; ExpandCollapsePattern may be absent.
    unsafe {
        if let Ok(pattern) = element
            .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
        {
            let result = if expand {
                pattern.Expand()
            } else {
                pattern.Collapse()
            };
            match result {
                Ok(()) => return Attempt::Done,
                Err(err) if is_gone(&err) => return Attempt::Gone,
                Err(err) => {
                    let name = if expand { "expand" } else { "collapse" };
                    log_call_error(name, &err);
                }
            }
        }
    }
    try_invoke(element)
}

fn try_select(element: &IUIAutomationElement) -> Attempt {
    // SAFETY: `element` is live on this thread; SelectionItemPattern may be absent.
    unsafe {
        if let Ok(pattern) = element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            match pattern.Select() {
                Ok(()) => return Attempt::Done,
                Err(err) if is_gone(&err) => return Attempt::Gone,
                Err(err) => {
                    log_call_error("select", &err);
                }
            }
        }
    }
    try_invoke(element)
}

fn try_scroll(element: &IUIAutomationElement, dx: i32, dy: i32) -> Attempt {
    let plan = scroll_plan(dx, dy);
    if plan.is_empty() {
        return Attempt::Done;
    }
    // SAFETY: `element` is live on this thread; ScrollPattern may be absent.
    unsafe {
        let Ok(pattern) =
            element.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
        else {
            return Attempt::Unsupported;
        };
        for step in plan {
            let (horizontal, vertical) = step_amounts(step);
            if let Err(err) = pattern.Scroll(horizontal, vertical) {
                return handle_call_error("scroll", &err);
            }
        }
    }
    Attempt::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use jarvis_core::ir::{Key, Point};

    fn rect(x: i32, y: i32) -> Option<Rect> {
        Some(Rect::new(x, y, 100, 30))
    }

    #[test]
    fn fresh_when_enabled_same_id_and_not_moved() {
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(10, 10), true),
            None
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(39, 39), true),
            None,
            "29 px on both axes is still fresh"
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(-19, -19), true),
            None,
            "-29 px on both axes is still fresh"
        );
    }

    #[test]
    fn stale_when_disabled_or_identity_changed() {
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(10, 10), false),
            Some(StaleReason::Disabled)
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 8], rect(10, 10), rect(10, 10), true),
            Some(StaleReason::IdentityChanged)
        );
        assert_eq!(
            freshness(&[], &[42, 7], rect(10, 10), rect(10, 10), true),
            Some(StaleReason::IdentityChanged),
            "an element without a captured runtime id cannot be re-validated"
        );
        assert_eq!(
            freshness(&[42, 7], &[], rect(10, 10), rect(10, 10), true),
            Some(StaleReason::IdentityChanged)
        );
    }

    #[test]
    fn stale_when_moved_thirty_pixels_or_more() {
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(40, 10), true),
            Some(StaleReason::Moved { dx: 30, dy: 0 })
        );
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(10, -20), true),
            Some(StaleReason::Moved { dx: 0, dy: -30 })
        );
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(40, -20), true),
            Some(StaleReason::Moved { dx: 30, dy: -30 })
        );
    }

    #[test]
    fn bounds_handling() {
        assert_eq!(freshness(&[1], &[1], None, None, true), None);
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), None, true),
            Some(StaleReason::BoundsUnavailable)
        );
        assert_eq!(
            freshness(&[1], &[1], None, rect(10, 10), true),
            Some(StaleReason::BoundsUnavailable)
        );
    }

    #[test]
    fn scroll_plan_expands_and_clamps_increments() {
        assert_eq!(scroll_plan(0, 0), []);
        assert_eq!(
            scroll_plan(0, -3),
            [
                ScrollStep::Vertical(-1),
                ScrollStep::Vertical(-1),
                ScrollStep::Vertical(-1)
            ]
        );
        assert_eq!(
            scroll_plan(2, -1),
            [
                ScrollStep::Horizontal(1),
                ScrollStep::Horizontal(1),
                ScrollStep::Vertical(-1)
            ]
        );
        assert_eq!(
            scroll_plan(-1, 1),
            [ScrollStep::Horizontal(-1), ScrollStep::Vertical(1)]
        );
        let clamped = scroll_plan(1_000, i32::MIN);
        assert_eq!(clamped.len(), 2 * MAX_SCROLL_STEPS as usize);
        assert_eq!(clamped[0], ScrollStep::Horizontal(1));
        assert_eq!(clamped[100], ScrollStep::Vertical(-1));
        assert_eq!(clamped[199], ScrollStep::Vertical(-1));
    }

    #[test]
    fn positive_dy_scrolls_up_like_the_wheel() {
        // `scroll eN 0 3` must move the same way as `scroll 0 3` (wheel up).
        assert_eq!(
            step_amounts(ScrollStep::Vertical(1)),
            (ScrollAmount_NoAmount, ScrollAmount_SmallDecrement)
        );
        assert_eq!(
            step_amounts(ScrollStep::Vertical(-1)),
            (ScrollAmount_NoAmount, ScrollAmount_SmallIncrement)
        );
        assert_eq!(
            step_amounts(ScrollStep::Horizontal(1)),
            (ScrollAmount_SmallIncrement, ScrollAmount_NoAmount)
        );
        assert_eq!(
            step_amounts(ScrollStep::Horizontal(-1)),
            (ScrollAmount_SmallDecrement, ScrollAmount_NoAmount)
        );
    }

    #[test]
    fn from_ir_maps_all_element_actions_only() {
        let el = ElRef::new(4).unwrap();
        let map = |action: Action| ElementAction::from_ir(&action).map(|(e, a)| (e, a.name()));
        assert_eq!(map(Action::Invoke { el }), Some((el, "invoke")));
        assert_eq!(
            ElementAction::from_ir(&Action::Set {
                el,
                text: "hi".to_owned()
            }),
            Some((
                el,
                ElementAction::Set {
                    text: "hi".to_owned()
                }
            ))
        );
        assert_eq!(map(Action::Focus { el }), Some((el, "focus")));
        assert_eq!(map(Action::Toggle { el }), Some((el, "toggle")));
        assert_eq!(map(Action::Expand { el }), Some((el, "expand")));
        assert_eq!(map(Action::Collapse { el }), Some((el, "collapse")));
        assert_eq!(map(Action::Select { el }), Some((el, "select")));
        assert_eq!(
            ElementAction::from_ir(&Action::ScrollEl { el, dx: 0, dy: -3 }),
            Some((el, ElementAction::Scroll { dx: 0, dy: -3 }))
        );
        for non_element in [
            Action::Click {
                at: Point::new(1, 2),
                button: jarvis_core::ir::MouseButton::Left,
                count: 1,
            },
            Action::Type {
                text: "x".to_owned(),
            },
            Action::Keys {
                chord: vec![Key::Enter],
            },
            Action::Wait {
                cond: jarvis_core::ir::WaitCond::Settle,
                timeout_ms: 3000,
            },
        ] {
            assert_eq!(ElementAction::from_ir(&non_element), None);
        }
    }

    #[test]
    fn stale_reason_displays_plain_language() {
        assert_eq!(StaleReason::Gone.to_string(), "disappeared");
        assert_eq!(StaleReason::Disabled.to_string(), "is disabled");
        assert_eq!(
            StaleReason::Moved { dx: 0, dy: -30 }.to_string(),
            "moved by 0, -30 px"
        );
        assert_eq!(StaleReason::IdentityChanged.to_string(), "changed identity");
    }
}
