//! Image formats beyond PNG, JPEG and WebP are opt-in features, so a build that doesn't read
//! them doesn't compile their decoders.

use std::io::Cursor;

use anyhow::Result;
use image::Frame;
use smallvec::SmallVec;

/// Decodes a GIF, which needs the `image-gif` feature.
#[cfg(feature = "image-gif")]
pub(crate) fn decode_gif(bytes: &[u8]) -> Result<SmallVec<[Frame; 1]>> {
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
    crate::platform::decode_animated_frames(decoder, "GIF")
}

/// Fails, because this build doesn't read GIF.
#[cfg(not(feature = "image-gif"))]
pub(crate) fn decode_gif(_: &[u8]) -> Result<SmallVec<[Frame; 1]>> {
    anyhow::bail!("this build of GPUI doesn't read GIF: enable its `image-gif` feature")
}
