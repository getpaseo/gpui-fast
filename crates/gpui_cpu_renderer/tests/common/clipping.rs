//! What a clip lets through, in pixels: each check draws a small window and
//! reads it back. The CPU renderer and the platform's GPU renderer run them
//! from `tests/clipping.rs`, and the Metal renderer from
//! `gpui_apple/src/fast/clip_tests.rs`.

use std::{f32::consts::FRAC_PI_4, sync::Arc};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, BoxShadow, ClipMask, Context, Corners, Element,
    ElementId, GlobalElementId, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId,
    ParentElement as _, PathBuilder, Pixels, Point, Radians, Render, RenderImage, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, TestRendering,
    TransformationMatrix, UnderlineStyle, VisualTestContext, Window, canvas, div, fill, point, px,
    rgb, size,
};
use image::{Frame, RgbaImage};

/// The window's side, in logical pixels.
const WINDOW: f32 = 200.;
/// The clip every check draws under: `CLIP..CLIP + SIDE` on both axes, away
/// from the window's origin.
const CLIP: f32 = 60.;
const SIDE: f32 = 80.;
const MIDDLE: f32 = CLIP + SIDE / 2.;
/// The side of the shapes that are turned by 45°.
const SHAPE: f32 = 40.;

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const HALF_RED: [u8; 3] = [255, 128, 128];

const SQUARE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect width="24" height="24" fill="black"/></svg>"#;

/// Draws in a box's canvas, whose bounds it is given.
type Draw = Arc<dyn Fn(Bounds<Pixels>, &mut Window, &mut App)>;

/// What a check draws.
#[derive(Clone)]
enum Content {
    /// `Draw` inside an `overflow_hidden` box.
    Clipped(Draw),
    /// `Draw` inside an `overflow_hidden` box whose clip follows its corners.
    Rounded(Draw),
    /// The same, with the whole content of the box painted as one translucent
    /// group, as a disabled control is.
    FadedRounded(Draw),
    /// `Draw` in the content of an `overflow_y_scroll` box, scrolled so that
    /// the content's first 100 px are above the box.
    Scrolled(Draw),
}

struct Page {
    content: Content,
    scroll: ScrollHandle,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let painted = |draw: &Draw, height: f32| {
            let draw = draw.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| draw(bounds, window, cx),
            )
            .w(px(SIDE))
            .h(px(height))
            .flex_shrink_0()
        };
        let frame = || div().absolute().left(px(CLIP)).top(px(CLIP)).size(px(SIDE));
        let boxed = match &self.content {
            Content::Clipped(draw) => frame()
                .overflow_hidden()
                .child(painted(draw, SIDE))
                .into_any_element(),
            Content::Rounded(draw) => frame()
                .rounded(px(16.))
                .overflow_hidden()
                .overflow_clips_corners()
                .child(painted(draw, SIDE))
                .into_any_element(),
            Content::FadedRounded(draw) => frame()
                .rounded(px(16.))
                .overflow_hidden()
                .overflow_clips_corners()
                .child(Faded(painted(draw, SIDE).into_any_element()))
                .into_any_element(),
            Content::Scrolled(draw) => frame()
                .id("scrolled")
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(painted(draw, 300.))
                .into_any_element(),
        };
        div().size_full().bg(rgb(0xffffff)).child(boxed)
    }
}

/// Paints its child as one group at half opacity.
struct Faded(AnyElement);

impl IntoElement for Faded {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Faded {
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
        (self.0.request_layout(window, cx), ())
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
        self.0.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_effect_group(0.5, |window| self.0.paint(window, cx));
    }
}

fn square(center: Point<Pixels>, side: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(center.x - px(side / 2.), center.y - px(side / 2.)),
        size: size(px(side), px(side)),
    }
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

/// Runs `paint` turned by 45° about `center`.
fn turned(window: &mut Window, center: Point<Pixels>, paint: impl FnOnce(&mut Window)) {
    let quarter_turn = TransformationMatrix::unit().rotate(Radians(FRAC_PI_4));
    window.with_transformation_about(center, quarter_turn, paint);
}

