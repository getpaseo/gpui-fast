//! Clipping and ordering content drawn under a transform.
//!
//! A content mask is in the space it was pushed in, and primitives are clipped
//! in their own space, so the mask in force when a transform begins is carried
//! into the transformed space. A turned or skewed space holds no rectangle that
//! is the clip on screen, only the box around it, so the transform table entry
//! also records the clip where it is on screen: its screen clip. It culls, cuts
//! the pixels and limits hit testing, and moves with its content.
//!
//! A layer is ordered by where it lands on screen, as its primitives are; one
//! copied from another scene keeps the transforms its primitives had there.

use crate::fast::layers::scene::{move_primitive, translate_primitive};
use crate::{
    Bounds, ClipMask, ColorFilter, Corners, PaintOperation, Path, Pixels, Point, Primitive,
    ScaledPixels, Scene, TransformIndex, TransformTable, TransformationMatrix, Window, point, px,
    size,
};
use collections::FxHashMap;

/// What a renderer reads for a transform table entry besides its matrix.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct TransformPaint {
    /// The colour filter in force.
    pub filter: ColorFilter,
    /// What the entry's primitives show inside, on screen, in device pixels.
    /// A clip that cuts nothing for an entry without a screen clip.
    pub screen_clip: ClipMask<ScaledPixels>,
}

impl TransformPaint {
    pub(crate) const IDENTITY: Self = Self {
        filter: ColorFilter::IDENTITY,
        screen_clip: UNCLIPPED,
    };
}

/// The screen clip of an entry that has none: far past any window.
const UNCLIPPED: ClipMask<ScaledPixels> = {
    let origin = ScaledPixels(-1.0e9);
    let side = ScaledPixels(2.0e9);
    let zero = ScaledPixels(0.);
    let bounds = Bounds {
        origin: Point {
            x: origin,
            y: origin,
        },
        size: crate::Size {
            width: side,
            height: side,
        },
    };
    ClipMask {
        bounds,
        rounded_bounds: bounds,
        corner_radii: Corners {
            top_left: zero,
            top_right: zero,
            bottom_right: zero,
            bottom_left: zero,
        },
    }
};

/// All of a transform table entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TransformEntry {
    pub(crate) matrix: TransformationMatrix,
    pub(crate) filter: ColorFilter,
    pub(crate) group: u32,
    pub(crate) screen_clip: Option<ClipMask<ScaledPixels>>,
}

/// What tells one entry from another.
pub(crate) type EntryKey = [u32; 39];

impl TransformEntry {
    fn identity() -> Self {
        Self {
            matrix: TransformationMatrix::unit(),
            filter: ColorFilter::IDENTITY,
            group: 0,
            screen_clip: None,
        }
    }

    /// What the entry moves content by, if moving it is all it does: no
    /// scale, rotation, colour filter, effect group or screen clip.
    fn translation(&self) -> Option<Point<ScaledPixels>> {
        (self.matrix.rotation_scale == [[1., 0.], [0., 1.]]
            && self.filter.is_identity()
            && self.group == 0
            && self.screen_clip.is_none())
        .then(|| {
            point(
                ScaledPixels(self.matrix.translation[0]),
                ScaledPixels(self.matrix.translation[1]),
            )
        })
    }

    /// The entry drawing content moved by `delta` as this one draws it where
    /// it is, the content's own coordinates having moved by `delta` too, as
    /// painting it `delta` away would give: a rotation or scale about a point
    /// of the content stays about that point.
    fn moved(mut self, delta: Point<ScaledPixels>) -> Self {
        self.matrix = moved_with_content(self.matrix, delta.x.0, delta.y.0);
        self.screen_clip = self.screen_clip.map(|clip| clip.translate(delta));
        self
    }

    fn key(&self) -> EntryKey {
        let mut key = [0u32; 39];
        key[..6].copy_from_slice(&self.matrix.bits());
        key[6..26].copy_from_slice(&self.filter.bits());
        key[26] = self.group;
        let clip = self.screen_clip.unwrap_or(UNCLIPPED);
        let values = [
            clip.bounds.origin.x,
            clip.bounds.origin.y,
            clip.bounds.size.width,
            clip.bounds.size.height,
            clip.rounded_bounds.origin.x,
            clip.rounded_bounds.origin.y,
            clip.rounded_bounds.size.width,
            clip.rounded_bounds.size.height,
            clip.corner_radii.top_left,
            clip.corner_radii.top_right,
            clip.corner_radii.bottom_right,
            clip.corner_radii.bottom_left,
        ];
        for (slot, value) in key[27..].iter_mut().zip(values) {
            *slot = value.0.to_bits();
        }
        key
    }
}

