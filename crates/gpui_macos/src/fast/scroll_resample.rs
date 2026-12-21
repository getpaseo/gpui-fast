//! Vsync-aligned resampling of trackpad scrolling.
//!
//! A trackpad or mouse reports on its own clock. Applying each event to the
//! next frame makes frames carry different numbers of events: a steady 90 Hz
//! gesture moves a 50 Hz display `[2, 2, 2, 1, 2]` steps and leaves a 120 Hz
//! display still every fourth frame. So the movement of a gesture and its
//! momentum is held here as a path over time, and each frame takes the
//! position the path had a fixed moment before it, interpolated between the
//! events either side (Chromium's `ScrollPredictor` and Android's touch
//! resampling work the same way).
//!
//! It only interpolates. A frame never moves past what the input reported,
//! and everything reported is delivered. Whatever is held goes out at once
//! when the gesture is cancelled, and whole in the next frame when it turns
//! back: a turn dispatched as it arrives would move the content between two
//! frames. When the fingers lift it drains over the next frames instead, and
//! momentum carries on along the same path: delivering it at once would jump
//! ahead by the lag, and then stand still while momentum fell behind again.

use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
use objc2_app_kit::NSEventPhase;
use std::collections::VecDeque;

/// How long after the interval between reports the frames trail the input, so
/// that the report after the sampled time has usually arrived.
const DELIVERY_MARGIN: f64 = 0.004;
const MIN_DELAY: f64 = 0.005;
const MAX_DELAY: f64 = 0.025;
/// Assumed until a gesture has reported twice: a trackpad's 90 Hz.
const DEFAULT_REPORT_INTERVAL: f64 = 1. / 90.;
/// How much each new interval moves the running average. Small, because the
/// sample time moves with it and a moving sample time shows as uneven frames.
const INTERVAL_WEIGHT: f64 = 0.1;
/// A longer silence than this is fingers resting, not a slow report rate.
const REST: f64 = 0.05;
/// Movement too small to deliver, in pixels.
const NEGLIGIBLE: f64 = 1e-4;

/// How a scroll event takes part in resampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollKind {
    /// Movement within a gesture or its momentum: held for the next frames.
    Continuous,
    /// A gesture starting or being cancelled, or momentum ending: delivered at
    /// once, after anything held.
    Boundary,
    /// The fingers lifting: the event is delivered at once, and the movement
    /// held stays on its path.
    Lift,
    /// A wheel notch, or a scroll with no phase: delivered as it arrives.
    Discrete,
}

/// The `ScrollKind` of an `NSEvent`, from its precision and phases.
pub(crate) fn scroll_kind(
    precise: bool,
    phase: NSEventPhase,
    momentum_phase: NSEventPhase,
) -> ScrollKind {
    if !precise || (phase.is_empty() && momentum_phase.is_empty()) {
        return ScrollKind::Discrete;
    }
    if phase.contains(NSEventPhase::Ended) {
        return ScrollKind::Lift;
    }
    let gesture_edge = NSEventPhase::MayBegin | NSEventPhase::Began | NSEventPhase::Cancelled;
    let momentum_edge = NSEventPhase::Ended | NSEventPhase::Cancelled;
    if phase.intersects(gesture_edge) || momentum_phase.intersects(momentum_edge) {
        ScrollKind::Boundary
    } else {
        ScrollKind::Continuous
    }
}

/// The frame being produced, in seconds of the clock `NSEvent.timestamp` uses.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameTime {
    /// When the frame reaches the display.
    pub target: f64,
    /// The display's refresh interval.
    pub interval: f64,
}

/// Distance scrolled along each axis, in pixels.
#[derive(Clone, Copy, Default)]
struct Offset {
    x: f64,
    y: f64,
}

