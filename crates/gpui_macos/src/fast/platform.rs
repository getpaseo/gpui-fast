//! Application-level setup gpui-fast adds to `MacPlatform`.

use objc2::{class, msg_send};

/// Turns automatic window tabbing off before any window exists. `NSWindow`
/// asks AppKit for its tab group on creation otherwise, and `tab_bar_visible`
/// then costs a round trip; with tabbing off, `tabGroup` is nil and the query
/// answers immediately. A window that asks for a tabbing identifier re-enables
/// it in its own initialiser.
pub(crate) fn disable_automatic_window_tabbing() {
    unsafe {
        let _: () = msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: false];
    }
}
