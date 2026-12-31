use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSProcessInfo, NSRunLoop, NSRunLoopCommonModes,
};
pub use objc2_quartz_core::{CADisplayLink, CAMetalDisplayLinkUpdate};
use objc2_quartz_core::{
    CAFrameRateRange, CAMetalDisplayLink, CAMetalDisplayLinkDelegate, CAMetalLayer,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct DisplayLinkTargetIvars {
    callback: Box<dyn Fn()>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DisplayLinkTargetIvars]
    struct DisplayLinkTarget;

    unsafe impl NSObjectProtocol for DisplayLinkTarget {}

    impl DisplayLinkTarget {
        #[unsafe(method(displayLinkFired:))]
        fn display_link_fired(&self, _link: &CADisplayLink) {
            // The callback may drop its `DisplayLink`, which calls `invalidate`
            // and releases the link's strong reference to `self`.
            let target = self.retain();
            (target.ivars().callback)();
        }
    }
);

impl DisplayLinkTarget {
    fn new(main_thread: MainThreadMarker, callback: impl Fn() + 'static) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(DisplayLinkTargetIvars {
            callback: Box::new(callback),
        });
        // SAFETY: `NSObject`'s `init` is its designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// A main-run-loop `CADisplayLink` shared across Apple platforms (macOS 14+ and
/// iOS/iPadOS).
///
/// Unlike `CAMetalDisplayLink`, `CADisplayLink` only paces frames: the renderer
/// acquires drawables from `CAMetalLayer` and presents them immediately instead
/// of queuing them for a `targetPresentationTimestamp` several refreshes ahead.
pub struct DisplayLink {
    pub(crate) link: Retained<CADisplayLink>,
    target: Retained<DisplayLinkTarget>,
    invalidated: Cell<bool>,
    _main_thread: MainThreadMarker,
}

impl DisplayLink {
    /// Starts delivering vsync ticks on the main run loop in common modes using
    /// the `CADisplayLink` returned by `create(target, selector)`.
    pub fn new(
        main_thread: MainThreadMarker,
        create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
        callback: impl Fn() + 'static,
    ) -> Self {
        Self::build(main_thread, false, create, callback)
    }

    /// Creates a `CADisplayLink` registered on the main run loop in common
    /// modes, initially paused until [`Self::set_paused`] resumes it.
    pub fn new_paused(
        main_thread: MainThreadMarker,
        create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
        callback: impl Fn() + 'static,
    ) -> Self {
        Self::build(main_thread, true, create, callback)
    }

    fn build(
        main_thread: MainThreadMarker,
        paused: bool,
        create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
        callback: impl Fn() + 'static,
    ) -> Self {
        let target = DisplayLinkTarget::new(main_thread, callback);
        let link = Self::attach(&target, paused, create);
        Self {
            link,
            target,
            invalidated: Cell::new(false),
            _main_thread: main_thread,
        }
    }

    fn attach(
        target: &DisplayLinkTarget,
        paused: bool,
        create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
    ) -> Retained<CADisplayLink> {
        let link = create(target, sel!(displayLinkFired:));
        link.setPaused(paused);
        // SAFETY: `DisplayLinkTarget` is main-thread-only, so this runs on the
        // main thread, and the main run loop outlives the link.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        link
    }

    /// Replaces the `CADisplayLink` with a new one from `create`, keeping the
    /// callback and paused state. Does nothing once invalidated.
    pub fn recreate(&mut self, create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>) {
        if self.is_invalidated() {
            return;
        }
        let paused = self.is_paused();
        self.link.invalidate();
        self.link = Self::attach(&self.target, paused, create);
    }

    /// Starts delivering vsync ticks for the main display on iOS/iPadOS.
    #[cfg(target_os = "ios")]
    pub fn for_main_display(main_thread: MainThreadMarker, callback: impl Fn() + 'static) -> Self {
        Self::new(
            main_thread,
            |target, selector| {
                // SAFETY: `DisplayLink::new` supplies a target implementing `selector`.
                unsafe { CADisplayLink::displayLinkWithTarget_selector(target, selector) }
            },
            callback,
        )
    }

    pub fn set_paused(&self, paused: bool) {
        self.link.setPaused(paused);
    }

    pub fn is_paused(&self) -> bool {
        self.link.isPaused()
    }

    pub fn invalidate(&self) {
        if !self.invalidated.replace(true) {
            self.link.invalidate();
        }
    }

