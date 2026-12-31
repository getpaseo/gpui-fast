//! The frame rate a window's display link asks for.
//!
//! A link with no preference leaves the rate to the system, which on a
//! variable-refresh display (ProMotion) may run it below the display's
//! fastest while frames are being scrolled or animated.

use objc2_quartz_core::CAFrameRateRange;

use crate::display_link::{DisplayLinkFrames, MetalFrames};

/// The slowest rate accepted from a display faster than this when the system
/// will not run it at its fastest.
const FLOOR: f32 = 80.;

/// The range asking for `max_fps`, a display's fastest rate.
pub(crate) fn range(max_fps: f32) -> CAFrameRateRange {
    CAFrameRateRange {
        minimum: max_fps.min(FLOOR),
        maximum: max_fps,
        preferred: max_fps,
    }
}

/// The range asking for `max_fps`, a display's fastest rate, or `None` when
/// the display reports no positive rate.
pub(crate) fn range_for_fps(max_fps: isize) -> Option<CAFrameRateRange> {
    (max_fps > 0).then(|| range(max_fps as f32))
}

impl DisplayLinkFrames {
    /// Asks the link to tick at `max_fps`, the fastest rate of the display its
    /// window is on. A rate of zero or less, a display not reporting one,
    /// changes nothing. A rebuilt link has to be asked again.
    #[doc(hidden)]
    pub fn fast_prefer_frame_rate(&self, max_fps: isize) {
        if let Some(range) = range_for_fps(max_fps) {
            self.link.borrow().link.setPreferredFrameRateRange(range);
        }
    }
}

impl MetalFrames {
    /// Asks the link to tick at `max_fps`, the fastest rate of the display its
    /// window is on. A rate of zero or less changes nothing. Saved across
    /// re-attaches so occlusion/sleep recovery preserves the screen's rate.
    #[doc(hidden)]
    pub fn fast_prefer_frame_rate(&self, max_fps: isize) {
        if let Some(range) = range_for_fps(max_fps) {
            self.set_preferred_frame_rate_range(range);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{range, range_for_fps};

    #[test]
    fn the_display_is_asked_for_its_fastest_rate() {
        for (max_fps, minimum) in [(60., 60.), (75., 75.), (120., 80.), (144., 80.)] {
            let range = range(max_fps);
            assert_eq!(
                (range.minimum, range.maximum, range.preferred),
                (minimum, max_fps, max_fps)
            );
        }
    }

    #[test]
    fn non_positive_frame_rates_produce_no_range() {
        assert!(range_for_fps(0).is_none());
        assert!(range_for_fps(-120).is_none());
        let range = range_for_fps(120).expect("positive rate produces a range");
        assert_eq!(
            (range.minimum, range.maximum, range.preferred),
            (80.0, 120.0, 120.0)
        );
    }
}
