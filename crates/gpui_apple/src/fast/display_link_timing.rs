//! When a window's display link last ticked, for work paced by the frame.

use crate::display_link::{DisplayLinkFrames, MetalFrames};

impl DisplayLinkFrames {
    /// The link's `timestamp` and `targetTimestamp`: the vsync of its latest
    /// tick and when the frame made then reaches the display, in seconds since
    /// startup.
    #[doc(hidden)]
    pub fn fast_tick(&self) -> (f64, f64) {
        let link = self.link.borrow();
        (link.link.timestamp(), link.link.targetTimestamp())
    }
}

impl MetalFrames {
    /// The link's estimated tick `timestamp` and `targetTimestamp`, in seconds
    /// since startup.
    #[doc(hidden)]
    pub fn fast_tick(&self) -> (f64, f64) {
        self.last_tick()
    }

    /// Whether the link has delivered neither a tick nor a resume from pause
    /// within `threshold` seconds of `now`.
    #[doc(hidden)]
    pub fn fast_is_silent_since_resume(&self, now: f64, threshold: f64) -> bool {
        self.is_silent_since_resume(now, threshold)
    }
}
