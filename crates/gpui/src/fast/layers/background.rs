//! Baking the solid background under a layer's viewport into its tiles (M3).
//!
//! Subpixel text blends with what it is drawn over, so a tile cannot be
//! transparent: it is cleared with the colour the frame has under the
//! viewport, which it can only know when that is one opaque, solid quad
//! covering the whole viewport (spec §5.2).

use crate::{
    Bounds, ColorFilter, Hsla, Quad, Rgba, ScaledPixels, Scene,
    color::BackgroundTag,
    fast::layers::scene::visible_bounds,
    fast::rounded_clip::ClipOperation,
    scene::{DrawOrder, PaintOperation, Primitive},
};

/// The colour of what `scene`, as painted so far, shows under `viewport`,
/// if a tile can be cleared with it: the topmost primitive visible in the
/// viewport is a quad with a solid, opaque background, no visible border or
/// rounded corner inside the viewport, covering all of it, and the window is
/// opaque.
pub(crate) fn bake(
    scene: &Scene,
    viewport: Bounds<ScaledPixels>,
    window_opaque: bool,
) -> Option<Rgba> {
    if !window_opaque {
        return None;
    }
    let quad = covering_quad(&scene.paint_operations, viewport)?;
    let color: Rgba = quad.background.solid.into();
    // The tiles are drawn through the colour filter in force, their clear
    // colour with them.
    let painted = scene.transforms.filter(quad.transform_index());
    let drawn = scene.transforms.filter(scene.current_transform);
    same_through(color, &painted, &drawn).then_some(color)
}

/// Whether `color` shows the same painted through `painted` as through
/// `drawn`.
fn same_through(color: Rgba, painted: &ColorFilter, drawn: &ColorFilter) -> bool {
    let through = |filter: &ColorFilter| {
        let channels = [color.r, color.g, color.b, color.a];
        filter.rows.map(|row| {
            let weighted: f32 = channels.iter().zip(row).map(|(c, weight)| c * weight).sum();
            (weighted + row[4]).clamp(0., 1.)
        })
    };
    through(painted)
        .into_iter()
        .zip(through(drawn))
        .all(|(a, b)| (a - b).abs() < 0.5 / 255.)
}

/// Whether a window of this opacity may have its layers' backgrounds baked. An
/// opaque panel covering the viewport is opaque whatever the window is, and a
/// client-decorated window on Linux is transparent for its shadow; Metal keeps
/// the path it had, where a transparent window is not baked.
pub(crate) fn window_allows_bake(window_opaque: bool) -> bool {
    window_opaque || cfg!(not(any(target_os = "macos", target_os = "ios")))
}

