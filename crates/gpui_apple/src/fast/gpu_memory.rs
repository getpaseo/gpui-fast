//! Read-only GPU cache memory telemetry for `MetalRenderer`.
//!
//! Apple's AGX driver packs `MTLStorageMode::Private` textures into opaque
//! 4 MiB slabs in `footprint`, making per-cache attribution impossible from
//! outside the process. This module reports the logical bytes held by each
//! renderer-owned GPU cache and optionally logs them when
//! `GPUI_LOG_GPU_MEMORY=1` is set.

use std::sync::OnceLock;

use objc2::runtime::ProtocolObject;
use objc2_metal::MTLTexture;

use crate::metal_renderer::MetalRenderer;

/// How many drawn frames separate periodic telemetry log lines when
/// `GPUI_LOG_GPU_MEMORY=1` is enabled.
const LOG_EVERY_FRAMES: u64 = 120;

const MIB: f64 = (1024 * 1024) as f64;

/// Logical bytes currently retained by each GPU cache of a `MetalRenderer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GpuCacheMemoryStats {
    pub(crate) tile_cache_bytes: u64,
    pub(crate) tile_pool_bytes: u64,
    pub(crate) effect_pool_bytes: u64,
    pub(crate) effect_active_bytes: u64,
    pub(crate) path_intermediate_bytes: u64,
    pub(crate) backdrop_cache_bytes: u64,
    pub(crate) instance_pool_bytes: u64,
}

impl GpuCacheMemoryStats {
    /// Total bytes across `MTLStorageMode::Private` caches (excludes the
    /// `StorageModeShared` instance buffer pool).
    pub(crate) fn total_private_bytes(self) -> u64 {
        self.tile_cache_bytes
            + self.tile_pool_bytes
            + self.effect_pool_bytes
            + self.effect_active_bytes
            + self.path_intermediate_bytes
            + self.backdrop_cache_bytes
    }
}

/// Logical BGRA8 byte size of a 2D Metal texture.
pub(crate) fn texture_bytes(texture: &ProtocolObject<dyn MTLTexture>) -> u64 {
    (texture.width() * texture.height() * 4) as u64
}

/// Whether `GPUI_LOG_GPU_MEMORY` enables telemetry logging.
pub(crate) fn is_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| parse_enabled(std::env::var("GPUI_LOG_GPU_MEMORY").ok().as_deref()))
}

fn parse_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| !matches!(value, "" | "0" | "false" | "no"))
}

