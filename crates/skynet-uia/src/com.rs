//! COM apartment guard, RAII wrapper for UIA `VARIANT` values and small VARIANT helpers.

use skynet_core::ir::Rect;
use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{VARIANT, VariantClear, VariantToInt32ArrayAlloc};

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

/// Copies a `VT_I4 | VT_ARRAY` VARIANT into a `Vec<i32>` and frees the temporary array.
pub(crate) fn variant_to_i32_array(variant: &VARIANT) -> Vec<i32> {
    // SAFETY: `VariantToInt32ArrayAlloc` allocates a CoTaskMem i32 array only on success;
    // the array is copied out and freed once.
    unsafe {
        let mut pointer: *mut i32 = std::ptr::null_mut();
        let mut count: u32 = 0;
        if VariantToInt32ArrayAlloc(variant, &mut pointer, &mut count).is_err() || pointer.is_null()
        {
            return Vec::new();
        }
        let ids = if count == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(pointer, count as usize).to_vec()
        };
        CoTaskMemFree(Some(pointer.cast()));
        ids
    }
}

/// Converts a Win32 `RECT` to an optional nonzero-size [`Rect`].
pub(crate) fn rect_to_rect(rect: RECT) -> Option<Rect> {
    let width = rect.right.saturating_sub(rect.left);
    let height = rect.bottom.saturating_sub(rect.top);
    (width > 0 && height > 0).then_some(Rect::new(rect.left, rect.top, width, height))
}
