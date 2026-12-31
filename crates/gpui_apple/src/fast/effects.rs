//! Effect groups on Metal: each group's primitives are drawn into a texture
//! of their own before the frame's main pass, innermost group first, and the
//! sprite the scene composites it with reads that texture. All offscreen effect
//! group and blur passes are encoded into the frame's single command buffer and
//! share its instance buffer writer. See `gpui::fast::effects`.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};

use anyhow::Result;
use gpui::{DevicePixels, GROUP_CONTENT, Scene, Size};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVMetalTexture;
use objc2_metal::{MTLCommandBuffer, MTLTexture};

use crate::metal_renderer::{InstanceBufferWriter, MetalRenderer};

/// Maximum pooled effect texture bytes retained between frames (`12 MiB`).
pub(crate) const EFFECT_POOL_BUDGET_BYTES: u64 = 12 * 1024 * 1024;

/// Maximum consecutive frames an unused effect texture may stay pooled
/// (`0.5 s` at 120 Hz, `1.0 s` at 60 Hz).
pub(crate) const EFFECT_POOL_MAX_IDLE_FRAMES: u64 = 60;

thread_local! {
    /// Set while a group's texture is being drawn, which starts transparent.
    static GROUP_PASS: Cell<bool> = const { Cell::new(false) };
}

/// Whether a group's texture is being drawn, which starts transparent.
pub(crate) fn in_group_pass() -> bool {
    GROUP_PASS.with(Cell::get)
}

fn texture_bytes(texture: &ProtocolObject<dyn MTLTexture>) -> u64 {
    crate::fast::gpu_memory::texture_bytes(texture)
}

struct PooledTexture {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    bytes: u64,
    last_used_frame: u64,
}

/// Byte- and age-bounded pool of offscreen effect group textures.
///
/// Entries are appended on recycle in non-decreasing `last_used_frame` order
/// and popped from the back on reuse, so the front is always the oldest unused
/// texture.
#[derive(Default)]
pub(crate) struct EffectTexturePool {
    entries: VecDeque<PooledTexture>,
    bytes: u64,
    frame: u64,
}

impl EffectTexturePool {
    /// Recycles the previous frame's active group textures into the pool and
    /// immediately evicts aged (`>= 60` frames unused) and over-budget
    /// (`> 12 MiB`) entries, oldest first.
    pub(crate) fn recycle(
        &mut self,
        active: &mut HashMap<(u32, u8), Retained<ProtocolObject<dyn MTLTexture>>>,
        stats: &mut gpui::EffectStats,
    ) {
        let previous_frame = self.frame;
        self.frame += 1;

        for (_, texture) in active.drain() {
            let bytes = texture_bytes(&texture);
            self.bytes += bytes;
            self.entries.push_back(PooledTexture {
                texture,
                bytes,
                last_used_frame: previous_frame,
            });
        }

        while let Some(front) = self.entries.front() {
            if self.frame.saturating_sub(front.last_used_frame) >= EFFECT_POOL_MAX_IDLE_FRAMES {
                let evicted = self.entries.pop_front().expect("front exists");
                self.bytes -= evicted.bytes;
                stats.texture_released(evicted.bytes);
            } else {
                break;
            }
        }

        while self.bytes > EFFECT_POOL_BUDGET_BYTES {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= evicted.bytes;
            stats.texture_released(evicted.bytes);
        }
    }