/// `matrix`, drawing content that has moved by (`x`, `y`) in its own
/// coordinates and on screen, as it drew it where it was.
fn moved_with_content(mut matrix: TransformationMatrix, x: f32, y: f32) -> TransformationMatrix {
    let [[a, b], [c, d]] = matrix.rotation_scale;
    matrix.translation[0] += x - (a * x + b * y);
    matrix.translation[1] += y - (c * x + d * y);
    matrix
}

impl TransformTable {
    /// The colour filter and screen clip of each entry, as renderers upload them.
    pub fn paints(&self) -> &[TransformPaint] {
        &self.paints
    }

    /// The clip on screen that primitives of the entry at `index` show inside.
    pub fn screen_clip(&self, index: TransformIndex) -> Option<ClipMask<ScaledPixels>> {
        let clip = self.paints.get(index.0 as usize)?.screen_clip;
        (clip != UNCLIPPED).then_some(clip)
    }

    pub(crate) fn entry(&self, index: TransformIndex) -> TransformEntry {
        TransformEntry {
            matrix: self.get(index),
            filter: self.filter(index),
            group: self.group(index),
            screen_clip: self.screen_clip(index),
        }
    }

    /// The index of `entry`, adding it if the table does not hold it yet.
    pub(crate) fn intern_entry(&mut self, entry: TransformEntry) -> TransformIndex {
        if entry.matrix == TransformationMatrix::unit()
            && entry.filter.is_identity()
            && entry.group == 0
            && entry.screen_clip.is_none()
        {
            return TransformIndex::IDENTITY;
        }
        let key = entry.key();
        if let Some(index) = self.lookup.get(&key) {
            return TransformIndex(*index);
        }
        let index = self.entries.len() as u32;
        self.entries.push(entry.matrix);
        self.paints.push(TransformPaint {
            filter: entry.filter,
            screen_clip: entry.screen_clip.unwrap_or(UNCLIPPED),
        });
        self.groups.push(entry.group);
        self.filtered |= !entry.filter.is_identity();
        self.lookup.insert(key, index);
        TransformIndex(index)
    }
}

/// Moves what is drawn under a table's entries by `delta` on screen, clips
/// included: into an effect group's texture, whose corner is the group's.
pub(crate) struct ScreenMove {
    delta: Point<ScaledPixels>,
    /// The entry each one already moved became, and whether its primitives are
    /// moved themselves.
    moved: FxHashMap<u32, (TransformIndex, bool)>,
}

impl ScreenMove {
    pub(crate) fn new(delta: Point<ScaledPixels>) -> Self {
        Self {
            delta,
            moved: FxHashMap::default(),
        }
    }

    /// Moves `primitive`, drawn under an entry of `table`. One under an entry
    /// that moves nothing, a path included, is moved itself; any other gets a
    /// copy of its entry that moves it after its own transform.
    pub(crate) fn apply(&mut self, table: &mut TransformTable, primitive: &mut Primitive) {
        let index = primitive.transform_index();
        if !index.is_identity() {
            let delta = self.delta;
            let (index, moves_itself) = *self.moved.entry(index.0).or_insert_with(|| {
                let mut entry = table.entry(index);
                entry.screen_clip = entry.screen_clip.map(|clip| clip.translate(delta));
                let moves_itself = entry.matrix == TransformationMatrix::unit();
                if !moves_itself {
                    entry.matrix.translation[0] += delta.x.0;
                    entry.matrix.translation[1] += delta.y.0;
                }
                (table.intern_entry(entry), moves_itself)
            });
            primitive.set_transform_index(index);
            if !moves_itself {
                return;
            }
        }
        move_primitive(primitive, self.delta);
    }
}

/// `primitive`, drawn under an entry of `table`, and that entry, both moved by
/// `delta` on screen. A translation is taken into the primitive, leaving it
/// under the identity.
pub(crate) fn move_with_transform(
    table: &TransformTable,
    primitive: &Primitive,
    delta: Point<ScaledPixels>,
) -> (Primitive, TransformEntry) {
    let mut entry = table.entry(primitive.transform_index());
    // A path is transformed when it is painted, and carries only its group.
    if let Primitive::Path(path) = primitive {
        entry.group = path.group;
    }
    match entry.translation() {
        Some(own) => (
            translate_primitive(primitive, delta + own),
            TransformEntry::identity(),
        ),
        None => (translate_primitive(primitive, delta), entry.moved(delta)),
    }
}