impl Offset {
    fn of(delta: &ScrollDelta) -> Self {
        match delta {
            ScrollDelta::Pixels(delta) => Self {
                x: f32::from(delta.x) as f64,
                y: f32::from(delta.y) as f64,
            },
            ScrollDelta::Lines(delta) => Self {
                x: delta.x as f64,
                y: delta.y as f64,
            },
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }

    fn toward(self, other: Self, fraction: f64) -> Self {
        Self {
            x: self.x + (other.x - self.x) * fraction,
            y: self.y + (other.y - self.y) * fraction,
        }
    }

    fn opposes(self, other: Self) -> bool {
        self.x * other.x + self.y * other.y < 0.
    }

    fn is_negligible(self) -> bool {
        self.x.abs() < NEGLIGIBLE && self.y.abs() < NEGLIGIBLE
    }
}

/// Where the input had scrolled to at a time.
#[derive(Clone, Copy)]
struct Report {
    time: f64,
    at: Offset,
}

/// A gesture or momentum in progress.
struct Held {
    /// The reports not yet passed by the frames, oldest first. Never empty.
    path: VecDeque<Report>,
    delivered: Offset,
    last_step: Offset,
    sampled_to: f64,
    /// The newest event, which sampled events copy everything but movement
    /// from.
    latest: ScrollEvent,
}

impl Held {
    fn new(time: f64, latest: ScrollEvent) -> Self {
        let start = Report {
            time,
            at: Offset::default(),
        };
        Self {
            path: VecDeque::from([start]),
            delivered: Offset::default(),
            last_step: Offset::of(&latest.delta),
            sampled_to: time,
            latest,
        }
    }

    fn newest(&self) -> Report {
        *self.path.back().expect("a path is never empty")
    }

    /// Where the path was at `time`, dropping the reports before it.
    fn position_at(&mut self, time: f64) -> Offset {
        while self.path.get(1).is_some_and(|next| next.time <= time) {
            self.path.pop_front();
        }
        let from = self.path[0];
        match self.path.get(1) {
            Some(to) if time > from.time => from
                .at
                .toward(to.at, (time - from.time) / (to.time - from.time)),
            _ => from.at,
        }
    }

    /// The event that moves what has been delivered up to `position`.
    fn deliver(&mut self, position: Offset) -> Option<ScrollEvent> {
        let movement = position.minus(self.delivered);
        if movement.is_negligible() {
            return None;
        }
        let delta = point(px(movement.x as f32), px(movement.y as f32));
        self.delivered = self.delivered.plus(Offset::of(&ScrollDelta::Pixels(delta)));
        Some(ScrollEvent {
            delta: ScrollDelta::Pixels(delta),
            touch_phase: TouchPhase::Moved,
            ..self.latest.clone()
        })
    }
}

/// A window's held scroll movement.
#[derive(Default)]
pub(crate) struct ScrollResampler {
    held: Option<Held>,
    /// Events owed in full to the next frame: a turn, and what was held when
    /// it came.
    due: Vec<ScrollEvent>,
    /// The running average interval between reports, once there is one.
    report_interval: Option<f64>,
    intervals_seen: u32,
}

impl ScrollResampler {
    /// Takes an event that happened at `time`, and returns the events to
    /// deliver now.
    pub(crate) fn push(
        &mut self,
        time: f64,
        kind: ScrollKind,
        event: ScrollEvent,
    ) -> Vec<ScrollEvent> {
        if kind == ScrollKind::Continuous && self.hold(time, &event) {
            return Vec::new();
        }
        if kind == ScrollKind::Lift && self.lift(time, &event) {
            return vec![ScrollEvent {
                delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
                ..event
            }];
        }
        let turns = kind == ScrollKind::Continuous && self.turns_back(&event);
        let mut events = self.flush();
        self.held = (kind != ScrollKind::Discrete).then(|| Held::new(time, event.clone()));
        events.push(event);
        if turns {
            self.due = events;
            return Vec::new();
        }
        events
    }

    /// Whether `event` turns the gesture in progress back the way it came.
    fn turns_back(&self, event: &ScrollEvent) -> bool {
        self.held.as_ref().is_some_and(|held| {
            Offset::of(&event.delta).opposes(held.last_step)
                && event.modifiers == held.latest.modifiers
        })
    }

    /// Keeps the gesture in progress going past the lifting of the fingers.
    fn lift(&mut self, time: f64, event: &ScrollEvent) -> bool {
        // A lift without movement is not a report: on the path it would read as
        // the fingers standing still before momentum took over.
        if Offset::of(&event.delta).is_negligible() {
            return self.held.is_some();
        }
        self.hold(time, event)
    }