/// The quad among `operations`, the ones painted under the viewport, whose
/// colour is all they show there.
fn covering_quad(operations: &[PaintOperation], viewport: Bounds<ScaledPixels>) -> Option<&Quad> {
    // Find the start of the outermost currently-open rounded clip, if any.
    // Primitives inside an open rounded clip have not been compiled yet (so
    // their draw orders are still zero), and they paint strictly on top of
    // everything before the open clip began.
    let mut open_clip_start: Option<usize> = None;
    let mut clip_depth = 0usize;
    for (ix, operation) in operations.iter().enumerate() {
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(_)) => {
                if clip_depth == 0 {
                    open_clip_start = Some(ix);
                }
                clip_depth += 1;
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                clip_depth = clip_depth.saturating_sub(1);
                if clip_depth == 0 {
                    open_clip_start = None;
                }
            }
            _ => {}
        }
    }

    if let Some(start) = open_clip_start {
        // Track the topmost primitive inside the open rounded clip intersecting
        // `viewport`. Any primitive painted inside the open clip sits strictly
        // above everything before `start`, so if one intersects `viewport` we
        // must never fall back to an outer quad painted behind the clip.
        let mut inside_top: Option<(usize, usize, &Primitive)> = None;
        let mut inside_sharing = 0usize;
        let mut open_scopes: Vec<usize> = Vec::new();
        let mut next_scope_id = 0usize;
        let mut layer_depth = 0usize;
        let mut layer_id = 0usize;
        for operation in &operations[start..] {
            match operation {
                PaintOperation::FastRoundedClip(ClipOperation::Begin(_)) => {
                    next_scope_id += 1;
                    open_scopes.push(next_scope_id);
                }
                PaintOperation::FastRoundedClip(ClipOperation::End) => {
                    open_scopes.pop();
                }
                PaintOperation::StartLayer(_) => {
                    if layer_depth == 0 {
                        layer_id += 1;
                    }
                    layer_depth += 1;
                }
                PaintOperation::EndLayer => {
                    layer_depth = layer_depth.saturating_sub(1);
                }
                PaintOperation::Primitive(primitive) => {
                    if !visible_bounds(primitive).intersects(&viewport) {
                        continue;
                    }
                    let current_scope = open_scopes.last().copied().unwrap_or(0);
                    let current_layer = if layer_depth > 0 { layer_id } else { 0 };
                    match inside_top {
                        Some((_, prev_layer, _))
                            if current_layer != 0 && current_layer == prev_layer =>
                        {
                            inside_sharing += 1;
                        }
                        _ => {
                            inside_top = Some((current_scope, current_layer, primitive));
                            inside_sharing = 1;
                        }
                    }
                }
            }
        }
        if let Some((top_scope, _, primitive)) = inside_top {
            // If the topmost primitive belonged to a nested rounded clip that
            // already closed before `viewport` (not an ancestor of `viewport`),
            // that sibling clip does not clip the scroll layer's tiles, so do
            // not bake it.
            if !open_scopes.contains(&top_scope) || inside_sharing != 1 {
                return None;
            }
            let Primitive::Quad(quad) = primitive else {
                return None;
            };
            return covers(quad, viewport).then_some(quad);
        }
        // No primitive inside the open rounded clip touches `viewport` (for
        // example, a rounded scroll container baking its own background painted
        // right before `ClipOperation::Begin`), so fall through to `..start`.
    }

    let ordered = match open_clip_start {
        Some(start) => &operations[..start],
        None => operations,
    };

    // The primitive drawn last over the viewport, and how many share its
    // draw order, whose drawing order among themselves is by kind.
    let mut top: Option<(DrawOrder, &Primitive)> = None;
    let mut sharing_top = 0;
    for operation in ordered {
        let PaintOperation::Primitive(primitive) = operation else {
            continue;
        };
        let visible = visible_bounds(primitive);
        if !visible.intersects(&viewport) {
            continue;
        }
        let order = draw_order(primitive);
        match top {
            Some((top_order, _)) if order < top_order => {}
            Some((top_order, _)) if order == top_order => sharing_top += 1,
            _ => {
                top = Some((order, primitive));
                sharing_top = 1;
            }
        }
    }
    let (_, Primitive::Quad(quad)) = top? else {
        return None;
    };
    if sharing_top != 1 || !covers(quad, viewport) {
        return None;
    }
    Some(quad)
}

fn covers(quad: &Quad, viewport: Bounds<ScaledPixels>) -> bool {
    let background = &quad.background;
    if background.tag != BackgroundTag::Solid || background.solid.a < 1. {
        return false;
    }
    let visible = quad.bounds.intersect(&quad.content_mask.bounds);
    if !contains(&visible, &viewport) {
        return false;
    }
    if visible_border(quad) {
        let widths = &quad.border_widths;
        let inner = Bounds::from_corners(
            quad.bounds.origin + crate::point(widths.left, widths.top),
            quad.bounds.bottom_right() - crate::point(widths.right, widths.bottom),
        );
        if !contains(&inner, &viewport) {
            return false;
        }
    }
    let radii = &quad.corner_radii;
    let (min, max) = (quad.bounds.origin, quad.bounds.bottom_right());
    let corners = [
        (radii.top_left, min.x, min.y),
        (radii.top_right, max.x - radii.top_right, min.y),
        (
            radii.bottom_right,
            max.x - radii.bottom_right,
            max.y - radii.bottom_right,
        ),
        (radii.bottom_left, min.x, max.y - radii.bottom_left),
    ];
    corners.into_iter().all(|(radius, x, y)| {
        radius.0 <= 0.
            || !Bounds {
                origin: crate::point(x, y),
                size: crate::size(radius, radius),
            }
            .intersects(&viewport)
    })
}

fn visible_border(quad: &Quad) -> bool {
    let widths = &quad.border_widths;
    let color: Hsla = quad.border_color;
    color.a > 0.
        && (widths.top.0 > 0. || widths.right.0 > 0. || widths.bottom.0 > 0. || widths.left.0 > 0.)
}

fn contains(outer: &Bounds<ScaledPixels>, inner: &Bounds<ScaledPixels>) -> bool {
    let (outer_max, inner_max) = (outer.bottom_right(), inner.bottom_right());
    outer.origin.x <= inner.origin.x
        && outer.origin.y <= inner.origin.y
        && outer_max.x >= inner_max.x
        && outer_max.y >= inner_max.y
}