    pub fn is_invalidated(&self) -> bool {
        self.invalidated.get()
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        self.invalidate();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DisplayLinkDebugState {
    pub attached: bool,
    pub active: bool,
    pub paused: bool,
    pub woken: bool,
}

#[derive(Default)]
struct FrameDemand {
    /// Whether the owner currently permits display-link ticks (e.g. visible and
    /// not inside a synchronous transaction draw).
    active: Cell<bool>,
    /// Whether GPUI asked for a frame since the current tick began.
    woken: Cell<bool>,
    /// Whether GPUI has presented since the previous tick began.
    presented: Cell<bool>,
}

impl FrameDemand {
    fn stop(&self) {
        self.active.set(false);
        self.presented.set(false);
    }

    fn wake(&self) -> bool {
        self.woken.set(true);
        self.active.get()
    }

    fn can_draw_early(&self) -> bool {
        self.active.get() && !self.presented.get()
    }

    fn begin_frame(&self) {
        self.woken.set(false);
        self.presented.set(false);
    }

    fn should_pause_after_frame(&self) -> bool {
        !self.presented.get() && !self.woken.get()
    }
}

/// Demand-driven `CADisplayLink` frame state shared with GPUI's frame waker so
/// that waking a paused link does not need to acquire a platform window lock.
///
/// The link pauses after any tick in which GPUI neither presented nor asked for
/// another frame, so an idle window receives no callbacks.
pub struct DisplayLinkFrames {
    pub(crate) link: RefCell<DisplayLink>,
    demand: FrameDemand,
}

impl DisplayLinkFrames {
    pub fn new(
        main_thread: MainThreadMarker,
        create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>,
        callback: impl Fn() + 'static,
    ) -> Self {
        Self {
            link: RefCell::new(DisplayLink::new_paused(main_thread, create, callback)),
            demand: FrameDemand::default(),
        }
    }

    pub fn resume(&self) {
        self.demand.active.set(true);
        self.link.borrow().set_paused(false);
    }

    pub fn stop(&self) {
        self.demand.stop();
        self.link.borrow().set_paused(true);
    }

    pub fn invalidate(&self) {
        self.demand.stop();
        self.link.borrow().invalidate();
    }

    /// Replaces the `CADisplayLink` with a new one from `create`, keeping the
    /// frame demand and paused state.
    pub fn rebuild(&self, create: impl FnOnce(&AnyObject, Sel) -> Retained<CADisplayLink>) {
        self.link.borrow_mut().recreate(create);
    }

    pub fn wake(&self) {
        if self.demand.wake() {
            self.link.borrow().set_paused(false);
        }
    }

    pub fn has_pending_wake(&self) -> bool {
        self.demand.woken.get()
    }

    pub fn clear_pending_wake(&self) {
        self.demand.woken.set(false);
    }

    pub fn did_present(&self) {
        self.demand.presented.set(true);
    }

    /// Whether an input-triggered draw can present immediately without
    /// presenting more than once in the current refresh interval.
    pub fn can_draw_early(&self) -> bool {
        self.demand.can_draw_early()
    }

    pub fn begin_frame(&self) {
        self.demand.begin_frame();
    }

    /// Ends a tick, pausing the link if GPUI neither presented nor asked for
    /// another frame while it ran. Returns whether it paused.
    pub fn end_frame(&self) -> bool {
        let pause = self.demand.should_pause_after_frame();
        if pause {
            self.link.borrow().set_paused(true);
        }
        pause
    }

    pub fn debug_state(&self) -> DisplayLinkDebugState {
        DisplayLinkDebugState {
            attached: !self.link.borrow().is_invalidated(),
            active: self.demand.active.get(),
            paused: self.link.borrow().is_paused(),
            woken: self.demand.woken.get(),
        }
    }
}

struct MetalDisplayLinkDelegateIvars {
    callback: Box<dyn Fn(&CAMetalDisplayLinkUpdate)>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MetalDisplayLinkDelegateIvars]
    struct MetalDisplayLinkDelegate;

    unsafe impl NSObjectProtocol for MetalDisplayLinkDelegate {}

    unsafe impl CAMetalDisplayLinkDelegate for MetalDisplayLinkDelegate {
        #[unsafe(method(metalDisplayLink:needsUpdate:))]
        fn needs_update(&self, _link: &CAMetalDisplayLink, update: &CAMetalDisplayLinkUpdate) {
            // The callback may destroy its frame source, releasing our owner's retain.
            let delegate = self.retain();
            (delegate.ivars().callback)(update);
        }
    }
);

impl MetalDisplayLinkDelegate {
    fn new(
        main_thread: MainThreadMarker,
        callback: impl Fn(&CAMetalDisplayLinkUpdate) + 'static,
    ) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(MetalDisplayLinkDelegateIvars {
            callback: Box::new(callback),
        });
        // SAFETY: `NSObject`'s `init` is its designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// A main-run-loop source of Metal drawables on macOS 14+ and iOS/iPadOS 17+.
///
/// `CAMetalDisplayLink` hands out drawables ahead of vsync instead of calling
/// synchronous `CAMetalLayer::nextDrawable()`, avoiding compositor-deadline
/// stalls under variable DVFS states while keeping `preferredFrameLatency = 1.0`.
pub struct MetalFrameSource {
    link: Retained<CAMetalDisplayLink>,
    // The link holds its delegate weakly.
    _delegate: Retained<MetalDisplayLinkDelegate>,
    _main_thread: MainThreadMarker,
}

impl MetalFrameSource {
    /// Whether this system has `CAMetalDisplayLink` (macOS 14+, iOS/iPadOS 17+).
    pub fn is_available() -> bool {
        AnyClass::get(c"CAMetalDisplayLink").is_some()
    }

