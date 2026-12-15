//! COM apartment guard and RAII wrapper for UIA `VARIANT` values.

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VARIANT, VariantClear};

use crate::error::UiaError;

/// An initialized COM apartment; uninitializes COM on drop.
pub(crate) struct ComApartment;

impl ComApartment {
    /// Initializes a multi-threaded COM apartment on the current thread.
    pub(crate) fn init_mta() -> Result<Self, UiaError> {
        // SAFETY: no reserved argument is required; COM is initialized for this dedicated thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self)
        } else {
            Err(UiaError::ComInit { code: hr.0 })
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: this guard only exists after a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Owns one `VARIANT` returned by UI Automation and clears it on drop.
pub(crate) struct OwnedVariant(pub(crate) VARIANT);

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        // SAFETY: the wrapped VARIANT came from a successful UIA call and is cleared exactly once.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}
