//! Transport rounded clip groups through the existing renderer layer graph.
//! No public primitive or ClipMask layout changes. Texture ids in
//! 0xF1000000.. identify clip groups, not atlas sprites or scroll tiles. Such a
//! group's LayerFrame has tile_size=0 and contains its drawable scene plus
//! a geometry LayerFrame (key u32::MAX). Horizontal radii are on the group
//! sprite and vertical radii occupy that frame's background RGBA, in
//! TL/TR/BR/BL order. This frame is metadata and is never composited.
//! Renderers evaluate the independent padding edges in colour fragments;
//! rounded groups do not allocate intermediate render targets.

use crate::fast::transform::{ScreenMove, TransformEntry, push_rebuilt_layer};
use std::{mem, ops::Range};

use crate::fast::rounded_clip::{ClipOperation, Shape};
use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, ClipMask, ColorFilter, LayerContent, LayerFrame,
    LayerKey, PathId, PolychromeSprite, Rgba, ScaledPixels, Scene, TileId, TransformIndex,
    TransformTable, TransformationMatrix,
    scene::{PaintOperation, Primitive},
};

const CLIP_TEXTURE_BASE: u32 = 0xF100_0000;
const GEOMETRY_KEY: LayerKey = LayerKey(u32::MAX);

struct OpenScope {
    group: u32,
    scene: Scene,
    uses_transform: bool,
    referenced_layers: Vec<LayerKey>,
    op_positions: Vec<usize>,
}

