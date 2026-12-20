//! A clip is where it was pushed, on screen: it moves with its content into an
//! effect group's texture, and a transform inside it moves only the content.

use std::{f32::consts::FRAC_PI_4, sync::Arc};

use crate::{
    AnyElement, App, AppContext as _, AtlasTextureId, AtlasTextureKind, AtlasTile, Background,
    Bounds, BoxShadow, ClipMask, Context, Corners, DevicePixels, HitboxBehavior, HitboxId,
    InteractiveElement as _, IntoElement, ParentElement as _, Path, Pixels, Point, Quad, Radians,
    Render, RenderImage, ScaledPixels, Scene, Shadow, StatefulInteractiveElement as _, Styled as _,
    TestAppContext, TileId, TransformationMatrix, Underline, UnderlineStyle, Window, canvas, div,
    fill, point, px, rgb, scene::MonochromeSprite, scene::PolychromeSprite, scene::SubpixelSprite,
    size,
};

fn scaled(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: point(ScaledPixels(x), ScaledPixels(y)),
        size: size(ScaledPixels(w), ScaledPixels(h)),
    }
}

fn tile() -> AtlasTile {
    AtlasTile {
        texture_id: AtlasTextureId {
            index: 0,
            kind: AtlasTextureKind::Monochrome,
        },
        tile_id: TileId(0),
        padding: 0,
        bounds: Bounds {
            origin: point(DevicePixels(0), DevicePixels(0)),
            size: size(DevicePixels(8), DevicePixels(8)),
        },
    }
}

