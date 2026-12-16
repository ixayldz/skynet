//! The overlay thread: two layered GDI windows (target highlight, toast) and a message loop.

use std::cell::RefCell;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use jarvis_core::ir::Rect;
use jarvis_core::traits::{Overlay, OverlayCmd, ToastKind};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateRoundRectRgn,
    CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, EndPaint, FF_DONTCARE, FW_SEMIBOLD, FillRect, GetDC, GetMonitorInfoW,
    GetStockObject, GetTextExtentPoint32W, HFONT, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, NULL_BRUSH, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    HTTRANSPARENT, HWND_TOPMOST, KillTimer, LWA_ALPHA, LWA_COLORKEY, MA_NOACTIVATE, MSG,
    PostThreadMessageW, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::layout::{TargetLayout, target_layout, toast_rect, toast_text};

/// A command is waiting in the channel.
const MSG_CMD: u32 = WM_APP + 10;
/// Close the windows and end the thread.
const MSG_QUIT: u32 = WM_APP + 11;

const TIMER_TARGET: usize = 1;
const TIMER_TOAST: usize = 2;
/// How long a highlight stays when no new command replaces it.
const TARGET_MS: u32 = 1_500;
const TOAST_MS: u32 = 2_500;
const TOAST_ERROR_MS: u32 = 4_000;

