//! The transforms, colour filters and effect groups of a scene, and the
//! `Scene` methods that work with them.

use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ClipMask, Corners, Point, ScaledPixels,
    TileId, point,
    scene::{
        PaddedBool32, PaintOperation, PathId, PolychromeSprite, Primitive, Scene,
        TransformationMatrix,
    },
};
use std::ops::Range;

/// What [`Scene::begin_effect_group`] returns for [`Scene::end_effect_group`].
#[derive(Clone, Copy, Debug)]
pub struct EffectGroupScope {
    previous: TransformIndex,
    id: u32,
}

/// The index of the identity transform, for primitives painted before the scene assigns theirs.
pub(crate) const UNASSIGNED_TRANSFORM: u32 = 0;

/// An index into a scene's transform table. Index 0 is the identity.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TransformIndex(pub u32);

impl TransformIndex {
    /// The identity transform, which every scene's table starts with.
    pub const IDENTITY: TransformIndex = TransformIndex(0);

    /// Whether this is the identity.
    pub fn is_identity(self) -> bool {
        self.0 == 0
    }
}

/// A colour matrix applied to what a primitive paints, in the form of an SVG
/// `feColorMatrix`: each row gives one of red, green, blue and alpha as a
/// weighted sum of the four and an offset, on unpremultiplied colour.
#[derive(Copy, Clone, Debug, PartialEq)]
#[repr(C)]
pub struct ColorFilter {
    /// Rows for red, green, blue and alpha; columns r, g, b, a, offset.
    pub rows: [[f32; 5]; 4],
}

impl ColorFilter {
    /// The filter that leaves colour alone.
    pub const IDENTITY: ColorFilter = ColorFilter {
        rows: [
            [1., 0., 0., 0., 0.],
            [0., 1., 0., 0., 0.],
            [0., 0., 1., 0., 0.],
            [0., 0., 0., 1., 0.],
        ],
    };

    /// Whether this leaves colour alone.
    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// The filter that applies `first`, then `self`.
    pub fn after(&self, first: &ColorFilter) -> ColorFilter {
        let mut rows = [[0.; 5]; 4];
        for (row, out) in self.rows.iter().zip(rows.iter_mut()) {
            for column in 0..5 {
                let mut sum = 0.;
                for k in 0..4 {
                    sum += row[k] * first.rows[k][column];
                }
                if column == 4 {
                    sum += row[4];
                }
                out[column] = sum;
            }
        }
        ColorFilter { rows }
    }

    fn bits(&self) -> [u32; 20] {
        let mut bits = [0; 20];
        for (i, value) in self.rows.iter().flatten().enumerate() {
            bits[i] = value.to_bits();
        }
        bits
    }
}

impl Default for ColorFilter {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// The transforms and colour filters a scene's primitives are drawn under,
/// uploaded to the GPU once per frame. Entries are absolute: each is the
/// composition of every transform (and filter) from the window down to the
/// primitive, so a shader reads one.
#[derive(Debug, Clone)]
pub struct TransformTable {
    entries: Vec<TransformationMatrix>,
    filters: Vec<ColorFilter>,
    /// The effect group each entry's primitives belong to; 0 for none. Not
    /// uploaded: the renderer draws a group's primitives into the group's own
    /// texture.
    groups: Vec<u32>,
    lookup: std::collections::HashMap<[u32; 27], u32>,
    filtered: bool,
}

impl Default for TransformTable {
    fn default() -> Self {
        Self {
            entries: vec![TransformationMatrix::unit()],
            filters: vec![ColorFilter::IDENTITY],
            groups: vec![0],
            lookup: std::collections::HashMap::new(),
            filtered: false,
        }
    }
}

impl TransformTable {
    /// The entries, with the identity first.
    pub fn entries(&self) -> &[TransformationMatrix] {
        &self.entries
    }

    /// The colour filters, one per entry.
    pub fn filters(&self) -> &[ColorFilter] {
        &self.filters
    }

    /// Whether any entry has a colour filter.
    pub fn has_filters(&self) -> bool {
        self.filtered
    }

    /// The matrix at `index`; the identity for an index the table does not hold.
    pub fn get(&self, index: TransformIndex) -> TransformationMatrix {
        self.entries
            .get(index.0 as usize)
            .copied()
            .unwrap_or_else(TransformationMatrix::unit)
    }

