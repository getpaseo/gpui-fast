//! Content a layer's tiles cannot hold, drawn over them in the frame.
//!
//! Paths are never rasterized into tiles: the path shaders antialias with
//! `dpdx`/`dpdy` (`dfdx`/`dfdy`, `ddx`/`ddy`), differences within the 2×2
//! pixel quads the rasterizer shades together, and a tile composited at an
//! odd translation pairs other pixels than the window does, so an edge
//! pixel can come out one level apart (spec §5.6).
//!
//! External textures are never rasterized into tiles either: their pixels
//! come from outside the scene (an imported dma-buf, a video frame) and
//! change without the scene changing, so a tile would keep a stale copy.
//!
//! Tiles are hashed, placed and rasterized in untransformed space and without
//! effect groups, so what is drawn under a transform, a colour filter or a
//! screen clip, what an effect group draws, and the sprite that composites
//! the group, are not held in them either.
//!
//! Instead a layer's content is split in two. The *overlay* is all of that,
//! and every primitive drawn after something in the overlay that it overlaps;
//! the tiles are rasterized from the rest. Each composited frame draws the
//! overlay over the tiles at the layer's translation as painting it there
//! would: in paint order, with its transforms, clips and layers, and its
//! effect groups begun and composited anew.
//!
//! The pixels come out as without a layer: on any pixel, the primitives
//! drawing over it are drawn in the same order. One left in the tiles was
//! drawn before every overlay primitive over the same pixel, or it would
//! overlap one drawn before it and be in the overlay. Tiles hold exactly the
//! pixels the window holds after the primitives they were rasterized from,
//! and the overlay is drawn over them by the frame's own pipelines.
//!
//! An overlay as large as the content leaves a composited frame no worse off
//! than drawing without a layer, which renders, lays out and paints it all
//! besides, so no size of overlay gives the layer up.

use std::rc::Rc;

use collections::FxHashMap;

use crate::{
    BlendMode, Bounds, ClipMask, EffectGroup, EffectGroupScope, GROUP_CONTENT, Point, ScaledPixels,
    Scene, TransformTable, TransformationMatrix, Window,
    fast::layers::{
        background::draw_order,
        paint::{Viewports, clip_content_masks, clip_primitive, viewports},
        scene::visible_bounds,
    },
    fast::rounded_clip::ClipOperation,
    fast::transform::{TransformEntry, map_content_mask, move_with_transform, push_moved_layer},
    point,
    scene::{PaintOperation, Primitive, decode_effect_group},
};

/// Whether effect groups are drawn where `window` is painting. A list's layer
/// draws its rows again without them.
pub(crate) fn paints_groups(window: &Window) -> bool {
    window
        .fast_layers
        .painting
        .as_ref()
        .is_none_or(|painting| painting.input.list_region.is_none())
}

/// What an effect group's picture is clipped to: `window`, its bounds, or
/// inside a scroll layer's content all the layer paints, as the content moves
/// under the viewport.
pub(crate) fn group_clip(window: &Window, bounds: Bounds<ScaledPixels>) -> Bounds<ScaledPixels> {
    window
        .fast_layers
        .painting
        .as_ref()
        .map_or(bounds, |painting| {
            painting.painted_region.scale(window.scale_factor())
        })
}

/// A layer's overlay, in content space: its paint operations, and the
/// transforms and effect groups they refer to.
#[derive(Default)]
pub(crate) struct Overlay {
    operations: Vec<PaintOperation>,
    transforms: TransformTable,
    groups: Vec<EffectGroup>,
}

