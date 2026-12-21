//! UIA change events for the settle detector (`docs/05-WINDOWS-PLATFORM.md` §2 Events).
//!
//! One COM object implements the four handler interfaces. Handlers run on UIA's own
//! threads and **only** publish a small [`UiChange`] on a broadcast channel; they never call
//! back into UI Automation.

use skynet_core::traits::{UiChange, UiChangeKind};
use tokio::sync::broadcast;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler, IUIAutomationEventHandler_Impl,
    IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl,
    IUIAutomationPropertyChangedEventHandler, IUIAutomationPropertyChangedEventHandler_Impl,
    IUIAutomationStructureChangedEventHandler, IUIAutomationStructureChangedEventHandler_Impl,
    StructureChangeType, TreeScope_Children, TreeScope_Subtree, UIA_EVENT_ID,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ScrollHorizontalScrollPercentPropertyId, UIA_ScrollVerticalScrollPercentPropertyId,
    UIA_ToggleToggleStatePropertyId, UIA_ValueValuePropertyId, UIA_Window_WindowOpenedEventId,
};
use windows::core::{IUnknown, Interface, Ref, implement};

#[implement(
    IUIAutomationFocusChangedEventHandler,
    IUIAutomationStructureChangedEventHandler,
    IUIAutomationPropertyChangedEventHandler,
    IUIAutomationEventHandler
)]
struct ChangeHandler {
    tx: broadcast::Sender<UiChange>,
}

impl ChangeHandler {
    fn publish(&self, kind: UiChangeKind) {
        let _ = self.tx.send(UiChange::new(kind));
    }
}

impl IUIAutomationFocusChangedEventHandler_Impl for ChangeHandler_Impl {
    fn HandleFocusChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
    ) -> windows::core::Result<()> {
        self.publish(UiChangeKind::FocusChanged);
        Ok(())
    }
}

impl IUIAutomationStructureChangedEventHandler_Impl for ChangeHandler_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        _change: StructureChangeType,
        _runtime_id: *const SAFEARRAY,
    ) -> windows::core::Result<()> {
        self.publish(UiChangeKind::StructureChanged);
        Ok(())
    }
}

impl IUIAutomationPropertyChangedEventHandler_Impl for ChangeHandler_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        _property: UIA_PROPERTY_ID,
        _value: &VARIANT,
    ) -> windows::core::Result<()> {
        self.publish(UiChangeKind::PropertyChanged);
        Ok(())
    }
}

impl IUIAutomationEventHandler_Impl for ChangeHandler_Impl {
    fn HandleAutomationEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        event: UIA_EVENT_ID,
    ) -> windows::core::Result<()> {
        if event == UIA_Window_WindowOpenedEventId {
            self.publish(UiChangeKind::WindowOpened);
        } else {
            self.publish(UiChangeKind::Other);
        }
        Ok(())
    }
}

/// Properties whose changes count for settling.
const WATCHED_PROPERTIES: [UIA_PROPERTY_ID; 6] = [
    UIA_NamePropertyId,
    UIA_ValueValuePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ScrollHorizontalScrollPercentPropertyId,
    UIA_ScrollVerticalScrollPercentPropertyId,
];

/// Event registrations for one target window; re-registered when the target changes.
pub(crate) struct EventWatch {
    target: Option<isize>,
    handler: IUnknown,
}

impl EventWatch {
    pub(crate) fn new(tx: broadcast::Sender<UiChange>) -> Self {
        Self {
            target: None,
            handler: ChangeHandler { tx }.into(),
        }
    }

    /// Watches `element` (the snapshot root of `hwnd`), unless it is already watched.
    pub(crate) fn watch(
        &mut self,
        automation: &IUIAutomation,
        hwnd: isize,
        element: &IUIAutomationElement,
    ) {
        if self.target == Some(hwnd) {
            return;
        }
        if let Err(err) = self.register(automation, element) {
            tracing::debug!(
                code = format!("{:#010x}", err.code().0),
                "could not register UIA events"
            );
            // SAFETY: removing handlers registered by this client on this thread.
            let _ = unsafe { automation.RemoveAllEventHandlers() };
            self.target = None;
            return;
        }
        self.target = Some(hwnd);
    }

    fn register(
        &self,
        automation: &IUIAutomation,
        element: &IUIAutomationElement,
    ) -> windows::core::Result<()> {
        let focus: IUIAutomationFocusChangedEventHandler = self.handler.cast()?;
        let structure: IUIAutomationStructureChangedEventHandler = self.handler.cast()?;
        let property: IUIAutomationPropertyChangedEventHandler = self.handler.cast()?;
        let automation_event: IUIAutomationEventHandler = self.handler.cast()?;
        // SAFETY: all objects are live on this (the UIA) thread; the handlers only publish
        // to a channel and never call UIA.
        unsafe {
            automation.RemoveAllEventHandlers()?;
            automation.AddFocusChangedEventHandler(None, &focus)?;
            automation.AddStructureChangedEventHandler(
                element,
                TreeScope_Subtree,
                None,
                &structure,
            )?;
            automation.AddPropertyChangedEventHandlerNativeArray(
                element,
                TreeScope_Subtree,
                None,
                &property,
                &WATCHED_PROPERTIES,
            )?;
            let root = automation.GetRootElement()?;
            automation.AddAutomationEventHandler(
                UIA_Window_WindowOpenedEventId,
                &root,
                TreeScope_Children,
                None,
                &automation_event,
            )?;
        }
        Ok(())
    }

    /// Removes every registration (shutdown).
    pub(crate) fn clear(&mut self, automation: &IUIAutomation) {
        // SAFETY: removing handlers registered by this client on this thread.
        let _ = unsafe { automation.RemoveAllEventHandlers() };
        self.target = None;
    }
}