/// Compile a single outermost rounded clip scope (`range` in
/// `scene.paint_operations`) directly into `scene` as its closing `End`
/// arrives, without replaying primitives outside rounded clip scopes or
/// rebuilding the root `BoundsTree`.
///
/// What an effect group draws is drawn into the group's texture, so a scope
/// opened inside a group is a scene of that group, and the sprite that
/// composites the scope is a primitive of the group. A scope's scene holds
/// the group's primitives plainly: the group's texture is drawn from it.
pub(crate) fn compile_range(scene: &mut Scene, range: Range<usize>) {
    let mut operations = mem::take(&mut scene.paint_operations);
    let range_start = range.start;
    let scope_groups = scope_groups(&operations[range.clone()], &scene.transforms);

    let mut open: Vec<OpenScope> = Vec::new();
    let mut shapes: Vec<Shape> = Vec::new();
    let mut begun: Vec<(bool, u32)> = Vec::new();
    let mut next_scope = 0;
    let mut stamped_orders: Vec<(usize, u32)> = Vec::new();

    for (position, operation) in operations[range.clone()].iter().enumerate() {
        let abs_pos = range_start + position;
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(shape)) => {
                let already_active = shapes.contains(shape);
                let group = scope_groups[next_scope];
                next_scope += 1;
                begun.push((already_active, group));
                shapes.push(*shape);
                if !already_active {
                    open.push(OpenScope {
                        group,
                        scene: Scene::default(),
                        uses_transform: false,
                        referenced_layers: Vec::new(),
                        op_positions: Vec::new(),
                    });
                }
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                let shape = shapes.pop().expect("balanced rounded clips");
                let (redundant, group) = begun.pop().expect("rounded clip ownership");
                if redundant {
                    continue;
                }
                let OpenScope {
                    scene: mut child,
                    uses_transform,
                    referenced_layers,
                    op_positions,
                    ..
                } = open.pop().expect("rounded clip scene");
                if child.is_empty() {
                    continue;
                }
                for key in referenced_layers {
                    if let Some(frame) = scene
                        .layers
                        .frames
                        .iter()
                        .find(|frame| frame.key == key && frame.tile_size != 0)
                    {
                        child.layers.frames.push(frame.clone());
                    }
                }
                child.layers.frames.push(geometry(shape));
                if uses_transform {
                    child.transforms = clone_transforms_for_render(&scene.transforms);
                }
                crate::fast::scene::sort_in_drawing_order(&mut child);

                let parent_scope = open.iter_mut().rev().find(|scope| scope.group == group);
                let (in_frame, parent_frames) = match parent_scope {
                    Some(scope) => (false, &mut scope.scene.layers.frames),
                    None => (true, &mut scene.layers.frames),
                };
                let key = LayerKey(0x0100_0000 + parent_frames.len() as u32);
                parent_frames.push(LayerFrame {
                    key,
                    generation: 0,
                    background: Rgba::default(),
                    tile_size: 0,
                    content: LayerContent::from(child),
                    dirty_tiles: Vec::new(),
                });
                let sprite = PolychromeSprite {
                    order: 0,
                    transform_index: 0,
                    grayscale: false.into(),
                    opacity: 1.,
                    bounds: shape.bounds,
                    content_mask: ClipMask::new(shape.bounds),
                    corner_radii: shape.radii.map(|radius| radius.width),
                    tile: AtlasTile {
                        texture_id: AtlasTextureId {
                            index: CLIP_TEXTURE_BASE + key.0 - 0x0100_0000,
                            kind: AtlasTextureKind::Polychrome,
                        },
                        tile_id: TileId(0),
                        padding: 0,
                        bounds: Default::default(),
                    },
                };
                if in_frame {
                    let transform = scene.transforms.intern_in_group(
                        TransformationMatrix::unit(),
                        ColorFilter::IDENTITY,
                        group,
                    );
                    if let Some(order) = insert_compiled(scene, sprite.into(), transform) {
                        stamped_orders.extend(op_positions.into_iter().map(|pos| (pos, order)));
                    }
                } else {
                    let parent = open
                        .iter_mut()
                        .rev()
                        .find(|scope| scope.group == group)
                        .expect("enclosing rounded clip scope");
                    parent.op_positions.extend(op_positions);
                    parent
                        .scene
                        .insert_under(sprite.into(), TransformIndex::IDENTITY, false);
                }
            }
            PaintOperation::Primitive(primitive) => {
                let group = primitive_group(primitive, &scene.transforms);
                let index = primitive.transform_index();
                if let Some(target) = open.iter_mut().rev().find(|scope| scope.group == group) {
                    let index = match (group, primitive) {
                        (group, Primitive::Path(_)) if group != 0 => TransformIndex::IDENTITY,
                        (group, _) if group != 0 => {
                            let entry = scene.transforms.entry(index);
                            scene
                                .transforms
                                .intern_entry(TransformEntry { group: 0, ..entry })
                        }
                        _ => index,
                    };
                    if !index.is_identity() {
                        target.uses_transform = true;
                    }
                    if let Primitive::PolychromeSprite(sprite) = primitive
                        && let Some((key, _)) =
                            crate::decode_layer_tile(sprite.tile.texture_id, sprite.tile.tile_id)
                        && !target.referenced_layers.contains(&key)
                    {
                        target.referenced_layers.push(key);
                    }
                    target.op_positions.push(abs_pos);
                    mem::swap(&mut target.scene.transforms, &mut scene.transforms);
                    target.scene.insert_under(primitive.clone(), index, false);
                    mem::swap(&mut target.scene.transforms, &mut scene.transforms);
                } else {
                    let index = match (group, primitive) {
                        (group, Primitive::Path(_)) if group != 0 => {
                            scene.transforms.intern_in_group(
                                TransformationMatrix::unit(),
                                ColorFilter::IDENTITY,
                                group,
                            )
                        }
                        _ => index,
                    };
                    if let Some(order) = insert_compiled(scene, primitive.clone(), index) {
                        stamped_orders.push((abs_pos, order));
                    }
                }
            }
            // Its primitives keep their transforms, and the scope scenes have
            // none current.
            PaintOperation::StartLayer(bounds) => {
                let rest = &operations[abs_pos + 1..range.end];
                if let Some(scope) = open.last_mut() {
                    push_rebuilt_layer(&mut scope.scene, *bounds, rest, &scene.transforms);
                }
            }
            PaintOperation::EndLayer => {
                if let Some(scope) = open.last_mut() {
                    scope.scene.pop_layer();
                }
            }
        }
    }

    assert!(
        shapes.is_empty() && open.is_empty(),
        "balanced rounded clips"
    );
    for (pos, order) in stamped_orders {
        if let PaintOperation::Primitive(primitive) = &mut operations[pos] {
            set_primitive_order(primitive, order);
        }
    }
    scene.paint_operations = operations;
}

pub(crate) fn set_primitive_order(primitive: &mut Primitive, order: u32) {
    match primitive {
        Primitive::Shadow(shadow) => shadow.order = order,
        Primitive::Quad(quad) => quad.order = order,
        Primitive::Path(path) => path.order = order,
        Primitive::Underline(underline) => underline.order = order,
        Primitive::MonochromeSprite(sprite) => sprite.order = order,
        Primitive::SubpixelSprite(sprite) => sprite.order = order,
        Primitive::PolychromeSprite(sprite) => sprite.order = order,
        Primitive::Surface(surface) => surface.order = order,
        Primitive::ExternalTexture(texture) => texture.order = order,
    }
}