impl Overlay {
    /// The primitives drawn over the tiles, in paint order.
    pub(crate) fn primitives(&self) -> impl Iterator<Item = &Primitive> {
        primitives(&self.operations)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    /// Draws the overlay into the frame with its content moved by
    /// `translation` into window space, clipped to the viewport, the current
    /// content mask, and through the colour filter in force there, as the tiles
    /// are. To be drawn after the tiles.
    pub(crate) fn draw(&self, window: &mut Window, translation: Point<ScaledPixels>) {
        if self.is_empty() {
            return;
        }
        let viewports = viewports(window);
        let scene = &window.next_frame.scene;
        // It colours what lands in the frame: what an effect group holds is
        // coloured with the group's picture.
        let filter = scene.transforms.filter(scene.current_transform);
        let scale = window.scale_factor();
        let window_bounds = Bounds {
            origin: Point::default(),
            size: window.viewport_size.scale(scale),
        };
        let groups = self.begin_groups(&mut window.next_frame.scene, translation);
        for (position, operation) in self.operations.iter().enumerate() {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    if let Some((group, slot)) = composited_group(primitive) {
                        // The group is composited as it was when painted,
                        // over what it holds now.
                        if slot == GROUP_CONTENT
                            && let Some(&id) = groups.get(&group)
                        {
                            let scene = &mut window.next_frame.scene;
                            let mut outer = self.transforms.entry(primitive.transform_index());
                            outer.group = groups.get(&outer.group).copied().unwrap_or(0);
                            if outer.group == 0 {
                                outer.filter = filter.after(&outer.filter);
                            }
                            let previous = scene.transforms.intern_entry(outer);
                            let current = scene.current_transform;
                            scene
                                .end_effect_group(EffectGroupScope { previous, id }, window_bounds);
                            scene.current_transform = current;
                        }
                        continue;
                    }
                    let (mut primitive, mut entry) =
                        move_with_transform(&self.transforms, primitive, translation);
                    if entry.group != 0 {
                        // A group nothing composites shows nothing.
                        let Some(&id) = groups.get(&entry.group) else {
                            continue;
                        };
                        entry.group = id;
                    } else {
                        entry.filter = filter.after(&entry.filter);
                    }
                    if !clip_to_viewport(window, &viewports, &mut primitive, &mut entry) {
                        continue;
                    }
                    let scene = &mut window.next_frame.scene;
                    let index = scene.transforms.intern_entry(entry);
                    scene.insert_under(primitive, index, false);
                }
                PaintOperation::StartLayer(bounds) => push_moved_layer(
                    &mut window.next_frame.scene,
                    *bounds,
                    &self.operations[position + 1..],
                    &self.transforms,
                    translation,
                    Some(viewports.snapped),
                ),
                PaintOperation::EndLayer => window.next_frame.scene.pop_layer(),
                PaintOperation::FastRoundedClip(clip) => crate::fast::rounded_clip::record(
                    &mut window.next_frame.scene,
                    clip.translated(translation),
                ),
            }
        }
    }

    /// Adds to `scene` the groups the overlay composites, in the order they
    /// were begun, so that a group still encloses only groups numbered after
    /// it. Returns the id of each in `scene` by its id here.
    fn begin_groups(
        &self,
        scene: &mut Scene,
        translation: Point<ScaledPixels>,
    ) -> FxHashMap<u32, u32> {
        let mut composited: Vec<u32> = self
            .primitives()
            .filter_map(composited_group)
            .filter(|(_, slot)| *slot == GROUP_CONTENT)
            .map(|(group, _)| group)
            .collect();
        composited.sort_unstable();
        composited
            .into_iter()
            .map(|old| {
                let mut group = self.groups[old as usize - 1].clone();
                // A mask covers more than it draws, so it keeps its bounds,
                // less the margin compositing adds again. Any other group
                // grows to what is drawn into it.
                group.bounds = if group.blend == BlendMode::DestinationIn {
                    let margin = ScaledPixels(group.effect.margin().max(1.0));
                    let mut bounds = group.bounds.dilate(ScaledPixels(-margin.0));
                    bounds.origin += translation;
                    bounds
                } else {
                    Bounds::default()
                };
                scene.groups.push(group);
                (old, scene.groups.len() as u32)
            })
            .collect()
    }
}