    /// Starts delivering updates for `layer`, or returns `None` where
    /// `CAMetalDisplayLink` is unavailable.
    pub fn new(
        layer: &CAMetalLayer,
        main_thread: MainThreadMarker,
        callback: impl Fn(&CAMetalDisplayLinkUpdate) + 'static,
        preferred_range: Option<CAFrameRateRange>,
    ) -> Option<Self> {
        if !Self::is_available() {
            return None;
        }
        let delegate = MetalDisplayLinkDelegate::new(main_thread, callback);
        let link = CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), layer);
        link.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        link.setPreferredFrameLatency(1.0);
        if let Some(range) = preferred_range {
            link.setPreferredFrameRateRange(range);
        }
        // SAFETY: the retained marker confines the source to the main thread,
        // and the main run loop outlives the source.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        Some(Self {
            link,
            _delegate: delegate,
            _main_thread: main_thread,
        })
    }

    /// A paused link delivers no updates and acquires no drawables.
    pub fn set_paused(&self, paused: bool) {
        self.link.setPaused(paused);
    }

    pub fn is_paused(&self) -> bool {
        self.link.isPaused()
    }

    pub fn set_preferred_frame_rate_range(&self, range: CAFrameRateRange) {
        self.link.setPreferredFrameRateRange(range);
    }
}

impl Drop for MetalFrameSource {
    fn drop(&mut self) {
        self.link.invalidate();
    }
}

struct MetalFrameState {
    demand: FrameDemand,
    paused: Cell<bool>,
    invalidated: Cell<bool>,
    last_tick: Cell<(f64, f64)>,
    last_wake_from_pause: Cell<f64>,
    preferred_range: Cell<Option<CAFrameRateRange>>,
}

impl MetalFrameState {
    fn new() -> Self {
        Self {
            demand: FrameDemand::default(),
            paused: Cell::new(true),
            invalidated: Cell::new(false),
            last_tick: Cell::new((0.0, 0.0)),
            last_wake_from_pause: Cell::new(0.0),
            preferred_range: Cell::new(None),
        }
    }

    fn attach(&self, now: f64) -> bool {
        if self.invalidated.get() {
            return false;
        }
        self.demand.active.set(true);
        self.paused.set(false);
        self.last_wake_from_pause.set(now);
        true
    }

    fn detach(&self) {
        self.demand.stop();
        self.paused.set(true);
    }

    fn invalidate(&self) {
        self.invalidated.set(true);
        self.demand.stop();
        self.paused.set(true);
    }

    /// Marks a frame requested and returns whether the link should be unpaused.
    ///
    /// Only updates `last_wake_from_pause` on the paused-to-unpaused transition
    /// so repeated wakes against a silent unpaused link do not mask silence.
    fn wake(&self, now: f64) -> bool {
        if self.invalidated.get() || !self.demand.wake() {
            return false;
        }
        if self.paused.replace(false) {
            self.last_wake_from_pause.set(now);
        }
        true
    }

    fn did_present(&self) {
        self.demand.presented.set(true);
    }

    fn begin_frame(&self) {
        self.demand.begin_frame();
    }

    fn end_frame(&self) -> bool {
        let pause = self.demand.should_pause_after_frame();
        if pause {
            self.paused.set(true);
        }
        pause
    }

