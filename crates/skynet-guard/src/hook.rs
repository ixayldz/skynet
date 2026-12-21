//! Dedicated low-level hook thread, its message loop, callbacks and watchdog.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering,
};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use skynet_core::ir::MouseButton;
use tokio::sync::broadcast;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER,
};

use crate::classify::{InputSource, classify_keyboard, classify_mouse};
use crate::kill::{KillDetector, KillSwitch};
use crate::liveness::hooks_look_dead;
use crate::ptt::{PttHotkey, PttState};
use crate::tolerance::exceeds_tolerance;
use crate::{GuardEvent, GuardStatus};

/// Heartbeat timer interval on the hook thread.
const HEARTBEAT_INTERVAL_MS: u32 = 500;
/// Watchdog check interval.
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(2);
/// A heartbeat older than this is considered stale.
const STALE_MS: u64 = 2000;
/// How long the watchdog waits for a reinstall acknowledgement.
const REINSTALL_WAIT: Duration = Duration::from_secs(1);
/// Polling step while waiting for the acknowledgement.
const WATCHDOG_POLL: Duration = Duration::from_millis(25);
/// Timer id chosen by the system (0 lets `SetTimer` pick one).
const NO_TIME: u64 = u64::MAX;
const MSG_REINSTALL: u32 = WM_APP + 1;
const MSG_STOP: u32 = WM_APP + 2;

/// Context shared by the hook callbacks, the hook thread and the watchdog.
pub(crate) struct HookContext {
    events: broadcast::Sender<GuardEvent>,
    kill: Arc<KillSwitch>,
    tolerance_px: i32,
    hotkey: PttHotkey,
    started: Instant,
    heartbeat_ms: AtomicU64,
    last_esc_ms: AtomicU64,
    /// Esc is currently held down; auto-repeat key-downs are not new presses.
    esc_held: AtomicBool,
    /// `GetTickCount` time of the newest event any hook callback received.
    last_hook_event_ms: AtomicU32,
    ptt_bits: AtomicU8,
    last_pt_x: AtomicI32,
    last_pt_y: AtomicI32,
    have_last_pt: AtomicBool,
    accum_x: AtomicI32,
    accum_y: AtomicI32,
}

