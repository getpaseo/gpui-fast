//! Content a layer's tiles cannot hold, in pixels: a scroll box is scrolled
//! the same way in a window with scroll layers and one without, and every
//! frame of the two must match while the first keeps compositing: to the byte,
//! but for the rounding ties of content under a transform (see [`Subject::ties`]).
//! The CPU renderer and the platform's GPU renderer run these from
//! `tests/scroll_layers.rs`, and the Metal renderer from
//! `gpui_apple/src/fast/layers_pixel_tests.rs`.

use std::f32::consts::FRAC_PI_6;

use gpui::{
    AnyElement, App, BlendMode, Bounds, ColorFilter, Context, Element, ElementId, GlobalElementId,
    GroupEffect, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, Modifiers,
    ParentElement as _, PathBuilder, Pixels, Radians, Render, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, TestRendering, TouchPhase,
    TransformationMatrix, VisualTestContext, Window, canvas, div, fill, point, px, rgb, rgba, size,
};
use image::RgbaImage;

const WINDOW: f32 = 200.;
/// Frames scrolled, and compared, after the two that promote the layer.
const SCROLLS: usize = 60;

/// What lies in the scrolled content, among striped rows.
#[derive(Clone, Copy, Debug)]
pub enum Subject {
    Turned,
    Scaled,
    /// A turned square with a square painted over part of it afterwards.
    CoveredTurned,
    Filtered,
    /// Two overlapping squares faded together, not one by one.
    FadedGroup,
    BlendedGroup,
    BlurredGroup,
    /// Two squares casting one shadow.
    ShadowedGroup,
    /// Two squares shown only where a rounded square is painted over them.
    MaskedGroup,
    /// A path inside a box that clips to its rounded corners.
    PathInRoundedClip,
    /// A translucent group holding a turned square, inside a rounded clip.
    NestedInRoundedClip,
    /// The whole scroll box painted through a colour filter, over a page
    /// painted outside it, holding what tiles hold and what is drawn over
    /// them: the rows, and a turned card under a square.
    FilteredBox,
    /// The same holding a faded group, which only a GPU draws.
    FilteredBoxWithGroup,
    /// The same through a filter that changes the page's white, which no tile
    /// can then be cleared with.
    DimmedBox,
}

/// Pixels of a frame, of 160 000, that may differ under a transform.
const TIES: usize = 200;

impl Subject {
    /// Pixels that may differ from a frame drawn without a layer.
    ///
    /// A layer moves a transform it painted by the scroll since, and without a
    /// layer the transform is computed where the content now is. The two round
    /// differently in the last bits of their translation, which decides a
    /// pixel on an edge or a texel boundary either way. A scaled clip edge
    /// that lands on a device pixel can move a row. Losing a transform, a clip
    /// or the paint order changes thousands of pixels.
    fn ties(self) -> usize {
        match self {
            Subject::Turned
            | Subject::Scaled
            | Subject::CoveredTurned
            | Subject::NestedInRoundedClip
            | Subject::FilteredBox
            | Subject::FilteredBoxWithGroup
            | Subject::DimmedBox => TIES,
            Subject::Filtered
            | Subject::FadedGroup
            | Subject::BlendedGroup
            | Subject::BlurredGroup
            | Subject::ShadowedGroup
            | Subject::MaskedGroup
            | Subject::PathInRoundedClip => 0,
        }
    }

    /// Whether the rows are labelled. Not under a filter: the CPU renderer
    /// draws filtered text in greyscale in a frame, and subpixel in a tile.
    fn labelled(self) -> bool {
        !matches!(
            self,
            Subject::FilteredBox | Subject::FilteredBoxWithGroup | Subject::DimmedBox
        )
    }

    /// Whether a layer composites the box rather than drawing it anew.
    fn composites(self) -> bool {
        !matches!(self, Subject::DimmedBox)
    }
}

/// Where the subject starts in the content: on screen, or below the window,
/// in what the layer paints past its viewport.
#[derive(Clone, Copy, Debug)]
pub enum Start {
    Shown,
    BelowTheWindow,
}

struct Page {
    subject: Subject,
    start: Start,
    rounded_box: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let lead = match self.start {
            Start::Shown => 20.,
            Start::BelowTheWindow => 190.,
        };
        let labelled = self.subject.labelled();
        let stripes = |range: std::ops::Range<usize>| {
            range.map(move |i| {
                div()
                    .h(px(20.))
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .bg(rgb(if i % 2 == 0 { 0xdbe4ff } else { 0xfff3bf }))
                    .children(labelled.then(|| format!("row {i}")))
                    .into_any_element()
            })
        };
        let mut scroller = div()
            .id("scroller")
            .absolute()
            .left(px(20.))
            .top(px(20.))
            .w(px(160.))
            .h(px(120.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(div().h(px(lead)).flex_shrink_0())
            .child(
                div()
                    .h(px(70.))
                    .flex_shrink_0()
                    .relative()
                    // Under the subject, for a blend to have a backdrop.
                    .bg(rgb(0x96f2d7))
                    .child(subject(self.subject)),
            )
            .children(stripes(0..40));
        if self.rounded_box {
            scroller = scroller.rounded(px(24.)).overflow_clips_corners();
        }
        let scroller = match self.subject {
            Subject::FilteredBox | Subject::FilteredBoxWithGroup => {
                wrapped(Effect::Filtered, scroller.into_any_element())
            }
            Subject::DimmedBox => wrapped(Effect::Dimmed, scroller.into_any_element()),
            _ => scroller.into_any_element(),
        };
        div().size_full().bg(rgb(0xffffff)).child(scroller)
    }
}

fn square(left: f32, top: f32, side: f32, color: u32) -> gpui::Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .size(px(side))
        .bg(rgb(color))
}