#[test]
fn a_group_moves_its_primitives_rounded_clips_into_its_texture() {
    let bounds = scaled(100., 100., 50., 50.);
    let mask = ClipMask {
        bounds,
        rounded_bounds: bounds,
        corner_radii: Corners::all(ScaledPixels(10.)),
    };
    let mut scene = Scene::default();
    let group = scene.begin_effect_group(0.5);
    scene.insert_primitive(Quad {
        bounds,
        content_mask: mask,
        ..Default::default()
    });
    scene.insert_primitive(Shadow {
        order: 0,
        blur_radius: ScaledPixels(0.),
        bounds,
        corner_radii: Corners::default(),
        content_mask: mask,
        color: crate::red(),
        element_bounds: bounds,
        element_corner_radii: Corners::default(),
        inset: 0,
        transform_index: 0,
    });
    scene.insert_primitive(Underline {
        order: 0,
        transform_index: 0,
        bounds,
        content_mask: mask,
        color: crate::red(),
        thickness: ScaledPixels(2.),
        wavy: false.into(),
    });
    scene.insert_primitive(MonochromeSprite {
        order: 0,
        transform_index: 0,
        tile: tile(),
        bounds,
        content_mask: mask,
        color: crate::red(),
    });
    scene.insert_primitive(SubpixelSprite {
        order: 0,
        transform_index: 0,
        tile: tile(),
        bounds,
        content_mask: mask,
        color: crate::red(),
    });
    scene.insert_primitive(PolychromeSprite {
        order: 0,
        transform_index: 0,
        tile: tile(),
        grayscale: false.into(),
        opacity: 1.,
        bounds,
        content_mask: mask,
        corner_radii: Corners::default(),
    });
    let mut path = Path::new(point(px(100.), px(100.)));
    path.line_to(point(px(150.), px(100.)));
    path.line_to(point(px(150.), px(150.)));
    let mut path = path.scale(1.);
    path.content_mask = mask;
    path.color = Background::from(crate::red());
    for vertex in &mut path.vertices {
        vertex.content_mask = mask;
    }
    scene.insert_primitive(path);
    scene.end_effect_group(group, scaled(0., 0., 400., 400.));
    scene.finish();

    // The group's texture starts a pixel before what was painted.
    let moved = scaled(1., 1., 50., 50.);
    let (_, _, painted) = scene.effect_passes().next().expect("a pass");
    let mut wrong = Vec::new();
    let mut check = |what: &str, found: Bounds<ScaledPixels>| {
        if found != moved {
            wrong.push(format!("{what} is at {:?}", found.origin));
        }
    };
    macro_rules! check_masks {
        ($field:ident) => {
            assert_eq!(painted.$field.len(), 1, stringify!($field));
            for item in &painted.$field {
                check(concat!(stringify!($field), " bounds"), item.bounds);
                check(
                    concat!(stringify!($field), " clip"),
                    item.content_mask.bounds,
                );
                check(
                    concat!(stringify!($field), " rounded clip"),
                    item.content_mask.rounded_bounds,
                );
            }
        };
    }
    check_masks!(quads);
    check_masks!(shadows);
    check_masks!(underlines);
    check_masks!(monochrome_sprites);
    check_masks!(subpixel_sprites);
    check_masks!(polychrome_sprites);
    check_masks!(paths);
    check("shadow element", painted.shadows[0].element_bounds);
    for vertex in &painted.paths[0].vertices {
        check("path vertex clip", vertex.content_mask.bounds);
        check(
            "path vertex rounded clip",
            vertex.content_mask.rounded_bounds,
        );
    }
    wrong.dedup();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The side of the clipping box, whose top-left corner is at (60, 60).
const SIDE: f32 = 80.;

type Prepaint = Arc<dyn Fn(&mut Window) -> Vec<HitboxId>>;
type Paint = Arc<dyn Fn(&mut Window, &mut App)>;

/// A canvas inside a box that clips it, or in the content of one that scrolls.
struct Page {
    scrolls: bool,
    prepaint: Prepaint,
    paint: Paint,
    hitboxes: Vec<HitboxId>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prepaint = self.prepaint.clone();
        let paint = self.paint.clone();
        let page = cx.entity();
        let painted = canvas(
            move |_, window, cx| {
                let hitboxes = prepaint(window);
                page.update(cx, |page, _| page.hitboxes = hitboxes);
            },
            move |_, _, window, cx| paint(window, cx),
        )
        .w(px(SIDE))
        .h(px(if self.scrolls { 300. } else { SIDE }))
        .flex_shrink_0();
        let frame = div().absolute().left(px(60.)).top(px(60.)).size(px(SIDE));
        let boxed: AnyElement = if self.scrolls {
            frame
                .id("scrolled")
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .child(painted)
                .into_any_element()
        } else {
            frame.overflow_hidden().child(painted).into_any_element()
        };
        div().size_full().child(boxed)
    }
}

/// Runs `inside` turned by 45° about `center`.
fn turned<R>(
    window: &mut Window,
    center: Point<Pixels>,
    inside: impl FnOnce(&mut Window) -> R,
) -> R {
    let eighth = TransformationMatrix::unit().rotate(Radians(FRAC_PI_4));
    window.with_transformation_about(center, eighth, inside)
}

fn square(center: Point<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: point(center.x - px(20.), center.y - px(20.)),
        size: size(px(40.), px(40.)),
    }
}

/// Across the top edge of the box.
fn straddling() -> Point<Pixels> {
    point(px(100.), px(60.))
}

/// Above the box: the turned square reaches down to y = 58.3.
fn above() -> Point<Pixels> {
    point(px(100.), px(30.))
}

/// Below the box.
fn below() -> Point<Pixels> {
    point(px(100.), px(170.))
}

const SQUARE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect width="24" height="24" fill="black"/></svg>"#;

fn paint_each_kind(center: Point<Pixels>, window: &mut Window, cx: &App) {
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255])),
    )]));
    turned(window, center, |window| {
        let bounds = square(center);
        window.paint_quad(fill(bounds, rgb(0xff0000)));
        window.paint_drop_shadows(
            bounds,
            Corners::default(),
            &[BoxShadow {
                color: crate::red(),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }],
        );
        window.paint_underline(
            point(bounds.origin.x, center.y),
            bounds.size.width,
            &UnderlineStyle {
                thickness: px(4.),
                color: Some(crate::red()),
                wavy: false,
            },
        );
        window
            .paint_svg(
                bounds,
                "square.svg".into(),
                Some(SQUARE_SVG),
                TransformationMatrix::unit(),
                crate::red(),
                cx,
            )
            .unwrap();
        window
            .paint_image(bounds, bounds, Corners::default(), image, 0, false)
            .unwrap();
    });
}