/// Pushes the layer `bounds` with its content moved by `delta` on screen,
/// where `rest` follows its start and `table` holds the transforms of `rest`.
/// `within` cuts where the layer lands to what shows.
pub(crate) fn push_moved_layer(
    scene: &mut Scene,
    bounds: Bounds<ScaledPixels>,
    rest: &[PaintOperation],
    table: &TransformTable,
    delta: Point<ScaledPixels>,
    within: Option<Bounds<ScaledPixels>>,
) {
    let cut =
        |bounds: Bounds<ScaledPixels>| within.map_or(bounds, |within| bounds.intersect(&within));
    let entry = first_transform_in_layer(rest).map(|index| table.entry(index));
    let own = entry.map_or_else(|| Some(Point::default()), |entry| entry.translation());
    let mut moved = bounds;
    moved.origin = moved.origin + delta + own.unwrap_or_default();
    match (entry, own) {
        // Under any other transform the layer stays in its own space.
        (Some(entry), None) => {
            let landing = entry.moved(delta).matrix.transform_bounds(&moved);
            push_layer_landing(scene, moved, cut(landing));
        }
        _ => push_layer_landing(scene, cut(moved), cut(moved)),
    }
}

/// Pushes the layer `bounds`, ordered by where it lands on screen.
fn push_layer_landing(
    scene: &mut Scene,
    bounds: Bounds<ScaledPixels>,
    landing: Bounds<ScaledPixels>,
) {
    if crate::fast::rounded_clip::is_capturing(scene) {
        scene
            .paint_operations
            .push(PaintOperation::StartLayer(bounds));
        return;
    }
    let order = scene.primitive_bounds.insert(landing);
    scene.layer_stack.push(order);
    scene
        .paint_operations
        .push(PaintOperation::StartLayer(bounds));
}

/// The clip on screen in force where `window` is drawing.
pub(crate) fn screen_clip(window: &Window) -> Option<ClipMask<ScaledPixels>> {
    let scene = &window.next_frame.scene;
    scene.transforms.screen_clip(scene.current_transform)
}

/// Where `primitive`, drawn under the entry at `transform`, shows on screen, or
/// `None` when its clips leave nothing of it.
pub(crate) fn screen_bounds(
    table: &TransformTable,
    primitive: &Primitive,
    transform: TransformIndex,
    transform_paths: bool,
) -> Option<Bounds<ScaledPixels>> {
    let local = primitive
        .bounds()
        .intersect(&primitive.content_mask().bounds);
    if local.is_empty() {
        return None;
    }
    if transform.is_identity() {
        return Some(local);
    }
    // A path copied from another scene is already where it was transformed to.
    let placed = matches!(primitive, Primitive::Path(_)) && !transform_paths;
    let screen = if placed {
        local
    } else {
        table.get(transform).transform_bounds(&local)
    };
    match table.screen_clip(transform) {
        Some(clip) => Some(screen.intersect(&clip.bounds)).filter(|bounds| !bounds.is_empty()),
        None => Some(screen),
    }
}

/// Transforms `path` and its masks by `matrix`, then cuts them to
/// `screen_clip`: a path is drawn with no transform, so its mask is on screen.
pub(crate) fn place_path(
    path: &mut Path<ScaledPixels>,
    matrix: &TransformationMatrix,
    screen_clip: Option<ClipMask<ScaledPixels>>,
) {
    let [[a, b], [c, d]] = matrix.rotation_scale;
    let place = |mask: &mut ClipMask<ScaledPixels>| {
        if mask.is_rounded() {
            if b == 0.0 && c == 0.0 {
                let scale = (a.abs() + d.abs()) / 2.0;
                mask.rounded_bounds = matrix.transform_bounds(&mask.rounded_bounds);
                mask.corner_radii = mask
                    .corner_radii
                    .map(|radius| ScaledPixels(radius.0 * scale));
            } else {
                mask.corner_radii = Corners::default();
            }
        }
        if let Some(clip) = &screen_clip {
            mask.clip_to(clip);
        }
    };
    path.apply_transform(matrix);
    place(&mut path.content_mask);
    for vertex in &mut path.vertices {
        if !vertex.content_mask.bounds.is_empty() {
            place(&mut vertex.content_mask);
        }
    }
}

