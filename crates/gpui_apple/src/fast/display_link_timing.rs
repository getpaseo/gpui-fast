//! When a window's display link last ticked, for work paced by the frame.

use crate::display_link::DisplayLinkFrames;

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