    fn record_tick(&self, target: f64) {
        let prev_target = self.last_tick.get().1;
        let raw_dt = target - prev_target;
        let fallback_fps = self
            .preferred_range
            .get()
            .map_or(60.0_f64, |range| f64::from(range.preferred.max(1.0)));
        let interval = if raw_dt > 0.002 && raw_dt < 0.05 {
            raw_dt
        } else {
            1.0 / fallback_fps
        };
        self.last_tick.set((target - interval, target));
    }

    fn is_silent_since_resume(&self, now: f64, threshold: f64) -> bool {
        let last_activity = self.last_tick.get().0.max(self.last_wake_from_pause.get());
        now - last_activity > threshold
    }

    fn set_preferred_range(&self, range: CAFrameRateRange) {
        self.preferred_range.set(Some(range));
    }

    fn debug_state(&self, has_source: bool) -> DisplayLinkDebugState {
        DisplayLinkDebugState {
            attached: has_source,
            active: self.demand.active.get(),
            paused: self.paused.get(),
            woken: self.demand.woken.get(),
        }
    }
}

fn system_uptime() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// Demand-driven `CAMetalDisplayLink` frame state shared with GPUI's frame
/// waker so waking a paused link never acquires a platform window lock.
pub struct MetalFrames {
    source: RefCell<Option<MetalFrameSource>>,
    callback: Rc<dyn Fn(&CAMetalDisplayLinkUpdate)>,
    main_thread: MainThreadMarker,
    state: Rc<MetalFrameState>,
}

impl MetalFrames {
    pub fn is_available() -> bool {
        MetalFrameSource::is_available()
    }

    pub fn new(
        main_thread: MainThreadMarker,
        callback: impl Fn(&CAMetalDisplayLinkUpdate) + 'static,
    ) -> Self {
        Self {
            source: RefCell::new(None),
            callback: Rc::new(callback),
            main_thread,
            state: Rc::new(MetalFrameState::new()),
        }
    }

    /// Detaches any previous link and attaches a fresh `CAMetalDisplayLink` to
    /// `layer` so occlusion, sleep/wake, and display reconnect always bind to
    /// the live display.
    pub fn attach(&self, layer: &CAMetalLayer) -> bool {
        let previous = self.source.borrow_mut().take();
        drop(previous);
        if self.state.invalidated.get() {
            return false;
        }
        let state = self.state.clone();
        let callback = self.callback.clone();
        let Some(source) = MetalFrameSource::new(
            layer,
            self.main_thread,
            move |update| {
                state.record_tick(update.targetTimestamp());
                callback(update);
            },
            self.state.preferred_range.get(),
        ) else {
            self.state.detach();
            return false;
        };
        if !self.state.attach(system_uptime()) {
            return false;
        }
        let replaced = self.source.borrow_mut().replace(source);
        drop(replaced);
        true
    }

    /// Stops frame demand and invalidates the underlying `CAMetalDisplayLink`.
    pub fn detach(&self) {
        self.state.detach();
        let previous = self.source.borrow_mut().take();
        drop(previous);
    }

    /// Invalidates the underlying `CAMetalDisplayLink` without clearing logical
    /// active/paused demand so a background test driver can keep driving frames
    /// through `CAMetalLayer::nextDrawable()`.
    pub(crate) fn detach_source(&self) {
        let previous = self.source.borrow_mut().take();
        drop(previous);
    }

    /// Permanently tears down the frame state when its window is dropped.
    pub fn invalidate(&self) {
        self.state.invalidate();
        let previous = self.source.borrow_mut().take();
        drop(previous);
    }

    pub fn is_attached(&self) -> bool {
        self.source.borrow().is_some()
    }

    pub fn is_active(&self) -> bool {
        self.state.demand.active.get()
    }

    pub fn is_paused(&self) -> bool {
        self.state.paused.get()
    }

    pub fn is_invalidated(&self) -> bool {
        self.state.invalidated.get()
    }

    pub fn wake(&self) {
        if self.state.wake(system_uptime())
            && let Some(source) = self.source.borrow().as_ref()
        {
            source.set_paused(false);
        }
    }

    pub fn did_present(&self) {
        self.state.did_present();
    }

    pub fn begin_frame(&self) {
        self.state.begin_frame();
    }

