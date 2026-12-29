//! Snapshot of one window into a [`UiTree`] using a pre-built UIA cache request.
//!
//! Value reads are deferred until after pruning. No live UIA calls are made during
//! the tree walk (`docs/05-WINDOWS-PLATFORM.md` §2).

use std::time::{Duration, Instant};

use skynet_core::ir::ElRef;
use skynet_core::obs::{Pattern, UiNode, UiTree};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VariantToBoolean, VariantToStringAlloc};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsPasswordPropertyId, UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_PROPERTY_ID, UIA_RuntimeIdPropertyId,
    UIA_ValueValuePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{ES_PASSWORD, GWL_STYLE, GetWindowLongPtrW};
use windows::core::{BOOL, BSTR};

use crate::SnapshotOptions;
use crate::com::{OwnedVariant, rect_to_rect, variant_to_i32_array};
use crate::control_type::control_type_name;
use crate::error::UiaError;
use crate::tree::{CollectedNode, flatten, prune};
use crate::win::WindowInfo;

/// Longest time spent reading field values of one window.
const VALUES_TIMEOUT: Duration = Duration::from_secs(5);

/// Captures `hwnd` into a [`UiTree`] and returns the live elements in node order.
pub(crate) fn snapshot_window(
    automation: &IUIAutomation,
    cache: &IUIAutomationCacheRequest,
    hwnd: HWND,
    opts: &SnapshotOptions,
) -> Result<(UiTree, Vec<Option<IUIAutomationElement>>), UiaError> {
    let info = WindowInfo::from_hwnd(hwnd);
    let mut result = capture_once(automation, cache, hwnd, &info, opts)?;
    // Chromium/Electron only turns on its accessibility tree once it notices a UIA client.
    if info.class_name == "Chrome_WidgetWin_1" && result.0.nodes.len() < 10 {
        std::thread::sleep(Duration::from_millis(300));
        let retry_info = WindowInfo::from_hwnd(hwnd);
        result = capture_once(automation, cache, hwnd, &retry_info, opts)?;
    }
    Ok(result)
}

fn capture_once(
    automation: &IUIAutomation,
    cache: &IUIAutomationCacheRequest,
    hwnd: HWND,
    info: &WindowInfo,
    opts: &SnapshotOptions,
) -> Result<(UiTree, Vec<Option<IUIAutomationElement>>), UiaError> {
    // SAFETY: `hwnd` is a valid window and `cache` belongs to this thread's automation client;
    // ElementFromHandleBuildCache fills the cache in one cross-process call.
    let root = unsafe { automation.ElementFromHandleBuildCache(hwnd, cache) }
        .map_err(|err| UiaError::Snapshot(err.to_string()))?;

    let max_depth = opts.max_depth.min(64);
    // Bound the raw walk so deeply nested or huge trees cannot blow up memory before pruning.
    let mut budget = opts.max_nodes.saturating_mul(4).max(1);
    let root_node = extract_node(&root, 0);
    let children = if root_node.offscreen || max_depth == 0 {
        Vec::new()
    } else {
        collect_children(&root, 1, max_depth, &mut budget)
    };
    let raw = vec![CollectedNode {
        node: root_node,
        element: Some(root),
        children,
    }];
    let (mut nodes, elements) = flatten(prune(raw), opts.max_nodes);
    let reading = Instant::now();
    for (node, element) in nodes.iter_mut().zip(&elements) {
        if !node.is_password
            && node.patterns.contains(&Pattern::Set)
            && let Some(element) = element
        {
            if reading.elapsed() > VALUES_TIMEOUT {
                return Err(UiaError::Snapshot(
                    "the program does not answer; it may be busy or showing a dialog".to_owned(),
                ));
            }
            node.is_password = currently_protected(element, true);
            if !node.is_password {
                node.value = current_value(element).filter(|text| !text.is_empty());
            }
        }
    }
    let focus = nodes.iter().position(|node| node.focused);
    let tree = UiTree {
        nodes,
        focus,
        window_title: info.title.clone(),
        process_name: info.process_name.clone(),
        pid: info.pid,
        hwnd: hwnd.0 as isize,
    };
    Ok((tree, elements))
}

