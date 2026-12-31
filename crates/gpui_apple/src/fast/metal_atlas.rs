//! Metal adapter and GPU tests for [`crate::fast::atlas_pool`].

use anyhow::Result;
use gpui::{AtlasTextureId, AtlasTextureList, AtlasTile, DevicePixels, Size};

use crate::fast::atlas_pool::{
    AtlasEntry, DedicatedIds, TextureLayout, allocate_existing as pool_allocate,
    plan_texture as pool_plan_texture,
};
use crate::metal_atlas::MetalAtlasTexture;

/// Standard shared atlas page size for Metal sprite atlases.
const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
    width: DevicePixels(1024),
    height: DevicePixels(1024),
};

/// Max texture size on all modern Apple GPUs. Anything bigger crashes in `validateWithDevice`.
const MAX_ATLAS_SIZE: Size<DevicePixels> = Size {
    width: DevicePixels(16384),
    height: DevicePixels(16384),
};

impl AtlasEntry for MetalAtlasTexture {
    fn id(&self) -> AtlasTextureId {
        self.id
    }

    fn layout(&self) -> &TextureLayout {
        &self.fast_layout
    }

    fn layout_mut(&mut self) -> &mut TextureLayout {
        &mut self.fast_layout
    }

    fn live_keys(&self) -> u32 {
        self.live_atlas_keys
    }

    fn live_keys_mut(&mut self) -> &mut u32 {
        &mut self.live_atlas_keys
    }
}

pub(crate) fn allocate_existing(
    textures: &mut AtlasTextureList<MetalAtlasTexture>,
    size: Size<DevicePixels>,
) -> Option<AtlasTile> {
    pool_allocate(textures, size, DEFAULT_ATLAS_SIZE)
}

