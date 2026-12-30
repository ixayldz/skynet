//! `SendInput` based keyboard and mouse injection.
//!
//! Every injected event carries [`SKYNET_SIGNATURE`] in `dwExtraInfo` so the
//! low-level hook can tell Skynet input from real user input
//! (`docs/05-WINDOWS-PLATFORM.md` §3–§4).

use std::fmt;
use std::mem::size_of;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use skynet_core::SKYNET_SIGNATURE;
use skynet_core::ir::{Key, MouseButton, Point};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VIRTUAL_KEY, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::WHEEL_DELTA;

use crate::error::InputError;
use crate::keymap::virtual_key;
use crate::mapping::VirtualScreen;

/// Maximum number of `INPUT` structures submitted in one `SendInput` call.
///
/// Even, so a key-down/key-up pair is never split across two calls.
const MAX_BATCH: usize = 64;
/// Delay between the clicks of a multi-click.
const CLICK_GAP: Duration = Duration::from_millis(30);
/// Number of intermediate moves during a drag.
const DRAG_STEPS: u32 = 8;
/// Delay between drag steps (8 × 15 ms = 120 ms total).
const DRAG_STEP_DELAY: Duration = Duration::from_millis(15);

/// Delay between the pointer positions of a stroke; programs must see each one.
const STROKE_STEP_DELAY: Duration = Duration::from_millis(3);

/// Returns `true` when injection must stop (the kill switch fired).
///
/// Checked before every `SendInput` call (`docs/02-ARCHITECTURE.md` §4: the kill flag is
/// checked before **every** OS event), e.g. `Arc::new(move || kill.is_killed())`.
pub type AbortCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Sends keyboard and mouse input to Windows and tracks held keys/buttons.
///
/// All coordinates are physical screen pixels; use
/// [`frame_to_screen`](crate::frame_to_screen) to convert frame pixels first.
#[derive(Default)]
pub struct Injector {
    held_keys: Vec<Key>,
    held_buttons: Vec<MouseButton>,
    abort: Option<AbortCheck>,
}

impl fmt::Debug for Injector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Injector")
            .field("held_keys", &self.held_keys)
            .field("held_buttons", &self.held_buttons)
            .field("abort", &self.abort.is_some())
            .finish()
    }
}

impl Injector {
    /// Creates an injector with no held keys or buttons and no abort check.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an injector that checks `abort` before every `SendInput` call and stops
    /// with [`InputError::Aborted`] once it returns `true`. Releases are never blocked.
    #[must_use]
    pub fn with_abort(abort: AbortCheck) -> Self {
        Self {
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            abort: Some(abort),
        }
    }

    fn check_abort(&self) -> Result<(), InputError> {
        match &self.abort {
            Some(abort) if abort() => Err(InputError::Aborted),
            _ => Ok(()),
        }
    }

    /// Sends `inputs` in batches, checking the abort flag before each batch.
    fn send(&self, inputs: &[INPUT]) -> Result<(), InputError> {
        self.send_while(inputs, &|| true)
    }

    /// Like [`Injector::send`], and stops as soon as `on_target` is false.
    fn send_while(&self, inputs: &[INPUT], on_target: &dyn Fn() -> bool) -> Result<(), InputError> {
        for chunk in inputs.chunks(MAX_BATCH) {
            self.check_abort()?;
            if !on_target() {
                return Err(InputError::TargetLost);
            }
            send_inputs(chunk)?;
        }
        Ok(())
    }

    /// Types Unicode text into the focused control.
    ///
    /// Every UTF-16 code unit is sent with `KEYEVENTF_UNICODE`, so the active
    /// keyboard layout does not matter. `\n` becomes Enter and `\t` becomes Tab.
    /// Long text is sent in batches with an abort check before each one.
    ///
    /// # Errors
    /// Returns [`InputError::Aborted`] when the kill switch fires (the text is then only
    /// partly typed) or [`InputError::SendInput`] when Windows rejects the events.
    pub fn type_text(&mut self, text: &str) -> Result<(), InputError> {
        self.type_text_while(text, &|| true)
    }

