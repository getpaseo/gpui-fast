//! `Window`'s methods for clipping, transforming and grouping what is drawn, and for
//! painting external textures and transformed SVGs.

use crate::fast::clip_mask::ClipMask;
use crate::{
    App, BlendMode, Bounds, ContentMask, GroupEffect, Hsla, Pixels, Point, ScaledPixels,
    SharedString, Size, TransformationMatrix, Window, point,
};
use anyhow::Result;

impl Window {
    /// Like [`Window::with_content_mask`], with a mask that may be rounded: what `f` draws is also
    /// clipped to the mask's rounded rectangle, the innermost one when masks nest.
    pub fn with_clip_mask<R>(
        &mut self,
        mask: Option<ClipMask<Pixels>>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.invalidator.debug_assert_paint_or_prepaint();
        if let Some(mask) = mask {
            let mask = mask.intersect(&self.clip_mask());
            self.content_mask_stack.push(mask);
            let result = f(self);
            self.content_mask_stack.pop();
            result
        } else {
            f(self)
        }
    }

    /// The mask the window draws under, with its rounded rectangle; see [`Window::content_mask`].
    pub fn clip_mask(&self) -> ClipMask<Pixels> {
        self.invalidator.debug_assert_paint_or_prepaint();
        self.content_mask_stack.last().cloned().unwrap_or_else(|| {
            ClipMask::new(Bounds {
                origin: Point::default(),
                size: self.viewport_size,
            })
        })
    }

    /// Draws and hit-tests what `f` does under `matrix`, which places the
    /// current space on the window; transforms nest. Translations are in
    /// logical pixels. Usable in prepaint, for hitboxes, and in paint.
    ///
    /// To turn about a point, use [`Window::with_transformation_about`].
    pub fn with_transformation<R>(
        &mut self,
        matrix: TransformationMatrix,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        if matrix == TransformationMatrix::unit() {
            return f(self);
        }
        let scale = self.scale_factor();
        let scaled = TransformationMatrix {
            rotation_scale: matrix.rotation_scale,
            translation: [matrix.translation[0] * scale, matrix.translation[1] * scale],
        };
        let fast_mask = crate::fast::transform::push_content_mask(self, &matrix);
        let previous = self.fast_transformation;
        self.fast_transformation = previous.compose(matrix);
        let scene_previous = self.next_frame.scene.push_transform(scaled);
        let result = f(self);
        crate::fast::transform::pop_content_mask(self, fast_mask);
        self.next_frame.scene.pop_transform(scene_previous);
        self.fast_transformation = previous;
        result
    }

    /// Paints what `f` does through `filter`, after any filter already in force.
    /// Each primitive is filtered on its own, so overlapping content is not
    /// filtered as a group.
    pub fn with_color_filter<R>(
        &mut self,
        filter: crate::ColorFilter,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        if filter.is_identity() {
            return f(self);
        }
        let previous = self.next_frame.scene.push_color_filter(filter);
        let result = f(self);
        self.next_frame.scene.pop_transform(previous);
        result
    }

    /// Paints what `f` does into a texture of its own and composites it with
    /// `opacity`, so overlapping content inside is blended as one image rather
    /// than each shape on its own. Scroll layers do not engage inside a group,
    /// and a group inside a scroll layer's content is painted without one.
    pub fn with_effect_group<R>(&mut self, opacity: f32, f: impl FnOnce(&mut Self) -> R) -> R {
        self.with_group_effect(opacity, GroupEffect::None, f)
    }

    /// Like [`Window::with_effect_group`], doing `effect` to the group's
    /// picture before it is composited. Lengths of the effect are in device
    /// pixels.
    pub fn with_group_effect<R>(
        &mut self,
        opacity: f32,
        effect: GroupEffect,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.with_blended_group(opacity, effect, BlendMode::Normal, f)
    }

