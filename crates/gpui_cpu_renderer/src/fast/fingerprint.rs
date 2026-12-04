//! A fingerprint of everything a frame's pixels are made from, so that a frame
//! read back again unchanged is copied instead of drawn.
//!
//! It walks the scene the way `Drawing::scene` does and hashes what drawing
//! reads on the way: the batches in order, the bytes of their primitives, the
//! transforms and colour filters, the pixels of each atlas texture used, the
//! scenes of the layer tiles and rounded clip groups with what goes with them,
//! and the canvas. The renderer gives the same pixels for the same of all of
//! them, so two frames with one fingerprint are the same image.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use gpui::{AtlasTextureId, PrimitiveBatch, Scene};

use crate::{Canvas, CpuAtlas, ROUNDED_CLIP_TEXTURE_BASE, VIRTUAL_TEXTURE_BASE};

/// The bytes of plain data, padding included: a padding byte that differs only
/// makes two equal frames look different, which costs a draw and nothing more.
fn bytes<T: Copy>(values: &[T]) -> &[u8] {
    // SAFETY: `T` is `Copy` plain data and the slice is only read.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values)) }
}

/// [`bytes`] for plain data that isn't `Copy`.
///
/// # Safety
/// `T` holds no pointers, references or other data behind its bytes.
unsafe fn raw<T>(values: &[T]) -> &[u8] {
    // SAFETY: the caller promises plain data; the slice is only read.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values)) }
}

struct Walk<'a> {
    atlas: &'a CpuAtlas,
    hasher: DefaultHasher,
    textures: HashSet<u32>,
    tiles: HashSet<(usize, gpui::TileCoord)>,
}

/// The fingerprint of drawing `scene` on `canvas`.
pub(crate) fn of(scene: &Scene, atlas: &CpuAtlas, canvas: &Canvas, spans: bool) -> u64 {
    let mut walk = Walk {
        atlas,
        hasher: DefaultHasher::new(),
        textures: HashSet::new(),
        tiles: HashSet::new(),
    };
    (canvas.left, canvas.top, canvas.width, canvas.height, spans).hash(&mut walk.hasher);
    walk.scene(scene);
    walk.hasher.finish()
}

impl Walk<'_> {
    fn texture(&mut self, id: AtlasTextureId) {
        id.index.hash(&mut self.hasher);
        if !self.textures.insert(id.index) {
            return;
        }
        match self.atlas.texture(id) {
            Some(texture) => {
                (1u8, texture.width, texture.height, texture.kind as u8).hash(&mut self.hasher);
                texture.data.hash(&mut self.hasher);
            }
            None => 0u8.hash(&mut self.hasher),
        }
    }

    fn scene(&mut self, scene: &Scene) {
        bytes(scene.transforms.entries()).hash(&mut self.hasher);
        bytes(scene.transforms.filters()).hash(&mut self.hasher);
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Shadows(range) => {
                    (0u8, bytes(&scene.shadows[range])).hash(&mut self.hasher)
                }
                PrimitiveBatch::Quads(range) => (1u8, bytes(&scene.quads[range])).hash(&mut self.hasher),
                PrimitiveBatch::Paths(range) => {
                    2u8.hash(&mut self.hasher);
                    for path in &scene.paths[range] {
                        bytes(std::slice::from_ref(&path.bounds)).hash(&mut self.hasher);
                        bytes(std::slice::from_ref(&path.content_mask)).hash(&mut self.hasher);
                        bytes(std::slice::from_ref(&path.color)).hash(&mut self.hasher);
                        // SAFETY: a vertex is `repr(C)` floats, with nothing behind a pointer
                        unsafe { raw(&path.vertices) }.hash(&mut self.hasher);
                    }
                }
                PrimitiveBatch::Underlines(range) => {
                    (3u8, bytes(&scene.underlines[range])).hash(&mut self.hasher)
                }
                PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                    4u8.hash(&mut self.hasher);
                    self.texture(texture_id);
                    bytes(&scene.monochrome_sprites[range]).hash(&mut self.hasher);
                }
                PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                    5u8.hash(&mut self.hasher);
                    self.texture(texture_id);
                    bytes(&scene.subpixel_sprites[range]).hash(&mut self.hasher);
                }
                PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                    6u8.hash(&mut self.hasher);
                    texture_id.index.hash(&mut self.hasher);
                    let sprites = &scene.polychrome_sprites[range];
                    bytes(sprites).hash(&mut self.hasher);
                    if let Some(frame) = crate::rounded_clip_group(scene, texture_id) {
                        self.frame(frame);
                        match frame.content.scene() {
                            Some(child) => {
                                if let Some(geometry) =
                                    child.layers.frames.iter().find(|frame| frame.key.0 == u32::MAX)
                                {
                                    bytes(std::slice::from_ref(&geometry.background)).hash(&mut self.hasher);
                                }
                                self.scene(child);
                            }
                            None => 0u8.hash(&mut self.hasher),
                        }
                    } else if texture_id.index >= gpui::LAYER_TILE_TEXTURE_BASE {
                        for sprite in sprites {
                            self.layer_tile(scene, sprite);
                        }
                    } else if texture_id.index < VIRTUAL_TEXTURE_BASE {
                        self.texture(texture_id);
                    }
                }
                PrimitiveBatch::Surfaces(range) => (7u8, range.len()).hash(&mut self.hasher),
                PrimitiveBatch::ExternalTextures(range) => (8u8, range.len()).hash(&mut self.hasher),
            }
        }
        // The rounded clip base sits above the layer tile base: both kinds are told apart above
        let _ = ROUNDED_CLIP_TEXTURE_BASE;
    }

    fn frame(&mut self, frame: &gpui::LayerFrame) {
        (frame.key.0, frame.tile_size).hash(&mut self.hasher);
        bytes(std::slice::from_ref(&frame.background)).hash(&mut self.hasher);
    }

    fn layer_tile(&mut self, scene: &Scene, sprite: &gpui::PolychromeSprite) {
        let Some((key, coord)) = gpui::decode_layer_tile(sprite.tile.texture_id, sprite.tile.tile_id)
        else {
            return 0u8.hash(&mut self.hasher);
        };
        let Some(frame) = scene
            .layers
            .frames
            .iter()
            .find(|frame| frame.key == key && frame.tile_size != 0)
        else {
            return 1u8.hash(&mut self.hasher);
        };
        2u8.hash(&mut self.hasher);
        self.frame(frame);
        bytes(std::slice::from_ref(&coord)).hash(&mut self.hasher);
        if self.tiles.insert((frame as *const gpui::LayerFrame as usize, coord)) {
            self.scene(&frame.tile_scene(coord));
        }
    }
}
