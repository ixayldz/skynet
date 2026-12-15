//! Canonical lowercase names for UI Automation control type ids.

/// Maps a `UIA_CONTROLTYPE_ID` value to the lowercase name used in observations.
///
/// The ids are the standard `UIA_*ControlTypeId` values from `UIAutomationClient.h`.
pub(crate) fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "button",
        50001 => "calendar",
        50002 => "checkbox",
        50003 => "combobox",
        50004 => "edit",
        50005 => "hyperlink",
        50006 => "image",
        50007 => "listitem",
        50008 => "list",
        50009 => "menu",
        50010 => "menubar",
        50011 => "menuitem",
        50012 => "progressbar",
        50013 => "radiobutton",
        50014 => "scrollbar",
        50015 => "slider",
        50016 => "spinner",
        50017 => "statusbar",
        50018 => "tab",
        50019 => "tabitem",
        50020 => "text",
        50021 => "toolbar",
        50022 => "tooltip",
        50023 => "tree",
        50024 => "treeitem",
        50025 => "custom",
        50026 => "group",
        50027 => "thumb",
        50028 => "datagrid",
        50029 => "dataitem",
        50030 => "document",
        50031 => "splitbutton",
        50032 => "window",
        50033 => "pane",
        50034 => "header",
        50035 => "headeritem",
        50036 => "table",
        50037 => "titlebar",
        50038 => "separator",
        50039 => "semanticzoom",
        50040 => "appbar",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Accessibility::{
        UIA_ButtonControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
        UIA_GroupControlTypeId, UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId,
        UIA_MenuItemControlTypeId, UIA_PaneControlTypeId, UIA_WindowControlTypeId,
    };

    #[test]
    fn maps_standard_control_type_ids() {
        assert_eq!(control_type_name(UIA_ButtonControlTypeId.0), "button");
        assert_eq!(control_type_name(UIA_EditControlTypeId.0), "edit");
        assert_eq!(control_type_name(UIA_DocumentControlTypeId.0), "document");
        assert_eq!(control_type_name(UIA_WindowControlTypeId.0), "window");
        assert_eq!(control_type_name(UIA_PaneControlTypeId.0), "pane");
        assert_eq!(control_type_name(UIA_GroupControlTypeId.0), "group");
        assert_eq!(control_type_name(UIA_MenuBarControlTypeId.0), "menubar");
        assert_eq!(control_type_name(UIA_MenuItemControlTypeId.0), "menuitem");
        assert_eq!(control_type_name(UIA_ListItemControlTypeId.0), "listitem");
    }

    #[test]
    fn unknown_ids_fall_back_to_unknown() {
        assert_eq!(control_type_name(0), "unknown");
        assert_eq!(control_type_name(99999), "unknown");
    }
}
