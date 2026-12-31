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
    /// within `threshold` seconds.
    #[doc(hidden)]
    pub fn fast_is_silent_since_resume(&self, threshold: f64) -> bool {
        self.is_silent_since_resume(threshold)
    }

    /// Detaches the underlying `CAMetalDisplayLink` while preserving logical
    /// active/paused demand so a background test driver can draw through
    /// `CAMetalLayer::nextDrawable()`.
    #[doc(hidden)]
    pub fn fast_detach_keeping_active(&self) {
        self.detach_source();
    }
}
