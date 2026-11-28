//! A surface that shows a GPU texture, such as an imported dma-buf, where
//! upstream's shows only a CoreVideo buffer.

use crate::{Bounds, DevicePixels, ExternalTexture, ObjectFit, Pixels, SurfaceSource, Window};

impl From<ExternalTexture> for SurfaceSource {
    fn from(value: ExternalTexture) -> Self {
        SurfaceSource::Texture(value)
    }
}

/// Paints `texture` fitted into `bounds`.
pub(crate) fn paint(
    window: &mut Window,
    object_fit: &ObjectFit,
    bounds: Bounds<Pixels>,
    texture: &ExternalTexture,
) {
    let size = crate::size(
        DevicePixels(texture.size().width as i32),
        DevicePixels(texture.size().height as i32),
    );
    let new_bounds = object_fit.get_bounds(bounds, size);
    // TODO: Add support for corner_radii
    window.paint_external_texture(new_bounds, texture.clone());
}
