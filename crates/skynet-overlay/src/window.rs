//! The overlay thread: per-monitor layered windows sized to their content (click-through,
//! no focus, excluded from capture), a clickable confirmation pill, and a frame timer that
//! runs only while something is on screen.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use skynet_core::ir::{Point, Rect};
use skynet_core::traits::{Overlay, OverlayCmd};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, HTTRANSPARENT, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, MSG,
    PostThreadMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP,
    WM_DISPLAYCHANGE, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::ConfirmChoice;
use crate::paint::{
    PillLayout, content_bounds, intersect, paint, paint_pill, pill_hit, pill_layout, to_bgra,
};
use crate::scene::Scene;
use crate::text::TextFont;

/// A command is waiting in the channel.
const MSG_CMD: u32 = WM_APP + 10;
/// Close the windows and end the thread.
const MSG_QUIT: u32 = WM_APP + 11;
/// Monitors changed.
const MSG_DISPLAY: u32 = WM_APP + 12;

const FRAME_TIMER: usize = 1;
/// Frame interval while animating, and while only waiting for items to expire.
const FRAME_MS: u32 = 16;
const IDLE_MS: u32 = 100;

type ConfirmHandler = Arc<Mutex<Option<Box<dyn Fn(ConfirmChoice) + Send>>>>;

/// The Windows overlay. Dropping it closes the windows and joins the overlay thread.
pub struct WindowsOverlay {
    tx: Mutex<mpsc::Sender<OverlayCmd>>,
    thread_id: u32,
    join: Mutex<Option<JoinHandle<()>>>,
    on_confirm: ConfirmHandler,
}

impl WindowsOverlay {
    /// Starts the overlay thread and creates its windows; the pill is Turkish or English.
    ///
    /// # Errors
    /// Fails when the windows cannot be created or cannot be excluded from capture
    /// (Windows 10 before 2004): an overlay the model could see is worse than none.
    pub fn start(turkish: bool) -> std::io::Result<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let on_confirm: ConfirmHandler = Arc::new(Mutex::new(None));
        let handler = Arc::clone(&on_confirm);
        let join = std::thread::Builder::new()
            .name("skynet-overlay".to_owned())
            .spawn(move || run(&rx, &ready_tx, handler, turkish))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Arc::new(Self {
                tx: Mutex::new(tx),
                thread_id,
                join: Mutex::new(Some(join)),
                on_confirm,
            })),
            Ok(Err(reason)) => {
                let _ = join.join();
                Err(std::io::Error::other(reason))
            }
            Err(_) => {
                let _ = join.join();
                Err(std::io::Error::other("overlay thread exited during start"))
            }
        }
    }

    /// Calls `handler` (on the overlay thread) when the user clicks a pill button.
    pub fn on_confirm(&self, handler: impl Fn(ConfirmChoice) + Send + 'static) {
        *self
            .on_confirm
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    fn post(&self, msg: u32) {
        // SAFETY: posts to the overlay thread's queue; harmless if it has exited.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, msg, WPARAM(0), LPARAM(0));
        }
    }
}

impl Overlay for WindowsOverlay {
    fn show(&self, cmd: OverlayCmd) {
        let sent = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(cmd)
            .is_ok();
        if sent {
            self.post(MSG_CMD);
        }
    }
}

impl Drop for WindowsOverlay {
    fn drop(&mut self) {
        self.post(MSG_QUIT);
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(join) = join {
            let _ = join.join();
        }
    }
}

struct Layer {
    monitor: Rect,
    hwnd: HWND,
    shown: bool,
}

