//! Low-level hooks thread, kill switch, user-input detection and push-to-talk key
//! (`docs/05-WINDOWS-PLATFORM.md` §4).
//!
//! A [`Guard`] owns a dedicated thread that installs `WH_KEYBOARD_LL` and `WH_MOUSE_LL`
//! hooks, publishes [`GuardEvent`]s on a broadcast channel and exposes a [`KillSwitch`]
//! that fires when the user presses Esc twice within [`KILL_WINDOW_MS`].

mod classify;
mod hook;
mod kill;
mod liveness;
mod ptt;
mod tolerance;

use std::fmt;
use std::sync::Arc;

use skynet_core::config::PointerTolerance;
use skynet_core::ir::MouseButton;
use tokio::sync::broadcast;

pub use classify::{InputSource, classify_keyboard, classify_mouse};
pub use kill::{KILL_WINDOW_MS, KillDetector, KillSwitch};
pub use ptt::{
    PttHotkey, PttHotkeyError, PttModifier, PttOutcome, PttState, button_name, key_name,
};
pub use tolerance::{ASSISTIVE_TOLERANCE_PX, MoveTolerance, NORMAL_TOLERANCE_PX};

use crate::hook::{HookContext, HookThread};
use crate::tolerance::tolerance_px;

/// Capacity of the broadcast channel carrying [`GuardEvent`]s.
const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Events published by the guard thread.
///
/// Only real user input is published: events injected by Skynet itself
/// (`dwExtraInfo == SKYNET_SIGNATURE`) are filtered out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardEvent {
    /// The kill switch fired (two user Esc key-downs within [`KILL_WINDOW_MS`]).
    Kill,
    /// User key-down (including auto-repeat).
    KeyDown {
        /// Virtual-key code.
        vk: u16,
    },
    /// User key-up.
    KeyUp {
        /// Virtual-key code.
        vk: u16,
    },
    /// User mouse movement that exceeded the pointer tolerance.
    MouseMove {
        /// Horizontal displacement in physical pixels since the last event.
        dx: i32,
        /// Vertical displacement in physical pixels since the last event.
        dy: i32,
    },
    /// User mouse button pressed.
    MouseButtonDown {
        /// Button that was pressed.
        button: MouseButton,
    },
    /// User mouse button released.
    MouseButtonUp {
        /// Button that was released.
        button: MouseButton,
    },
    /// Push-to-talk hotkey pressed (default `Ctrl+Space`).
    PttDown,
    /// Push-to-talk hotkey released (or its modifier released).
    PttUp,
}

impl fmt::Display for GuardEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kill => f.write_str("KILL"),
            Self::KeyDown { vk } => write_key(f, "key down", *vk),
            Self::KeyUp { vk } => write_key(f, "key up", *vk),
            Self::MouseMove { dx, dy } => write!(f, "mouse move dx={dx} dy={dy}"),
            Self::MouseButtonDown { button } => {
                write!(f, "mouse button down {}", button_name(*button))
            }
            Self::MouseButtonUp { button } => {
                write!(f, "mouse button up {}", button_name(*button))
            }
            Self::PttDown => f.write_str("ptt down"),
            Self::PttUp => f.write_str("ptt up"),
        }
    }
}

fn write_key(f: &mut fmt::Formatter<'_>, action: &str, vk: u16) -> fmt::Result {
    match key_name(vk) {
        Some(name) => write!(f, "{action} {name} (0x{vk:02X})"),
        None => write!(f, "{action} 0x{vk:02X}"),
    }
}

/// Health of the guard hooks (`docs/05-WINDOWS-PLATFORM.md` §4).
///
/// Live modes (Background/Drive) must refuse to start when the status is
/// [`GuardStatus::Degraded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardStatus {
    /// Both low-level hooks are installed and the hook thread is running.
    Healthy,
    /// A hook could not be installed; the reason says which one.
    Degraded(String),
}

impl GuardStatus {
    /// True for [`GuardStatus::Healthy`].
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy)
    }
}

impl fmt::Display for GuardStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Healthy => f.write_str("healthy"),
            Self::Degraded(reason) => write!(f, "degraded: {reason}"),
        }
    }
}

/// Running guard: hook thread + kill switch + event stream.
///
/// Dropping the guard stops its thread and removes the hooks. Only one guard
/// can be active per process.
pub struct Guard {
    ctx: Arc<HookContext>,
    status: GuardStatus,
    thread: Option<HookThread>,
}

impl Guard {
    /// Starts the guard thread with the given pointer tolerance profile for
    /// user mouse-move detection.
    ///
    /// The push-to-talk hotkey is the default `Ctrl+Space`.
    #[must_use]
    pub fn start(tolerance: PointerTolerance) -> Self {
        Self::start_with_hotkey(tolerance, PttHotkey::DEFAULT)
    }

    /// Starts the guard with a push-to-talk `hotkey` (`[hotkeys] push_to_talk`).
    #[must_use]
    pub fn start_with_hotkey(tolerance: PointerTolerance, hotkey: PttHotkey) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let kill = Arc::new(KillSwitch::new());
        let ctx = Arc::new(HookContext::new(
            events,
            kill,
            tolerance_px(tolerance),
            hotkey,
        ));
        let (status, thread) = hook::spawn(Arc::clone(&ctx));
        Self {
            ctx,
            status,
            thread,
        }
    }

    /// Hook installation status.
    #[must_use]
    pub fn status(&self) -> &GuardStatus {
        &self.status
    }

    /// Subscribes to user-input, kill and push-to-talk events.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<GuardEvent> {
        self.ctx.subscribe()
    }

    /// The shared kill flag, checked before every OS event and watched by async
    /// consumers.
    #[must_use]
    pub fn kill_switch(&self) -> Arc<KillSwitch> {
        self.ctx.kill_switch()
    }

    /// Stops the guard thread and removes the hooks. Idempotent.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.stop();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_format_for_the_cli() {
        assert_eq!(GuardEvent::Kill.to_string(), "KILL");
        assert_eq!(
            GuardEvent::KeyDown { vk: 0x1B }.to_string(),
            "key down Esc (0x1B)"
        );
        assert_eq!(
            GuardEvent::KeyUp { vk: 0x20 }.to_string(),
            "key up Space (0x20)"
        );
        assert_eq!(
            GuardEvent::KeyDown { vk: 0x41 }.to_string(),
            "key down 0x41"
        );
        assert_eq!(
            GuardEvent::MouseMove { dx: 9, dy: -2 }.to_string(),
            "mouse move dx=9 dy=-2"
        );
        assert_eq!(
            GuardEvent::MouseButtonDown {
                button: MouseButton::Left
            }
            .to_string(),
            "mouse button down left"
        );
        assert_eq!(
            GuardEvent::MouseButtonUp {
                button: MouseButton::Middle
            }
            .to_string(),
            "mouse button up middle"
        );
        assert_eq!(GuardEvent::PttDown.to_string(), "ptt down");
        assert_eq!(GuardEvent::PttUp.to_string(), "ptt up");
    }

    #[test]
    fn status_reports_health_and_reason() {
        assert!(GuardStatus::Healthy.is_healthy());
        assert_eq!(GuardStatus::Healthy.to_string(), "healthy");
        let degraded = GuardStatus::Degraded("mouse hook failed".to_owned());
        assert!(!degraded.is_healthy());
        assert_eq!(degraded.to_string(), "degraded: mouse hook failed");
    }
}
