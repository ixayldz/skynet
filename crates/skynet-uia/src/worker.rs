//! The dedicated UI Automation thread and its request loop.
//!
//! The thread owns the COM MTA apartment and every UIA object; callers only send
//! requests over a bounded channel and wait on a oneshot reply.

use std::collections::HashMap;
use std::sync::mpsc::SyncSender;
use std::time::Instant;

use skynet_core::ir::ElRef;
use skynet_core::obs::{UiNode, UiTree};
use skynet_core::traits::{LiveFocus, UiChange};
use tokio::sync::{broadcast, mpsc, oneshot};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_Full, CUIAutomation, CUIAutomation8, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, TreeScope, TreeScope_Element,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsKeyboardFocusablePropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_LocalizedControlTypePropertyId, UIA_NamePropertyId,
    UIA_PROPERTY_ID, UIA_RuntimeIdPropertyId, UIA_ToggleToggleStatePropertyId,
};

use crate::SnapshotOptions;
use crate::SnapshotTarget;
use crate::action::{self, ActOutcome, ElementAction};
use crate::com::ComApartment;
use crate::error::UiaError;
use crate::events::EventWatch;
use crate::snapshot::{focused_node, snapshot_window};
use crate::win::{WindowInfo, resolve_hwnd};

/// Every property the cache request fetches (`docs/05-WINDOWS-PLATFORM.md` §2).
const CACHED_PROPERTIES: [UIA_PROPERTY_ID; 20] = [
    UIA_RuntimeIdPropertyId,
    UIA_NamePropertyId,
    UIA_ControlTypePropertyId,
    UIA_LocalizedControlTypePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_IsPasswordPropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
];

/// Longest wait for one call into another program. The Windows default of 20 s per call
/// would freeze a whole snapshot when a program stops answering.
const CALL_TIMEOUT_MS: u32 = 3000;

