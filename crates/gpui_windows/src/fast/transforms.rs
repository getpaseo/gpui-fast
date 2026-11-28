//! The frame's transform and colour filter tables on the GPU.
//!
//! The scene's `TransformTable` is written into two structured buffers, which the vertex stage
//! reads at `t2` and the pixel stage at `t3`.

use anyhow::Result;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
};

use crate::directx_renderer::{create_buffer, create_buffer_view, update_buffer};

/// Entries the transform table's buffer holds; a frame with more draws the
/// rest untransformed.
const CAPACITY: usize = 16384;
/// A `TransformationMatrix` in the shader: a 2x2 matrix then a translation.
const TRANSFORM_SIZE: usize = 24;
/// A `ColorFilter` in the shader: twenty floats.
const FILTER_SIZE: usize = 80;

pub(crate) struct Buffers {
    transform_buffer: ID3D11Buffer,
    transform_view: Option<ID3D11ShaderResourceView>,
    filter_buffer: ID3D11Buffer,
    filter_view: Option<ID3D11ShaderResourceView>,
}

impl Buffers {
    /// Forwarded to by `DirectXGlobalElements::new`.
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        let transform_buffer = create_buffer(device, TRANSFORM_SIZE, CAPACITY)?;
        let transform_view = create_buffer_view(device, &transform_buffer)?;
        let filter_buffer = create_buffer(device, FILTER_SIZE, CAPACITY)?;
        let filter_view = create_buffer_view(device, &filter_buffer)?;
        Ok(Self {
            transform_buffer,
            transform_view,
            filter_buffer,
            filter_view,
        })
    }

    /// Writes the scene's transform table and binds it for the vertex stage.
    pub(crate) fn bind(
        &self,
        device_context: &ID3D11DeviceContext,
        table: &gpui::TransformTable,
    ) -> Result<()> {
        let entries = table.entries();
        let count = entries.len().min(CAPACITY);
        if count > 0 {
            update_buffer(device_context, &self.transform_buffer, &entries[..count])?;
            update_buffer(
                device_context,
                &self.filter_buffer,
                &table.filters()[..count],
            )?;
        }
        unsafe {
            device_context
                .VSSetShaderResources(2, Some(std::slice::from_ref(&self.transform_view)));
            device_context.PSSetShaderResources(3, Some(std::slice::from_ref(&self.filter_view)));
        }
        Ok(())
    }
}

impl crate::directx_renderer::DirectXRenderer {
    /// What the effect groups have cost this renderer so far.
    pub fn effect_stats(&self) -> gpui::EffectStats {
        crate::fast::layers::TileCache::effect_stats(&self.fast_frame.layers)
    }
}

/// External GPU textures are painted by the WGPU renderer, so a batch of them draws nothing here.
pub(crate) fn skip_external() -> Result<()> {
    Ok(())
}

/// The blend state that scales what is beneath a mask sprite by its alpha.
pub(crate) fn destination_in(
    device: &ID3D11Device,
) -> Result<windows::Win32::Graphics::Direct3D11::ID3D11BlendState> {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BLEND_DESC, D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_ZERO,
        D3D11_COLOR_WRITE_ENABLE_ALL,
    };
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = true.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_SRC_ALPHA;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_SRC_ALPHA;
    desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}
