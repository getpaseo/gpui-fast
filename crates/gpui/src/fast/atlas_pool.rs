//! Atlas texture allocation and eviction policy shared by GPU atlas backends.
//!
//! Standard sprites (`<= default_size` in both dimensions) pack into shared
//! fixed-size atlas pages searched front-to-back so long-lived small sprites
//! stay consolidated on early pages. Oversized images (`> default_size` in
//! width or height) receive dedicated exact-sized textures that never accept
//! additional tiles, so removing an oversized image always drops its backing
//! GPU texture immediately instead of being pinned by co-packed small icons or
//! emojis.

use anyhow::{Result, ensure};
use etagere::BucketedAtlasAllocator;
use gpui::{
    AtlasTextureId, AtlasTextureList, AtlasTile, Bounds, DevicePixels, Point, Size, TileId,
};

/// Monotonic generator of [`TileId`]s for dedicated single-tile textures.
///
/// Using a unique `TileId` per dedicated allocation ensures that when a freed
/// slot index is reused for another oversized image of the same dimensions,
/// downstream tile hashes (such as scroll-layer tile caches) never collide
/// with the previously evicted image.
#[derive(Default)]
pub(crate) struct DedicatedIds {
    next_id: u32,
}

impl DedicatedIds {
    pub(crate) fn next(&mut self) -> TileId {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        TileId(id)
    }
}

/// Allocation strategy owned by a single atlas texture slot.
pub(crate) enum TextureLayout {
    /// Fixed-size shared page packing multiple tiles via `etagere`.
    Shared(BucketedAtlasAllocator),
    /// Exact-sized standalone texture reserved for a single oversized tile.
    Dedicated {
        size: Size<DevicePixels>,
        tile_id: TileId,
        allocated: bool,
    },
}

impl TextureLayout {
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self, Self::Shared(_))
    }
}

/// Minimal slot interface implemented by platform atlas textures so shared
/// search and eviction logic runs identically in production and unit tests.
pub(crate) trait AtlasEntry {
    fn id(&self) -> AtlasTextureId;
    fn layout(&self) -> &TextureLayout;
    fn layout_mut(&mut self) -> &mut TextureLayout;
    fn live_keys(&self) -> u32;
    fn live_keys_mut(&mut self) -> &mut u32;
}

/// Returns `true` when `requested_size` cannot fit in a `default_size` shared
/// atlas page and must be backed by a dedicated texture.
pub(crate) fn is_oversized(
    requested_size: Size<DevicePixels>,
    default_size: Size<DevicePixels>,
) -> bool {
    requested_size.width > default_size.width || requested_size.height > default_size.height
}

/// Validates `requested_size` against `1..=max_size` and chooses the backing
/// texture dimensions and [`TextureLayout`] before allocating any GPU texture.
///
/// Oversized tiles receive exact `requested_size` dedicated textures instead
/// of being inflated to `max(w, default_w) x max(h, default_h)`.
pub(crate) fn plan_texture(
    requested_size: Size<DevicePixels>,
    default_size: Size<DevicePixels>,
    max_size: Size<DevicePixels>,
    dedicated_ids: &mut DedicatedIds,
) -> Result<(Size<DevicePixels>, TextureLayout)> {
    ensure!(
        requested_size.width.0 > 0 && requested_size.height.0 > 0,
        "atlas dimensions must be positive"
    );
    ensure!(
        requested_size.width <= max_size.width && requested_size.height <= max_size.height,
        "atlas tile size {}x{} exceeds maximum texture size {}x{}",
        requested_size.width.0,
        requested_size.height.0,
        max_size.width.0,
        max_size.height.0,
    );

    if is_oversized(requested_size, default_size) {
        let tile_id = dedicated_ids.next();
        Ok((
            requested_size,
            TextureLayout::Dedicated {
                size: requested_size,
                tile_id,
                allocated: false,
            },
        ))
    } else {
        Ok((
            default_size,
            TextureLayout::Shared(BucketedAtlasAllocator::new(size_to_etagere(default_size))),
        ))
    }
}