    /// Types `text` like [`Injector::type_text`] while `on_target` holds; it is asked
    /// before every batch, so text never keeps flowing into a window that took the focus.
    ///
    /// # Errors
    /// Returns [`InputError::TargetLost`] when `on_target` is false (the text may then be
    /// partly typed), or the errors of [`Injector::type_text`].
    pub fn type_text_while(
        &mut self,
        text: &str,
        on_target: &dyn Fn() -> bool,
    ) -> Result<(), InputError> {
        let mut inputs = Vec::new();
        for event in text_events(text) {
            match event {
                KeyEvent::Unicode(unit) => {
                    inputs.push(unicode_input(unit, false));
                    inputs.push(unicode_input(unit, true));
                }
                KeyEvent::Virtual(vk) => {
                    let vk = VIRTUAL_KEY(vk);
                    inputs.push(keyboard_input(vk, false, false));
                    inputs.push(keyboard_input(vk, true, false));
                }
            }
        }
        self.send_while(&inputs, on_target)
    }

    /// Presses a key chord such as `[Ctrl, T]` and releases it again.
    ///
    /// Modifiers go down first (in chord order), then every other key is
    /// pressed and released, then the modifiers come up in reverse order.
    /// The whole chord goes out in one `SendInput` call so no modifier is left down.
    ///
    /// # Errors
    /// Returns [`InputError::EmptyChord`] for an empty chord,
    /// [`InputError::UnsupportedKey`] for unmappable keys, [`InputError::Aborted`],
    /// or [`InputError::SendInput`] when Windows rejects the events.
    pub fn keys(&mut self, chord: &[Key]) -> Result<(), InputError> {
        if chord.is_empty() {
            return Err(InputError::EmptyChord);
        }
        let mut modifiers = Vec::new();
        let mut others = Vec::new();
        for key in chord {
            if key.is_modifier() {
                modifiers.push(*key);
            } else {
                others.push(*key);
            }
        }

        let mut inputs = Vec::new();
        for key in &modifiers {
            let mapped = virtual_key(*key)?;
            inputs.push(keyboard_input(mapped.vk, false, mapped.extended));
        }
        for key in &others {
            let mapped = virtual_key(*key)?;
            inputs.push(keyboard_input(mapped.vk, false, mapped.extended));
            inputs.push(keyboard_input(mapped.vk, true, mapped.extended));
        }
        for key in modifiers.iter().rev() {
            let mapped = virtual_key(*key)?;
            inputs.push(keyboard_input(mapped.vk, true, mapped.extended));
        }
        self.check_abort()?;
        send_inputs(&inputs)
    }

    /// Holds a key down until [`Injector::release_key`] or [`Injector::release_all`].
    ///
    /// # Errors
    /// Returns [`InputError::UnsupportedKey`], [`InputError::Aborted`] or
    /// [`InputError::SendInput`].
    pub fn hold_key(&mut self, key: Key) -> Result<(), InputError> {
        if self.held_keys.contains(&key) {
            return Ok(());
        }
        let mapped = virtual_key(key)?;
        self.send(&[keyboard_input(mapped.vk, false, mapped.extended)])?;
        self.held_keys.push(key);
        held_registry().keys.push(key);
        Ok(())
    }

    /// Releases a key previously held with [`Injector::hold_key`].
    ///
    /// Keys that are not held are ignored. Never blocked by the abort check.
    ///
    /// # Errors
    /// Returns [`InputError::SendInput`] when Windows rejects the event; the key
    /// stays tracked so a later [`Injector::release_all`] can retry.
    pub fn release_key(&mut self, key: Key) -> Result<(), InputError> {
        if !self.held_keys.contains(&key) {
            return Ok(());
        }
        let mapped = virtual_key(key)?;
        send_inputs(&[keyboard_input(mapped.vk, true, mapped.extended)])?;
        self.held_keys.retain(|held| *held != key);
        forget_key(key);
        Ok(())
    }

    /// Holds a mouse button down at the current pointer position.
    ///
    /// # Errors
    /// Returns [`InputError::Aborted`] or [`InputError::SendInput`].
    pub fn hold_mouse(&mut self, button: MouseButton) -> Result<(), InputError> {
        if self.held_buttons.contains(&button) {
            return Ok(());
        }
        let (down, _) = button_flags(button);
        self.send(&[mouse_input(down, 0, 0, 0)])?;
        self.held_buttons.push(button);
        held_registry().buttons.push(button);
        Ok(())
    }