    /// Removes and returns the most recently used pooled texture with exact
    /// dimensions `(width, height)`, if one is available.
    pub(crate) fn take(
        &mut self,
        width: usize,
        height: usize,
    ) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        let position = self.entries.iter().rposition(|entry| {
            entry.texture.width() == width && entry.texture.height() == height
        })?;
        let entry = self.entries.remove(position)?;
        self.bytes -= entry.bytes;
        Some(entry.texture)
    }

    /// Drops every pooled texture, reporting released bytes to `stats`.
    pub(crate) fn clear(&mut self, stats: &mut gpui::EffectStats) {
        for entry in self.entries.drain(..) {
            stats.texture_released(entry.bytes);
        }
        self.bytes = 0;
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// Drops pooled and active effect textures along with the cached backdrop
/// texture, e.g. on drawable resize or idle trim.
pub(crate) fn release_caches(renderer: &mut MetalRenderer) {
    for (_, texture) in renderer.effect_group_textures.drain() {
        renderer
            .effect_stats
            .texture_released(texture_bytes(&texture));
    }
    renderer
        .effect_texture_pool
        .clear(&mut renderer.effect_stats);
    renderer.backdrop = None;
    renderer.backdrop_cache = None;
}

/// Releases idle GPU caches when the window has drawn no frames for a while
/// or resigned key, keeping scroll tiles visible on the last frame so an
/// inactive window on screen stays cheap to show.
pub(crate) fn trim_idle(renderer: &mut MetalRenderer) {
    let before =
        crate::fast::gpu_memory::is_enabled().then(|| crate::fast::gpu_memory::stats(renderer));
    release_caches(renderer);
    renderer.release_path_textures();
    renderer.fast_layers.trim_idle();
    crate::fast::instance_buffers::trim_idle(&mut renderer.instance_buffer_pool.lock());
    if let Some(before) = before {
        let after = crate::fast::gpu_memory::stats(renderer);
        crate::fast::gpu_memory::log_trim("trim_idle", before, after);
    }
}

/// Releases all GPU caches including every scroll layer tile when the window
/// is hidden, miniaturized, or occluded. The next visible frame re-rasterizes
/// visible tiles into its command buffer before compositing.
pub(crate) fn trim_background(renderer: &mut MetalRenderer) {
    let before =
        crate::fast::gpu_memory::is_enabled().then(|| crate::fast::gpu_memory::stats(renderer));
    release_caches(renderer);
    renderer.release_path_textures();
    renderer.fast_layers.clear();
    crate::fast::instance_buffers::trim_idle(&mut renderer.instance_buffer_pool.lock());
    if let Some(before) = before {
        let after = crate::fast::gpu_memory::stats(renderer);
        crate::fast::gpu_memory::log_trim("trim_background", before, after);
    }
}

/// Encodes every effect group and blur pass of `scene` into its texture on the
/// frame's shared `command_buffer` and `writer`, ahead of the frame's main
/// render pass. Metal serializes render passes encoded on one command buffer
/// with automatic texture hazard tracking, so each group's texture is ready
/// when its blur passes and parent pass sample it.
pub(crate) fn render_groups(
    renderer: &mut MetalRenderer,
    scene: &Scene,
    _viewport_size: Size<DevicePixels>,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    writer: &mut InstanceBufferWriter,
    surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
) -> Result<()> {
    // A group's own pass has no groups, and must not recycle its siblings'.
    if in_group_pass() {
        return Ok(());
    }
    renderer.recycle_group_textures();
    if scene.group_scenes.is_empty() {
        return Ok(());
    }
    for (index, sub) in scene.group_scenes.iter().enumerate().rev() {
        let group = index as u32 + 1;
        let bounds = scene.groups[index].bounds;
        let (width, height) = (bounds.size.width.0 as i32, bounds.size.height.0 as i32);
        if width <= 0 || height <= 0 {
            continue;
        }
        let size = gpui::size(DevicePixels(width), DevicePixels(height));
        let content = renderer.group_texture(width as usize, height as usize)?;
        renderer.effect_stats.passes_drawn += 1;
        GROUP_PASS.with(|pass| pass.set(true));
        let drawn = (|| -> Result<()> {
            renderer.prepare_path_textures(sub, size)?;
            renderer.encode_scene_to_texture(
                sub,
                command_buffer,
                writer,
                &content,
                size,
                surface_textures,
            )
        })();
        GROUP_PASS.with(|pass| pass.set(false));
        drawn?;
        renderer
            .effect_group_textures
            .insert((group, GROUP_CONTENT), content);
        for pass in &scene.group_blurs[index] {
            let target = match renderer.effect_group_textures.get(&(group, pass.to)) {
                Some(texture) => texture.clone(),
                None => {
                    let texture = renderer.group_texture(width as usize, height as usize)?;
                    renderer
                        .effect_group_textures
                        .insert((group, pass.to), texture.clone());
                    texture
                }
            };
            renderer.effect_stats.passes_drawn += 1;
            GROUP_PASS.with(|flag| flag.set(true));
            let drawn = (|| -> Result<()> {
                renderer.prepare_path_textures(&pass.scene, size)?;
                renderer.encode_scene_to_texture(
                    &pass.scene,
                    command_buffer,
                    writer,
                    &target,
                    size,
                    surface_textures,
                )
            })();
            GROUP_PASS.with(|flag| flag.set(false));
            drawn?;
        }
    }
    // Restore the main scene's scroll-tile sprite index mapping in case a
    // group's rounded-clip pass overwrote `fast_layers.composited`.
    renderer.fast_layers.note_composited(scene);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Bounds, ClipMask, DevicePixels, ScaledPixels, Scene, point, size};
    use parking_lot::Mutex;

    use crate::metal_renderer::{InstanceBufferPool, MetalRenderer};

    fn quad_bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        }
    }

    fn group_scene(width: f32, height: f32) -> Scene {
        let mut scene = Scene::default();
        let scope = scene.begin_effect_group(0.5);
        scene.insert_primitive(gpui::Quad {
            order: 0,
            border_style_and_transform: 0,
            bounds: quad_bounds(0., 0., width, height),
            content_mask: ClipMask::new(quad_bounds(0., 0., width, height)),
            background: gpui::rgb(0xff0000).into(),
            border_color: gpui::Hsla::default(),
            corner_radii: gpui::Corners::default(),
            border_widths: gpui::Edges::default(),
        });
        scene.end_effect_group(scope, quad_bounds(0., 0., width, height));
        scene.finish();
        scene
    }

    fn plain_scene() -> Scene {
        let mut scene = Scene::default();
        scene.insert_primitive(gpui::Quad {
            order: 0,
            border_style_and_transform: 0,
            bounds: quad_bounds(0., 0., 64., 64.),
            content_mask: ClipMask::new(quad_bounds(0., 0., 64., 64.)),
            background: gpui::rgb(0x222222).into(),
            border_color: gpui::Hsla::default(),
            corner_radii: gpui::Corners::default(),
            border_widths: gpui::Edges::default(),
        });
        scene.finish();
        scene
    }

    fn blended_group_scene() -> Scene {
        let mut scene = Scene::default();
        let viewport = quad_bounds(0., 0., 200., 200.);
        scene.insert_primitive(gpui::Quad {
            order: 0,
            border_style_and_transform: 0,
            bounds: viewport,
            content_mask: ClipMask::new(viewport),
            background: gpui::rgb(0x808080).into(),
            border_color: gpui::Hsla::default(),
            corner_radii: gpui::Corners::default(),
            border_widths: gpui::Edges::default(),
        });
        let scope = scene.begin_effect_group_blended(
            1.0,
            gpui::GroupEffect::None,
            gpui::BlendMode::Multiply,
        );
        scene.insert_primitive(gpui::Quad {
            order: 0,
            border_style_and_transform: 0,
            bounds: quad_bounds(20., 20., 120., 120.),
            content_mask: ClipMask::new(viewport),
            background: gpui::rgb(0xff8000).into(),
            border_color: gpui::Hsla::default(),
            corner_radii: gpui::Corners::default(),
            border_widths: gpui::Edges::default(),
        });
        scene.end_effect_group(scope, viewport);
        scene.finish();
        scene
    }

    #[test]
    fn effect_texture_pool_enforces_12_mib_byte_cap() {
        let mut renderer = MetalRenderer::new_headless(Default::default()).unwrap();
        let viewport = size(DevicePixels(1320), DevicePixels(1040));
        // Four distinct ~5.0 MiB textures (~20 MiB total) recycled one per frame.
        for delta in 0..4 {
            let scene = group_scene(1280. + (delta * 4) as f32, 1024.);
            renderer.render_scene_to_image(&scene, viewport).unwrap();
        }
        // Recycle the last frame's group texture into the pool.
        renderer
            .render_scene_to_image(&plain_scene(), size(DevicePixels(64), DevicePixels(64)))
            .unwrap();
        let pooled_bytes = renderer.effect_texture_pool.bytes();
        assert!(
            pooled_bytes <= 12 * 1024 * 1024,
            "pooled effect textures used {pooled_bytes} bytes (> 12 MiB)"
        );
        assert!(
            pooled_bytes > 0,
            "most recent textures within budget stay pooled"
        );
    }

    #[test]
    fn effect_texture_pool_evicts_unused_textures_after_60_frames() {
        let mut renderer = MetalRenderer::new_headless(Default::default()).unwrap();
        let viewport = size(DevicePixels(256), DevicePixels(256));
        renderer
            .render_scene_to_image(&group_scene(256., 256.), viewport)
            .unwrap();
        let plain = plain_scene();
        for _ in 0..59 {
            renderer.render_scene_to_image(&plain, viewport).unwrap();
        }
        assert!(
            !renderer.effect_texture_pool.is_empty(),
            "pooled texture should survive fewer than 60 unused frames"
        );
        renderer.render_scene_to_image(&plain, viewport).unwrap();
        assert!(
            renderer.effect_texture_pool.is_empty(),
            "pooled texture should be evicted after 60 unused frames"
        );
    }

    #[test]
    fn resize_and_idle_trim_release_effect_pool_and_backdrop_cache() {
        let mut renderer = MetalRenderer::new_headless(Default::default()).unwrap();
        let viewport = size(DevicePixels(200), DevicePixels(200));
        renderer
            .render_scene_to_image(&blended_group_scene(), viewport)
            .unwrap();
        renderer
            .render_scene_to_image(&plain_scene(), viewport)
            .unwrap();
        assert!(!renderer.effect_texture_pool.is_empty());
        assert!(renderer.backdrop_cache.is_some());

        renderer.update_drawable_size(size(DevicePixels(320), DevicePixels(240)));
        assert!(renderer.effect_texture_pool.is_empty());
        assert!(renderer.effect_group_textures.is_empty());
        assert!(renderer.backdrop_cache.is_none());

        // Populate again and verify idle trim releases everything even when
        // effect_group_textures still holds the last frame's texture.
        renderer
            .render_scene_to_image(&blended_group_scene(), viewport)
            .unwrap();
        assert!(!renderer.effect_group_textures.is_empty());
        assert!(renderer.backdrop_cache.is_some());

        renderer.trim_idle();
        assert!(renderer.effect_texture_pool.is_empty());
        assert!(renderer.effect_group_textures.is_empty());
        assert!(renderer.backdrop_cache.is_none());
    }

    #[test]
    fn multiple_effect_groups_and_blurs_share_one_instance_buffer_and_command_buffer() {
        let pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let mut renderer = MetalRenderer::new_headless(pool.clone()).unwrap();
        let viewport = size(DevicePixels(400), DevicePixels(400));
        let mut scene = Scene::default();
        for index in 0..5 {
            let y = index as f32 * 70.;
            let scope = scene.begin_effect_group_with(1.0, gpui::GroupEffect::Blur { sigma: 3.0 });
            scene.insert_primitive(gpui::Quad {
                order: 0,
                border_style_and_transform: 0,
                bounds: quad_bounds(10., y, 100., 50.),
                content_mask: ClipMask::new(quad_bounds(0., 0., 400., 400.)),
                background: gpui::rgb(0x4488ff).into(),
                border_color: gpui::Hsla::default(),
                corner_radii: gpui::Corners::default(),
                border_widths: gpui::Edges::default(),
            });
            scene.end_effect_group(scope, quad_bounds(0., 0., 400., 400.));
        }
        scene.finish();

        pool.lock().acquisitions = 0;
        renderer.render_scene_to_image(&scene, viewport).unwrap();
        assert_eq!(
            pool.lock().acquisitions,
            1,
            "all effect groups, blur passes, and main scene must share one command buffer and one instance buffer"
        );
    }
}