impl HookContext {
    pub(crate) fn new(
        events: broadcast::Sender<GuardEvent>,
        kill: Arc<KillSwitch>,
        tolerance_px: i32,
        hotkey: PttHotkey,
    ) -> Self {
        Self {
            events,
            kill,
            tolerance_px,
            hotkey,
            started: Instant::now(),
            heartbeat_ms: AtomicU64::new(0),
            last_esc_ms: AtomicU64::new(NO_TIME),
            esc_held: AtomicBool::new(false),
            last_hook_event_ms: AtomicU32::new(0),
            ptt_bits: AtomicU8::new(0),
            last_pt_x: AtomicI32::new(0),
            last_pt_y: AtomicI32::new(0),
            have_last_pt: AtomicBool::new(false),
            accum_x: AtomicI32::new(0),
            accum_y: AtomicI32::new(0),
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<GuardEvent> {
        self.events.subscribe()
    }

    pub(crate) fn kill_switch(&self) -> Arc<KillSwitch> {
        Arc::clone(&self.kill)
    }

    fn reset_move(&self) {
        self.accum_x.store(0, Ordering::Relaxed);
        self.accum_y.store(0, Ordering::Relaxed);
    }

    /// Sets the kill flag and broadcasts [`GuardEvent::Kill`] the first time only.
    pub(crate) fn trigger_kill(&self) {
        if self.kill.trigger() {
            let _ = self.events.send(GuardEvent::Kill);
        }
    }

    fn publish(&self, event: GuardEvent) {
        let _ = self.events.send(event);
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn touch_heartbeat(&self) {
        self.heartbeat_ms
            .store(self.elapsed_ms(), Ordering::Relaxed);
    }

    pub(crate) fn heartbeat_ms(&self) -> u64 {
        self.heartbeat_ms.load(Ordering::Relaxed)
    }

    /// Treats "now" as the newest hook event, e.g. right after (re)installing the hooks.
    fn mark_hooks_fresh(&self) {
        // SAFETY: GetTickCount has no preconditions.
        let now = unsafe { GetTickCount() };
        self.last_hook_event_ms.store(now, Ordering::Relaxed);
    }

    /// True when Windows saw user input that our hooks never received (see `liveness`).
    fn hooks_seem_dead(&self) -> bool {
        let mut info = LASTINPUTINFO {
            cbSize: u32::try_from(std::mem::size_of::<LASTINPUTINFO>()).unwrap_or(8),
            dwTime: 0,
        };
        // SAFETY: `info` is a valid LASTINPUTINFO with cbSize set.
        if !unsafe { GetLastInputInfo(&raw mut info) }.as_bool() {
            return false;
        }
        // SAFETY: GetTickCount has no preconditions.
        let now = unsafe { GetTickCount() };
        hooks_look_dead(
            info.dwTime,
            self.last_hook_event_ms.load(Ordering::Relaxed),
            now,
        )
    }

    fn set_last_pt(&self, x: i32, y: i32) {
        self.last_pt_x.store(x, Ordering::Relaxed);
        self.last_pt_y.store(y, Ordering::Relaxed);
        self.have_last_pt.store(true, Ordering::Relaxed);
    }

    fn track_cursor(&self, pt: POINT) -> (i32, i32) {
        if !self.have_last_pt.swap(true, Ordering::Relaxed) {
            self.last_pt_x.store(pt.x, Ordering::Relaxed);
            self.last_pt_y.store(pt.y, Ordering::Relaxed);
            return (0, 0);
        }
        let last_x = self.last_pt_x.swap(pt.x, Ordering::Relaxed);
        let last_y = self.last_pt_y.swap(pt.y, Ordering::Relaxed);
        (pt.x.saturating_sub(last_x), pt.y.saturating_sub(last_y))
    }

    /// Processes one user keyboard hook event; returns `true` when it must be swallowed.
    fn on_keyboard(&self, wparam: WPARAM, kb: &KBDLLHOOKSTRUCT) -> bool {
        self.last_hook_event_ms.store(kb.time, Ordering::Relaxed);
        // Esc always counts, so the kill switch works during automation calls too.
        let assisted = kb.vkCode != u32::from(VK_ESCAPE.0) && skynet_core::assist::active();
        if classify_keyboard(kb.flags.0, kb.dwExtraInfo, false) == InputSource::Ours {
            // Skynet is acting; movement before this point no longer counts as user input.
            self.reset_move();
            return false;
        }
        let message = u32::try_from(wparam.0).unwrap_or(0);
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;
        if !down && !up {
            return false;
        }
        let vk = u16::try_from(kb.vkCode).unwrap_or(0);
        if classify_keyboard(kb.flags.0, kb.dwExtraInfo, assisted) == InputSource::Ours {
            self.reset_move();
            // UI Automation never presses the talk hotkey. An on-screen keyboard or a remote
            // desktop does, also while Skynet works and waits for a spoken yes.
            return self.on_hotkey(vk, down);
        }
        let mut kills = false;
        let is_escape = vk == VK_ESCAPE.0;
        // Holding Esc auto-repeats key-downs; only a fresh press counts toward the kill pair.
        let fresh_escape = is_escape && down && !self.esc_held.swap(true, Ordering::Relaxed);
        if is_escape && up {
            self.esc_held.store(false, Ordering::Relaxed);
        }
        let swallow = if fresh_escape {
            let last = self.last_esc_ms.load(Ordering::Relaxed);
            let previous = (last != NO_TIME).then_some(last);
            let mut detector = KillDetector::from_last(previous);
            kills = detector.on_escape_down(self.elapsed_ms());
            self.last_esc_ms
                .store(detector.last().unwrap_or(NO_TIME), Ordering::Relaxed);
            kills
        } else if is_escape {
            false
        } else {
            self.on_hotkey(vk, down)
        };
        if down {
            self.publish(GuardEvent::KeyDown { vk });
        } else {
            self.publish(GuardEvent::KeyUp { vk });
        }
        if kills {
            self.trigger_kill();
        }
        swallow
    }

    /// Follows the talk hotkey; returns `true` when the key belongs to it.
    fn on_hotkey(&self, vk: u16, down: bool) -> bool {
        let mut ptt = PttState::from_bits(self.ptt_bits.load(Ordering::Relaxed));
        let outcome = ptt.on_key_for(&self.hotkey, vk, down);
        self.ptt_bits.store(ptt.bits(), Ordering::Relaxed);
        if let Some(event) = outcome.event {
            self.publish(event);
        }
        outcome.swallow
    }

    /// Processes one mouse hook event. Mouse events are never swallowed.
    fn on_mouse(&self, wparam: WPARAM, ms: &MSLLHOOKSTRUCT) {
        self.last_hook_event_ms.store(ms.time, Ordering::Relaxed);
        let message = u32::try_from(wparam.0).unwrap_or(0);
        let source = classify_mouse(ms.flags, ms.dwExtraInfo, skynet_core::assist::active());
        if message == WM_MOUSEMOVE {
            let (dx, dy) = self.track_cursor(ms.pt);
            if source == InputSource::Ours {
                self.reset_move();
                return;
            }
            let x = self.accum_x.load(Ordering::Relaxed).saturating_add(dx);
            let y = self.accum_y.load(Ordering::Relaxed).saturating_add(dy);
            if exceeds_tolerance(x, y, self.tolerance_px) {
                self.reset_move();
                self.publish(GuardEvent::MouseMove { dx: x, dy: y });
            } else {
                self.accum_x.store(x, Ordering::Relaxed);
                self.accum_y.store(y, Ordering::Relaxed);
            }
            return;
        }
        self.reset_move();
        if source == InputSource::Ours {
            return;
        }
        if let Some((button, down)) = mouse_button(message) {
            self.publish(if down {
                GuardEvent::MouseButtonDown { button }
            } else {
                GuardEvent::MouseButtonUp { button }
            });
        }
    }
}

fn mouse_button(message: u32) -> Option<(MouseButton, bool)> {
    match message {
        WM_LBUTTONDOWN => Some((MouseButton::Left, true)),
        WM_LBUTTONUP => Some((MouseButton::Left, false)),
        WM_RBUTTONDOWN => Some((MouseButton::Right, true)),
        WM_RBUTTONUP => Some((MouseButton::Right, false)),
        WM_MBUTTONDOWN => Some((MouseButton::Middle, true)),
        WM_MBUTTONUP => Some((MouseButton::Middle, false)),
        _ => None,
    }
}

/// True while a guard thread owns the hooks in this process.
static GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Clears [`GUARD_ACTIVE`] when the guard thread ends, for any reason.
struct ActiveReset;

impl Drop for ActiveReset {
    fn drop(&mut self) {
        GUARD_ACTIVE.store(false, Ordering::Release);
    }
}

/// Raw pointer to the active [`HookContext`] for the hook callbacks.
///
/// Set by the hook thread while hooks are installed and cleared after the hooks
/// are removed; the `Arc` stays alive in the hook thread for that whole period.
static HOOK_CTX: AtomicPtr<HookContext> = AtomicPtr::new(ptr::null_mut());

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let ctx = HOOK_CTX.load(Ordering::Acquire);
        if !ctx.is_null() {
            // SAFETY: for HC_ACTION the low-level keyboard hook passes a KBDLLHOOKSTRUCT
            // pointer in lparam, and `ctx` points to a live HookContext while hooks are installed.
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let context = unsafe { &*ctx };
            if context.on_keyboard(wparam, kb) {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: forwards the unmodified arguments to the next hook in the chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let ctx = HOOK_CTX.load(Ordering::Acquire);
        if !ctx.is_null() {
            // SAFETY: for HC_ACTION the low-level mouse hook passes an MSLLHOOKSTRUCT
            // pointer in lparam, and `ctx` points to a live HookContext while hooks are installed.
            let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            let context = unsafe { &*ctx };
            context.on_mouse(wparam, ms);
        }
    }
    // SAFETY: forwards the unmodified arguments to the next hook in the chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// RAII wrapper around an installed low-level hook.
struct OwnedHook(HHOOK);

impl Drop for OwnedHook {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetWindowsHookExW and is unhooked exactly once here.
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

fn install_hooks() -> Result<(OwnedHook, OwnedHook), String> {
    // SAFETY: `keyboard_proc` is a valid hook procedure for WH_KEYBOARD_LL; low-level hooks
    // use dwThreadId 0 and a null module handle for a procedure in this process.
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) }
        .map(OwnedHook)
        .map_err(|err| format!("keyboard hook failed: {err}"))?;
    // SAFETY: same as above for WH_MOUSE_LL. If this fails, `keyboard` drops and unhooks.
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) }
        .map(OwnedHook)
        .map_err(|err| format!("mouse hook failed: {err}"))?;
    Ok((keyboard, mouse))
}

/// Handle to the running guard thread; dropping it stops the thread and joins it.
pub(crate) struct HookThread {
    thread_id: Option<u32>,
    join: JoinHandle<()>,
}

impl HookThread {
    pub(crate) fn stop(self) {
        if let Some(thread_id) = self.thread_id {
            // SAFETY: posts a stop request to the guard thread's message queue; if the thread
            // already exited the call fails harmlessly and join below returns.
            unsafe {
                let _ = PostThreadMessageW(thread_id, MSG_STOP, WPARAM(0), LPARAM(0));
            }
        }
        let _ = self.join.join();
    }
}

/// Spawns the guard thread and waits until it reports whether hooks installed.
pub(crate) fn spawn(ctx: Arc<HookContext>) -> (GuardStatus, Option<HookThread>) {
    if GUARD_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return (
            GuardStatus::Degraded("a guard is already running in this process".to_owned()),
            None,
        );
    }
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
    let thread_ctx = Arc::clone(&ctx);
    let join = match thread::Builder::new()
        .name("skynet-guard".to_owned())
        .spawn(move || {
            let _reset = ActiveReset;
            run(thread_ctx, ready_tx);
        }) {
        Ok(join) => join,
        Err(err) => {
            GUARD_ACTIVE.store(false, Ordering::Release);
            return (
                GuardStatus::Degraded(format!("failed to spawn guard thread: {err}")),
                None,
            );
        }
    };
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(thread_id)) => (
            GuardStatus::Healthy,
            Some(HookThread {
                thread_id: Some(thread_id),
                join,
            }),
        ),
        Ok(Err(reason)) => (
            GuardStatus::Degraded(reason),
            Some(HookThread {
                thread_id: None,
                join,
            }),
        ),
        Err(_) => (
            GuardStatus::Degraded("guard thread did not report readiness".to_owned()),
            Some(HookThread {
                thread_id: None,
                join,
            }),
        ),
    }
}

