//! An image given both a width and a height keeps that box, whatever shape the
//! image is, so `object_fit` fits and crops inside it.

use std::sync::Arc;

use image::{Frame, ImageBuffer, Rgba};
use smallvec::SmallVec;

use crate::{
    Bounds, DevicePixels, ImageSource, Img, IntoElement as _, ObjectFit, ParentElement as _,
    Pixels, PolychromeSprite, RenderImage, Styled as _, StyledImage as _, TestAppContext,
    VisualTestContext, div, img, point, px, size,
};

fn image(width: u32, height: u32) -> Arc<RenderImage> {
    let frame = Frame::new(ImageBuffer::from_pixel(width, height, Rgba([0, 0, 0, 0])));
    Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1)))
}

/// Draws `element` as the only child of a `width` by `height` box and returns
/// the sprite it painted.
fn paint_in_box(
    window: &mut VisualTestContext,
    width: Pixels,
    height: Pixels,
    element: Img,
) -> PolychromeSprite {
    window.draw(point(px(0.), px(0.)), size(width, height), |_, _| {
        div()
            .w(width)
            .h(height)
            .overflow_hidden()
            .child(element)
            .into_any_element()
    });
    window.update(|window, _| {
        window
            .rendered_frame
            .scene
            .polychrome_sprites
            .last()
            .copied()
            .expect("the image should paint a sprite")
    })
}

fn assert_painted_at(
    window: &mut VisualTestContext,
    sprite: &PolychromeSprite,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) {
    let scale_factor = window.update(|window, _| window.scale_factor());
    assert_eq!(
        sprite.bounds,
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
        .scale(scale_factor)
    );
}

#[gpui::test]
fn contain_fits_a_wider_box_given_by_width_and_height(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(1200, 800)))
        .w(px(800.))
        .h(px(320.))
        .object_fit(ObjectFit::Contain);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 160., 0., 480., 320.);
}

#[gpui::test]
fn contain_fits_a_wider_box_given_by_full_size(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(1200, 800)))
        .size_full()
        .object_fit(ObjectFit::Contain);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 160., 0., 480., 320.);
}

#[gpui::test]
fn contain_fits_a_portrait_image_in_a_wide_box(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(400, 1000)))
        .w(px(800.))
        .h(px(320.))
        .object_fit(ObjectFit::Contain);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 336., 0., 128., 320.);
}

#[gpui::test]
fn cover_crops_a_portrait_image_around_its_middle(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let source = image(100, 400);
    let whole = paint_in_box(
        window,
        px(100.),
        px(400.),
        img(ImageSource::Render(source.clone()))
            .w(px(100.))
            .h(px(400.)),
    );

    let element = img(ImageSource::Render(source))
        .w(px(48.))
        .h(px(48.))
        .object_fit(ObjectFit::Cover);
    let cropped = paint_in_box(window, px(48.), px(48.), element);

    assert_painted_at(window, &cropped, 0., 0., 48., 48.);
    // Covering 48x48 draws the image 48x192 from y = -72, so what shows is the
    // middle 100x100 of the source.
    assert_eq!(
        Bounds {
            origin: cropped.tile.bounds.origin - whole.tile.bounds.origin,
            size: cropped.tile.bounds.size,
        },
        Bounds {
            origin: point(DevicePixels(0), DevicePixels(150)),
            size: size(DevicePixels(100), DevicePixels(100)),
        }
    );
}

#[gpui::test]
fn a_width_alone_still_takes_its_height_from_the_image(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(1200, 800)))
        .w(px(300.))
        .object_fit(ObjectFit::Fill);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 0., 0., 300., 200.);
}

#[gpui::test]
fn a_height_alone_still_takes_its_width_from_the_image(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(1200, 800)))
        .h(px(200.))
        .object_fit(ObjectFit::Fill);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 0., 0., 300., 200.);
}

#[gpui::test]
fn an_image_given_no_size_keeps_its_own(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let element = img(ImageSource::Render(image(120, 80))).object_fit(ObjectFit::Fill);

    let sprite = paint_in_box(window, px(800.), px(320.), element);

    assert_painted_at(window, &sprite, 0., 0., 120., 80.);
}