    /// The colour filter at `index`; the identity for an index the table does
    /// not hold.
    pub fn filter(&self, index: TransformIndex) -> ColorFilter {
        self.filters
            .get(index.0 as usize)
            .copied()
            .unwrap_or(ColorFilter::IDENTITY)
    }

    /// Whether the entry at `index` moves nothing.
    pub(crate) fn is_unit(&self, index: TransformIndex) -> bool {
        self.entries[index.0 as usize] == TransformationMatrix::unit()
    }

    /// The effect group `index` belongs to; 0 for none.
    pub fn group(&self, index: TransformIndex) -> u32 {
        self.groups.get(index.0 as usize).copied().unwrap_or(0)
    }

    /// The index of `matrix`, adding it if the table does not hold it yet.
    pub fn intern(&mut self, matrix: TransformationMatrix) -> TransformIndex {
        self.intern_with(matrix, ColorFilter::IDENTITY)
    }

    /// The index of `matrix` with `filter`, adding it if the table does not
    /// hold it yet.
    pub fn intern_with(
        &mut self,
        matrix: TransformationMatrix,
        filter: ColorFilter,
    ) -> TransformIndex {
        self.intern_in_group(matrix, filter, 0)
    }

    /// Like [`Self::intern_with`], for primitives of effect group `group`.
    pub fn intern_in_group(
        &mut self,
        matrix: TransformationMatrix,
        filter: ColorFilter,
        group: u32,
    ) -> TransformIndex {
        if matrix == TransformationMatrix::unit() && filter.is_identity() && group == 0 {
            return TransformIndex::IDENTITY;
        }
        let mut key = [0u32; 27];
        key[..6].copy_from_slice(&matrix.bits());
        key[6..26].copy_from_slice(&filter.bits());
        key[26] = group;
        if let Some(index) = self.lookup.get(&key) {
            return TransformIndex(*index);
        }
        let index = self.entries.len() as u32;
        self.entries.push(matrix);
        self.filters.push(filter);
        self.groups.push(group);
        self.filtered |= !filter.is_identity();
        self.lookup.insert(key, index);
        TransformIndex(index)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.truncate(1);
        self.filters.truncate(1);
        self.groups.truncate(1);
        self.lookup.clear();
        self.filtered = false;
    }
}

/// A subtree painted into a texture of its own and composited with `opacity`.
#[derive(Clone, Debug)]
pub struct EffectGroup {
    /// What the subtree painted, in device pixels.
    pub bounds: Bounds<ScaledPixels>,
    /// How opaque the composited group is.
    pub opacity: f32,
    /// What is done to the texture before it is composited.
    pub effect: GroupEffect,
    /// How the composited picture is combined with what is beneath it.
    pub blend: BlendMode,
}

/// How a group's picture is combined with the backdrop beneath it, as in
/// CSS compositing's `mix-blend-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
    /// Keeps the backdrop scaled by the group's alpha, and nothing else: the
    /// group is a mask for what is beneath it, inside its isolated parent.
    DestinationIn,
}

/// What an effect group does to its picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum GroupEffect {
    /// Nothing: the picture is composited as it is.
    #[default]
    None,
    /// Nothing, but the content is painted as a group of its own, so that
    /// blend modes inside it see only what is inside it.
    Isolate,
    /// A gaussian blur of standard deviation `sigma`, in device pixels.
    Blur {
        /// The standard deviation.
        sigma: f32,
    },
    /// A blurred silhouette of the picture, in `color`, drawn `(dx, dy)` away
    /// beneath it.
    DropShadow {
        /// Device pixels to the right.
        dx: f32,
        /// Device pixels down.
        dy: f32,
        /// The standard deviation of the blur.
        sigma: f32,
        /// The shadow's straight RGBA colour.
        color: [f32; 4],
    },
}

impl GroupEffect {
    /// How far past the picture's bounds the effect reaches, in device pixels.
    fn margin(&self) -> f32 {
        match self {
            GroupEffect::None | GroupEffect::Isolate => 0.0,
            GroupEffect::Blur { sigma } | GroupEffect::DropShadow { sigma, .. } => {
                (sigma * 3.0).ceil()
            }
        }
    }

