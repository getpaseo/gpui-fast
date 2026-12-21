//! Asks a window's view display link for the rate of the screen it is on.

use gpui_apple::display_link::DisplayLinkFrames;
use objc2::{msg_send, runtime::AnyObject};

/// To be called whenever the link may be new or the window on another screen.
pub(crate) fn follow_screen(frames: &DisplayLinkFrames, native_window: *mut AnyObject) {
    // SAFETY: the window's own `NSWindow`, alive while its state is, and
    // `maximumFramesPerSecond` is `NSScreen`'s since macOS 12, older than the
    // view display link. A null screen, a window on none, is not messaged.
    let max_fps: isize = unsafe {
        let screen: *mut AnyObject = msg_send![native_window, screen];
        if screen.is_null() {
            return;
        }
        msg_send![screen, maximumFramesPerSecond]
    };
    frames.fast_prefer_frame_rate(max_fps);
}