/// Where the shapes go: across each edge of the clip, and wholly outside it.
fn around() -> [Point<Pixels>; 8] {
    [
        at(MIDDLE, CLIP),
        at(MIDDLE, CLIP + SIDE),
        at(CLIP, MIDDLE),
        at(CLIP + SIDE, MIDDLE),
        at(MIDDLE, 20.),
        at(MIDDLE, 180.),
        at(20., MIDDLE),
        at(180., MIDDLE),
    ]
}

/// The primitives that can be drawn under a transform.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Quad,
    Shadow,
    Underline,
    MonochromeSprite,
    PolychromeSprite,
    Path,
}

const KINDS: [Kind; 6] = [
    Kind::Quad,
    Kind::Shadow,
    Kind::Underline,
    Kind::MonochromeSprite,
    Kind::PolychromeSprite,
    Kind::Path,
];

fn red_image() -> Arc<RenderImage> {
    // `RenderImage` holds BGRA.
    let pixels = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 255, 255]));
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

fn paint(
    kind: Kind,
    image: &Arc<RenderImage>,
    center: Point<Pixels>,
    window: &mut Window,
    cx: &App,
) {
    let bounds = square(center, SHAPE);
    match kind {
        Kind::Quad => window.paint_quad(fill(bounds, rgb(0xff0000))),
        Kind::Shadow => window.paint_drop_shadows(
            bounds,
            Corners::default(),
            &[BoxShadow {
                color: rgb(0xff0000).into(),
                offset: at(0., 0.),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }],
        ),
        Kind::Underline => window.paint_underline(
            point(bounds.origin.x, center.y - px(6.)),
            bounds.size.width,
            &UnderlineStyle {
                thickness: px(12.),
                color: Some(rgb(0xff0000).into()),
                wavy: false,
            },
        ),
        Kind::MonochromeSprite => window
            .paint_svg(
                bounds,
                "square.svg".into(),
                Some(SQUARE_SVG),
                TransformationMatrix::unit(),
                rgb(0xff0000).into(),
                cx,
            )
            .unwrap(),
        Kind::PolychromeSprite => window
            .paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false)
            .unwrap(),
        Kind::Path => window.paint_path(rectangle(bounds), rgb(0xff0000)),
    }
}

fn rectangle(bounds: Bounds<Pixels>) -> gpui::Path<Pixels> {
    let mut path = PathBuilder::fill();
    path.move_to(bounds.origin);
    path.line_to(bounds.top_right());
    path.line_to(bounds.bottom_right());
    path.line_to(bounds.bottom_left());
    path.close();
    path.build().unwrap()
}

struct Shot {
    image: RgbaImage,
    scale: u32,
}