struct State {
    scene: Scene,
    font: Option<TextFont>,
    layers: Vec<Layer>,
    pill: HWND,
    pill_layout: Option<PillLayout>,
    pill_shown: bool,
    timer: Option<u32>,
    on_confirm: ConfirmHandler,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn run(
    rx: &mpsc::Receiver<OverlayCmd>,
    ready: &mpsc::SyncSender<Result<u32, String>>,
    on_confirm: ConfirmHandler,
    turkish: bool,
) {
    // SAFETY: plain queries.
    let (thread_id, dpi) = unsafe { (GetCurrentThreadId(), GetDpiForSystem()) };
    if let Err(reason) = register_class() {
        let _ = ready.send(Err(reason));
        return;
    }
    let pill =
        match create_window(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) {
            Ok(hwnd) => hwnd,
            Err(reason) => {
                let _ = ready.send(Err(reason));
                return;
            }
        };
    let layers = match create_layers() {
        Ok(layers) => layers,
        Err(reason) => {
            destroy(pill);
            let _ = ready.send(Err(reason));
            return;
        }
    };
    #[allow(clippy::cast_precision_loss)]
    let scale = dpi.max(96) as f32 / 96.0;
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            scene: Scene {
                turkish,
                ..Scene::new(scale)
            },
            font: TextFont::system(),
            layers,
            pill,
            pill_layout: None,
            pill_shown: false,
            timer: None,
            on_confirm,
        });
    });
    let _ = ready.send(Ok(thread_id));

    let mut msg = MSG::default();
    loop {
        // SAFETY: valid MSG buffer; reads this thread's queue.
        let result = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
        if result.0 <= 0 || msg.message == MSG_QUIT {
            break;
        }
        match msg.message {
            MSG_CMD => {
                let now = Instant::now();
                with_state(|state| {
                    while let Ok(cmd) = rx.try_recv() {
                        state.scene.apply(cmd, now);
                    }
                    frame(state, now);
                });
            }
            MSG_DISPLAY => with_state(|state| {
                for layer in state.layers.drain(..) {
                    destroy(layer.hwnd);
                }
                match create_layers() {
                    Ok(layers) => state.layers = layers,
                    Err(reason) => {
                        tracing::warn!(%reason, "overlay could not follow the display change");
                    }
                }
                frame(state, Instant::now());
            }),
            WM_TIMER if msg.hwnd.is_invalid() => with_state(|state| frame(state, Instant::now())),
            _ => {
                // SAFETY: dispatches a message retrieved on this thread.
                unsafe {
                    DispatchMessageW(&raw const msg);
                }
            }
        }
    }
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.take() {
            if state.timer.is_some() {
                // SAFETY: thread timer created on this thread.
                unsafe {
                    let _ = KillTimer(None, FRAME_TIMER);
                }
            }
            for layer in state.layers {
                destroy(layer.hwnd);
            }
            destroy(state.pill);
        }
    });
}

fn with_state(f: impl FnOnce(&mut State)) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.as_mut() {
            f(state);
        }
    });
}

/// Updates pointer and work area, advances the scene, redraws and re-arms the timer.
fn frame(state: &mut State, now: Instant) {
    let mut point = POINT::default();
    // SAFETY: plain query into a stack buffer.
    if unsafe { GetCursorPos(&raw mut point) }.is_ok() {
        state.scene.pointer = Point::new(point.x, point.y);
        if let Some((_, work)) = monitor_rects(point) {
            state.scene.work_area = work;
        }
    }
    let animating = state.scene.tick(now);
    redraw(state, now);
    let wanted = if animating {
        Some(FRAME_MS)
    } else if state.scene.is_empty() {
        None
    } else {
        Some(IDLE_MS)
    };
    if wanted != state.timer {
        // SAFETY: a thread timer (no window) on this thread; SetTimer with the same id
        // replaces the interval.
        unsafe {
            match wanted {
                Some(ms) => {
                    SetTimer(None, FRAME_TIMER, ms, None);
                }
                None => {
                    let _ = KillTimer(None, FRAME_TIMER);
                }
            }
        }
        state.timer = wanted;
    }
}