    /// The blur's standard deviation, if the picture is blurred.
    pub fn sigma(&self) -> Option<f32> {
        match self {
            GroupEffect::None | GroupEffect::Isolate => None,
            GroupEffect::Blur { sigma } | GroupEffect::DropShadow { sigma, .. } => {
                (*sigma > 0.0).then_some(*sigma)
            }
        }
    }
}

/// What the effect groups cost a renderer so far: passes drawn, textures
/// made rather than taken from the pool, and the texture memory held.
#[derive(Clone, Copy, Debug, Default)]
pub struct EffectStats {
    /// Passes drawn into group textures: painting, and each blur pass.
    pub passes_drawn: u64,
    /// Textures created because none of the size was pooled.
    pub textures_allocated: u64,
    /// Bytes of texture held now, in use or pooled.
    pub texture_bytes: u64,
    /// The most `texture_bytes` has been.
    pub peak_texture_bytes: u64,
}

impl EffectStats {
    /// Records a texture of `bytes` bytes made.
    pub fn texture_allocated(&mut self, bytes: u64) {
        self.textures_allocated += 1;
        self.texture_bytes += bytes;
        self.peak_texture_bytes = self.peak_texture_bytes.max(self.texture_bytes);
    }

    /// Records a texture of `bytes` bytes dropped.
    pub fn texture_released(&mut self, bytes: u64) {
        self.texture_bytes = self.texture_bytes.saturating_sub(bytes);
    }
}

/// A pass over an effect group's texture that blurs it along one axis: a
/// scene of one sprite that reads texture `from` of the group and is drawn
/// into texture `to`.
pub struct BlurPass {
    /// The slot of the group texture read.
    pub from: u8,
    /// The slot drawn into.
    pub to: u8,
    /// A finished scene of the one sprite.
    pub scene: Scene,
}

/// The slot of a group's texture holding what the group painted.
pub const GROUP_CONTENT: u8 = 0;
/// The slot holding the blurred picture of a group with a drop shadow.
pub const GROUP_BLURRED: u8 = 1;
/// The slot a blur's first pass draws into.
pub const GROUP_SCRATCH: u8 = 2;

/// The first texture index of effect groups; below the dynamic textures.
pub const EFFECT_GROUP_TEXTURE_BASE: u32 = 0xE000_0000;

/// The texture id of `slot` of effect group `group`'s textures.
pub fn effect_group_texture_id(group: u32, slot: u8) -> AtlasTextureId {
    AtlasTextureId {
        index: EFFECT_GROUP_TEXTURE_BASE + group * 4 + slot as u32,
        kind: AtlasTextureKind::Polychrome,
    }
}

/// The group and slot a sprite's texture stands for, if it is one.
pub fn decode_effect_group(texture: AtlasTextureId) -> Option<(u32, u8)> {
    (texture.kind == AtlasTextureKind::Polychrome
        && (EFFECT_GROUP_TEXTURE_BASE..crate::fast::dynamic_textures::DYNAMIC_INDEX_BASE)
            .contains(&texture.index))
    .then(|| {
        let offset = texture.index - EFFECT_GROUP_TEXTURE_BASE;
        (offset / 4, (offset % 4) as u8)
    })
}

/// The low byte of a sprite's `grayscale` word when its texture holds
/// premultiplied colour, which the shader divides by alpha before blending.
pub const PREMULTIPLIED_SPRITE: u32 = 2;
/// The low byte of a sprite that blurs its texture horizontally; the rest of
/// the word is the standard deviation in sixteenths of a pixel.
pub const BLUR_HORIZONTAL_SPRITE: u32 = 4;
/// Like [`BLUR_HORIZONTAL_SPRITE`], vertically.
pub const BLUR_VERTICAL_SPRITE: u32 = 5;
/// The low byte of a sprite that is combined with the backdrop under it by a
/// blend mode; the rest of the word is the mode's index. The texture holds
/// premultiplied colour.
pub const BLEND_SPRITE: u32 = 6;

#[expect(missing_docs)]
impl Scene {
    /// The transform primitives inserted now are drawn under.
    pub fn current_transform(&self) -> TransformIndex {
        self.current_transform
    }