fn run(ctx: Arc<HookContext>, ready: SyncSender<Result<u32, String>>) {
    // SAFETY: GetCurrentThread returns a pseudo-handle for this thread which
    // SetThreadPriority accepts; a failure to raise priority is only logged.
    if let Err(err) =
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) }
    {
        tracing::warn!(%err, "failed to raise guard thread priority");
    }

    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out pointer for GetCursorPos.
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        ctx.set_last_pt(pt.x, pt.y);
    }
    ctx.touch_heartbeat();

    let hooks = match install_hooks() {
        Ok(hooks) => hooks,
        Err(reason) => {
            let _ = ready.send(Err(reason));
            return;
        }
    };
    HOOK_CTX.store(Arc::as_ptr(&ctx).cast_mut(), Ordering::Release);
    ctx.mark_hooks_fresh();

    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    // SAFETY: SetTimer with a null window posts WM_TIMER to this thread's queue.
    let timer_id = unsafe { SetTimer(None, 0, HEARTBEAT_INTERVAL_MS, None) };
    if timer_id == 0 {
        HOOK_CTX.store(ptr::null_mut(), Ordering::Release);
        drop(hooks);
        let _ = ready.send(Err("failed to create the guard heartbeat timer".to_owned()));
        return;
    }

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let watchdog_ctx = Arc::clone(&ctx);
    let watchdog = thread::Builder::new()
        .name("skynet-guard-watchdog".to_owned())
        .spawn(move || watchdog_loop(watchdog_ctx, thread_id, stop_rx));
    let watchdog = match watchdog {
        Ok(handle) => handle,
        Err(err) => {
            drop(hooks);
            // SAFETY: timer_id was returned by SetTimer on this thread.
            unsafe {
                let _ = KillTimer(None, timer_id);
            }
            HOOK_CTX.store(ptr::null_mut(), Ordering::Release);
            let _ = ready.send(Err(format!("failed to spawn guard watchdog thread: {err}")));
            return;
        }
    };
    let _ = ready.send(Ok(thread_id));

    let mut hooks = Some(hooks);
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid MSG buffer and GetMessageW reads this thread's queue.
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        if msg.message == WM_TIMER && msg.wParam.0 == timer_id {
            ctx.touch_heartbeat();
            if ctx.hooks_seem_dead() {
                tracing::warn!("windows removed the guard hooks (input went unseen); reinstalling");
                reinstall(&ctx, &mut hooks);
            }
        } else if msg.message == MSG_REINSTALL {
            ctx.touch_heartbeat();
            reinstall(&ctx, &mut hooks);
        } else if msg.message == MSG_STOP {
            break;
        }
    }

    drop(stop_tx);
    let _ = watchdog.join();
    drop(hooks);
    // SAFETY: timer_id was returned by SetTimer on this thread.
    unsafe {
        let _ = KillTimer(None, timer_id);
    }
    HOOK_CTX.store(ptr::null_mut(), Ordering::Release);
}