fn redraw(state: &mut State, now: Instant) {
    let bounds = content_bounds(&state.scene, state.font.as_ref());
    for layer in &mut state.layers {
        let area = bounds
            .iter()
            .filter_map(|b| intersect(*b, layer.monitor))
            .reduce(|a, b| {
                let x = a.x.min(b.x);
                let y = a.y.min(b.y);
                Rect::new(
                    x,
                    y,
                    (a.x + a.w).max(b.x + b.w) - x,
                    (a.y + a.h).max(b.y + b.h) - y,
                )
            });
        match area
            .and_then(|area| paint(&state.scene, area, state.font.as_ref(), now).map(|p| (area, p)))
        {
            Some((area, pixmap)) => {
                push(layer.hwnd, area, &to_bgra(&pixmap));
                if !layer.shown {
                    show(layer.hwnd);
                    layer.shown = true;
                }
            }
            None => {
                if layer.shown {
                    hide(layer.hwnd);
                    layer.shown = false;
                }
            }
        }
    }
    let pill = state.scene.confirm.as_ref().and_then(|confirm| {
        let center = confirm.rect.center();
        let monitor = monitor_rects(POINT {
            x: center.x,
            y: center.y,
        })
        .map_or(state.scene.work_area, |(monitor, _)| monitor);
        let layout = pill_layout(
            confirm,
            state.font.as_ref(),
            state.scene.scale,
            now,
            monitor,
        );
        paint_pill(
            confirm,
            &layout,
            state.font.as_ref(),
            state.scene.scale,
            now,
        )
        .map(|p| (layout, p))
    });
    if let Some((layout, pixmap)) = pill {
        push(state.pill, layout.window, &to_bgra(&pixmap));
        if !state.pill_shown {
            show(state.pill);
            state.pill_shown = true;
        }
        state.pill_layout = Some(layout);
    } else {
        if state.pill_shown {
            hide(state.pill);
            state.pill_shown = false;
        }
        state.pill_layout = None;
    }
}

/// Monitor and work-area rectangles of the monitor containing `point`.
fn monitor_rects(point: POINT) -> Option<(Rect, Rect)> {
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        ..MONITORINFO::default()
    };
    // SAFETY: plain queries into stack buffers.
    let ok = unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &raw mut info).as_bool()
    };
    ok.then(|| (rect_of(info.rcMonitor), rect_of(info.rcWork)))
}

const fn rect_of(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the `Vec<Rect>` pointer passed by `create_layers` during this call.
    let rects = unsafe { &mut *(data.0 as *mut Vec<Rect>) };
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        ..MONITORINFO::default()
    };
    // SAFETY: `monitor` comes from EnumDisplayMonitors.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool() {
        rects.push(rect_of(info.rcMonitor));
    }
    BOOL(1)
}

fn create_layers() -> Result<Vec<Layer>, String> {
    let mut monitors: Vec<Rect> = Vec::new();
    // SAFETY: the callback only runs during this call and gets a pointer to `monitors`.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(std::ptr::from_mut(&mut monitors) as isize),
        );
    }
    if monitors.is_empty() {
        return Err("no monitors found".to_owned());
    }
    let ex =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let mut layers = Vec::new();
    for monitor in monitors {
        match create_window(ex) {
            Ok(hwnd) => layers.push(Layer {
                monitor,
                hwnd,
                shown: false,
            }),
            Err(reason) => {
                for layer in layers {
                    destroy(layer.hwnd);
                }
                return Err(reason);
            }
        }
    }
    Ok(layers)
}

fn register_class() -> Result<(), String> {
    // SAFETY: null module name returns this executable's handle.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance.into(),
        lpszClassName: w!("SkynetOverlay"),
        ..WNDCLASSW::default()
    };
    // SAFETY: fully initialized class; registering twice fails harmlessly and the existing
    // class (same procedure) is reused.
    unsafe {
        RegisterClassW(&raw const class);
    }
    Ok(())
}