    /// Draws what is inserted next under `matrix` applied in the current
    /// transform's space. Returns the previous index for [`Self::pop_transform`].
    pub fn push_transform(&mut self, matrix: TransformationMatrix) -> TransformIndex {
        let previous = self.current_transform;
        let composed = self.transforms.get(previous).compose(matrix);
        let filter = self.transforms.filter(previous);
        let group = self.transforms.group(previous);
        self.current_transform = self.transforms.intern_in_group(composed, filter, group);
        previous
    }

    /// Colours what is inserted next through `filter`, after any filter already
    /// in force. Returns the previous index for [`Self::pop_transform`].
    pub fn push_color_filter(&mut self, filter: ColorFilter) -> TransformIndex {
        let previous = self.current_transform;
        let combined = self.transforms.filter(previous).after(&filter);
        let matrix = self.transforms.get(previous);
        let group = self.transforms.group(previous);
        self.current_transform = self.transforms.intern_in_group(matrix, combined, group);
        previous
    }

    /// Restores the transform [`Self::push_transform`] returned.
    pub fn pop_transform(&mut self, previous: TransformIndex) {
        self.current_transform = previous;
    }

    /// Starts an effect group: what is inserted until [`Self::end_effect_group`]
    /// is painted into a texture of its own and composited with `opacity`, so
    /// overlapping content inside it is blended as one image.
    pub fn begin_effect_group(&mut self, opacity: f32) -> EffectGroupScope {
        self.begin_effect_group_with(opacity, GroupEffect::None)
    }

    /// Like [`Self::begin_effect_group`], doing `effect` to the picture before
    /// it is composited.
    pub fn begin_effect_group_with(
        &mut self,
        opacity: f32,
        effect: GroupEffect,
    ) -> EffectGroupScope {
        self.begin_effect_group_blended(opacity, effect, BlendMode::Normal)
    }

    /// Like [`Self::begin_effect_group_with`], combining the picture with the
    /// backdrop by `blend` when it is composited.
    pub fn begin_effect_group_blended(
        &mut self,
        opacity: f32,
        effect: GroupEffect,
        blend: BlendMode,
    ) -> EffectGroupScope {
        let previous = self.current_transform;
        self.groups.push(EffectGroup {
            bounds: Bounds::default(),
            opacity,
            effect,
            blend,
        });
        let id = self.groups.len() as u32;
        // The colour filter in force outside colours the composited picture,
        // not what is painted into it.
        self.current_transform = self.transforms.intern_in_group(
            self.transforms.get(previous),
            ColorFilter::IDENTITY,
            id,
        );
        EffectGroupScope { previous, id }
    }

    /// Counts `bounds`, in device pixels of the current space, as painted by the
    /// group being painted, so a [`BlendMode::DestinationIn`] group masks all
    /// of them and not only what it drew.
    pub fn cover_effect_group(&mut self, bounds: Bounds<ScaledPixels>) {
        let transform = self.current_transform;
        let group = self.transforms.group(transform);
        if group == 0 {
            return;
        }
        let bounds = if transform.is_identity() {
            bounds
        } else {
            self.transforms.get(transform).transform_bounds(&bounds)
        };
        let record = &mut self.groups[group as usize - 1];
        record.bounds = if record.bounds.is_empty() {
            bounds
        } else {
            record.bounds.union(&bounds)
        };
    }

