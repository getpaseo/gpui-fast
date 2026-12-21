//! Scroll events on their way from AppKit to GPUI, through `scroll_resample`.
//!
//! Only windows paced by a view display link resample: the frame that takes
//! the movement is that link's tick. A scroll is dispatched as it arrives while
//! the link is stopped, and where a native view under the pointer gets it if
//! GPUI declines it, which only AppKit's own dispatch can do.

use std::{rc::Rc, sync::atomic::Ordering};

use gpui::{PlatformInput, ScrollEvent};
use gpui_apple::display_link::DisplayLinkFrames;
use objc2::{msg_send, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventType};
use objc2_foundation::NSProcessInfo;
use parking_lot::Mutex;

use crate::{
    events::platform_input_from_native,
    fast::scroll_resample::{FrameTime, ScrollResampler, scroll_kind},
    window::MacWindowState,
};

/// A link silent for this long is not ticking, and its timestamps are old.
const SILENT: f64 = 0.1;

/// A window's scroll resampling.
pub(crate) struct ScrollInput {
    resampler: ScrollResampler,
    frames: Option<Rc<DisplayLinkFrames>>,
}

impl ScrollInput {
    /// `frames` is the window's view display link, if it has one.
    pub(crate) fn new(frames: Option<Rc<DisplayLinkFrames>>) -> Self {
        Self {
            resampler: ScrollResampler::default(),
            frames,
        }
    }
}

/// Seconds since startup, the clock of `NSEvent` and display link timestamps.
pub(crate) fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// Whether the link has stopped ticking.
pub(crate) fn is_silent(frames: &DisplayLinkFrames) -> bool {
    now() - frames.fast_tick().0 > SILENT
}

/// Takes a view event before the window handles it. Returns whether it was a
/// scroll that has now been dealt with: dispatched, or held for a frame.
pub(crate) fn take_event(state: &Rc<Mutex<MacWindowState>>, event: *mut AnyObject) -> bool {
    let event_type: NSEventType = unsafe { msg_send![event, type] };
    if event_type != NSEventType::ScrollWheel {
        return false;
    }
    let (frames, height) = {
        let lock = state.lock();
        if crate::fast::composition::native_event_observed(&lock, event) {
            return false;
        }
        let Some(frames) = lock.fast_scroll.frames.clone() else {
            return false;
        };
        (frames, lock.content_size().height)
    };
    let input = unsafe { platform_input_from_native(event, Some(height)) };
    let Some(PlatformInput::Scroll(scroll)) = input else {
        return false;
    };
    if !frames.debug_state().active || crate::fast::composition::scroll_reaches_native(state, event)
    {
        let held = state.lock().fast_scroll.resampler.flush();
        dispatch(state, held);
        return false;
    }

    // SAFETY: AppKit's live event, of the scroll wheel type checked above.
    let native: &NSEvent = unsafe { &*event.cast::<NSEvent>() };
    let kind = scroll_kind(
        native.hasPreciseScrollingDeltas(),
        native.phase(),
        native.momentumPhase(),
    );
    // A posted event can carry any timestamp; one from the future would hold
    // its movement until the frames caught up with it.
    let time = native.timestamp().min(now());
    let (events, pending) = {
        let mut lock = state.lock();
        if lock.event_callback.is_none() {
            return false;
        }
        lock.cursor_visible.store(true, Ordering::Relaxed);
        let events = lock.fast_scroll.resampler.push(time, kind, scroll);
        (events, lock.fast_scroll.resampler.is_pending())
    };
    if pending {
        frames.wake();
    }
    dispatch(state, events);
    true
}

/// Dispatches the scrolling due in the frame the link has just ticked for.
pub(crate) fn frame(state: &Rc<Mutex<MacWindowState>>) {
    let (events, frames, pending) = {
        let mut lock = state.lock();
        // Movement sampled with nobody to take it would be lost.
        if lock.event_callback.is_none() {
            return;
        }
        let Some(frames) = lock.fast_scroll.frames.clone() else {
            return;
        };
        let events = lock.fast_scroll.resampler.sample(frame_time(&frames));
        (events, frames, lock.fast_scroll.resampler.is_pending())
    };
    // A frame with nothing due yet would otherwise let the link pause.
    if pending {
        frames.wake();
    }
    dispatch(state, events);
}

fn frame_time(frames: &DisplayLinkFrames) -> FrameTime {
    let (timestamp, target) = frames.fast_tick();
    if is_silent(frames) {
        let interval = 1. / 60.;
        return FrameTime {
            target: now() + interval,
            interval,
        };
    }
    FrameTime {
        target,
        interval: target - timestamp,
    }
}

fn dispatch(state: &Rc<Mutex<MacWindowState>>, events: impl IntoIterator<Item = ScrollEvent>) {
    for event in events {
        let Some(mut callback) = state.lock().event_callback.take() else {
            return;
        };
        callback(PlatformInput::Scroll(event));
        state.lock().event_callback = Some(callback);
    }
}
