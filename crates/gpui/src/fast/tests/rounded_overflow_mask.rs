//! Tests of the rounded overflow clip mask. See [`crate::fast::rounded_clip`].

use crate::{
    Bounds, ClipMask, Corners, Edges, Overflow, Pixels, ScaledPixels, Style, point, px, red, size,
};

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

#[test]
fn hidden_overflow_clips_to_the_rounded_padding_box_when_asked() {
    let mut style = Style {
        overflow: point(Overflow::Hidden, Overflow::Hidden),
        corner_radii: Corners {
            top_left: px(10.).into(),
            top_right: px(10.).into(),
            bottom_right: px(10.).into(),
            bottom_left: px(10.).into(),
        },
        border_widths: Edges {
            top: px(4.).into(),
            left: px(2.).into(),
            ..Default::default()
        },
        border_color: Some(red()),
        ..Default::default()
    };
    let element = bounds(0., 0., 100., 50.);

    let rectangular = style.fast_overflow_clip_mask(element, px(16.)).unwrap();
    assert!(!rectangular.is_rounded());

    style.fast_overflow_clips_corners = true;
    let mask = style.fast_overflow_clip_mask(element, px(16.)).unwrap();
    assert_eq!(mask.bounds, bounds(2., 4., 98., 46.));
    assert_eq!(mask.rounded_bounds, mask.bounds);
    // Each corner loses the wider border beside it.
    assert_eq!(mask.corner_radii.top_left, px(6.));
    assert_eq!(mask.corner_radii.top_right, px(6.));
    assert_eq!(mask.corner_radii.bottom_left, px(8.));
    assert_eq!(mask.corner_radii.bottom_right, px(10.));

    style.overflow.y = Overflow::Visible;
    assert!(
        !style
            .fast_overflow_clip_mask(element, px(16.))
            .unwrap()
            .is_rounded()
    );
}

#[test]
fn nested_masks_keep_the_innermost_rounded_rectangle() {
    let outer = ClipMask::rounded(bounds(0., 0., 100., 100.), Corners::all(px(20.)));
    let inner = ClipMask::rounded(bounds(10., 10., 50., 50.), Corners::all(px(5.)));
    let plain = ClipMask::new(bounds(-10., 50., 200., 200.));

    let nested = inner.intersect(&outer);
    assert_eq!(nested.rounded_bounds, inner.rounded_bounds);
    assert_eq!(nested.corner_radii, inner.corner_radii);

    // A rectangle cutting into a rounded mask moves its edges, not its corners.
    let cut = plain.intersect(&outer);
    assert_eq!(cut.bounds, bounds(0., 50., 100., 50.));
    assert_eq!(cut.rounded_bounds, outer.rounded_bounds);
    assert_eq!(cut.corner_radii, outer.corner_radii);

    let mut drawn = plain.scale(2.);
    drawn.clip_to(&outer.scale(2.));
    assert_eq!(drawn.corner_radii, Corners::all(ScaledPixels(40.)));
    let moved = drawn.translate(point(ScaledPixels(3.), ScaledPixels(4.)));
    assert_eq!(
        moved.rounded_bounds.origin,
        point(ScaledPixels(3.), ScaledPixels(4.))
    );
    assert_eq!(
        moved.bounds.origin,
        drawn.bounds.origin + point(ScaledPixels(3.), ScaledPixels(4.))
    );
}