pub(crate) enum Request {
    Inspect {
        x: i32,
        y: i32,
        reply: oneshot::Sender<Option<(&'static str, String, bool)>>,
    },
    Snapshot {
        target: SnapshotTarget,
        opts: SnapshotOptions,
        reply: oneshot::Sender<Result<UiTree, UiaError>>,
    },
    Act {
        scope: Option<(isize, String, bool)>,
        el: ElRef,
        action: ElementAction,
        reply: oneshot::Sender<Result<ActOutcome, UiaError>>,
    },
    Node {
        el: ElRef,
        reply: oneshot::Sender<Option<UiNode>>,
    },
    Focus {
        reply: oneshot::Sender<LiveFocus>,
    },
}

/// Entry point of the UIA thread: sets up COM, the automation client and the
/// cache request, reports readiness, then serves requests until the handle drops.
pub(crate) fn run(
    mut rx: mpsc::Receiver<Request>,
    ready: SyncSender<Result<(), UiaError>>,
    changes: broadcast::Sender<UiChange>,
) {
    // Field order matters: `state` holds COM objects and must drop before `com` uninitializes COM.
    let com = match ComApartment::init_mta() {
        Ok(com) => com,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    let mut state = match WorkerState::new(changes) {
        Ok(state) => state,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }

    while let Some(request) = rx.blocking_recv() {
        match request {
            Request::Inspect { x, y, reply } => {
                let _ = reply.send(crate::snapshot::inspect(&state.automation, x, y));
            }
            Request::Snapshot {
                target,
                opts,
                reply,
            } => {
                let result = state.snapshot(target, &opts);
                let _ = reply.send(result);
            }
            Request::Act {
                el,
                action,
                reply,
                scope,
            } => {
                let result = state.act(el, &action, scope);
                let _ = reply.send(result);
            }
            Request::Node { el, reply } => {
                let node = state.retained.get(&el).map(|r| r.node.clone());
                let _ = reply.send(node);
            }
            Request::Focus { reply } => {
                let _ = reply.send(state.live_focus());
            }
        }
    }
    state.events.clear(&state.automation);
    drop(state);
    drop(com);
}

/// A live element from the latest snapshot plus the node it was captured as.
struct RetainedElement {
    element: IUIAutomationElement,
    node: UiNode,
}

struct WorkerState {
    automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Same properties, for one element without its children.
    element_cache: IUIAutomationCacheRequest,
    /// Live elements of the most recent snapshot, keyed by element reference for actions.
    retained: HashMap<ElRef, RetainedElement>,
    retained_hwnd: isize,
    /// Keeps `eN` stable across snapshots of the same window.
    stable: crate::tree::StableRefs,
    /// UIA change-event registrations for the latest snapshot target.
    events: EventWatch,
}

impl WorkerState {
    fn new(changes: broadcast::Sender<UiChange>) -> Result<Self, UiaError> {
        let automation = create_automation()?;
        let cache = create_cache(&automation, TreeScope_Subtree)?;
        let element_cache = create_cache(&automation, TreeScope_Element)?;
        Ok(Self {
            automation,
            cache,
            element_cache,
            retained: HashMap::new(),
            retained_hwnd: 0,
            stable: crate::tree::StableRefs::default(),
            events: EventWatch::new(changes),
        })
    }

    fn snapshot(
        &mut self,
        target: SnapshotTarget,
        opts: &SnapshotOptions,
    ) -> Result<UiTree, UiaError> {
        let hwnd = resolve_hwnd(target)?;
        let started = Instant::now();
        let (mut tree, elements) = snapshot_window(&self.automation, &self.cache, hwnd, opts)?;
        self.stable.assign(tree.hwnd, &mut tree.nodes);
        tracing::debug!(
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            nodes = tree.nodes.len(),
            pid = tree.pid,
            "uia snapshot"
        );
        if let Some(Some(root)) = elements.first() {
            self.events.watch(&self.automation, hwnd.0 as isize, root);
        }
        // Keep the elements of the latest snapshot alive for element actions.
        self.retained_hwnd = tree.hwnd;
        self.retained = tree
            .nodes
            .iter()
            .cloned()
            .zip(elements)
            .filter_map(|(node, element)| {
                let el = node.el;
                element.map(|element| (el, RetainedElement { element, node }))
            })
            .collect();
        Ok(tree)
    }

    /// The foreground window and the element with the keyboard focus. The retained elements
    /// of the latest snapshot stay valid.
    fn live_focus(&self) -> LiveFocus {
        let Ok(hwnd) = resolve_hwnd(SnapshotTarget::Foreground) else {
            return LiveFocus::default();
        };
        let info = WindowInfo::from_hwnd(hwnd);
        LiveFocus {
            hwnd: hwnd.0 as isize,
            pid: info.pid,
            process_name: info.process_name,
            window_title: info.title,
            node: focused_node(&self.automation, &self.element_cache),
        }
    }

    fn act(
        &mut self,
        el: ElRef,
        action: &ElementAction,
        scope: Option<(isize, String, bool)>,
    ) -> Result<ActOutcome, UiaError> {
        if let Some((expected, app, drive)) = scope {
            let target = if drive {
                SnapshotTarget::Foreground
            } else {
                SnapshotTarget::Window(expected)
            };
            if !matches_private_window(
                self.retained_hwnd,
                expected,
                crate::private_target(target, Some(&app)),
            ) {
                return Ok(ActOutcome::Stale(action::StaleReason::IdentityChanged));
            }
        }
        let retained = self.retained.get(&el).ok_or(UiaError::UnknownElement(el))?;
        let _assisted = skynet_core::assist::begin();
        let outcome = action::perform(&retained.element, &retained.node, action)?;
        tracing::debug!(
            el = %el,
            action = action.name(),
            ?outcome,
            "uia act"
        );
        Ok(outcome)
    }
}

fn create_automation() -> Result<IUIAutomation, UiaError> {
    use windows::Win32::UI::Accessibility::IUIAutomation2;
    use windows::core::Interface;
    // SAFETY: both classes are registered in-process COM classes; no outer unknown is needed.
    let created = unsafe {
        CoCreateInstance::<_, IUIAutomation>(
            &CUIAutomation8,
            None::<&windows::core::IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
        .or_else(|_| {
            CoCreateInstance::<_, IUIAutomation>(
                &CUIAutomation,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
        })
    };
    let automation = created.map_err(|err| UiaError::CreateClient { code: err.code().0 })?;
    // UIA can otherwise activate the target just before calling a control
    // pattern. Only an explicit, gated Focus action should request focus.
    let client = automation
        .cast::<IUIAutomation2>()
        .map_err(|err| UiaError::Setup(err.to_string()))?;
    // SAFETY: the client belongs to this MTA and no elements have been queried yet.
    unsafe {
        client
            .SetAutoSetFocus(false)
            .and_then(|()| client.SetConnectionTimeout(CALL_TIMEOUT_MS))
            .and_then(|()| client.SetTransactionTimeout(CALL_TIMEOUT_MS))
    }
    .map_err(|err| UiaError::Setup(err.to_string()))?;
    Ok(automation)
}

fn create_cache(
    automation: &IUIAutomation,
    scope: TreeScope,
) -> Result<IUIAutomationCacheRequest, UiaError> {
    let setup = |err: windows::core::Error| UiaError::Setup(err.to_string());
    // SAFETY: `automation` is a live IUIAutomation on this thread; all calls configure a new
    // cache request before it is used.
    unsafe {
        let cache = automation.CreateCacheRequest().map_err(setup)?;
        cache.SetTreeScope(scope).map_err(setup)?;
        cache
            .SetAutomationElementMode(AutomationElementMode_Full)
            .map_err(setup)?;
        let condition = automation.ControlViewCondition().map_err(setup)?;
        cache.SetTreeFilter(&condition).map_err(setup)?;
        for property in CACHED_PROPERTIES {
            cache.AddProperty(property).map_err(setup)?;
        }
        Ok(cache)
    }
}

fn matches_private_window(retained: isize, expected: isize, live: Option<SnapshotTarget>) -> bool {
    expected != 0 && retained == expected && live == Some(SnapshotTarget::Window(expected))
}

#[cfg(test)]
mod private_tests {
    use super::*;

    #[test]
    fn requires_same_observed_retained_and_live_window() {
        let live = Some(SnapshotTarget::Window(3));
        assert!(matches_private_window(3, 3, live));
        assert!(!matches_private_window(3, 3, None));
        assert!(!matches_private_window(
            3,
            3,
            Some(SnapshotTarget::Window(4))
        ));
        assert!(!matches_private_window(4, 3, live));
        assert!(!matches_private_window(
            0,
            0,
            Some(SnapshotTarget::Window(0))
        ));
    }
}