/// Inserts a compiled primitive directly into `scene` without duplicating it
/// into `scene.paint_operations` or re-expanding `scene.groups` bounds.
fn insert_compiled(
    scene: &mut Scene,
    mut primitive: Primitive,
    transform: TransformIndex,
) -> Option<u32> {
    let clipped_bounds =
        crate::fast::transform::screen_bounds(&scene.transforms, &primitive, transform, false)?;
    primitive.set_transform_index(transform);
    let group = scene.transforms.group(transform);
    let order = scene
        .layer_stack
        .last()
        .copied()
        .unwrap_or_else(|| scene.primitive_bounds.insert(clipped_bounds));
    match &mut primitive {
        Primitive::Shadow(shadow) => {
            shadow.order = order;
            scene.shadows.push(*shadow);
        }
        Primitive::Quad(quad) => {
            quad.order = order;
            scene.quads.push(*quad);
        }
        Primitive::Path(path) => {
            path.order = order;
            path.id = PathId(scene.paths.len());
            path.group = group;
            scene.paths.push(path.clone());
        }
        Primitive::Underline(underline) => {
            underline.order = order;
            scene.underlines.push(*underline);
        }
        Primitive::MonochromeSprite(sprite) => {
            sprite.order = order;
            scene.monochrome_sprites.push(*sprite);
        }
        Primitive::SubpixelSprite(sprite) => {
            sprite.order = order;
            scene.subpixel_sprites.push(*sprite);
        }
        Primitive::PolychromeSprite(sprite) => {
            sprite.order = order;
            scene.polychrome_sprites.push(*sprite);
        }
        Primitive::Surface(surface) => {
            surface.order = order;
            scene.surfaces.push(surface.clone());
        }
        Primitive::ExternalTexture(texture) => {
            texture.order = order;
            scene.external_textures.push(texture.clone());
        }
    }
    Some(order)
}

/// Clones the read-only transform arrays needed by renderers without cloning
/// the interning lookup map.
fn clone_transforms_for_render(table: &TransformTable) -> TransformTable {
    TransformTable {
        entries: table.entries.clone(),
        paints: table.paints.clone(),
        groups: table.groups.clone(),
        lookup: std::collections::HashMap::new(),
        filtered: table.filtered,
    }
}

/// Verifies every rounded clip scope was balanced and marks the scene compiled.
/// Scopes are compiled incrementally as each outermost `ClipOperation::End`
/// closes, so primitives outside rounded clip scopes are never replayed.
pub(crate) fn compile(scene: &mut Scene) {
    if scene.fast_rounded_clip.scopes.is_empty() || scene.fast_rounded_clip.compiled {
        return;
    }
    assert!(
        !crate::fast::rounded_clip::is_capturing(scene),
        "balanced rounded clips"
    );
    scene.fast_rounded_clip.compiled = true;
}

fn primitive_group(primitive: &Primitive, transforms: &crate::TransformTable) -> u32 {
    match primitive {
        Primitive::Path(path) => path.group,
        primitive => transforms.group(primitive.transform_index()),
    }
}

/// The effect group each scope is opened in, in the order the scopes begin:
/// that of the sprite compositing a group inside it, which is a primitive of
/// the scope's own group, or else that of any primitive of the scope, or of a
/// scope inside it.
fn scope_groups(operations: &[PaintOperation], transforms: &crate::TransformTable) -> Vec<u32> {
    struct Open {
        slot: usize,
        composite: Option<u32>,
        any: Option<u32>,
    }
    let mut groups = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    for operation in operations {
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(_)) => {
                open.push(Open {
                    slot: groups.len(),
                    composite: None,
                    any: None,
                });
                groups.push(0);
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                let done = open.pop().expect("balanced rounded clips");
                let group = done.composite.or(done.any).unwrap_or(0);
                groups[done.slot] = group;
                if let Some(parent) = open.last_mut() {
                    parent.any.get_or_insert(group);
                }
            }
            PaintOperation::Primitive(primitive) => {
                if let Some(scope) = open.last_mut() {
                    let group = primitive_group(primitive, transforms);
                    let composite = matches!(
                        primitive,
                        Primitive::PolychromeSprite(sprite)
                            if crate::decode_effect_group(sprite.tile.texture_id).is_some()
                    );
                    if composite {
                        scope.composite.get_or_insert(group);
                    }
                    scope.any.get_or_insert(group);
                }
            }
            _ => {}
        }
    }
    groups
}