    /// Adds `event` to the gesture in progress, if it carries on from it.
    fn hold(&mut self, time: f64, event: &ScrollEvent) -> bool {
        let interval = self.report_interval();
        let Some(held) = self.held.as_mut() else {
            return false;
        };
        let step = Offset::of(&event.delta);
        if step.opposes(held.last_step) || event.modifiers != held.latest.modifiers {
            return false;
        }
        let mut newest = held.newest();
        let time = time.max(newest.time);
        let gap = time - newest.time;
        if gap > REST {
            newest.time = time - interval;
            held.path.push_back(newest);
        } else if gap > 0. {
            self.intervals_seen = self.intervals_seen.saturating_add(1);
            let weight = INTERVAL_WEIGHT.max(1. / self.intervals_seen as f64);
            let average = self.report_interval.get_or_insert(gap);
            *average += (gap - *average) * weight;
        }
        held.path.push_back(Report {
            time,
            at: newest.at.plus(step),
        });
        if !step.is_negligible() {
            held.last_step = step;
        }
        held.latest = event.clone();
        true
    }

    /// The movement due in `frame`.
    pub(crate) fn sample(&mut self, frame: FrameTime) -> Vec<ScrollEvent> {
        let delay = (self.report_interval() + DELIVERY_MARGIN).clamp(MIN_DELAY, MAX_DELAY);
        let mut events = std::mem::take(&mut self.due);
        if let Some(held) = self.held.as_mut() {
            let now = frame.target - frame.interval;
            held.sampled_to = held.sampled_to.max(now - delay);
            let position = held.position_at(held.sampled_to);
            events.extend(held.deliver(position));
        }
        events
    }

    /// Everything still held.
    pub(crate) fn flush(&mut self) -> Vec<ScrollEvent> {
        let mut events = std::mem::take(&mut self.due);
        if let Some(held) = self.held.as_mut() {
            let newest = held.newest();
            held.path = VecDeque::from([newest]);
            events.extend(held.deliver(newest.at));
        }
        events
    }

    /// Whether a later frame has movement to take.
    pub(crate) fn is_pending(&self) -> bool {
        !self.due.is_empty()
            || self
                .held
                .as_ref()
                .is_some_and(|held| !held.newest().at.minus(held.delivered).is_negligible())
    }

    fn report_interval(&self) -> f64 {
        self.report_interval.unwrap_or(DEFAULT_REPORT_INTERVAL)
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameTime, ScrollKind, ScrollResampler, scroll_kind};
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};
    use objc2_app_kit::NSEventPhase;

    /// The time between an event happening and the app receiving it.
    const DELIVERY: f64 = 0.002;