fn collect_children(
    parent: &IUIAutomationElement,
    depth: u16,
    max_depth: u16,
    budget: &mut usize,
) -> Vec<CollectedNode> {
    if depth > max_depth || *budget == 0 {
        return Vec::new();
    }
    // SAFETY: `parent` is a live UIA element on this COM thread; GetCachedChildren, Length and
    // GetElement read the cache filled by the cache request and make no live cross-process calls.
    let (children, count) = unsafe {
        let Ok(children) = parent.GetCachedChildren() else {
            return Vec::new();
        };
        let count = children.Length().unwrap_or(0).max(0);
        (children, count)
    };

    let mut out = Vec::new();
    for index in 0..count {
        if *budget == 0 {
            break;
        }
        // SAFETY: `index` is in `0..count` where `count` is the length of the cached array.
        let Ok(element) = (unsafe { children.GetElement(index) }) else {
            continue;
        };
        *budget -= 1;
        let node = extract_node(&element, depth);
        // Offscreen subtrees are skipped entirely, without reading their children.
        if node.offscreen {
            continue;
        }
        let child_nodes = if depth < max_depth {
            collect_children(&element, depth + 1, max_depth, budget)
        } else {
            Vec::new()
        };
        out.push(CollectedNode {
            node,
            element: Some(element),
            children: child_nodes,
        });
    }
    out
}

/// The element with the keyboard focus, without its value. `cache` must cover the element
/// itself only: a focused document can be huge.
pub(crate) fn focused_node(
    automation: &IUIAutomation,
    cache: &IUIAutomationCacheRequest,
) -> Option<UiNode> {
    // SAFETY: `automation` and `cache` belong to this COM thread; the call returns an owned
    // element with the cached properties read below.
    let element = unsafe { automation.GetFocusedElementBuildCache(cache) }.ok()?;
    let mut node = extract_node(&element, 0);
    if !node.is_password && node.patterns.contains(&Pattern::Set) {
        node.is_password = currently_protected(&element, true);
    }
    Some(node)
}

fn extract_node(element: &IUIAutomationElement, depth: u16) -> UiNode {
    // SAFETY: `element` is a live UIA element on this COM thread and every property read below
    // was added to the cache request, so these calls only read cached values.
    let cached = unsafe {
        (
            element.CachedControlType(),
            element.CachedName(),
            element.CachedAutomationId(),
            element.CachedClassName(),
            element.CachedIsEnabled(),
            element.CachedIsKeyboardFocusable(),
            element.CachedHasKeyboardFocus(),
            element.CachedIsOffscreen(),
            element.CachedBoundingRectangle(),
        )
    };
    let (
        control_type_id,
        name,
        automation_id,
        class_name,
        enabled,
        focusable,
        focused,
        offscreen,
        bounds_raw,
    ) = cached;

    let control_type = control_type_id.map_or_else(
        |_| "custom".to_owned(),
        |id| control_type_name(id.0).to_owned(),
    );

    let enabled = flag_or(enabled, true);
    let focusable = flag_or(focusable, false);
    let focused = flag_or(focused, false);
    let offscreen = flag_or(offscreen, false);
    let bounds = bounds_raw.ok().and_then(rect_to_rect);

    let mut patterns = Vec::new();
    if cached_flag(element, UIA_IsInvokePatternAvailablePropertyId) {
        patterns.push(Pattern::Invoke);
    }
    if cached_flag(element, UIA_IsValuePatternAvailablePropertyId) {
        patterns.push(Pattern::Set);
    }
    if cached_flag(element, UIA_IsTogglePatternAvailablePropertyId) {
        patterns.push(Pattern::Toggle);
    }
    if cached_flag(element, UIA_IsExpandCollapsePatternAvailablePropertyId) {
        patterns.push(Pattern::Expand);
    }
    if cached_flag(element, UIA_IsSelectionItemPatternAvailablePropertyId) {
        patterns.push(Pattern::Select);
    }
    if cached_flag(element, UIA_IsScrollPatternAvailablePropertyId) {
        patterns.push(Pattern::Scroll);
    }
    if focusable {
        patterns.push(Pattern::Focus);
    }

    let mut node = UiNode::new(placeholder_el(), control_type, bstr_string(name));
    node.depth = depth;
    node.runtime_id = cached_runtime_id(element);

    node.patterns = patterns;
    // SAFETY: IsPassword is cached for every node on this UIA thread.
    let answer = unsafe {
        element.GetCachedPropertyValueEx(UIA_IsPasswordPropertyId, requires_password_flag(&node))
    };
    node.is_password = password_flag(answer)
        .unwrap_or_else(|| node.control_type != "edit" || !is_plain_edit(element));
    node.bounds = bounds;
    node.enabled = enabled;
    node.focusable = focusable;
    node.focused = focused;
    node.offscreen = offscreen;
    node.automation_id = bstr_string(automation_id);
    node.class_name = bstr_string(class_name);
    node
}