/// Clips `primitive`, drawn under `entry`, to the viewport as painting it in
/// the viewport would: in its own space where the transform keeps rectangles,
/// and on screen where its screen clip does. `false` if it cannot show.
fn clip_to_viewport(
    window: &Window,
    viewports: &Viewports,
    primitive: &mut Primitive,
    entry: &mut TransformEntry,
) -> bool {
    let [[_, b], [c, _]] = entry.matrix.rotation_scale;
    let turned = b != 0.0 || c != 0.0;
    if entry.matrix == TransformationMatrix::unit() {
        clip_primitive(primitive, *viewports);
    } else if !turned {
        let scale = window.scale_factor();
        let mut logical = entry.matrix;
        logical.translation = logical.translation.map(|value| value / scale);
        let Some(inverse) = logical.inverse() else {
            return false;
        };
        let mask = map_content_mask(&window.clip_mask(), &inverse);
        let mask: ClipMask<ScaledPixels> = mask
            .scale(scale)
            .with_bounds(window.cover_bounds(mask.bounds));
        clip_content_masks(primitive, &mask);
    }
    if turned || entry.screen_clip.is_some() {
        let mut clip = viewports.mask.with_bounds(viewports.snapped);
        if let Some(own) = &entry.screen_clip {
            clip.clip_to(own);
        }
        entry.screen_clip = Some(clip);
    }
    true
}

fn primitives(operations: &[PaintOperation]) -> impl Iterator<Item = &Primitive> {
    operations.iter().filter_map(|operation| match operation {
        PaintOperation::Primitive(primitive) => Some(primitive),
        _ => None,
    })
}

/// The group and texture slot `primitive` composites, if it is the sprite of
/// an effect group.
fn composited_group(primitive: &Primitive) -> Option<(u32, u8)> {
    match primitive {
        Primitive::PolychromeSprite(sprite) => decode_effect_group(sprite.tile.texture_id),
        _ => None,
    }
}

/// Where `primitive`, drawn under its entry of `transforms`, can change
/// pixels: its visible bounds where they land, and for a path or a
/// transformed shape the pixels around them its antialiased edge reaches.
fn reach(transforms: &TransformTable, primitive: &Primitive) -> Bounds<ScaledPixels> {
    let visible = visible_bounds(primitive);
    let index = primitive.transform_index();
    let landing = if index.is_identity() {
        if !matches!(primitive, Primitive::Path(_)) {
            return visible;
        }
        visible
    } else {
        let landing = transforms.get(index).transform_bounds(&visible);
        match transforms.screen_clip(index) {
            Some(clip) => landing.intersect(&clip.bounds),
            None => landing,
        }
    };
    let edge = ScaledPixels(1.);
    Bounds::from_corners(
        landing.origin - point(edge, edge),
        landing.bottom_right() + point(edge, edge),
    )
}

/// The rank of a primitive's kind among the batches of one draw order, as
/// `BatchIterator` draws them.
fn rank(primitive: &Primitive) -> u8 {
    match primitive {
        Primitive::Shadow(_) => 0,
        Primitive::Quad(_) => 1,
        Primitive::Path(_) => 2,
        Primitive::Underline(_) => 3,
        Primitive::MonochromeSprite(_) => 4,
        Primitive::SubpixelSprite(_) => 5,
        Primitive::PolychromeSprite(_) => 6,
        Primitive::Surface(_) => 7,
        Primitive::ExternalTexture(_) => 8,
    }
}

/// Whether tiles cannot hold `primitive`.
fn lifted(primitive: &Primitive) -> bool {
    matches!(
        primitive,
        Primitive::Path(_) | Primitive::ExternalTexture(_)
    ) || !primitive.transform_index().is_identity()
        || composited_group(primitive).is_some()
}

/// The split of a list row, which is never drawn from tiles: its paths and
/// external textures and what overlaps them, apart from the rest. `None` when
/// it paints none, or clips to rounded corners and is kept whole.
pub(crate) fn split(
    operations: &[PaintOperation],
) -> Option<(Vec<PaintOperation>, Vec<Primitive>)> {
    if operations
        .iter()
        .any(|operation| matches!(operation, PaintOperation::FastRoundedClip(_)))
    {
        return None;
    }
    let untransformed = TransformTable::default();
    let (rest, overlay) = partition(
        operations,
        |primitive| reach(&untransformed, primitive),
        |primitive| {
            matches!(
                primitive,
                Primitive::Path(_) | Primitive::ExternalTexture(_)
            )
        },
    )?;
    Some((rest, primitives(&overlay).cloned().collect()))
}