    /// Releases a mouse button previously held with [`Injector::hold_mouse`].
    ///
    /// Never blocked by the abort check.
    ///
    /// # Errors
    /// Returns [`InputError::SendInput`] when Windows rejects the event; the
    /// button stays tracked so a later [`Injector::release_all`] can retry.
    pub fn release_mouse(&mut self, button: MouseButton) -> Result<(), InputError> {
        if !self.held_buttons.contains(&button) {
            return Ok(());
        }
        let (_, up) = button_flags(button);
        send_inputs(&[mouse_input(up, 0, 0, 0)])?;
        self.held_buttons.retain(|held| *held != button);
        forget_button(button);
        Ok(())
    }

    /// Moves the pointer to a physical screen point.
    ///
    /// # Errors
    /// Returns [`InputError::NoVirtualScreen`] when Windows reports no usable
    /// screen, [`InputError::Aborted`], or [`InputError::SendInput`].
    pub fn move_to(&mut self, point: Point) -> Result<(), InputError> {
        let screen = VirtualScreen::current().ok_or(InputError::NoVirtualScreen)?;
        let (x, y) = screen.to_absolute(point.x, point.y);
        self.send(&[mouse_input(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            x,
            y,
            0,
        )])
    }

    /// Moves to `at` and clicks `count` times (`1..=3`).
    ///
    /// # Errors
    /// Returns [`InputError::InvalidClickCount`] for counts outside `1..=3`,
    /// [`InputError::Aborted`], or the errors of [`Injector::move_to`] / `SendInput`.
    pub fn click(&mut self, at: Point, button: MouseButton, count: u8) -> Result<(), InputError> {
        if !(1..=3).contains(&count) {
            return Err(InputError::InvalidClickCount(count));
        }
        self.move_to(at)?;
        let (down, up) = button_flags(button);
        for index in 0..count {
            // Down and up go out together so an abort never leaves the button pressed.
            self.send(&[mouse_input(down, 0, 0, 0), mouse_input(up, 0, 0, 0)])?;
            if index + 1 < count {
                sleep(CLICK_GAP);
            }
        }
        Ok(())
    }

    /// Scrolls the wheel by `dx`/`dy` notches, optionally moving to `at` first.
    ///
    /// Positive `dy` scrolls up, positive `dx` scrolls right (the Action IR
    /// convention: `scroll 0 -N` scrolls down).
    ///
    /// # Errors
    /// Returns [`InputError::Aborted`] or [`InputError::SendInput`].
    pub fn scroll(&mut self, at: Option<Point>, dx: i32, dy: i32) -> Result<(), InputError> {
        if let Some(point) = at {
            self.move_to(point)?;
        }
        let mut inputs = Vec::new();
        if dy != 0 {
            inputs.push(mouse_input(MOUSEEVENTF_WHEEL, 0, 0, wheel_data(dy)));
        }
        if dx != 0 {
            inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, 0, 0, wheel_data(dx)));
        }
        self.send(&inputs)
    }

    /// Drags from `from` to `to` in 8 steps over 120 ms.
    ///
    /// # Errors
    /// Returns [`InputError::Aborted`] or [`InputError::SendInput`]. The button is
    /// released on a best-effort basis before any error is returned.
    pub fn drag(&mut self, from: Point, to: Point, button: MouseButton) -> Result<(), InputError> {
        self.move_to(from)?;
        let (down, up) = button_flags(button);
        self.send(&[mouse_input(down, 0, 0, 0)])?;
        for step in 1..=DRAG_STEPS {
            let t = f64::from(step) / f64::from(DRAG_STEPS);
            let point = Point::new(lerp(from.x, to.x, t), lerp(from.y, to.y, t));
            if let Err(err) = self.move_to(point) {
                let _ = send_inputs(&[mouse_input(up, 0, 0, 0)]);
                return Err(err);
            }
            sleep(DRAG_STEP_DELAY);
        }
        // The release is never blocked by the abort check.
        send_inputs(&[mouse_input(up, 0, 0, 0)])
    }

    /// Moves along `path` with the left button held: one stroke of a pencil.
    ///
    /// # Errors
    /// Returns [`InputError::Aborted`], [`InputError::TargetLost`] when `on_target` turns
    /// false on the way, or [`InputError::SendInput`]. The button is released first.
    pub fn stroke(
        &mut self,
        path: &[Point],
        on_target: &dyn Fn(Point) -> bool,
    ) -> Result<(), InputError> {
        let Some((first, rest)) = path.split_first() else {
            return Ok(());
        };
        if !on_target(*first) {
            return Err(InputError::TargetLost);
        }
        self.move_to(*first)?;
        self.hold_mouse(MouseButton::Left)?;
        let mut result = Ok(());
        for point in rest {
            result = if on_target(*point) {
                self.move_to(*point)
            } else {
                Err(InputError::TargetLost)
            };
            if result.is_err() {
                break;
            }
            sleep(STROKE_STEP_DELAY);
        }
        // The release is never blocked by the abort check.
        self.release_mouse(MouseButton::Left)?;
        result
    }

    /// Releases every held key and mouse button.
    ///
    /// Never fails: errors are logged and the remaining items are still
    /// released. Called from [`Drop`], so a panic also releases input.
    pub fn release_all(&mut self) {
        while let Some(button) = self.held_buttons.pop() {
            forget_button(button);
            let (_, up) = button_flags(button);
            if let Err(err) = send_inputs(&[mouse_input(up, 0, 0, 0)]) {
                tracing::warn!(%err, "failed to release a held mouse button");
            }
        }
        while let Some(key) = self.held_keys.pop() {
            forget_key(key);
            let Ok(mapped) = virtual_key(key) else {
                continue;
            };
            if let Err(err) = send_inputs(&[keyboard_input(mapped.vk, true, mapped.extended)]) {
                tracing::warn!(%err, "failed to release a held key");
            }
        }
    }
}