fn card() -> AnyElement {
    div()
        .absolute()
        .left(px(40.))
        .top(px(12.))
        .w(px(60.))
        .h(px(40.))
        .rounded(px(8.))
        .border_2()
        .border_color(rgb(0x1c7ed6))
        .bg(rgb(0xff8787))
        .text_size(px(14.))
        .child("turned")
        .into_any_element()
}

fn overlapping_squares() -> AnyElement {
    div()
        .absolute()
        .left(px(30.))
        .top(px(5.))
        .w(px(100.))
        .h(px(60.))
        .child(square(0., 0., 45., 0xe03131))
        .child(square(25., 12., 45., 0x2f9e44))
        .into_any_element()
}

fn triangle() -> AnyElement {
    canvas(
        |_, _, _| {},
        |bounds: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
            let mut path = PathBuilder::fill();
            path.move_to(bounds.origin);
            path.line_to(bounds.top_right());
            path.line_to(point(bounds.origin.x, bounds.bottom()));
            path.close();
            window.paint_path(path.build().unwrap(), rgb(0x7048e8));
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + point(px(4.), px(4.)),
                    size(px(20.), px(20.)),
                ),
                rgba(0xffd43bc0),
            ));
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

fn rounded_box(child: AnyElement) -> AnyElement {
    div()
        .absolute()
        .left(px(25.))
        .top(px(4.))
        .w(px(110.))
        .h(px(60.))
        .rounded(px(20.))
        .overflow_hidden()
        .overflow_clips_corners()
        .bg(rgb(0xc5f6fa))
        .child(child)
        .into_any_element()
}

fn subject(subject: Subject) -> AnyElement {
    match subject {
        Subject::Turned => wrapped(Effect::Turned, card()),
        Subject::Scaled => wrapped(Effect::Scaled, card()),
        Subject::CoveredTurned => div()
            .absolute()
            .size_full()
            .child(wrapped(Effect::Turned, card()))
            .child(square(75., 20., 30., 0x2b8a3e))
            .into_any_element(),
        Subject::Filtered => wrapped(Effect::Filtered, card()),
        Subject::FadedGroup => wrapped(Effect::Faded, overlapping_squares()),
        Subject::BlendedGroup => wrapped(Effect::Multiplied, overlapping_squares()),
        Subject::BlurredGroup => wrapped(Effect::Blurred, overlapping_squares()),
        Subject::ShadowedGroup => wrapped(Effect::Shadowed, overlapping_squares()),
        Subject::MaskedGroup => wrapped(Effect::Masked, overlapping_squares()),
        Subject::FilteredBox | Subject::DimmedBox => self::subject(Subject::CoveredTurned),
        Subject::FilteredBoxWithGroup => div()
            .absolute()
            .size_full()
            .child(wrapped(Effect::Turned, card()))
            .child(wrapped(Effect::Faded, overlapping_squares()))
            .into_any_element(),
        Subject::PathInRoundedClip => rounded_box(triangle()),
        Subject::NestedInRoundedClip => rounded_box(wrapped(
            Effect::Faded,
            div()
                .absolute()
                .size_full()
                .child(square(6., 4., 40., 0xe03131))
                .child(wrapped(Effect::Turned, card()))
                .into_any_element(),
        )),
    }
}

#[derive(Clone, Copy)]
enum Effect {
    Turned,
    Scaled,
    Filtered,
    Dimmed,
    Faded,
    Multiplied,
    Blurred,
    Shadowed,
    Masked,
}

/// Paints its child under an effect, a transform being about its middle.
struct Wrapped {
    effect: Effect,
    child: AnyElement,
}

fn wrapped(effect: Effect, child: AnyElement) -> AnyElement {
    div()
        .absolute()
        .size_full()
        .child(Wrapped { effect, child })
        .into_any_element()
}