/// `operations`, as a scene recorded them (each primitive holding the draw
/// order the scene gave it), split into those left behind and those of the
/// overlay, both in paint order: every primitive `lifted` names, and what is
/// drawn after one of the overlay that it overlaps. `reach` is where a
/// primitive can change pixels. `None` when `lifted` names none.
fn partition(
    operations: &[PaintOperation],
    reach: impl Fn(&Primitive) -> Bounds<ScaledPixels>,
    lifted: impl Fn(&Primitive) -> bool,
) -> Option<(Vec<PaintOperation>, Vec<PaintOperation>)> {
    if !primitives(operations).any(&lifted) {
        return None;
    }
    // Every primitive in the order the renderer draws them: by draw order,
    // then by kind, then as inserted. Primitives inside a rounded clip are
    // drawn atomically through its compositing PolychromeSprite (rank 6) in
    // paint order.
    let mut clip_depth = 0usize;
    let mut sequence: Vec<((u32, u8, usize), &Primitive)> = Vec::new();
    for (ix, operation) in operations.iter().enumerate() {
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(_)) => clip_depth += 1,
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                clip_depth = clip_depth.saturating_sub(1);
            }
            PaintOperation::Primitive(primitive) => {
                let effective_rank = if clip_depth > 0 { 6 } else { rank(primitive) };
                sequence.push(((draw_order(primitive), effective_rank, ix), primitive));
            }
            _ => {}
        }
    }
    sequence.sort_unstable_by_key(|(key, _)| *key);
    let mut in_overlay = vec![false; operations.len()];
    let mut reaches: Vec<Bounds<ScaledPixels>> = Vec::new();
    let mut union: Option<Bounds<ScaledPixels>> = None;
    for ((_, _, ix), primitive) in sequence {
        let reach = reach(primitive);
        if lifted(primitive)
            || union.is_some_and(|union| union.intersects(&reach))
                && reaches.iter().any(|earlier| earlier.intersects(&reach))
        {
            in_overlay[ix] = true;
            union = Some(union.map_or(reach, |union| union.union(&reach)));
            reaches.push(reach);
        }
    }
    let mut tiles = Vec::new();
    let mut overlay = Vec::new();
    for (operation, in_overlay) in operations.iter().zip(in_overlay) {
        match operation {
            PaintOperation::Primitive(primitive) => {
                let into = if in_overlay { &mut overlay } else { &mut tiles };
                into.push(PaintOperation::Primitive(primitive.clone()));
            }
            PaintOperation::StartLayer(bounds) => {
                tiles.push(PaintOperation::StartLayer(*bounds));
                overlay.push(PaintOperation::StartLayer(*bounds));
            }
            PaintOperation::EndLayer => {
                tiles.push(PaintOperation::EndLayer);
                // A layer or clip holding nothing of the overlay is left out.
                match overlay.last() {
                    Some(PaintOperation::StartLayer(_)) => {
                        overlay.pop();
                    }
                    _ => overlay.push(PaintOperation::EndLayer),
                }
            }
            PaintOperation::FastRoundedClip(clip) => {
                tiles.push(PaintOperation::FastRoundedClip(*clip));
                match (clip, overlay.last()) {
                    (
                        ClipOperation::End,
                        Some(PaintOperation::FastRoundedClip(ClipOperation::Begin(_))),
                    ) => {
                        overlay.pop();
                    }
                    _ => overlay.push(PaintOperation::FastRoundedClip(*clip)),
                }
            }
        }
    }
    Some((tiles, overlay))
}

/// `content`, a layer's finished content scene, split into the finished
/// scene its tiles are rasterized from and its overlay.
pub(crate) fn lift(content: Scene) -> (Scene, Rc<Overlay>) {
    let Some((tiles, overlay)) = partition(
        &content.paint_operations,
        |primitive| reach(&content.transforms, primitive),
        lifted,
    ) else {
        return (content, Rc::default());
    };
    let mut rest = Scene::default();
    for operation in tiles {
        match operation {
            PaintOperation::Primitive(primitive) => rest.insert_primitive(primitive),
            PaintOperation::StartLayer(bounds) => rest.push_layer(bounds),
            PaintOperation::EndLayer => rest.pop_layer(),
            PaintOperation::FastRoundedClip(clip) => {
                crate::fast::rounded_clip::record(&mut rest, clip)
            }
        }
    }
    rest.finish();
    let overlay = Overlay {
        operations: overlay,
        transforms: content.transforms,
        groups: content.groups,
    };
    (rest, Rc::new(overlay))
}

