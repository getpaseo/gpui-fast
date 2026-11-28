//! Holding back presenting while content settles.
//!
//! While a hold answers true, frames are still drawn but not presented: the
//! window keeps showing the last frame it presented.

use crate::{App, Window, window::draw_in_progress};
use std::rc::Rc;

/// A window's presentation hold: a callback that answers true while presenting
/// should wait.
#[derive(Default)]
pub(crate) struct PresentationHold(Option<Rc<dyn Fn() -> bool>>);

impl PresentationHold {
    fn held(&self) -> bool {
        self.0.as_ref().is_some_and(|hold| hold())
    }
}

/// Whether `window` is holding back presenting right now.
pub(crate) fn held(window: &Window) -> bool {
    PresentationHold::held(&window.presentation_hold)
}

/// Presents the frame just drawn, unless the window's hold is up.
pub(crate) fn present_unless_held(window: &mut Window) {
    if !held(window) {
        window.present();
    }
}

impl Window {
    /// Holds back presenting while `hold` answers true: frames are still drawn,
    /// and the window keeps showing the last frame it presented, for content
    /// whose layout takes a few frames to settle. The window asks again every
    /// frame, so `hold` should stop answering true by itself, such as after a
    /// deadline. `None` removes the hold.
    pub fn set_presentation_hold(&mut self, hold: Option<Rc<dyn Fn() -> bool>>) {
        self.presentation_hold = PresentationHold(hold);
    }

    /// While a presentation hold is set, draws a dirty window now instead of on
    /// the next frame request, without presenting it: presenting stays with the
    /// frame request, which asks the hold. Content that takes several rounds of
    /// layout to settle then does not wait a frame interval for each. Does
    /// nothing without a hold, during a draw, or when the window is clean.
    pub fn draw_while_held(&mut self, cx: &mut App) {
        if self.presentation_hold.0.is_none() || draw_in_progress() || !self.invalidator.is_dirty()
        {
            return;
        }
        self.draw(cx).clear(cx);
    }
}
