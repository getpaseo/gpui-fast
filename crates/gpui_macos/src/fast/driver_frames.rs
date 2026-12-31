//! Frames for a test driver while a window's `CAMetalDisplayLink` is silent.
//!
//! `CAMetalDisplayLink` does not tick while its window is ordered out, covered,
//! or minimized, or while the display sleeps. In the driver's background mode
//! (`test_active`) such a window still counts as visible and has to keep
//! drawing.
//!
//! Calling `CAMetalLayer::nextDrawable()` while a `CAMetalDisplayLink` is
//! attached (even paused) deadlocks on macOS 27. Once silence is confirmed past
//! the resume grace period, this loop invalidates the link while keeping
//! logical demand active, switches the renderer to `DisplayLinkMode::Detached`,
//! and drives frames through `nextDrawable()` on a timer. If AppKit later
//! re-attaches the link (for example on `windowDidChangeOcclusionState`), the
//! loop automatically stands down until the link goes silent again.

use std::{rc::Rc, sync::atomic::Ordering, time::Duration};

use gpui_apple::display_link::MetalFrames;
use parking_lot::Mutex;

use crate::window::{MacWindowState, driver_frame};

const INTERVAL: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TickAction {
    Exit,
    Wait,
    DetachAndDraw,
    DrawDetached,
}

fn decide_tick(
    invalidated: bool,
    closed: bool,
    attached: bool,
    active: bool,
    paused: bool,
    silent_since_resume: bool,
) -> TickAction {
    if invalidated || closed {
        return TickAction::Exit;
    }
    if !active || paused {
        return TickAction::Wait;
    }
    if attached {
        if silent_since_resume {
            TickAction::DetachAndDraw
        } else {
            TickAction::Wait
        }
    } else {
        TickAction::DrawDetached
    }
}

/// Keeps the window drawing under a background test driver, for as long as it
/// is open.
pub(crate) fn keep_drawing(state: &Rc<Mutex<MacWindowState>>, frames: Option<Rc<MetalFrames>>) {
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
                let closed = state.lock().closed.load(Ordering::Acquire);
                let link = frames.debug_state();
                let silent =
                    link.attached && crate::fast::scroll_input::is_silent_since_resume(&frames);
                match decide_tick(
                    frames.is_invalidated(),
                    closed,
                    link.attached,
                    link.active,
                    link.paused,
                    silent,
                ) {
                    TickAction::Exit => break,
                    TickAction::Wait => continue,
                    TickAction::DetachAndDraw => {
                        // Invalidate CAMetalDisplayLink before switching the
                        // renderer to `Detached` so `nextDrawable()` never runs
                        // while the link is still attached to the layer.
                        frames.detach_keeping_active();
                        if !frames.is_attached() {
                            state.lock().renderer.set_display_link_attached(false);
                        }
                        let link = frames.debug_state();
                        if !link.attached && link.active && !link.paused {
                            driver_frame(&state, &frames);
                        }
                    }
                    TickAction::DrawDetached => {
                        driver_frame(&state, &frames);
                    }
                }
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{TickAction, decide_tick};

    #[test]
    fn exits_when_invalidated_or_closed() {
        assert_eq!(
            decide_tick(true, false, true, true, false, true),
            TickAction::Exit
        );
        assert_eq!(
            decide_tick(false, true, false, true, false, false),
            TickAction::Exit
        );
    }

    #[test]
    fn waits_when_inactive_paused_or_attached_and_ticking() {
        assert_eq!(
            decide_tick(false, false, true, false, false, true),
            TickAction::Wait
        );
        assert_eq!(
            decide_tick(false, false, true, true, true, true),
            TickAction::Wait
        );
        assert_eq!(
            decide_tick(false, false, false, true, true, true),
            TickAction::Wait
        );
        assert_eq!(
            decide_tick(false, false, true, true, false, false),
            TickAction::Wait
        );
    }

    #[test]
    fn detaches_silent_attached_link_and_draws_while_detached() {
        assert_eq!(
            decide_tick(false, false, true, true, false, true),
            TickAction::DetachAndDraw
        );
        assert_eq!(
            decide_tick(false, false, false, true, false, false),
            TickAction::DrawDetached
        );
    }
}