    /// Ends the group `scope` started and inserts what composites it, above
    /// everything the group painted and what overlaps its bounds. The group's
    /// texture covers its bounds, grown by what the effect reaches, rounded
    /// out to whole device pixels and clipped to `window`, so it is never
    /// larger than the window nor sampled at another scale than the device's.
    pub fn end_effect_group(&mut self, scope: EffectGroupScope, window: Bounds<ScaledPixels>) {
        self.current_transform = scope.previous;
        let record = &self.groups[scope.id as usize - 1];
        let (opacity, effect, blend) = (record.opacity, record.effect, record.blend);
        if record.bounds.is_empty() {
            return;
        }
        // A pixel more than what was painted: a shape under a transform has
        // an antialiased fringe past its bounds.
        let margin = effect.margin().max(1.0);
        let drawn = record
            .bounds
            .dilate(ScaledPixels(margin))
            .intersect(&window);
        let bounds = Bounds::from_corners(
            point(
                ScaledPixels(drawn.origin.x.0.floor()),
                ScaledPixels(drawn.origin.y.0.floor()),
            ),
            point(
                ScaledPixels((drawn.origin.x.0 + drawn.size.width.0).ceil()),
                ScaledPixels((drawn.origin.y.0 + drawn.size.height.0).ceil()),
            ),
        );
        self.groups[scope.id as usize - 1].bounds = bounds;
        if bounds.is_empty() {
            return;
        }
        let group = self.transforms.group(scope.previous);
        let outer = self.transforms.filter(scope.previous);
        let sprite = |slot: u8, bounds: Bounds<ScaledPixels>, opacity: f32| PolychromeSprite {
            order: 0,
            transform_index: 0,
            grayscale: PaddedBool32(PREMULTIPLIED_SPRITE),
            opacity,
            bounds,
            content_mask: ClipMask::new(bounds),
            corner_radii: Corners::default(),
            tile: AtlasTile {
                texture_id: effect_group_texture_id(scope.id, slot),
                tile_id: TileId(scope.id),
                padding: 0,
                bounds: Bounds {
                    origin: Point::default(),
                    size: crate::size(
                        crate::DevicePixels(bounds.size.width.0 as i32),
                        crate::DevicePixels(bounds.size.height.0 as i32),
                    ),
                },
            },
        };
        if let GroupEffect::DropShadow { dx, dy, color, .. } = effect {
            // The shadow is the blurred picture, in one colour: a matrix that
            // sends every colour to `color` and keeps the alpha.
            let tint = ColorFilter {
                rows: [
                    [0., 0., 0., 0., color[0]],
                    [0., 0., 0., 0., color[1]],
                    [0., 0., 0., 0., color[2]],
                    [0., 0., 0., color[3], 0.],
                ],
            };
            let transform = self.transforms.intern_in_group(
                TransformationMatrix::unit(),
                outer.after(&tint),
                group,
            );
            let moved = Bounds {
                origin: point(
                    ScaledPixels(bounds.origin.x.0 + dx),
                    ScaledPixels(bounds.origin.y.0 + dy),
                ),
                size: bounds.size,
            };
            let mut shadow = sprite(GROUP_BLURRED, moved, opacity);
            shadow.tile.bounds.origin = Point::default();
            self.insert_under(shadow.into(), transform, false);
        }
        let transform = self
            .transforms
            .intern_in_group(TransformationMatrix::unit(), outer, group);
        let mut content = sprite(GROUP_CONTENT, bounds, opacity);
        if blend != BlendMode::Normal {
            content.grayscale = PaddedBool32(BLEND_SPRITE | (blend as u32) << 8);
        }
        self.insert_under(content.into(), transform, false);
    }