pub(crate) fn plan_texture(
    requested_size: Size<DevicePixels>,
    dedicated_ids: &mut DedicatedIds,
) -> Result<(Size<DevicePixels>, TextureLayout)> {
    pool_plan_texture(
        requested_size,
        DEFAULT_ATLAS_SIZE,
        MAX_ATLAS_SIZE,
        dedicated_ids,
    )
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::ptr::NonNull;

    use gpui::{
        AtlasBackend, AtlasKey, AtlasTextureKind, AtlasTile, Bounds, ClipMask, Corners,
        DevicePixels, ImageId, PlatformAtlas, PlatformHeadlessRenderer, Point, PolychromeSprite,
        RenderImageParams, RenderSvgParams, ScaledPixels, Scene, Size, point, size,
    };
    use objc2_metal::{
        MTLCreateSystemDefaultDevice, MTLDevice, MTLGPUFamily, MTLOrigin, MTLRegion, MTLSize,
        MTLTexture,
    };

    use crate::metal_atlas::MetalAtlas;
    use crate::metal_renderer::MetalHeadlessRenderer;

    fn create_atlas() -> MetalAtlas {
        let device =
            MTLCreateSystemDefaultDevice().expect("Metal device required for gpui_apple tests");
        let supports_shared_storage =
            cfg!(target_os = "ios") || device.supportsFamily(MTLGPUFamily::Apple1);
        MetalAtlas::new(device, supports_shared_storage)
    }

    fn image_key(image_id: usize) -> AtlasKey {
        AtlasKey::Image(RenderImageParams {
            image_id: ImageId(image_id),
            frame_index: 0,
        })
    }

    fn svg_key(id: usize, tile_size: Size<DevicePixels>) -> AtlasKey {
        AtlasKey::Svg(RenderSvgParams {
            path: format!("oversized-{id}.svg").into(),
            size: tile_size,
        })
    }

    fn insert_polychrome(
        atlas: &MetalAtlas,
        key: AtlasKey,
        tile_size: Size<DevicePixels>,
    ) -> AtlasTile {
        atlas
            .get_or_insert_with(key, &mut || {
                let bytes = (tile_size.width.0 as usize) * (tile_size.height.0 as usize) * 4;
                Ok(Some((tile_size, Cow::Owned(vec![0u8; bytes]))))
            })
            .expect("inserting polychrome tile")
            .expect("polychrome tile present")
    }

    fn insert_monochrome(
        atlas: &MetalAtlas,
        key: AtlasKey,
        tile_size: Size<DevicePixels>,
    ) -> AtlasTile {
        atlas
            .get_or_insert_with(key, &mut || {
                let bytes = (tile_size.width.0 as usize) * (tile_size.height.0 as usize);
                Ok(Some((tile_size, Cow::Owned(vec![0u8; bytes]))))
            })
            .expect("inserting monochrome tile")
            .expect("monochrome tile present")
    }

    #[test]
    fn oversized_polychrome_image_is_not_pinned_by_small_sprites() {
        let atlas = create_atlas();

        let oversized_key = image_key(1);
        let icon_key = image_key(2);

        let oversized_tile = insert_polychrome(
            &atlas,
            oversized_key.clone(),
            size(DevicePixels(1200), DevicePixels(800)),
        );
        let icon_tile = insert_polychrome(
            &atlas,
            icon_key.clone(),
            size(DevicePixels(32), DevicePixels(32)),
        );

        assert_ne!(
            icon_tile.texture_id, oversized_tile.texture_id,
            "small icon must not pack into an oversized texture"
        );
        assert_eq!(oversized_tile.bounds.origin, Point::default());
        assert_eq!(
            oversized_tile.bounds.size,
            size(DevicePixels(1200), DevicePixels(800))
        );

        let oversized_texture = atlas
            .metal_texture(oversized_tile.texture_id)
            .expect("oversized texture should be live");
        assert_eq!(oversized_texture.width(), 1200);
        assert_eq!(oversized_texture.height(), 800);
        drop(oversized_texture);

        let icon_texture = atlas
            .metal_texture(icon_tile.texture_id)
            .expect("icon texture should be live");
        assert_eq!(icon_texture.width(), 1024);
        assert_eq!(icon_texture.height(), 1024);
        drop(icon_texture);

        atlas.remove(&oversized_key);
        assert!(
            atlas.metal_texture(oversized_tile.texture_id).is_none(),
            "removing the oversized image must release its dedicated Metal texture"
        );
        assert!(
            atlas.metal_texture(icon_tile.texture_id).is_some(),
            "small icon texture must remain live after oversized image removal"
        );
    }

    #[test]
    fn oversized_monochrome_svg_is_dedicated_exact_sized_and_released_on_remove() {
        let atlas = create_atlas();

        let big_size = size(DevicePixels(1280), DevicePixels(512));
        let small_size = size(DevicePixels(24), DevicePixels(24));
        let big_key = svg_key(1, big_size);
        let small_key = svg_key(2, small_size);

        let big_tile = insert_monochrome(&atlas, big_key.clone(), big_size);
        let small_tile = insert_monochrome(&atlas, small_key.clone(), small_size);

        assert_ne!(big_tile.texture_id, small_tile.texture_id);

        let big_texture = atlas
            .metal_texture(big_tile.texture_id)
            .expect("oversized monochrome texture should be live");
        assert_eq!(big_texture.width(), 1280);
        assert_eq!(big_texture.height(), 512);
        drop(big_texture);

        atlas.remove(&big_key);
        assert!(atlas.metal_texture(big_tile.texture_id).is_none());
        assert!(atlas.metal_texture(small_tile.texture_id).is_some());
    }

    #[test]
    fn dedicated_texture_upload_preserves_exact_pixels_and_reuses_slot_with_new_tile_id() {
        let atlas = create_atlas();
        let tile_size = size(DevicePixels(1100), DevicePixels(64));
        let byte_count = 1100 * 64 * 4;
        let pixels: Vec<u8> = (0..byte_count).map(|i| (i % 251) as u8).collect();

        let first_key = image_key(10);
        let first_tile = atlas
            .get_or_insert_with(first_key.clone(), &mut || {
                Ok(Some((tile_size, Cow::Borrowed(&pixels))))
            })
            .expect("upload dedicated texture")
            .expect("tile present");

        let metal_texture = atlas
            .metal_texture(first_tile.texture_id)
            .expect("metal texture live");
        assert_eq!(metal_texture.width(), 1100);
        assert_eq!(metal_texture.height(), 64);

        let mut readback = vec![0u8; byte_count];
        unsafe {
            metal_texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::from(readback.as_mut_slice()).cast(),
                1100 * 4,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 1100,
                        height: 64,
                        depth: 1,
                    },
                },
                0,
            );
        }
        assert_eq!(readback, pixels);
        drop(metal_texture);

        atlas.remove(&first_key);
        assert!(atlas.metal_texture(first_tile.texture_id).is_none());

        let second_key = image_key(11);
        let second_tile = insert_polychrome(&atlas, second_key, tile_size);
        assert_eq!(second_tile.texture_id, first_tile.texture_id);
        assert_ne!(second_tile.tile_id, first_tile.tile_id);
    }

    #[test]
    fn oversized_beyond_metal_max_fails_without_leaking_texture_slot() {
        let atlas = create_atlas();
        let mut state = atlas.0.lock();
        let err = state
            .backend
            .insert(
                AtlasTextureKind::Polychrome,
                size(DevicePixels(16385), DevicePixels(1)),
                &vec![0u8; 16385 * 4],
            )
            .expect_err("width > 16384 must fail");
        assert!(err.to_string().contains("exceeds maximum texture size"));
        assert_eq!(state.backend.polychrome_textures.textures.len(), 0);
        assert_eq!(state.backend.polychrome_textures.free_list.len(), 0);
    }

    #[test]
    fn exact_sized_dedicated_polychrome_texture_renders_accurately_through_metal_shader() {
        let mut renderer = MetalHeadlessRenderer::new().expect("headless Metal renderer");
        let atlas = renderer.sprite_atlas();

        let wide_size = size(DevicePixels(1200), DevicePixels(64));
        let icon_size = size(DevicePixels(32), DevicePixels(32));
        let wide_key = image_key(90_001);
        let icon_key = image_key(90_002);

        // Left half red (BGRA: 0, 0, 255, 255), right half green (BGRA: 0, 255, 0, 255).
        let mut wide_bgra = vec![0u8; 1200 * 64 * 4];
        for y in 0..64 {
            for x in 0..1200 {
                let offset = (y * 1200 + x) * 4;
                if x < 600 {
                    wide_bgra[offset + 2] = 255;
                } else {
                    wide_bgra[offset + 1] = 255;
                }
                wide_bgra[offset + 3] = 255;
            }
        }
        // Solid blue icon (BGRA: 255, 0, 0, 255).
        let mut icon_bgra = vec![0u8; 32 * 32 * 4];
        for pixel in icon_bgra.chunks_exact_mut(4) {
            pixel[0] = 255;
            pixel[3] = 255;
        }

        let wide_tile = atlas
            .get_or_insert_with(wide_key.clone(), &mut || {
                Ok(Some((wide_size, Cow::Borrowed(&wide_bgra))))
            })
            .expect("insert wide image")
            .expect("wide tile");
        let icon_tile = atlas
            .get_or_insert_with(icon_key.clone(), &mut || {
                Ok(Some((icon_size, Cow::Borrowed(&icon_bgra))))
            })
            .expect("insert icon")
            .expect("icon tile");
        assert_ne!(wide_tile.texture_id, icon_tile.texture_id);

        let viewport = size(DevicePixels(1200), DevicePixels(128));
        let full_clip = ClipMask {
            bounds: Bounds {
                origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: size(ScaledPixels(1200.0), ScaledPixels(128.0)),
            },
            rounded_bounds: Bounds::default(),
            corner_radii: Corners::default(),
        };

        let mut scene = Scene::default();
        scene.polychrome_sprites.push(PolychromeSprite {
            order: 0,
            transform_index: 0,
            bounds: Bounds {
                origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: size(ScaledPixels(1200.0), ScaledPixels(64.0)),
            },
            content_mask: full_clip.clone(),
            corner_radii: Corners::default(),
            tile: wide_tile,
            grayscale: Default::default(),
            opacity: 1.0,
        });
        scene.polychrome_sprites.push(PolychromeSprite {
            order: 1,
            transform_index: 0,
            bounds: Bounds {
                origin: point(ScaledPixels(16.0), ScaledPixels(80.0)),
                size: size(ScaledPixels(32.0), ScaledPixels(32.0)),
            },
            content_mask: full_clip.clone(),
            corner_radii: Corners::default(),
            tile: icon_tile,
            grayscale: Default::default(),
            opacity: 1.0,
        });
        scene.finish();

        let rendered = renderer
            .render_scene_to_image(&scene, viewport)
            .expect("render scene with dedicated oversized texture");

        // Sample interior pixels of left red half, right green half, and blue icon.
        assert_eq!(rendered.get_pixel(100, 32).0, [255, 0, 0, 255]);
        assert_eq!(rendered.get_pixel(1100, 32).0, [0, 255, 0, 255]);
        assert_eq!(rendered.get_pixel(32, 96).0, [0, 0, 255, 255]);

        // Evict the oversized image and verify replaying the scene skips the
        // freed dedicated texture cleanly while the small icon still renders.
        atlas.remove(&wide_key);
        let after_evict = renderer
            .render_scene_to_image(&scene, viewport)
            .expect("render scene after oversized eviction");
        assert_eq!(
            after_evict.get_pixel(100, 32).0,
            after_evict.get_pixel(0, 120).0
        );
        assert_eq!(after_evict.get_pixel(32, 96).0, [0, 0, 255, 255]);

        atlas.remove(&icon_key);
    }
}