    fn pixels(dx: f32, dy: f32, touch_phase: TouchPhase) -> ScrollEvent {
        ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase,
            source: ScrollSource::Pointer,
        }
    }

    fn dy(event: &ScrollEvent) -> f64 {
        match event.delta {
            ScrollDelta::Pixels(delta) => f32::from(delta.y) as f64,
            ScrollDelta::Lines(delta) => delta.y as f64,
        }
    }

    fn total(events: impl IntoIterator<Item = ScrollEvent>) -> f64 {
        events.into_iter().map(|event| dy(&event)).sum()
    }

    #[derive(Clone, Copy)]
    struct Input {
        time: f64,
        kind: ScrollKind,
        dy: f32,
        phase: TouchPhase,
    }

    /// A trackpad gesture at a constant `velocity`, reporting `count` times at
    /// the given intervals, repeated.
    fn gesture(intervals: &[f64], count: usize, velocity: f64) -> Vec<Input> {
        let mut time = 0.001;
        let mut inputs = vec![Input {
            time,
            kind: ScrollKind::Boundary,
            dy: 0.,
            phase: TouchPhase::Started,
        }];
        for index in 0..count {
            let interval = intervals[index % intervals.len()];
            time += interval;
            inputs.push(Input {
                time,
                kind: ScrollKind::Continuous,
                dy: (velocity * interval) as f32,
                phase: TouchPhase::Moved,
            });
        }
        inputs.push(Input {
            time: time + 0.004,
            kind: ScrollKind::Lift,
            dy: 0.,
            phase: TouchPhase::Ended,
        });
        inputs
    }

    struct Frame {
        /// Movement delivered between the previous frame and this one.
        delta: f64,
        /// How far the delivered position trails what the input had reported
        /// by the time of the frame.
        behind: f64,
        /// Whether the gesture was still going when the frame was produced.
        gesture_live: bool,
    }

    /// Delivers `inputs` to a resampler driven by a display at `refresh` Hz.
    fn play(inputs: &[Input], refresh: f64) -> Vec<Frame> {
        let interval = 1. / refresh;
        let end = inputs.last().map_or(0., |input| input.time);
        let mut resampler = ScrollResampler::default();
        let mut next = 0;
        let mut reported = 0.;
        let mut delivered = 0.;
        let mut frames = Vec::new();
        let mut now = 0.0007;
        while now < end + 0.1 {
            let mut delta = 0.;
            while next < inputs.len() && inputs[next].time + DELIVERY <= now {
                let input = inputs[next];
                reported += input.dy as f64;
                delta += total(resampler.push(
                    input.time,
                    input.kind,
                    pixels(0., input.dy, input.phase),
                ));
                next += 1;
            }
            delta += total(resampler.sample(FrameTime {
                target: now + interval,
                interval,
            }));
            delivered += delta;
            let overshoot = (delivered - reported) * f64::signum(inputs[1].dy as f64);
            assert!(
                overshoot <= 1e-3,
                "delivered {delivered} past the reported {reported}"
            );
            frames.push(Frame {
                delta,
                behind: reported - delivered,
                gesture_live: now < end,
            });
            now += interval;
        }
        assert_eq!(next, inputs.len());
        assert!(!resampler.is_pending());
        frames
    }

    /// The deltas of the frames between the first movement and the gesture's
    /// end.
    fn steady(frames: &[Frame]) -> Vec<f64> {
        let start = frames
            .iter()
            .position(|frame| frame.delta != 0.)
            .expect("the gesture never moved");
        frames[start + 1..]
            .iter()
            .take_while(|frame| frame.gesture_live)
            .map(|frame| frame.delta)
            .collect()
    }

    fn variation(deltas: &[f64]) -> f64 {
        let mean = deltas.iter().sum::<f64>() / deltas.len() as f64;
        let variance = deltas
            .iter()
            .map(|delta| (delta - mean).powi(2))
            .sum::<f64>()
            / deltas.len() as f64;
        variance.sqrt() / mean.abs()
    }

    #[test]
    fn a_steady_gesture_moves_every_frame_the_same_distance() {
        for input_rate in [60., 90., 120., 125.] {
            for refresh in [50., 60., 120.] {
                let inputs = gesture(&[1. / input_rate], 60, -900.);
                let deltas = steady(&play(&inputs, refresh));
                let still = deltas.iter().filter(|delta| **delta == 0.).count();
                assert_eq!(
                    still, 0,
                    "{input_rate} Hz input at {refresh} Hz: {still} still frames in {deltas:?}"
                );
                assert!(
                    variation(&deltas) < 0.05,
                    "{input_rate} Hz input at {refresh} Hz: uneven frames {deltas:?}"
                );
            }
        }
    }

    #[test]
    fn irregular_report_times_do_not_reach_the_frames() {
        for refresh in [50., 60., 120.] {
            let inputs = gesture(&[0.0095, 0.0125, 0.0108, 0.0117], 60, 700.);
            let deltas = steady(&play(&inputs, refresh));
            assert!(
                variation(&deltas) < 0.05,
                "at {refresh} Hz: uneven frames {deltas:?}"
            );
        }
    }

    #[test]
    fn frames_trail_the_fingers_by_little() {
        for refresh in [50., 60., 120.] {
            let inputs = gesture(&[1. / 90.], 60, -900.);
            for frame in play(&inputs, refresh) {
                // 900 px/s: 27 px is 30 ms.
                assert!(
                    frame.behind.abs() <= 27.,
                    "at {refresh} Hz: {} px behind",
                    frame.behind
                );
            }
        }
    }

    #[test]
    fn a_whole_gesture_delivers_exactly_what_it_reported() {
        for refresh in [50., 60., 120.] {
            let inputs = gesture(&[1. / 90., 1. / 61., 1. / 120.], 41, -733.);
            let reported: f64 = inputs.iter().map(|input| input.dy as f64).sum();
            let delivered: f64 = play(&inputs, refresh).iter().map(|frame| frame.delta).sum();
            assert!(
                (delivered - reported).abs() < 1e-3,
                "at {refresh} Hz: delivered {delivered} of {reported}"
            );
        }
    }

    #[test]
    fn cancelling_delivers_what_is_held_before_the_cancel() {
        let mut resampler = ScrollResampler::default();
        resampler.push(
            1.0,
            ScrollKind::Boundary,
            pixels(0., 0., TouchPhase::Started),
        );
        let held = resampler.push(
            1.011,
            ScrollKind::Continuous,
            pixels(0., 10., TouchPhase::Moved),
        );
        assert!(held.is_empty(), "movement waits for a frame");
        assert!(resampler.is_pending());

        let cancelled = pixels(0., 2., TouchPhase::Cancelled);
        let out = resampler.push(1.022, ScrollKind::Boundary, cancelled);
        let out: Vec<_> = out
            .iter()
            .map(|event| (dy(event), event.touch_phase))
            .collect();
        assert_eq!(out, [(10., TouchPhase::Moved), (2., TouchPhase::Cancelled)]);
        assert!(!resampler.is_pending());
    }

    #[test]
    fn lifting_delivers_the_end_at_once_and_drains_within_two_frames() {
        for refresh in [50., 60., 120.] {
            for last in [0., 2.] {
                let interval = 1. / refresh;
                let mut resampler = ScrollResampler::default();
                resampler.push(
                    1.0,
                    ScrollKind::Boundary,
                    pixels(0., 0., TouchPhase::Started),
                );
                resampler.push(
                    1.011,
                    ScrollKind::Continuous,
                    pixels(0., 10., TouchPhase::Moved),
                );
                resampler.push(
                    1.022,
                    ScrollKind::Continuous,
                    pixels(0., 10., TouchPhase::Moved),
                );

                let lifted = pixels(0., last, TouchPhase::Ended);
                let out = resampler.push(1.026, ScrollKind::Lift, lifted);
                assert_eq!(out.len(), 1);
                assert_eq!(out[0].touch_phase, TouchPhase::Ended);

                let mut delivered = total(out);
                for frame in 0..3 {
                    let now = 1.028 + frame as f64 * interval;
                    delivered += total(resampler.sample(FrameTime {
                        target: now + interval,
                        interval,
                    }));
                }
                assert_eq!(delivered, 20. + last as f64, "at {refresh} Hz");
                assert!(!resampler.is_pending());
            }
        }
    }

    #[test]
    fn turning_back_delivers_what_is_held_and_the_turn_in_the_next_frame() {
        let mut resampler = ScrollResampler::default();
        resampler.push(
            1.0,
            ScrollKind::Boundary,
            pixels(0., 0., TouchPhase::Started),
        );
        resampler.push(
            1.011,
            ScrollKind::Continuous,
            pixels(0., 10., TouchPhase::Moved),
        );
        let out = resampler.push(
            1.022,
            ScrollKind::Continuous,
            pixels(0., -4., TouchPhase::Moved),
        );
        assert!(out.is_empty(), "a turn waits for the frame too");
        assert!(resampler.is_pending());

        let interval = 1. / 120.;
        let out: Vec<_> = resampler
            .sample(FrameTime {
                target: 1.023 + interval,
                interval,
            })
            .into_iter()
            .map(|event| dy(&event))
            .collect();
        assert_eq!(out, [10., -4.]);
        assert!(!resampler.is_pending());
    }

    #[test]
    fn a_wavering_minor_axis_is_not_a_turn() {
        let mut resampler = ScrollResampler::default();
        resampler.push(
            1.0,
            ScrollKind::Boundary,
            pixels(0., 0., TouchPhase::Started),
        );
        resampler.push(
            1.011,
            ScrollKind::Continuous,
            pixels(1., 10., TouchPhase::Moved),
        );
        let held = resampler.push(
            1.022,
            ScrollKind::Continuous,
            pixels(-1., 10., TouchPhase::Moved),
        );
        assert!(held.is_empty());
    }

    #[test]
    fn flushing_delivers_what_is_held_once() {
        let mut resampler = ScrollResampler::default();
        resampler.push(
            1.0,
            ScrollKind::Boundary,
            pixels(0., 0., TouchPhase::Started),
        );
        resampler.push(
            1.011,
            ScrollKind::Continuous,
            pixels(0., 10., TouchPhase::Moved),
        );
        assert_eq!(total(resampler.flush()), 10.);
        assert_eq!(total(resampler.flush()), 0.);
        assert!(!resampler.is_pending());
    }

    #[test]
    fn momentum_takes_over_from_the_fingers_without_a_jump_or_a_still_frame() {
        for refresh in [50., 60., 120.] {
            // From the fingers' last report to momentum's first, either side
            // of the 11 ms between reports.
            for gap in [0.006, 0.009, 0.011, 0.013] {
                let velocity = -900.;
                let interval = 1. / 90.;
                let mut inputs = gesture(&[interval], 40, velocity);
                let mut time = inputs[inputs.len() - 2].time + gap;
                let momentum = |time: f64, elapsed: f64, momentum_phase| Input {
                    time,
                    kind: scroll_kind(true, NSEventPhase::None, momentum_phase),
                    dy: (velocity * elapsed) as f32,
                    phase: TouchPhase::Moved,
                };
                inputs.push(momentum(time, gap, NSEventPhase::Began));
                for _ in 0..40 {
                    time += interval;
                    inputs.push(momentum(time, interval, NSEventPhase::Changed));
                }
                inputs.sort_by(|a, b| a.time.total_cmp(&b.time));

                let deltas = steady(&play(&inputs, refresh));
                for delta in &deltas {
                    let usual = delta * refresh / velocity;
                    assert!(
                        (0.5..1.5).contains(&usual),
                        "{gap} s to momentum at {refresh} Hz: a frame moved {usual} of the usual in {deltas:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn wheel_notches_pass_straight_through() {
        let mut resampler = ScrollResampler::default();
        for index in 0..4 {
            let notch = ScrollEvent {
                delta: ScrollDelta::Lines(point(0., 3.)),
                ..pixels(0., 0., TouchPhase::Moved)
            };
            let out = resampler.push(1.0 + index as f64 * 0.008, ScrollKind::Discrete, notch);
            assert_eq!(out.len(), 1);
            assert!(matches!(out[0].delta, ScrollDelta::Lines(delta) if delta.y == 3.));
            assert!(!resampler.is_pending());
            assert!(
                resampler
                    .sample(FrameTime {
                        target: 2.0,
                        interval: 1. / 60.
                    })
                    .is_empty()
            );
        }
    }

    #[test]
    fn phases_decide_what_is_held() {
        use ScrollKind::{Boundary, Continuous, Discrete, Lift};
        let none = NSEventPhase::None;
        for (precise, phase, momentum, kind) in [
            (false, none, none, Discrete),
            (false, NSEventPhase::Changed, none, Discrete),
            (true, none, none, Discrete),
            (true, NSEventPhase::MayBegin, none, Boundary),
            (true, NSEventPhase::Began, none, Boundary),
            (true, NSEventPhase::Changed, none, Continuous),
            (true, NSEventPhase::Stationary, none, Continuous),
            (true, NSEventPhase::Ended, none, Lift),
            (true, NSEventPhase::Cancelled, none, Boundary),
            (true, none, NSEventPhase::Began, Continuous),
            (true, none, NSEventPhase::Changed, Continuous),
            (true, none, NSEventPhase::Ended, Boundary),
        ] {
            assert_eq!(
                scroll_kind(precise, phase, momentum),
                kind,
                "precise {precise}, phase {phase:?}, momentum {momentum:?}"
            );
        }
    }
}