impl Shot {
    /// The colour at a logical position.
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let scale = self.scale as f32;
        let pixel = self.image.get_pixel((x * scale) as u32, (y * scale) as u32);
        [pixel[0], pixel[1], pixel[2]]
    }

    /// How many device pixels outside the clip are not the background.
    fn outside(&self) -> usize {
        let inside = (CLIP as u32 * self.scale)..((CLIP + SIDE) as u32 * self.scale);
        self.image
            .enumerate_pixels()
            .filter(|(x, y, pixel)| {
                !(inside.contains(x) && inside.contains(y)) && pixel.0[..3].iter().any(|c| *c < 250)
            })
            .count()
    }

    /// How many device pixels inside the clip are not the background.
    fn inside(&self) -> usize {
        let inside = (CLIP as u32 * self.scale)..((CLIP + SIDE) as u32 * self.scale);
        self.image
            .enumerate_pixels()
            .filter(|(x, y, pixel)| {
                inside.contains(x) && inside.contains(y) && pixel.0[..3].iter().any(|c| *c < 250)
            })
            .count()
    }

    fn check(&self, failures: &mut Vec<String>, what: &str, x: f32, y: f32, expected: [u8; 3]) {
        let found = self.at(x, y);
        if found.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 4) {
            failures.push(format!("{what}: ({x}, {y}) is {found:?}, not {expected:?}"));
        }
    }

    fn check_contained(&self, failures: &mut Vec<String>, what: &str) {
        let outside = self.outside();
        if outside > 0 {
            failures.push(format!("{what}: {outside} pixels drawn outside the clip"));
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    rendering: TestRendering,
) -> (VisualTestContext, gpui::Entity<Page>) {
    cx.enable_rendering(rendering);
    let window = cx.open_window(size(px(WINDOW), px(WINDOW)), |_, _| Page {
        content: Content::Clipped(Arc::new(|_, _, _| {})),
        scroll: ScrollHandle::new(),
    });
    let page = window.root(cx).unwrap();
    (VisualTestContext::from_window(window.into(), cx), page)
}

fn shoot(cx: &mut VisualTestContext, page: &gpui::Entity<Page>, content: Content) -> Shot {
    let scrolled = matches!(content, Content::Scrolled(_));
    page.update(cx, |page, cx| {
        page.content = content;
        cx.notify();
    });
    cx.run_until_parked();
    if scrolled {
        page.update(cx, |page, cx| {
            page.scroll.set_offset(at(0., -100.));
            cx.notify();
        });
        cx.run_until_parked();
    }
    let image = cx.screenshot_image().unwrap();
    let scale = image.width() / WINDOW as u32;
    Shot { image, scale }
}

fn report(failures: Vec<String>) {
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A translucent group inside a rounded clip that is away from the window's
/// origin is drawn, inside the clip's corners.
pub fn translucent_group_in_a_rounded_clip_is_drawn(
    cx: &mut TestAppContext,
    rendering: TestRendering,
) {
    let (mut cx, page) = open(cx, rendering);
    let shot = shoot(
        &mut cx,
        &page,
        Content::FadedRounded(Arc::new(|_, window, _| {
            window.paint_quad(fill(square(at(MIDDLE, MIDDLE), SIDE), rgb(0xff0000)));
        })),
    );
    let mut failures = Vec::new();
    shot.check(&mut failures, "middle", MIDDLE, MIDDLE, HALF_RED);
    shot.check(&mut failures, "edge", MIDDLE, CLIP + 2., HALF_RED);
    shot.check(&mut failures, "corner", CLIP + 1., CLIP + 1., WHITE);
    shot.check_contained(&mut failures, "group");
    report(failures);
}

/// Every primitive turned across the edges of an `overflow_hidden` box is cut
/// at them, and one turned wholly outside draws nothing.
pub fn turned_primitives_stay_inside_their_clip(cx: &mut TestAppContext, rendering: TestRendering) {
    let (mut cx, page) = open(cx, rendering);
    let image = red_image();
    let mut failures = Vec::new();
    for kind in KINDS {
        for scrolled in [false, true] {
            let image = image.clone();
            // Shapes are placed from where the canvas is, which in the
            // scrolled box is 100 px above the box.
            let down = if scrolled { 100. } else { 0. };
            let draw: Draw = Arc::new(move |canvas, window, cx| {
                let corner = canvas.origin - at(CLIP, CLIP) + at(0., down);
                for center in around() {
                    let center = center + corner;
                    turned(window, center, |window| {
                        paint(kind, &image, center, window, cx)
                    });
                }
            });
            let content = if scrolled {
                Content::Scrolled(draw)
            } else {
                Content::Clipped(draw)
            };
            let what = format!("{kind:?}, scrolled: {scrolled}");
            let shot = shoot(&mut cx, &page, content);
            shot.check_contained(&mut failures, &what);
            // Each of the four shapes across an edge shows its inner half.
            if shot.inside() < (200 * shot.scale * shot.scale) as usize {
                failures.push(format!(
                    "{what}: only {} pixels drawn inside",
                    shot.inside()
                ));
            }
            if matches!(kind, Kind::Quad) {
                for (x, y) in [
                    (MIDDLE, CLIP + 4.),
                    (MIDDLE, CLIP + SIDE - 4.),
                    (CLIP + 4., MIDDLE),
                    (CLIP + SIDE - 4., MIDDLE),
                ] {
                    shot.check(&mut failures, &what, x, y, RED);
                }
            }
        }
    }
    report(failures);
}

/// A clip's corners stay round for content turned under it.
pub fn turned_content_is_cut_at_rounded_corners(cx: &mut TestAppContext, rendering: TestRendering) {
    let (mut cx, page) = open(cx, rendering);
    let shot = shoot(
        &mut cx,
        &page,
        Content::Clipped(Arc::new(|_, window, _| {
            let clip = ClipMask::rounded(square(at(MIDDLE, MIDDLE), SIDE), Corners::all(px(30.)));
            window.with_clip_mask(Some(clip), |window| {
                turned(window, at(MIDDLE, MIDDLE), |window| {
                    window.paint_quad(fill(square(at(MIDDLE, MIDDLE), 200.), rgb(0xff0000)));
                });
            });
        })),
    );
    let mut failures = Vec::new();
    shot.check(&mut failures, "middle", MIDDLE, MIDDLE, RED);
    shot.check(&mut failures, "edge", MIDDLE, CLIP + 2., RED);
    shot.check(&mut failures, "corner", CLIP + 3., CLIP + 3., WHITE);
    shot.check_contained(&mut failures, "rounded");
    report(failures);
}

/// A clip pushed between two turns cuts nothing loose from the clip outside
/// them.
pub fn nested_turns_stay_inside_the_outer_clip(cx: &mut TestAppContext, rendering: TestRendering) {
    let (mut cx, page) = open(cx, rendering);
    let shot = shoot(
        &mut cx,
        &page,
        Content::Clipped(Arc::new(|_, window, _| {
            let middle = at(MIDDLE, MIDDLE);
            turned(window, middle, |window| {
                window.with_clip_mask(Some(ClipMask::new(square(middle, 100.))), |window| {
                    turned(window, middle, |window| {
                        window.paint_quad(fill(square(middle, 200.), rgb(0xff0000)));
                    });
                });
            });
        })),
    );
    let mut failures = Vec::new();
    shot.check(&mut failures, "middle", MIDDLE, MIDDLE, RED);
    shot.check(&mut failures, "corner", CLIP + 2., CLIP + 2., RED);
    shot.check_contained(&mut failures, "nested");
    report(failures);
}

/// Turned content in a translucent group inside a rounded clip is drawn where
/// it would be without the group, and cut where it would be.
pub fn turned_content_in_a_translucent_group_is_cut_by_its_clip(
    cx: &mut TestAppContext,
    rendering: TestRendering,
) {
    let (mut cx, page) = open(cx, rendering);
    let shot = shoot(
        &mut cx,
        &page,
        Content::FadedRounded(Arc::new(|_, window, _| {
            for center in around().into_iter().chain([at(MIDDLE, MIDDLE)]) {
                turned(window, center, |window| {
                    window.paint_quad(fill(square(center, SHAPE), rgb(0xff0000)));
                });
            }
        })),
    );
    let mut failures = Vec::new();
    for (x, y) in [
        (MIDDLE, MIDDLE),
        (MIDDLE, CLIP + 4.),
        (MIDDLE, CLIP + SIDE - 4.),
        (CLIP + 4., MIDDLE),
        (CLIP + SIDE - 4., MIDDLE),
    ] {
        shot.check(&mut failures, "faded", x, y, HALF_RED);
    }
    shot.check_contained(&mut failures, "faded");
    report(failures);
}

/// A path moved into a rounded clip from outside it is cut where the clip is,
/// not where the clip would be had it moved with the path.
pub fn a_path_moved_into_a_rounded_clip_is_drawn(
    cx: &mut TestAppContext,
    rendering: TestRendering,
) {
    let (mut cx, page) = open(cx, rendering);
    let shot = shoot(
        &mut cx,
        &page,
        Content::Rounded(Arc::new(|_, window, _| {
            let down = TransformationMatrix {
                rotation_scale: [[1., 0.], [0., 1.]],
                translation: [0., 200.],
            };
            window.with_transformation(down, |window| {
                // Above the window, until the transform brings it down over
                // the clip.
                let path = rectangle(square(at(MIDDLE, MIDDLE - 200.), SIDE));
                window.paint_path(path, rgb(0xff0000));
            });
        })),
    );
    let mut failures = Vec::new();
    shot.check(&mut failures, "path", MIDDLE, MIDDLE, RED);
    shot.check(&mut failures, "path corner", CLIP + 1., CLIP + 1., WHITE);
    shot.check_contained(&mut failures, "path");
    report(failures);
}