impl IntoElement for Wrapped {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Wrapped {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        let mut paint = |window: &mut Window| child.paint(window, cx);
        match self.effect {
            Effect::Turned => window.with_transformation_about(
                bounds.center(),
                TransformationMatrix::unit().rotate(Radians(FRAC_PI_6)),
                paint,
            ),
            Effect::Scaled => window.with_transformation_about(
                bounds.center(),
                TransformationMatrix::unit().scale(size(1.3, 1.3)),
                paint,
            ),
            Effect::Filtered => window.with_color_filter(
                ColorFilter {
                    rows: [
                        [0., 0., 1., 0., 0.],
                        [0., 1., 0., 0., 0.],
                        [1., 0., 0., 0., 0.],
                        [0., 0., 0., 1., 0.],
                    ],
                },
                paint,
            ),
            Effect::Dimmed => window.with_color_filter(
                ColorFilter {
                    rows: [
                        [0.5, 0., 0., 0., 0.],
                        [0., 1., 0., 0., 0.],
                        [0., 0., 1., 0., 0.],
                        [0., 0., 0., 1., 0.],
                    ],
                },
                paint,
            ),
            Effect::Faded => window.with_effect_group(0.5, paint),
            Effect::Multiplied => {
                window.with_blended_group(1., GroupEffect::None, BlendMode::Multiply, paint)
            }
            Effect::Blurred => window.with_group_effect(1., GroupEffect::Blur { sigma: 4. }, paint),
            Effect::Shadowed => window.with_group_effect(
                1.,
                GroupEffect::DropShadow {
                    dx: 6.,
                    dy: 8.,
                    sigma: 3.,
                    color: [0., 0., 0., 0.5],
                },
                paint,
            ),
            Effect::Masked => window.with_group_effect(1., GroupEffect::Isolate, |window| {
                paint(window);
                window.with_blended_group(
                    1.,
                    GroupEffect::None,
                    BlendMode::DestinationIn,
                    |window| {
                        window.cover_effect_group(bounds);
                        let shown = Bounds::new(
                            bounds.origin + point(px(45.), px(8.)),
                            size(px(60.), px(50.)),
                        );
                        window.paint_quad(fill(shown, rgb(0x000000)).corner_radii(px(18.)));
                    },
                );
            }),
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    subject: Subject,
    start: Start,
    rounded: bool,
) -> VisualTestContext {
    let window = cx.open_window(size(px(WINDOW), px(WINDOW)), |_, _| Page {
        subject,
        start,
        rounded_box: rounded,
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx
}

fn wheel(cx: &mut VisualTestContext, dy: f32) -> RgbaImage {
    cx.simulate_event(ScrollEvent {
        position: point(px(60.), px(60.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    });
    // The frame the wheel drew, as it is: `screenshot_image` would draw it
    // again whole, without its layers.
    cx.update(|window, _| window.render_to_image()).unwrap()
}

/// How `a` differs from `b`, if in more than `allowed` pixels.
fn difference(a: &RgbaImage, b: &RgbaImage, allowed: usize) -> Option<String> {
    let differing: Vec<(u32, u32, u8)> = a
        .enumerate_pixels()
        .filter_map(|(x, y, pixel)| {
            let other = b.get_pixel(x, y);
            let most = (0..4).map(|c| pixel[c].abs_diff(other[c])).max().unwrap();
            (most > 0).then_some((x, y, most))
        })
        .collect();
    let (x, y, _) = *differing.first().filter(|_| differing.len() > allowed)?;
    let most = differing.iter().map(|d| d.2).max().unwrap();
    Some(format!(
        "{} pixels differ, by up to {most}, the first at ({x}, {y})",
        differing.len()
    ))
}

/// Scrolls `subject` across the box and back, with and without scroll layers.
pub fn scrolls_like_no_layer(cx: &mut TestAppContext, rendering: TestRendering, subject: Subject) {
    cx.enable_rendering(rendering);
    let mut failures = Vec::new();
    for (start, rounded) in [
        (Start::Shown, false),
        (Start::Shown, true),
        (Start::BelowTheWindow, false),
    ] {
        let mut layered = open(cx, subject, start, rounded);
        let mut plain = open(cx, subject, start, rounded);
        plain.update(|window, _| window.set_scroll_layers(false));
        plain.run_until_parked();

        // Down until the subject has crossed the box, then back up, by whole,
        // odd and fractional amounts.
        let down = match start {
            Start::Shown => [-1., -3., -2.5],
            Start::BelowTheWindow => [-3., -7., -5.5],
        };
        let steps = (0..2 + SCROLLS).map(|step| {
            if step < 2 + SCROLLS * 2 / 3 {
                down[step % down.len()]
            } else {
                -down[step % down.len()]
            }
        });
        for (step, dy) in steps.enumerate() {
            if step == 2 {
                layered.update(|window, _| window.reset_layout_stats());
            }
            let expected = wheel(&mut plain, dy);
            let actual = wheel(&mut layered, dy);
            if let Some(difference) = difference(&actual, &expected, subject.ties()) {
                failures.push(format!(
                    "{subject:?} {start:?} rounded box: {rounded}, step {step}: {difference}"
                ));
                break;
            }
        }
        let stats = layered.update(|window, _| window.layout_stats());
        if subject.composites()
            && (stats.layer_frames_composited <= 50
                || stats.layer_frames_repainted > 2
                || stats.layers_demoted != 0)
        {
            failures.push(format!(
                "{subject:?} {start:?} rounded box: {rounded}: {} composited, {} repainted, \
                 {} demoted",
                stats.layer_frames_composited, stats.layer_frames_repainted, stats.layers_demoted
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