fn placeholder_el() -> ElRef {
    // invariant: 1 is a positive integer, so ElRef::new(1) is always Some; the real element
    // reference is assigned in tree::flatten.
    ElRef::new(1).unwrap()
}

fn flag_or(result: windows::core::Result<BOOL>, default: bool) -> bool {
    match result {
        Ok(flag) => flag.as_bool(),
        Err(_) => default,
    }
}

pub(crate) fn bstr_string(result: windows::core::Result<BSTR>) -> String {
    result.map_or_else(|_| String::new(), |bstr| String::from_utf16_lossy(&bstr))
}

fn cached_flag(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> bool {
    // SAFETY: reads a cached boolean VARIANT; OwnedVariant clears it when done.
    unsafe {
        let Ok(variant) = element.GetCachedPropertyValue(property) else {
            return false;
        };
        let variant = OwnedVariant(variant);
        flag_or(VariantToBoolean(&variant.0), false)
    }
}

// UIA may omit IsPassword on non-input controls. Accept its documented default
// only for known non-input roles without a value pattern. Errors still fail closed.
pub(crate) fn requires_password_flag(node: &UiNode) -> bool {
    node.patterns.contains(&Pattern::Set)
        || !matches!(
            node.control_type.as_str(),
            "button"
                | "splitbutton"
                | "checkbox"
                | "radiobutton"
                | "hyperlink"
                | "menuitem"
                | "tabitem"
                | "listitem"
                | "treeitem"
                | "scrollbar"
        )
}

pub(crate) fn currently_protected(element: &IUIAutomationElement, strict: bool) -> bool {
    // SAFETY: The live element belongs to the calling UIA thread.
    let answer = unsafe { element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, strict) };
    password_flag(answer).unwrap_or_else(|| !is_plain_edit(element))
}

fn public_role(role: &str, password: Option<bool>) -> bool {
    password == Some(false)
        && matches!(
            role,
            "button"
                | "splitbutton"
                | "checkbox"
                | "radiobutton"
                | "menuitem"
                | "tabitem"
                | "hyperlink"
                | "scrollbar"
        )
}

/// No snapshot, value pattern or cached names. Require explicit password metadata
/// both before and after retrieving a control label.
pub(crate) fn inspect(
    automation: &windows::Win32::UI::Accessibility::IUIAutomation,
    x: i32,
    y: i32,
) -> Option<(&'static str, String, bool)> {
    use windows::Win32::Foundation::POINT;
    // SAFETY: the client and returned element stay on their owning COM worker thread.
    unsafe {
        let element = automation.ElementFromPoint(POINT { x, y }).ok()?;
        let role = crate::control_type::control_type_name(element.CurrentControlType().ok()?.0);
        let allowed = || {
            public_role(
                role,
                password_flag(element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true)),
            )
        };
        if !allowed() || element.CurrentIsOffscreen().ok()?.as_bool() {
            return None;
        }
        let enabled = element.CurrentIsEnabled().ok()?.as_bool();
        let name = String::from_utf16(&element.CurrentName().ok()?).ok()?;
        allowed().then_some((role, name, enabled))
    }
}

/// The reported password flag, or `None` when the program does not report one.
fn password_flag(
    result: windows::core::Result<windows::Win32::System::Variant::VARIANT>,
) -> Option<bool> {
    let value = result.map(OwnedVariant).ok()?;
    // SAFETY: only access the boolean union member after checking the variant tag.
    unsafe {
        let data = &value.0.Anonymous.Anonymous;
        (data.vt == windows::Win32::System::Variant::VT_BOOL).then(|| data.Anonymous.boolVal.0 != 0)
    }
}