/// Where a hitbox inserted under a transform can be hit.
pub(crate) struct HitboxPlacement {
    transform: TransformationMatrix,
    /// The content's own clip on screen, which moves as the content scrolls.
    screen_clip: Option<Bounds<Pixels>>,
    /// The viewport of the scroll layer the hitbox's content is in, which
    /// stays where it is as the content scrolls.
    viewport: Option<Bounds<Pixels>>,
}

/// Whether a hitbox inserted now is placed by a transform or a screen clip,
/// so that its content mask is not in the window's space.
pub(crate) fn places_hitboxes(window: &Window) -> bool {
    window.transformation != TransformationMatrix::unit() || screen_clip(window).is_some()
}

impl HitboxPlacement {
    /// The placement of a hitbox inserted now; `None` for one that is where its
    /// bounds and content mask say.
    pub(crate) fn current(window: &Window) -> Option<std::rc::Rc<Self>> {
        if !places_hitboxes(window) {
            return None;
        }
        let scale = window.scale_factor();
        let screen_clip = screen_clip(window).map(|clip| {
            let bounds = clip.bounds;
            Bounds {
                origin: point(px(bounds.origin.x.0 / scale), px(bounds.origin.y.0 / scale)),
                size: size(
                    px(bounds.size.width.0 / scale),
                    px(bounds.size.height.0 / scale),
                ),
            }
        });
        // While a layer paints, its clip reaches past what shows of it.
        let painting = window.fast_layers.painting.as_ref();
        Some(std::rc::Rc::new(Self {
            transform: window.transformation,
            screen_clip,
            viewport: painting.map(|painting| painting.viewport),
        }))
    }

    /// The placement once the content has moved by `delta` under `viewport`.
    pub(crate) fn moved(
        &self,
        delta: Point<Pixels>,
        viewport: Bounds<Pixels>,
    ) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            transform: moved_with_content(self.transform, delta.x.0, delta.y.0),
            screen_clip: self.screen_clip.map(|clip| Bounds {
                origin: clip.origin + delta,
                size: clip.size,
            }),
            viewport: Some(viewport),
        })
    }

    /// `position` in the space of the hitbox, or `None` where it cannot be hit:
    /// outside its screen clip, or flattened to a line or a point.
    /// `bounds`, on the window, in the space of the hitbox.
    pub(crate) fn local_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        local_bounds(bounds, &self.transform)
    }

    /// `position` in the space of the hitbox, or `None` where it cannot be hit:
    /// outside its clips, or flattened to a line or a point.
    pub(crate) fn local_position(&self, position: Point<Pixels>) -> Option<Point<Pixels>> {
        let clips = [&self.screen_clip, &self.viewport];
        if clips
            .into_iter()
            .flatten()
            .any(|clip| !clip.contains(&position))
        {
            return None;
        }
        Some(self.transform.inverse()?.transform_logical_point(position))
    }
}

/// What [`push_content_mask`] changed, for [`pop_content_mask`] to put back.
pub(crate) struct PushedClip {
    mask: bool,
    transform: TransformIndex,
}

/// Carries the content mask in force into the space `matrix` transforms from,
/// ahead of the transform. When the transform is the first to turn or skew what
/// is drawn, the mask is also recorded where it is on screen.
pub(crate) fn push_content_mask(window: &mut Window, matrix: &TransformationMatrix) -> PushedClip {
    let transform = window.next_frame.scene.current_transform;
    if is_axis_aligned(&window.transformation)
        && !is_axis_aligned(&window.transformation.compose(*matrix))
    {
        push_screen_clip(window);
    }
    let Some(inverse) = matrix.inverse() else {
        return PushedClip {
            mask: false,
            transform,
        };
    };
    let mask = map_content_mask(&window.clip_mask(), &inverse);
    window.content_mask_stack.push(mask);
    PushedClip {
        mask: true,
        transform,
    }
}

pub(crate) fn pop_content_mask(window: &mut Window, pushed: PushedClip) {
    if pushed.mask {
        window.content_mask_stack.pop();
    }
    window.next_frame.scene.current_transform = pushed.transform;
}

fn is_axis_aligned(matrix: &TransformationMatrix) -> bool {
    let [[_, b], [c, _]] = matrix.rotation_scale;
    b == 0.0 && c == 0.0
}

