//! Windows integration: the USB transport, the playback service, HTTP and
//! shell shortcuts.

pub mod http;
mod overlapped;
mod security;
pub mod service;
pub mod shortcut;
pub mod usb;
mod usb_diagnostics;

/// Encodes text as the NUL-terminated UTF-16 string that Windows expects.
pub(crate) fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Copies a NUL-terminated UTF-16 string that Windows returned.
/// `None` means the pointer is null or the text is not valid UTF-16.
///
/// # Safety
///
/// A non-null `text` must point to a NUL-terminated UTF-16 string.
pub(crate) unsafe fn string_from_wide(text: *const u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let units = unsafe {
        let length = (0..).take_while(|&index| *text.add(index) != 0).count();
        std::slice::from_raw_parts(text, length)
    };
    String::from_utf16(units).ok()
}