/// Gives `group`'s scene the clip scopes its sprites composite, moved by
/// `(dx, dy)` with the rest of what it draws. `table` is the frame's.
pub(crate) fn move_clips(
    group: &mut Scene,
    table: &mut TransformTable,
    frames: &[LayerFrame],
    dx: f32,
    dy: f32,
) {
    let delta = crate::point(ScaledPixels(dx), ScaledPixels(dy));
    for sprite in &group.polychrome_sprites {
        let index = sprite.tile.texture_id.index;
        if index < CLIP_TEXTURE_BASE || sprite.tile.texture_id.kind != AtlasTextureKind::Polychrome
        {
            continue;
        }
        let key = LayerKey(0x0100_0000 + index - CLIP_TEXTURE_BASE);
        if let Some(frame) = frames.iter().find(|frame| frame.key == key) {
            group
                .layers
                .frames
                .push(translated_frame(frame, table, delta));
        }
    }
}

fn translated_frame(
    frame: &LayerFrame,
    table: &mut TransformTable,
    delta: crate::Point<ScaledPixels>,
) -> LayerFrame {
    let mut moved = frame.clone();
    if let Some(content) = frame.content.scene() {
        moved.content = LayerContent::from(translated_scene(content, table, delta));
    }
    moved
}

fn translated_scene(
    scene: &Scene,
    table: &mut TransformTable,
    delta: crate::Point<ScaledPixels>,
) -> Scene {
    let mut moved = Scene::default();
    moved.layers.frames = scene
        .layers
        .frames
        .iter()
        .map(|frame| {
            if frame.key.0 >= 0x0100_0000 && frame.key != GEOMETRY_KEY {
                translated_frame(frame, table, delta)
            } else {
                frame.clone()
            }
        })
        .collect();
    let mut screen_move = ScreenMove::new(delta);
    mem::swap(&mut moved.transforms, table);
    for operation in &scene.paint_operations {
        match operation {
            PaintOperation::Primitive(primitive) => {
                let mut primitive = primitive.clone();
                screen_move.apply(&mut moved.transforms, &mut primitive);
                let index = primitive.transform_index();
                moved.insert_under(primitive, index, false);
            }
            PaintOperation::StartLayer(bounds) => moved.push_layer(crate::Bounds {
                origin: bounds.origin + delta,
                size: bounds.size,
            }),
            PaintOperation::EndLayer => moved.pop_layer(),
            PaintOperation::FastRoundedClip(_) => {}
        }
    }
    mem::swap(&mut moved.transforms, table);
    moved.transforms = clone_transforms_for_render(table);
    moved.finish();
    moved
}