/// Every key and button any injector in this process holds down, so a panic in any thread
/// can release them (NFR-8) without reaching the injector that pressed them.
#[derive(Debug, Default)]
struct Held {
    keys: Vec<Key>,
    buttons: Vec<MouseButton>,
}

static HELD: std::sync::Mutex<Held> = std::sync::Mutex::new(Held {
    keys: Vec::new(),
    buttons: Vec::new(),
});

fn held_registry() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn forget_key(key: Key) {
    let mut held = held_registry();
    if let Some(at) = held.keys.iter().position(|k| *k == key) {
        held.keys.remove(at);
    }
}

fn forget_button(button: MouseButton) {
    let mut held = held_registry();
    if let Some(at) = held.buttons.iter().position(|b| *b == button) {
        held.buttons.remove(at);
    }
}

/// Takes the keys and buttons still held by any injector (and forgets them).
fn take_held() -> (Vec<Key>, Vec<MouseButton>) {
    // `try_lock`: a panic while the registry is locked must not deadlock the panic hook.
    let mut held = match HELD.try_lock() {
        Ok(held) => held,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return (Vec::new(), Vec::new()),
    };
    (
        std::mem::take(&mut held.keys),
        std::mem::take(&mut held.buttons),
    )
}

/// Releases every key and button still held by Skynet in this process. Call it from a panic
/// hook (NFR-8); it never blocks and ignores errors.
pub fn release_held_input() {
    let (keys, buttons) = take_held();
    for button in buttons {
        let (_, up) = button_flags(button);
        let _ = send_inputs(&[mouse_input(up, 0, 0, 0)]);
    }
    for key in keys {
        if let Ok(mapped) = virtual_key(key) {
            let _ = send_inputs(&[keyboard_input(mapped.vk, true, mapped.extended)]);
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// One keyboard event before it is turned into an `INPUT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyEvent {
    /// A UTF-16 code unit sent with `KEYEVENTF_UNICODE`.
    Unicode(u16),
    /// A virtual-key code sent normally.
    Virtual(u16),
}

fn text_events(text: &str) -> Vec<KeyEvent> {
    let mut events = Vec::new();
    for c in text.chars() {
        match c {
            '\n' => events.push(KeyEvent::Virtual(VK_RETURN.0)),
            '\t' => events.push(KeyEvent::Virtual(VK_TAB.0)),
            _ => {
                let mut buffer = [0u16; 2];
                for unit in c.encode_utf16(&mut buffer) {
                    events.push(KeyEvent::Unicode(*unit));
                }
            }
        }
    }
    events
}

fn keyboard_input(vk: VIRTUAL_KEY, up: bool, extended: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SKYNET_SIGNATURE,
            },
        },
    }
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SKYNET_SIGNATURE,
            },
        },
    }
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SKYNET_SIGNATURE,
            },
        },
    }
}

