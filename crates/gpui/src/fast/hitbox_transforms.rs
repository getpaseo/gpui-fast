//! The transformations hitboxes were inserted under, kept beside the hitboxes.

use crate::window::{Frame, Hitbox, HitboxId};
use crate::{Pixels, Point, TransformationMatrix};
use collections::FxHashMap;

/// Hitbox transforms by hitbox id: a frame's (see `Frame::hitbox_transforms`), or those a record of
/// some of its hitboxes keeps to put back when it carries them into a later frame.
pub(crate) type HitboxTransforms = FxHashMap<HitboxId, std::rc::Rc<TransformationMatrix>>;

/// Keeps the transformation `window` draws under for the hitbox `id` just inserted, if it has one.
pub(crate) fn record(window: &mut crate::Window, id: HitboxId) {
    if window.fast_transformation != TransformationMatrix::unit() {
        window
            .next_frame
            .hitbox_transforms
            .insert(id, std::rc::Rc::new(window.fast_transformation));
    }
}

impl Frame {
    /// The transforms of `hitboxes`, which this frame holds, for a record keeping them.
    pub(crate) fn transforms_of(&self, hitboxes: &[Hitbox]) -> HitboxTransforms {
        if self.hitbox_transforms.is_empty() {
            return HitboxTransforms::default();
        }
        hitboxes
            .iter()
            .filter_map(|hitbox| Some((hitbox.id, self.hitbox_transforms.get(&hitbox.id)?.clone())))
            .collect()
    }

    /// Copies, from `transforms` of the frame they come from, the transforms of `hitboxes` copied into this frame.
    pub(crate) fn carry_hitbox_transforms(
        &mut self,
        transforms: &FxHashMap<HitboxId, std::rc::Rc<TransformationMatrix>>,
        hitboxes: &[Hitbox],
    ) {
        if transforms.is_empty() {
            return;
        }
        for hitbox in hitboxes {
            if let Some(transform) = transforms.get(&hitbox.id) {
                self.hitbox_transforms.insert(hitbox.id, transform.clone());
            }
        }
    }
}

/// Carries into the next frame the transforms of the hitboxes of `range` that it copies from the
/// rendered frame.
pub(crate) fn carry_reused(
    window: &mut crate::Window,
    range: &std::ops::Range<crate::window::PrepaintStateIndex>,
) {
    window.next_frame.carry_hitbox_transforms(
        &window.rendered_frame.hitbox_transforms,
        &window.rendered_frame.hitboxes[range.start.hitboxes_index..range.end.hitboxes_index],
    );
}

/// `position` in the space the bounds and content mask of the hitbox `id` are in, or `None` for a
/// box that is flattened to a line or a point, which is never hit.
pub(crate) fn local_position(
    frame: &Frame,
    id: HitboxId,
    position: Point<Pixels>,
) -> Option<Point<Pixels>> {
    match frame.hitbox_transforms.get(&id) {
        None => Some(position),
        Some(matrix) => Some(matrix.inverse()?.transform_logical_point(position)),
    }
}
