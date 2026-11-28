//! What a Linux window's renderer lends the rest of the app: textures made
//! from CPU pixels, DMA-BUF imports and offscreen renders.
//!
//! Both window types forward `PlatformWindow`'s methods for these here with
//! their state, so the logic exists once for Wayland and X11.

use anyhow::Context as _;
#[cfg(any(test, feature = "test-support"))]
use gpui::Scene;
use gpui::{DmaBufCapabilities, DmaBufDescriptor, ExternalTexture, Size};
use gpui_wgpu::WgpuRenderer;
use std::cell::RefCell;

/// A window state that owns a renderer.
pub(crate) trait HasRenderer {
    fn renderer(&self) -> Option<&WgpuRenderer>;
    fn renderer_mut(&mut self) -> Option<&mut WgpuRenderer>;
}

#[cfg(feature = "wayland")]
impl HasRenderer for crate::linux::wayland::window::WaylandWindowState {
    fn renderer(&self) -> Option<&WgpuRenderer> {
        self.renderer.as_ref()
    }

    fn renderer_mut(&mut self) -> Option<&mut WgpuRenderer> {
        self.renderer.as_mut()
    }
}

#[cfg(feature = "x11")]
impl HasRenderer for crate::linux::X11WindowState {
    fn renderer(&self) -> Option<&WgpuRenderer> {
        self.renderer.as_ref()
    }

    fn renderer_mut(&mut self) -> Option<&mut WgpuRenderer> {
        self.renderer.as_mut()
    }
}

pub(crate) fn external_texture_from_rgba<S: HasRenderer>(
    state: &RefCell<S>,
    size: Size<u32>,
    bgra: &[u8],
) -> anyhow::Result<ExternalTexture> {
    let state = state.borrow();
    let renderer = state
        .renderer()
        .context("the window's renderer has been released")?;
    let (Some(device), Some(queue)) = (renderer.device(), renderer.queue()) else {
        anyhow::bail!("the window's GPU resources have been released");
    };
    Ok(gpui_wgpu::external_texture_from_rgba(
        device,
        queue,
        (size.width, size.height),
        bgra,
    ))
}

pub(crate) fn dmabuf_capabilities<S: HasRenderer>(
    state: &RefCell<S>,
) -> Option<DmaBufCapabilities> {
    state.borrow().renderer()?.dmabuf_capabilities()
}

pub(crate) fn import_dmabuf<S: HasRenderer>(
    state: &RefCell<S>,
    descriptor: DmaBufDescriptor,
) -> anyhow::Result<ExternalTexture> {
    let state = state.borrow();
    let device = state
        .renderer()
        .and_then(|renderer| renderer.device())
        .context("the window's GPU resources have been released")?;
    gpui_wgpu::dmabuf::import(device, &descriptor)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn render_to_image<S: HasRenderer>(
    state: &RefCell<S>,
    scene: &Scene,
) -> anyhow::Result<image::RgbaImage> {
    state
        .borrow_mut()
        .renderer_mut()
        .ok_or_else(|| anyhow::anyhow!("the window has no renderer"))?
        .render_to_image(scene)
}
