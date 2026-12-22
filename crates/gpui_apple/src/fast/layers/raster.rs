//! Rasterizing scroll layer tiles: each tile's part of its layer's content,
//! translated into the tile's space, drawn into the tile's texture cleared
//! to the layer's baked background, with the frame's pipelines and a
//! viewport the size of the tile.
//!
//! All position-dependent shading is relative to each primitive's own bounds,
//! and the tile is a whole number of device pixels from the content's
//! origin, so a tile holds exactly the pixels the content would have drawn
//! over the same background in the window.
//!
//! The tiles are encoded into the frame's shared command buffer ahead of
//! effect groups and the main pass. Metal runs a command buffer's encoders in
//! encoding order with automatic texture hazard tracking, so subsequent passes
//! read the rasterized tile textures without committing a second command buffer.

use anyhow::Result;
use gpui::{
    DevicePixels, LayerKey, PrimitiveBatch, Rgba, Scene, TileCoord, decode_layer_tile, size,
};
use objc2::{Message as _, runtime::ProtocolObject};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVMetalTexture;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLPixelFormat, MTLRenderCommandEncoder,
};

use crate::metal_renderer::{
    InstanceBindings, InstanceBufferWriter, MetalRenderer, SurfaceBounds,
    new_command_encoder_for_texture,
};

/// The pixel format of tiles: the drawable's and every pipeline's.
const TILE_FORMAT: MTLPixelFormat = MTLPixelFormat::BGRA8Unorm;

/// Forwarded to by `MetalRenderer::render_frame` before it encodes `scene`:
/// rasterizes the layer tiles `scene` needs that the cache lacks onto the
/// frame's shared `command_buffer` and `writer`, and notes the tiles it
/// composites for `composite::draw_tiles`. Returns whether any tiles were
/// encoded onto `command_buffer`.
pub(crate) fn rasterize_tiles(
    renderer: &mut MetalRenderer,
    scene: &Scene,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    writer: &mut InstanceBufferWriter,
    surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
) -> bool {
    let mut rasterized = crate::fast::rounded_clip::raster_nested_tiles(
        renderer,
        scene,
        command_buffer,
        writer,
        surface_textures,
    );
    let cache = &mut renderer.fast_layers;
    if let Some(layer) = &renderer.layer {
        let size = layer.drawableSize();
        cache.fit_budget_to_window(size.width as u32, size.height as u32);
    }
    if cache.take_failure() {
        cache.clear();
    }
    cache.note_composited(scene);
    let planned = cache.begin_frame(&scene.layers, composited_tiles(scene));
    if planned.is_empty() {
        return rasterized;
    }
    cache.prepare(&renderer.device, TILE_FORMAT, &scene.layers, &planned);
    if let Err(error) = encode(
        renderer,
        scene,
        &planned,
        command_buffer,
        writer,
        surface_textures,
    ) {
        log::error!("failed to rasterize scroll layer tiles: {error:#}");
        // The tiles this frame was to rasterize were not.
        renderer.fast_layers.clear();
    } else {
        rasterized = true;
    }
    renderer.fast_layers.note_composited(scene);
    rasterized
}

/// The layer tiles `scene` composites, in the order it lists them.
fn composited_tiles(scene: &Scene) -> impl Iterator<Item = (LayerKey, TileCoord)> + '_ {
    let has_layers = !scene.layers.frames.is_empty();
    scene
        .polychrome_sprites
        .iter()
        .chain(
            scene
                .group_scenes
                .iter()
                .flat_map(|group| group.polychrome_sprites.iter()),
        )
        .take_while(move |_| has_layers)
        .filter_map(|sprite| decode_layer_tile(sprite.tile.texture_id, sprite.tile.tile_id))
}

/// The clear colour a tile over `background` starts from: the bytes an
/// opaque quad of that colour writes to the frame's non-sRGB texture.
pub(crate) fn clear_color(background: Rgba) -> MTLClearColor {
    MTLClearColor {
        red: background.r as f64,
        green: background.g as f64,
        blue: background.b as f64,
        alpha: background.a as f64,
    }
}

