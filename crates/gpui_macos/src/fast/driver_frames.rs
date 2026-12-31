//! Frames for a test driver while a window's `CAMetalDisplayLink` is silent.
//!
//! `CAMetalDisplayLink` does not tick while its window is ordered out, covered,
//! or minimized, or while the display sleeps. In the driver's background mode
//! (`test_active`) such a window still counts as visible and has to keep
//! drawing.
//!
//! Calling `CAMetalLayer::nextDrawable()` while a `CAMetalDisplayLink` is
//! attached (even paused) deadlocks on macOS 27. Once silence is confirmed past
//! the resume grace period, this loop asks `MacWindowState` to invalidate the
//! link while keeping logical demand active and switch the renderer to
//! `DisplayLinkMode::Detached` under one lock, then drives frames through
//! `nextDrawable()` on a timer. If AppKit later re-attaches the link (for
//! example on `windowDidChangeOcclusionState` or `windowDidChangeScreen`), the
//! loop automatically stands down until the link goes silent again.

use std::{rc::Rc, sync::atomic::Ordering, time::Duration};

use gpui_apple::display_link::MetalFrames;
use parking_lot::Mutex;

use crate::window::{MacWindowState, driver_frame};

const INTERVAL: Duration = Duration::from_millis(16);
const SILENT_TIMEOUT: f64 = 0.1;

#[derive(Debug, Clone, Copy)]
struct TickInput {
    invalidated: bool,
    closed: bool,
    attached: bool,
    active: bool,
    paused: bool,
    silent_since_resume: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TickAction {
    Exit,
    Wait,
    DetachAndDraw,
    DrawDetached,
}

fn decide_tick(input: TickInput) -> TickAction {
    if input.invalidated || input.closed {
        return TickAction::Exit;
    }
    if !input.active || input.paused {
        return TickAction::Wait;
    }
    if input.attached {
        if input.silent_since_resume {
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
                let attached = frames.is_attached();
                let silent_since_resume =
                    attached && frames.fast_is_silent_since_resume(SILENT_TIMEOUT);
                match decide_tick(TickInput {
                    invalidated: frames.is_invalidated(),
                    closed,
                    attached,
                    active: frames.is_active(),
                    paused: frames.is_paused(),
                    silent_since_resume,
                }) {
                    TickAction::Exit => break,
                    TickAction::Wait => continue,
                    TickAction::DetachAndDraw => {
                        let should_draw = state.lock().detach_display_link_keeping_active();
                        if should_draw {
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
    use super::{TickAction, TickInput, decide_tick};

    fn active_attached() -> TickInput {
        TickInput {
            invalidated: false,
            closed: false,
            attached: true,
            active: true,
            paused: false,
            silent_since_resume: false,
        }
    }

    #[test]
    fn exits_when_invalidated_or_closed() {
        assert_eq!(
            decide_tick(TickInput {
                invalidated: true,
                ..active_attached()
            }),
            TickAction::Exit
        );
        assert_eq!(
            decide_tick(TickInput {
                closed: true,
                attached: false,
                ..active_attached()
            }),
            TickAction::Exit
        );
    }

    #[test]
    fn waits_when_inactive_paused_or_attached_and_ticking() {
        assert_eq!(
            decide_tick(TickInput {
                active: false,
                silent_since_resume: true,
                ..active_attached()
            }),
            TickAction::Wait
        );
        assert_eq!(
            decide_tick(TickInput {
                paused: true,
                silent_since_resume: true,
                ..active_attached()
            }),
            TickAction::Wait
        );
        assert_eq!(
            decide_tick(TickInput {
                attached: false,
                paused: true,
                ..active_attached()
            }),
            TickAction::Wait
        );
        assert_eq!(decide_tick(active_attached()), TickAction::Wait);
    }

    #[test]
    fn detaches_silent_attached_link_and_draws_while_detached() {
        assert_eq!(
            decide_tick(TickInput {
                silent_since_resume: true,
                ..active_attached()
            }),
            TickAction::DetachAndDraw
        );
        assert_eq!(
            decide_tick(TickInput {
                attached: false,
                ..active_attached()
            }),
            TickAction::DrawDetached
        );
    }
}