/// Allocates a single tile within `layout`. Dedicated textures accept only
/// their one planned tile and reject every subsequent request.
pub(crate) fn allocate_tile(
    layout: &mut TextureLayout,
    texture_id: AtlasTextureId,
    size: Size<DevicePixels>,
) -> Option<AtlasTile> {
    match layout {
        TextureLayout::Shared(allocator) => {
            let allocation = allocator.allocate(size_to_etagere(size))?;
            Some(AtlasTile {
                texture_id,
                tile_id: allocation.id.into(),
                bounds: Bounds {
                    origin: point_from_etagere(allocation.rectangle.min),
                    size,
                },
                padding: 0,
            })
        }
        TextureLayout::Dedicated {
            size: expected_size,
            tile_id,
            allocated,
        } => {
            if *allocated || size != *expected_size {
                return None;
            }
            *allocated = true;
            Some(AtlasTile {
                texture_id,
                tile_id: *tile_id,
                bounds: Bounds {
                    origin: Point::default(),
                    size,
                },
                padding: 0,
            })
        }
    }
}

/// Releases `tile_id` from `layout`. Returns `false` if a stale `TileId` does
/// not match the current dedicated texture.
pub(crate) fn deallocate(layout: &mut TextureLayout, tile_id: TileId) -> bool {
    match layout {
        TextureLayout::Shared(allocator) => {
            allocator.deallocate(tile_id.into());
            true
        }
        TextureLayout::Dedicated {
            tile_id: expected_id,
            allocated,
            ..
        } => {
            if !*allocated || *expected_id != tile_id {
                return false;
            }
            *allocated = false;
            true
        }
    }
}

/// Tries to pack `size` into an existing shared atlas page, searching
/// front-to-back and never touching dedicated textures.
///
/// Oversized requests immediately return `None` so callers allocate a fresh
/// dedicated texture without scanning existing pages.
pub(crate) fn allocate_existing<E: AtlasEntry>(
    textures: &mut AtlasTextureList<E>,
    size: Size<DevicePixels>,
    default_size: Size<DevicePixels>,
) -> Option<AtlasTile> {
    if is_oversized(size, default_size) {
        return None;
    }

    for entry in textures.iter_mut() {
        if !entry.layout().is_shared() {
            continue;
        }
        let id = entry.id();
        if let Some(tile) = allocate_tile(entry.layout_mut(), id, size) {
            *entry.live_keys_mut() += 1;
            return Some(tile);
        }
    }

    None
}

/// Removes `tile` from `textures`, returning the removed entry (so its GPU
/// texture is dropped by the caller) and recycling its slot index into
/// `free_list` once no live keys remain.
pub(crate) fn remove_from_list<E: AtlasEntry>(
    textures: &mut AtlasTextureList<E>,
    tile: AtlasTile,
) -> Option<E> {
    let index = tile.texture_id.index as usize;
    let texture_slot = textures.textures.get_mut(index)?;
    if !texture_slot
        .as_ref()
        .is_some_and(|entry| entry.id() == tile.texture_id)
    {
        return None;
    }

    let mut entry = texture_slot.take()?;
    if !deallocate(entry.layout_mut(), tile.tile_id) {
        *texture_slot = Some(entry);
        return None;
    }
    *entry.live_keys_mut() -= 1;
    if entry.live_keys() == 0 {
        textures.free_list.push(index);
        Some(entry)
    } else {
        *texture_slot = Some(entry);
        None
    }
}

fn size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    etagere::Size::new(size.width.into(), size.height.into())
}

