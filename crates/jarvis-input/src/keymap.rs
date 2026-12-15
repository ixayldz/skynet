//! Mapping from [`Key`] values to Windows virtual-key codes.

use jarvis_core::ir::Key;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP, VkKeyScanW,
};

use crate::error::InputError;

/// A virtual-key code plus whether the key needs `KEYEVENTF_EXTENDEDKEY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VkKey {
    pub(crate) vk: VIRTUAL_KEY,
    pub(crate) extended: bool,
}

/// Maps a key to its virtual-key code and extended flag.
pub(crate) fn virtual_key(key: Key) -> Result<VkKey, InputError> {
    let (vk, extended) = match key {
        Key::Char(c) => (char_vk(c)?, false),
        Key::Ctrl => (VK_CONTROL, false),
        Key::Shift => (VK_SHIFT, false),
        Key::Alt => (VK_MENU, false),
        Key::Win => (VK_LWIN, true),
        Key::Enter => (VK_RETURN, false),
        Key::Esc => (VK_ESCAPE, false),
        Key::Tab => (VK_TAB, false),
        Key::Backspace => (VK_BACK, false),
        Key::Delete => (VK_DELETE, true),
        Key::Home => (VK_HOME, true),
        Key::End => (VK_END, true),
        Key::PageUp => (VK_PRIOR, true),
        Key::PageDown => (VK_NEXT, true),
        Key::Up => (VK_UP, true),
        Key::Down => (VK_DOWN, true),
        Key::Left => (VK_LEFT, true),
        Key::Right => (VK_RIGHT, true),
        Key::Space => (VK_SPACE, false),
        Key::Insert => (VK_INSERT, true),
        _ => (
            function_vk(key).ok_or(InputError::UnsupportedKey(key))?,
            false,
        ),
    };
    Ok(VkKey { vk, extended })
}

fn char_vk(c: char) -> Result<VIRTUAL_KEY, InputError> {
    let code = u32::from(c);
    if code > 0xFFFF {
        return Err(InputError::UnsupportedKey(Key::Char(c)));
    }
    // SAFETY: VkKeyScanW only inspects the current keyboard layout; the character is a BMP scalar.
    let scan = unsafe { VkKeyScanW(u16::try_from(code).unwrap_or(0)) };
    if scan == -1 {
        return Err(InputError::UnsupportedKey(Key::Char(c)));
    }
    Ok(VIRTUAL_KEY((scan as u16) & 0x00FF))
}

fn function_vk(key: Key) -> Option<VIRTUAL_KEY> {
    let offset = match key {
        Key::F1 => 0,
        Key::F2 => 1,
        Key::F3 => 2,
        Key::F4 => 3,
        Key::F5 => 4,
        Key::F6 => 5,
        Key::F7 => 6,
        Key::F8 => 7,
        Key::F9 => 8,
        Key::F10 => 9,
        Key::F11 => 10,
        Key::F12 => 11,
        Key::F13 => 12,
        Key::F14 => 13,
        Key::F15 => 14,
        Key::F16 => 15,
        Key::F17 => 16,
        Key::F18 => 17,
        Key::F19 => 18,
        Key::F20 => 19,
        Key::F21 => 20,
        Key::F22 => 21,
        Key::F23 => 22,
        Key::F24 => 23,
        _ => return None,
    };
    Some(VIRTUAL_KEY(VK_F1.0 + offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(key: Key) -> VkKey {
        virtual_key(key).unwrap()
    }

    #[test]
    fn maps_named_keys_to_virtual_keys() {
        assert_eq!(mapped(Key::Enter).vk, VK_RETURN);
        assert_eq!(mapped(Key::Esc).vk, VK_ESCAPE);
        assert_eq!(mapped(Key::Tab).vk, VK_TAB);
        assert_eq!(mapped(Key::Space).vk, VK_SPACE);
        assert_eq!(mapped(Key::Ctrl).vk, VK_CONTROL);
        assert_eq!(mapped(Key::Shift).vk, VK_SHIFT);
        assert_eq!(mapped(Key::Alt).vk, VK_MENU);
    }

    #[test]
    fn marks_navigation_keys_as_extended() {
        for key in [
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::Insert,
            Key::Delete,
            Key::Win,
        ] {
            assert!(mapped(key).extended, "{key:?} should be extended");
        }
        for key in [Key::Enter, Key::Tab, Key::Esc, Key::Backspace, Key::Space] {
            assert!(!mapped(key).extended, "{key:?} should not be extended");
        }
    }

    #[test]
    fn maps_function_keys() {
        assert_eq!(mapped(Key::F1).vk, VK_F1);
        assert_eq!(mapped(Key::F12).vk, VIRTUAL_KEY(VK_F1.0 + 11));
        assert_eq!(mapped(Key::F24).vk, VIRTUAL_KEY(VK_F1.0 + 23));
    }

    #[test]
    fn maps_ascii_characters_through_the_active_layout() {
        assert_eq!(mapped(Key::Char('a')).vk, VIRTUAL_KEY(0x41));
        assert_eq!(mapped(Key::Char('7')).vk, VIRTUAL_KEY(0x37));
    }
}