/// Makes the content mask in force, where it is on screen, the screen clip of
/// what is drawn next.
fn push_screen_clip(window: &mut Window) {
    let mask = map_content_mask(&window.clip_mask(), &window.transformation);
    let mut clip = mask
        .scale(window.scale_factor())
        .with_bounds(window.cover_bounds(mask.bounds));
    let scene = &mut window.next_frame.scene;
    let mut entry = scene.transforms.entry(scene.current_transform);
    if let Some(outer) = entry.screen_clip {
        clip.clip_to(&outer);
    }
    entry.screen_clip = Some(clip);
    scene.current_transform = scene.transforms.intern_entry(entry);
}

/// `bounds`, on the window, in the space `matrix` transforms from: the box
/// around it under a rotation, and `bounds` itself where `matrix` has no
/// inverse, under which nothing can be hit.
pub(crate) fn local_bounds(
    bounds: Bounds<Pixels>,
    matrix: &TransformationMatrix,
) -> Bounds<Pixels> {
    matrix.inverse().map_or(bounds, |inverse| {
        map_content_mask(&ClipMask::new(bounds), &inverse).bounds
    })
}

/// `mask` mapped by `matrix`. Exact for translation and scale; under a rotation
/// the mask is the box around the mapped one and loses its rounded corners.
pub(crate) fn map_content_mask(
    mask: &ClipMask<Pixels>,
    matrix: &TransformationMatrix,
) -> ClipMask<Pixels> {
    let map = |bounds: &Bounds<Pixels>| {
        let corners = [
            bounds.origin,
            bounds.top_right(),
            bounds.bottom_right(),
            bounds.bottom_left(),
        ]
        .map(|corner| matrix.transform_logical_point(corner));
        let (mut min, mut max) = (corners[0], corners[0]);
        for corner in &corners[1..] {
            min = point(min.x.min(corner.x), min.y.min(corner.y));
            max = point(max.x.max(corner.x), max.y.max(corner.y));
        }
        Bounds::from_corners(min, max)
    };
    let [[a, _], [_, d]] = matrix.rotation_scale;
    if !mask.is_rounded() || !is_axis_aligned(matrix) {
        return ClipMask::new(map(&mask.bounds));
    }
    let scale = (a.abs() + d.abs()) / 2.0;
    let radii = &mask.corner_radii;
    ClipMask {
        bounds: map(&mask.bounds),
        rounded_bounds: map(&mask.rounded_bounds),
        corner_radii: Corners {
            top_left: radii.top_left * scale,
            top_right: radii.top_right * scale,
            bottom_right: radii.bottom_right * scale,
            bottom_left: radii.bottom_left * scale,
        },
    }
}

/// Where a layer pushed now under the scene's current transform lands.
pub(crate) fn layer_screen_bounds(
    scene: &Scene,
    bounds: Bounds<ScaledPixels>,
) -> Bounds<ScaledPixels> {
    if scene.current_transform.is_identity() {
        bounds
    } else {
        scene
            .transforms
            .get(scene.current_transform)
            .transform_bounds(&bounds)
    }
}

/// Pushes a layer copied from another scene whose transforms are `transforms`,
/// where `rest` follows its start. Its primitives keep the transforms they had
/// there rather than taking `scene`'s current one, so it is ordered by where
/// they land.
pub(crate) fn push_rebuilt_layer(
    scene: &mut Scene,
    bounds: Bounds<ScaledPixels>,
    rest: &[PaintOperation],
    transforms: &TransformTable,
) {
    let screen_bounds = first_transform_in_layer(rest)
        .filter(|transform| !transform.is_identity())
        .map_or(bounds, |transform| {
            transforms.get(transform).transform_bounds(&bounds)
        });
    push_layer_landing(scene, bounds, screen_bounds);
}

/// The transform of the first primitive in the layer `operations` begin inside
/// of, or `None` for a layer with none.
pub(crate) fn first_transform_in_layer(operations: &[PaintOperation]) -> Option<TransformIndex> {
    let mut depth = 0usize;
    for operation in operations {
        match operation {
            PaintOperation::Primitive(primitive) => return Some(primitive.transform_index()),
            PaintOperation::StartLayer(_) => depth += 1,
            PaintOperation::EndLayer if depth == 0 => return None,
            PaintOperation::EndLayer => depth -= 1,
            PaintOperation::FastRoundedClip(_) => {}
        }
    }
    None
}
