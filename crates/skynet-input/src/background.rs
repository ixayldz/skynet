//! Background-mode pixel input with posted window messages (`docs/05-WINDOWS-PLATFORM.md` §3).
//!
//! Posting `WM_LBUTTONDOWN/UP` or `WM_CHAR` to a window does not move the pointer or steal
//! focus. Classic Win32 controls handle these messages; modern UI stacks (Chromium, UWP/
//! WinUI, WPF, DirectUI) read real input instead and ignore them, so those are refused with
//! a reason and the planner should use an element action instead.

use std::ffi::c_void;

use skynet_core::ir::{Key, MouseButton, Point};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetGUIThreadInfo, GetWindowThreadProcessId,
    PostMessageW, WM_CHAR, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WindowFromPoint,
};

/// `wParam` flags of button messages (`MK_LBUTTON`, `MK_RBUTTON`, `MK_MBUTTON` in WinUser.h).
const MK_LBUTTON: usize = 0x0001;
const MK_RBUTTON: usize = 0x0002;
const MK_MBUTTON: usize = 0x0010;

/// Edit control messages (WinUser.h): select a range, scroll to the caret.
const EM_SETSEL: u32 = 0x00B1;
const EM_SCROLLCARET: u32 = 0x00B7;

/// Window class prefixes of UI stacks that ignore posted mouse/keyboard messages.
const MODERN_CLASS_PREFIXES: [&str; 11] = [
    "Chrome_",
    "Windows.UI.",
    "ApplicationFrame",
    "MozillaWindowClass",
    "HwndWrapper",
    "WinUIDesktopWin32WindowClass",
    "Microsoft.UI.",
    "DirectUIHWND",
    "CtrlNotifySink",
    "XAML",
    "Intermediate D3D Window",
];

/// True for window classes that handle posted input messages (classic Win32 controls).
#[must_use]
pub fn is_classic_class(class_name: &str) -> bool {
    !class_name.is_empty()
        && !MODERN_CLASS_PREFIXES
            .iter()
            .any(|prefix| class_name.starts_with(prefix))
}

/// Packs client coordinates into an `LPARAM` like `MAKELPARAM(x, y)`.
#[must_use]
pub fn make_lparam(x: i32, y: i32) -> isize {
    // Each coordinate is a signed 16-bit value in its half of the low 32 bits.
    #[allow(clippy::cast_sign_loss)]
    let packed = ((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF);
    packed as isize
}

/// Clicks at a physical screen point by posting button messages to the window under it.
///
/// `top` restricts the click to that top-level window.
///
/// # Errors
/// Returns a plain-language refusal when nothing suitable is under the point or the window
/// is not a classic Win32 control.
pub fn post_click(
    screen: Point,
    button: MouseButton,
    count: u8,
    top: Option<isize>,
) -> Result<(), String> {
    let point = POINT {
        x: screen.x,
        y: screen.y,
    };
    // SAFETY: WindowFromPoint only reads the point.
    let hwnd = unsafe { WindowFromPoint(point) };
    if hwnd.0.is_null() {
        return Err("no window is under that point".to_owned());
    }
    check_target(hwnd, top)?;
    let mut client = point;
    // SAFETY: `hwnd` is a window and `client` a valid in/out point.
    if !unsafe { ScreenToClient(hwnd, &raw mut client) }.as_bool() {
        return Err("could not map the point into the window".to_owned());
    }
    let lparam = LPARAM(make_lparam(client.x, client.y));
    let (down, up, dbl, mk) = match button {
        MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
        MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
        MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, MK_MBUTTON),
    };
    let held = WPARAM(mk);
    for index in 0..count.max(1) {
        // The second press of a double click is a DBLCLK message, as Windows would send it.
        let press = if index == 1 { dbl } else { down };
        post(hwnd, press, held, lparam)?;
        post(hwnd, up, WPARAM(0), lparam)?;
    }
    Ok(())
}

/// Types text into the focused control of `top`'s thread by posting `WM_CHAR` messages.
///
/// # Errors
/// Returns a plain-language refusal when no classic control has the keyboard focus.
pub fn post_text(top: isize, text: &str) -> Result<(), String> {
    let focus = focused_control(top)?;
    for unit in text_units(text) {
        post(focus, WM_CHAR, WPARAM(usize::from(unit)), LPARAM(1))?;
    }
    Ok(())
}

/// The selection a caret shortcut makes in an edit control, as the arguments of `EM_SETSEL`:
/// `ctrl+end`, `ctrl+home` and `ctrl+a`. Positions after the text mean its end.
fn caret_range(chord: &[Key]) -> Option<(usize, isize)> {
    const AFTER_ALL: i32 = i32::MAX;
    match chord {
        [Key::Ctrl, Key::End] => Some((AFTER_ALL.unsigned_abs() as usize, AFTER_ALL as isize)),
        [Key::Ctrl, Key::Home] => Some((0, 0)),
        [Key::Ctrl, Key::Char('a' | 'A')] => Some((0, -1)),
        _ => None,
    }
}