/// Collects a snapshot of bytes held by every GPU cache on `renderer`.
pub(crate) fn stats(renderer: &MetalRenderer) -> GpuCacheMemoryStats {
    let (tile_cache_bytes, tile_pool_bytes) = renderer.fast_layers.memory_bytes();
    let effect_pool_bytes = renderer.effect_texture_pool.bytes();
    let effect_active_bytes = renderer
        .effect_group_textures
        .values()
        .map(|texture| texture_bytes(texture))
        .sum();
    let path_intermediate_bytes = renderer
        .path_intermediate_texture
        .as_deref()
        .map_or(0, texture_bytes);
    let backdrop_cache_bytes = renderer.backdrop_cache.as_deref().map_or(0, texture_bytes);
    let instance_pool_bytes =
        crate::fast::instance_buffers::pooled_bytes(&renderer.instance_buffer_pool.lock());
    GpuCacheMemoryStats {
        tile_cache_bytes,
        tile_pool_bytes,
        effect_pool_bytes,
        effect_active_bytes,
        path_intermediate_bytes,
        backdrop_cache_bytes,
        instance_pool_bytes,
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / MIB
}

fn format_stats(stats: GpuCacheMemoryStats) -> String {
    format!(
        "private={:.2}MiB (tiles={:.2}, tile_pool={:.2}, effect_pool={:.2}, effect_active={:.2}, path={:.2}, backdrop={:.2}) instance_pool={:.2}MiB",
        mib(stats.total_private_bytes()),
        mib(stats.tile_cache_bytes),
        mib(stats.tile_pool_bytes),
        mib(stats.effect_pool_bytes),
        mib(stats.effect_active_bytes),
        mib(stats.path_intermediate_bytes),
        mib(stats.backdrop_cache_bytes),
        mib(stats.instance_pool_bytes),
    )
}

/// Logs a cache trim transition when `GPUI_LOG_GPU_MEMORY=1` is set.
pub(crate) fn log_trim(reason: &str, before: GpuCacheMemoryStats, after: GpuCacheMemoryStats) {
    if !is_enabled() {
        return;
    }
    eprintln!(
        "[gpui-gpu-mem] {reason}: {:.2} -> {:.2} MiB | {}",
        mib(before.total_private_bytes()),
        mib(after.total_private_bytes()),
        format_stats(after),
    );
}

/// Logs periodic frame cache usage when `GPUI_LOG_GPU_MEMORY=1` is set.
pub(crate) fn log_frame(renderer: &MetalRenderer) {
    if !is_enabled() {
        return;
    }
    let frame = renderer.fast_layers.frame_count();
    if frame == 0 || !frame.is_multiple_of(LOG_EVERY_FRAMES) {
        return;
    }
    let snapshot = stats(renderer);
    eprintln!("[gpui-gpu-mem] frame={frame}: {}", format_stats(snapshot));
}

#[cfg(test)]
mod tests {
    use super::{GpuCacheMemoryStats, format_stats, parse_enabled, stats};
    use crate::metal_renderer::MetalRenderer;
    use gpui::{Bounds, ClipMask, DevicePixels, ScaledPixels, Scene, point, size};

    #[test]
    fn parses_env_flag() {
        assert!(!parse_enabled(None));
        assert!(!parse_enabled(Some("")));
        assert!(!parse_enabled(Some("0")));
        assert!(!parse_enabled(Some("false")));
        assert!(!parse_enabled(Some("no")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some("true")));
    }

    #[test]
    fn total_private_bytes_excludes_shared_instance_pool() {
        let snapshot = GpuCacheMemoryStats {
            tile_cache_bytes: 10,
            tile_pool_bytes: 20,
            effect_pool_bytes: 30,
            effect_active_bytes: 40,
            path_intermediate_bytes: 50,
            backdrop_cache_bytes: 60,
            instance_pool_bytes: 1_000,
        };
        assert_eq!(snapshot.total_private_bytes(), 210);
        let formatted = format_stats(snapshot);
        assert!(formatted.contains("private="));
        assert!(formatted.contains("tiles="));
        assert!(formatted.contains("effect_pool="));
        assert!(formatted.contains("path="));
        assert!(formatted.contains("backdrop="));
        assert!(formatted.contains("instance_pool="));
    }

    #[test]
    fn stats_report_active_caches_and_zero_after_background_trim() {
        let mut renderer = MetalRenderer::new_headless(Default::default()).unwrap();
        let viewport = size(DevicePixels(320), DevicePixels(240));
        let full = Bounds {
            origin: point(ScaledPixels(0.), ScaledPixels(0.)),
            size: size(ScaledPixels(320.), ScaledPixels(240.)),
        };
        let mut scene = Scene::default();
        let scope = scene.begin_effect_group_blended(
            1.0,
            gpui::GroupEffect::None,
            gpui::BlendMode::Multiply,
        );
        scene.insert_primitive(gpui::Quad {
            order: 0,
            border_style_and_transform: 0,
            bounds: full,
            content_mask: ClipMask::new(full),
            background: gpui::rgb(0x4488cc).into(),
            border_color: gpui::Hsla::default(),
            corner_radii: gpui::Corners::default(),
            border_widths: gpui::Edges::default(),
        });
        scene.end_effect_group(scope, full);
        let mut path = gpui::Path::new(point(gpui::px(20.), gpui::px(20.)));
        path.line_to(point(gpui::px(80.), gpui::px(20.)));
        path.line_to(point(gpui::px(50.), gpui::px(80.)));
        path.line_to(point(gpui::px(20.), gpui::px(20.)));
        path.content_mask = ClipMask::new(Bounds {
            origin: point(gpui::px(0.), gpui::px(0.)),
            size: size(gpui::px(320.), gpui::px(240.)),
        });
        path.color = gpui::rgb(0xff3366).into();
        scene.insert_primitive(path.scale(1.));
        scene.finish();

        renderer.render_scene_to_image(&scene, viewport).unwrap();
        let active = stats(&renderer);
        assert!(active.effect_active_bytes > 0);
        assert!(active.backdrop_cache_bytes > 0);
        assert!(active.path_intermediate_bytes > 0);
        assert!(active.total_private_bytes() > 0);

        renderer.trim_background();
        let after = stats(&renderer);
        assert_eq!(after.total_private_bytes(), 0);
        assert_eq!(after.instance_pool_bytes, 0);
    }
}
