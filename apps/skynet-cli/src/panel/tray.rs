//! Hidden top-level window receives shell callbacks and Explorer restart broadcasts.
use anyhow::{Result, ensure};
use eframe::egui;
use skynet_core::Mode;
use std::{
    cell::{Cell, OnceCell},
    sync::mpsc::{self, Sender},
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

pub(super) enum Event {
    Show,
    Stop,
    Mode(Mode),
    Settings,
    Quit,
}

pub(super) struct Tray {
    window: usize,
    worker: Option<JoinHandle<Result<()>>>,
}

impl Tray {
    pub(super) fn set_language(&self, tr: bool) {
        // SAFETY: The tray owns this HWND and the payload contains no pointers.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.window as _)),
                LANGUAGE,
                WPARAM(usize::from(tr)),
                LPARAM(0),
            );
        }
    }

    pub(super) fn start(sender: Sender<Event>, repaint: egui::Context, tr: bool) -> Result<Self> {
        let (ready, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("skynet-tray".into())
            .spawn(move || run(ready, sender, repaint, tr))?;
        let Ok(window) = rx.recv() else {
            if let Ok(result) = worker.join() {
                result?;
            }
            anyhow::bail!("Tray thread stopped during startup");
        };
        Ok(Self {
            window,
            worker: Some(worker),
        })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: The worker owns this HWND. Posting lets it unwind any open popup.
        unsafe {
            let hwnd = Some(HWND(self.window as _));
            let _ = PostMessageW(hwnd, WM_CANCELMODE, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

const CALLBACK: u32 = WM_APP + 1;
const LANGUAGE: u32 = WM_APP + 2;
const CLASS: PCWSTR = w!("SkynetTray");
struct State {
    icon: NOTIFYICONDATAW,
    restart: u32,
    sender: Sender<Event>,
    repaint: egui::Context,
    tr: Cell<bool>,
}
thread_local! { static STATE: OnceCell<State> = const { OnceCell::new() }; }

fn run(
    ready: Sender<usize>,
    sender: Sender<Event>,
    repaint: egui::Context,
    tr: bool,
) -> Result<()> {
    // SAFETY: The class and window live on this thread until dispatch ends.
    // Both strings are static. The drawn icon is copied from two live buffers and destroyed
    // after its tray entry is gone; the shared fallback icon needs no DestroyIcon.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
        ensure!(
            restart != 0,
            "Cannot register Explorer restart notification"
        );
        let size = GetSystemMetrics(SM_CXSMICON).clamp(16, 64);
        let mut mark = super::theme::icon(size as u32);
        for px in mark.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        // With 32-bit colour the alpha channel decides; the empty mask is ignored.
        let mask = vec![0_u8; (size * size / 8 + size * 2) as usize];
        let own = CreateIcon(
            Some(instance),
            size,
            size,
            1,
            32,
            mask.as_ptr(),
            mark.as_ptr(),
        )
        .ok();
        let icon = match own {
            Some(icon) => icon,
            None => LoadIconW(None, IDI_APPLICATION)?,
        };
        let class = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(procedure),
            lpszClassName: CLASS,
            ..Default::default()
        };
        ensure!(RegisterClassW(&class) != 0, "Cannot register tray window");
        let window = CreateWindowExW(
            Default::default(),
            CLASS,
            w!("Skynet"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        );
        let result = window.map_err(anyhow::Error::from).and_then(|hwnd| {
            let mut tip = [0; 128];
            for (slot, ch) in tip.iter_mut().zip("Skynet".encode_utf16()) {
                *slot = ch;
            }
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: CALLBACK,
                hIcon: icon,
                szTip: tip,
                ..Default::default()
            };
            STATE.with(|s| {
                let _ = s.set(State {
                    icon: data,
                    restart,
                    sender,
                    repaint,
                    tr: Cell::new(tr),
                });
            });
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                let _ = DestroyWindow(hwnd);
                anyhow::bail!("Cannot add Skynet notification icon");
            }
            if ready.send(hwnd.0 as usize).is_ok() {
                drop(ready);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    DispatchMessageW(&msg);
                }
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            let _ = DestroyWindow(hwnd);
            Ok(())
        });
        if let Some(icon) = own {
            let _ = DestroyIcon(icon);
        }
        let _ = UnregisterClassW(CLASS, Some(instance));
        result
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        // SAFETY: Quit this thread's loop so it can remove the icon before destroying the window.
        unsafe {
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    let handled = STATE.with(|cell| {
        let Some(state) = cell.get() else {
            return false;
        };
        if msg == state.restart {
            // SAFETY: This thread keeps the icon data alive for the window's lifetime.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_ADD, &state.icon);
            }
            return true;
        }
        if msg == LANGUAGE {
            state.tr.set(wp.0 != 0);
            return true;
        }
        if msg != CALLBACK || wp.0 != 1 {
            return false;
        }
        let event = match lp.0 as u32 {
            WM_LBUTTONUP => Some(Event::Show),
            WM_RBUTTONUP => popup(hwnd, state.tr.get()).ok().flatten(),
            _ => None,
        };
        if let Some(event) = event {
            let _ = state.sender.send(event);
            state.repaint.request_repaint();
        }
        true
    });
    if handled {
        return LRESULT(0);
    }
    // SAFETY: Forward untouched parameters from Windows.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn popup(hwnd: HWND, tr: bool) -> windows::core::Result<Option<Event>> {
    // SAFETY: Menu handles stay on the window thread. DestroyMenu also frees
    // the submenu once attached. TrackPopupMenu runs synchronously.
    unsafe {
        let menu = CreatePopupMenu()?;
        let result = (|| {
            AppendMenuW(
                menu,
                MF_STRING,
                1,
                if tr { w!("Göster") } else { w!("Show") },
            )?;
            AppendMenuW(
                menu,
                MF_STRING,
                2,
                if tr { w!("Durdur") } else { w!("Stop") },
            )?;
            let modes = CreatePopupMenu()?;
            if let Err(err) = AppendMenuW(
                menu,
                MF_POPUP,
                modes.0 as usize,
                if tr { w!("Mod") } else { w!("Mode") },
            ) {
                let _ = DestroyMenu(modes);
                return Err(err);
            }
            AppendMenuW(
                modes,
                MF_STRING,
                3,
                if tr { w!("Simülasyon") } else { w!("Dry run") },
            )?;
            AppendMenuW(
                modes,
                MF_STRING,
                4,
                if tr { w!("Rehber") } else { w!("Guide") },
            )?;
            AppendMenuW(
                modes,
                MF_STRING,
                5,
                if tr {
                    w!("Arka plan")
                } else {
                    w!("Background")
                },
            )?;
            AppendMenuW(
                modes,
                MF_STRING,
                6,
                if tr { w!("Tam kontrol") } else { w!("Drive") },
            )?;
            AppendMenuW(
                menu,
                MF_STRING,
                7,
                if tr { w!("Ayarlar") } else { w!("Settings") },
            )?;
            AppendMenuW(
                menu,
                MF_STRING,
                8,
                if tr { w!("Çıkış") } else { w!("Quit") },
            )?;
            let mut point = POINT::default();
            GetCursorPos(&mut point)?;
            let _ = SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            )
            .0;
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            Ok(match id {
                1 => Some(Event::Show),
                2 => Some(Event::Stop),
                3 => Some(Event::Mode(Mode::DryRun)),
                4 => Some(Event::Mode(Mode::Guide)),
                5 => Some(Event::Mode(Mode::Background)),
                6 => Some(Event::Mode(Mode::Drive)),
                7 => Some(Event::Settings),
                8 => Some(Event::Quit),
                _ => None,
            })
        })();
        let _ = DestroyMenu(menu);
        result
    }
}