/// Moves the caret of the focused edit control of `top`'s thread like the shortcut would.
///
/// # Errors
/// Returns a plain-language refusal for other shortcuts and other controls.
pub fn post_caret(top: isize, chord: &[Key]) -> Result<(), String> {
    let (from, to) =
        caret_range(chord).ok_or_else(|| "this shortcut needs Drive mode".to_owned())?;
    let focus = focused_control(top)?;
    let class = class_name(focus);
    let name = class.to_ascii_lowercase();
    if name != "edit" && !name.starts_with("richedit") {
        return Err(format!(
            "needs Drive mode: the focused `{class}` is not a plain text field"
        ));
    }
    post(focus, EM_SETSEL, WPARAM(from), LPARAM(to))?;
    post(focus, EM_SCROLLCARET, WPARAM(0), LPARAM(0))
}

/// The classic control that has the keyboard focus in the window `top`.
fn focused_control(top: isize) -> Result<HWND, String> {
    let top_hwnd = HWND(top as *mut c_void);
    // SAFETY: reads the thread id of a window handle; a stale handle yields 0.
    let thread = unsafe { GetWindowThreadProcessId(top_hwnd, None) };
    if thread == 0 {
        return Err("the target window is gone".to_owned());
    }
    let mut info = GUITHREADINFO {
        cbSize: u32::try_from(std::mem::size_of::<GUITHREADINFO>()).unwrap_or(0),
        ..GUITHREADINFO::default()
    };
    // SAFETY: `info` is a valid GUITHREADINFO with cbSize set.
    unsafe { GetGUIThreadInfo(thread, &raw mut info) }
        .map_err(|_| "could not find the focused control".to_owned())?;
    let focus = info.hwndFocus;
    if focus.0.is_null() {
        return Err("no control in the target window has the keyboard focus".to_owned());
    }
    check_target(focus, Some(top))?;
    Ok(focus)
}

/// UTF-16 units to post as `WM_CHAR`; `\n` becomes `\r` (what Enter produces).
#[must_use]
pub fn text_units(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .map(|unit| {
            if unit == u16::from(b'\n') {
                u16::from(b'\r')
            } else {
                unit
            }
        })
        .collect()
}

fn check_target(hwnd: HWND, top: Option<isize>) -> Result<(), String> {
    if let Some(top) = top {
        // SAFETY: GetAncestor only reads window relationships.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if root.0 as isize != top {
            return Err("that point is not on the target window".to_owned());
        }
    }
    let class = class_name(hwnd);
    if is_classic_class(&class) {
        Ok(())
    } else {
        Err(format!(
            "needs Drive mode: `{class}` windows ignore background input; use an element action"
        ))
    }
}

fn post(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Result<(), String> {
    // SAFETY: posting a message only queues it for the target thread.
    unsafe { PostMessageW(Some(hwnd), msg, wparam, lparam) }
        .map_err(|err| format!("could not post input to the window ({err})"))
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer is valid for its full length.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    let len = usize::try_from(len).unwrap_or(0).min(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_and_modern_classes() {
        for classic in [
            "Edit",
            "Button",
            "RichEdit50W",
            "Notepad",
            "Window Class",
            "SysListView32",
        ] {
            assert!(is_classic_class(classic), "{classic}");
        }
        for modern in [
            "Chrome_WidgetWin_1",
            "Chrome_RenderWidgetHostHWND",
            "Windows.UI.Core.CoreWindow",
            "ApplicationFrameWindow",
            "HwndWrapper[App;;abc]",
            "DirectUIHWND",
            "",
        ] {
            assert!(!is_classic_class(modern), "{modern}");
        }
    }

    #[test]
    fn lparam_packs_signed_coordinates() {
        assert_eq!(make_lparam(10, 20), (20 << 16) | 10);
        assert_eq!(make_lparam(-1, 0), 0xFFFF);
        assert_eq!(make_lparam(0, -1), 0xFFFF_0000_u32 as isize);
    }

    #[test]
    fn only_caret_shortcuts_are_translated() {
        assert_eq!(caret_range(&[Key::Ctrl, Key::Home]), Some((0, 0)));
        assert_eq!(caret_range(&[Key::Ctrl, Key::Char('a')]), Some((0, -1)));
        let (from, to) = caret_range(&[Key::Ctrl, Key::End]).unwrap();
        assert!(from > 1_000_000 && to > 1_000_000);
        for chord in [
            &[Key::Ctrl, Key::Char('s')][..],
            &[Key::End],
            &[Key::Ctrl, Key::Shift, Key::End],
        ] {
            assert_eq!(caret_range(chord), None, "{chord:?}");
        }
    }

    #[test]
    fn newlines_become_carriage_returns() {
        assert_eq!(text_units("a\nb"), vec![97, 13, 98]);
        assert_eq!(text_units("ğ"), vec![0x011F]);
        assert_eq!(text_units("😀").len(), 2);
    }
}