/// Whether a window class and style belong to a classic edit box that shows its text.
fn shows_its_text(class: &str, style: isize) -> bool {
    let class = class.to_ascii_lowercase();
    let password = isize::try_from(ES_PASSWORD).unwrap_or(isize::MAX);
    (class == "edit" || class.starts_with("richedit")) && style != 0 && style & password == 0
}

/// A classic edit box that shows its text, such as the name box when renaming a file. Only
/// consulted when UI Automation reports no password flag.
fn is_plain_edit(element: &IUIAutomationElement) -> bool {
    // SAFETY: reads the element's window handle, then only the class and style of that window.
    unsafe {
        let Ok(hwnd) = element.CurrentNativeWindowHandle() else {
            return false;
        };
        !hwnd.0.is_null()
            && shows_its_text(
                &WindowInfo::from_hwnd(hwnd).class_name,
                GetWindowLongPtrW(hwnd, GWL_STYLE),
            )
    }
}

fn current_value(element: &IUIAutomationElement) -> Option<String> {
    // SAFETY: reads a live VARIANT (cleared by OwnedVariant) and converts it to a
    // CoTaskMem-allocated UTF-16 string, which is copied and then freed.
    unsafe {
        let variant = element
            .GetCurrentPropertyValue(UIA_ValueValuePropertyId)
            .ok()?;
        let variant = OwnedVariant(variant);
        let pwstr = VariantToStringAlloc(&variant.0).ok()?;
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        text
    }
}

fn cached_runtime_id(element: &IUIAutomationElement) -> Vec<i32> {
    // SAFETY: reads a cached VARIANT property (cleared by OwnedVariant) and copies any i32 array.
    unsafe {
        let Ok(variant) = element.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) else {
            return Vec::new();
        };
        let variant = OwnedVariant(variant);
        variant_to_i32_array(&variant.0)
    }
}

#[cfg(test)]
mod password_tests {
    #[test]
    fn inspection_requires_public_role_and_explicit_flag() {
        assert!(super::public_role("button", Some(false)));
        assert!(!super::public_role("button", None));
        assert!(!super::public_role("button", Some(true)));
        for role in ["edit", "text", "document", "custom", "combobox", "unknown"] {
            assert!(!super::public_role(role, Some(false)));
        }
    }
    use super::*;
    use windows::Win32::System::Variant::{VARIANT, VT_BOOL};

    #[test]
    fn input_controls_require_explicit_password_metadata() {
        let mut button = UiNode::new(placeholder_el(), "button", "Save");
        assert!(!requires_password_flag(&button));
        button.patterns.push(Pattern::Set);
        assert!(requires_password_flag(&button));
        for role in ["edit", "document", "custom", "combobox"] {
            assert!(requires_password_flag(&UiNode::new(
                placeholder_el(),
                role,
                ""
            )));
        }
    }

    #[test]
    fn only_an_explicit_boolean_counts_as_an_answer() {
        assert_eq!(password_flag(Err(windows::core::Error::empty())), None);
        assert_eq!(password_flag(Ok(VARIANT::default())), None);
        for flag in [true, false] {
            let mut value = VARIANT::default();
            // SAFETY: initialize a fresh VARIANT with the matching boolean tag and payload.
            unsafe {
                let data = &mut value.Anonymous.Anonymous;
                data.vt = VT_BOOL;
                data.Anonymous.boolVal = flag.into();
            }
            assert_eq!(password_flag(Ok(value)), Some(flag));
        }
    }

    #[test]
    fn only_edit_windows_that_show_their_text_are_plain() {
        let visible = 0x5000_0080;
        let password = visible | isize::try_from(ES_PASSWORD).unwrap();
        assert!(shows_its_text("Edit", visible));
        assert!(shows_its_text("RichEdit20W", visible));
        assert!(!shows_its_text("Edit", password));
        // An unreadable style or an unknown window class proves nothing.
        assert!(!shows_its_text("Edit", 0));
        assert!(!shows_its_text("Chrome_WidgetWin_1", visible));
    }
}
