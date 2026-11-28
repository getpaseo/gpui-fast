//! The default answers of `PlatformWindow`'s dma-buf and external texture
//! methods, for platforms that cannot import them.

use crate::{DmaBufCapabilities, DmaBufDescriptor, ExternalTexture, Size};

/// What a platform can import from dma-bufs: nothing.
pub(crate) fn dmabuf_capabilities() -> Option<DmaBufCapabilities> {
    None
}

/// Imports a dma-buf as a GPU texture the renderer can paint. Platforms
/// without import support refuse.
pub(crate) fn import_dmabuf(_descriptor: DmaBufDescriptor) -> anyhow::Result<ExternalTexture> {
    anyhow::bail!("dma-buf import is not supported on this platform")
}

/// Uploads BGRA pixels into a standalone GPU texture. Platforms without a
/// renderer that can sample external textures refuse.
pub(crate) fn external_texture_from_rgba(
    _size: Size<u32>,
    _bgra: &[u8],
) -> anyhow::Result<ExternalTexture> {
    anyhow::bail!("external textures are not supported on this platform")
}
