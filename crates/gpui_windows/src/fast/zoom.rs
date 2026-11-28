//! Zooming a window that is already zoomed restores it.
//!
//! `Window::zoom_window` toggles the zoomed state on macOS and Linux. On
//! Windows it only ever maximized, so a window could not be restored through
//! it.

use gpui_util::ResultExt;
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        IsZoomed, SHOW_WINDOW_CMD, SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync,
    },
};

pub(crate) fn command(zoomed: bool) -> SHOW_WINDOW_CMD {
    if zoomed { SW_RESTORE } else { SW_MAXIMIZE }
}

/// Maximizes the window, or restores it when it is already zoomed.
pub(crate) fn toggle(hwnd: HWND) {
    unsafe {
        ShowWindowAsync(hwnd, command(IsZoomed(hwnd).as_bool()))
            .ok()
            .log_err();
    }
}

#[cfg(test)]
mod tests {
    use super::{SW_MAXIMIZE, SW_RESTORE, command};

    #[test]
    fn a_zoomed_window_is_restored_and_any_other_is_maximized() {
        assert_eq!(command(true), SW_RESTORE);
        assert_eq!(command(false), SW_MAXIMIZE);
    }
}
