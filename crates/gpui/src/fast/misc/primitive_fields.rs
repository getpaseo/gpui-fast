//! What tests of upstream files read from a scene's primitives, where upstream's
//! primitives hold the fields this fork packs: a sprite's transformation is a
//! table index and a quad's border style shares a word with its transform.

use crate::{BorderStyle, Quad, ScaledPixels, Scene, TransformationMatrix};

/// The clip mask the test compares quads by.
pub(crate) type Mask = crate::ClipMask<ScaledPixels>;

/// The transformation a sprite is drawn with.
pub(crate) fn sprite_transformation(scene: &Scene, transform_index: u32) -> TransformationMatrix {
    scene.transforms.entries()[transform_index as usize]
}

/// The transform table index an underline is drawn with.
pub(crate) fn underline_transform_index(underline: &crate::Underline) -> u32 {
    underline.transform_index
}

/// The border style of `quad`.
pub(crate) fn quad_border_style(quad: &Quad) -> BorderStyle {
    quad.border_style()
}