fn open(
    cx: &mut TestAppContext,
    scrolls: bool,
    prepaint: Prepaint,
    paint: Paint,
) -> (Vec<HitboxId>, crate::WindowHandle<Page>) {
    let window = cx.add_window(|_, _| Page {
        scrolls,
        prepaint,
        paint,
        hitboxes: Vec::new(),
    });
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    let hitboxes = window
        .update(cx, |page, _, _| page.hitboxes.clone())
        .unwrap();
    (hitboxes, window)
}

/// How many turned primitives of each kind the frame drawn holds.
fn turned_primitives(cx: &mut TestAppContext, window: crate::WindowHandle<Page>) -> [usize; 5] {
    window
        .update(cx, |_, window, _| {
            let scene = &window.rendered_frame.scene;
            [
                scene
                    .quads
                    .iter()
                    .filter(|q| !q.transform_index().is_identity())
                    .count(),
                scene
                    .shadows
                    .iter()
                    .filter(|s| s.transform_index != 0)
                    .count(),
                scene
                    .underlines
                    .iter()
                    .filter(|u| u.transform_index != 0)
                    .count(),
                scene
                    .monochrome_sprites
                    .iter()
                    .filter(|s| s.transform_index != 0)
                    .count(),
                scene
                    .polychrome_sprites
                    .iter()
                    .filter(|s| s.transform_index != 0)
                    .count(),
            ]
        })
        .unwrap()
}

#[test]
fn a_turned_primitive_outside_the_clip_is_culled() {
    let mut wrong = Vec::new();
    for scrolls in [false, true] {
        for (where_, center, kept) in [
            ("across the edge", straddling(), 1),
            ("above", above(), 0),
            ("below", below(), 0),
        ] {
            let mut cx = TestAppContext::single();
            let (_, window) = open(
                &mut cx,
                scrolls,
                Arc::new(|_| Vec::new()),
                Arc::new(move |window, cx| paint_each_kind(center, window, cx)),
            );
            let found = turned_primitives(&mut cx, window);
            if found != [kept; 5] {
                wrong.push(format!(
                    "{where_}, scrolls: {scrolls}: quads, shadows, underlines, monochrome and \
                     polychrome sprites kept: {found:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_turned_hitbox_is_hit_only_inside_the_clip() {
    let mut wrong = Vec::new();
    for scrolls in [false, true] {
        let mut cx = TestAppContext::single();
        let (hitboxes, window) = open(
            &mut cx,
            scrolls,
            Arc::new(|window| {
                [straddling(), above()]
                    .map(|center| {
                        turned(window, center, |window| {
                            window
                                .insert_hitbox(square(center), HitboxBehavior::Normal)
                                .id
                        })
                    })
                    .to_vec()
            }),
            Arc::new(|_, _| {}),
        );
        for (what, position, hit) in [
            (
                "inside the clip",
                point(px(100.), px(70.)),
                Some(hitboxes[0]),
            ),
            ("over the edge", point(px(100.), px(50.)), None),
            ("wholly outside", above(), None),
        ] {
            // The scrolling box has a hitbox of its own, which is left out.
            let found = window
                .update(&mut cx, |_, window, _| {
                    let mut ids = window.rendered_frame.hit_test(position).ids.to_vec();
                    ids.retain(|id| hitboxes.contains(id));
                    ids
                })
                .unwrap();
            let expected: Vec<HitboxId> = hit.into_iter().collect();
            if found != expected {
                wrong.push(format!("{what}, scrolls: {scrolls}: hit {found:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