/// Replaces the hooks with freshly installed ones; triggers kill if that fails.
fn reinstall(ctx: &HookContext, hooks: &mut Option<(OwnedHook, OwnedHook)>) {
    *hooks = None;
    match install_hooks() {
        Ok(new_hooks) => {
            *hooks = Some(new_hooks);
            ctx.mark_hooks_fresh();
        }
        Err(reason) => {
            tracing::error!(%reason, "failed to reinstall guard hooks; triggering kill");
            ctx.trigger_kill();
        }
    }
}

fn watchdog_loop(ctx: Arc<HookContext>, thread_id: u32, stop_rx: mpsc::Receiver<()>) {
    loop {
        match stop_rx.recv_timeout(WATCHDOG_INTERVAL) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let now = ctx.elapsed_ms();
        let heartbeat = ctx.heartbeat_ms();
        if now.saturating_sub(heartbeat) <= STALE_MS {
            continue;
        }
        tracing::warn!(
            age_ms = now.saturating_sub(heartbeat),
            "guard heartbeat is stale; requesting hook reinstall"
        );
        // SAFETY: PostThreadMessageW only posts a message to the guard thread's queue.
        let posted =
            unsafe { PostThreadMessageW(thread_id, MSG_REINSTALL, WPARAM(0), LPARAM(0)) }.is_ok();
        if !posted {
            tracing::error!("guard thread cannot be reached; triggering kill");
            ctx.trigger_kill();
            break;
        }
        let deadline = Instant::now() + REINSTALL_WAIT;
        let mut acknowledged = false;
        while Instant::now() < deadline {
            thread::sleep(WATCHDOG_POLL);
            if ctx.heartbeat_ms() != heartbeat {
                acknowledged = true;
                break;
            }
            match stop_rx.try_recv() {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if !acknowledged {
            tracing::error!("guard thread did not respond to reinstall; triggering kill");
            ctx.trigger_kill();
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LCONTROL, VK_MENU, VK_SPACE};
    use windows::Win32::UI::WindowsAndMessaging::{KBDLLHOOKSTRUCT_FLAGS, LLKHF_INJECTED};

    use super::*;

    #[test]
    fn the_talk_key_of_a_software_keyboard_works_while_skynet_acts() {
        let (events, mut seen) = broadcast::channel(16);
        let context = HookContext::new(
            events,
            Arc::new(KillSwitch::default()),
            8,
            PttHotkey::DEFAULT,
        );
        let press = |vk: u16, down: bool| {
            let key = KBDLLHOOKSTRUCT {
                vkCode: u32::from(vk),
                flags: KBDLLHOOKSTRUCT_FLAGS(LLKHF_INJECTED.0),
                ..KBDLLHOOKSTRUCT::default()
            };
            let message = if down { WM_KEYDOWN } else { WM_KEYUP };
            context.on_keyboard(WPARAM(message as usize), &key)
        };
        let _call = skynet_core::assist::begin();
        // What UI Automation injects for a menu is still not the person's input.
        assert!(!press(VK_MENU.0, true) && !press(VK_MENU.0, false));
        assert!(seen.try_recv().is_err());
        assert!(!press(VK_LCONTROL.0, true));
        assert!(press(VK_SPACE.0, true), "the app must not get the space");
        assert_eq!(seen.try_recv().unwrap(), GuardEvent::PttDown);
        assert!(press(VK_SPACE.0, false));
        assert!(!press(VK_LCONTROL.0, false));
        assert_eq!(seen.try_recv().unwrap(), GuardEvent::PttUp);
        assert!(seen.try_recv().is_err());
    }
}
