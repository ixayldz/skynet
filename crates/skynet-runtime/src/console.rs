//! Hidden terminal input for `skynet keys set` (`docs/10-CONFIG.md` §4).
//!
//! Echo is turned off only when stdin is a real console; piped input (scripts, tests) is read
//! normally. The previous console mode is restored on every path, including errors.

use std::io::{self, Write};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};

/// Prints `prompt` and reads one line with terminal echo disabled when possible.
///
/// # Errors
/// Returns an I/O error when the terminal cannot be read or its mode cannot be changed.
pub fn read_password(prompt: &str) -> io::Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    let stdin = io::stdin();
    let mut line = String::new();
    if let Some(handle) = console_handle() {
        let guard = EchoOff::new(handle)?;
        stdin.read_line(&mut line)?;
        drop(guard);
        // The Enter the user pressed was not echoed; end the prompt line on stderr.
        eprintln!();
    } else {
        stdin.read_line(&mut line)?;
    }
    Ok(trim_line_ending(line))
}

fn console_handle() -> Option<HANDLE> {
    // SAFETY: GetStdHandle only reads the standard handle table.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.ok()?;
    let mut mode = CONSOLE_MODE(0);
    // SAFETY: `handle` came from GetStdHandle and `mode` is a valid local out-pointer.
    unsafe { GetConsoleMode(handle, &raw mut mode) }.ok()?;
    Some(handle)
}

struct EchoOff {
    handle: HANDLE,
    saved: CONSOLE_MODE,
}

impl EchoOff {
    fn new(handle: HANDLE) -> io::Result<Self> {
        let mut mode = CONSOLE_MODE(0);
        // SAFETY: `handle` is the console input handle; `mode` is a valid out-pointer.
        unsafe { GetConsoleMode(handle, &raw mut mode) }
            .map_err(|err| io::Error::other(err.to_string()))?;
        let saved = mode;
        let without_echo = CONSOLE_MODE(mode.0 & !ENABLE_ECHO_INPUT.0);
        // SAFETY: both arguments are valid; the previous mode is restored in Drop.
        unsafe { SetConsoleMode(handle, without_echo) }
            .map_err(|err| io::Error::other(err.to_string()))?;
        Ok(Self { handle, saved })
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        // SAFETY: `handle` was valid when the guard was created.
        unsafe { SetConsoleMode(self.handle, self.saved).ok() };
    }
}

fn trim_line_ending(mut line: String) -> String {
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_windows_and_unix_line_endings() {
        assert_eq!(trim_line_ending("sk-test\r\n".to_owned()), "sk-test");
        assert_eq!(trim_line_ending("sk-test\n".to_owned()), "sk-test");
        assert_eq!(trim_line_ending("sk-test".to_owned()), "sk-test");
        assert_eq!(trim_line_ending(String::new()), "");
    }
}