fn button_flags(button: MouseButton) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match button {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

fn wheel_data(notches: i32) -> u32 {
    let delta = i32::try_from(WHEEL_DELTA).unwrap_or(120);
    notches.wrapping_mul(delta) as u32
}

fn lerp(from: i32, to: i32, t: f64) -> i32 {
    let value = f64::from(from) + (f64::from(to) - f64::from(from)) * t;
    // Saturating cast: values outside the i32 range are clamped by Rust.
    value.round() as i32
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), InputError> {
    for chunk in inputs.chunks(MAX_BATCH) {
        let requested = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
        // SAFETY: `chunk` is a slice of initialized INPUT values and `size` is
        // the exact size of one INPUT, as required by SendInput.
        let sent = unsafe { SendInput(chunk, size) };
        if sent != requested {
            // SAFETY: GetLastError has no preconditions and reads thread state.
            let code = unsafe { GetLastError() }.0;
            return Err(InputError::SendInput {
                sent,
                requested,
                code,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_registry_tracks_and_hands_out_held_input() {
        // Bookkeeping only: no input is sent.
        held_registry().keys.push(Key::Ctrl);
        held_registry().buttons.push(MouseButton::Left);
        forget_key(Key::Shift); // not held: ignored
        let (keys, buttons) = take_held();
        assert!(keys.contains(&Key::Ctrl), "{keys:?}");
        assert!(buttons.contains(&MouseButton::Left));
        assert!(take_held().0.is_empty(), "taken once");
    }

    #[test]
    fn types_ascii_as_unicode_events() {
        assert_eq!(
            text_events("ab"),
            vec![
                KeyEvent::Unicode(u16::from(b'a')),
                KeyEvent::Unicode(u16::from(b'b')),
            ]
        );
    }

    #[test]
    fn maps_newline_and_tab_to_virtual_keys() {
        assert_eq!(
            text_events("a\nb\tc"),
            vec![
                KeyEvent::Unicode(u16::from(b'a')),
                KeyEvent::Virtual(VK_RETURN.0),
                KeyEvent::Unicode(u16::from(b'b')),
                KeyEvent::Virtual(VK_TAB.0),
                KeyEvent::Unicode(u16::from(b'c')),
            ]
        );
    }

    #[test]
    fn encodes_non_ascii_as_utf16_code_units() {
        assert_eq!(text_events("ğ"), vec![KeyEvent::Unicode(0x011F_u16)]);
        assert_eq!(
            text_events("😀"),
            vec![KeyEvent::Unicode(0xD83D), KeyEvent::Unicode(0xDE00)]
        );
    }

    #[test]
    fn wheel_data_uses_notches_of_120() {
        assert_eq!(wheel_data(1), 120);
        assert_eq!(wheel_data(-1), (-120i32) as u32);
        assert_eq!(wheel_data(0), 0);
    }

    #[test]
    fn empty_chord_is_rejected() {
        let mut injector = Injector::new();
        assert_eq!(injector.keys(&[]), Err(InputError::EmptyChord));
    }

    #[test]
    fn invalid_click_counts_are_rejected_before_injection() {
        let mut injector = Injector::new();
        let at = Point::new(0, 0);
        assert_eq!(
            injector.click(at, MouseButton::Left, 0),
            Err(InputError::InvalidClickCount(0))
        );
        assert_eq!(
            injector.click(at, MouseButton::Left, 4),
            Err(InputError::InvalidClickCount(4))
        );
    }

    #[test]
    fn aborted_injector_sends_nothing() {
        // The abort check runs before SendInput, so this test injects no real input.
        let mut injector = Injector::with_abort(Arc::new(|| true));
        assert_eq!(injector.type_text("hello"), Err(InputError::Aborted));
        assert_eq!(injector.keys(&[Key::Enter]), Err(InputError::Aborted));
        assert_eq!(injector.hold_key(Key::Shift), Err(InputError::Aborted));
        assert_eq!(
            injector.hold_mouse(MouseButton::Left),
            Err(InputError::Aborted)
        );
        assert_eq!(injector.scroll(None, 0, -3), Err(InputError::Aborted));
        assert!(format!("{injector:?}").contains("abort: true"));
    }

    #[test]
    fn abort_check_is_consulted_every_call() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let injector = Injector::with_abort(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            true
        }));
        assert_eq!(injector.check_abort(), Err(InputError::Aborted));
        assert_eq!(injector.check_abort(), Err(InputError::Aborted));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