fn create_window(ex: WINDOW_EX_STYLE) -> Result<HWND, String> {
    // SAFETY: null module name returns this executable's handle.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    // SAFETY: the class is registered; a hidden popup with no parent or menu.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(ex.0 & !WS_EX_LAYERED.0),
            w!("SkynetOverlay"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .map_err(|e| format!("overlay window creation failed: {e}"))?;
    // SAFETY: our own window; plain setters. A fresh `WS_EX_LAYERED` window without
    // `SetLayeredWindowAttributes` rejects the display affinity (E_OUTOFMEMORY), so the
    // affinity is set first and the layered style added afterwards; it stays in force and
    // `UpdateLayeredWindow` (per-pixel alpha) keeps working.
    unsafe {
        if let Err(err) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            destroy(hwnd);
            return Err(format!(
                "overlay cannot be hidden from capture (needs Windows 10 2004+): {err}"
            ));
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        #[allow(clippy::cast_possible_wrap)]
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
    }
    Ok(hwnd)
}

fn destroy(hwnd: HWND) {
    // SAFETY: windows created on this thread, destroyed once.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn show(hwnd: HWND) {
    // SAFETY: our own window; shown without activation and kept topmost.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

fn hide(hwnd: HWND) {
    // SAFETY: our own window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// Puts premultiplied BGRA pixels on a layered window at `rect` (per-pixel alpha).
fn push(hwnd: HWND, rect: Rect, bgra: &[u8]) {
    let (w, h) = (rect.w.max(1), rect.h.max(1));
    let header = BITMAPINFOHEADER {
        biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
        biWidth: w,
        biHeight: -h, // top-down rows
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..BITMAPINFOHEADER::default()
    };
    let info = BITMAPINFO {
        bmiHeader: header,
        ..BITMAPINFO::default()
    };
    // SAFETY: GDI objects are created, used and released here; the DIB has exactly
    // `w * h * 4` bytes and `bgra` is copied in only up to that length.
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(
            Some(screen),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        ) {
            #[allow(clippy::cast_sign_loss)]
            let len = (w as usize * h as usize * 4).min(bgra.len());
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), len);
            }
            let old = SelectObject(mem, HGDIOBJ(dib.0));
            let pos = POINT {
                x: rect.x,
                y: rect.y,
            };
            let size = SIZE { cx: w, cy: h };
            let src = POINT::default();
            let blend = BLENDFUNCTION {
                BlendOp: u8::try_from(AC_SRC_OVER).unwrap_or(0),
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: u8::try_from(AC_SRC_ALPHA).unwrap_or(1),
            };
            if let Err(err) = UpdateLayeredWindow(
                hwnd,
                Some(screen),
                Some(&raw const pos),
                Some(&raw const size),
                Some(mem),
                Some(&raw const src),
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            ) {
                tracing::debug!(%err, "UpdateLayeredWindow failed");
            }
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(dib.0));
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}

#[allow(clippy::cast_possible_truncation)]
const fn low_word(value: isize) -> i32 {
    (value & 0xFFFF) as i16 as i32
}

#[allow(clippy::cast_possible_truncation)]
const fn high_word(value: isize) -> i32 {
    ((value >> 16) & 0xFFFF) as i16 as i32
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let is_pill = STATE.with_borrow(|state| state.as_ref().is_some_and(|s| s.pill == hwnd));
            if is_pill {
                // SAFETY: default handling for our own window.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                // Layers never take clicks, even if a style is lost.
                LRESULT(isize::try_from(HTTRANSPARENT).unwrap_or(-1))
            }
        }
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_LBUTTONDOWN => {
            let (x, y) = (low_word(lparam.0), high_word(lparam.0));
            let click = STATE.with_borrow(|state| {
                let state = state.as_ref()?;
                if state.pill != hwnd {
                    return None;
                }
                let choice = pill_hit(state.pill_layout.as_ref()?, x, y)?;
                Some((choice, Arc::clone(&state.on_confirm)))
            });
            if let Some((choice, handler)) = click {
                if let Some(handler) = handler
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                {
                    handler(choice);
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            // SAFETY: posts to this (the overlay) thread.
            unsafe {
                let _ = PostThreadMessageW(GetCurrentThreadId(), MSG_DISPLAY, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        // SAFETY: default handling for every other message of our own window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
