mod cosmic_text_system;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[path = "fast/dmabuf.rs"]
pub mod dmabuf;
#[path = "fast/external_textures.rs"]
mod external_textures;
mod fast;
mod wgpu_atlas;
#[path = "fast/wgpu_context.rs"]
mod wgpu_context;
#[path = "fast/wgpu_renderer.rs"]
mod wgpu_renderer;

pub use cosmic_text_system::*;
pub use external_textures::SurfaceTexture;
#[cfg(not(target_family = "wasm"))]
pub use external_textures::external_texture_from_rgba;
pub use fast::dynamic_textures::WgpuDynamicTexture;
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(
    not(target_family = "wasm"),
    any(test, feature = "bench-support", feature = "test-support")
))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