/// Encodes the passes that rasterize `planned` into their textures on the
/// frame's shared `command_buffer` and `writer`.
fn encode(
    renderer: &mut MetalRenderer,
    scene: &Scene,
    planned: &[(usize, TileCoord)],
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    writer: &mut InstanceBufferWriter,
    surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
) -> Result<()> {
    for &(index, tile) in planned {
        let layer = &scene.layers.frames[index];
        let Some(texture) = renderer
            .fast_layers
            .texture(layer.key, tile)
            .map(|texture| texture.retain())
        else {
            debug_assert!(false, "a planned tile was not prepared");
            continue;
        };
        let tile_scene = layer.tile_scene(tile);
        if crate::fast::rounded_clip::has_groups(&tile_scene) {
            crate::fast::rounded_clip::draw_tile(
                renderer,
                &tile_scene,
                writer,
                &texture,
                size(
                    DevicePixels(layer.tile_size as i32),
                    DevicePixels(layer.tile_size as i32),
                ),
                command_buffer,
                clear_color(layer.background),
                surface_textures,
            )?;
            continue;
        }
        let bindings = write_instances(&tile_scene, writer)?;
        let viewport_size = size(
            DevicePixels(layer.tile_size as i32),
            DevicePixels(layer.tile_size as i32),
        );
        let command_encoder = new_command_encoder_for_texture(
            command_buffer,
            &texture,
            viewport_size,
            Some(clear_color(layer.background)),
        )?;
        let drawn = draw_tile_scene(
            renderer,
            &tile_scene,
            &bindings,
            viewport_size,
            &command_encoder,
            surface_textures,
        );
        command_encoder.endEncoding();
        drawn?;
        #[cfg(test)]
        {
            renderer.fast_layers.rasterized += 1;
        }
    }

    Ok(())
}

/// Writes a tile scene's instance data, as upstream's `write_instances` does
/// for a frame.
fn write_instances(scene: &Scene, writer: &mut InstanceBufferWriter) -> Result<InstanceBindings> {
    Ok(InstanceBindings {
        quads: writer.write(&scene.quads)?,
        shadows: writer.write(&scene.shadows)?,
        underlines: writer.write(&scene.underlines)?,
        monochrome_sprites: writer.write(&scene.monochrome_sprites)?,
        polychrome_sprites: writer.write(&scene.polychrome_sprites)?,
        surfaces: writer.write_iter(scene.surfaces.iter().map(|surface| SurfaceBounds {
            bounds: surface.bounds,
            content_mask: surface.content_mask,
        }))?,
        transforms: writer.write(scene.transforms.entries())?,
        color_filters: writer.write(scene.transforms.paints())?,
    })
}

/// Draws a tile scene's batches with the renderer's pipelines, as upstream's
/// `draw_primitives_to_texture` draws a frame without paths.
fn draw_tile_scene(
    renderer: &mut MetalRenderer,
    scene: &Scene,
    bindings: &InstanceBindings,
    viewport_size: gpui::Size<DevicePixels>,
    command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
) -> Result<()> {
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Shadows(range) => {
                renderer.draw_shadows(range, bindings, viewport_size, command_encoder)
            }
            PrimitiveBatch::Quads(range) => {
                renderer.draw_quads(range, bindings, viewport_size, command_encoder)
            }
            PrimitiveBatch::Underlines(range) => {
                renderer.draw_underlines(range, bindings, viewport_size, command_encoder)
            }
            PrimitiveBatch::MonochromeSprites { texture_id, range } => renderer
                .draw_monochrome_sprites(
                    texture_id,
                    range,
                    bindings,
                    viewport_size,
                    command_encoder,
                ),
            PrimitiveBatch::PolychromeSprites { texture_id, range } => renderer
                .draw_polychrome_sprites(
                    texture_id,
                    range,
                    bindings,
                    viewport_size,
                    command_encoder,
                ),
            PrimitiveBatch::Surfaces(range) => renderer.draw_surfaces(
                &scene.surfaces[range.clone()],
                range.start,
                bindings,
                viewport_size,
                command_encoder,
                surface_textures,
            )?,
            // The core keeps paths out of layers: a path rasterized into a
            // tile and moved by an odd number of pixels antialiases
            // differently. External textures stay out too, their pixels
            // changing outside the scene. Metal draws no subpixel sprites.
            PrimitiveBatch::Paths(range)
            | PrimitiveBatch::ExternalTextures(range)
            | PrimitiveBatch::SubpixelSprites { range, .. } => {
                debug_assert!(
                    range.is_empty(),
                    "a layer tile holds a path, external texture or subpixel sprite"
                );
            }
        }
    }
    Ok(())
}
