//! The debug overlay's quads, built with the clip masks and packed border
//! styles the scene holds in place of upstream's content masks and plain
//! border styles.

use crate::{BorderStyle, Bounds, ClipMask, Quad, ScaledPixels, Size, point};

/// A clip mask of the overlay's quads.
pub(crate) type Mask = ClipMask<ScaledPixels>;

/// A mask that clips to the whole viewport.
pub(crate) fn viewport_mask(viewport: Size<ScaledPixels>) -> Mask {
    ClipMask::new(Bounds {
        origin: point(ScaledPixels(0.), ScaledPixels(0.)),
        size: viewport,
    })
}

/// The packed border style of a quad with a solid border and no transform.
pub(crate) fn solid_border_style() -> u32 {
    Quad::pack_border_style(BorderStyle::Solid, crate::TransformIndex::IDENTITY)
}
