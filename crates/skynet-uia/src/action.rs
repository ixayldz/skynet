//! Element actions in Background mode (`docs/05-WINDOWS-PLATFORM.md` §2).
//!
//! The pure parts (freshness check, scroll plan, IR conversion) are separated from the
//! live UI Automation calls so they can be unit tested offline. Drive-mode fallbacks
//! (clicking the bounding box, focus + select all + typing, wheel scrolling) belong to
//! the executor and are reported here as [`ActOutcome::Unsupported`].

use std::fmt;

use skynet_core::ir::{Action, ElRef, Rect};
use skynet_core::obs::UiNode;
use windows::Win32::UI::Accessibility::{
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount, ScrollAmount_NoAmount, ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement,
    UIA_E_ELEMENTNOTAVAILABLE, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_LegacyIAccessiblePatternId, UIA_RuntimeIdPropertyId, UIA_ScrollPatternId,
    UIA_ScrollPatternNoScroll, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::core::BSTR;

use crate::com::{OwnedVariant, rect_to_rect, variant_to_i32_array};
use crate::control_type::control_type_name;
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

/// Wheel notches that move the view by about one page.
const NOTCHES_PER_PAGE: f64 = 6.0;

/// The scroll position (0–100) after moving by `notches`, or `None` when nothing moves on
/// this axis or the program does not report a usable position.
pub(crate) fn scroll_target(
    scrollable: bool,
    current: f64,
    view_size: f64,
    notches: i32,
) -> Option<f64> {
    let hidden = 100.0 - view_size;
    if notches == 0
        || !scrollable
        || !(0.0..=100.0).contains(&current)
        || view_size <= 0.0
        || hidden <= 0.0
    {
        return None;
    }
    // The position is a share of the hidden part, the view size a share of the content.
    let page = view_size / hidden * 100.0;
    Some((current + f64::from(notches) / NOTCHES_PER_PAGE * page).clamp(0.0, 100.0))
}

/// Returns the freshness failure for a cached element, or `None` when it is still fresh.
///
/// The element is fresh when it is enabled, its runtime id equals the one captured in the
/// observation, and its bounding rectangle origin moved by less than 30 px on both axes.
///
/// Office-style ribbon buttons have no runtime id at all. When it is missing both then and
/// now, `same_label` (equal, non-empty name and equal control type) and known bounds stand in.
pub(crate) fn freshness(
    stored_runtime_id: &[i32],
    current_runtime_id: &[i32],
    stored_bounds: Option<Rect>,
    current_bounds: Option<Rect>,
    current_enabled: bool,
    same_label: bool,
) -> Option<StaleReason> {
    if !current_enabled {
        return Some(StaleReason::Disabled);
    }
    let no_ids = stored_runtime_id.is_empty() && current_runtime_id.is_empty();
    if stored_runtime_id != current_runtime_id || (no_ids && !same_label) {
        return Some(StaleReason::IdentityChanged);
    }
    if no_ids && stored_bounds.is_none() {
        return Some(StaleReason::BoundsUnavailable);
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
    // Excel accepts these calls on a cell and reports success, but the text never reaches the
    // sheet and the selected cell stays where it was. Real input is the only way that works.
    if is_spreadsheet_cell(node) && !matches!(action, ElementAction::Scroll { .. }) {
        return Ok(ActOutcome::Unsupported);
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

/// A cell of an Excel sheet.
#[must_use]
pub fn is_spreadsheet_cell(node: &UiNode) -> bool {
    node.class_name == "XLSpreadsheetCell"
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
        let same_label = !node.name.is_empty()
            && crate::snapshot::bstr_string(element.CurrentName()) == node.name
            && element
                .CurrentControlType()
                .is_ok_and(|id| control_type_name(id.0) == node.control_type);
        freshness(
            &node.runtime_id,
            &current_runtime_id,
            node.bounds,
            current_bounds,
            enabled,
            same_label,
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
            Ok(()) if kept_old_text(element, &pattern, text) => Attempt::Unsupported,
            Ok(()) => Attempt::Done,
            Err(err) => handle_call_error("set value", &err),
        }
    }
}

/// Some classic controls, such as Word's Find box, accept a new value and keep their old
/// text. Classic and Office controls answer at once, so reading back is reliable there.
/// Browsers and other toolkits update later and are left to the next observation.
fn kept_old_text(
    element: &IUIAutomationElement,
    pattern: &IUIAutomationValuePattern,
    text: &str,
) -> bool {
    // SAFETY: both objects are live on this thread; the calls only read properties.
    let (framework, now) = unsafe { (element.CurrentFrameworkId(), pattern.CurrentValue()) };
    let framework = framework.map_or_else(|_| String::new(), |id| String::from_utf16_lossy(&id));
    let kept = now.is_ok_and(|now| !same_text(&String::from_utf16_lossy(&now), text));
    tracing::debug!(framework, kept, "set value");
    kept && matches!(framework.as_str(), "" | "Win32")
}

/// Whether a control shows `wanted`, allowing for its own line breaks and a final one.
fn same_text(shown: &str, wanted: &str) -> bool {
    let plain = |text: &str| {
        text.replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim_end_matches('\n')
            .to_owned()
    };
    plain(shown) == plain(wanted)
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
        // A small increment is a few pixels in many programs, far less than the wheel notch
        // the action language counts in. Jump by position where the program reports one.
        let horizontal = scroll_target(
            pattern
                .CurrentHorizontallyScrollable()
                .is_ok_and(|b| b.as_bool()),
            pattern.CurrentHorizontalScrollPercent().unwrap_or(-1.0),
            pattern.CurrentHorizontalViewSize().unwrap_or(0.0),
            dx,
        );
        let vertical = scroll_target(
            pattern
                .CurrentVerticallyScrollable()
                .is_ok_and(|b| b.as_bool()),
            pattern.CurrentVerticalScrollPercent().unwrap_or(-1.0),
            pattern.CurrentVerticalViewSize().unwrap_or(0.0),
            // +dy is up, UIA percentages grow downwards.
            -dy,
        );
        if (dx == 0) == horizontal.is_none() && (dy == 0) == vertical.is_none() {
            match pattern.SetScrollPercent(
                horizontal.unwrap_or(UIA_ScrollPatternNoScroll),
                vertical.unwrap_or(UIA_ScrollPatternNoScroll),
            ) {
                Ok(()) => return Attempt::Done,
                Err(err) if is_gone(&err) => return Attempt::Gone,
                Err(err) => log_call_error("set scroll percent", &err),
            }
        }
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
    use skynet_core::ir::{Key, Point};

    fn rect(x: i32, y: i32) -> Option<Rect> {
        Some(Rect::new(x, y, 100, 30))
    }

    #[test]
    fn set_text_is_compared_without_line_break_differences() {
        assert!(same_text("a\r\nb\r", "a\nb"));
        assert!(same_text("", ""));
        assert!(!same_text("draft", "final"));
    }

    #[test]
    fn scroll_targets_move_by_pages_and_stop_at_the_ends() {
        // A quarter of the content is visible: one page is a third of the scroll range.
        let page = scroll_target(true, 0.0, 25.0, 6).unwrap();
        assert!((page - 100.0 / 3.0).abs() < 0.01, "{page}");
        assert_eq!(scroll_target(true, 90.0, 25.0, 6), Some(100.0));
        assert_eq!(scroll_target(true, 10.0, 25.0, -60), Some(0.0));
        for unusable in [
            scroll_target(true, 50.0, 25.0, 0),
            scroll_target(false, 50.0, 25.0, 3),
            scroll_target(true, -1.0, 25.0, 3),
            scroll_target(true, 0.0, 100.0, 3),
            scroll_target(true, f64::NAN, 25.0, 3),
        ] {
            assert_eq!(unusable, None);
        }
    }

    #[test]
    fn fresh_when_enabled_same_id_and_not_moved() {
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(10, 10), true, true),
            None
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(39, 39), true, true),
            None,
            "29 px on both axes is still fresh"
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(-19, -19), true, true),
            None,
            "-29 px on both axes is still fresh"
        );
    }

    #[test]
    fn stale_when_disabled_or_identity_changed() {
        assert_eq!(
            freshness(&[42, 7], &[42, 7], rect(10, 10), rect(10, 10), false, true),
            Some(StaleReason::Disabled)
        );
        assert_eq!(
            freshness(&[42, 7], &[42, 8], rect(10, 10), rect(10, 10), true, true),
            Some(StaleReason::IdentityChanged)
        );
        assert_eq!(
            freshness(&[], &[42, 7], rect(10, 10), rect(10, 10), true, true),
            Some(StaleReason::IdentityChanged),
            "an element without a captured runtime id cannot be re-validated"
        );
        assert_eq!(
            freshness(&[42, 7], &[], rect(10, 10), rect(10, 10), true, true),
            Some(StaleReason::IdentityChanged)
        );
    }

    #[test]
    fn a_missing_runtime_id_needs_the_same_label_and_place() {
        let at = rect(307, 59);
        assert_eq!(freshness(&[], &[], at, at, true, true), None);
        assert_eq!(
            freshness(&[], &[], at, at, true, false),
            Some(StaleReason::IdentityChanged)
        );
        assert_eq!(
            freshness(&[], &[], at, rect(337, 59), true, true),
            Some(StaleReason::Moved { dx: 30, dy: 0 })
        );
        assert_eq!(
            freshness(&[], &[], None, None, true, true),
            Some(StaleReason::BoundsUnavailable)
        );
        assert_eq!(
            freshness(&[], &[], at, at, false, true),
            Some(StaleReason::Disabled)
        );
    }

    #[test]
    fn stale_when_moved_thirty_pixels_or_more() {
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(40, 10), true, true),
            Some(StaleReason::Moved { dx: 30, dy: 0 })
        );
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(10, -20), true, true),
            Some(StaleReason::Moved { dx: 0, dy: -30 })
        );
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), rect(40, -20), true, true),
            Some(StaleReason::Moved { dx: 30, dy: -30 })
        );
    }

    #[test]
    fn bounds_handling() {
        assert_eq!(freshness(&[1], &[1], None, None, true, true), None);
        assert_eq!(
            freshness(&[1], &[1], rect(10, 10), None, true, true),
            Some(StaleReason::BoundsUnavailable)
        );
        assert_eq!(
            freshness(&[1], &[1], None, rect(10, 10), true, true),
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
                button: skynet_core::ir::MouseButton::Left,
                count: 1,
            },
            Action::Type {
                text: "x".to_owned(),
            },
            Action::Keys {
                chord: vec![Key::Enter],
            },
            Action::Wait {
                cond: skynet_core::ir::WaitCond::Settle,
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