    /// Prepaints with `f`, leaving no hitbox it inserts to be hit.
    pub fn without_hitboxes<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let inserted = self.next_frame.hitboxes.len();
        let result = f(self);
        self.next_frame.hitboxes.truncate(inserted);
        result
    }

    /// Whether effect groups are drawn here; inside a scroll layer's content
    /// they are not.
    pub fn paints_effect_groups(&self) -> bool {
        Option::is_none(&self.fast_layers.painting)
    }

    /// Counts `bounds` as painted by the effect group in progress, so a
    /// [`BlendMode::DestinationIn`] group masks all of them.
    pub fn cover_effect_group(&mut self, bounds: Bounds<Pixels>) {
        if Option::is_some(&self.fast_layers.painting) {
            return;
        }
        let scale = self.scale_factor();
        let scaled = Bounds::from_corners(
            point(
                ScaledPixels(bounds.origin.x.0 * scale),
                ScaledPixels(bounds.origin.y.0 * scale),
            ),
            point(
                ScaledPixels((bounds.origin.x.0 + bounds.size.width.0) * scale),
                ScaledPixels((bounds.origin.y.0 + bounds.size.height.0) * scale),
            ),
        );
        self.next_frame.scene.cover_effect_group(scaled);
    }

    /// Like [`Window::with_group_effect`], combining the group's picture with
    /// what is beneath it by `blend`.
    pub fn with_blended_group<R>(
        &mut self,
        opacity: f32,
        effect: GroupEffect,
        blend: BlendMode,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        if opacity >= 1.0 && effect == GroupEffect::None && blend == BlendMode::Normal {
            return f(self);
        }
        if Option::is_some(&self.fast_layers.painting) {
            // Inside a scroll layer's content there are no groups: a shape
            // is faded on its own.
            return self.with_element_opacity((opacity < 1.0).then_some(opacity.max(0.0)), f);
        }
        let scope =
            self.next_frame
                .scene
                .begin_effect_group_blended(opacity.max(0.0), effect, blend);
        let result = f(self);
        let scale = self.scale_factor();
        let window = Bounds::from_corners(
            point(ScaledPixels(0.), ScaledPixels(0.)),
            point(
                ScaledPixels(self.viewport_size.width.0 * scale),
                ScaledPixels(self.viewport_size.height.0 * scale),
            ),
        );
        self.next_frame.scene.end_effect_group(scope, window);
        result
    }

    /// Like [`Window::with_transformation`], with `matrix` applied about
    /// `origin`, a point of the current space.
    pub fn with_transformation_about<R>(
        &mut self,
        origin: Point<Pixels>,
        matrix: TransformationMatrix,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let about = TransformationMatrix::about(origin.x.0, origin.y.0, matrix);
        self.with_transformation(about, f)
    }

    /// The transformation, in logical pixels, that places the current space on
    /// the window.
    pub fn transformation(&self) -> TransformationMatrix {
        self.fast_transformation
    }

    /// A point of the window, mapped into the space transformed by `matrix`
    /// (as a hitbox's `transform`); `None` when it flattens the plane.
    pub fn to_local(
        &self,
        matrix: &TransformationMatrix,
        point: Point<Pixels>,
    ) -> Option<Point<Pixels>> {
        Some(matrix.inverse()?.transform_logical_point(point))
    }

    /// Paint an external GPU texture into the scene for the next frame at the
    /// current z-index. The renderer samples the texture directly — no atlas
    /// upload, no CPU copy.
    ///
    /// This method should only be called as part of the paint phase of element
    /// drawing.
    pub fn paint_external_texture(
        &mut self,
        bounds: Bounds<Pixels>,
        texture: crate::ExternalTexture,
    ) {
        use crate::PaintExternalTexture;

        self.invalidator.debug_assert_paint();

        let bounds = self.snap_bounds(bounds);
        let content_mask = self.snapped_content_mask();
        self.next_frame
            .scene
            .insert_primitive(PaintExternalTexture {
                order: 0,
                bounds,
                content_mask,
                texture,
            });
    }

    /// What this platform can import from dma-bufs, if anything (Linux).
    pub fn dmabuf_capabilities(&self) -> Option<crate::DmaBufCapabilities> {
        self.platform_window.dmabuf_capabilities()
    }

    /// Imports a dma-buf as a GPU texture the renderer can paint (Linux).
    pub fn import_dmabuf(
        &mut self,
        descriptor: crate::DmaBufDescriptor,
    ) -> anyhow::Result<crate::ExternalTexture> {
        self.platform_window.import_dmabuf(descriptor)
    }

    /// Uploads BGRA pixels into a standalone GPU texture and wraps it for
    /// [`Window::paint_external_texture`]. This is the verification affordance
    /// for the external-texture path: it exercises exactly the same paint and
    /// sampling code an imported dma-buf uses, on machines whose driver cannot
    /// import one.
    pub fn external_texture_from_rgba(
        &mut self,
        size: Size<u32>,
        bgra: &[u8],
    ) -> anyhow::Result<crate::ExternalTexture> {
        self.platform_window.external_texture_from_rgba(size, bgra)
    }
}

/// Runs `f` under `mask`, a rectangle that is widened to a [`ClipMask`] first.
pub(crate) fn with_content_mask<R>(
    window: &mut Window,
    mask: Option<ContentMask<Pixels>>,
    f: impl FnOnce(&mut Window) -> R,
) -> R {
    // A rectangle has no rounding, so nested in a rounded mask it keeps that rounding
    window.with_clip_mask(mask.map(ClipMask::from), f)
}

/// The mask the window draws under, with its rounded rectangle.
pub(crate) fn clip_mask(window: &Window) -> ClipMask<Pixels> {
    window.clip_mask()
}

/// Whether painting now is inside an effect group, which is drawn into a transparent texture,
/// where subpixel coverage has no backdrop to blend with and leaves no alpha.
pub(crate) fn in_effect_group(window: &Window) -> bool {
    let scene = &window.next_frame.scene;
    scene.transforms.group(scene.current_transform()) != 0
}

/// A border style packed with no transform assigned yet, as the scene assigns it on insertion.
pub(crate) fn unassigned_border_style(style: crate::BorderStyle) -> u32 {
    crate::Quad::pack_border_style(style, crate::TransformIndex::IDENTITY)
}

/// The window's mask without its rounding.
pub(crate) fn content_mask(window: &Window) -> ContentMask<Pixels> {
    window.clip_mask().into()
}

/// Paints a monochrome SVG under a transformation, drawn under [`Window::with_transformation`],
/// which nests in the current one. `transformation` is in device pixels, as upstream's
/// `Transformation::into_matrix` makes it.
pub(crate) fn paint_svg_transformed(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    path: SharedString,
    data: Option<&[u8]>,
    transformation: TransformationMatrix,
    color: Hsla,
    cx: &App,
) -> Result<()> {
    let scale = window.scale_factor();
    let logical = TransformationMatrix {
        rotation_scale: transformation.rotation_scale,
        translation: [
            transformation.translation[0] / scale,
            transformation.translation[1] / scale,
        ],
    };
    window.with_transformation(logical, |window| {
        window.paint_svg(bounds, path, data, TransformationMatrix::unit(), color, cx)
    })
}