#[cfg(test)]
mod tests {
    use super::{lifted, partition, primitives, reach};
    use crate::{
        Background, Bounds, ClipMask, Corners, Path, Quad, ScaledPixels, Scene,
        TransformationMatrix,
        fast::rounded_clip::{ClipOperation, Shape, record},
        point, px, size,
    };

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        }
    }

    fn clip_shape(bounds: Bounds<ScaledPixels>, radius: f32) -> Shape {
        let r = size(ScaledPixels(radius), ScaledPixels(radius));
        Shape {
            bounds,
            radii: Corners {
                top_left: r,
                top_right: r,
                bottom_right: r,
                bottom_left: r,
            },
        }
    }

    fn quad(bounds: Bounds<ScaledPixels>) -> Quad {
        Quad {
            bounds,
            content_mask: ClipMask::new(rect(0., 0., 1000., 1000.)),
            ..Default::default()
        }
    }

    fn triangle_path(x: f32, y: f32, w: f32, h: f32) -> Path<ScaledPixels> {
        let mut path = Path::new(point(px(x), px(y)));
        path.line_to(point(px(x + w), px(y)));
        path.line_to(point(px(x), px(y + h)));
        let mut scaled = path.scale(1.);
        scaled.content_mask = ClipMask::new(rect(0., 0., 1000., 1000.));
        scaled.color = Background::from(crate::red());
        scaled
    }

    #[test]
    fn partition_preserves_paint_order_for_lifted_and_non_lifted_primitives_in_rounded_clip() {
        let mut scene = Scene::default();
        let clip_bounds = rect(10., 10., 200., 100.);
        let bg_before = rect(10., 10., 200., 100.);
        let overlap_area = rect(20., 20., 40., 40.);
        let disjoint_area = rect(120., 20., 40., 40.);
        let transformed_area = rect(20., 70., 30., 20.);

        // Background quad outside clip.
        scene.insert_primitive(quad(bg_before));

        // Rounded clip containing:
        // 1. Non-lifted quad BEFORE path (stays in tiles)
        // 2. Shared push_layer containing Path (lifted) followed by overlapping Quad (MUST lift!)
        // 3. Disjoint non-lifted quad after Path (stays in tiles)
        // 4. Transformed quad (lifted) followed by overlapping non-lifted quad (MUST lift!)
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(clip_bounds, 12.)),
        );
        scene.insert_primitive(quad(overlap_area));
        scene.push_layer(overlap_area);
        scene.insert_primitive(triangle_path(20., 20., 40., 40.));
        scene.insert_primitive(quad(overlap_area));
        scene.pop_layer();
        scene.insert_primitive(quad(disjoint_area));

        let prev_tx = scene.push_transform(TransformationMatrix {
            rotation_scale: [[1., 0.], [0., 1.]],
            translation: [5., 0.],
        });
        scene.insert_primitive(quad(transformed_area));
        scene.pop_transform(prev_tx);
        scene.insert_primitive(quad(rect(25., 70., 30., 20.)));
        record(&mut scene, ClipOperation::End);
        scene.finish();

        let (tiles, overlay) = partition(
            &scene.paint_operations,
            |primitive| reach(&scene.transforms, primitive),
            lifted,
        )
        .expect("lifted primitives produce an overlay");

        let tile_primitives: Vec<_> = primitives(&tiles).collect();
        let overlay_primitives: Vec<_> = primitives(&overlay).collect();

        // Tiles keep: outer bg_before, inner pre-path quad, inner disjoint quad (3 total).
        assert_eq!(tile_primitives.len(), 3);
        // Overlay lifts: Path, overlapping post-path quad, transformed quad, and quad overlapping transformed quad (4 total).
        assert_eq!(overlay_primitives.len(), 4);
        assert!(matches!(overlay_primitives[0], crate::Primitive::Path(_)));
        assert!(matches!(
            overlay_primitives[1],
            crate::Primitive::Quad(q) if q.bounds == overlap_area
        ));
        assert!(matches!(
            overlay_primitives[2],
            crate::Primitive::Quad(q) if q.bounds == transformed_area
        ));
        assert!(matches!(
            overlay_primitives[3],
            crate::Primitive::Quad(q) if q.bounds == rect(25., 70., 30., 20.)
        ));
    }
}