pub(crate) fn draw_order(primitive: &Primitive) -> DrawOrder {
    match primitive {
        Primitive::Shadow(shadow) => shadow.order,
        Primitive::Quad(quad) => quad.order,
        Primitive::Path(path) => path.order,
        Primitive::Underline(underline) => underline.order,
        Primitive::MonochromeSprite(sprite) => sprite.order,
        Primitive::SubpixelSprite(sprite) => sprite.order,
        Primitive::PolychromeSprite(sprite) => sprite.order,
        Primitive::Surface(surface) => surface.order,
        Primitive::ExternalTexture(texture) => texture.order,
    }
}

#[cfg(test)]
mod tests {
    use super::bake;
    use crate::{
        AppContext as _, Background, Bounds, ClipMask, Context, Corners, InteractiveElement as _,
        IntoElement, ParentElement as _, Quad, Render, Rgba, ScaledPixels, Scene,
        StatefulInteractiveElement as _, Styled as _, TestAppContext, Window, div,
        fast::rounded_clip::{ClipOperation, Shape, record},
        point, px, rgb, rgba, size,
    };

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        }
    }

    fn clip_shape(bounds: Bounds<ScaledPixels>, radius: f32) -> Shape {
        let r = size(ScaledPixels(radius), ScaledPixels(radius));
        Shape {
            bounds,
            radii: Corners {
                top_left: r,
                top_right: r,
                bottom_right: r,
                bottom_left: r,
            },
        }
    }

    fn solid_quad(bounds: Bounds<ScaledPixels>, color: Rgba) -> Quad {
        Quad {
            bounds,
            content_mask: ClipMask::new(rect(0., 0., 1000., 1000.)),
            background: Background::from(color),
            ..Default::default()
        }
    }

    #[test]
    fn bake_inside_open_rounded_clip_uses_inner_quad_not_outer_background() {
        let viewport = rect(20., 20., 100., 100.);
        let outer_bg = rgba(0x2020_20ff);
        let inner_bg = rgba(0xffff_ffff);

        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(rect(0., 0., 400., 400.), outer_bg));
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(10., 10., 200., 200.), 16.)),
        );
        scene.insert_primitive(solid_quad(viewport, inner_bg));

        assert_eq!(bake(&scene, viewport, true), Some(inner_bg));
        record(&mut scene, ClipOperation::End);
        scene.finish();
    }

    #[test]
    fn bake_inside_open_rounded_clip_rejects_translucent_inner_scrim() {
        let viewport = rect(20., 20., 100., 100.);
        let outer_bg = rgba(0x2020_20ff);
        let scrim = rgba(0xff00_0080);

        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(rect(0., 0., 400., 400.), outer_bg));
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(10., 10., 200., 200.), 16.)),
        );
        scene.insert_primitive(solid_quad(viewport, scrim));

        assert_eq!(bake(&scene, viewport, true), None);
        record(&mut scene, ClipOperation::End);
        scene.finish();
    }

    #[test]
    fn bake_inside_open_rounded_clip_ignores_stale_replayed_order() {
        let viewport = rect(20., 20., 100., 100.);
        let outer_bg = rgba(0x2020_20ff);
        let stale_red = rgba(0xff00_00ff);
        let inner_white = rgba(0xffff_ffff);

        // Build a previous scene where `stale_red` received a high draw order (5).
        let mut prev = Scene::default();
        for _ in 0..4 {
            prev.insert_primitive(solid_quad(viewport, outer_bg));
        }
        let red_start = prev.len();
        prev.insert_primitive(solid_quad(viewport, stale_red));
        let red_end = prev.len();
        prev.finish();

        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(rect(0., 0., 400., 400.), outer_bg));
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(10., 10., 200., 200.), 16.)),
        );
        scene.replay(red_start..red_end, &prev);
        scene.insert_primitive(solid_quad(viewport, inner_white));

        assert_eq!(bake(&scene, viewport, true), Some(inner_white));
        record(&mut scene, ClipOperation::End);
        scene.finish();
    }

    #[test]
    fn bake_inside_open_rounded_clip_rejects_closed_sibling_nested_clip() {
        let viewport = rect(20., 20., 100., 100.);
        let outer_bg = rgba(0x2020_20ff);
        let sibling_bg = rgba(0xffff_ffff);

        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(rect(0., 0., 400., 400.), outer_bg));
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(10., 10., 200., 200.), 16.)),
        );
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(15., 15., 120., 120.), 12.)),
        );
        scene.insert_primitive(solid_quad(viewport, sibling_bg));
        record(&mut scene, ClipOperation::End);

        // Even if another nested clip opens (same depth as the closed sibling),
        // the closed sibling's quad must not be baked.
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(15., 15., 120., 120.), 8.)),
        );
        assert_eq!(bake(&scene, viewport, true), None);
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::End);
        scene.finish();
    }

    #[test]
    fn bake_immediately_after_clip_begin_keeps_scroller_background() {
        let viewport = rect(20., 20., 100., 100.);
        let scroller_bg = rgba(0x0000_ffff);

        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(viewport, scroller_bg));
        record(&mut scene, ClipOperation::Begin(clip_shape(viewport, 12.)));

        assert_eq!(bake(&scene, viewport, true), Some(scroller_bg));
        record(&mut scene, ClipOperation::End);
        scene.finish();
    }

    #[test]
    fn scroll_container_inside_rounded_clip_bakes_inner_background_not_outer() {
        if !crate::fast::layers::COMPILED {
            return;
        }
        struct Page {
            inner_bg: Rgba,
            scroll: crate::ScrollHandle,
        }

        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size(px(300.)).bg(rgb(0x202020)).p(px(20.)).child(
                    div()
                        .size(px(200.))
                        .rounded(px(16.))
                        .overflow_hidden()
                        .overflow_clips_corners()
                        .child(
                            div()
                                .id("inner-scroll")
                                .flex()
                                .flex_col()
                                .size(px(160.))
                                .bg(self.inner_bg)
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .child(
                                    div().w_full().h(px(600.)).flex_shrink_0().bg(rgb(0x336699)),
                                ),
                        ),
                )
            }
        }

        let scroll_wheel = |cx: &mut TestAppContext, window: crate::AnyWindowHandle, dy: f32| {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    crate::PlatformInput::Scroll(crate::ScrollEvent {
                        position: point(px(100.), px(100.)),
                        delta: crate::ScrollDelta::Pixels(point(px(0.), px(dy))),
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
            })
            .unwrap();
        };

        // Case 1: opaque white inner scroll container inside rounded card over dark window bg.
        let mut cx = TestAppContext::single();
        let white = rgba(0xffff_ffff);
        let dark = rgba(0x2020_20ff);
        let scroll = crate::ScrollHandle::new();
        let window = cx.add_window(|_, _| Page {
            inner_bg: white,
            scroll: scroll.clone(),
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        // First scroll bypasses, second promotes & paints the scroll layer.
        scroll_wheel(&mut cx, window.into(), -20.);
        scroll_wheel(&mut cx, window.into(), -20.);
        cx.update_window(window.into(), |_, window, _| {
            let scene = window.painted_scene();
            let scroll_frames: Vec<_> = scene
                .layers
                .frames
                .iter()
                .filter(|frame| frame.tile_size != 0)
                .collect();
            assert!(
                !scroll_frames.is_empty(),
                "expected promoted scroll layer inside rounded clip"
            );
            for frame in scroll_frames {
                assert_eq!(
                    frame.background, white,
                    "scroll layer baked wrong background (outer dark bg leaked)"
                );
                assert_ne!(frame.background, dark);
            }
        })
        .unwrap();

        // Case 2: translucent inner scrim inside rounded card must NOT bake outer dark window bg.
        let mut cx = TestAppContext::single();
        let scrim = rgba(0xff00_0080);
        let scroll = crate::ScrollHandle::new();
        let window = cx.add_window(|_, _| Page {
            inner_bg: scrim,
            scroll: scroll.clone(),
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
        scroll_wheel(&mut cx, window.into(), -20.);
        scroll_wheel(&mut cx, window.into(), -20.);
        cx.update_window(window.into(), |_, window, _| {
            let scene = window.painted_scene();
            let scroll_frames: Vec<_> = scene
                .layers
                .frames
                .iter()
                .filter(|frame| frame.tile_size != 0)
                .collect();
            assert!(
                scroll_frames.is_empty(),
                "scroll layer over translucent inner scrim should remain unbaked, got {:?}",
                scroll_frames
                    .iter()
                    .map(|f| f.background)
                    .collect::<Vec<_>>()
            );
        })
        .unwrap();
    }
}
