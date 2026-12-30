//! Where real input lands: the foreground window for keys, the window under the pointer for
//! clicks. Drive mode checks this right before sending input, because another window may
//! have come to the front since the action was planned.

use std::ffi::c_void;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GA_ROOT, GA_ROOTOWNER, GetAncestor, GetForegroundWindow,
    GetWindowThreadProcessId, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    WindowFromPoint,
};

use skynet_core::ir::Point;

/// How long a window may take to come to the front.
const RAISE_WAIT: Duration = Duration::from_millis(500);
const RAISE_POLL: Duration = Duration::from_millis(10);

fn handle(hwnd: isize) -> HWND {
    HWND(hwnd as *mut c_void)
}

fn root_owner(hwnd: HWND) -> isize {
    // SAFETY: GetAncestor only reads window relationships; a stale handle yields null.
    unsafe { GetAncestor(hwnd, GA_ROOTOWNER) }.0 as isize
}

fn pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: reads the owner of a window handle through a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    pid
}

/// Whether keys sent now reach `hwnd`: it, or a dialog that belongs to it, is in front.
#[must_use]
pub fn keys_reach(hwnd: isize) -> bool {
    // SAFETY: takes no arguments and returns null when there is no foreground window.
    let front = unsafe { GetForegroundWindow() };
    if front.0.is_null() || hwnd == 0 {
        return false;
    }
    front.0 as isize == hwnd || {
        let owner = root_owner(front);
        owner != 0 && owner == root_owner(handle(hwnd))
    }
}

/// Whether a click at `point` reaches `hwnd` or a menu, popup or dialog of its program.
#[must_use]
pub fn click_reaches(hwnd: isize, point: Point) -> bool {
    // SAFETY: both calls only query the window at a point passed by value.
    let top = unsafe {
        GetAncestor(
            WindowFromPoint(POINT {
                x: point.x,
                y: point.y,
            }),
            GA_ROOT,
        )
    };
    if top.0.is_null() || hwnd == 0 {
        return false;
    }
    let target = handle(hwnd);
    if root_owner(top) == root_owner(target) {
        return true;
    }
    let owner = pid(top);
    owner != 0 && owner == pid(target)
}

/// Brings `hwnd` to the front and waits until it is there; `false` when Windows refuses.
/// Meant for a window the person chose: at the start of a Drive task, or an approved `switch`.
#[must_use]
pub fn bring_to_front(hwnd: isize) -> bool {
    if keys_reach(hwnd) {
        return true;
    }
    let target = handle(hwnd);
    // SAFETY: window queries and activation requests on a handle; a stale one does nothing.
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        // Windows lets only the program in front hand over the foreground. The person asked
        // for this window, so join the front thread's input for the length of the request.
        let own = GetCurrentThreadId();
        let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let joined = front != 0 && front != own && AttachThreadInput(own, front, true).as_bool();
        let _ = SetForegroundWindow(target);
        let _ = BringWindowToTop(target);
        if joined {
            let _ = AttachThreadInput(own, front, false);
        }
    }
    let deadline = Instant::now() + RAISE_WAIT;
    while !keys_reach(hwnd) {
        if Instant::now() >= deadline {
            return false;
        }
        sleep(RAISE_POLL);
    }
    true
}
