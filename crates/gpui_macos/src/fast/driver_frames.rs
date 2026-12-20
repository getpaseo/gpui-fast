//! Frames for a test driver while a window's display link is silent.
//!
//! A view's `CADisplayLink` does not tick while its window is ordered out or
//! minimized, or while the display sleeps. In the driver's background mode
//! (`test_active`) such a window still counts as visible and has to keep
//! drawing, so a timer runs the frames the link would have.

use std::{rc::Rc, time::Duration};

use gpui_apple::display_link::DisplayLinkFrames;
use parking_lot::Mutex;

use crate::window::{MacWindowState, display_link_frame};

const INTERVAL: Duration = Duration::from_millis(16);

/// Keeps the window drawing under a background test driver, for as long as it
/// is open.
pub(crate) fn keep_drawing(
    state: &Rc<Mutex<MacWindowState>>,
    frames: Option<Rc<DisplayLinkFrames>>,
) {
    let Some(frames) = frames else {
        return;
    };
    if !crate::fast::test_active::in_background() {
        return;
    }
    let (foreground, background) = {
        let state = state.lock();
        (
            state.foreground_executor.clone(),
            state.background_executor.clone(),
        )
    };
    let state = Rc::downgrade(state);
    foreground
        .spawn(async move {
            loop {
                background.timer(INTERVAL).await;
                let Some(state) = state.upgrade() else {
                    break;
                };
                let link = frames.debug_state();
                if !link.attached {
                    break;
                }
                if link.active && !link.paused && crate::fast::scroll_input::is_silent(&frames) {
                    display_link_frame(&state);
                }
            }
        })
        .detach();
}
