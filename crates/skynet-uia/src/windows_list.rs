//! The windows a person could switch to, for the `switch` action. Titles stay on this
//! computer: they are only compared here and shown to the person who is asked.

use skynet_core::traits::LiveFocus;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, IsWindowVisible,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use crate::win::WindowInfo;

/// Open windows with a title, front-most first, without Skynet's own and without the desktop.
#[must_use]
pub fn open_windows() -> Vec<LiveFocus> {
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only runs during this call and `handles` outlives it.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut handles as isize)) };
    handles
        .into_iter()
        .filter_map(|raw| {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            if !can_switch_to(hwnd) {
                return None;
            }
            let info = WindowInfo::from_hwnd(hwnd);
            let usable = info.pid != 0
                && info.pid != std::process::id()
                && !info.title.trim().is_empty()
                && !matches!(info.class_name.as_str(), "Progman" | "WorkerW");
            usable.then_some(LiveFocus {
                hwnd: raw,
                pid: info.pid,
                process_name: info.process_name,
                window_title: info.title,
                node: None,
            })
        })
        .collect()
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the exclusive pointer `open_windows` passed for this enumeration.
    let handles = unsafe { &mut *(data.0 as *mut Vec<isize>) };
    handles.push(hwnd.0 as isize);
    BOOL(1)
}

/// The windows Alt+Tab offers: visible, not hidden by Windows, no tool windows.
fn can_switch_to(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: queries on an enumerated handle; a stale one only yields an error or zero, and
    // the attribute is written into a buffer of the size passed along.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.0.is_null())
        {
            return false;
        }
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4),
        );
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let hidden = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        cloaked == 0 && style & hidden == 0
    }
}

/// The front-most window that has every word of `name` at the start of a word of its title
/// or program, and how many others do too.
#[must_use]
pub fn pick_window(name: &str, windows: Vec<LiveFocus>) -> Option<(LiveFocus, usize)> {
    let wanted = words(name);
    if wanted
        .iter()
        .map(|word| word.chars().count())
        .sum::<usize>()
        < 2
    {
        return None;
    }
    let mut fitting = windows.into_iter().filter(|window| {
        let program = window
            .process_name
            .rsplit_once('.')
            .map_or(window.process_name.as_str(), |(stem, _)| stem);
        let mut have = words(&window.window_title);
        have.extend(words(program));
        wanted
            .iter()
            .all(|word| have.iter().any(|h| h.starts_with(word.as_str())))
    });
    let first = fitting.next()?;
    Some((first, fitting.count()))
}

/// Lowercase words; Turkish dotted and dotless i count as the same letter.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace("i\u{307}", "i")
        .replace('ı', "i")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(hwnd: isize, process: &str, title: &str) -> LiveFocus {
        LiveFocus {
            hwnd,
            pid: 1,
            process_name: process.to_owned(),
            window_title: title.to_owned(),
            node: None,
        }
    }

    #[test]
    fn windows_are_found_by_program_or_title_words() {
        let open = || {
            vec![
                window(1, "chrome.exe", "Gelen Kutusu - Google Chrome"),
                window(2, "notepad.exe", "ALIŞVERİŞ LİSTESİ.txt - Not Defteri"),
                window(3, "chrome.exe", "GitHub - Google Chrome"),
            ]
        };
        let pick = |name: &str| pick_window(name, open()).map(|(w, others)| (w.hwnd, others));
        assert_eq!(pick("Chrome"), Some((1, 1)), "the front one first");
        assert_eq!(pick("github chrome"), Some((3, 0)));
        assert_eq!(pick("alışveriş listesi"), Some((2, 0)));
        assert_eq!(pick("Notepad"), Some((2, 0)));
        for none in ["", "c", "Word", "kutu chrome github", "otepad"] {
            assert_eq!(pick(none), None, "{none}");
        }
    }

    #[test]
    #[ignore = "reads the names of the real open windows"]
    fn lists_real_windows_without_the_own_process() {
        let open = open_windows();
        assert!(open.iter().all(|w| w.pid != std::process::id()));
        println!("{} windows", open.len());
    }
}