fn point_from_etagere(value: etagere::Point) -> Point<DevicePixels> {
    Point {
        x: DevicePixels::from(value.x),
        y: DevicePixels::from(value.y),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use anyhow::{Context as _, Result};
    use gpui::{
        AtlasBackend, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind, AtlasTextureList,
        AtlasTile, DevicePixels, ImageId, Point, RenderImageParams, RenderSvgParams, Size, size,
    };

    use super::{
        AtlasEntry, DedicatedIds, TextureLayout, allocate_existing, allocate_tile, plan_texture,
        remove_from_list,
    };

    const DEFAULT_SIZE: Size<DevicePixels> = Size {
        width: DevicePixels(1024),
        height: DevicePixels(1024),
    };
    const MAX_SIZE: Size<DevicePixels> = Size {
        width: DevicePixels(16384),
        height: DevicePixels(16384),
    };

    struct FakeGpuTexture {
        size: Size<DevicePixels>,
        live_count: Arc<AtomicUsize>,
    }

    impl FakeGpuTexture {
        fn new(size: Size<DevicePixels>, live_count: Arc<AtomicUsize>) -> Self {
            live_count.fetch_add(1, Ordering::SeqCst);
            Self { size, live_count }
        }
    }

    impl Drop for FakeGpuTexture {
        fn drop(&mut self) {
            self.live_count.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct FakeAtlasTexture {
        id: AtlasTextureId,
        layout: TextureLayout,
        gpu_texture: FakeGpuTexture,
        live_atlas_keys: u32,
    }

    impl AtlasEntry for FakeAtlasTexture {
        fn id(&self) -> AtlasTextureId {
            self.id
        }

        fn layout(&self) -> &TextureLayout {
            &self.layout
        }

        fn layout_mut(&mut self) -> &mut TextureLayout {
            &mut self.layout
        }

        fn live_keys(&self) -> u32 {
            self.live_atlas_keys
        }

        fn live_keys_mut(&mut self) -> &mut u32 {
            &mut self.live_atlas_keys
        }
    }

    struct FakeAtlasBackend {
        monochrome_textures: AtlasTextureList<FakeAtlasTexture>,
        polychrome_textures: AtlasTextureList<FakeAtlasTexture>,
        dedicated_ids: DedicatedIds,
        live_gpu_textures: Arc<AtomicUsize>,
    }

    impl FakeAtlasBackend {
        fn new() -> Self {
            Self {
                monochrome_textures: AtlasTextureList::default(),
                polychrome_textures: AtlasTextureList::default(),
                dedicated_ids: DedicatedIds::default(),
                live_gpu_textures: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn textures(&self, kind: AtlasTextureKind) -> &AtlasTextureList<FakeAtlasTexture> {
            match kind {
                AtlasTextureKind::Monochrome => &self.monochrome_textures,
                AtlasTextureKind::Polychrome => &self.polychrome_textures,
                AtlasTextureKind::Subpixel => unreachable!(),
            }
        }

        fn textures_mut(
            &mut self,
            kind: AtlasTextureKind,
        ) -> &mut AtlasTextureList<FakeAtlasTexture> {
            match kind {
                AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
                AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
                AtlasTextureKind::Subpixel => unreachable!(),
            }
        }

        fn texture(&self, id: AtlasTextureId) -> Option<&FakeAtlasTexture> {
            self.textures(id.kind)
                .textures
                .get(id.index as usize)?
                .as_ref()
        }

        fn live_gpu_texture_count(&self) -> usize {
            self.live_gpu_textures.load(Ordering::SeqCst)
        }

        fn live_bytes(&self, kind: AtlasTextureKind) -> usize {
            let bpp = match kind {
                AtlasTextureKind::Monochrome => 1,
                AtlasTextureKind::Polychrome => 4,
                AtlasTextureKind::Subpixel => unreachable!(),
            };
            self.textures(kind)
                .textures
                .iter()
                .flatten()
                .map(|tex| {
                    (tex.gpu_texture.size.width.0 as usize)
                        * (tex.gpu_texture.size.height.0 as usize)
                        * bpp
                })
                .sum()
        }
    }

    impl AtlasBackend for FakeAtlasBackend {
        fn insert(
            &mut self,
            kind: AtlasTextureKind,
            requested_size: Size<DevicePixels>,
            _bytes: &[u8],
        ) -> Result<AtlasTile> {
            {
                let textures = self.textures_mut(kind);
                if let Some(tile) = allocate_existing(textures, requested_size, DEFAULT_SIZE) {
                    return Ok(tile);
                }
            }

            let (tex_size, layout) = plan_texture(
                requested_size,
                DEFAULT_SIZE,
                MAX_SIZE,
                &mut self.dedicated_ids,
            )?;
            let gpu_texture = FakeGpuTexture::new(tex_size, Arc::clone(&self.live_gpu_textures));
            let textures = self.textures_mut(kind);
            let index = textures.free_list.pop().unwrap_or_else(|| {
                let index = textures.textures.len();
                textures.textures.push(None);
                index
            });
            let id = AtlasTextureId {
                index: index as u32,
                kind,
            };
            let entry = textures.textures[index].insert(FakeAtlasTexture {
                id,
                layout,
                gpu_texture,
                live_atlas_keys: 0,
            });
            let tile = allocate_tile(&mut entry.layout, entry.id, requested_size)
                .context("allocating atlas tile")?;
            entry.live_atlas_keys += 1;
            Ok(tile)
        }

        fn remove(&mut self, tile: AtlasTile) {
            let textures = self.textures_mut(tile.texture_id.kind);
            remove_from_list(textures, tile);
        }
    }

    fn image_key(id: usize) -> AtlasKey {
        AtlasKey::Image(RenderImageParams {
            image_id: ImageId(id),
            frame_index: 0,
        })
    }

    fn svg_key(id: usize, tile_size: Size<DevicePixels>) -> AtlasKey {
        AtlasKey::Svg(RenderSvgParams {
            path: format!("icon-{id}.svg").into(),
            size: tile_size,
        })
    }

    fn insert(
        state: &mut AtlasState<FakeAtlasBackend>,
        key: AtlasKey,
        tile_size: Size<DevicePixels>,
    ) -> AtlasTile {
        state
            .get_or_insert_with(key, &mut || Ok(Some((tile_size, Cow::Borrowed(&[])))))
            .expect("insert should succeed")
            .expect("tile should be returned")
    }

    #[test]
    fn oversized_polychrome_gets_exact_dedicated_texture_and_is_not_pinned_by_small_sprites() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        let oversized_key = image_key(1);
        let icon_a_key = image_key(2);
        let icon_b_key = image_key(3);

        let oversized = insert(
            &mut state,
            oversized_key.clone(),
            size(DevicePixels(1200), DevicePixels(800)),
        );
        let icon_a = insert(
            &mut state,
            icon_a_key.clone(),
            size(DevicePixels(32), DevicePixels(32)),
        );
        let icon_b = insert(
            &mut state,
            icon_b_key.clone(),
            size(DevicePixels(48), DevicePixels(48)),
        );

        assert_ne!(oversized.texture_id, icon_a.texture_id);
        assert_eq!(icon_a.texture_id, icon_b.texture_id);
        assert_eq!(oversized.bounds.origin, Point::default());
        assert_eq!(
            oversized.bounds.size,
            size(DevicePixels(1200), DevicePixels(800))
        );

        let oversized_tex = state.backend.texture(oversized.texture_id).unwrap();
        assert_eq!(
            oversized_tex.gpu_texture.size,
            size(DevicePixels(1200), DevicePixels(800))
        );
        assert!(!oversized_tex.layout.is_shared());
        assert_eq!(state.backend.live_gpu_texture_count(), 2);
        assert_eq!(
            state.backend.live_bytes(AtlasTextureKind::Polychrome),
            1200 * 800 * 4 + 1024 * 1024 * 4
        );

        // Dropping the oversized image immediately drops its backing GPU texture
        // while keeping the shared icon page intact.
        state.remove(&oversized_key);
        assert!(state.backend.texture(oversized.texture_id).is_none());
        assert!(state.backend.texture(icon_a.texture_id).is_some());
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
        assert_eq!(
            state.backend.live_bytes(AtlasTextureKind::Polychrome),
            1024 * 1024 * 4
        );
    }

    #[test]
    fn wide_or_tall_strips_over_1024_are_exact_sized_and_dedicated() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        let wide_key = image_key(1);
        let tall_key = image_key(2);
        let icon_key = image_key(3);

        let wide = insert(
            &mut state,
            wide_key.clone(),
            size(DevicePixels(1025), DevicePixels(64)),
        );
        let tall = insert(
            &mut state,
            tall_key.clone(),
            size(DevicePixels(64), DevicePixels(1025)),
        );
        let icon = insert(
            &mut state,
            icon_key.clone(),
            size(DevicePixels(32), DevicePixels(32)),
        );

        assert_ne!(wide.texture_id, tall.texture_id);
        assert_ne!(wide.texture_id, icon.texture_id);
        assert_ne!(tall.texture_id, icon.texture_id);

        assert_eq!(
            state
                .backend
                .texture(wide.texture_id)
                .unwrap()
                .gpu_texture
                .size,
            size(DevicePixels(1025), DevicePixels(64))
        );
        assert_eq!(
            state
                .backend
                .texture(tall.texture_id)
                .unwrap()
                .gpu_texture
                .size,
            size(DevicePixels(64), DevicePixels(1025))
        );

        state.remove(&wide_key);
        state.remove(&tall_key);
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
        assert!(state.backend.texture(icon.texture_id).is_some());
    }

    #[test]
    fn oversized_monochrome_svg_gets_dedicated_texture_and_is_not_pinned_by_small_svgs() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        let big_size = size(DevicePixels(1400), DevicePixels(600));
        let small_size = size(DevicePixels(24), DevicePixels(24));
        let big_key = svg_key(1, big_size);
        let small_key = svg_key(2, small_size);

        let big = insert(&mut state, big_key.clone(), big_size);
        let small = insert(&mut state, small_key.clone(), small_size);

        assert_ne!(big.texture_id, small.texture_id);
        assert_eq!(
            state
                .backend
                .texture(big.texture_id)
                .unwrap()
                .gpu_texture
                .size,
            big_size
        );

        state.remove(&big_key);
        assert!(state.backend.texture(big.texture_id).is_none());
        assert!(state.backend.texture(small.texture_id).is_some());
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
    }

    #[test]
    fn reusing_freed_dedicated_slot_keeps_other_ids_valid_and_assigns_unique_tile_id() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        let icon_key = image_key(1);
        let big_a_key = image_key(2);
        let big_b_key = image_key(3);

        let icon = insert(
            &mut state,
            icon_key.clone(),
            size(DevicePixels(32), DevicePixels(32)),
        );
        let big_a = insert(
            &mut state,
            big_a_key.clone(),
            size(DevicePixels(1200), DevicePixels(800)),
        );
        assert_eq!(icon.texture_id.index, 0);
        assert_eq!(big_a.texture_id.index, 1);

        state.remove(&big_a_key);
        assert!(state.backend.texture(big_a.texture_id).is_none());
        assert!(state.backend.texture(icon.texture_id).is_some());

        // Re-inserting another oversized image reuses slot 1 with a new TileId.
        let big_b = insert(
            &mut state,
            big_b_key.clone(),
            size(DevicePixels(1200), DevicePixels(800)),
        );
        assert_eq!(big_b.texture_id.index, 1);
        assert_ne!(big_b.tile_id, big_a.tile_id);
        assert!(state.backend.texture(icon.texture_id).is_some());

        // A stale backend remove with the old tile_id must not evict the new occupant.
        state.backend.remove(big_a);
        assert!(state.backend.texture(big_b.texture_id).is_some());
        assert_eq!(state.backend.live_gpu_texture_count(), 2);

        state.remove(&big_b_key);
        assert!(state.backend.texture(big_b.texture_id).is_none());
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
    }

    #[test]
    fn front_to_back_shared_packing_keeps_small_icons_from_pinning_overflow_pages() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        // Page 0 starts with one small icon and one 600x600 tile.
        let icon_a = insert(
            &mut state,
            image_key(1),
            size(DevicePixels(32), DevicePixels(32)),
        );
        let medium = insert(
            &mut state,
            image_key(2),
            size(DevicePixels(600), DevicePixels(600)),
        );
        assert_eq!(icon_a.texture_id, medium.texture_id);

        // A 900x900 image does not fit on page 0, so it opens shared page 1.
        let overflow_key = image_key(3);
        let overflow = insert(
            &mut state,
            overflow_key.clone(),
            size(DevicePixels(900), DevicePixels(900)),
        );
        assert_ne!(overflow.texture_id, icon_a.texture_id);

        // Subsequent small icon packs into page 0 (which still has room) rather
        // than pinning the overflow page 1.
        let icon_b = insert(
            &mut state,
            image_key(4),
            size(DevicePixels(32), DevicePixels(32)),
        );
        assert_eq!(icon_b.texture_id, icon_a.texture_id);

        // Evicting the 900x900 image frees page 1 completely.
        state.remove(&overflow_key);
        assert!(state.backend.texture(overflow.texture_id).is_none());
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
    }

    #[test]
    fn exact_1024_square_fits_shared_page_and_frees_on_remove() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        let exact_key = image_key(1);
        let icon_key = image_key(2);

        let exact = insert(
            &mut state,
            exact_key.clone(),
            size(DevicePixels(1024), DevicePixels(1024)),
        );
        let icon = insert(
            &mut state,
            icon_key.clone(),
            size(DevicePixels(32), DevicePixels(32)),
        );
        assert_ne!(exact.texture_id, icon.texture_id);

        state.remove(&exact_key);
        assert!(state.backend.texture(exact.texture_id).is_none());
        assert!(state.backend.texture(icon.texture_id).is_some());
        assert_eq!(state.backend.live_gpu_texture_count(), 1);
    }

    #[test]
    fn tiles_exceeding_max_atlas_size_error_without_allocating_texture() {
        let mut state = AtlasState::new(FakeAtlasBackend::new());

        for bad_size in [
            size(DevicePixels(16385), DevicePixels(64)),
            size(DevicePixels(64), DevicePixels(16385)),
            size(DevicePixels(0), DevicePixels(64)),
            size(DevicePixels(64), DevicePixels(0)),
            size(DevicePixels(-1), DevicePixels(64)),
        ] {
            let err = state
                .backend
                .insert(AtlasTextureKind::Polychrome, bad_size, &[])
                .expect_err("invalid or too-large tile must fail");
            assert!(!err.to_string().is_empty());
            assert_eq!(state.backend.live_gpu_texture_count(), 0);
            assert_eq!(state.backend.polychrome_textures.textures.len(), 0);
            assert_eq!(state.backend.polychrome_textures.free_list.len(), 0);
        }
    }
}