fn geometry(shape: Shape) -> LayerFrame {
    let r = shape.radii;
    LayerFrame {
        key: GEOMETRY_KEY,
        generation: 0,
        // Private analytic geometry: horizontal radii are on the group sprite;
        // this non-composited frame carries the corresponding vertical radii.
        background: Rgba {
            r: r.top_left.height.0,
            g: r.top_right.height.0,
            b: r.bottom_right.height.0,
            a: r.bottom_left.height.0,
        },
        tile_size: 0,
        content: Scene::default().into(),
        dirty_tiles: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::bounds_tree::total_inserts;
    use crate::fast::rounded_clip::{ClipOperation, Shape, record};
    use crate::{
        AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ClipMask, Corners, DevicePixels,
        MonochromeSprite, Quad, ScaledPixels, Scene, TileId, point, size,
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
            content_mask: ClipMask::new(rect(-1000., -1000., 6000., 6000.)),
            ..Default::default()
        }
    }

    fn glyph(bounds: Bounds<ScaledPixels>, id: u32) -> MonochromeSprite {
        MonochromeSprite {
            order: 0,
            transform_index: 0,
            bounds,
            content_mask: ClipMask::new(rect(-1000., -1000., 6000., 6000.)),
            color: crate::black(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: TileId(id),
                padding: 0,
                bounds: Bounds {
                    origin: point(DevicePixels(0), DevicePixels(0)),
                    size: size(DevicePixels(8), DevicePixels(14)),
                },
            },
        }
    }

    fn paint_sparse_rounded_clip_scene(scene: &mut Scene, y_offset: f32) {
        // 4,000 primitives outside rounded clips (quads + text glyph layers)
        // plus 12 sparse rounded clips holding 5 primitives each (60 inside).
        for row in 0..80 {
            let y = y_offset + row as f32 * 24.;
            scene.insert_primitive(quad(rect(0., y, 1200., 22.)));
            scene.push_layer(rect(60., y + 2., 900., 18.));
            for col in 0..49 {
                let x = 60. + col as f32 * 10.;
                scene.insert_primitive(glyph(rect(x, y + 3., 8., 14.), (row * 50 + col) as u32));
            }
            scene.pop_layer();

            if row % 7 == 0 && row < 84 {
                let clip_bounds = rect(8., y + 2., 32., 32.);
                record(scene, ClipOperation::Begin(clip_shape(clip_bounds, 12.)));
                for i in 0..5 {
                    scene.insert_primitive(quad(rect(
                        8. + i as f32 * 2.,
                        y + 2. + i as f32 * 2.,
                        24.,
                        24.,
                    )));
                }
                record(scene, ClipOperation::End);
            }
        }
    }

    #[test]
    fn scene_finish_does_not_rebuild_bounds_tree_outside_rounded_clips() {
        let mut scene = Scene::default();
        for i in 0..2000 {
            let x = (i % 40) as f32 * 25.;
            let y = (i / 40) as f32 * 25.;
            scene.insert_primitive(quad(rect(x, y, 20., 20.)));
        }
        for c in 0..4 {
            let bounds = rect(10. + c as f32 * 60., 10., 40., 40.);
            record(&mut scene, ClipOperation::Begin(clip_shape(bounds, 8.)));
            for j in 0..4 {
                scene.insert_primitive(quad(rect(
                    bounds.origin.x.0 + j as f32,
                    bounds.origin.y.0 + j as f32,
                    20.,
                    20.,
                )));
            }
            record(&mut scene, ClipOperation::End);
        }

        let before_finish = total_inserts();
        scene.finish();
        let finish_inserts = total_inserts() - before_finish;
        assert_eq!(
            finish_inserts, 0,
            "Scene::finish replayed/rebuilt BoundsTree {finish_inserts} times"
        );
        assert_eq!(scene.quads.len(), 2000);
        assert_eq!(scene.polychrome_sprites.len(), 4);

        // Frame 2 with identical scene must keep BoundsTree replaying instead of discarding it.
        scene.clear();
        for i in 0..2000 {
            let x = (i % 40) as f32 * 25.;
            let y = (i / 40) as f32 * 25.;
            scene.insert_primitive(quad(rect(x, y, 20., 20.)));
        }
        for c in 0..4 {
            let bounds = rect(10. + c as f32 * 60., 10., 40., 40.);
            record(&mut scene, ClipOperation::Begin(clip_shape(bounds, 8.)));
            for j in 0..4 {
                scene.insert_primitive(quad(rect(
                    bounds.origin.x.0 + j as f32,
                    bounds.origin.y.0 + j as f32,
                    20.,
                    20.,
                )));
            }
            record(&mut scene, ClipOperation::End);
        }
        scene.finish();
        assert!(
            scene.primitive_bounds.is_replaying(),
            "BoundsTree lost cross-frame replay state when scene contained rounded clips"
        );
    }

    #[test]
    fn overlapping_primitives_around_rounded_clip_keep_exact_draw_order() {
        let mut scene = Scene::default();
        // Left: A (order 1). Right: B, C, D (orders 1, 2, 3).
        let left = rect(0., 0., 50., 50.);
        let right = rect(50., 0., 50., 50.);
        let span = rect(0., 0., 100., 50.);
        scene.insert_primitive(quad(left));
        scene.insert_primitive(quad(right));
        scene.insert_primitive(quad(right));
        scene.insert_primitive(quad(right));

        // Rounded clip spans both left and right, containing P1 (left) and P2 (right).
        record(&mut scene, ClipOperation::Begin(clip_shape(span, 10.)));
        scene.insert_primitive(quad(left));
        scene.insert_primitive(quad(right));
        record(&mut scene, ClipOperation::End);

        // E at left painted after clip must draw strictly after the clip sprite.
        scene.insert_primitive(quad(left));
        scene.finish();

        let clip_order = scene.polychrome_sprites[0].order;
        let max_before_order = scene.quads[..4].iter().map(|q| q.order).max().unwrap();
        let after_order = scene.quads[4].order;
        assert_eq!(max_before_order, 3);
        assert_eq!(clip_order, 4);
        assert_eq!(after_order, 5);
    }

    #[test]
    fn rounded_clip_inside_effect_group_preserves_tight_group_bounds() {
        let mut scene = Scene::default();
        let window_bounds = rect(0., 0., 500., 500.);
        let group = scene.begin_effect_group(0.5);
        // Large rounded clip (0..400) wrapping a small quad (50..70): the effect
        // group's texture must still tightly hug the painted quad (+ 1 px fringe),
        // not expand to the clip bounds.
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(0., 0., 400., 400.), 16.)),
        );
        scene.insert_primitive(quad(rect(50., 50., 20., 20.)));
        record(&mut scene, ClipOperation::End);
        scene.end_effect_group(group, window_bounds);
        scene.finish();

        assert_eq!(scene.groups.len(), 1);
        assert_eq!(scene.groups[0].bounds, rect(49., 49., 22., 22.));
        assert_eq!(scene.group_scenes[0].polychrome_sprites.len(), 1);
        assert_eq!(scene.group_scenes[0].layers.frames.len(), 1);
    }

    #[test]
    fn rounded_clip_nested_empty_dedup_and_layers_match_semantics() {
        let mut scene = Scene::default();
        let outer = clip_shape(rect(0., 0., 100., 100.), 12.);
        let inner = clip_shape(rect(10., 10., 80., 80.), 8.);

        // Empty rounded clip emits no layer frame or sprite.
        record(&mut scene, ClipOperation::Begin(outer));
        record(&mut scene, ClipOperation::End);
        assert!(scene.polychrome_sprites.is_empty());
        assert!(scene.layers.frames.is_empty());

        // Outer layer wrapping a rounded clip gives the clip sprite the layer's order.
        scene.insert_primitive(quad(rect(0., 0., 100., 100.))); // order 1
        scene.push_layer(rect(0., 0., 100., 100.)); // layer order 2
        record(&mut scene, ClipOperation::Begin(outer));
        // Duplicate identical outer shape must be deduplicated.
        record(&mut scene, ClipOperation::Begin(outer));
        // Distinct inner shape containing a text layer.
        record(&mut scene, ClipOperation::Begin(inner));
        scene.push_layer(rect(15., 15., 50., 20.));
        scene.insert_primitive(glyph(rect(15., 15., 8., 14.), 1));
        scene.pop_layer();
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::End);
        scene.pop_layer();
        scene.finish();

        assert_eq!(scene.polychrome_sprites.len(), 1);
        assert_eq!(scene.polychrome_sprites[0].order, 2);
        // Only outer clip frame at root (duplicate was collapsed; inner lives inside outer).
        assert_eq!(scene.layers.frames.len(), 1);
        let outer_child = scene.layers.frames[0]
            .content
            .scene()
            .expect("outer clip child scene");
        // Inner clip frame + geometry frame.
        assert_eq!(outer_child.layers.frames.len(), 2);
        assert_eq!(outer_child.polychrome_sprites.len(), 1);
        let inner_child = outer_child.layers.frames[0]
            .content
            .scene()
            .expect("inner clip child scene");
        assert_eq!(inner_child.monochrome_sprites.len(), 1);

        // Replaying into a fresh scene produces the exact same compiled structure.
        let mut replayed = Scene::default();
        replayed.replay(0..scene.len(), &scene);
        replayed.finish();
        assert_eq!(replayed.polychrome_sprites.len(), 1);
        assert_eq!(replayed.polychrome_sprites[0].order, 2);
        assert_eq!(replayed.layers.frames.len(), 1);
    }

    #[test]
    fn replay_balanced_with_active_layer_and_rounded_clip_does_not_leak_layer_stack() {
        let clip_a = clip_shape(rect(0., 0., 120., 120.), 12.);
        let layer_bounds = rect(0., 0., 120., 120.);

        // Test both nesting orders: Layer outside Clip, and Clip outside Layer.
        for layer_outer in [true, false] {
            let mut source = Scene::default();
            if layer_outer {
                source.push_layer(layer_bounds);
                record(&mut source, ClipOperation::Begin(clip_a));
            } else {
                record(&mut source, ClipOperation::Begin(clip_a));
                source.push_layer(layer_bounds);
            }
            let r1_start = source.len();
            source.insert_primitive(quad(rect(10., 10., 40., 40.)));
            let r1_end = source.len();
            let r2_start = source.len();
            source.insert_primitive(quad(rect(20., 20., 40., 40.)));
            let r2_end = source.len();
            if layer_outer {
                record(&mut source, ClipOperation::End);
                source.pop_layer();
            } else {
                source.pop_layer();
                record(&mut source, ClipOperation::End);
            }
            source.finish();

            let mut target = Scene::default();
            target.replay_balanced(r1_start..r1_end, &source).unwrap();
            assert!(
                target.layer_stack.is_empty(),
                "layer_outer={layer_outer}: layer_stack leaked after first replay_balanced"
            );
            target.replay_balanced(r2_start..r2_end, &source).unwrap();
            assert!(
                target.layer_stack.is_empty(),
                "layer_outer={layer_outer}: layer_stack leaked after second replay_balanced"
            );

            // Subsequent overlapping quads must receive distinct ascending orders,
            // proving no leaked layer order flattened them.
            target.insert_primitive(quad(rect(10., 10., 40., 40.)));
            target.insert_primitive(quad(rect(10., 10., 40., 40.)));
            target.finish();

            let tail = &target.quads[target.quads.len() - 2..];
            assert!(
                tail[1].order > tail[0].order,
                "layer_outer={layer_outer}: overlapping quads after replay_balanced shared order ({} vs {})",
                tail[0].order,
                tail[1].order
            );
        }
    }

    #[test]
    fn pop_layer_for_outer_layer_while_clip_open_still_pops_layer_stack() {
        let mut scene = Scene::default();
        scene.push_layer(rect(0., 0., 100., 100.));
        assert_eq!(scene.layer_stack.len(), 1);
        record(
            &mut scene,
            ClipOperation::Begin(clip_shape(rect(0., 0., 100., 100.), 8.)),
        );
        // Even if an outer layer pops while capturing (interleaved), captured_layers == 0
        // ensures Scene::layer_stack is popped rather than leaked.
        scene.pop_layer();
        assert!(scene.layer_stack.is_empty());
        record(&mut scene, ClipOperation::End);
        scene.finish();
        assert!(scene.layer_stack.is_empty());
    }

    #[test]
    fn nested_rounded_clips_propagate_referenced_scroll_layers_and_transforms() {
        let mut scene = Scene::default();
        let layer_key = crate::LayerKey(7);
        let tile_coord = crate::TileCoord { x: 0, y: 0 };
        scene.layers.frames.push(crate::LayerFrame {
            key: layer_key,
            generation: 1,
            background: crate::Rgba::default(),
            tile_size: 256,
            content: Scene::default().into(),
            dirty_tiles: Vec::new(),
        });

        let outer_shape = clip_shape(rect(0., 0., 200., 200.), 16.);
        let inner_shape = clip_shape(rect(10., 10., 150., 150.), 10.);
        let sibling_shape = clip_shape(rect(220., 0., 80., 80.), 8.);

        // Outer clip containing a nested inner clip with a scroll-layer tile
        // sprite and a transformed + color-filtered quad.
        record(&mut scene, ClipOperation::Begin(outer_shape));
        record(&mut scene, ClipOperation::Begin(inner_shape));
        scene.insert_primitive(crate::PolychromeSprite {
            order: 0,
            transform_index: 0,
            grayscale: false.into(),
            opacity: 1.,
            bounds: rect(10., 10., 150., 150.),
            content_mask: ClipMask::new(rect(10., 10., 150., 150.)),
            corner_radii: Corners::default(),
            tile: AtlasTile {
                texture_id: crate::layer_tile_texture_id(layer_key),
                tile_id: crate::layer_tile_id(tile_coord),
                padding: 0,
                bounds: Bounds {
                    origin: point(DevicePixels(0), DevicePixels(0)),
                    size: size(DevicePixels(256), DevicePixels(256)),
                },
            },
        });
        let prev_tx = scene.push_transform(crate::TransformationMatrix {
            rotation_scale: [[1., 0.], [0., 1.]],
            translation: [12., 8.],
        });
        let prev_filter = scene.push_color_filter(crate::ColorFilter {
            rows: [
                [0.5, 0., 0., 0., 0.],
                [0., 0.5, 0., 0., 0.],
                [0., 0., 0.5, 0., 0.],
                [0., 0., 0., 1., 0.],
            ],
        });
        scene.insert_primitive(quad(rect(20., 20., 40., 40.)));
        scene.pop_transform(prev_filter);
        scene.pop_transform(prev_tx);
        record(&mut scene, ClipOperation::End);
        record(&mut scene, ClipOperation::End);

        // Sibling rounded clip with neither transforms nor scroll layers.
        record(&mut scene, ClipOperation::Begin(sibling_shape));
        scene.insert_primitive(quad(rect(225., 5., 40., 40.)));
        record(&mut scene, ClipOperation::End);
        scene.finish();

        // Root holds: scroll layer frame (index 0) + outer clip frame + sibling clip frame.
        let clip_frames: Vec<_> = scene
            .layers
            .frames
            .iter()
            .filter(|frame| frame.tile_size == 0)
            .collect();
        assert_eq!(clip_frames.len(), 2);

        let outer_child = clip_frames[0].content.scene().expect("outer child");
        assert_eq!(
            outer_child
                .layers
                .frames
                .iter()
                .filter(|f| f.tile_size != 0)
                .count(),
            0,
            "outer clip should not clone scroll layers it does not directly reference"
        );
        let inner_child = outer_child
            .layers
            .frames
            .iter()
            .find(|f| f.key != crate::LayerKey(u32::MAX))
            .and_then(|f| f.content.scene())
            .expect("inner child");
        assert_eq!(
            inner_child
                .layers
                .frames
                .iter()
                .filter(|f| f.tile_size != 0 && f.key == layer_key)
                .count(),
            1,
            "inner nested clip must receive its referenced scroll layer frame"
        );
        assert!(
            inner_child.transforms.entries().len() > 1 && inner_child.transforms.has_filters(),
            "inner nested clip must carry non-identity transform and color filter"
        );
        let inner_tx = inner_child.quads[0].transform_index();
        assert!(!inner_tx.is_identity());
        assert_eq!(inner_child.transforms.get(inner_tx).translation, [12., 8.]);

        let sibling_child = clip_frames[1].content.scene().expect("sibling child");
        assert_eq!(
            sibling_child
                .layers
                .frames
                .iter()
                .filter(|f| f.tile_size != 0)
                .count(),
            0,
            "sibling clip must not clone unrelated scroll layers"
        );
        assert_eq!(
            sibling_child.transforms.entries().len(),
            1,
            "sibling clip without transforms must keep identity TransformTable"
        );
    }

    #[test]
    #[ignore = "microbenchmark for Scene::finish with sparse rounded clips"]
    fn bench_scene_finish_with_sparse_rounded_clips() {
        let mut scene = Scene::default();
        for _ in 0..30 {
            scene.clear();
            paint_sparse_rounded_clip_scene(&mut scene, 0.);
            scene.finish();
        }

        let iters = 300u32;

        // 1. Steady-state identical frames (full frame + finish-only breakdown)
        let mut steady_total = std::time::Duration::ZERO;
        let mut steady_finish = std::time::Duration::ZERO;
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            scene.clear();
            paint_sparse_rounded_clip_scene(&mut scene, 0.);
            let t1 = std::time::Instant::now();
            scene.finish();
            let t2 = std::time::Instant::now();
            steady_total += t2 - t0;
            steady_finish += t2 - t1;
        }

        // 2. Scrolling frames (y shifts every tick, defeating identical replay)
        let mut scroll_total = std::time::Duration::ZERO;
        let mut scroll_finish = std::time::Duration::ZERO;
        for i in 0..iters {
            let y_offset = (i as f32) * 3.5;
            let t0 = std::time::Instant::now();
            scene.clear();
            paint_sparse_rounded_clip_scene(&mut scene, y_offset);
            let t1 = std::time::Instant::now();
            scene.finish();
            let t2 = std::time::Instant::now();
            scroll_total += t2 - t0;
            scroll_finish += t2 - t1;
        }

        eprintln!(
            "BENCH steady: total={:.1} us/frame, finish={:.1} us/frame | scroll: total={:.1} us/frame, finish={:.1} us/frame | quads={} glyphs={} clips={}",
            steady_total.as_secs_f64() * 1e6 / iters as f64,
            steady_finish.as_secs_f64() * 1e6 / iters as f64,
            scroll_total.as_secs_f64() * 1e6 / iters as f64,
            scroll_finish.as_secs_f64() * 1e6 / iters as f64,
            scene.quads.len(),
            scene.monochrome_sprites.len(),
            scene.polychrome_sprites.len(),
        );
    }
}
