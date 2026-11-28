//! Observation points the native tests use, callable from upstream code without a `cfg(test)`.
//!
//! Each forwards to `native_tests` in a test build and does nothing otherwise, so the hook in an
//! upstream file is one line.

use windows::Win32::Foundation::HWND;

pub(crate) fn paint_invalidated(hwnd: HWND) {
    #[cfg(test)]
    crate::fast::native_tests::paint_invalidated(hwnd);
    #[cfg(not(test))]
    let _ = hwnd;
}

pub(crate) fn present(hwnd: HWND, direct_composition: bool, status: i32) {
    #[cfg(test)]
    crate::fast::native_tests::present(hwnd, direct_composition, status);
    #[cfg(not(test))]
    let _ = (hwnd, direct_composition, status);
}

pub(crate) fn device_removed(status: i32) {
    #[cfg(test)]
    crate::fast::native_tests::device_removed(status);
    #[cfg(not(test))]
    let _ = status;
}

pub(crate) fn recovery_started() {
    #[cfg(test)]
    crate::fast::native_tests::recovery_started();
}

pub(crate) fn recovery_locked() {
    #[cfg(test)]
    crate::fast::native_tests::recovery_locked();
}

pub(crate) fn recovery_finished() {
    #[cfg(test)]
    crate::fast::native_tests::recovery_finished();
}