    /// The passes that draw the frame's effect groups, in the order they
    /// must run: innermost group first, and for each group the pass that
    /// paints it and then the passes that blur it. Each is the group, the slot
    /// of its texture the pass draws into, and the scene it draws.
    pub fn effect_passes(&self) -> impl Iterator<Item = (u32, u8, &Scene)> + '_ {
        self.group_scenes
            .iter()
            .enumerate()
            .rev()
            .flat_map(|(index, painted)| {
                let id = index as u32 + 1;
                std::iter::once((id, GROUP_CONTENT, painted)).chain(
                    self.group_blurs
                        .get(index)
                        .into_iter()
                        .flatten()
                        .map(move |pass| (id, pass.to, &pass.scene)),
                )
            })
    }

    /// Inserts `primitive` under the transform at `transform`. A path is
    /// transformed on the CPU when `transform_paths` is set; one replayed from
    /// an earlier scene already is.
    pub(crate) fn insert_under(
        &mut self,
        mut primitive: Primitive,
        transform: TransformIndex,
        transform_paths: bool,
    ) {
        let local_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        if local_bounds.is_empty() {
            return;
        }
        // Order and damage are decided by where the primitive lands on screen.
        let clipped_bounds = if transform.is_identity() {
            local_bounds
        } else {
            self.transforms
                .get(transform)
                .transform_bounds(&local_bounds)
        };
        primitive.set_transform_index(transform);
        let group = self.transforms.group(transform);
        if group != 0 {
            let record = &mut self.groups[group as usize - 1];
            record.bounds = if record.bounds.is_empty() {
                clipped_bounds
            } else {
                record.bounds.union(&clipped_bounds)
            };
        }
        if transform_paths && !transform.is_identity() {
            if let Primitive::Path(path) = &mut primitive {
                path.apply_transform(&self.transforms.get(transform));
            }
        }

        let order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(*shadow);
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                self.quads.push(*quad);
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                path.group = group;
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::SubpixelSprite(sprite) => {
                sprite.order = order;
                self.subpixel_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
            }
            Primitive::ExternalTexture(texture) => {
                texture.order = order;
                self.external_textures.push(texture.clone());
            }
        }
        self.paint_operations
            .push(PaintOperation::Primitive(primitive));
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        crate::fast::layers::paint::replay_layers(self, range.clone(), prev_scene);
        let mut carried = (TransformIndex::IDENTITY, TransformIndex::IDENTITY);
        // The previous frame's effect groups, by their id in this one.
        let mut regrouped: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        // The groups whose pictures are composited inside the range. Any other
        // group a replayed primitive was in encloses the range, and is
        // whichever group encloses it now.
        let enclosed: std::collections::HashSet<u32> = prev_scene.paint_operations[range.clone()]
            .iter()
            .filter_map(|operation| match operation {
                PaintOperation::Primitive(Primitive::PolychromeSprite(sprite)) => {
                    decode_effect_group(sprite.tile.texture_id).map(|(group, _)| group)
                }
                _ => None,
            })
            .collect();
        let enclosing = self.transforms.group(self.current_transform);
        // Numbered in the order they were begun, so that a group encloses
        // only groups with higher numbers: they are drawn highest first.
        let mut begun: Vec<u32> = enclosed.iter().copied().collect();
        begun.sort_unstable();
        for old_id in begun {
            let old = &prev_scene.groups[old_id as usize - 1];
            self.groups.push(EffectGroup {
                bounds: old.bounds,
                opacity: old.opacity,
                effect: old.effect,
                blend: old.blend,
            });
            regrouped.insert(old_id, self.groups.len() as u32);
        }
        for (fast_position, operation) in prev_scene.paint_operations[range.clone()]
            .iter()
            .enumerate()
        {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    // The previous scene's table holds absolute transforms and
                    // filters, so they are carried over, not composed with the
                    // current ones.
                    let mut primitive = primitive.clone();
                    let index = primitive.transform_index();
                    let old_group = match &primitive {
                        Primitive::Path(path) => path.group,
                        _ => prev_scene.transforms.group(index),
                    };
                    let mut regroup = |scene: &mut Scene, old: u32| {
                        *regrouped.entry(old).or_insert_with(|| {
                            let old = &prev_scene.groups[old as usize - 1];
                            // The group's final bounds, which the replayed
                            // primitives lie within: the sprite that
                            // composites it was made with them.
                            scene.groups.push(EffectGroup {
                                bounds: old.bounds,
                                opacity: old.opacity,
                                effect: old.effect,
                                blend: old.blend,
                            });
                            scene.groups.len() as u32
                        })
                    };
                    let group = if enclosed.contains(&old_group) {
                        regroup(self, old_group)
                    } else {
                        enclosing
                    };
                    // The sprite that composites a group points at the group's
                    // texture, which is numbered anew.
                    if let Primitive::PolychromeSprite(sprite) = &mut primitive {
                        if let Some((own, slot)) = decode_effect_group(sprite.tile.texture_id) {
                            let renumbered = regroup(self, own);
                            sprite.tile.texture_id = effect_group_texture_id(renumbered, slot);
                            sprite.tile.tile_id = TileId(renumbered);
                        }
                    }
                    if group == 0 && index != carried.0 || group != 0 {
                        carried = (
                            index,
                            self.transforms.intern_in_group(
                                prev_scene.transforms.get(index),
                                prev_scene.transforms.filter(index),
                                group,
                            ),
                        );
                    }
                    self.insert_under(primitive, carried.1, false);
                }
                PaintOperation::StartLayer(bounds) => crate::fast::transform::push_rebuilt_layer(
                    self,
                    *bounds,
                    &prev_scene.paint_operations[range.start + fast_position + 1..range.end],
                    &prev_scene.transforms,
                ),
                PaintOperation::EndLayer => self.pop_layer(),
                PaintOperation::FastRoundedClip(fast_clip) => {
                    crate::fast::rounded_clip::record(self, *fast_clip)
                }
            }
        }
    }
}