    /// Ends a tick, pausing the link if GPUI neither called [`Self::did_present`]
    /// nor asked for another frame while it ran. Returns whether it paused.
    pub fn end_frame(&self) -> bool {
        let pause = self.state.end_frame();
        if pause && let Some(source) = self.source.borrow().as_ref() {
            source.set_paused(true);
        }
        pause
    }

    pub(crate) fn last_tick(&self) -> (f64, f64) {
        self.state.last_tick.get()
    }

    pub(crate) fn is_silent_since_resume(&self, threshold: f64) -> bool {
        self.state
            .is_silent_since_resume(system_uptime(), threshold)
    }

    pub(crate) fn set_preferred_frame_rate_range(&self, range: CAFrameRateRange) {
        self.state.set_preferred_range(range);
        if let Some(source) = self.source.borrow().as_ref() {
            source.set_preferred_frame_rate_range(range);
        }
    }

    pub fn debug_state(&self) -> DisplayLinkDebugState {
        self.state.debug_state(self.is_attached())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_pause_only_when_gpui_neither_presents_nor_asks_again() {
        let demand = FrameDemand::default();

        demand.begin_frame();
        demand.presented.set(true);
        assert!(
            !demand.should_pause_after_frame(),
            "a frame that presented keeps the link running"
        );

        demand.begin_frame();
        demand.wake();
        assert!(
            !demand.should_pause_after_frame(),
            "a wake during the tick, like a throttled frame's retry, keeps it running"
        );

        demand.wake();
        demand.begin_frame();
        assert!(
            demand.should_pause_after_frame(),
            "a wake before the tick was served by it"
        );

        demand.presented.set(true);
        demand.begin_frame();
        assert!(
            demand.should_pause_after_frame(),
            "a present before the tick, like an input-driven frame, was not this tick's"
        );

        demand.begin_frame();
        assert!(
            demand.should_pause_after_frame(),
            "an idle tick pauses the link"
        );
    }

    #[test]
    fn early_draws_cap_at_one_present_until_next_tick() {
        let demand = FrameDemand::default();
        assert!(
            !demand.can_draw_early(),
            "an inactive link does not draw early"
        );

        demand.active.set(true);
        assert!(
            demand.can_draw_early(),
            "idle active window draws the first keypress immediately"
        );

        demand.presented.set(true);
        assert!(
            !demand.can_draw_early(),
            "a second keypress before vsync waits for the display-link tick"
        );

        demand.begin_frame();
        assert!(
            demand.can_draw_early(),
            "the next vsync tick re-allows an early draw once idle"
        );

        demand.presented.set(true);
        demand.stop();
        assert!(!demand.can_draw_early());
        demand.active.set(true);
        assert!(
            demand.can_draw_early(),
            "stopping resets the presented flag"
        );
    }

    #[test]
    fn metal_frame_state_pause_and_wake_semantics() {
        let state = MetalFrameState::new();
        assert!(!state.wake(1.0), "inactive state ignores wakes");

        assert!(state.attach(1.0));
        assert!(!state.debug_state(true).paused);
        assert!(state.debug_state(true).active);

        state.begin_frame();
        state.did_present();
        assert!(
            !state.end_frame(),
            "a frame that reported presenting keeps the link running"
        );
        assert!(!state.debug_state(true).paused);

        state.begin_frame();
        assert!(state.wake(2.0));
        assert!(
            !state.end_frame(),
            "a wake during the tick keeps the link running"
        );

        state.wake(3.0);
        state.begin_frame();
        assert!(
            state.end_frame(),
            "a wake before the tick was served by it and pauses when idle"
        );
        assert!(state.debug_state(true).paused);

        assert!(state.wake(4.0), "waking while paused resumes the link");
        assert!(!state.debug_state(true).paused);
    }

    #[test]
    fn metal_frame_state_detach_reattach_and_invalidate() {
        let state = MetalFrameState::new();
        assert!(state.attach(10.0));
        assert!(state.debug_state(true).active);

        state.detach();
        assert!(!state.debug_state(false).active);
        assert!(state.debug_state(false).paused);
        assert!(!state.wake(10.5), "detached state ignores wakes");

        assert!(
            state.attach(11.0),
            "detached state can re-attach after occlusion or sleep"
        );
        assert!(state.debug_state(true).active);
        assert!(!state.debug_state(true).paused);

        state.invalidate();
        assert!(state.invalidated.get());
        assert!(!state.debug_state(false).active);
        assert!(!state.wake(12.0));
        assert!(
            !state.attach(12.0),
            "invalidated state refuses to re-attach"
        );
    }

    #[test]
    fn metal_frame_state_record_tick_uses_dt_and_preferred_fallback() {
        let state = MetalFrameState::new();
        state.record_tick(10.0);
        let (ts, target) = state.last_tick.get();
        assert_eq!(target, 10.0);
        assert!((target - ts - 1.0 / 60.0).abs() < 1e-9);

        // Consecutive 120 Hz ticks use measured dt.
        state.record_tick(10.0 + 1.0 / 120.0);
        let (ts, target) = state.last_tick.get();
        assert!((target - ts - 1.0 / 120.0).abs() < 1e-9);

        // Setting a 120 Hz preferred range updates fallback after a long pause.
        state.set_preferred_range(CAFrameRateRange {
            minimum: 80.0,
            maximum: 120.0,
            preferred: 120.0,
        });
        state.record_tick(12.0);
        let (ts, target) = state.last_tick.get();
        assert!((target - ts - 1.0 / 120.0).abs() < 1e-9);

        // Setting a 60 Hz preferred range updates fallback after a long pause.
        state.set_preferred_range(CAFrameRateRange {
            minimum: 60.0,
            maximum: 60.0,
            preferred: 60.0,
        });
        state.record_tick(14.0);
        let (ts, target) = state.last_tick.get();
        assert!((target - ts - 1.0 / 60.0).abs() < 1e-9);
    }

    #[test]
    fn metal_frame_state_wake_does_not_mask_silent_unpaused_link() {
        let state = MetalFrameState::new();
        assert!(state.attach(1.0));
        assert!(!state.is_silent_since_resume(1.05, 0.1));
        assert!(state.is_silent_since_resume(1.15, 0.1));

        // Repeated wakes while already unpaused must not reset the grace timer.
        assert!(state.wake(1.14));
        assert!(
            state.is_silent_since_resume(1.15, 0.1),
            "wake on an already-unpaused link must not hide silence"
        );

        // Transitioning from paused -> unpaused grants a fresh grace window.
        state.begin_frame();
        assert!(state.end_frame());
        assert!(state.wake(2.0));
        assert!(
            !state.is_silent_since_resume(2.05, 0.1),
            "resuming from pause gives the link time to deliver its first tick"
        );
        assert!(state.is_silent_since_resume(2.15, 0.1));
    }

    #[test]
    fn metal_frame_state_preferred_range_persists_across_reattach() {
        let state = MetalFrameState::new();
        state.set_preferred_range(CAFrameRateRange {
            minimum: 80.0,
            maximum: 120.0,
            preferred: 120.0,
        });
        assert!(state.attach(1.0));
        state.detach();
        assert!(state.attach(2.0));
        state.record_tick(5.0);
        let (ts, target) = state.last_tick.get();
        assert!(
            (target - ts - 1.0 / 120.0).abs() < 1e-9,
            "preferred rate persisted across detach/reattach"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_renderer_draws_normally_after_its_display_link_is_invalidated() {
        if !MetalFrameSource::is_available() {
            return;
        }
        let mut renderer =
            crate::metal_renderer::MetalRenderer::new(Default::default(), false, false).unwrap();
        renderer.update_drawable_size(gpui::size(gpui::DevicePixels(64), gpui::DevicePixels(64)));
        assert!(!renderer.is_display_link_attached());

        // Re-attaching while already attached must preserve an in-flight drawable.
        let pending = renderer
            .layer()
            .expect("window renderer has a layer")
            .nextDrawable()
            .expect("detached layer hands out a drawable");
        renderer.set_display_link_attached(true);
        renderer.set_frame_drawable(Some(pending));
        renderer.set_display_link_attached(true);
        assert!(
            renderer.set_frame_drawable(None).is_some(),
            "set_display_link_attached(true) must not drop an in-flight drawable"
        );

        let layer = renderer.layer().expect("window renderer has a layer");
        // The link is never added to a run loop: attaching it to the layer is
        // the state under test.
        let link = CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), layer);
        assert!(renderer.is_display_link_attached());
        // Must skip drawing safely instead of calling nextDrawable() while attached.
        renderer.draw(&gpui::Scene::default());
        assert!(renderer.is_display_link_attached());

        link.invalidate();
        renderer.set_display_link_attached(false);
        assert!(!renderer.is_display_link_attached());
        renderer.draw(&gpui::Scene::default());
        assert!(
            renderer
                .layer()
                .expect("window renderer has a layer")
                .nextDrawable()
                .is_some(),
            "detached layer still hands out drawables after invalidation"
        );
    }
}