/// Transparent color key of the highlight window (magenta, never drawn otherwise).
const KEY: COLORREF = rgb(255, 0, 255);
const ACCENT: COLORREF = rgb(0, 168, 255);
const WHITE: COLORREF = rgb(255, 255, 255);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// The Windows overlay. Dropping it closes the windows and joins the overlay thread.
pub struct WindowsOverlay {
    tx: Mutex<mpsc::Sender<OverlayCmd>>,
    thread_id: u32,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl WindowsOverlay {
    /// Starts the overlay thread and creates its windows.
    ///
    /// # Errors
    /// Fails when the windows cannot be created or cannot be excluded from capture
    /// (Windows 10 before 2004): an overlay the model could see is worse than none.
    pub fn start() -> std::io::Result<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let join = std::thread::Builder::new()
            .name("jarvis-overlay".to_owned())
            .spawn(move || run(&rx, &ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Arc::new(Self {
                tx: Mutex::new(tx),
                thread_id,
                join: Mutex::new(Some(join)),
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
            // SAFETY: posts a wake-up to the overlay thread's queue; harmless if it has exited.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, MSG_CMD, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for WindowsOverlay {
    fn drop(&mut self) {
        // SAFETY: as in `show`.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, MSG_QUIT, WPARAM(0), LPARAM(0));
        }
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

/// What the windows currently show; read by `WM_PAINT`.
#[derive(Default)]
struct Scene {
    highlight: HWND,
    toast: HWND,
    font: HFONT,
    thickness: i32,
    target: Option<(TargetLayout, Option<String>)>,
    toast_msg: Option<(String, ToastKind)>,
}

thread_local! {
    static SCENE: RefCell<Scene> = RefCell::new(Scene::default());
}

fn run(rx: &mpsc::Receiver<OverlayCmd>, ready: &mpsc::SyncSender<Result<u32, String>>) {
    // SAFETY: plain thread-id query.
    let thread_id = unsafe { GetCurrentThreadId() };
    let windows = match create_windows() {
        Ok(windows) => windows,
        Err(reason) => {
            let _ = ready.send(Err(reason));
            return;
        }
    };
    let (highlight, toast) = windows;
    // SAFETY: plain system DPI query.
    let dpi = i32::try_from(unsafe { GetDpiForSystem() })
        .unwrap_or(96)
        .max(96);
    let font = create_font(dpi);
    SCENE.with_borrow_mut(|scene| {
        scene.highlight = highlight;
        scene.toast = toast;
        scene.font = font;
        scene.thickness = (3 * dpi / 96).max(2);
    });
    let _ = ready.send(Ok(thread_id));

    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid MSG buffer; reads this thread's queue.
        let result = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
        if result.0 <= 0 || msg.message == MSG_QUIT {
            break;
        }
        if msg.message == MSG_CMD {
            while let Ok(cmd) = rx.try_recv() {
                apply(cmd);
            }
        } else if msg.message == WM_TIMER && msg.hwnd == highlight {
            hide(highlight, TIMER_TARGET);
        } else if msg.message == WM_TIMER && msg.hwnd == toast {
            hide(toast, TIMER_TOAST);
        } else {
            // SAFETY: dispatches a message retrieved by GetMessageW on this thread.
            unsafe {
                DispatchMessageW(&raw const msg);
            }
        }
    }

    // SAFETY: the windows and font were created on this thread and are destroyed once.
    unsafe {
        let _ = DestroyWindow(highlight);
        let _ = DestroyWindow(toast);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

fn create_windows() -> Result<(HWND, HWND), String> {
    // SAFETY: null module name returns this executable's handle.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|err| err.to_string())?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance.into(),
        lpszClassName: w!("JarvisOverlay"),
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` is fully initialized; registering twice fails harmlessly (atom 0)
    // and the existing class is reused.
    unsafe {
        RegisterClassW(&raw const class);
    }
    let ex =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let highlight = create_window(ex, instance.into())?;
    let toast = match create_window(ex, instance.into()) {
        Ok(toast) => toast,
        Err(err) => {
            // SAFETY: created above on this thread.
            unsafe {
                let _ = DestroyWindow(highlight);
            }
            return Err(err);
        }
    };
    // SAFETY: both windows belong to this thread; attributes and affinity are plain setters.
    let setup = unsafe {
        SetLayeredWindowAttributes(highlight, KEY, 255, LWA_COLORKEY)
            .and_then(|()| SetLayeredWindowAttributes(toast, KEY, 235, LWA_ALPHA))
            .and_then(|()| SetWindowDisplayAffinity(highlight, WDA_EXCLUDEFROMCAPTURE))
            .and_then(|()| SetWindowDisplayAffinity(toast, WDA_EXCLUDEFROMCAPTURE))
    };
    if let Err(err) = setup {
        // SAFETY: created above on this thread.
        unsafe {
            let _ = DestroyWindow(highlight);
            let _ = DestroyWindow(toast);
        }
        return Err(format!(
            "overlay setup failed (needs Windows 10 2004+): {err}"
        ));
    }
    Ok((highlight, toast))
}

fn create_window(
    ex: WINDOW_EX_STYLE,
    instance: windows::Win32::Foundation::HINSTANCE,
) -> Result<HWND, String> {
    // SAFETY: the class was registered above; a hidden popup with no parent or menu.
    unsafe {
        CreateWindowExW(
            ex,
            w!("JarvisOverlay"),
            w!("Jarvis overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|err| format!("overlay window creation failed: {err}"))
}

fn create_font(dpi: i32) -> HFONT {
    let height = -(14 * dpi / 96);
    // SAFETY: creates a GDI font object owned by this thread; deleted at shutdown.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            i32::try_from(FW_SEMIBOLD.0).unwrap_or(600),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0.into(),
            w!("Segoe UI"),
        )
    }
}

fn apply(cmd: OverlayCmd) {
    match cmd {
        OverlayCmd::Target { rect, label } => show_target(rect, label),
        OverlayCmd::Toast { text, kind } => show_toast(&text, kind),
        OverlayCmd::Clear => {
            let (highlight, toast) = SCENE.with_borrow_mut(|scene| {
                scene.target = None;
                scene.toast_msg = None;
                (scene.highlight, scene.toast)
            });
            hide(highlight, TIMER_TARGET);
            hide(toast, TIMER_TOAST);
        }
        other => tracing::trace!(?other, "overlay command not drawn by the minimal overlay"),
    }
}

fn show_target(rect: Rect, label: Option<String>) {
    let (highlight, font, thickness) =
        SCENE.with_borrow(|scene| (scene.highlight, scene.font, scene.thickness));
    let label_size = label.as_deref().map(|text| {
        let (w, h) = text_size(font, text);
        (w + 16, h + 6)
    });
    let layout = target_layout(rect, thickness, label_size);
    SCENE.with_borrow_mut(|scene| scene.target = Some((layout, label)));
    place(highlight, layout.window, false);
    // SAFETY: timer on a window owned by this thread; replaces any running timer.
    unsafe {
        SetTimer(Some(highlight), TIMER_TARGET, TARGET_MS, None);
    }
}

fn show_toast(text: &str, kind: ToastKind) {
    let (toast, font) = SCENE.with_borrow(|scene| (scene.toast, scene.font));
    let text = toast_text(text);
    if text.is_empty() {
        return;
    }
    let (w, h) = text_size(font, &text);
    let rect = toast_rect((w + 40, h + 20), work_area_under_cursor());
    SCENE.with_borrow_mut(|scene| scene.toast_msg = Some((text, kind)));
    place(toast, rect, true);
    let ms = if kind == ToastKind::Error {
        TOAST_ERROR_MS
    } else {
        TOAST_MS
    };
    // SAFETY: timer on a window owned by this thread; replaces any running timer.
    unsafe {
        SetTimer(Some(toast), TIMER_TOAST, ms, None);
    }
}

/// Moves `hwnd` to `rect`, shows it without activating it and repaints it.
fn place(hwnd: HWND, rect: Rect, rounded: bool) {
    // SAFETY: the window belongs to this thread; region ownership passes to the system.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rect.x,
            rect.y,
            rect.w.max(1),
            rect.h.max(1),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if rounded {
            let region = CreateRoundRectRgn(0, 0, rect.w + 1, rect.h + 1, 16, 16);
            SetWindowRgn(hwnd, Some(region), true);
        }
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

fn hide(hwnd: HWND, timer: usize) {
    // SAFETY: the window and timer belong to this thread.
    unsafe {
        let _ = KillTimer(Some(hwnd), timer);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn text_size(font: HFONT, text: &str) -> (i32, i32) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    // SAFETY: screen DC borrowed and released here; the font is selected back out.
    unsafe {
        let dc = GetDC(None);
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(dc, &wide, &raw mut size);
        SelectObject(dc, old);
        ReleaseDC(None, dc);
    }
    (size.cx, size.cy)
}

fn work_area_under_cursor() -> Rect {
    let mut point = POINT::default();
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        ..MONITORINFO::default()
    };
    // SAFETY: plain queries into stack buffers.
    unsafe {
        let _ = GetCursorPos(&raw mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(monitor, &raw mut info);
    }
    let work = info.rcWork;
    Rect::new(
        work.left,
        work.top,
        work.right - work.left,
        work.bottom - work.top,
    )
}

const fn to_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.w,
        bottom: rect.y + rect.h,
    }
}

fn toast_color(kind: ToastKind) -> COLORREF {
    match kind {
        ToastKind::Info => rgb(32, 36, 44),
        ToastKind::Success => rgb(22, 120, 64),
        ToastKind::Warning => rgb(170, 110, 0),
        ToastKind::Error => rgb(176, 32, 40),
    }
}

/// Fills `rect` with a solid color and draws centered, single-line text on it.
///
/// # Safety
/// `dc` must be a valid device context of this thread.
unsafe fn fill_with_text(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rect: Rect,
    color: COLORREF,
    text: &str,
    font: HFONT,
) {
    // SAFETY: the caller guarantees `dc`; brushes are deleted and the font restored here.
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, &to_rect(rect), brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let old = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, WHITE);
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut area = to_rect(rect);
        DrawTextW(
            dc,
            &mut wide,
            &raw mut area,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(dc, old);
    }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: WM_PAINT on a window of this thread; EndPaint pairs with BeginPaint.
    unsafe {
        let dc = BeginPaint(hwnd, &raw mut ps);
        SCENE.with_borrow(|scene| {
            if hwnd == scene.highlight {
                if let Some((layout, label)) = &scene.target {
                    let key = CreateSolidBrush(KEY);
                    FillRect(
                        dc,
                        &to_rect(Rect::new(0, 0, layout.window.w, layout.window.h)),
                        key,
                    );
                    let _ = DeleteObject(HGDIOBJ(key.0));
                    let pen = CreatePen(PS_SOLID, scene.thickness, ACCENT);
                    let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
                    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                    let half = scene.thickness / 2;
                    let b = layout.border;
                    let _ = RoundRect(
                        dc,
                        b.x + half,
                        b.y + half,
                        b.x + b.w - half,
                        b.y + b.h - half,
                        10,
                        10,
                    );
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                    if let (Some(strip), Some(text)) = (layout.label, label) {
                        fill_with_text(dc, strip, ACCENT, text, scene.font);
                    }
                }
            } else if hwnd == scene.toast {
                if let Some((text, kind)) = &scene.toast_msg {
                    let mut client = RECT::default();
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(
                        hwnd,
                        &raw mut client,
                    );
                    let area = Rect::new(0, 0, client.right, client.bottom);
                    fill_with_text(dc, area, toast_color(*kind), text, scene.font);
                }
            }
        });
        let _ = EndPaint(hwnd, &raw const ps);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        // Never take clicks or activation, even if a style is lost.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        // SAFETY: default handling for every other message of our own window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
